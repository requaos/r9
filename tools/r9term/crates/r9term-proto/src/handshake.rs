//! The canonical `r9cpu` initiator: `r9mesh\0\0` raw bootstrap, canonical
//! Noise/grant authentication, and the generation-1 role-cutover key
//! derivation.
//!
//! This is the host-testable protocol core.  It owns no socket and adds no
//! syscall; the Android service hands it a `Read + Write` connection.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::identity::{
    CredentialError, CrlError, Domain, ParsedCredential, Principal, Revocations, RootPin, Uid,
};
use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::key::{Dh25519, X25519};
use crypto::lane::{Direction, MeshLane};
use crypto::mac::{Blake3, blake3_keyed, ct_eq};
use crypto::noise_ik::{
    self, Error as NoiseError, Grant, MAX_MSG1, MAX_MSG2, MIN_MSG1, MIN_MSG2, PROLOGUE,
};
use crypto::page::chacha20_xor;
use r9_9p::{Msg, NOFID, Qid};
use zeroize::{Zeroize, Zeroizing};

use crate::mux::{self, Extensions, MuxError, SealedAeadMux, read_lane_frame, write_lane_frame};

/// The negotiated dialect.
pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
/// The canonical Noise prologue both endpoints use.
pub const NOISE_PROLOGUE: &[u8] = PROLOGUE;
/// The successful reverse-session prefix.
pub const R9CPU_ACK_PREFIX: &[u8] = b"OK R9CPU1 ";

const BOOTSTRAP_TAG: u16 = 1;
const CPU_ROOT_FID: u32 = 2;
const CLONE_WORK_FID: u32 = 3;
const COMPOUND_TAG: u16 = 2;
const FID_CURRENT: u32 = 0xFFFF_FFFE;
const RAW_MAGIC: &[u8; 8] = b"r9mesh\0\0";
const MAX_STR: usize = 256;
const TERMINAL_MSIZE: u32 = 65_536;
const CLIENT_AUTH_FLAG_HAS_CERT: u8 = 0x01;
const CLIENT_AUTH_FLAG_HAS_CHAIN: u8 = 0x02;
const AEAD_LABEL: &[u8] = b"r9 noise aead";

/// Canonical credentials for an enrolled client dialing a mesh service.
///
/// The local static secret is generated and retained by the client profile;
/// the two credential envelopes are the exact canonical `R9CRED\0\0` bytes.
#[derive(Clone)]
pub struct EnrolledCredentials {
    /// The auth domain.
    pub domain: String,
    /// The remote Plan 9 username.
    pub uname: String,
    /// The domain-unique X25519 private key.
    pub local_static_priv: [u8; 32],
    /// The domain PSK (all zero when the offline bundle carries none).
    pub psk: [u8; 32],
    /// A fresh ephemeral scalar.
    pub ephemeral_secret: [u8; 32],
    /// Fresh per-mount entropy.
    pub nonce_salt: [u8; 8],
    /// Exact canonical `R9CRED\0\0` bytes for the client `User` credential.
    pub user_cred: Vec<u8>,
    /// Exact canonical `R9CRED\0\0` bytes for the gateway `Node` credential.
    pub gateway_cred: Vec<u8>,
    /// The independently pinned domain authority.
    pub root: RootPin,
    /// The gateway's X25519 static public key.
    pub server_pub: [u8; 32],
    /// The observed domain epoch.
    pub observed_epoch: u16,
    /// The requested plain-frame size.
    pub requested_msize: u32,
}

impl Drop for EnrolledCredentials {
    fn drop(&mut self) {
        self.local_static_priv.fill(0);
        self.psk.fill(0);
        self.ephemeral_secret.fill(0);
    }
}

impl std::fmt::Debug for EnrolledCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrolledCredentials")
            .field("domain", &self.domain)
            .field("uname", &self.uname)
            .field("local_static_priv", &"<redacted>")
            .field("psk", &"<redacted>")
            .field("ephemeral_secret", &"<redacted>")
            .field("user_cred_len", &self.user_cred.len())
            .field("gateway_cred_len", &self.gateway_cred.len())
            .field("root", &self.root)
            .field("server_pub", &self.server_pub)
            .field("observed_epoch", &self.observed_epoch)
            .field("requested_msize", &self.requested_msize)
            .finish()
    }
}

/// A refused bootstrap.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HandshakeError {
    /// A canonical credential chain or key binding failed.
    Credential(CredentialError),
    /// A canonical CRL check failed.
    Crl(CrlError),
    /// The gateway credential does not match the pinned gateway key.
    EdgeKeyMismatch,
    /// The server answered another dialect or msize.
    VersionDowngradeRejected,
    /// A bootstrap frame was malformed.
    MalformedPlainFrame,
    /// The server answered an error.
    ServerReturnedRerror,
    /// Canonical Noise or grant processing failed.
    Noise(NoiseError),
    /// The grant names another principal, serial or group set.
    GrantMismatch,
    /// The transport failed.
    Io,
    /// A sealed frame failed authentication or replay framing.
    Mux(MuxError),
    /// A sealed reply carried an opcode other than the one expected.
    UnexpectedReplyOpcode(u8),
    /// The `R9CPU1` clone grant was malformed.
    MalformedR9CpuGrant,
    /// The reverse `Tattach` did not carry the expected session capability.
    ReverseAttachCapMismatch,
}

impl From<CredentialError> for HandshakeError {
    fn from(error: CredentialError) -> Self {
        Self::Credential(error)
    }
}

impl From<CrlError> for HandshakeError {
    fn from(error: CrlError) -> Self {
        Self::Crl(error)
    }
}

impl From<noise_ik::NoiseError> for HandshakeError {
    fn from(error: noise_ik::NoiseError) -> Self {
        Self::Noise(NoiseError::Noise(error))
    }
}

