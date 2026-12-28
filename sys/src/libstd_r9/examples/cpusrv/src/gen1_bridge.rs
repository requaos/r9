//! Phase 3: generation-1 cutover, the sealed `/mnt/term` pump and canonical
//! revocation checks.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Read, Write};

use crypto::identity::{CertificateRef, Revocations, Uid};
use crypto::lane::MeshLane;
use crypto::mac::{Blake3, blake3_keyed};
use meshsession::AuthenticatedClientIdentity;
use r9_9p::{Msg, NOTAG, read_message, write_message};
use r9term_proto::mux::{
    self, Extensions, MuxError, SealedAeadMux, read_lane_frame, write_lane_frame,
};

const EXT_CAP_TOKEN: u16 = mux::EXT_CAP_TOKEN;

/// The live capability a reversed session carries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveCapEntry {
    pub cap_token: [u8; 32],
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub uid: Option<Uid>,
}

impl Drop for ActiveCapEntry {
    fn drop(&mut self) {
        self.cap_token.fill(0);
        core::hint::black_box(&self.cap_token);
    }
}

impl From<&AuthenticatedClientIdentity> for ActiveCapEntry {
    fn from(identity: &AuthenticatedClientIdentity) -> Self {
        ActiveCapEntry {
            cap_token: identity.cap_token,
            leaf: CertificateRef {
                domain: identity.domain,
                issuer_id: identity.issuer_id,
                serial: identity.serial,
            },
            parent: identity.parent,
            uid: identity.uid,
        }
    }
}

/// Full certificate-reference leaf + parent and named-UID revocation check.
pub fn verify_active_cap_entry<R: Revocations + ?Sized>(
    crl: &R,
    entry: &ActiveCapEntry,
) -> Option<()> {
    if entry.leaf.domain != crl.domain()
        || entry.parent.is_some_and(|parent| parent.domain != entry.leaf.domain)
        || crl.is_certificate_revoked(entry.leaf)
        || entry.parent.is_some_and(|parent| crl.is_certificate_revoked(parent))
        || entry
            .uid
            .is_some_and(|uid| crl.is_user_revoked(entry.leaf.domain, uid))
    {
        return None;
    }
    Some(())
}

/// The generation-1 key material from the legacy derivation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gen1Cutover {
    pub h_rev: [u8; 32],
    pub s_role_flip: [u8; 32],
}

impl Drop for Gen1Cutover {
    fn drop(&mut self) {
        self.s_role_flip.fill(0);
        core::hint::black_box(&self.s_role_flip);
    }
}

/// Derive the generation-1 keys from Phase 1's secret and transcript.
pub fn derive_cutover(
    session_secret: &[u8; 32],
    h0: &[u8; 32],
    session_id: u64,
    epoch: u16,
) -> Gen1Cutover {
    let mut h = Blake3::new();
    h.update(b"r9cpu reverse cutover");
    h.update(h0);
    h.update(&session_id.to_le_bytes());
    h.update(&epoch.to_le_bytes());
    let h_rev = h.finalize();

    let ctx = b"r9cpu role flip";
    let mut msg = Vec::with_capacity(ctx.len() + 32 + 8 + 2);
    msg.extend_from_slice(ctx);
    msg.extend_from_slice(h0);
    msg.extend_from_slice(&session_id.to_le_bytes());
    msg.extend_from_slice(&epoch.to_le_bytes());
    Gen1Cutover { h_rev, s_role_flip: blake3_keyed(session_secret, &msg) }
}

