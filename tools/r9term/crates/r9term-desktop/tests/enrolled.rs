//! Offline enrollment, restrictive profile storage, and the enrolled
//! Noise_IKpsk2 handshake.

use std::fs;
use std::io::Cursor;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
    NoRevocations, hash_auth_domain,
};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, Dh25519, MSG1_LEN, MSG2_LEN,
    ResponderHandshake, X25519, node_id_from_pubkey,
};
use r9_9p::{Msg, NOTAG, read_message, write_message};
use r9term_desktop::cli::EnrollOptions;
use r9term_desktop::enroll::{enroll_interactive, parse_offline_invite};
use r9term_desktop::profile::{
    CLIENT_KEY_FILE, CONFIG_DIR_ENV, ClientIdentity, ENROLLMENT_FILE, EnrolledProfile, ProfileStore,
};
use r9term_desktop::session::{Login, SessionConfig, run_phase1, validate_config};
use r9term_proto::handshake::{DIALECT_AEAD, NOISE_PROLOGUE, bootstrap_qid, decode_plain_frame};
use r9term_proto::qr_enroll::{
    QR_KIND_OFFLINE_BUNDLE, R9_QR_MAGIC, R9_QR_URI_PREFIX, compute_six_digit_sas,
};

const ROOT_SEED: [u8; 32] = [0x11; 32];
const OTHER_CA_SEED: [u8; 32] = [0x22; 32];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const SERVER_EPHEM: [u8; 32] = [0x04; 32];
const PSK: [u8; 32] = [0x09; 32];
const DOMAIN: &str = "lab.r9";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("r9term-desktop-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn store(&self) -> ProfileStore {
        ProfileStore::new(&self.path)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn root_pub(seed: &[u8; 32]) -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(seed)
}

fn server_pub() -> [u8; 32] {
    X25519.pubkey_from_secret(&SERVER_STATIC)
}

#[allow(clippy::too_many_arguments)]
fn mint(
    signer: &[u8; 32],
    kid: u16,
    serial: u32,
    uid: u32,
    flags: u8,
    groups: u64,
    public: [u8; 32],
    cert_domain: &str,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(cert_domain);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, signer);
    cert
}

fn b64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 0x3F) as usize] as char);
        }
    }
    out
}

fn push_lp(out: &mut Vec<u8>, text: &str) {
    out.push(text.len() as u8);
    out.extend_from_slice(text.as_bytes());
}

fn offline_uri_raw(
    header_domain: &str,
    ca_kid: u16,
    ca_pub: [u8; 32],
    user_cert: MeshCert,
    edge_cert: MeshCert,
    endpoint: &str,
    psk: Option<[u8; 32]>,
) -> (String, u32) {
    let mut raw = Vec::new();
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_OFFLINE_BUNDLE);
    raw.extend_from_slice(&ca_kid.to_le_bytes());
    raw.extend_from_slice(&ca_pub);
    push_lp(&mut raw, header_domain);
    raw.extend_from_slice(&user_cert.to_bytes());
    raw.extend_from_slice(&edge_cert.to_bytes());
    push_lp(&mut raw, endpoint);
    if let Some(psk) = psk {
        raw.extend_from_slice(&psk);
    }
    let sas = compute_six_digit_sas(&raw);
    let uri = format!("{R9_QR_URI_PREFIX}{}", b64(&raw));
    (uri, sas)
}

#[allow(clippy::too_many_arguments)]
fn bundled_uri(
    header_domain: &str,
    cert_domain: &str,
    ca_pub: [u8; 32],
    signer: &[u8; 32],
    ca_kid: u16,
    client_pub: [u8; 32],
    server_key: [u8; 32],
    endpoint: &str,
    psk: Option<[u8; 32]>,
) -> (String, u32) {
    let user = mint(
        signer,
        ca_kid,
        701,
        1001,
        CertFlags::NODE | CertFlags::USER,
        0x05,
        client_pub,
        cert_domain,
    );
    let edge = mint(signer, ca_kid, 7, 0, CertFlags::NODE, 0, server_key, cert_domain);
    offline_uri_raw(header_domain, ca_kid, ca_pub, user, edge, endpoint, psk)
}

fn valid_uri(client_pub: [u8; 32], endpoint: &str) -> (String, u32) {
    bundled_uri(
        DOMAIN,
        DOMAIN,
        root_pub(&ROOT_SEED),
        &ROOT_SEED,
        1,
        client_pub,
        server_pub(),
        endpoint,
        Some(PSK),
    )
}

