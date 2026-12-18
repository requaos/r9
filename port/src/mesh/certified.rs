//! Dedicated one-connection certified export of the mapped user's immutable boot subtree.
use super::*;
use crate::chan::msg::Msg;
use crate::devcons::unix_seconds;
use crate::exportfs::{CertifiedExport, ExportAuthority};
use crypto::crl::{CrlStamp, freshness};
use crypto::identity::{GROUP_LIMITS, ParsedCredential, Principal, Uid, directory};
use r9_identity_store::{
    Authorized, Checkpoint, Pair, PolicyLimits, Publication, RECEIPT_LEN, Source, verify_receipt,
};
use r9_identity_transport::{Body, Kind, Rpc, server_done};

const DENIED: &str = "mesh: certified export refused";
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 1 << 20, referenced_bytes: 4 << 20, sets: GROUP_LIMITS };

fn file(path: &str, limit: usize) -> Result<Vec<u8>> {
    let mut chan = ChanGuard::new(open_ns(path.as_bytes(), OREAD)?);
    let mut bytes = Vec::new();
    loop {
        let offset = bytes.len();
        let n = (limit + 1 - offset).min(4096);
        bytes.try_reserve(n).map_err(|_| DENIED)?;
        bytes.resize(offset + n, 0);
        let got =
            crate::namec::pread(chan.get_mut(), &mut bytes[offset..], offset as u64)? as usize;
        if got > n || offset + got > limit {
            return Err(DENIED);
        }
        bytes.truncate(offset + got);
        if got == 0 {
            return Ok(bytes);
        }
    }
}

struct Authority {
    ack: Checkpoint,
    uid: Uid,
    user: Vec<u8>,
    issued: u64,
}

impl ExportAuthority for Authority {
    fn current(&self, binding: &CertifiedExport) -> bool {
        let Ok(now) = unix_seconds() else { return false };
        let crl = self.ack.crl;
        let stamp = CrlStamp {
            seq: crl.fields.seq,
            epoch: crl.fields.current_epoch,
            published_unix: crl.published_unix,
        };
        now >= self.issued
            && binding.user == self.user
            && binding.mapped == Principal::User(crl.signer.domain, self.uid)
            && binding.epoch == crl.fields.current_epoch
            && self.ack.pair.is_some_and(|p| p.policy_sequence == binding.sequence)
            && freshness(Some(&stamp), binding.epoch, now).into_result().is_ok()
    }

    fn permits(&self, _: &CertifiedExport, _: &[u8], msg: &Msg) -> bool {
        match msg {
            Msg::Tattach { aname, afid, .. } => aname.is_empty() && *afid == u32::MAX,
            Msg::Twalk { wname, .. } => wname.iter().all(|name| component(name)),
            Msg::Topen { mode: 0, .. }
            | Msg::Tread { .. }
            | Msg::Tstat { .. }
            | Msg::Tclunk { .. } => true,
            _ => false,
        }
    }
}

fn component(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/') && !name.contains(&0)
}

struct Watch<'a> {
    receipt: &'a str,
    expected: Vec<u8>,
    last: u64,
}

impl Watch<'_> {
    fn check(&mut self) -> Result<()> {
        let now = unix_seconds()?;
        if now < self.last || file(self.receipt, RECEIPT_LEN)? != self.expected {
            return Err(DENIED);
        }
        self.last = now;
        Ok(())
    }

    fn read(&mut self, io: &mut dyn MntIo, mut buf: &mut [u8], deadline: u64) -> Result<()> {
        while !buf.is_empty() {
            if unix_seconds()? >= deadline {
                return Err(DENIED);
            }
            match io.read_deadline(buf, 1000) {
                Ok(0) => return Err("mesh: closed"),
                Ok(n) => buf = buf.get_mut(n as usize..).ok_or(DENIED)?,
                Err("connection timed out") => self.check()?,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn frame(&mut self, io: &mut dyn MntIo, deadline: u64) -> Result<Vec<u8>> {
        let mut header = [0u8; 4];
        self.read(io, &mut header, deadline)?;
        let len = u32::from_le_bytes(header);
        if !(7..=crate::devmnt::DEFAULT_MSIZE).contains(&len) {
            return Err(DENIED);
        }
        let mut frame = vec![0; len as usize];
        frame[..4].copy_from_slice(&header);
        self.read(io, &mut frame[4..], deadline)?;
        self.check()?;
        Ok(frame)
    }
}

struct Agent<'a> {
    rpc: FactotumRpc,
    profile: &'a str,
    view: Authorized<'a>,
    owner: Arc<Authority>,
    floor: u16,
    done: Option<Body>,
    secret: Option<Key>,
}

impl FactotumRpcChan for Agent<'_> {
    fn rpc(&mut self, _: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn begin(&mut self, _: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        use MntAuthError::Protocol;
        if self.done.is_some() {
            return Err(Protocol);
        }
        let first = Body::new(Kind::Msg1, inbound.to_vec()).map_err(|_| Protocol)?;
        let rpc =
            Rpc::new(|line| self.rpc.req(line).map_err(Into::into), 4096).map_err(|_| Protocol)?;
        let (reply, done) = rpc.server(self.profile, &first).map_err(|_| Protocol)?;
        let shared = server_done(&done).map_err(|_| Protocol)?.shared;
        if shared[..32] == [0; 32] || shared[32..64] == [0; 32] || shared[64..] == [0; 16] {
            return Err(Protocol);
        }
        self.secret = Some(Key::from_bytes(shared[..32].try_into().unwrap()));
        self.done = Some(done);
        Ok(reply.to_vec())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        self.secret.take().ok_or(MntAuthError::Protocol)
    }
    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.done.as_ref()?[64..80].try_into().ok()
    }
    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.done.as_ref()?[32..64].try_into().ok()
    }

    fn certify_export(
        &mut self,
        export: &mut ExportSession,
    ) -> core::result::Result<(), MntAuthError> {
        use MntAuthError::Protocol;
        let done = self.done.take().ok_or(Protocol)?;
        let grant = server_done(&done).map_err(|_| Protocol)?;
        let peer = ParsedCredential::from_bytes(grant.credential).map_err(|_| Protocol)?;
        let key = &peer.leaf().fields.static_x25519_pub;
        let now = unix_seconds().map_err(|_| Protocol)?;
        self.view
            .with_current(self.owner.ack, now, |view| {
                let groups = view.resolve_local(&peer, key, self.floor).map_err(|_| Protocol)?;
                let verified = peer
                    .verify(
                        view.credential_root(),
                        key,
                        view.crl().fields().current_epoch,
                        view.crl(),
                    )
                    .map_err(|_| Protocol)?;
                export
                    .bind_certified(&verified, &groups, grant.grant, self.owner.clone())
                    .map_err(|_| Protocol)
            })
            .map_err(|_| Protocol)?
    }
}

