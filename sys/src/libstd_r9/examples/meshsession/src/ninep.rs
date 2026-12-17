//! The `9P2000.aead` framing of the handshake (cpusrv's Phase 1): a plain
//! `Tversion`, a `Tauth` naming the service's aname, Message 1 in a
//! `Twrite` and Message 2 in an `Rread`, every frame hashed into `H_0`.
//!
//! Neither end touches a long-term private key: the local factotum does the
//! Noise math and returns the session secret and the grant in its `done`.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::mac::Blake3;
use crypto::noise_ik::{CapGrant, MSG1_LEN, MSG2_LEN};
use r9_9p::{Msg, NOTAG, Qid, read_message, write_message};
use r9term_proto::handshake::{
    BootstrapSecrets, DIALECT_AEAD as CLIENT_DIALECT, decode_plain_frame,
};
use zeroize::Zeroizing;

use crate::factotum::InitiatorFactotum;

/// The required dialect.
pub const DIALECT_AEAD: &[u8] = b"9P2000.aead";
/// The factotum `done ` grant length.
pub const FACTOTUM_SERVER_DONE_LEN: usize = 5 + 32 + 32 + 16 + 4 + 4 + 4 + 4 + 8 + 2 + 1;

/// What a factotum grant says about the peer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedClientIdentity {
    pub cap_token: [u8; 32],
    pub peer_node_id: [u8; 16],
    pub principal_uid: u32,
    pub leaf_serial: u32,
    pub delegated_parent_serial: u32,
    pub delegated_parent_uid: u32,
    pub groups_mask: u64,
    pub server_epoch: u16,
    /// The caller's certificate flags (`CertFlags::USER` for a user).
    pub cert_flags: u8,
}

/// What factotum says of the caller once the handshake is done: its
/// `authinfo` name and capability (none for a node certificate) and its
/// `attr` `peergroups`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactotumPeer {
    pub name: Option<String>,
    pub cap: String,
    pub groups: String,
}

/// The local factotum's responder side.
pub trait FactotumRpc {
    /// Start `role=server` for `domain`.
    fn start_server(&mut self, domain: &str) -> Result<(), String>;
    /// Start `role=server`, with `need=user` for an interactive session.
    fn start_server_need(&mut self, domain: &str, need_user: bool) -> Result<(), String> {
        if need_user {
            return Err("this factotum cannot check an interactive user".into());
        }
        self.start_server(domain)
    }
    /// After `done`: the caller's name, capability and groups.
    fn peer(&mut self) -> Result<FactotumPeer, String>;
    /// Feed Message 1 and return Message 2.
    fn write_msg1(&mut self, msg1: &[u8; MSG1_LEN]) -> Result<[u8; MSG2_LEN], String>;
    /// Read the session secret and identity.
    fn read_done(&mut self) -> Result<([u8; 32], AuthenticatedClientIdentity), String>;
}

/// The successful Phase 1 result.
pub struct Phase1Outcome {
    pub h0: [u8; 32],
    pub session_secret: [u8; 32],
    pub negotiated_msize: u32,
    pub uname: String,
    /// The `Tauth` aname, one of the responder's `anames`.
    pub aname: String,
    pub identity: AuthenticatedClientIdentity,
    pub peer: FactotumPeer,
}

impl Phase1Outcome {
    pub(crate) fn mesh_identity(&self) -> crate::MeshIdentity {
        crate::MeshIdentity {
            cap: self.peer.cap.clone(),
            groups: self.peer.groups.clone(),
            ..crate::MeshIdentity::from_grant(self.uname.clone(), &self.identity)
        }
    }
}

impl Drop for Phase1Outcome {
    fn drop(&mut self) {
        self.session_secret.fill(0);
        self.identity.cap_token.fill(0);
        core::hint::black_box(&self.session_secret);
        core::hint::black_box(&self.identity.cap_token);
    }
}

/// The anames cpusrv's `Tauth` may name.
pub const CPU_ANAMES: &[&str] = &["/mnt/cpu", "cpu"];

/// Run the four plain exchanges over `conn` for cpusrv (`/mnt/cpu`).
pub fn run_responder_phase1<RW: Read + Write, F: FactotumRpc>(
    conn: &mut RW,
    factotum: &mut F,
    auth_domain: &str,
    max_msize: u32,
    required_cpu_group_mask: u64,
    server_epoch: u16,
) -> Result<Phase1Outcome, String> {
    run_responder(
        conn,
        factotum,
        auth_domain,
        CPU_ANAMES,
        max_msize,
        required_cpu_group_mask,
        server_epoch,
        false,
        None,
    )
}

