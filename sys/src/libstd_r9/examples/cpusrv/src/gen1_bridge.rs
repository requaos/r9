//! Phase 3: generation-1 cutover, the sealed `/mnt/term` pump and CRL checks.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use crypto::cert::{CrlChecker, InlineAuthorityDir, RoaringCrl};
use crypto::lane::MeshLane;
use crypto::mac::{Blake3, blake3_keyed};
use r9_9p::{Msg, NOTAG, read_message, write_message};
use r9term_proto::mux::{
    self, Extensions, MuxError, SealedAeadMux, read_lane_frame, write_lane_frame,
};

use crate::bootstrap_srv::AuthenticatedClientIdentity;

const EXT_CAP_TOKEN: u16 = mux::EXT_CAP_TOKEN;

/// The live capability a reversed session carries.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ActiveCapEntry {
    pub cap_token: [u8; 32],
    pub principal_uid: u32,
    pub cert_serial: u32,
    pub delegated_parent_serial: u32,
    pub delegated_parent_uid: u32,
    pub groups_mask: u64,
}

impl From<&AuthenticatedClientIdentity> for ActiveCapEntry {
    fn from(identity: &AuthenticatedClientIdentity) -> Self {
        ActiveCapEntry {
            cap_token: identity.cap_token,
            principal_uid: identity.principal_uid,
            cert_serial: identity.leaf_serial,
            delegated_parent_serial: identity.delegated_parent_serial,
            delegated_parent_uid: identity.delegated_parent_uid,
            groups_mask: identity.groups_mask,
        }
    }
}