fn invite_path(temp: &TempRoot, name: &str, uri: &str) -> PathBuf {
    let path = temp.path.join(format!("invite-{name}.txt"));
    fs::write(&path, uri.as_bytes()).unwrap();
    path
}

fn enroll_options(name: &str, path: Option<&Path>, sas: Option<u32>) -> EnrollOptions {
    EnrollOptions {
        name: name.to_string(),
        user: "glenda".to_string(),
        expected_domain: None,
        uri_file: path.map(|path| path.to_string_lossy().into_owned()),
        sas,
        epoch: None,
        width: 1280,
        height: 800,
        no_connect: true,
    }
}

fn make_profile(
    temp: &TempRoot,
    store: &ProfileStore,
    name: &str,
    endpoint: &str,
    psk: [u8; 32],
) -> (ClientIdentity, EnrolledProfile, String, u32) {
    make_profile_for(temp, store, name, endpoint, psk, server_pub())
}

fn make_profile_for(
    temp: &TempRoot,
    store: &ProfileStore,
    name: &str,
    endpoint: &str,
    psk: [u8; 32],
    server_key: [u8; 32],
) -> (ClientIdentity, EnrolledProfile, String, u32) {
    let identity = store.prepare_identity(name).unwrap();
    let (uri, sas) = bundled_uri(
        DOMAIN,
        DOMAIN,
        root_pub(&ROOT_SEED),
        &ROOT_SEED,
        1,
        identity.public_key,
        server_key,
        endpoint,
        Some(psk),
    );
    let path = invite_path(temp, name, &uri);
    let options = enroll_options(name, Some(&path), Some(sas));
    let mut input = Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    let profile = enroll_interactive(&options, store, &mut input, &mut output).unwrap();
    let _ = fs::remove_file(path);
    (identity, profile, uri, sas)
}