/// Run the four plain exchanges over `conn`, the `Tauth` naming one of `anames`.
///
/// The outcome's `uname` is the session user [`crate::derive_user`] takes
/// from factotum's `authinfo` (`interactive` starts factotum `need=user`);
/// the `Tauth` uname is only checked against it.
/// With `crl`, a stale CRL refuses the `Tauth` and a revoked grant the
/// session ([`crate::crl`]).
#[allow(clippy::too_many_arguments)]
pub fn run_responder<RW: Read + Write, F: FactotumRpc>(
    conn: &mut RW,
    factotum: &mut F,
    auth_domain: &str,
    anames: &[&str],
    max_msize: u32,
    required_cpu_group_mask: u64,
    server_epoch: u16,
    interactive: bool,
    crl: Option<&crate::LiveCrl>,
) -> Result<Phase1Outcome, String> {
    let mut transcript = Blake3::new();

    let reply = exchange(conn, &mut transcript)?;
    let Msg::Tversion { tag, msize: cli_msize, version } = reply else {
        return Err("expected plain Tversion(NOTAG)".into());
    };
    if tag != NOTAG || version != DIALECT_AEAD {
        return Err("cpusrv requires the 9P2000.aead dialect".into());
    }
    let negotiated_msize = cli_msize.clamp(16_384, max_msize.max(16_384));
    send_version(
        conn,
        &mut transcript,
        Msg::Rversion { tag: NOTAG, msize: negotiated_msize, version: DIALECT_AEAD.to_vec() },
        server_epoch,
    )?;

    let reply = exchange(conn, &mut transcript)?;
    let Msg::Tauth { tag, afid, uname, aname } = reply else {
        return Err("expected plain Tauth".into());
    };
    let Some(aname) = anames.iter().find(|a| a.as_bytes() == aname.as_slice()) else {
        return Err(format!("unexpected Tauth aname {}", String::from_utf8_lossy(&aname)));
    };
    if let Some(Err(e)) = crl.map(|c| c.admit_new()) {
        send(conn, &mut transcript, Msg::Rerror { tag, ename: e.clone().into_bytes() })?;
        return Err(e);
    }
    if let Err(e) = factotum.start_server_need(auth_domain, interactive) {
        send(conn, &mut transcript, Msg::Rerror { tag, ename: e.clone().into_bytes() })?;
        return Err(e);
    }
    send(conn, &mut transcript, Msg::Rauth { tag, aqid: auth_qid() })?;

    let reply = exchange(conn, &mut transcript)?;
    let Msg::Twrite { tag, fid, offset, data } = reply else {
        return Err("expected plain Twrite(Msg1)".into());
    };
    if fid != afid || offset != 0 || data.len() != MSG1_LEN {
        return Err("malformed Msg1 Twrite".into());
    }
    let msg1: [u8; MSG1_LEN] = data.try_into().map_err(|_| "malformed Msg1 Twrite")?;
    let msg2 = match factotum.write_msg1(&msg1) {
        Ok(msg2) => msg2,
        Err(e) => {
            let why = format!("Eperm: {e}");
            send(conn, &mut transcript, Msg::Rerror { tag, ename: why.clone().into_bytes() })?;
            return Err(why);
        }
    };
    send(conn, &mut transcript, Msg::Rwrite { tag, count: MSG1_LEN as u32 })?;

    let reply = exchange(conn, &mut transcript)?;
    let Msg::Tread { tag, fid, offset, count } = reply else {
        return Err("expected plain Tread(Msg2)".into());
    };
    if fid != afid || offset != 0 || count < MSG2_LEN as u32 {
        return Err("malformed Msg2 Tread".into());
    }
    send(conn, &mut transcript, Msg::Rread { tag, data: msg2.to_vec() })?;

    let (mut session_secret, mut identity) = factotum.read_done()?;
    let peer = factotum.peer()?;
    if let Err(e) = crate::check_grant(crl, &identity) {
        session_secret.fill(0);
        identity.cap_token.fill(0);
        core::hint::black_box(&session_secret);
        core::hint::black_box(&identity.cap_token);
        return Err(e);
    }
    if required_cpu_group_mask != 0
        && (identity.groups_mask & required_cpu_group_mask) != required_cpu_group_mask
    {
        session_secret.fill(0);
        identity.cap_token.fill(0);
        core::hint::black_box(&session_secret);
        core::hint::black_box(&identity.cap_token);
        return Err("Eperm: caller MeshCert lacks the cpu_access group".into());
    }
    let claimed = String::from_utf8(uname).map_err(|_| "non-UTF8 uname".to_string());
    let uname = match claimed.and_then(|c| {
        crate::derive_user(
            identity.principal_uid,
            identity.cert_flags,
            peer.name.as_deref(),
            &c,
            interactive,
        )
    }) {
        Ok(u) => u,
        Err(e) => {
            session_secret.fill(0);
            identity.cap_token.fill(0);
            core::hint::black_box(&session_secret);
            core::hint::black_box(&identity.cap_token);
            return Err(e);
        }
    };

    Ok(Phase1Outcome {
        h0: transcript.finalize(),
        session_secret,
        negotiated_msize,
        uname,
        aname: aname.to_string(),
        identity,
        peer,
    })
}