/// The O(1) leaf + ancestral revocation check.
pub fn verify_active_cap_entry<R: CrlChecker>(
    crl: &R,
    entry: &ActiveCapEntry,
) -> Option<(u32, u64)> {
    if entry.cert_serial != 0 && crl.is_serial_revoked(entry.cert_serial) {
        return None;
    }
    if entry.principal_uid != 0 && crl.is_principal_revoked(entry.principal_uid) {
        return None;
    }
    if entry.delegated_parent_serial != 0 && crl.is_serial_revoked(entry.delegated_parent_serial) {
        return None;
    }
    if entry.delegated_parent_uid != 0 && crl.is_principal_revoked(entry.delegated_parent_uid) {
        return None;
    }
    Some((entry.principal_uid, entry.groups_mask))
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
    /// A live CRL check revoked the leaf or its delegating authority.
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
///
/// The production implementation wraps `std::io::pipe()` ends; tests use an
/// in-memory or `UnixStream` pair.  The child mounts one end through
/// `std::os::r9::mount`; the bridge pumps the other.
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
///
/// r9's kernel pipe is one object with a queue each way; `std::io::pipe`
/// exposes its two ends, and each becomes a `File` the bridge and the child
/// can both read and write.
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

/// Load and verify a `revoked.roar` view, returning it with its sequence
/// ([`meshsession::crl::decode_crl`]; sessions use its [`meshsession::LiveCrl`]).
pub fn load_roaring_crl(
    path: &Path,
    domain: &str,
    authorities: &InlineAuthorityDir,
    current_epoch: u16,
    min_accepted_seq: u64,
) -> Result<(RoaringCrl, u64), String> {
    let raw = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let (crl, header) =
        meshsession::crl::decode_crl(&raw, domain, authorities, current_epoch, min_accepted_seq)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok((crl, header.crl_seq()))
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

    /// The live ancestral CRL check.
    pub fn admit<R: CrlChecker>(&self, crl: &R) -> bool {
        !self.closed && verify_active_cap_entry(crl, &self.cap).is_some()
    }

    /// Pump one local request and its sealed reply.
    ///
    /// The child's `Tversion` is answered locally; every other request is
    /// sealed, and its reply is unsealed and written back as a plain frame.
    pub fn serve_one<RW: Read + Write, R: CrlChecker>(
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

    fn serve_one_inner<RW: Read + Write, R: CrlChecker>(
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
    pub fn serve_loop<RW: Read + Write, R: CrlChecker>(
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
    use crypto::cert::{
        DalekEd25519, MESH_CERT_VERSION, MeshCert, NoRevocations, RoaringSet, SignedCrlHeader,
        hash_auth_domain,
    };
    use crypto::lane::Direction;

    fn crl(serials: &[u32], uids: &[u32]) -> RoaringCrl {
        RoaringCrl {
            serials: RoaringSet::from_values(serials.iter().copied()),
            uids: RoaringSet::from_values(uids.iter().copied()),
            min_valid_epoch: 1,
        }
    }

    fn entry(leaf: u32, uid: u32, parent: u32, parent_uid: u32) -> ActiveCapEntry {
        ActiveCapEntry {
            cap_token: [0x33; 32],
            principal_uid: uid,
            cert_serial: leaf,
            delegated_parent_serial: parent,
            delegated_parent_uid: parent_uid,
            groups_mask: 0x05,
        }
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
        let cap = entry(701, 1001, 501, 1006);
        assert_eq!(verify_active_cap_entry(&NoRevocations, &cap), Some((1001, 0x05)));
        assert_eq!(verify_active_cap_entry(&crl(&[701], &[]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[501], &[]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[], &[1006]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[999], &[]), &cap), Some((1001, 0x05)));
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
            entry(701, 1001, 501, 1006),
            cap,
            StreamTermPipe::new(io::Cursor::new(request)),
            0,
        );
        let mut conn = io::Cursor::new(Vec::new());
        assert_eq!(
            bridge.serve_one(&mut conn, &NoRevocations),
            Err(BridgeError::Mux(MuxError::SizeMismatch))
        );
        assert!(conn.into_inner().is_empty());
        assert_eq!(bridge.frames(), (0, 0));
        assert!(bridge.mux().is_closed());
    }

    #[test]
    fn signed_crl_file_loads_and_drives_the_admission_check() {
        use crypto::cert::{Ed25519Signer, SIGNED_CRL_HDR_LEN};
        const ROOT_SEED: [u8; 32] = [0x11; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&ROOT_SEED);
        let serials = RoaringSet::from_values([701u32]).to_bytes();
        let uids = RoaringSet::from_values([1006u32]).to_bytes();
        let header = SignedCrlHeader::sign(
            &DalekEd25519,
            &ROOT_SEED,
            1,
            3,
            1,
            &hash_auth_domain("lab.r9"),
            &serials,
            &uids,
        );
        let mut raw = header.to_bytes().to_vec();
        raw.extend_from_slice(&serials);
        raw.extend_from_slice(&uids);
        assert_eq!(raw.len(), SIGNED_CRL_HDR_LEN + serials.len() + uids.len());

        let path = std::env::temp_dir().join(format!("cpusrv-crl-{}.roar", std::process::id()));
        fs::write(&path, &raw).unwrap();
        let dir = InlineAuthorityDir { root_kid: 1, root_ed25519_pub: root_pub, delegated: None };
        let (loaded, seq) = load_roaring_crl(&path, "lab.r9", &dir, 4, 0).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(seq, 3);
        assert!(loaded.is_serial_revoked(701));
        assert!(loaded.is_principal_revoked(1006));
        assert!(!loaded.is_serial_revoked(702));
    }

    #[test]
    fn revoked_session_is_refused_before_the_pipe_is_read() {
        let secret = [0x44; 32];
        let h0 = [0x55; 32];
        let nonce = [0xAB; 16];
        let mut server = Sealed::server(&secret, &h0);
        let expected = server.cutover_reverse_term(&h0, &secret, 7, 4, &nonce).unwrap();
        let mut bridge = Gen1TermBridge::new(
            server,
            entry(701, 1001, 501, 1006),
            expected,
            StreamTermPipe::new(std::io::Cursor::new(Vec::new())),
            0,
        );
        let mut conn = std::io::Cursor::new(Vec::new());
        assert_eq!(bridge.serve_one(&mut conn, &crl(&[701], &[])), Err(BridgeError::Revoked));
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
        let mut bridge = Gen1TermBridge::new(
            server,
            entry(701, 1001, 501, 1006),
            expected,
            StreamTermPipe::new(std::io::Cursor::new(Vec::new())),
            0,
        );
        let mut conn = std::io::Cursor::new(Vec::new());
        assert_eq!(bridge.serve_one(&mut conn, &crl(&[501], &[])), Err(BridgeError::Revoked));
        assert!(bridge.mux().is_closed());
    }

    // A tiny alias keeps the first bridge test's setup readable.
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
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        assert_eq!(cert.version, 1);
        let id = AuthenticatedClientIdentity {
            cap_token: [1; 32],
            peer_node_id: [2; 16],
            principal_uid: 1001,
            leaf_serial: 701,
            delegated_parent_serial: 501,
            delegated_parent_uid: 1006,
            groups_mask: 5,
            server_epoch: 4,
            cert_flags: 3,
        };
        let cap = ActiveCapEntry::from(&id);
        assert_eq!(cap.cert_serial, 701);
        assert_eq!(cap.delegated_parent_serial, 501);
    }
}