fn rewrite_field(path: &Path, field: &str, value: &str) {
    let text = fs::read_to_string(path).unwrap();
    let mut out = String::new();
    let mut replaced = false;
    for line in text.lines() {
        if let Some((key, _)) = line.split_once('=')
            && key == field
        {
            out.push_str(field);
            out.push('=');
            out.push_str(value);
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert!(replaced, "field {field} not found");
    fs::write(path, out).unwrap();
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

struct Captured {
    peer: Option<[u8; 32]>,
    auth: Option<ClientAuthPayload>,
    read_ok: bool,
}

fn read_msg(stream: &mut TcpStream) -> Result<Msg, String> {
    let bytes = read_message(stream, 65_536)
        .map_err(|error| format!("read: {error}"))?
        .ok_or_else(|| "eof".to_string())?;
    decode_plain_frame(&bytes).ok_or_else(|| "malformed plain frame".to_string())
}

fn send_msg(stream: &mut TcpStream, msg: &Msg) -> Result<(), String> {
    let bytes = msg.to_vec().ok_or_else(|| "encode failed".to_string())?;
    write_message(stream, &bytes).map_err(|error| format!("write: {error}"))
}

fn spawn_fake_server(
    listener: TcpListener,
    server_static: [u8; 32],
    server_ephem: [u8; 32],
    psk: [u8; 32],
) -> JoinHandle<Result<Captured, String>> {
    thread::spawn(move || {
        let (mut conn, _) = listener.accept().map_err(|error| format!("accept: {error}"))?;
        conn.set_read_timeout(Some(Duration::from_secs(10))).map_err(|error| error.to_string())?;
        let first = read_msg(&mut conn)?;
        let Msg::Tversion { tag: tversion_tag, .. } = first else {
            return Err("expected Tversion".to_string());
        };
        if tversion_tag != NOTAG {
            return Err("expected Tversion NOTAG".to_string());
        }
        send_msg(
            &mut conn,
            &Msg::Rversion { tag: NOTAG, msize: 65_536, version: DIALECT_AEAD.to_vec() },
        )?;
        let auth_msg = read_msg(&mut conn)?;
        let Msg::Tauth { tag, afid, .. } = auth_msg else {
            return Err("expected Tauth".to_string());
        };
        if afid != 1 {
            return Err("unexpected afid".to_string());
        }
        send_msg(&mut conn, &Msg::Rauth { tag, aqid: bootstrap_qid() })?;
        let write_msg = read_msg(&mut conn)?;
        let Msg::Twrite { tag, fid, offset, data } = write_msg else {
            return Err("expected Twrite".to_string());
        };
        if fid != 1 || offset != 0 || data.len() != MSG1_LEN {
            return Err("malformed Message 1 frame".to_string());
        }
        let msg1: [u8; MSG1_LEN] =
            data.as_slice().try_into().map_err(|_| "bad Message 1 length".to_string())?;
        let mut responder =
            ResponderHandshake::new(&X25519, NOISE_PROLOGUE, server_static, server_ephem, psk);
        let (peer, auth_payload) = match responder.read_msg1(&X25519, &msg1) {
            Ok((peer, auth_payload)) => (peer, auth_payload),
            Err(_) => {
                let _ = send_msg(
                    &mut conn,
                    &Msg::Rerror { tag, ename: b"Noise message 1 refused".to_vec() },
                );
                return Ok(Captured { peer: None, auth: None, read_ok: false });
            }
        };
        let grant = if auth_payload.has_cert() {
            CapGrant {
                cap_token: [0x33; 32],
                principal_uid_le: auth_payload.cert.principal_uid_le,
                cert_serial_le: auth_payload.cert.serial_id_le,
                groups_mask_le: auth_payload.cert.groups_mask_le,
            }
        } else {
            CapGrant {
                cap_token: [0x33; 32],
                principal_uid_le: [0; 4],
                cert_serial_le: [0; 4],
                groups_mask_le: [0; 8],
            }
        };
        let mut msg2 = [0u8; MSG2_LEN];
        responder
            .write_msg2(&X25519, &grant, &mut msg2)
            .map_err(|error| format!("write_msg2: {error:?}"))?;
        send_msg(&mut conn, &Msg::Rwrite { tag, count: data.len() as u32 })?;
        let read_req = read_msg(&mut conn)?;
        let Msg::Tread { tag, count, .. } = read_req else {
            return Err("expected Tread".to_string());
        };
        if count < MSG2_LEN as u32 {
            return Err("short Tread".to_string());
        }
        send_msg(&mut conn, &Msg::Rread { tag, data: msg2.to_vec() })?;
        Ok(Captured { peer: Some(peer), auth: Some(auth_payload), read_ok: true })
    })
}

fn connect_phase1(
    config: &SessionConfig,
    port: u16,
) -> Result<r9term_proto::handshake::BootstrapSecrets, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    run_phase1(config, &mut stream).map_err(|error| error.message().to_string())
}

#[test]
fn enroll_paste_creates_restrictive_profile_and_redacts_secrets() {
    let temp = TempRoot::new("enroll-paste");
    let store = temp.store();
    let identity = store.prepare_identity("my-mac").unwrap();
    let (uri, sas) = valid_uri(identity.public_key, "tcp!127.0.0.1!17010");
    let mut input = Cursor::new(format!("{uri}\ny\n").into_bytes());
    let mut output = Vec::new();
    let options = enroll_options("my-mac", None, None);
    let profile = enroll_interactive(&options, &store, &mut input, &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    let secret_hex = hex(&*identity.static_secret);
    let psk_hex = hex(&PSK);
    assert!(output.contains(&hex(&identity.public_key)));
    assert!(output.contains(&format!("{:03}-{:03}", sas / 1_000, sas % 1_000)));
    assert!(!output.contains(&secret_hex));
    assert!(!output.contains(&psk_hex));

    let dir = store.profile_dir("my-mac").unwrap();
    let enrollment = dir.join(ENROLLMENT_FILE);
    let key_file = dir.join(CLIENT_KEY_FILE);
    let key_bytes = fs::read(&key_file).unwrap();
    assert_eq!(key_bytes, identity.static_secret[..]);
    let enrollment_text = fs::read_to_string(&enrollment).unwrap();
    assert!(!enrollment_text.contains(&secret_hex));
    assert!(enrollment_text.contains(&psk_hex));
    #[cfg(unix)]
    {
        assert_eq!(mode(store.root()), 0o700);
        assert_eq!(mode(&store.root().join("profiles")), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&key_file), 0o600);
        assert_eq!(mode(&enrollment), 0o600);
    }

    let loaded = store.load_enrolled("my-mac").unwrap();
    assert_eq!(loaded.login, profile.login);
    assert_eq!(loaded.login.domain, DOMAIN);
    assert_eq!(loaded.login.uname, "glenda");
    assert_eq!(loaded.login.endpoint, "tcp!127.0.0.1!17010");
    assert_eq!(loaded.login.observed_epoch, 1);
    assert_eq!(loaded.login.ca_kid, 1);
    assert_eq!(loaded.login.ca_ed25519_pub, root_pub(&ROOT_SEED));
    assert_eq!(loaded.login.server_pub, server_pub());
    assert_eq!(&*loaded.login.client_static_secret, &*identity.static_secret);
    assert_eq!(loaded.login.client_cert.static_x25519_pub, identity.public_key);
    assert_eq!(&*loaded.login.psk, &PSK);

    let debug = format!("{:?}", loaded.login);
    assert!(!debug.contains(&secret_hex));
    assert!(!debug.contains(&psk_hex));
    assert!(debug.contains("<redacted>"));
    let config = SessionConfig::from_enrolled_profile("my-mac", &store).unwrap();
    let config_debug = format!("{config:?}");
    assert!(!config_debug.contains(&secret_hex));
    assert!(!config_debug.contains(&psk_hex));
    assert!(matches!(config.login, Login::Enrolled(_)));
    assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 17010));
    assert_eq!((config.uname.as_str(), config.domain.as_str()), ("glenda", DOMAIN));

    let again = store.prepare_identity("my-mac").unwrap();
    assert_eq!(again.public_key, identity.public_key);
    assert_eq!(&*again.static_secret, &*identity.static_secret);
    assert_eq!(fs::read(&key_file).unwrap(), key_bytes);
    let before = fs::metadata(&key_file).unwrap().modified().unwrap();
    let _ = store.load_enrolled("my-mac").unwrap();
    let after = fs::metadata(&key_file).unwrap().modified().unwrap();
    assert_eq!(before, after);
}