fn exchange<RW: Read + Write>(conn: &mut RW, transcript: &mut Blake3) -> Result<Msg, String> {
    let bytes = read_message(conn, 65536).map_err(|e| e.to_string())?.ok_or("eof")?;
    transcript.update(&bytes);
    decode_plain_frame(&bytes).ok_or_else(|| "malformed plain frame".into())
}

fn send<RW: Write>(conn: &mut RW, transcript: &mut Blake3, msg: Msg) -> Result<(), String> {
    let mut buf = vec![0u8; 4096];
    let n = msg.encode_into(&mut buf).ok_or("reply does not fit")?;
    transcript.update(&buf[..n]);
    write_message(conn, &buf[..n]).map_err(|e| e.to_string())
}

fn send_version<RW: Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    msg: Msg,
    epoch: u16,
) -> Result<(), String> {
    let mut buf = vec![0u8; 4096];
    let n = msg.encode_into(&mut buf).ok_or("version reply does not fit")?;
    buf[n..n + 2].copy_from_slice(&epoch.to_le_bytes());
    let total = u32::try_from(n + 2).map_err(|_| "version reply too long".to_string())?;
    buf[0..4].copy_from_slice(&total.to_le_bytes());
    transcript.update(&buf[..n + 2]);
    write_message(conn, &buf[..n + 2]).map_err(|e| e.to_string())
}

fn auth_qid() -> Qid {
    Qid::new(Qid::QTAUTH, 0, 1)
}

/// The initiator's auth fid.
const AFID: u32 = 1;

fn client_exchange<RW: Read + Write>(
    conn: &mut RW,
    transcript: &mut Blake3,
    msg: Msg,
) -> Result<Msg, String> {
    let out = msg.to_vec().ok_or("a bootstrap frame the wire cannot say")?;
    transcript.update(&out);
    write_message(conn, &out).map_err(|e| format!("bootstrap write: {e}"))?;
    let bytes = read_message(conn, 65_536)
        .map_err(|e| format!("bootstrap read: {e}"))?
        .ok_or("the server hung up during the bootstrap")?;
    transcript.update(&bytes);
    let reply = decode_plain_frame(&bytes).ok_or("malformed bootstrap reply")?;
    if let Msg::Rerror { ename, .. } = &reply {
        return Err(format!("server: {}", String::from_utf8_lossy(ename)));
    }
    Ok(reply)
}

