//! The `r9cpu` initiator: plain 9P bootstrap, `Noise_IKpsk2` Message 1/2,
//! and the generation-1 role-cutover key derivation.
//!
//! This is the host-testable protocol core.  It owns no socket and adds no
//! syscall; the Android service hands it a `Read + Write` connection.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::cert::{
    CertError, CertFlags, CrlChecker, DalekEd25519, InlineAuthorityDir, MeshCert,
    VerifiedChainOutcome, hash_auth_domain,
};
use crypto::lane::{Direction, MeshLane};
use crypto::mac::{Blake3, blake3_keyed};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, Dh25519, InitiatorHandshake, MSG1_LEN,
    MSG2_LEN, NoiseError, X25519,
};
use r9_9p::{Msg, NOFID, NOTAG, Qid, read_message, write_message};
use zeroize::Zeroizing;

use crate::mux::{self, Extensions, MuxError, SealedAeadMux, read_lane_frame, write_lane_frame};

/// The negotiated dialect.
pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
/// The Noise prologue both endpoints use.
pub const NOISE_PROLOGUE: &[u8] = b"9P2000.aead/factotum";
/// The successful reverse-session prefix.
pub const R9CPU_ACK_PREFIX: &[u8] = b"OK R9CPU1 ";

const BOOTSTRAP_TAG: u16 = 1;
const BOOTSTRAP_AFID: u32 = 1;
const CPU_ROOT_FID: u32 = 2;
const CLONE_WORK_FID: u32 = 3;
const COMPOUND_TAG: u16 = 2;
const FID_CURRENT: u32 = 0xFFFF_FFFE;

/// The credentials a scanned invitation yields.
pub struct TerminalDialCredentials {
    /// The auth domain.
    pub domain: String,
    /// The remote Plan 9 username.
    pub uname: String,
    /// The command to launch on the CPU server.
    pub remote_cmd: String,
    /// The domain-unique X25519 private key.
    pub local_static_priv: [u8; 32],
    /// The domain PSK, or zeros in certificate-only mode.
    pub psk: [u8; 32],
    /// A fresh ephemeral scalar.
    pub ephemeral_secret: [u8; 32],
    /// Fresh per-mount entropy.
    pub nonce_salt: [u8; 8],
    /// The user's `NODE | USER` certificate.
    pub user_cert: MeshCert,
    /// The entry gateway's `NODE` certificate.
    pub edge_cert: MeshCert,
    /// The root and optional delegated authority.
    pub trust_dir: InlineAuthorityDir,
    /// The observed domain epoch.
    pub observed_epoch: u16,
    /// The requested plain-frame size.
    pub requested_msize: u32,
}

impl Drop for TerminalDialCredentials {
    fn drop(&mut self) {
        self.local_static_priv.fill(0);
        self.psk.fill(0);
        self.ephemeral_secret.fill(0);
    }
}

/// A refused bootstrap.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HandshakeError {
    /// A certificate chain or its CRL check failed.
    Cert(CertError),
    /// The server is not the QR-pinned gateway.
    EdgeKeyMismatch,
    /// The server answered another dialect or msize.
    VersionDowngradeRejected,
    /// A plain 9P reply was malformed.
    MalformedPlainFrame,
    /// The server answered an error.
    ServerReturnedRerror,
    /// `Msg2` did not decrypt.
    Noise(NoiseError),
    /// The grant names another principal, serial or group mask.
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

impl From<CertError> for HandshakeError {
    fn from(e: CertError) -> Self {
        Self::Cert(e)
    }
}

impl From<NoiseError> for HandshakeError {
    fn from(e: NoiseError) -> Self {
        Self::Noise(e)
    }
}

impl From<MuxError> for HandshakeError {
    fn from(e: MuxError) -> Self {
        Self::Mux(e)
    }
}

/// What the bootstrap authenticates.
#[derive(Clone, Debug)]
pub struct Phase1Outcome {
    /// The Noise session secret.
    pub session_secret: [u8; 32],
    /// The transcript hash over every plain frame.
    pub h0: [u8; 32],
    /// The grant carried in Message 2.
    pub cap_grant: CapGrant,
    /// The server's transport NodeId.
    pub peer_node_id: [u8; 16],
    /// The negotiated plain-frame size.
    pub negotiated_msize: u32,
    /// The verified user chain.
    pub user: VerifiedChainOutcome,
    /// The verified gateway chain.
    pub edge: VerifiedChainOutcome,
}