impl From<NoiseError> for HandshakeError {
    fn from(error: NoiseError) -> Self {
        Self::Noise(error)
    }
}

impl From<MuxError> for HandshakeError {
    fn from(error: MuxError) -> Self {
        Self::Mux(error)
    }
}

/// The canonical authenticated session secrets that complete the sealed
/// `/mnt/cpu` clone and reverse `/mnt/term` cutover.
pub struct BootstrapSecrets {
    /// The Noise session secret.
    pub session_secret: Zeroizing<[u8; 32]>,
    /// The transcript hash over every raw handshake frame.
    pub h0: [u8; 32],
    /// The capability token bound into the grant.
    pub cap_token: Zeroizing<[u8; 32]>,
    /// The server's transport NodeId.
    pub peer_node_id: [u8; 16],
    /// The negotiated plain-frame size.
    pub negotiated_msize: u32,
    /// The authenticated server epoch from the grant.
    pub server_epoch: u16,
    /// The authenticated user principal id (full width).
    pub uid: u64,
    /// The authenticated client credential serial (full width).
    pub serial: u64,
    /// The effective group set carried by the grant (full width).
    pub effective_groups: Vec<u64>,
}

impl std::fmt::Debug for BootstrapSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootstrapSecrets")
            .field("session_secret", &"<redacted>")
            .field("h0", &self.h0)
            .field("cap_token", &"<redacted>")
            .field("peer_node_id", &self.peer_node_id)
            .field("negotiated_msize", &self.negotiated_msize)
            .field("server_epoch", &self.server_epoch)
            .field("uid", &self.uid)
            .field("serial", &self.serial)
            .field("effective_groups", &self.effective_groups)
            .finish()
    }
}

/// Why the reverse cutover keys cannot be derived.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReverseCutover {
    /// `BLAKE3("r9cpu reverse cutover" || H_0 || sid || epoch)`.
    pub h_rev: [u8; 32],
    /// `Keyed_BLAKE3(S_session, "r9cpu role flip" || H_0 || sid || epoch)`.
    pub s_role_flip: [u8; 32],
}

impl Drop for ReverseCutover {
    fn drop(&mut self) {
        self.s_role_flip.fill(0);
    }
}

/// The offline profile trust view.  Offline profiles carry no independently
/// published CRL snapshot; chain signatures, validity, principal bindings and
/// delegated ceilings are still checked, and the live serving session enforces
/// revocation.
struct OfflineRevocations {
    domain: Domain,
}

impl Revocations for OfflineRevocations {
    fn domain(&self) -> Domain {
        self.domain
    }

    fn min_valid_epoch(&self) -> u16 {
        0
    }