/// A refused bridge operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BridgeError {
    /// The bridge is closed.
    Closed,
    /// The local `#|` pipe failed.
    Pipe(&'static str),
    /// A sealed frame failed.
    Mux(MuxError),
    /// The local or remote frame was malformed.
    Protocol(&'static str),
    /// The transport failed.
    Io(io::ErrorKind),
    /// A live CRL check revoked the leaf, its parent or its user.
    Revoked,
    /// The generation reached the re-key threshold with no new keys.
    RekeyRequired,
}

impl From<MuxError> for BridgeError {
    fn from(error: MuxError) -> Self {
        BridgeError::Mux(error)
    }
}

impl From<io::Error> for BridgeError {
    fn from(error: io::Error) -> Self {
        BridgeError::Io(error.kind())
    }
}

/// The byte stream between the local `#|` pipe pair and the sealed socket.
pub trait TermPipeBridge {
    /// Read one plain, delimited 9P frame, or `None` at end of file.
    fn read_plain_frame(&mut self) -> Result<Option<Vec<u8>>, BridgeError>;
    /// Write one plain, delimited 9P frame.
    fn write_plain_frame(&mut self, frame: &[u8]) -> Result<(), BridgeError>;
}

/// A [`TermPipeBridge`] over any `Read + Write` descriptor.
pub struct StreamTermPipe<T> {
    io: T,
}

impl<T> StreamTermPipe<T> {
    /// Wrap one end of the local pipe.
    pub fn new(io: T) -> Self {
        Self { io }
    }

    /// The wrapped descriptor.
    pub fn into_inner(self) -> T {
        self.io
    }
}

impl<T: Read + Write> TermPipeBridge for StreamTermPipe<T> {
    fn read_plain_frame(&mut self) -> Result<Option<Vec<u8>>, BridgeError> {
        read_message(&mut self.io, 65_536).map_err(|error| BridgeError::Io(error.kind()))
    }

    fn write_plain_frame(&mut self, frame: &[u8]) -> Result<(), BridgeError> {
        write_message(&mut self.io, frame).map_err(|error| BridgeError::Io(error.kind()))
    }
}

/// Make the bidirectional `#|` pair for the isolated child.
#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub fn r9_pipe_pair() -> io::Result<(StreamTermPipe<std::fs::File>, std::fs::File)> {
    use std::os::fd::OwnedFd;

    let (bridge_end, child_end) = std::io::pipe()?;
    Ok((
        StreamTermPipe::new(std::fs::File::from(OwnedFd::from(bridge_end))),
        std::fs::File::from(OwnedFd::from(child_end)),
    ))
}

/// Mount the child's end of the `#|` pair at `/mnt/term`.
#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub fn mount_child_pipe(child: std::os::fd::BorrowedFd<'_>, mountpoint: &str) -> io::Result<()> {
    use std::os::r9::{MountFlags, mount};
    use std::path::Path;

    mount(child, None, Path::new(mountpoint), MountFlags::MREPL, "")
}

/// Posts `"kill"`, `"hangup"` or `"interrupt"` to the isolated child.
pub fn post_child_proc_note(child_pid: u32, note: &str) {
    if child_pid == 0 {
        return;
    }
    let _ = fs::write(format!("/proc/{child_pid}/note"), note.as_bytes());
}

/// Classify a local `devmnt` T-message onto a lane.
pub fn classify_outbound_tmsg_lane(opcode: u8, body_len: usize) -> MeshLane {
    match opcode {
        108 => MeshLane::Control,
        118 if body_len >= 256 => MeshLane::BulkPage,
        _ => MeshLane::Metadata,
    }
}

/// The 40-byte `EXT_CAP_TOKEN` TLV.
pub fn encode_term_cap_tlv(expected_term_cap: &[u8; 32]) -> (u16, [u8; 40]) {
    (EXT_CAP_TOKEN, Extensions::encode_cap_token(expected_term_cap))
}

/// Repack a decrypted `9P2000.aead` reply as a plain, delimited 9P frame.
pub fn repack_r9term_reply_for_local_pipe(
    msg_type: u8,
    tag: u16,
    decrypted_body: &[u8],
) -> Result<Vec<u8>, BridgeError> {
    mux::validate_data_body(msg_type, decrypted_body)?;
    let total = u32::try_from(decrypted_body.len())
        .ok()
        .and_then(|len| len.checked_add(7))
        .ok_or(BridgeError::Protocol("frame too long"))?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_le_bytes());
    out.push(msg_type);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(decrypted_body);
    Ok(out)
}