impl Drop for Phase1Outcome {
    fn drop(&mut self) {
        self.session_secret.fill(0);
    }
}

/// The generation-1 keys a reversed session starts from.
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

/// Verify the certificates before any frame is written.
pub fn verify_dial_credentials(
    creds: &TerminalDialCredentials,
    crl: &impl CrlChecker,
    current_epoch: u16,
) -> Result<(VerifiedChainOutcome, VerifiedChainOutcome), HandshakeError> {
    if (creds.edge_cert.cert_flags & CertFlags::NODE) == 0
        || creds.edge_cert.static_x25519_pub == [0u8; 32]
    {
        return Err(HandshakeError::EdgeKeyMismatch);
    }
    let local_pub = X25519.pubkey_from_secret(&creds.local_static_priv);
    let domain_hash = hash_auth_domain(&creds.domain);
    let user = creds.user_cert.verify_chain(
        &DalekEd25519,
        crl,
        &creds.trust_dir,
        &domain_hash,
        CertFlags::NODE | CertFlags::USER,
        current_epoch,
        Some(&local_pub),
    )?;
    let edge = creds.edge_cert.verify_chain(
        &DalekEd25519,
        crl,
        &creds.trust_dir,
        &domain_hash,
        CertFlags::NODE,
        current_epoch,
        None,
    )?;
    Ok((user, edge))
}

/// Run Phase 1 over a connected stream.
pub fn run_initiator_phase1<RW: Read + Write>(
    creds: &TerminalDialCredentials,
    crl: &impl CrlChecker,
    conn: &mut RW,
) -> Result<Phase1Outcome, HandshakeError> {
    let (user, edge) = verify_dial_credentials(creds, crl, creds.observed_epoch)?;
    let mut transcript = Blake3::new();

    // Tversion: the D-05 optional epoch rides after the dialect and is
    // absorbed whole into H_0.
    let msize = creds.requested_msize.max(16_384);
    let reply = exchange_version(
        conn,
        &mut transcript,
        Msg::Tversion { tag: NOTAG, msize, version: DIALECT_AEAD.to_vec() },
        creds.observed_epoch,
    )?;
    let Msg::Rversion { msize: server_msize, version, .. } = reply else {
        return Err(reply_error(reply));
    };
    if version != DIALECT_AEAD {
        return Err(HandshakeError::VersionDowngradeRejected);
    }
    let negotiated_msize = msize.min(server_msize);

    // Tauth
    let reply = exchange(
        conn,
        &mut transcript,
        Msg::Tauth {
            tag: BOOTSTRAP_TAG,
            afid: BOOTSTRAP_AFID,
            uname: creds.uname.as_bytes().to_vec(),
            aname: b"/mnt/cpu".to_vec(),
        },
    )?;
    if !matches!(reply, Msg::Rauth { .. }) {
        return Err(reply_error(reply));
    }

    // Twrite(Msg1)
    let mut handshake = InitiatorHandshake::new(
        &X25519,
        NOISE_PROLOGUE,
        creds.local_static_priv,
        creds.ephemeral_secret,
        creds.edge_cert.static_x25519_pub,
        creds.psk,
    );
    let auth = ClientAuthPayload {
        auth_flags: AUTH_FLAG_HAS_CERT,
        reserved: [0; 3],
        client_epoch_le: creds.observed_epoch.to_le_bytes(),
        mount_flags_le: [0; 2],
        nonce_salt: creds.nonce_salt,
        cert: creds.user_cert,
    };
    let mut msg1 = [0u8; MSG1_LEN];
    handshake.write_msg1(&X25519, &auth, &mut msg1)?;
    let reply = exchange(
        conn,
        &mut transcript,
        Msg::Twrite { tag: 2, fid: BOOTSTRAP_AFID, offset: 0, data: msg1.to_vec() },
    )?;
    match reply {
        Msg::Rwrite { count, .. } if count as usize == MSG1_LEN => {}
        other => return Err(reply_error(other)),
    }

    // Tread(Msg2)
    let reply = exchange(
        conn,
        &mut transcript,
        Msg::Tread { tag: 3, fid: BOOTSTRAP_AFID, offset: 0, count: MSG2_LEN as u32 },
    )?;
    let Msg::Rread { data, .. } = reply else {
        return Err(reply_error(reply));
    };
    if data.len() != MSG2_LEN {
        return Err(HandshakeError::MalformedPlainFrame);
    }
    let msg2: [u8; MSG2_LEN] = data.try_into().expect("checked length");
    let outcome = handshake.read_msg2(&X25519, &msg2)?;

    if outcome.cap_grant.principal_uid_le != user.principal_uid.to_le_bytes()
        || outcome.cap_grant.cert_serial_le != user.leaf_serial.to_le_bytes()
        || u64::from_le_bytes(outcome.cap_grant.groups_mask_le) & !user.effective_groups_mask != 0
    {
        return Err(HandshakeError::GrantMismatch);
    }
    if outcome.peer_static_pub != creds.edge_cert.static_x25519_pub {
        return Err(HandshakeError::EdgeKeyMismatch);
    }

    Ok(Phase1Outcome {
        session_secret: *outcome.session_secret,
        h0: transcript.finalize(),
        cap_grant: outcome.cap_grant,
        peer_node_id: outcome.peer_node_id,
        negotiated_msize,
        user,
        edge,
    })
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

/// Decode one plain 9P frame.  The D-05 optional 2-byte epoch after a version
/// string is accepted and ignored here; the caller hashes the whole frame into
/// `H_0` either way.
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

fn exchange<RW: Read + Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    msg: Msg,
) -> Result<Msg, HandshakeError> {
    let out = msg.to_vec().ok_or(HandshakeError::MalformedPlainFrame)?;
    exchange_bytes(conn, transcript, &out)
}