#[test]
fn enroll_accepts_uri_file_and_stdin_path_and_refuses_bad_sas() {
    let temp = TempRoot::new("enroll-file");
    let store = temp.store();
    let identity = store.prepare_identity("file-mac").unwrap();
    let (uri, sas) = valid_uri(identity.public_key, "tcp!127.0.0.1!17010");
    let path = invite_path(&temp, "file-mac", &uri);
    let bad_sas = (sas + 1) % 1_000_000;
    let options = enroll_options("file-mac", Some(&path), Some(bad_sas));
    let mut output = Vec::new();
    assert!(
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut output).is_err()
    );
    assert!(store.load_enrolled("file-mac").is_err());
    let options = enroll_options("file-mac", Some(&path), Some(sas));
    let mut output = Vec::new();
    let profile =
        enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut output).unwrap();
    assert_eq!(profile.login.client_cert.static_x25519_pub, identity.public_key);

    let identity_bad = store.prepare_identity("bad-confirm").unwrap();
    let (uri_bad, _sas_bad) = valid_uri(identity_bad.public_key, "tcp!127.0.0.1!17010");
    let mut output = Vec::new();
    let input_bad = format!("{uri_bad}\nno\n");
    let options_bad = enroll_options("bad-confirm", None, None);
    assert!(
        enroll_interactive(
            &options_bad,
            &store,
            &mut Cursor::new(input_bad.into_bytes()),
            &mut output
        )
        .is_err()
    );
    assert!(store.load_enrolled("bad-confirm").is_err());

    let identity2 = store.prepare_identity("path-mac").unwrap();
    let (uri2, sas2) = valid_uri(identity2.public_key, "tcp!127.0.0.1!17010");
    let path2 = invite_path(&temp, "path-mac", &uri2);
    let mut output = Vec::new();
    let input_text = format!("{}\n{:06}\n", path2.display(), sas2);
    let options = enroll_options("path-mac", None, None);
    let mut input = Cursor::new(input_text.into_bytes());
    let profile2 = enroll_interactive(&options, &store, &mut input, &mut output).unwrap();
    assert_eq!(profile2.login.client_cert.static_x25519_pub, identity2.public_key);
    assert!(String::from_utf8(output).unwrap().contains(&hex(&identity2.public_key)));
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(path2);
}

