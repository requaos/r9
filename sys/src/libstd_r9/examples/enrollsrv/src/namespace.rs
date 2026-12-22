//! The synthetic `/mnt/enroll` 9P namespace: `claim` and `pop`.

#![forbid(unsafe_code)]

use r9_9p::{DMDIR, Fid, Handler, ORDWR, OWRITE, Qid, Result, Stat, VolatilityClass};

use crate::pop_tracker::PopOutcome;
use crate::service::EnrollmentService;
use crate::wire_bundle::{CLAIM_REQ_LEN, POP_RECORD_LEN};

const ROOT_PATH: u64 = 1;
const CLAIM_PATH: u64 = 2;
const POP_PATH: u64 = 3;

/// What a fid points at.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum Node {
    /// `/mnt/enroll`.
    #[default]
    Root,
    /// `/mnt/enroll/claim`.
    Claim,
    /// `/mnt/enroll/pop`.
    Pop,
}

/// A fid's namespace state; the claim bundle stays private to the fid that
/// wrote the request.
#[derive(Clone, Debug, Default)]
pub struct Aux {
    /// Where the fid points.
    pub node: Node,
    /// The bundle produced by this fid's claim write.
    pub bundle: Option<Vec<u8>>,
}

fn root_qid() -> Qid {
    Qid::new(Qid::QTDIR, 1, ROOT_PATH)
}

fn pop_qid() -> Qid {
    Qid::new(Qid::QTFILE, 1, POP_PATH)
}

/// The 9P handler over an [`EnrollmentService`].
pub struct EnrollHandler {
    service: EnrollmentService,
}

impl EnrollHandler {
    /// Wrap the service.
    pub fn new(service: EnrollmentService) -> Self {
        Self { service }
    }

    /// The service behind the handler.
    pub fn service(&self) -> &EnrollmentService {
        &self.service
    }

    fn qid(&self, aux: &Aux) -> Qid {
        match aux.node {
            Node::Root => root_qid(),
            Node::Claim => {
                let len = aux.bundle.as_ref().map_or(0, Vec::len);
                Qid::new(Qid::QTFILE, len as u32 + 1, CLAIM_PATH)
            }
            Node::Pop => pop_qid(),
        }
    }