fn exchange_version<RW: Read + Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    msg: Msg,
    epoch: u16,
) -> Result<Msg, HandshakeError> {
    let mut out = msg.to_vec().ok_or(HandshakeError::MalformedPlainFrame)?;
    out.extend_from_slice(&epoch.to_le_bytes());
    let size = u32::try_from(out.len()).map_err(|_| HandshakeError::MalformedPlainFrame)?;
    out[0..4].copy_from_slice(&size.to_le_bytes());
    exchange_bytes(conn, transcript, &out)
}

fn exchange_bytes<RW: Read + Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    out: &[u8],
) -> Result<Msg, HandshakeError> {
    transcript.update(out);
    write_message(conn, out).map_err(|_| HandshakeError::Io)?;
    let bytes =
        read_message(conn, 65536).map_err(|_| HandshakeError::Io)?.ok_or(HandshakeError::Io)?;
    transcript.update(&bytes);
    let reply = decode_plain_frame(&bytes).ok_or(HandshakeError::MalformedPlainFrame)?;
    Ok(reply)
}

fn reply_error(reply: Msg) -> HandshakeError {
    match reply {
        Msg::Rerror { .. } => HandshakeError::ServerReturnedRerror,
        _ => HandshakeError::MalformedPlainFrame,
    }
}

/// A qid a bootstrap reply can carry.
pub fn bootstrap_qid() -> Qid {
    Qid::new(Qid::QTAUTH, 0, 1)
}

// -----------------------------------------------------------------------------
// Phase 2 and Phase 3: the sealed `/mnt/cpu` clone and reverse `/mnt/term`
// -----------------------------------------------------------------------------

/// The authenticated Phase 1 secrets a caller can complete itself.
///
/// Certificate-verifying dialers build this from [`Phase1Outcome`]; a pinned
/// PSK caller that ran the same plain exchange without a certificate can
/// build it directly and share the sealed Phase 2/3 path.
pub struct BootstrapSecrets {
    /// The Noise session secret.
    pub session_secret: Zeroizing<[u8; 32]>,
    /// The transcript hash over every plain frame.
    pub h0: [u8; 32],
    /// The grant carried in Message 2.
    pub cap_grant: CapGrant,
    /// The server's transport NodeId.
    pub peer_node_id: [u8; 16],
    /// The negotiated plain-frame size.
    pub negotiated_msize: u32,
}

impl BootstrapSecrets {
    /// Copy the secrets out of a verified Phase 1 outcome.
    pub fn from_phase1(outcome: &Phase1Outcome) -> Self {
        Self {
            session_secret: Zeroizing::new(outcome.session_secret),
            h0: outcome.h0,
            cap_grant: outcome.cap_grant,
            peer_node_id: outcome.peer_node_id,
            negotiated_msize: outcome.negotiated_msize,
        }
    }
}