fn serve(
    agent: &mut Agent<'_>,
    watch: &mut Watch<'_>,
    r: &mut dyn MntIo,
    w: &mut dyn MntIo,
) -> Result<()> {
    let mut vfs = RootVfs::new()?;
    for name in [b"usr".as_slice(), &agent.owner.user] {
        let next = crate::namec::walk_one(&vfs.root, name).map_err(|_| DENIED)?;
        crate::namec::close_chan(&vfs.root);
        vfs.root = next;
    }
    if vfs.root.qid.typ & QTDIR == 0 {
        return Err(DENIED);
    }
    let epoch = agent.owner.ack.crl.fields.current_epoch;
    let mut driver =
        Box::new(ServerBootstrapDriver::segmented(epoch, Default::default(), &agent.owner.user));
    let deadline = unix_seconds()?.saturating_add(60);
    let mut session = loop {
        let request = watch.frame(r, deadline)?;
        let (response, session, _) = driver.on_plain_frame(&request, agent).map_err(|_| DENIED)?;
        watch.check()?;
        write_frame(w, &response)?;
        if let Some(session) = session {
            break session;
        }
    };
    drop(driver);
    loop {
        let mut packet = watch.frame(r, unix_seconds()?.saturating_add(300))?;
        let replies = session
            .handle_packet(&mut packet, &mut vfs, crate::smp::ticks(), agent)
            .map_err(|_| DENIED)?;
        for reply in replies {
            watch.check()?;
            write_frame(w, &reply)?;
        }
    }
}

pub(super) fn control<'a>(verb: &str, mut words: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut word = || words.next().ok_or(DENIED);
    let port = parse_u16(word()?)?;
    let name = word()?;
    let path = word()?;
    let user = word()?.as_bytes();
    if port == 0
        || !(1..=64).contains(&name.len())
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        || !path.starts_with('/')
        || !component(user)
        || matches!(user, b"none" | b"root")
    {
        return Err(DENIED);
    }
    let profile = format!("profile={name}");
    if verb == "mount-v2" {
        let ip = word()?;
        let target = word()?;
        if words.next().is_some()
            || !target.starts_with('/')
            || crate::devcons::current_user()? != user
        {
            return Err(DENIED);
        }
        let mut rpc = FactotumRpc::open(path.as_bytes(), b"", b"")?;
        let agent = Rpc::new(|line| rpc.req(line).map_err(Into::into), 4096)?;
        let (r, w) = dial(ip, port)?;
        let mnt = crate::aead_loop::finish_certified(r, w, agent, &profile, user)?;
        mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
        return bind_root(crate::devmnt::attach_as(&mnt, user, b"")?, target.as_bytes());
    }
    if !crate::devcons::iseve()? {
        return Err(DENIED);
    }
    let uid = word()?.parse::<Uid>().map_err(|_| DENIED)?;
    let floor = parse_u16(word()?)?;
    let dir = word()?;
    let receipt = word()?;
    let witness = word()?;
    if words.next().is_some()
        || floor == 0
        || ![dir, receipt, witness].iter().all(|p| p.starts_with('/'))
    {
        return Err(DENIED);
    }
    let key = file(witness, 32)?.try_into().map_err(|_| DENIED)?;
    let expected = file(receipt, RECEIPT_LEN)?;
    let ack = verify_receipt(&expected, &key).map_err(|_| DENIED)?;
    if ack.crl.fields.current_epoch < floor {
        return Err(DENIED);
    }
    let now = unix_seconds()?;
    let pins = [ack.crl.signer];
    let pair = Pair {
        users: &file(&format!("{dir}/users"), directory::MAX_BODY)?,
        signature: &file(&format!("{dir}/users.sig"), directory::HEADER_LEN)?,
        policy: &file(&format!("{dir}/policy"), LIMITS.image_bytes)?,
    };
    let list = Publication {
        crl: &file(&format!("{dir}/current.crl"), 1 << 20)?,
        published_unix: ack.crl.published_unix,
    };
    let view = Authorized::verify(&pins, LIMITS, ack, pair, list, now).map_err(|_| DENIED)?;
    let owner = Arc::new(Authority { ack, uid, user: user.to_vec(), issued: now });
    let mut watch = Watch { receipt, expected, last: now };
    let rpc = FactotumRpc::open(path.as_bytes(), b"", b"")?;
    let mut agent = Agent { rpc, profile: &profile, view, owner, floor, done: None, secret: None };
    let listener = MeshListener::announce(port)?;
    let (mut r, mut w) = listener.accept()?;
    drop(listener);
    let result = serve(&mut agent, &mut watch, &mut *r, &mut *w);
    r.close_chan();
    w.close_chan();
    result
}