#[test]
fn saved_profile_reconnect_presents_stored_certificate_and_matching_static_secret() {
    let temp = TempRoot::new("handshake-enrolled");
    let store = temp.store();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = format!("tcp!127.0.0.1!{port}");
    let (identity, profile, _uri, _sas) = make_profile(&temp, &store, "my-mac", &endpoint, PSK);
    let dir = store.profile_dir("my-mac").unwrap();
    let key_file = dir.join(CLIENT_KEY_FILE);
    let key_before = fs::read(&key_file).unwrap();
    let mtime_before = fs::metadata(&key_file).unwrap().modified().unwrap();

    let loaded = store.load_enrolled("my-mac").unwrap();
    assert_eq!(loaded.login, profile.login);
    assert_eq!(&*loaded.login.client_static_secret, &*identity.static_secret);
    let config = SessionConfig::from_enrolled_profile("my-mac", &store).unwrap();
    let server = spawn_fake_server(listener, SERVER_STATIC, SERVER_EPHEM, PSK);
    let secrets = connect_phase1(&config, port).expect("enrolled phase1");

    let captured = server.join().unwrap().unwrap();
    assert!(captured.read_ok);
    let auth = captured.auth.expect("auth payload");
    let peer = captured.peer.expect("peer static key");
    let expected_peer = X25519.pubkey_from_secret(&loaded.login.client_static_secret);
    assert_eq!(peer, expected_peer);
    assert_eq!(peer, loaded.login.client_cert.static_x25519_pub);
    assert_ne!(peer, [0u8; 32]);
    assert!(auth.has_cert(), "enrolled login must present its certificate");
    assert_eq!(auth.auth_flags, AUTH_FLAG_HAS_CERT);
    assert_eq!(auth.cert, loaded.login.client_cert);
    assert_ne!(auth.cert, MeshCert::empty());
    assert_eq!(auth.cert.cert_flags, CertFlags::NODE | CertFlags::USER);
    assert_eq!(auth.client_epoch_le, loaded.login.observed_epoch.to_le_bytes());

    let authority =
        InlineAuthorityDir { root_kid: 1, root_ed25519_pub: root_pub(&ROOT_SEED), delegated: None };
    let verified = auth
        .cert
        .verify_chain(
            &DalekEd25519,
            &NoRevocations,
            &authority,
            &hash_auth_domain(DOMAIN),
            CertFlags::NODE | CertFlags::USER,
            1,
            Some(&peer),
        )
        .expect("server accepts the presented client chain");
    assert_eq!(verified.principal_uid, 1001);
    assert_eq!(verified.leaf_serial, 701);
    assert_eq!(verified.effective_groups_mask, 0x05);
    assert_eq!(u32::from_le_bytes(secrets.cap_grant.principal_uid_le), 1001);
    assert_eq!(u32::from_le_bytes(secrets.cap_grant.cert_serial_le), 701);
    assert_eq!(u64::from_le_bytes(secrets.cap_grant.groups_mask_le), 0x05);
    assert_eq!(secrets.peer_node_id, node_id_from_pubkey(&server_pub()));
    assert_eq!(secrets.negotiated_msize, 65_536);
    assert_eq!(fs::read(&key_file).unwrap(), key_before);
    let mtime_after = fs::metadata(&key_file).unwrap().modified().unwrap();
    assert_eq!(mtime_before, mtime_after);
}

fn run_pinned_handshake(psk: [u8; 32]) -> ([u8; 32], ClientAuthPayload, bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = spawn_fake_server(listener, SERVER_STATIC, SERVER_EPHEM, psk);
    let config = SessionConfig {
        host: "127.0.0.1".into(),
        port,
        uname: "glenda".into(),
        domain: DOMAIN.into(),
        login: Login::Pinned { psk, server_pub: server_pub() },
        remote_cmd: "rio".into(),
        msize: 65_536,
    };
    let secrets = connect_phase1(&config, port).expect("pinned phase1");
    assert_eq!(secrets.peer_node_id, node_id_from_pubkey(&server_pub()));
    let captured = server.join().unwrap().unwrap();
    assert!(captured.read_ok);
    let auth = captured.auth.expect("auth payload");
    let peer = captured.peer.expect("peer static key");
    (peer, auth, captured.read_ok)
}