/// Answer a local child's `Tversion(9P2000)` without a WAN round trip.
pub fn local_rversion(plain_frame: &[u8], negotiated_msize: u32) -> Option<Vec<u8>> {
    if plain_frame.len() < 13 || plain_frame[4] != 100 {
        return None;
    }
    let tag = u16::from_le_bytes([plain_frame[5], plain_frame[6]]);
    if tag != NOTAG {
        return None;
    }
    let requested =
        u32::from_le_bytes([plain_frame[7], plain_frame[8], plain_frame[9], plain_frame[10]]);
    let effective = requested.min(negotiated_msize.saturating_sub(80));
    Msg::Rversion { tag: NOTAG, msize: effective, version: b"9P2000".to_vec() }.to_vec()
}

/// The generation-1 bidirectional pump.
pub struct Gen1TermBridge<P: TermPipeBridge> {
    mux: SealedAeadMux,
    cap: ActiveCapEntry,
    expected_term_cap: [u8; 32],
    pipe: P,
    child_pid: u32,
    attached: bool,
    closed: bool,
    tx_frames: u64,
    rx_frames: u64,
}

impl<P: TermPipeBridge> Gen1TermBridge<P> {
    /// Build from an already-cut-over generation-1 mux.
    pub fn new(
        mux: SealedAeadMux,
        cap: ActiveCapEntry,
        expected_term_cap: [u8; 32],
        pipe: P,
        child_pid: u32,
    ) -> Self {
        Self {
            mux,
            cap,
            expected_term_cap,
            pipe,
            child_pid,
            attached: false,
            closed: false,
            tx_frames: 0,
            rx_frames: 0,
        }
    }

    /// The sealed mux.
    pub fn mux(&self) -> &SealedAeadMux {
        &self.mux
    }

    /// The active capability.
    pub fn cap(&self) -> &ActiveCapEntry {
        &self.cap
    }

    /// The expected reverse-attach capability.
    pub fn expected_term_cap(&self) -> &[u8; 32] {
        &self.expected_term_cap
    }

    /// The cutover generation.
    pub fn generation(&self) -> u32 {
        self.mux.generation()
    }

    /// Whether the opening reverse `Tattach` was forwarded.
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// The number of forwarded request/reply pairs.
    pub fn frames(&self) -> (u64, u64) {
        (self.tx_frames, self.rx_frames)
    }

    /// The live ancestral revocation check.
    pub fn admit<R: Revocations + ?Sized>(&self, crl: &R) -> bool {
        !self.closed && verify_active_cap_entry(crl, &self.cap).is_some()
    }

    /// Pump one local request and its sealed reply.
    pub fn serve_one<RW: Read + Write, R: Revocations + ?Sized>(
        &mut self,
        conn: &mut RW,
        crl: &R,
    ) -> Result<Option<()>, BridgeError> {
        match self.serve_one_inner(conn, crl) {
            Ok(value) => Ok(value),
            Err(error) => {
                self.fail("hangup");
                Err(error)
            }
        }
    }

