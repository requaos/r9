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
use crypto::mac::{Blake3, blake3_keyed};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, Dh25519, InitiatorHandshake, MSG1_LEN,
    MSG2_LEN, NoiseError, X25519,
};
use r9_9p::{Msg, NOTAG, Qid, read_message, write_message};

/// The negotiated dialect.
pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
/// The Noise prologue both endpoints use.
pub const NOISE_PROLOGUE: &[u8] = b"9P2000.aead/factotum";
/// The successful reverse-session prefix.
pub const R9CPU_ACK_PREFIX: &[u8] = b"OK R9CPU1 ";

const BOOTSTRAP_TAG: u16 = 1;
const BOOTSTRAP_AFID: u32 = 1;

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

    // Tversion
    let msize = creds.requested_msize.max(16_384);
    let reply = exchange(
        conn,
        &mut transcript,
        Msg::Tversion { tag: NOTAG, msize, version: DIALECT_AEAD.to_vec() },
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

fn exchange<RW: Read + Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    msg: Msg,
) -> Result<Msg, HandshakeError> {
    let mut out = vec![0u8; 4096];
    let n = msg.encode_into(&mut out).ok_or(HandshakeError::MalformedPlainFrame)?;
    transcript.update(&out[..n]);
    write_message(conn, &out[..n]).map_err(|_| HandshakeError::Io)?;
    let bytes =
        read_message(conn, 65536).map_err(|_| HandshakeError::Io)?.ok_or(HandshakeError::Io)?;
    transcript.update(&bytes);
    let (reply, _) = Msg::decode(&bytes).ok_or(HandshakeError::MalformedPlainFrame)?;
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
        let (msg, _) = Msg::decode(&first).unwrap();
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