/// The initiator: Phase 1 over `conn`, `factotum` holding the keys.
pub fn run_initiator_phase1<RW: Read + Write, F: InitiatorFactotum>(
    conn: &mut RW,
    factotum: &mut F,
    keyspec: &str,
    uname: &str,
    aname: &str,
    msize: u32,
) -> Result<BootstrapSecrets, String> {
    let mut transcript = Blake3::new();
    let msize = msize.max(16_384);
    let reply = client_exchange(
        conn,
        &mut transcript,
        Msg::Tversion { tag: NOTAG, msize, version: CLIENT_DIALECT.to_vec() },
    )?;
    let Msg::Rversion { msize: server_msize, version, .. } = reply else {
        return Err("the server did not answer the version".into());
    };
    if version != CLIENT_DIALECT {
        return Err(format!(
            "the server speaks {}, not 9P2000.aead",
            String::from_utf8_lossy(&version)
        ));
    }
    let negotiated_msize = msize.min(server_msize);

    let reply = client_exchange(
        conn,
        &mut transcript,
        Msg::Tauth {
            tag: 1,
            afid: AFID,
            uname: uname.as_bytes().to_vec(),
            aname: aname.as_bytes().to_vec(),
        },
    )?;
    if !matches!(reply, Msg::Rauth { .. }) {
        return Err("the server did not answer the auth".into());
    }

    let msg1 = factotum.start_client(keyspec)?;
    let reply = client_exchange(
        conn,
        &mut transcript,
        Msg::Twrite { tag: 2, fid: AFID, offset: 0, data: msg1.to_vec() },
    )?;
    if !matches!(reply, Msg::Rwrite { count, .. } if count as usize == MSG1_LEN) {
        return Err("the server did not take Message 1".into());
    }
    let reply = client_exchange(
        conn,
        &mut transcript,
        Msg::Tread { tag: 3, fid: AFID, offset: 0, count: MSG2_LEN as u32 },
    )?;
    let Msg::Rread { data, .. } = reply else {
        return Err("the server did not answer Message 2".into());
    };
    let msg2: [u8; MSG2_LEN] =
        data.try_into().map_err(|_| "Message 2 is the wrong length".to_string())?;
    let done = factotum.finish(&msg2)?;
    Ok(BootstrapSecrets {
        session_secret: Zeroizing::new(done.session_secret),
        h0: transcript.finalize(),
        cap_grant: CapGrant {
            cap_token: done.cap_token,
            principal_uid_le: [0; 4],
            cert_serial_le: [0; 4],
            groups_mask_le: [0; 8],
        },
        peer_node_id: done.peer_node_id,
        negotiated_msize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{
        CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
        NoRevocations, hash_auth_domain,
    };
    use crypto::noise_ik::{CapGrant, ResponderHandshake, X25519};
    use crypto::noise_ik::{Dh25519 as _, node_id_from_pubkey};
    use r9term_proto::handshake::{
        TerminalDialCredentials, derive_reverse_cutover, run_initiator_phase1,
    };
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

    fn mint(serial: u32, uid: u32, flags: u8, groups: u64, public: [u8; 32]) -> MeshCert {
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOMAIN);
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &ROOT_SEED);
        cert
    }

    struct MockFactotum {
        responder: Option<ResponderHandshake>,
        identity: Option<AuthenticatedClientIdentity>,
        grant: Option<CapGrant>,
        session_secret: Option<[u8; 32]>,
    }

    impl MockFactotum {
        fn new() -> Self {
            Self { responder: None, identity: None, grant: None, session_secret: None }
        }
    }

    impl FactotumRpc for MockFactotum {
        fn start_server(&mut self, domain: &str) -> Result<(), String> {
            if domain != DOMAIN {
                return Err("wrong domain".into());
            }
            self.responder = Some(ResponderHandshake::new(
                &X25519,
                r9term_proto::handshake::NOISE_PROLOGUE,
                SERVER_STATIC,
                SERVER_EPHEM,
                PSK,
            ));
            Ok(())
        }

        fn write_msg1(&mut self, msg1: &[u8; MSG1_LEN]) -> Result<[u8; MSG2_LEN], String> {
            let responder = self.responder.as_mut().ok_or("not started")?;
            let (peer, auth) = responder.read_msg1(&X25519, msg1).map_err(|e| format!("{e:?}"))?;
            let dir =
                InlineAuthorityDir { root_kid: 1, root_ed25519_pub: root_pub(), delegated: None };
            let user = auth
                .cert
                .verify_chain(
                    &DalekEd25519,
                    &NoRevocations,
                    &dir,
                    &hash_auth_domain(DOMAIN),
                    CertFlags::NODE | CertFlags::USER,
                    1,
                    Some(&peer),
                )
                .map_err(|e| format!("{e:?}"))?;
            let grant = CapGrant {
                cap_token: [0x33; 32],
                principal_uid_le: user.principal_uid.to_le_bytes(),
                cert_serial_le: user.leaf_serial.to_le_bytes(),
                groups_mask_le: user.effective_groups_mask.to_le_bytes(),
            };
            let mut msg2 = [0u8; MSG2_LEN];
            let responder = self.responder.take().expect("started");
            let outcome =
                responder.write_msg2(&X25519, &grant, &mut msg2).map_err(|e| format!("{e:?}"))?;
            self.session_secret = Some(*outcome.session_secret);
            self.identity = Some(AuthenticatedClientIdentity {
                cap_token: grant.cap_token,
                peer_node_id: node_id_from_pubkey(&peer),
                principal_uid: user.principal_uid,
                leaf_serial: user.leaf_serial,
                delegated_parent_serial: user.delegated_parent_serial,
                delegated_parent_uid: user.delegated_parent_uid,
                groups_mask: user.effective_groups_mask,
                server_epoch: 1,
                cert_flags: auth.cert.cert_flags,
            });
            self.grant = Some(grant);
            Ok(msg2)
        }

        fn read_done(&mut self) -> Result<([u8; 32], AuthenticatedClientIdentity), String> {
            Ok((
                self.session_secret.ok_or("no session secret")?,
                self.identity.ok_or("no identity")?,
            ))
        }

        fn peer(&mut self) -> Result<FactotumPeer, String> {
            let uid = self.identity.ok_or("no identity")?.principal_uid;
            Ok(FactotumPeer { name: Some(uid.to_string()), ..FactotumPeer::default() })
        }
    }

    fn creds() -> TerminalDialCredentials {
        let client_pub = X25519.pubkey_from_secret(&CLIENT_STATIC);
        let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
        TerminalDialCredentials {
            domain: DOMAIN.to_string(),
            uname: "1001".to_string(),
            remote_cmd: "rio".to_string(),
            local_static_priv: CLIENT_STATIC,
            psk: PSK,
            ephemeral_secret: CLIENT_EPHEM,
            nonce_salt: [0x0A; 8],
            user_cert: mint(701, 1001, CertFlags::NODE | CertFlags::USER, 0x05, client_pub),
            edge_cert: mint(7, 0, CertFlags::NODE, 0, server_pub),
            trust_dir: InlineAuthorityDir {
                root_kid: 1,
                root_ed25519_pub: root_pub(),
                delegated: None,
            },
            observed_epoch: 1,
            requested_msize: 65_536,
        }
    }

    #[test]
    fn client_and_server_bootstrap_agree() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let join = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut factotum = MockFactotum::new();
            run_responder_phase1(&mut conn, &mut factotum, DOMAIN, 65_536, 0x01, 1)
                .expect("responder")
        });
        let mut conn = TcpStream::connect(addr).unwrap();
        let c = creds();
        let client = run_initiator_phase1(&c, &NoRevocations, &mut conn).expect("initiator");
        let server = join.join().unwrap();
        assert_eq!(client.h0, server.h0);
        assert_eq!(server.uname, "1001", "the session user is the certificate's");
        assert_eq!(client.negotiated_msize, server.negotiated_msize);
        assert_eq!(client.session_secret, server.session_secret);
        assert_eq!(client.cap_grant, server.identity.cap_token_grant());
        assert_eq!(client.user.principal_uid, server.identity.principal_uid);
        assert_eq!(client.user.leaf_serial, server.identity.leaf_serial);
        assert_eq!(
            client.peer_node_id,
            node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER_STATIC))
        );
        assert_eq!(
            server.identity.peer_node_id,
            node_id_from_pubkey(&X25519.pubkey_from_secret(&CLIENT_STATIC))
        );
        let cutover = derive_reverse_cutover(&client.session_secret, &client.h0, 7, 4);
        assert_ne!(cutover.h_rev, client.h0);
    }

    trait GrantForTest {
        fn cap_token_grant(&self) -> CapGrant;
    }
    impl GrantForTest for AuthenticatedClientIdentity {
        fn cap_token_grant(&self) -> CapGrant {
            CapGrant {
                cap_token: self.cap_token,
                principal_uid_le: self.principal_uid.to_le_bytes(),
                cert_serial_le: self.leaf_serial.to_le_bytes(),
                groups_mask_le: self.groups_mask.to_le_bytes(),
            }
        }
    }

    #[test]
    fn group_gate_is_enforced() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let join = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut factotum = MockFactotum::new();
            run_responder_phase1(&mut conn, &mut factotum, DOMAIN, 65_536, 0x02, 1)
        });
        let mut conn = TcpStream::connect(addr).unwrap();
        let c = creds();
        let _ = run_initiator_phase1(&c, &NoRevocations, &mut conn);
        assert!(join.join().unwrap().is_err());
    }
}