    fn is_certificate_revoked(&self, _reference: crypto::identity::CertificateRef) -> bool {
        false
    }

    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

/// Run the canonical enrolled-client bootstrap over a connected stream.
///
/// Long-lived private material stays in the local profile; only the canonical
/// `R9CRED\0\0` credential and the Noise message cross the wire.
pub fn run_enrolled_phase1<RW: Read + Write>(
    creds: &EnrolledCredentials,
    conn: &mut RW,
) -> Result<BootstrapSecrets, HandshakeError> {
    if creds.observed_epoch == 0
        || creds.server_pub == [0u8; 32]
        || Domain::from_name(&creds.domain) != creds.root.domain
    {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    let revocations = OfflineRevocations { domain: creds.root.domain };
    let user_cred = ParsedCredential::from_bytes(&creds.user_cred)
        .map_err(HandshakeError::Credential)?;
    let local_pub = X25519.pubkey_from_secret(&creds.local_static_priv);
    let user = user_cred
        .verify(&creds.root, &local_pub, creds.observed_epoch, &revocations)
        .map_err(HandshakeError::Credential)?;
    let Principal::User(domain, uid) = user.principal() else {
        return Err(HandshakeError::Credential(CredentialError::InvalidField));
    };
    if domain != creds.root.domain {
        return Err(HandshakeError::Credential(CredentialError::DomainMismatch));
    }
    let gateway_cred = ParsedCredential::from_bytes(&creds.gateway_cred)
        .map_err(HandshakeError::Credential)?;
    if gateway_cred.leaf().fields.static_x25519_pub != creds.server_pub {
        return Err(HandshakeError::EdgeKeyMismatch);
    }
    let gateway = gateway_cred
        .verify(&creds.root, &creds.server_pub, creds.observed_epoch, &revocations)
        .map_err(HandshakeError::Credential)?;
    if !matches!(gateway.principal(), Principal::Node(..)) {
        return Err(HandshakeError::Credential(CredentialError::InvalidField));
    }

    let flags = CLIENT_AUTH_FLAG_HAS_CERT
        | if user_cred.authority().is_some() { CLIENT_AUTH_FLAG_HAS_CHAIN } else { 0 };
    let mut auth = Zeroizing::new(vec![0u8; 16 + creds.user_cred.len()]);
    auth[0] = flags;
    auth[4..6].copy_from_slice(&creds.observed_epoch.to_le_bytes());
    auth[8..16].copy_from_slice(&creds.nonce_salt);
    auth[16..].copy_from_slice(&creds.user_cred);

    let msg1_len = 144usize
        .checked_add(creds.user_cred.len())
        .ok_or(HandshakeError::Noise(NoiseError::Length))?;
    if !(MIN_MSG1..=MAX_MSG1).contains(&msg1_len) {
        return Err(HandshakeError::Noise(NoiseError::Length));
    }
    let mut msg1 = vec![0u8; msg1_len];
    let mut sym = SymmetricState::initialize(PROLOGUE);
    sym.mix_hash(&creds.server_pub);
    sym.send_first(
        &X25519,
        &creds.ephemeral_secret,
        &creds.local_static_priv,
        &local_pub,
        &creds.server_pub,
        &mut msg1,
    )?;
    sym.encrypt_and_hash(&auth[..], &mut msg1[96..])?;

    let mut transcript = Blake3::new();
    let mut hello = RAW_MAGIC.to_vec();
    put_str(&mut hello, "/mnt/cpu")?;
    put_str(&mut hello, &creds.uname)?;
    let msg1_len = u32::try_from(msg1.len()).map_err(|_| HandshakeError::MalformedPlainFrame)?;
    hello.extend_from_slice(&msg1_len.to_le_bytes());
    transcript.update(&hello);
    transcript.update(&msg1);
    conn.write_all(&hello).and_then(|_| conn.write_all(&msg1)).and_then(|_| conn.flush()).map_err(|_| HandshakeError::Io)?;

    let mut status = [0u8; 1];
    read_exact_hash(conn, &mut status, &mut transcript)?;
    let msg2 = match status[0] {
        0 => {
            let mut len = [0u8; 4];
            read_exact_hash(conn, &mut len, &mut transcript)?;
            let len = usize::try_from(u32::from_le_bytes(len))
                .map_err(|_| HandshakeError::MalformedPlainFrame)?;
            if !(MIN_MSG2..=MAX_MSG2).contains(&len) {
                return Err(HandshakeError::MalformedPlainFrame);
            }
            let mut data = vec![0u8; len];
            read_exact_hash(conn, &mut data, &mut transcript)?;
            data
        }
        1 => {
            let mut len = [0u8; 2];
            read_exact_hash(conn, &mut len, &mut transcript)?;
            let len = usize::from(u16::from_le_bytes(len));
            if len > MAX_STR {
                return Err(HandshakeError::MalformedPlainFrame);
            }
            let mut reason = vec![0u8; len];
            read_exact_hash(conn, &mut reason, &mut transcript)?;
            return Err(HandshakeError::ServerReturnedRerror);
        }
        _ => return Err(HandshakeError::MalformedPlainFrame),
    };
    if !(MIN_MSG2..=MAX_MSG2).contains(&msg2.len()) {
        return Err(HandshakeError::MalformedPlainFrame);
    }

    let re: [u8; 32] = msg2[..32].try_into().map_err(|_| HandshakeError::MalformedPlainFrame)?;
    sym.second(
        &X25519,
        &re,
        (&creds.ephemeral_secret, &re),
        (&creds.local_static_priv, &re),
        &creds.psk,
    )?;
    let mut grant = Zeroizing::new(vec![0u8; msg2.len() - 64]);
    sym.decrypt_and_hash(&msg2[32..], &mut grant[..])?;
    let parsed = Grant::check(&grant[..], &user, creds.root.domain)
        .map_err(HandshakeError::Noise)?;
    if parsed.server_epoch < creds.observed_epoch {
        return Err(HandshakeError::GrantMismatch);
    }
    if gateway_cred
        .verify(&creds.root, &creds.server_pub, parsed.server_epoch, &revocations)
        .is_err()
    {
        return Err(HandshakeError::GrantMismatch);
    }
    let effective_groups: Vec<u64> = parsed.effective.iter().collect();
    let session_secret = sym.split_session_secret();
    let peer_node_id = crypto::mac::node_id_from_pubkey(&creds.server_pub);
    Ok(BootstrapSecrets {
        session_secret,
        h0: transcript.finalize(),
        cap_token: Zeroizing::new(*parsed.token),
        peer_node_id,
        negotiated_msize: TERMINAL_MSIZE,
        server_epoch: parsed.server_epoch,
        uid: uid.get(),
        serial: user_cred.leaf().fields.reference.serial.get(),
        effective_groups,
    })
}

fn put_str(out: &mut Vec<u8>, text: &str) -> Result<(), HandshakeError> {
    if text.len() > MAX_STR {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    out.extend_from_slice(&(text.len() as u16).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn read_exact_hash<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    transcript: &mut Blake3,
) -> Result<(), HandshakeError> {
    reader.read_exact(buf).map_err(|_| HandshakeError::Io)?;
    transcript.update(buf);
    Ok(())
}

/// Derive the generation-1 role-cutover keys after a granted session id.
pub fn derive_reverse_cutover(
    session_secret: &[u8; 32],
    h0: &[u8; 32],
    session_id: u64,
    epoch: u16,
) -> ReverseCutover {
    let mut h = Blake3::new();
    h.update(b"r9cpu reverse cutover");
    h.update(h0);
    h.update(&session_id.to_le_bytes());
    h.update(&epoch.to_le_bytes());
    let h_rev = h.finalize();

    let ctx = b"r9cpu role flip";
    let mut flip_msg = Vec::with_capacity(ctx.len() + 32 + 8 + 2);
    flip_msg.extend_from_slice(ctx);
    flip_msg.extend_from_slice(h0);
    flip_msg.extend_from_slice(&session_id.to_le_bytes());
    flip_msg.extend_from_slice(&epoch.to_le_bytes());
    let s_role_flip = blake3_keyed(session_secret, &flip_msg);

    ReverseCutover { h_rev, s_role_flip }
}

/// Decode one plain 9P frame (including a version reply with an optional
/// trailing epoch word).
pub fn decode_plain_frame(bytes: &[u8]) -> Option<Msg> {
    if bytes.len() >= 7 && (bytes[4] == 100 || bytes[4] == 101) {
        if bytes.len() < 13 {
            return None;
        }
        let size = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
        if size != bytes.len() {
            return None;
        }
        let tag = u16::from_le_bytes(bytes[5..7].try_into().ok()?);
        let msize = u32::from_le_bytes(bytes[7..11].try_into().ok()?);
        let version_len = u16::from_le_bytes(bytes[11..13].try_into().ok()?) as usize;
        let version_end = 13usize.checked_add(version_len)?;
        let extra = bytes.len().checked_sub(version_end)?;
        if extra != 0 && extra != 2 {
            return None;
        }
        let version = bytes.get(13..version_end)?.to_vec();
        return Some(if bytes[4] == 100 {
            Msg::Tversion { tag, msize, version }
        } else {
            Msg::Rversion { tag, msize, version }
        });
    }
    let (message, used) = Msg::decode(bytes)?;
    (used == bytes.len()).then_some(message)
}

/// A qid a bootstrap reply can carry.
pub fn bootstrap_qid() -> Qid {
    Qid::new(Qid::QTAUTH, 0, 1)
}

// -----------------------------------------------------------------------------
// Phase 2 and Phase 3: the sealed `/mnt/cpu` clone and reverse `/mnt/term`
// -----------------------------------------------------------------------------

/// Run the sealed `/mnt/cpu` clone and the generation-1 reverse cutover.
pub fn complete_sealed_bootstrap<RW: Read + Write>(
    secrets: &BootstrapSecrets,
    uname: &str,
    remote_cmd: &str,
    conn: &mut RW,
) -> Result<ReverseTermSession, HandshakeError> {
    let ctl = reverse_ctl(secrets.negotiated_msize, remote_cmd)?;
    complete_sealed_bootstrap_ctl(secrets, uname, &ctl, conn)
}

/// The clone's ctl line for `remote_cmd`: `reverse-aead msize=<M> cmd=<C>\n`.
pub fn reverse_ctl(msize: u32, remote_cmd: &str) -> Result<String, HandshakeError> {
    if remote_cmd.contains('\0') {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    Ok(format!("reverse-aead msize={msize} cmd={remote_cmd}\n"))
}

/// [`complete_sealed_bootstrap`] with the clone's ctl line given whole, for a
/// dialer that also names a working directory or a quoted command.
pub fn complete_sealed_bootstrap_ctl<RW: Read + Write>(
    secrets: &BootstrapSecrets,
    uname: &str,
    ctl: &str,
    conn: &mut RW,
) -> Result<ReverseTermSession, HandshakeError> {
    TerminalBootstrap {
        secret: &secrets.session_secret,
        transcript: &secrets.h0,
        token: &secrets.cap_token,
        peer: secrets.peer_node_id,
        msize: secrets.negotiated_msize,
        identity: TerminalIdentity::Certified,
    }
    .finish(uname, ctl, conn)
}

/// The protected canonical session identity.  Canonical sessions do not carry
/// a legacy numeric mask or a separate legacy principal assertion on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalIdentity {
    Certified,
}

pub struct TerminalBootstrap<'a> {
    pub secret: &'a [u8; 32],
    pub transcript: &'a [u8; 32],
    pub token: &'a [u8; 32],
    pub peer: [u8; 16],
    pub msize: u32,
    pub identity: TerminalIdentity,
}

impl TerminalBootstrap<'_> {
    pub fn finish(
        self,
        uname: &str,
        ctl: &str,
        conn: &mut (impl Read + Write),
    ) -> Result<ReverseTermSession, HandshakeError> {
        let msize = self.msize;
        let mut mux = SealedAeadMux::bootstrap(
            self.secret,
            self.transcript,
            Direction::ClientToServer,
            Direction::ServerToClient,
            msize,
            false,
        );
        let mut tx = vec![0u8; msize as usize];
        let mut rx = vec![0u8; msize as usize];

        // Phase 2a: sealed Tattach("/mnt/cpu") with EXT_CAP_TOKEN.
        let attach = Msg::Tattach {
            tag: BOOTSTRAP_TAG,
            fid: CPU_ROOT_FID,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: b"/mnt/cpu".to_vec(),
        };
        let attach_body = message_body(&attach)?;
        let cap_tlv = Extensions::encode_cap_token(self.token);
        let n = mux.seal(
            MeshLane::Metadata,
            104,
            BOOTSTRAP_TAG,
            [0u8; 8],
            mux::EXT_CAP_TOKEN,
            &cap_tlv,
            &attach_body,
            &mut tx,
        )?;
        write_lane_frame(conn, MeshLane::Metadata, &tx[..n])?;
        let Some((lane, n)) = read_lane_frame(conn, &mut rx, msize)? else {
            return Err(HandshakeError::Io);
        };
        let root_handle = {
            let frame = mux.open(lane, &mut rx[..n])?;
            if frame.header.typ != 105 {
                return Err(HandshakeError::UnexpectedReplyOpcode(frame.header.typ));
            }
            parse_attach_handle(frame.body)?
        };

        // Phase 2b: the 1-RTT Tcompound clone sequence.
        let compound = encode_r9cpu_clone_tcompound(ctl)?;
        let n = mux.seal(
            MeshLane::Control,
            130,
            COMPOUND_TAG,
            root_handle,
            0,
            &[],
            &compound,
            &mut tx,
        )?;
        write_lane_frame(conn, MeshLane::Control, &tx[..n])?;
        let Some((lane, n)) = read_lane_frame(conn, &mut rx, msize)? else {
            return Err(HandshakeError::Io);
        };
        let grant = {
            let frame = mux.open(lane, &mut rx[..n])?;
            if frame.header.typ == 107 {
                return Err(HandshakeError::ServerReturnedRerror);
            }
            if frame.header.typ != 131 {
                return Err(HandshakeError::UnexpectedReplyOpcode(frame.header.typ));
            }
            parse_r9cpu_compound_reply(frame.body)?
        };

        // Phase 3: fresh generation-1 lanes; nothing from generation 0 is
        // accepted after this point.
        let expected_term_cap = mux.cutover_reverse_term(
            self.transcript,
            self.secret,
            grant.cpu_session_id,
            grant.server_epoch,
            &grant.term_cap_nonce,
        )?;

        Ok(ReverseTermSession {
            mux,
            cpu_session_id: grant.cpu_session_id,
            server_epoch: grant.server_epoch,
            peer_node_id: self.peer,
            identity: self.identity,
            expected_term_cap,
            term_attached: false,
        })
    }
}

/// The active role-inverted `/mnt/term` responder.
pub struct ReverseTermSession {
    /// The generation-1 sealed mux.
    pub mux: SealedAeadMux,
    /// The allocated `/mnt/cpu/<sid>` id.
    pub cpu_session_id: u32,
    /// The CPU node's epoch.
    pub server_epoch: u16,
    /// The authenticated CPU node's transport id.
    pub peer_node_id: [u8; 16],
    pub identity: TerminalIdentity,
    /// The per-session reverse-attach capability.
    pub expected_term_cap: [u8; 32],
    /// Whether the opening reverse `Tattach` has arrived.
    pub term_attached: bool,
}

impl Drop for ReverseTermSession {
    fn drop(&mut self) {
        self.mux.zeroize_all();
    }
}

/// A decrypted reverse `T-message` for `r9term-vfs`.
pub struct InboundTermRequest<'a> {
    /// The lane it arrived on.
    pub lane: MeshLane,
    /// The 9P request type.
    pub opcode: u8,
    /// The correlation tag.
    pub tag: u16,
    /// The header's stateful handle.
    pub fid_handle: [u8; 8],
    /// The binary-open marker.
    pub ext_obinary: bool,
    /// The decrypted body.
    pub body: &'a [u8],
}

impl ReverseTermSession {
    /// Open one sealed reverse request, enforcing the session capability on
    /// the opening `Tattach` and on every later frame that presents one.
    pub fn open_inbound_request<'a>(
        &mut self,
        lane: MeshLane,
        packet: &'a mut [u8],
    ) -> Result<Option<InboundTermRequest<'a>>, HandshakeError> {
        let frame = self.mux.open(lane, packet)?;
        let opcode = frame.header.typ;
        if opcode & 1 != 0 || opcode == 106 || !(100..=139).contains(&opcode) {
            return Err(HandshakeError::UnexpectedReplyOpcode(opcode));
        }
        if !self.term_attached {
            if opcode != 104 {
                return Err(HandshakeError::UnexpectedReplyOpcode(opcode));
            }
            let Some(presented) = frame.extensions.cap_token else {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            };
            if !ct_eq(presented, &self.expected_term_cap) {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            }
            self.term_attached = true;
        } else if opcode == 104 {
            let Some(presented) = frame.extensions.cap_token else {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            };
            if !ct_eq(presented, &self.expected_term_cap) {
                return Err(HandshakeError::ReverseAttachCapMismatch);
            }
        } else if let Some(presented) = frame.extensions.cap_token
            && !ct_eq(presented, &self.expected_term_cap)
        {
            return Err(HandshakeError::ReverseAttachCapMismatch);
        }
        Ok(Some(InboundTermRequest {
            lane,
            opcode,
            tag: frame.header.tag,
            fid_handle: frame.header.fid_handle,
            ext_obinary: frame.extensions.obinary,
            body: frame.body,
        }))
    }

    /// Seal one `R-message` produced by `r9term-vfs`.
    pub fn seal_outbound_reply(
        &mut self,
        lane: MeshLane,
        reply_opcode: u8,
        tag: u16,
        body: &[u8],
        out: &mut [u8],
    ) -> Result<usize, HandshakeError> {
        self.mux
            .seal(lane, reply_opcode, tag, [0u8; 8], 0, &[], body, out)
            .map_err(HandshakeError::Mux)
    }

    /// Whether a failure closed the reverse session.
    pub fn is_closed(&self) -> bool {
        self.mux.is_closed()
    }
}