    fn stat_for(&self, aux: &Aux) -> Stat {
        let (name, mode, length): (&[u8], u32, i64) = match aux.node {
            Node::Root => (b"enroll", DMDIR | 0o555, 0),
            Node::Claim => (b"claim", 0o666, aux.bundle.as_ref().map_or(0, |b| b.len() as i64)),
            Node::Pop => (b"pop", 0o222, 0),
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid(aux),
            mode,
            atime: 0,
            mtime: 0,
            length,
            name: name.to_vec(),
            uid: b"enroll".to_vec(),
            gid: b"enroll".to_vec(),
            muid: b"enroll".to_vec(),
        }
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Handler for EnrollHandler {
    type Aux = Aux;

    fn name(&self) -> &str {
        "enrollsrv"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Aux::default());
        Ok(root_qid())
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let from = fid.aux.as_ref().ok_or("unknown fid")?.node;
        let to = match (from, name) {
            (Node::Root, b"claim") => Node::Claim,
            (Node::Root, b"pop") => Node::Pop,
            (Node::Root, b"..") | (Node::Claim, b"..") | (Node::Pop, b"..") => Node::Root,
            _ => return Err("file does not exist".into()),
        };
        let aux = Aux { node: to, bundle: None };
        let qid = self.qid(&aux);
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node;
        let wants_read = mode & 3 != OWRITE;
        let wants_write = mode & 3 == OWRITE || mode & 3 == ORDWR;
        match node {
            Node::Root => {
                if wants_write {
                    return Err("permission denied".into());
                }
            }
            Node::Claim => {
                if !wants_read && !wants_write {
                    return Err("permission denied".into());
                }
            }
            Node::Pop => {
                if wants_read {
                    return Err("permission denied".into());
                }
            }
        }
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        Ok((self.qid(aux), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        let data: Vec<u8> = match aux.node {
            Node::Root => {
                let mut out = Vec::new();
                for node in [Node::Claim, Node::Pop] {
                    let stat = self.stat_for(&Aux { node, bundle: None });
                    let size = stat.encoded_size().ok_or("stat too large")?;
                    let start = out.len();
                    out.resize(start + size, 0);
                    stat.encode_into(&mut out[start..]).ok_or("stat too large")?;
                }
                out
            }
            Node::Claim => aux.bundle.clone().unwrap_or_default(),
            Node::Pop => return Ok(0),
        };
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset > data.len() {
            return Err("bad offset".into());
        }
        let n = (data.len() - offset).min(buf.len());
        buf[..n].copy_from_slice(&data[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset != 0 {
            return Err("bad offset".into());
        }
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node;
        match node {
            Node::Claim => {
                if data.len() != CLAIM_REQ_LEN {
                    return Err(format!("claim request must be exactly {CLAIM_REQ_LEN} bytes"));
                }
                let now = now_unix();
                self.service.claim(data, now)?;
                let bundle = self.service.last_bundle().to_vec();
                if let Some(aux) = fid.aux.as_mut() {
                    aux.bundle = Some(bundle);
                }
                let _ = self.service.reap_and_revoke(now);
                Ok(data.len() as u32)
            }
            Node::Pop => {
                if data.len() != POP_RECORD_LEN {
                    return Err(format!("pop record must be exactly {POP_RECORD_LEN} bytes"));
                }
                let now = now_unix();
                let outcome = self.service.pop(data, now)?;
                let _ = self.service.reap_and_revoke(now);
                match outcome {
                    PopOutcome::Activated { .. } | PopOutcome::AlreadyActive { .. } => {
                        Ok(data.len() as u32)
                    }
                    PopOutcome::MacInvalid => Err("pop MAC verification failed".into()),
                    PopOutcome::IdentityMismatch { .. } => Err("pop identity mismatch".into()),
                    PopOutcome::UnknownSerial { .. } => Err("pop serial unknown or expired".into()),
                }
            }
            Node::Root => Err("is a directory".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        Ok(self.stat_for(fid.aux.as_ref().ok_or("unknown fid")?))
    }

    fn volatility(&self, fid: &Fid<Aux>) -> VolatilityClass {
        match fid.aux.as_ref().map(|aux| aux.node) {
            Some(Node::Root) => VolatilityClass::Immutable,
            Some(Node::Claim) | Some(Node::Pop) | None => VolatilityClass::Volatile,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{
        CertFlags, DalekEd25519, Ed25519Signer as _, MESH_CERT_VERSION, hash_auth_domain,
    };
    use crypto::mac::{Blake3, blake3_keyed};
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
    use r9_9p::{
        COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, VERSION_EXTENDED, VolatilityClass,
        decode_ext_msg, encode_ext_msg,
    };
    use std::fs;
    use std::io::{self, Read, Write};
    use std::path::{Path, PathBuf};

    const TOKEN: [u8; 32] = [0xA5; 32];
    const PEER_SECRET: [u8; 32] = [0x42; 32];

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-enrollsrv-ns-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("invites")).unwrap();
        dir
    }

    fn ticket_id(token: &[u8; 32]) -> [u8; 16] {
        let mut hasher = Blake3::new();
        hasher.update(b"r9 invite id");
        hasher.update(token);
        let digest = hasher.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&digest[..16]);
        out
    }

    fn stage(dir: &Path, now: u64) {
        let id = crate::ticket_store::hex_encode(&ticket_id(&TOKEN));
        let record = format!(
            "domain=lab.r9\nuser=alice\nuid=1001\ngroups=0x0000000000000005\nexpires_unix={}\ntoken_blake3_key={}\nstate=PENDING_POP\n",
            now + 1_000,
            crate::ticket_store::hex_encode(&TOKEN),
        );
        fs::write(dir.join("invites").join(format!("{id}.ticket")), record).unwrap();
    }

    fn edge_cert() -> crypto::cert::MeshCert {
        let public = X25519.pubkey_from_secret(&[0x31; 32]);
        let mut cert = crypto::cert::MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = CertFlags::NODE;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = 7u32.to_le_bytes();
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    const NOTIFY_KEY: [u8; 32] = [0x55; 32];

    fn handler(dir: &Path) -> EnrollHandler {
        let seed = [0x11; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&seed);
        let signer = crate::cert_signer::EnrollmentSigner::new(
            "lab.r9",
            1,
            root_pub,
            1,
            seed,
            None,
            edge_cert(),
            1,
            100,
            1,
            10,
            dir.join("serial"),
        )
        .expect("signer");
        let service = crate::service::EnrollmentService::new(
            crate::ticket_store::TicketStore::new(dir.join("invites")),
            signer,
            NOTIFY_KEY,
            120,
            Some(dir.join("revoked.roar")),
        );
        EnrollHandler::new(service)
    }

    #[test]
    fn claim_is_written_and_read_over_the_namespace() {
        let dir = scratch("claim");
        let now = now_unix();
        stage(&dir, now);
        let mut handler = handler(&dir);
        let peer = X25519.pubkey_from_secret(&PEER_SECRET);
        let mac = blake3_keyed(&TOKEN, &peer);
        let request = crate::wire_bundle::ClaimRequest {
            ticket_id: ticket_id(&TOKEN),
            static_x25519_pub: peer,
            claim_mac: mac,
        }
        .to_bytes();

        let mut fid = Fid::new(1);
        handler.attach(&mut fid, b"glenda", b"").expect("attach");
        handler.walk1(&mut fid, b"claim").expect("walk claim");
        handler.open(&mut fid, ORDWR).expect("open claim");
        handler.write(&mut fid, 0, &request).expect("write claim");

        let mut buf = vec![0u8; 600];
        let n = handler.read(&mut fid, 0, &mut buf).expect("read bundle");
        let bundle = crate::wire_bundle::EnrollBundle::from_bytes(&buf[..n]).expect("bundle");
        assert_eq!(bundle.user_cert.principal_uid(), 1001);

        let mut other = Fid::new(9);
        handler.attach(&mut other, b"glenda", b"").expect("attach other");
        handler.walk1(&mut other, b"claim").expect("walk other claim");
        handler.open(&mut other, 0).expect("open other claim");
        assert_eq!(handler.read(&mut other, 0, &mut buf).expect("read other"), 0);

        let mut record = crate::wire_bundle::PopProofRecord {
            serial_id: bundle.user_cert.serial_id(),
            principal_uid: bundle.user_cert.principal_uid(),
            verified_at_epoch: 2,
            reserved: 0,
            node_id: bundle.user_cert.node_id,
            gateway_pop_mac: [0u8; 20],
        };
        let encoded = record.to_bytes();
        let mut first = [0u8; 32];
        first.copy_from_slice(&encoded[..32]);
        record.gateway_pop_mac =
            crate::wire_bundle::PopProofRecord::compute_mac(&NOTIFY_KEY, &first);

        let mut pop = Fid::new(3);
        handler.attach(&mut pop, b"glenda", b"").expect("attach");
        handler.walk1(&mut pop, b"pop").expect("walk pop");
        handler.open(&mut pop, OWRITE).expect("open pop");
        let mut forged = record;
        forged.gateway_pop_mac[0] ^= 0xff;
        assert!(
            handler.write(&mut pop, 0, &forged.to_bytes()).is_err(),
            "forged POP MAC must return an error on 9P write"
        );
        assert!(!handler.service().is_active(bundle.user_cert.serial_id()));
        handler.write(&mut pop, 0, &record.to_bytes()).expect("write pop");
        assert!(handler.service().is_active(bundle.user_cert.serial_id()));
    }

    #[test]
    fn root_lists_claim_and_pop() {
        let dir = scratch("root");
        let mut handler = handler(&dir);
        let mut fid = Fid::new(1);
        handler.attach(&mut fid, b"glenda", b"").expect("attach");
        handler.open(&mut fid, 0).expect("open root");
        let mut buf = vec![0u8; 1024];
        let n = handler.read(&mut fid, 0, &mut buf).expect("read dir");
        let listing = &buf[..n];
        assert!(listing.windows(5).any(|w| w == b"claim"));
        assert!(listing.windows(3).any(|w| w == b"pop"));
    }

    struct Duplex {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.inbox.len() - self.at);
            buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn run_extended(handler: &mut EnrollHandler, requests: &[Msg]) -> (Msg, Vec<(Msg, Exts)>) {
        let mut stream = Vec::new();
        for (index, request) in requests.iter().enumerate() {
            let bytes = if index == 0 {
                request.to_vec().expect("classic request")
            } else {
                encode_ext_msg(request, &Exts::default()).expect("extended request")
            };
            stream.extend_from_slice(&bytes);
        }
        let mut conn = Duplex { inbox: stream, at: 0, outbox: Vec::new() };
        r9_9p::serve(&mut conn, handler).expect("extended serve");
        let mut rest = conn.outbox.as_slice();
        let (version_reply, took) = Msg::decode(rest).expect("Rversion");
        rest = &rest[took..];
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            let (msg, frame) = decode_ext_msg(&rest[..size]).expect("extended reply");
            replies.push((msg, frame.exts.clone()));
            rest = &rest[size..];
        }
        (version_reply, replies)
    }

    fn compound_ops(ops: &[Msg]) -> Vec<u8> {
        let mut stream = Vec::new();
        for op in ops {
            stream.extend_from_slice(&op.to_vec().expect("compound op"));
        }
        stream
    }

    #[test]
    fn extended_tversion_tlvs_and_compound_stat_read() {
        let dir = scratch("extended");
        let mut handler = handler(&dir);
        let root_ops = compound_ops(&[
            Msg::Twalk { tag: 10, fid: 0, newfid: FID_CURRENT, wname: vec![] },
            Msg::Tstat { tag: 11, fid: FID_CURRENT },
            Msg::Topen { tag: 12, fid: FID_CURRENT, mode: 0 },
            Msg::Tread { tag: 13, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 14, fid: FID_CURRENT },
        ]);
        let claim_ops = compound_ops(&[
            Msg::Twalk { tag: 20, fid: 0, newfid: FID_CURRENT, wname: vec![b"claim".to_vec()] },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Topen { tag: 22, fid: FID_CURRENT, mode: 0 },
            Msg::Tread { tag: 23, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 24, fid: FID_CURRENT },
        ]);
        let attach =
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] };
        let (version_reply, replies) = run_extended(
            &mut handler,
            &[
                Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION_EXTENDED.to_vec() },
                attach,
                Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"claim".to_vec()] },
                Msg::Twalk { tag: 3, fid: 0, newfid: 2, wname: vec![b"pop".to_vec()] },
                Msg::Tcompound { tag: 4, num_ops: 5, op_stream: root_ops },
                Msg::Tcompound { tag: 5, num_ops: 5, op_stream: claim_ops },
            ],
        );
        assert!(
            matches!(&version_reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED),
            "{version_reply:?}"
        );
        assert!(matches!(replies[0].0, Msg::Rattach { .. }));
        assert_eq!(replies[0].1.qid_volatility.unwrap().class(), Some(VolatilityClass::Immutable));
        for (index, class) in [(1usize, VolatilityClass::Volatile), (2, VolatilityClass::Volatile)]
        {
            let (reply, exts) = &replies[index];
            assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
            assert_eq!(exts.qid_volatility.unwrap().class(), Some(class));
        }

        let Msg::Rcompound { num_completed, status, result_stream, .. } = &replies[3].0 else {
            panic!("expected Rcompound, got {:?}", replies[3].0);
        };
        assert_eq!((*num_completed, *status), (5, COMPOUND_OK));
        let mut rest = result_stream.as_slice();
        let mut results = Vec::new();
        while !rest.is_empty() {
            let (msg, took) = Msg::decode(rest).expect("compound result");
            results.push(msg);
            rest = &rest[took..];
        }
        assert_eq!(results.len(), 5);
        assert!(matches!(results[0], Msg::Rwalk { .. }));
        let Msg::Rstat { stat, .. } = &results[1] else {
            panic!("expected Rstat, got {:?}", results[1]);
        };
        let (record, _) = Stat::decode(stat).expect("stat record");
        assert_eq!(record.name, b"enroll");
        let Msg::Rread { data, .. } = &results[3] else {
            panic!("expected Rread, got {:?}", results[3]);
        };
        assert!(data.windows(5).any(|window| window == b"claim"));
        assert!(data.windows(3).any(|window| window == b"pop"));
        assert!(matches!(results[4], Msg::Rclunk { .. }));

        let Msg::Rcompound { num_completed, status, .. } = &replies[4].0 else {
            panic!("expected Rcompound, got {:?}", replies[4].0);
        };
        assert_eq!((*num_completed, *status), (5, COMPOUND_OK));
    }
}