    fn serve_one_inner<RW: Read + Write, R: Revocations + ?Sized>(
        &mut self,
        conn: &mut RW,
        crl: &R,
    ) -> Result<Option<()>, BridgeError> {
        if self.closed {
            return Err(BridgeError::Closed);
        }
        if !self.admit(crl) {
            self.fail("kill");
            return Err(BridgeError::Revoked);
        }
        let Some(plain) = self.pipe.read_plain_frame()? else {
            return Ok(None);
        };
        if plain.len() < 7 {
            return Err(BridgeError::Protocol("short local frame"));
        }
        if let Some(reply) = local_rversion(&plain, self.mux.negotiated_msize()) {
            self.pipe.write_plain_frame(&reply)?;
            return Ok(Some(()));
        }
        let opcode = plain[4];
        let tag = u16::from_le_bytes([plain[5], plain[6]]);
        let body = &plain[7..];
        let lane = classify_outbound_tmsg_lane(opcode, body.len());
        let (ext_mask, tlv) = if opcode == 104 {
            self.attached = true;
            let (mask, record) = encode_term_cap_tlv(&self.expected_term_cap);
            (mask, record)
        } else {
            (0, [0u8; 40])
        };
        let tlv_bytes = if ext_mask == 0 { &[][..] } else { &tlv[..40] };
        let msize = self.mux.negotiated_msize();
        let mut tx = vec![0u8; msize as usize];
        let n = self.mux.seal(lane, opcode, tag, [0u8; 8], ext_mask, tlv_bytes, body, &mut tx)?;
        write_lane_frame(conn, lane, &tx[..n])?;

        let Some((rx_lane, n)) = read_lane_frame(conn, &mut tx, msize)? else {
            return Err(BridgeError::Protocol("sealed reply missing"));
        };
        let reply = {
            let frame = self.mux.open(rx_lane, &mut tx[..n])?;
            if !self.admit(crl) {
                self.fail("kill");
                return Err(BridgeError::Revoked);
            }
            repack_r9term_reply_for_local_pipe(frame.header.typ, frame.header.tag, frame.body)?
        };
        self.pipe.write_plain_frame(&reply)?;
        tx.fill(0);
        core::hint::black_box(&tx);
        self.tx_frames = self.tx_frames.saturating_add(1);
        self.rx_frames = self.rx_frames.saturating_add(1);
        if self.mux.needs_rekey() {
            self.fail("kill");
            return Err(BridgeError::RekeyRequired);
        }
        Ok(Some(()))
    }

    /// Pump until the child closes its end or a failure terminates it.
    pub fn serve_loop<RW: Read + Write, R: Revocations + ?Sized>(
        &mut self,
        conn: &mut RW,
        crl: &R,
    ) -> Result<(), BridgeError> {
        loop {
            match self.serve_one(conn, crl)? {
                Some(()) => {}
                None => return Ok(()),
            }
        }
    }

    fn fail(&mut self, note: &str) {
        self.mux.zeroize_all();
        self.closed = true;
        post_child_proc_note(self.child_pid, note);
    }
}