#[test]
fn pinned_handshake_still_sends_random_static_and_empty_certificate() {
    let (peer1, auth1, ok1) = run_pinned_handshake(PSK);
    assert!(ok1);
    assert!(!auth1.has_cert());
    assert_eq!(auth1.auth_flags, 0);
    assert_eq!(auth1.cert, MeshCert::empty());
    assert_eq!(auth1.client_epoch_le, [0, 0]);
    assert_ne!(peer1, [0u8; 32]);
    let (peer2, auth2, ok2) = run_pinned_handshake(PSK);
    assert!(ok2);
    assert!(!auth2.has_cert());
    assert_eq!(auth2.cert, MeshCert::empty());
    assert_ne!(peer1, peer2, "pinned mode generates a fresh static key");
}

#[test]
fn wrong_psk_and_wrong_server_key_are_refused() {
    let temp = TempRoot::new("wrong-psk");
    let store = temp.store();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = format!("tcp!127.0.0.1!{port}");
    let (identity, _profile, _uri, _sas) = make_profile(&temp, &store, "psk-mac", &endpoint, PSK);
    let config = SessionConfig::from_enrolled_profile("psk-mac", &store).unwrap();
    let wrong_psk = [0xAA; 32];
    let server = spawn_fake_server(listener, SERVER_STATIC, SERVER_EPHEM, wrong_psk);
    let error = match connect_phase1(&config, port) {
        Ok(_) => panic!("wrong PSK must be refused"),
        Err(error) => error,
    };
    assert!(error.contains("Noise message 2"), "{error}");
    assert!(!error.contains(&hex(&*identity.static_secret)));
    assert!(!error.contains(&hex(&PSK)));
    let captured = server.join().unwrap().unwrap();
    assert!(captured.read_ok, "Message 1 was presented before Message 2 failed");

    let temp2 = TempRoot::new("wrong-server");
    let store2 = temp2.store();
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port2 = listener2.local_addr().unwrap().port();
    let endpoint2 = format!("tcp!127.0.0.1!{port2}");
    let wrong_static = [0x44; 32];
    let wrong_pub = X25519.pubkey_from_secret(&wrong_static);
    let _ = make_profile_for(&temp2, &store2, "server-mac", &endpoint2, PSK, wrong_pub);
    let config2 = SessionConfig::from_enrolled_profile("server-mac", &store2).unwrap();
    let server2 = spawn_fake_server(listener2, SERVER_STATIC, SERVER_EPHEM, PSK);
    assert!(connect_phase1(&config2, port2).is_err());
    let captured2 = server2.join().unwrap().unwrap();
    assert!(!captured2.read_ok);

    let mut login = store.load_enrolled("psk-mac").unwrap().login;
    login.server_pub = X25519.pubkey_from_secret(&wrong_static);
    assert!(SessionConfig::from_enrolled_login(login).is_err());
}

#[test]
fn malformed_and_tampered_profiles_are_refused() {
    let endpoint = "tcp!127.0.0.1!17010";
    for case in ["server-pub", "ca-pub", "client-key", "malformed"] {
        let temp = TempRoot::new(&format!("tamper-{case}"));
        let store = temp.store();
        let (identity, _profile, _uri, _sas) = make_profile(&temp, &store, "p", endpoint, PSK);
        let dir = store.profile_dir("p").unwrap();
        let enrollment = dir.join(ENROLLMENT_FILE);
        let key_file = dir.join(CLIENT_KEY_FILE);
        match case {
            "server-pub" => rewrite_field(&enrollment, "server_pub", &hex(&[0x77; 32])),
            "ca-pub" => {
                rewrite_field(&enrollment, "ca_ed25519_pub", &hex(&root_pub(&OTHER_CA_SEED)))
            }
            "client-key" => {
                fs::write(&key_file, [0x55; 32]).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            "malformed" => {
                fs::write(&enrollment, b"garbage without equals\n").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&enrollment, fs::Permissions::from_mode(0o600)).unwrap();
                }
            }
            _ => unreachable!(),
        }
        assert!(store.load_enrolled("p").is_err(), "tamper {case} accepted");
        assert!(SessionConfig::from_enrolled_profile("p", &store).is_err());
        let _ = identity;
    }

    let temp = TempRoot::new("wrong-secret");
    let store = temp.store();
    let (identity, profile, _uri, _sas) = make_profile(&temp, &store, "p", endpoint, PSK);
    let mut login = profile.login.clone();
    login.client_static_secret = zeroize::Zeroizing::new([0x66; 32]);
    assert!(SessionConfig::from_enrolled_login(login.clone()).is_err());
    login = profile.login.clone();
    login.endpoint = "tcp!*!17010".into();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    let mut login = profile.login.clone();
    login.uname = String::new();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    let mut login = profile.login.clone();
    login.domain = "other.r9".into();
    assert!(SessionConfig::from_enrolled_login(login).is_err());
    assert_eq!(&*profile.login.client_static_secret, &*identity.static_secret);

    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.domain = "other.r9".into();
    assert!(validate_config(&config).is_err());
    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.uname = "other".into();
    assert!(validate_config(&config).is_err());
    let mut config = SessionConfig::from_enrolled_login(profile.login.clone()).unwrap();
    config.port = 17011;
    assert!(validate_config(&config).is_err());
}