/// Drives the complete outbound `r9cpu` bootstrap: the plain `Noise_IKpsk2`
/// exchange, the sealed `/mnt/cpu` attach and 1-RTT clone, then the
/// generation-1 reverse `/mnt/term` cutover.
pub struct R9CpuBootstrapDriver;

impl R9CpuBootstrapDriver {
    /// Run all three phases over one connected stream.
    pub fn run<RW: Read + Write>(
        creds: TerminalDialCredentials,
        crl: &impl CrlChecker,
        conn: &mut RW,
    ) -> Result<ReverseTermSession, HandshakeError> {
        let uname = creds.uname.clone();
        let remote_cmd = creds.remote_cmd.clone();
        let outcome = run_initiator_phase1(&creds, crl, conn)?;
        let secrets = BootstrapSecrets::from_phase1(&outcome);
        drop(outcome);
        drop(creds);
        complete_sealed_bootstrap(&secrets, &uname, &remote_cmd, conn)
    }
}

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
        token: &secrets.cap_grant.cap_token,
        peer: secrets.peer_node_id,
        msize: secrets.negotiated_msize,
        identity: TerminalIdentity::Legacy {
            uid: u32::from_le_bytes(secrets.cap_grant.principal_uid_le),
            groups: u64::from_le_bytes(secrets.cap_grant.groups_mask_le),
        },
    }
    .finish(uname, ctl, conn)
}

/// The protected client RPC returns no numeric UID or membership assertion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalIdentity {
    Legacy { uid: u32, groups: u64 },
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

fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut acc = 0u8;
    for (a, b) in left.iter().zip(right) {
        acc |= a ^ b;
    }
    acc == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{Ed25519Signer, NoRevocations};
    use crypto::noise_ik::{ResponderHandshake, node_id_from_pubkey};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const CLIENT_STATIC: [u8; 32] = [0x01; 32];
    const CLIENT_EPHEM: [u8; 32] = [0x02; 32];
    const SERVER_STATIC: [u8; 32] = [0x03; 32];
    const SERVER_EPHEM: [u8; 32] = [0x04; 32];
    const PSK: [u8; 32] = [0x09; 32];
    const DOMAIN: &str = "lab.r9";

    fn root_pub() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&ROOT_SEED)
    }

    #[allow(clippy::too_many_arguments)]
    fn mint(
        issuer_seed: &[u8; 32],
        issuer_kid: u16,
        serial: u32,
        uid: u32,
        flags: u8,
        groups: u64,
        public: [u8; 32],
        binding: Option<&[u8; 32]>,
    ) -> MeshCert {
        let mut cert = MeshCert::empty();
        cert.version = crypto::cert::MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = issuer_kid.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOMAIN);
        cert.node_id = match binding {
            Some(pubkey) => crypto::cert::authority_binding_id(&public, pubkey),
            None => node_id_from_pubkey(&public),
        };
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, issuer_seed);
        cert
    }

    fn creds() -> TerminalDialCredentials {
        let client_pub = X25519.pubkey_from_secret(&CLIENT_STATIC);
        let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
        let user_cert = mint(
            &ROOT_SEED,
            1,
            701,
            1001,
            CertFlags::NODE | CertFlags::USER,
            0x05,
            client_pub,
            None,
        );
        let edge_cert = mint(&ROOT_SEED, 1, 7, 0, CertFlags::NODE, 0, server_pub, None);
        TerminalDialCredentials {
            domain: DOMAIN.to_string(),
            uname: "alice".to_string(),
            remote_cmd: "rio".to_string(),
            local_static_priv: CLIENT_STATIC,
            psk: PSK,
            ephemeral_secret: CLIENT_EPHEM,
            nonce_salt: [0x0A; 8],
            user_cert,
            edge_cert,
            trust_dir: InlineAuthorityDir {
                root_kid: 1,
                root_ed25519_pub: root_pub(),
                delegated: None,
            },
            observed_epoch: 1,
            requested_msize: 65_536,
        }
    }

    fn server(listener: TcpListenerSentinel) {
        let TcpListenerSentinel { listener } = listener;
        let (mut conn, _) = listener.accept().unwrap();
        let first = read_message(&mut conn, 65536).unwrap().unwrap();
        let msg = decode_plain_frame(&first).unwrap();
        assert!(matches!(msg, Msg::Tversion { .. }));
        send(
            &mut conn,
            Msg::Rversion { tag: NOTAG, msize: 65_536, version: DIALECT_AEAD.to_vec() },
        );

        let bytes = read_message(&mut conn, 65536).unwrap().unwrap();
        let (msg, _) = Msg::decode(&bytes).unwrap();
        let Msg::Tauth { tag, afid, .. } = msg else { panic!("auth") };
        send(&mut conn, Msg::Rauth { tag, aqid: bootstrap_qid() });
        assert_eq!(afid, BOOTSTRAP_AFID);

        let bytes = read_message(&mut conn, 65536).unwrap().unwrap();
        let (msg, _) = Msg::decode(&bytes).unwrap();
        let Msg::Twrite { tag, data, .. } = msg else { panic!("msg1") };
        assert_eq!(data.len(), MSG1_LEN);
        let msg1: [u8; MSG1_LEN] = data.try_into().unwrap();
        let mut responder =
            ResponderHandshake::new(&X25519, NOISE_PROLOGUE, SERVER_STATIC, SERVER_EPHEM, PSK);
        let (peer, auth) = responder.read_msg1(&X25519, &msg1).unwrap();
        assert!(auth.has_cert());
        let domain_hash = hash_auth_domain(DOMAIN);
        let dir = InlineAuthorityDir { root_kid: 1, root_ed25519_pub: root_pub(), delegated: None };
        let user = auth
            .cert
            .verify_chain(
                &DalekEd25519,
                &NoRevocations,
                &dir,
                &domain_hash,
                CertFlags::NODE | CertFlags::USER,
                1,
                Some(&peer),
            )
            .unwrap();
        let grant = CapGrant {
            cap_token: [0x33; 32],
            principal_uid_le: user.principal_uid.to_le_bytes(),
            cert_serial_le: user.leaf_serial.to_le_bytes(),
            groups_mask_le: user.effective_groups_mask.to_le_bytes(),
        };
        let mut msg2 = [0u8; MSG2_LEN];
        let outcome = responder.write_msg2(&X25519, &grant, &mut msg2).unwrap();
        send(&mut conn, Msg::Rwrite { tag, count: MSG1_LEN as u32 });

        let bytes = read_message(&mut conn, 65536).unwrap().unwrap();
        let (msg, _) = Msg::decode(&bytes).unwrap();
        let Msg::Tread { tag, .. } = msg else { panic!("msg2 read") };
        send(&mut conn, Msg::Rread { tag, data: msg2.to_vec() });
        // Hold the session secret where the test can compare it through the grant.
        assert_eq!(outcome.cap_grant, grant);
    }

    fn send(conn: &mut TcpStream, msg: Msg) {
        let mut buf = vec![0u8; 4096];
        let n = msg.encode_into(&mut buf).unwrap();
        write_message(conn, &buf[..n]).unwrap();
    }

    struct TcpListenerSentinel {
        listener: TcpListener,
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
        let join = thread::spawn(move || server(TcpListenerSentinel { listener }));
        let mut conn = TcpStream::connect(addr).unwrap();
        let c = creds();
        let outcome = run_initiator_phase1(&c, &NoRevocations, &mut conn).expect("bootstrap");
        assert_eq!(outcome.negotiated_msize, 65_536);
        assert_eq!(outcome.user.principal_uid, 1001);
        assert_eq!(outcome.user.leaf_serial, 701);
        assert_eq!(outcome.peer_node_id, node_id_from_pubkey(&c.edge_cert.static_x25519_pub));
        let cutover = derive_reverse_cutover(&outcome.session_secret, &outcome.h0, 7, 4);
        assert_ne!(cutover.s_role_flip, outcome.session_secret);
        assert_ne!(cutover.h_rev, outcome.h0);
        join.join().unwrap();
    }

    #[test]
    fn wrong_gateway_key_is_refused_before_dial() {
        let mut c = creds();
        c.edge_cert.static_x25519_pub = [0x77; 32];
        assert_eq!(
            verify_dial_credentials(&c, &NoRevocations, 1),
            Err(HandshakeError::Cert(CertError::NodeIdMismatch))
        );
    }
}
