//! Composed host check: a stored desktop enrolled profile completes the
//! handshake against the real cpusrv session responder and factotum core.

use std::fs;
use std::io::Cursor;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ::factotum::env::Env;
use ::factotum::keyring::KeyRing;
use ::factotum::rpc::{CoreCtx, FsState, LogBuf, ctl_write, rpc_read, rpc_write};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use cpusrv::pump::{Reader, Writer};
use cpusrv::session::{
    BindFlag, PidNotePoster, SessionConfig as ServerConfig, SessionOs, Shell, ShellSpec,
};
use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
    RoaringSet, SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use meshsession::{LiveCrl, RpcLine, ServerFactotum};
use r9term_desktop::cli::EnrollOptions;
use r9term_desktop::enroll::enroll_interactive;
use r9term_desktop::profile::ProfileStore;
use r9term_desktop::session::{SessionConfig, run_phase1};
use r9term_proto::handshake::complete_sealed_bootstrap;
use r9term_proto::qr_enroll::{
    QR_KIND_OFFLINE_BUNDLE, R9_QR_MAGIC, R9_QR_URI_PREFIX, compute_six_digit_sas,
};

const ROOT_SEED: [u8; 32] = [0x11; 32];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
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
            std::env::temp_dir().join(format!("r9term-cpusrv-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn root_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&ROOT_SEED)
}

fn server_pub() -> [u8; 32] {
    X25519.pubkey_from_secret(&SERVER_STATIC)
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

fn offline_uri(client_pub: [u8; 32], endpoint: &str) -> (String, u32) {
    let user = mint(701, 1001, CertFlags::NODE | CertFlags::USER, 0x05, client_pub);
    let edge = mint(7, 0, CertFlags::NODE, 0, server_pub());
    let mut raw = Vec::new();
    raw.extend_from_slice(&R9_QR_MAGIC);
    raw.push(QR_KIND_OFFLINE_BUNDLE);
    raw.extend_from_slice(&1u16.to_le_bytes());
    raw.extend_from_slice(&root_pub());
    push_lp(&mut raw, DOMAIN);
    raw.extend_from_slice(&user.to_bytes());
    raw.extend_from_slice(&edge.to_bytes());
    push_lp(&mut raw, endpoint);
    raw.extend_from_slice(&PSK);
    let sas = compute_six_digit_sas(&raw);
    (format!("{R9_QR_URI_PREFIX}{}", b64(&raw)), sas)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct TestEnv(u32);

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            *b = self.0 as u8;
        }
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        true
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        fs::read(path).map_err(|e| format!("{path}: {e}"))
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
}

struct Core {
    ring: KeyRing,
    env: TestEnv,
    debug: bool,
    seq: u32,
    log: LogBuf,
    err: String,
    fss: FsState,
}

macro_rules! ctx {
    ($s:ident) => {
        CoreCtx {
            ring: &mut $s.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut $s.debug,
            seqnum: &mut $s.seq,
            log: &mut $s.log,
            last_err: &mut $s.err,
            env: &mut $s.env,
            vault: &mut None,
        }
    };
}

impl Core {
    fn new(seed: u32, keys: &[String]) -> Core {
        let mut c = Core {
            ring: KeyRing::new(),
            env: TestEnv(seed),
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
            fss: FsState::new("glenda".into()),
        };
        for k in keys {
            ctl_write(&mut ctx!(c), k, false).expect("key");
        }
        c
    }
}

impl RpcLine for Core {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        rpc_write(&mut self.fss, line)?;
        let mut out = vec![0u8; 4096];
        let n = rpc_read(&mut self.fss, &mut ctx!(self), &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

fn publish_crl(path: &Path) {
    let s = RoaringSet::from_values([]).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &ROOT_SEED,
        1,
        1,
        0,
        10,
        &hash_auth_domain(DOMAIN),
        &s,
        &u,
    );
    let mut raw = h.to_bytes().to_vec();
    raw.extend_from_slice(&s);
    raw.extend_from_slice(&u);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, raw).unwrap();
    fs::rename(&tmp, path).unwrap();
}

fn server_core(temp: &TempRoot) -> Core {
    use crypto::userdir::SignedUsersHeader;
    let dir = temp.path.join("users");
    fs::create_dir_all(&dir).unwrap();
    let body = b"1001:glenda::\n";
    let sig = SignedUsersHeader::sign(&DalekEd25519, &ROOT_SEED, 1, 1, DOMAIN, body);
    fs::write(dir.join("users"), body).unwrap();
    fs::write(dir.join("users.sig"), sig.to_bytes()).unwrap();
    let keys = vec![
        format!("key proto=mesh_ca dom={DOMAIN} kid=1 epoch=1 pub={}", hex(&root_pub())),
        format!("key proto=mesh_id role=server dom={DOMAIN} !priv={}", hex(&SERVER_STATIC)),
        format!("key proto=mesh_peer dom={DOMAIN} !psk={}", hex(&PSK)),
        format!("key proto=mesh_users dom={DOMAIN} path={}", dir.join("users").display()),
    ];
    Core::new(0x1234_5678, &keys)
}

struct FakeShell;

impl Shell for FakeShell {
    fn pid(&self) -> u32 {
        42
    }
    fn wait(&mut self) -> Result<i32, String> {
        Ok(0)
    }
}

struct FakeSession {
    log: Arc<Mutex<Option<ShellSpec>>>,
}

impl SessionOs for FakeSession {
    type Mountable = UnixStream;
    fn current_user(&mut self) -> String {
        "glenda".into()
    }
    fn capuse(&mut self, _cap: &str) -> Result<(), String> {
        Ok(())
    }
    fn newns(&mut self, _user: &str) -> Result<(), String> {
        Ok(())
    }
    fn pipe(&mut self) -> Result<(Reader, Writer, UnixStream), String> {
        let (a, b) = UnixStream::pair().unwrap();
        Ok((Box::new(a.try_clone().unwrap()), Box::new(a), b))
    }
    fn mount_term(&mut self, _end: UnixStream) -> Result<(), String> {
        Ok(())
    }
    fn exists(&mut self, _path: &str) -> bool {
        false
    }
    fn bind(&mut self, _src: &str, _dst: &str, _flag: BindFlag) -> Result<(), String> {
        Ok(())
    }
    fn nolegacy(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn stage(&mut self, _path: &str, _text: &str) -> Result<(), String> {
        Ok(())
    }
    fn spawn_shell(&mut self, spec: &ShellSpec) -> Result<Box<dyn Shell>, String> {
        *self.log.lock().unwrap() = Some(spec.clone());
        Ok(Box::new(FakeShell))
    }
    fn note_reader(&mut self) -> Option<Reader> {
        None
    }
    fn note_poster(&mut self) -> PidNotePoster {
        Arc::new(|_pid, _note| {})
    }
    fn warn(&mut self, _line: &str) {}
    fn spawn_exportfs(
        &mut self,
        _argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn cpusrv::client::Exported>), String> {
        Err("not used".into())
    }
}

#[test]
fn enrolled_profile_handshakes_with_real_cpusrv_server() {
    let temp = TempRoot::new("enrolled");
    let store = ProfileStore::new(&temp.path);
    let identity = store.prepare_identity("my-mac").unwrap();
    let endpoint = "tcp!127.0.0.1!17010";
    let (uri, sas) = offline_uri(identity.public_key, endpoint);
    let invite = temp.path.join("invite.txt");
    fs::write(&invite, uri.as_bytes()).unwrap();
    let options = EnrollOptions {
        name: "my-mac".into(),
        user: "glenda".into(),
        expected_domain: None,
        uri_file: Some(invite.to_string_lossy().into_owned()),
        sas: Some(sas),
        epoch: None,
        width: 1280,
        height: 800,
        no_connect: true,
    };
    let mut output = Vec::new();
    enroll_interactive(&options, &store, &mut Cursor::new(Vec::new()), &mut output).unwrap();
    fs::remove_file(&invite).unwrap();
    let config = SessionConfig::from_enrolled_profile("my-mac", &store).unwrap();

    let crl_path = temp.path.join("revoked.roar");
    publish_crl(&crl_path);
    let authority =
        InlineAuthorityDir { root_kid: 1, root_ed25519_pub: root_pub(), delegated: None };
    let crl = Arc::new(LiveCrl::open(&crl_path, DOMAIN, authority));
    let server_log = Arc::new(Mutex::new(None));
    let (mut client_net, server_net) = UnixStream::pair().unwrap();

    let log_thread = Arc::clone(&server_log);
    let server = thread::spawn(move || {
        let conn = cpusrv::session::Duplex {
            r: Box::new(server_net.try_clone().unwrap()),
            w: Box::new(server_net),
            close: None,
        };
        let cfg = ServerConfig {
            domain: DOMAIN.into(),
            max_msize: 65_536,
            required_groups: 0x01,
            import_groups: 0,
            export_patterns: None,
            epoch: 1,
            crl_poll: Duration::from_millis(10),
        };
        let mut factotum = ServerFactotum::new(server_core(&temp));
        let mut os = FakeSession { log: Arc::clone(&log_thread) };
        cpusrv::session::start_session(conn, &mut factotum, &cfg, crl, &mut os, 1_000)
            .map(|running| (running.user, running.argv))
    });

    let secrets = run_phase1(&config, &mut client_net).expect("enrolled phase 1");
    assert_eq!(u32::from_le_bytes(secrets.cap_grant.principal_uid_le), 1001);
    assert_eq!(u32::from_le_bytes(secrets.cap_grant.cert_serial_le), 701);
    assert_eq!(u64::from_le_bytes(secrets.cap_grant.groups_mask_le), 0x05);
    assert_eq!(secrets.peer_node_id, node_id_from_pubkey(&server_pub()));
    assert_eq!(secrets.negotiated_msize, 65_536);
    let reverse =
        complete_sealed_bootstrap(&secrets, &config.uname, &config.remote_cmd, &mut client_net);
    let _ = client_net.shutdown(std::net::Shutdown::Both);
    let joined = server.join().unwrap();
    let reverse =
        reverse.unwrap_or_else(|error| panic!("sealed phase 2: {error:?}; server: {joined:?}"));
    assert_ne!(reverse.cpu_session_id, 0);
    assert_eq!(reverse.peer_node_id, node_id_from_pubkey(&server_pub()));
    let (user, argv) = joined.expect("real cpusrv session");
    assert_eq!(user, "glenda");
    assert_eq!(argv, ["/bin/rc", "-lc", "rio"]);
    let spec = server_log.lock().unwrap().clone().expect("shell spawned");
    assert_eq!(spec.env.iter().find(|(k, _)| k == "user").map(|(_, v)| v.as_str()), Some("glenda"));
}