fn message_body(msg: &Msg) -> Result<Vec<u8>, HandshakeError> {
    let bytes = msg.to_vec().ok_or(HandshakeError::MalformedPlainFrame)?;
    if bytes.len() < 7 {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    Ok(bytes[7..].to_vec())
}

fn parse_attach_handle(body: &[u8]) -> Result<[u8; 8], HandshakeError> {
    if body.len() < 21 {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    body[13..21].try_into().map_err(|_| HandshakeError::MalformedPlainFrame)
}

fn encode_r9cpu_clone_tcompound(ctl: &str) -> Result<Vec<u8>, HandshakeError> {
    if ctl.contains('\0') {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    let mut out = Vec::with_capacity(2 + 20 + 6 + 17 + ctl.len() + 17);
    out.extend_from_slice(&4u16.to_le_bytes());
    out.push(110);
    out.extend_from_slice(&CPU_ROOT_FID.to_le_bytes());
    out.extend_from_slice(&CLONE_WORK_FID.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(b"clone");
    out.push(112);
    out.extend_from_slice(&FID_CURRENT.to_le_bytes());
    out.push(2);
    out.push(118);
    out.extend_from_slice(&FID_CURRENT.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    out.extend_from_slice(ctl.as_bytes());
    out.push(116);
    out.extend_from_slice(&FID_CURRENT.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&128u32.to_le_bytes());
    Ok(out)
}

struct ParsedCpuGrant {
    cpu_session_id: u32,
    server_epoch: u16,
    term_cap_nonce: [u8; 16],
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn u8(&mut self) -> Result<u8, HandshakeError> {
        let value = *self.buf.get(self.pos).ok_or(HandshakeError::MalformedR9CpuGrant)?;
        self.pos += 1;
        Ok(value)
    }

    fn u16(&mut self) -> Result<u16, HandshakeError> {
        let bytes = self.bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, HandshakeError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], HandshakeError> {
        let end = self.pos.checked_add(len).ok_or(HandshakeError::MalformedR9CpuGrant)?;
        let bytes = self.buf.get(self.pos..end).ok_or(HandshakeError::MalformedR9CpuGrant)?;
        self.pos = end;
        Ok(bytes)
    }

    fn skip(&mut self, len: usize) -> Result<(), HandshakeError> {
        self.bytes(len).map(drop)
    }
}

fn parse_r9cpu_compound_reply(body: &[u8]) -> Result<ParsedCpuGrant, HandshakeError> {
    let mut reader = Reader::new(body);
    if reader.u16()? != 4 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    if reader.u8()? != 111 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let nwqid = reader.u16()? as usize;
    reader.skip(nwqid * 13)?;
    reader.skip(8)?;
    if reader.u8()? != 113 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    reader.skip(17)?;
    if reader.u8()? != 119 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    reader.skip(4)?;
    if reader.u8()? != 117 {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let len = reader.u32()? as usize;
    let line = reader.bytes(len)?;
    if reader.pos != body.len() || !line.starts_with(R9CPU_ACK_PREFIX) {
        return Err(HandshakeError::MalformedR9CpuGrant);
    }
    let text = core::str::from_utf8(&line[R9CPU_ACK_PREFIX.len()..])
        .map_err(|_| HandshakeError::MalformedR9CpuGrant)?
        .trim();
    let mut sid = None;
    let mut epoch = None;
    let mut nonce = None;
    for token in text.split(' ') {
        let Some((key, value)) = token.split_once('=') else { continue };
        match key {
            "sid" => sid = value.parse::<u32>().ok(),
            "epoch" => epoch = value.parse::<u16>().ok(),
            "nonce" => nonce = parse_hex_16(value),
            _ => {}
        }
    }
    Ok(ParsedCpuGrant {
        cpu_session_id: sid.ok_or(HandshakeError::MalformedR9CpuGrant)?,
        server_epoch: epoch.ok_or(HandshakeError::MalformedR9CpuGrant)?,
        term_cap_nonce: nonce.ok_or(HandshakeError::MalformedR9CpuGrant)?,
    })
}

fn parse_hex_16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Canonical Noise symmetric state (IKpsk2) used by the offline enrolled
/// profile path, which validates the peer against its local credential view
/// before the serving session enforces live revocation.
struct SymmetricState {
    ck: Zeroizing<[u8; 32]>,
    h: [u8; 32],
    k: Option<Zeroizing<[u8; 32]>>,
    n: u64,
}

impl Drop for SymmetricState {
    fn drop(&mut self) {
        self.h.zeroize();
    }
}

impl SymmetricState {
    fn initialize(prologue: &[u8]) -> Self {
        let init_h = pair(noise_ik::NOISE_PROTOCOL_NAME, b"");
        let h = pair(&init_h, prologue);
        Self { ck: Zeroizing::new(init_h), h, k: None, n: 0 }
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.h = pair(&self.h, data);
    }

    fn send_first(
        &mut self,
        dh: &dyn Dh25519,
        ephemeral: &[u8; 32],
        secret: &[u8; 32],
        public: &[u8; 32],
        remote: &[u8; 32],
        out: &mut [u8],
    ) -> Result<(), noise_ik::NoiseError> {
        let e = dh.pubkey_from_secret(ephemeral);
        out[..32].copy_from_slice(&e);
        self.mix_hash(&e);
        self.mix_key(&*dh.dh(ephemeral, remote).ok_or(noise_ik::NoiseError::LowOrderPoint)?);
        self.encrypt_and_hash(public, &mut out[32..96])?;
        self.mix_key(&*dh.dh(secret, remote).ok_or(noise_ik::NoiseError::LowOrderPoint)?);
        Ok(())
    }

    fn second(
        &mut self,
        dh: &dyn Dh25519,
        responder_public: &[u8; 32],
        ee: (&[u8; 32], &[u8; 32]),
        se: (&[u8; 32], &[u8; 32]),
        psk: &[u8; 32],
    ) -> Result<(), noise_ik::NoiseError> {
        self.mix_hash(responder_public);
        self.mix_key(&*dh.dh(ee.0, ee.1).ok_or(noise_ik::NoiseError::LowOrderPoint)?);
        self.mix_key(&*dh.dh(se.0, se.1).ok_or(noise_ik::NoiseError::LowOrderPoint)?);
        self.mix_key_and_hash(psk);
        Ok(())
    }

    fn mix_key(&mut self, ikm: &[u8; 32]) {
        let prk = Zeroizing::new(hkdf_extract(&self.ck[..], ikm));
        let mut next_ck = Zeroizing::new([0u8; 32]);
        let mut next_k = Zeroizing::new([0u8; 32]);
        expand(&prk, b"noise ck", &mut next_ck);
        expand(&prk, b"noise k", &mut next_k);
        self.ck = next_ck;
        self.k = Some(next_k);
        self.n = 0;
    }

    fn mix_key_and_hash(&mut self, psk: &[u8; 32]) {
        let prk = Zeroizing::new(hkdf_extract(&self.ck[..], psk));
        let mut next_ck = Zeroizing::new([0u8; 32]);
        let mut temp_h = Zeroizing::new([0u8; 32]);
        let mut next_k = Zeroizing::new([0u8; 32]);
        expand(&prk, b"noise psk ck", &mut next_ck);
        expand(&prk, b"noise psk h", &mut temp_h);
        expand(&prk, b"noise psk k", &mut next_k);
        self.ck = next_ck;
        self.mix_hash(&temp_h[..]);
        self.k = Some(next_k);
        self.n = 0;
    }

    fn encrypt_and_hash(
        &mut self,
        plaintext: &[u8],
        out_ct_and_tag: &mut [u8],
    ) -> Result<(), noise_ik::NoiseError> {
        let Some(k) = self.k.as_ref() else {
            return Err(noise_ik::NoiseError::InvalidStateTransition);
        };
        if out_ct_and_tag.len() != plaintext.len() + 32 {
            return Err(noise_ik::NoiseError::BufferSizeMismatch);
        }
        let nonce = self.nonce();
        let (ct, tag_out) = out_ct_and_tag.split_at_mut(plaintext.len());
        ct.copy_from_slice(plaintext);
        chacha20_xor(k, &nonce, 1, ct).map_err(|_| noise_ik::NoiseError::BufferSizeMismatch)?;

        let mut mac_subkey = Zeroizing::new([0u8; 32]);
        chacha20_xor(k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| noise_ik::NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let tag = keyed_tag(&mac_subkey, AEAD_LABEL, &digest);
        tag_out.copy_from_slice(&tag);
        self.mix_hash(out_ct_and_tag);
        self.n += 1;
        Ok(())
    }

    fn decrypt_and_hash(
        &mut self,
        ct_and_tag: &[u8],
        out_plain: &mut [u8],
    ) -> Result<(), noise_ik::NoiseError> {
        let Some(k) = self.k.as_ref() else {
            return Err(noise_ik::NoiseError::InvalidStateTransition);
        };
        if ct_and_tag.len() < 32 || out_plain.len() != ct_and_tag.len() - 32 {
            return Err(noise_ik::NoiseError::BufferSizeMismatch);
        }
        let nonce = self.nonce();
        let (ct, wire_tag) = ct_and_tag.split_at(out_plain.len());
        let mut mac_subkey = Zeroizing::new([0u8; 32]);
        chacha20_xor(k, &nonce, 0, &mut mac_subkey[..])
            .map_err(|_| noise_ik::NoiseError::BufferSizeMismatch)?;
        let digest = pair(&self.h, ct);
        let expected = keyed_tag(&mac_subkey, AEAD_LABEL, &digest);
        if !ct_eq(&expected, wire_tag) {
            return Err(noise_ik::NoiseError::MacVerificationFailed);
        }
        out_plain.copy_from_slice(ct);
        chacha20_xor(k, &nonce, 1, out_plain).map_err(|_| noise_ik::NoiseError::BufferSizeMismatch)?;
        self.mix_hash(ct_and_tag);
        self.n += 1;
        Ok(())
    }

    fn split_session_secret(&mut self) -> Zeroizing<[u8; 32]> {
        let mut session = Zeroizing::new([0u8; 32]);
        expand(&self.ck, b"9P2000.aead S_session", &mut session);
        self.ck.zeroize();
        if let Some(k) = &mut self.k {
            k.zeroize();
        }
        session
    }

    fn nonce(&self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&self.n.to_le_bytes());
        nonce
    }
}

fn pair(left: &[u8], right: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(left);
    hasher.update(right);
    hasher.finalize()
}

fn keyed_tag(key: &[u8; 32], domain: &[u8], data: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new_keyed(key);
    hasher.update(domain);
    hasher.update(data);
    hasher.finalize()
}

fn expand(prk: &[u8; 32], info: &[u8], out: &mut [u8; 32]) {
    hkdf_expand(prk, info, out).expect("a 32-byte HKDF-SHA256 expand is within the RFC 5869 limit");
}


#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{
        AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, IssuerId, KeyId,
        Serial, Subject, VerifiedCrl,
    };
    use crypto::key::{DalekEd25519, Ed25519Signer};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const ROOT_ISSUER: [u8; 16] = [0x11; 16];
    const CLIENT_STATIC: [u8; 32] = [0x01; 32];
    const SERVER_STATIC: [u8; 32] = [0x03; 32];
    const PSK: [u8; 32] = [0x09; 32];
    const DOMAIN: &str = "lab.r9";
    const UID: u64 = (1u64 << 53) + 1;
    const WIDE_GID: u64 = (1u64 << 32) + 1;

    fn root() -> RootPin {
        RootPin {
            domain: Domain::from_name(DOMAIN),
            key: AuthorityKey {
                issuer_id: IssuerId::new(ROOT_ISSUER).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
            },
        }
    }

    fn set(ids: &[u64]) -> ds::idset64::IdSet64 {
        ds::idset64::IdSet64::from_sorted_unique(ids).unwrap()
    }

    fn credential(subject: Subject, serial: u64, public: [u8; 32]) -> ParsedCredential {
        let pin = root();
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: pin.domain,
                issuer_id: pin.key.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: pin.key.kid,
            valid_from: 1,
            expires: 100,
            static_x25519_pub: public,
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x55; 32]),
            subject,
        };
        let groups = if matches!(subject, Subject::User(_)) {
            set(&[0, 2, WIDE_GID, UID])
        } else {
            set(&[])
        };
        let leaf = BundledCertificate::sign(fields, &groups, &ROOT_SEED).unwrap();
        ParsedCredential::new(leaf, None).unwrap()
    }

    fn creds() -> EnrolledCredentials {
        let client_pub = X25519.pubkey_from_secret(&CLIENT_STATIC);
        let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
        EnrolledCredentials {
            domain: DOMAIN.to_string(),
            uname: "alice".to_string(),
            local_static_priv: CLIENT_STATIC,
            psk: PSK,
            ephemeral_secret: [0x02; 32],
            nonce_salt: [0x0A; 8],
            user_cred: credential(Subject::User(Uid::new(UID).unwrap()), 701, client_pub)
                .to_bytes()
                .unwrap(),
            gateway_cred: credential(Subject::Node, 7, server_pub).to_bytes().unwrap(),
            root: root(),
            server_pub,
            observed_epoch: 1,
            requested_msize: 65_536,
        }
    }

    fn snapshot_crl() -> (crypto::identity::CrlState, Vec<u8>) {
        let pin = root();
        let fields = crypto::identity::CrlFields { seq: 1, current_epoch: 1, min_valid_epoch: 1 };
        let bytes = fields
            .sign(&pin, &set(&[]), &[], &ROOT_SEED)
            .expect("crl sign");
        let state = crypto::identity::CrlState::restore(
            VerifiedCrl::verify(&bytes, &pin, 1_000_000).unwrap(),
        );
        (state, bytes)
    }

    fn server(listener: TcpListener) {
        let (mut conn, _) = listener.accept().unwrap();
        let mut magic = [0u8; 8];
        conn.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, RAW_MAGIC);
        let read_str = |conn: &mut TcpStream| -> String {
            let mut len = [0u8; 2];
            conn.read_exact(&mut len).unwrap();
            let len = u16::from_le_bytes(len) as usize;
            let mut bytes = vec![0u8; len];
            conn.read_exact(&mut bytes).unwrap();
            String::from_utf8(bytes).unwrap()
        };
        let aname = read_str(&mut conn);
        let uname = read_str(&mut conn);
        assert_eq!((aname.as_str(), uname.as_str()), ("/mnt/cpu", "alice"));
        let mut len = [0u8; 4];
        conn.read_exact(&mut len).unwrap();
        let len = u32::from_le_bytes(len) as usize;
        let mut msg1 = vec![0u8; len];
        conn.read_exact(&mut msg1).unwrap();

        let (state, _) = snapshot_crl();
        let pin = root();
        let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
        let server_cred = credential(Subject::Node, 7, server_pub).to_bytes().unwrap();
        let trust = noise_ik::Trust { pin: &pin, crl: &state, epoch_floor: 1 };
        let token_key = noise_ik::Secret::new([0x44; 32]);
        let server = noise_ik::Server {
            local: noise_ik::Local {
                secret: &SERVER_STATIC,
                psk: &PSK,
                credential: &server_cred,
                trust,
            },
            foreign: None,
            policy: noise_ik::Policy { domain: pin.domain, sequence: 1, provider_slot: 0 },
        };
        let (msg2, _) = server
            .respond(
                1_000_000,
                noise_ik::Secret::new([0x04; 32]),
                token_key,
                &msg1,
                |request| {
                    let peer = request.peer();
                    let certificates =
                        (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
                    request.allow(
                        peer.principal(),
                        certificates,
                        0,
                        1,
                        (pin.domain, peer.granted_groups()),
                    )
                },
            )
            .unwrap();
        let mut reply = vec![0u8];
        reply.extend_from_slice(&(msg2.len() as u32).to_le_bytes());
        reply.extend_from_slice(&msg2);
        conn.write_all(&reply).unwrap();
    }

    #[test]
    fn clone_grant_rejects_bytes_past_the_final_rread_count() {
        let ack = b"OK R9CPU1 sid=7 epoch=4 nonce=0123456789abcdef0123456789abcdef\n";
        let mut reply = vec![4, 0, 111, 1, 0];
        reply.extend_from_slice(&[0; 13 + 8]);
        reply.push(113);
        reply.extend_from_slice(&[0; 17]);
        reply.extend_from_slice(&[119, 1, 0, 0, 0, 117]);
        reply.extend_from_slice(&(ack.len() as u32).to_le_bytes());
        reply.extend_from_slice(ack);
        assert_eq!(parse_r9cpu_compound_reply(&reply).unwrap().cpu_session_id, 7);
        reply.push(0);
        assert!(matches!(
            parse_r9cpu_compound_reply(&reply),
            Err(HandshakeError::MalformedR9CpuGrant)
        ));
    }

    #[test]
    fn loopback_bootstrap_and_cutover_derive() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let join = thread::spawn(move || server(listener));
        let mut conn = TcpStream::connect(addr).unwrap();
        let c = creds();
        let secrets = run_enrolled_phase1(&c, &mut conn).expect("bootstrap");
        assert_eq!(secrets.negotiated_msize, 65_536);
        assert_eq!(secrets.uid, UID);
        assert_eq!(secrets.serial, 701);
        assert_eq!(secrets.effective_groups, vec![0, 2, WIDE_GID, UID]);
        assert_eq!(secrets.peer_node_id, crypto::mac::node_id_from_pubkey(&c.server_pub));
        let cutover = derive_reverse_cutover(&secrets.session_secret, &secrets.h0, 7, 4);
        assert_ne!(cutover.s_role_flip, *secrets.session_secret);
        assert_ne!(cutover.h_rev, secrets.h0);
        join.join().unwrap();
    }

    #[test]
    fn old_credential_magic_and_certificate_version_are_rejected() {
        let mut c = creds();
        c.user_cred[..8].copy_from_slice(b"R9CRED02");
        assert_eq!(
            run_enrolled_phase1(&c, &mut std::io::Cursor::new(Vec::<u8>::new())).unwrap_err(),
            HandshakeError::Credential(CredentialError::Unsupported)
        );
        let mut c = creds();
        let cert_at = 16;
        assert_eq!(&c.user_cred[cert_at..cert_at + 4], b"R9MC");
        c.user_cred[cert_at + 4] = 2;
        assert_eq!(
            run_enrolled_phase1(&c, &mut std::io::Cursor::new(Vec::<u8>::new())).unwrap_err(),
            HandshakeError::Credential(CredentialError::Unsupported)
        );
    }

    #[test]
    fn old_grant_magic_is_rejected() {
        let c = creds();
        let pin = root();
        let user = ParsedCredential::from_bytes(&c.user_cred).unwrap();
        let local_pub = X25519.pubkey_from_secret(&c.local_static_priv);
        let revocations = OfflineRevocations { domain: pin.domain };
        let verified = user.verify(&pin, &local_pub, 1, &revocations).unwrap();
        let mut grant = vec![0u8; 176];
        grant[..8].copy_from_slice(b"R9GRANT2");
        assert_eq!(
            Grant::check(&grant, &verified, pin.domain).err(),
            Some(NoiseError::Grant)
        );
    }

    #[test]
    fn wrong_gateway_key_is_refused_before_dial() {
        let mut c = creds();
        c.server_pub = [0x77; 32];
        assert_eq!(
            run_enrolled_phase1(&c, &mut std::io::Cursor::new(Vec::<u8>::new())).unwrap_err(),
            HandshakeError::EdgeKeyMismatch
        );
    }
}