#[test]
fn offline_bundle_validation_refuses_bad_material() {
    let client_pub = X25519.pubkey_from_secret(&[0x21; 32]);
    let (uri, sas) = valid_uri(client_pub, "tcp!10.9.0.1!17010");
    let invite = parse_offline_invite(&uri, None, None).expect("valid bundle");
    assert_eq!(invite.domain, DOMAIN);
    assert_eq!(invite.sas_digits, sas);
    assert_eq!(invite.server_pub, server_pub());
    assert_eq!(&*invite.psk, &PSK);
    assert_eq!(invite.endpoint, "tcp!10.9.0.1!17010");
    assert_eq!(invite.observed_epoch, 1);
    assert_eq!(invite.uid(), 1001);
    assert_eq!(invite.serial(), 701);
    assert_eq!(invite.groups(), 0x05);
    assert_eq!(invite.client_cert.static_x25519_pub, client_pub);
    let debug = format!("{invite:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains(&hex(&PSK)));

    for bad in ["", "garbage", "r9enroll://v1/", "r9enroll://v2/AAAA", "r9enroll://v1/!!!!"] {
        assert!(parse_offline_invite(bad, None, None).is_err(), "{bad}");
    }
    assert!(parse_offline_invite(&uri, Some("other.r9"), None).is_err());
    assert!(parse_offline_invite(&uri, None, Some(0)).is_err());
    assert!(parse_offline_invite(&uri, None, Some(101)).is_err());

    let (wrong_domain, _) = bundled_uri(
        DOMAIN,
        "other.r9",
        root_pub(&ROOT_SEED),
        &ROOT_SEED,
        1,
        client_pub,
        server_pub(),
        "tcp!10.9.0.1!17010",
        Some(PSK),
    );
    assert!(parse_offline_invite(&wrong_domain, None, None).is_err());

    let (wrong_ca, _) = bundled_uri(
        DOMAIN,
        DOMAIN,
        root_pub(&ROOT_SEED),
        &OTHER_CA_SEED,
        1,
        client_pub,
        server_pub(),
        "tcp!10.9.0.1!17010",
        Some(PSK),
    );
    assert!(parse_offline_invite(&wrong_ca, None, None).is_err());

    let (no_psk, _) = bundled_uri(
        DOMAIN,
        DOMAIN,
        root_pub(&ROOT_SEED),
        &ROOT_SEED,
        1,
        client_pub,
        server_pub(),
        "tcp!10.9.0.1!17010",
        None,
    );
    let no_psk_invite = parse_offline_invite(&no_psk, None, None).expect("cert-only bundle");
    assert_eq!(&*no_psk_invite.psk, &[0u8; 32]);

    for endpoint in ["", "tcp!!17010", "tcp!*!17010", "tcp!0.0.0.0!17010", "host:0"] {
        let (bad_endpoint, _) = bundled_uri(
            DOMAIN,
            DOMAIN,
            root_pub(&ROOT_SEED),
            &ROOT_SEED,
            1,
            client_pub,
            server_pub(),
            endpoint,
            Some(PSK),
        );
        assert!(parse_offline_invite(&bad_endpoint, None, None).is_err(), "endpoint {endpoint}");
    }

    let user =
        mint(&ROOT_SEED, 1, 701, 1001, CertFlags::NODE | CertFlags::USER, 0x05, client_pub, DOMAIN);
    let mut edge = mint(&ROOT_SEED, 1, 7, 0, CertFlags::NODE, 0, server_pub(), DOMAIN);
    edge.signature[0] ^= 1;
    let (tampered_edge, _) = offline_uri_raw(
        DOMAIN,
        1,
        root_pub(&ROOT_SEED),
        user,
        edge,
        "tcp!10.9.0.1!17010",
        Some(PSK),
    );
    assert!(parse_offline_invite(&tampered_edge, None, None).is_err());

    let uid0 =
        mint(&ROOT_SEED, 1, 701, 0, CertFlags::NODE | CertFlags::USER, 0x05, client_pub, DOMAIN);
    let edge_ok = mint(&ROOT_SEED, 1, 7, 0, CertFlags::NODE, 0, server_pub(), DOMAIN);
    let (zero_uid, _) = offline_uri_raw(
        DOMAIN,
        1,
        root_pub(&ROOT_SEED),
        uid0,
        edge_ok,
        "tcp!10.9.0.1!17010",
        Some(PSK),
    );
    assert!(parse_offline_invite(&zero_uid, None, None).is_err());

    let edge_x = X25519.pubkey_from_secret(&[0x31; 32]);
    let mut ticket = Vec::new();
    ticket.extend_from_slice(&R9_QR_MAGIC);
    ticket.push(0x01);
    ticket.extend_from_slice(&1u16.to_le_bytes());
    ticket.extend_from_slice(&root_pub(&ROOT_SEED));
    push_lp(&mut ticket, DOMAIN);
    ticket.extend_from_slice(&node_id_from_pubkey(&edge_x));
    ticket.extend_from_slice(&edge_x);
    ticket.extend_from_slice(&[0x55; 32]);
    push_lp(&mut ticket, "tcp!10.0.0.1!564");
    push_lp(&mut ticket, "https://enroll.lab.r9/v1/claim");
    let ticket_uri = format!("{R9_QR_URI_PREFIX}{}", b64(&ticket));
    assert!(parse_offline_invite(&ticket_uri, None, None).is_err());
}

#[test]
fn cli_enroll_no_connect_uses_env_override_without_rotating_key() {
    let temp = TempRoot::new("cli-enroll");
    let store = temp.store();
    let identity = store.prepare_identity("cli-mac").unwrap();
    let (uri, sas) = valid_uri(identity.public_key, "tcp!127.0.0.1!17010");
    let path = invite_path(&temp, "cli-mac", &uri);
    let sas_arg = format!("{:06}", sas);
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_r9term-desktop"))
            .arg("enroll")
            .arg("--name")
            .arg("cli-mac")
            .arg("--uri-file")
            .arg(&path)
            .arg("--sas")
            .arg(&sas_arg)
            .arg("--no-connect")
            .env(CONFIG_DIR_ENV, &temp.path)
            .output()
            .expect("run r9term-desktop enroll")
    };
    let first = run();
    assert!(first.status.success(), "stderr: {}", String::from_utf8_lossy(&first.stderr));
    let stdout = String::from_utf8_lossy(&first.stdout);
    let secret_hex = hex(&*identity.static_secret);
    let psk_hex = hex(&PSK);
    assert!(stdout.contains(&hex(&identity.public_key)));
    assert!(!stdout.contains(&secret_hex));
    assert!(!stdout.contains(&psk_hex));
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(!stderr.contains(&secret_hex));
    assert!(!stderr.contains(&psk_hex));
    let cli_store = ProfileStore::new(&temp.path);
    let key_file = cli_store.profile_dir("cli-mac").unwrap().join(CLIENT_KEY_FILE);
    let key_bytes = fs::read(&key_file).unwrap();
    assert_eq!(key_bytes, identity.static_secret[..]);
    #[cfg(unix)]
    {
        assert_eq!(mode(&temp.path.join("profiles").join("cli-mac")), 0o700);
        assert_eq!(mode(&key_file), 0o600);
    }
    let loaded = cli_store.load_enrolled("cli-mac").unwrap();
    assert_eq!(loaded.login.client_cert.static_x25519_pub, identity.public_key);

    let second = run();
    assert!(second.status.success(), "stderr: {}", String::from_utf8_lossy(&second.stderr));
    let stdout2 = String::from_utf8_lossy(&second.stdout);
    assert!(stdout2.contains(&hex(&identity.public_key)));
    assert!(!stdout2.contains(&secret_hex));
    assert_eq!(fs::read(&key_file).unwrap(), key_bytes);
    let _ = fs::remove_file(path);
}