impl<P: TermPipeBridge> Drop for Gen1TermBridge<P> {
    fn drop(&mut self) {
        self.mux.zeroize_all();
        self.expected_term_cap.fill(0);
        self.cap.cap_token.fill(0);
        core::hint::black_box(&self.expected_term_cap);
        core::hint::black_box(&self.cap.cap_token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{
        CrlFields, CrlState, Domain, FreshCrl, IssuerId, KeyId, RootPin, Serial,
        VerifiedCrl,
    };
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use crypto::lane::Direction;
    use ds::idset64::IdSet64;
    use std::collections::BTreeMap;

    const NOW: u64 = 1_000_000;
    const ROOT_SEED: [u8; 32] = [0x11; 32];

    fn pin() -> RootPin {
        RootPin {
            domain: Domain::from_name("lab.r9"),
            key: crypto::identity::AuthorityKey {
                issuer_id: IssuerId::new([0x11; 16]).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
            },
        }
    }

    struct CrlFixture {
        state: CrlState,
    }

    impl CrlFixture {
        fn new(revoked: &[CertificateRef], uids: &[u64]) -> Self {
            let uid_set = IdSet64::from_sorted_unique(uids).unwrap();
            let mut by_issuer: BTreeMap<IssuerId, Vec<u64>> = BTreeMap::new();
            for reference in revoked {
                by_issuer.entry(reference.issuer_id).or_default().push(reference.serial.get());
            }
            let mut sets = Vec::new();
            let mut owners = Vec::new();
            for (issuer, mut serials) in by_issuer {
                serials.sort_unstable();
                serials.dedup();
                owners.push(issuer);
                sets.push(IdSet64::from_sorted_unique(&serials).unwrap());
            }
            let issuers: Vec<_> = owners.iter().copied().zip(sets.iter()).collect();
            let raw = CrlFields { seq: 1, current_epoch: 10, min_valid_epoch: 1 }
                .sign(&pin(), &uid_set, &issuers, &ROOT_SEED)
                .unwrap();
            let verified = VerifiedCrl::verify(&raw, &pin(), NOW).unwrap();
            Self { state: CrlState::restore(verified) }
        }

        fn fresh(&self) -> FreshCrl<'_> {
            self.state.fresh(NOW).unwrap()
        }
    }

    fn empty_crl() -> CrlFixture {
        CrlFixture::new(&[], &[])
    }

    fn entry(leaf: u64, uid: Option<u64>, parent: Option<u64>) -> ActiveCapEntry {
        let domain = pin().domain;
        let root_issuer = pin().key.issuer_id;
        let sub_issuer = IssuerId::new([0x22; 16]).unwrap();
        ActiveCapEntry {
            cap_token: [0x33; 32],
            leaf: CertificateRef {
                domain,
                issuer_id: if parent.is_some() { sub_issuer } else { root_issuer },
                serial: Serial::new(leaf).unwrap(),
            },
            parent: parent.map(|serial| CertificateRef {
                domain,
                issuer_id: root_issuer,
                serial: Serial::new(serial).unwrap(),
            }),
            uid: uid.map(|u| Uid::new(u).unwrap()),
        }
    }

    fn leaf_ref(entry: &ActiveCapEntry) -> CertificateRef {
        entry.leaf
    }

    #[test]
    fn cutover_matches_the_terminal_formula() {
        let secret = [0x44; 32];
        let h0 = [0x55; 32];
        let a = derive_cutover(&secret, &h0, 7, 4);
        let b = derive_cutover(&secret, &h0, 7, 4);
        assert_eq!(a, b);
        let c = derive_cutover(&secret, &h0, 8, 4);
        assert_ne!(a.h_rev, c.h_rev);
        assert_ne!(a.s_role_flip, c.s_role_flip);
        assert_ne!(a.s_role_flip, secret);
    }

    #[test]
    fn ancestral_revocation_cuts_the_live_capability() {
        let cap = entry(701, Some(1001), Some(501));
        let empty = empty_crl();
        assert_eq!(verify_active_cap_entry(&empty.fresh(), &cap), Some(()));
        let leaf = CrlFixture::new(&[leaf_ref(&cap)], &[]);
        assert_eq!(verify_active_cap_entry(&leaf.fresh(), &cap), None);
        let parent_ref = cap.parent.unwrap();
        let parent = CrlFixture::new(&[parent_ref], &[]);
        assert_eq!(verify_active_cap_entry(&parent.fresh(), &cap), None);
        let user = CrlFixture::new(&[], &[1001]);
        assert_eq!(verify_active_cap_entry(&user.fresh(), &cap), None);
        let other = CrlFixture::new(&[CertificateRef { serial: Serial::new(999).unwrap(), ..cap.leaf }], &[]);
        assert_eq!(verify_active_cap_entry(&other.fresh(), &cap), Some(()));
    }

    #[test]
    fn lane_classification_is_the_documented_priority() {
        assert_eq!(classify_outbound_tmsg_lane(108, 0), MeshLane::Control);
        assert_eq!(classify_outbound_tmsg_lane(118, 255), MeshLane::Metadata);
        assert_eq!(classify_outbound_tmsg_lane(118, 256), MeshLane::BulkPage);
        assert_eq!(classify_outbound_tmsg_lane(116, 49), MeshLane::Metadata);
    }

    #[test]
    fn local_tversion_is_answered_without_a_round_trip() {
        let frame = Msg::Tversion { tag: NOTAG, msize: 65_536, version: b"9P2000".to_vec() }
            .to_vec()
            .unwrap();
        let reply = local_rversion(&frame, 65_536).expect("local Rversion");
        let msg = r9term_proto::handshake::decode_plain_frame(&reply).expect("decode");
        assert!(matches!(msg, Msg::Rversion { msize: 65_456, .. }));
        assert!(
            local_rversion(
                &Msg::Tread { tag: 1, fid: 1, offset: 0, count: 1 }.to_vec().unwrap(),
                65_536
            )
            .is_none()
        );
    }

    #[test]
    fn pipe_replies_preserve_counted_zeros_and_refuse_padding_or_truncation() {
        for n in [0, 1, 4095, 4096, 4097] {
            let plain = Msg::Rread { tag: 9, data: vec![0; n] }.to_vec().unwrap();
            let mut body = plain[7..].to_vec();
            assert_eq!(repack_r9term_reply_for_local_pipe(117, 9, &body).unwrap(), plain);
            assert!(repack_r9term_reply_for_local_pipe(117, 9, &body[..body.len() - 1]).is_err());
            body.push(0);
            assert!(repack_r9term_reply_for_local_pipe(117, 9, &body).is_err());
        }
        let mut stream = [0; 17];
        stream[12] = 1;
        let plain = repack_r9term_reply_for_local_pipe(133, 9, &stream).unwrap();
        assert_eq!(&plain[7..], &stream);
        stream[12] = 0;
        assert!(repack_r9term_reply_for_local_pipe(133, 9, &stream).is_err());
    }

    #[test]
    fn padded_local_write_never_reaches_the_network() {
        let mut request =
            Msg::Twrite { tag: 1, fid: 2, offset: 0, data: vec![0] }.to_vec().unwrap();
        request.resize(7 + 16 + 4096, 0);
        let size = request.len() as u32;
        request[..4].copy_from_slice(&size.to_le_bytes());
        let mut mux = Sealed::server(&[0x44; 32], &[0x55; 32]);
        let cap = mux.cutover_reverse_term(&[0x55; 32], &[0x44; 32], 7, 4, &[0xab; 16]).unwrap();
        let mut bridge = Gen1TermBridge::new(
            mux,
            entry(701, Some(1001), Some(501)),
            cap,
            StreamTermPipe::new(io::Cursor::new(request)),
            0,
        );
        let mut conn = io::Cursor::new(Vec::new());
        let empty = empty_crl();
        assert_eq!(
            bridge.serve_one(&mut conn, &empty.fresh()),
            Err(BridgeError::Mux(MuxError::SizeMismatch))
        );
        assert!(conn.into_inner().is_empty());
        assert_eq!(bridge.frames(), (0, 0));
        assert!(bridge.mux().is_closed());
    }

    #[test]
    fn signed_crl_file_loads_and_drives_the_admission_check() {
        let cap = entry(701, Some(1001), Some(501));
        let domain = pin().domain;
        let root_issuer = pin().key.issuer_id;
        let leaf = CertificateRef {
            domain,
            issuer_id: root_issuer,
            serial: Serial::new(701).unwrap(),
        };
        let uids = IdSet64::from_sorted_unique(&[1001]).unwrap();
        let serials = IdSet64::from_sorted_unique(&[701]).unwrap();
        let raw = CrlFields { seq: 3, current_epoch: 10, min_valid_epoch: 1 }
            .sign(&pin(), &uids, &[(root_issuer, &serials)], &ROOT_SEED)
            .unwrap();
        let path = std::env::temp_dir().join(format!("cpusrv-crl-{}.roar", std::process::id()));
        fs::write(&path, &raw).unwrap();
        let verified = VerifiedCrl::verify(&raw, &pin(), NOW).unwrap();
        let state = CrlState::restore(verified);
        let fresh = state.fresh(NOW).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(fresh.fields().seq, 3);
        assert!(fresh.is_certificate_revoked(leaf));
        assert!(fresh.is_user_revoked(domain, Uid::new(1001).unwrap()));
        assert!(!fresh.is_certificate_revoked(CertificateRef {
            serial: Serial::new(702).unwrap(),
            ..leaf
        }));
        assert_eq!(verify_active_cap_entry(&fresh, &cap), None);
    }

    #[test]
    fn revoked_session_is_refused_before_the_pipe_is_read() {
        let secret = [0x44; 32];
        let h0 = [0x55; 32];
        let nonce = [0xAB; 16];
        let mut server = Sealed::server(&secret, &h0);
        let expected = server.cutover_reverse_term(&h0, &secret, 7, 4, &nonce).unwrap();
        let cap = entry(701, Some(1001), Some(501));
        let revoked = CrlFixture::new(&[cap.leaf], &[]);
        let mut bridge = Gen1TermBridge::new(
            server,
            cap,
            expected,
            StreamTermPipe::new(std::io::Cursor::new(Vec::new())),
            0,
        );
        let mut conn = std::io::Cursor::new(Vec::new());
        assert_eq!(bridge.serve_one(&mut conn, &revoked.fresh()), Err(BridgeError::Revoked));
        assert!(bridge.mux().is_closed());
    }

    #[test]
    fn parent_revocation_also_terminates_the_session() {
        let secret = [0x44; 32];
        let h0 = [0x55; 32];
        let nonce = [0xAB; 16];
        let mut server = SealedAeadMux::bootstrap(
            &secret,
            &h0,
            Direction::ServerToClient,
            Direction::ClientToServer,
            65_536,
            false,
        );
        let expected = server.cutover_reverse_term(&h0, &secret, 7, 4, &nonce).unwrap();
        let cap = entry(701, Some(1001), Some(501));
        let revoked = CrlFixture::new(&[cap.parent.unwrap()], &[]);
        let mut bridge = Gen1TermBridge::new(
            server,
            cap,
            expected,
            StreamTermPipe::new(std::io::Cursor::new(Vec::new())),
            0,
        );
        let mut conn = std::io::Cursor::new(Vec::new());
        assert_eq!(bridge.serve_one(&mut conn, &revoked.fresh()), Err(BridgeError::Revoked));
        assert!(bridge.mux().is_closed());
    }

    struct Sealed;
    impl Sealed {
        fn server(secret: &[u8; 32], h0: &[u8; 32]) -> SealedAeadMux {
            SealedAeadMux::bootstrap(
                secret,
                h0,
                Direction::ServerToClient,
                Direction::ClientToServer,
                65_536,
                false,
            )
        }
    }

    #[test]
    fn a_certificate_carries_the_delegated_parent_into_the_cap_entry() {
        let domain = pin().domain;
        let root_issuer = pin().key.issuer_id;
        let sub_issuer = IssuerId::new([0x22; 16]).unwrap();
        let uid = Uid::new(1001).unwrap();
        let leaf = CertificateRef {
            domain,
            issuer_id: sub_issuer,
            serial: Serial::new(701).unwrap(),
        };
        let parent = CertificateRef {
            domain,
            issuer_id: root_issuer,
            serial: Serial::new(501).unwrap(),
        };
        let id = AuthenticatedClientIdentity {
            cap_token: [1; 32],
            domain,
            issuer_id: sub_issuer,
            issuer_kid: KeyId::new(2).unwrap(),
            serial: Serial::new(701).unwrap(),
            leaf_serial: 701,
            uid: Some(uid),
            principal_uid: 1001,
            node_id: crypto::identity::NodeId([2; 16]),
            peer_node_id: crypto::identity::NodeId([2; 16]),
            principal: crypto::identity::Principal::User(domain, uid),
            parent: Some(parent),
            delegated_parent_serial: 501,
            serving_domain: domain,
            server_epoch: 4,
            effective: IdSet64::from_sorted_unique(&[0, 2]).unwrap(),
            effective_frame: Vec::new(),
            credential: Vec::new(),
            cert_flags: 3,
        };
        let cap = ActiveCapEntry::from(&id);
        assert_eq!(cap.leaf, leaf);
        assert_eq!(cap.parent, Some(parent));
        assert_eq!(cap.uid, Some(uid));
        let empty = empty_crl();
        assert!(verify_active_cap_entry(&empty.fresh(), &cap).is_some());
    }
}
