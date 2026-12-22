//! rx and rexexec end to end: two real factotum cores, a socket pair for
//! the network, a signed CRL file, and a fake command runner.

use super::*;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::mpsc;
use std::time::Instant;

use ::factotum::env::Env;
use ::factotum::keyring::KeyRing;
use ::factotum::rpc::{CoreCtx, FsState, LogBuf, ctl_write, rpc_read, rpc_write};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
    RoaringSet, SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use r9_cmdlib::auth::mock::RecordingIdentity;

const DOM: &str = "lab.r9";
const CA: [u8; 32] = [0x11; 32];
const CLIENT: [u8; 32] = [0x21; 32];
const SERVER: [u8; 32] = [0x31; 32];
const PSK: [u8; 32] = [0x41; 32];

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
        std::fs::read(path).map_err(|e| format!("{path}: {e}"))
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
    vault: Option<::factotum::vault::VaultSession>,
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
            vault: None,
        };
        for k in keys {
            let mut ctx = c.ctx();
            ctl_write(&mut ctx, k, false).expect("ctl");
        }
        c
    }

    fn ctx(&mut self) -> CoreCtx<'_, TestEnv> {
        CoreCtx {
            ring: &mut self.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut self.debug,
            seqnum: &mut self.seq,
            log: &mut self.log,
            last_err: &mut self.err,
            env: &mut self.env,
            vault: &mut self.vault,
        }
    }
}

impl RpcLine for Core {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        let mut vault = None;
        let mut ctx = CoreCtx {
            ring: &mut self.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut self.debug,
            seqnum: &mut self.seq,
            log: &mut self.log,
            last_err: &mut self.err,
            env: &mut self.env,
            vault: &mut vault,
        };
        rpc_write(&mut self.fss, line)?;
        let mut out = vec![0u8; 4096];
        let n = rpc_read(&mut self.fss, &mut ctx, &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn node() -> String {
    hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER)))
}

/// uid 1001 is glenda, the rexexec process's own user.
const GLENDA: &str = "1001:glenda::\n";

fn server_core() -> Core {
    server_core_users(GLENDA)
}

/// The server's factotum with the signed user directory `users`.
fn server_core_users(users: &str) -> Core {
    use crypto::userdir::SignedUsersHeader;
    let dir = scratch("users");
    let sig = SignedUsersHeader::sign(&DalekEd25519, &CA, 1, 1, DOM, users.as_bytes());
    std::fs::write(dir.join("users"), users).unwrap();
    std::fs::write(dir.join("users.sig"), sig.to_bytes()).unwrap();
    Core::new(
        0x1234_5678,
        &[
            format!(
                "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
                hex(&DalekEd25519.pubkey_from_seed(&CA))
            ),
            format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&SERVER)),
            format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)),
            format!("key proto=mesh_users dom={DOM} path={}", dir.join("users").display()),
        ],
    )
}

fn client_core(flags: u8, groups: u64) -> Core {
    let public = X25519.pubkey_from_secret(&CLIENT);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = 701u32.to_le_bytes();
    cert.principal_uid_le = 1001u32.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOM);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, &CA);
    Core::new(
        0x8765_4321,
        &[
            format!(
                "key proto=mesh_id role=client dom={DOM} !priv={} cert={}",
                hex(&CLIENT),
                hex(&cert.to_bytes())
            ),
            format!(
                "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
                node(),
                hex(&X25519.pubkey_from_secret(&SERVER)),
                hex(&PSK)
            ),
        ],
    )
}

fn scratch(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "nettools-rx-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn publish(path: &Path, seq: u64, serials: &[u32]) {
    let s = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let u = RoaringSet::new().to_bytes();
    let h = SignedCrlHeader::sign_at_epoch(
        &DalekEd25519,
        &CA,
        1,
        seq,
        0,
        10,
        &hash_auth_domain(DOM),
        &s,
        &u,
    );
    let mut raw = h.to_bytes().to_vec();
    raw.extend_from_slice(&s);
    raw.extend_from_slice(&u);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, raw).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

/// A fresh CRL, and its path.
fn crl() -> (Arc<LiveCrl>, PathBuf) {
    let path = scratch("crl").join("revoked.roar");
    publish(&path, 1, &[]);
    let authority = InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&CA),
        delegated: None,
    };
    (Arc::new(LiveCrl::open(&path, DOM, authority)), path)
}

fn method(core: Core, crl: Arc<LiveCrl>) -> NoiseIk {
    let mut once = Some(core);
    NoiseIk {
        dom: DOM.into(),
        rpc: Box::new(move || {
            once.take().map(|c| Box::new(c) as Box<dyn RpcLine>).ok_or_else(|| "used".to_string())
        }),
        crl: Some(crl),
        uname: String::new(),
        keyspec: String::new(),
        dom_root: PathBuf::from("/nonexistent"),
    }
}

/// A domain tree that projects the server's node at 10.0.0.2.
fn tree() -> PathBuf {
    let root = scratch("tree");
    std::fs::create_dir_all(root.join("peers")).unwrap();
    std::fs::write(root.join("peers").join(format!("{}.cert", node())), [0u8; 152]).unwrap();
    std::fs::create_dir_all(root.join("services/cpu/0")).unwrap();
    std::fs::write(
        root.join("services/cpu/0").join(node()),
        format!("node={}\nendpoint=10.0.0.2!17009\nstatus=healthy\nserial=7\n", node()),
    )
    .unwrap();
    root
}

#[derive(Clone, Default)]
struct Seen {
    cmd: Arc<Mutex<Option<String>>>,
}

/// Upper-cases its input to stdout, says `warn` on stderr, exits 3.
struct Upcase(Seen);

impl Runner for Upcase {
    fn run(
        &mut self,
        cmd: &str,
        mut stdin: Box<dyn Read + Send>,
        mut stdout: Box<dyn Write + Send>,
        mut stderr: Box<dyn Write + Send>,
    ) -> i32 {
        *self.0.cmd.lock().unwrap() = Some(cmd.to_string());
        let mut input = Vec::new();
        stdin.read_to_end(&mut input).unwrap();
        stdout.write_all(&input.to_ascii_uppercase()).unwrap();
        stderr.write_all(b"warn\n").unwrap();
        3
    }
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

struct Served {
    status: i32,
    stderr: String,
    id: RecordingIdentity,
}

fn serve(
    mut m: NoiseIk,
    call: UnixStream,
    runner: Box<dyn Runner + Send>,
    hangup: Hangup,
) -> std::thread::JoinHandle<Served> {
    std::thread::spawn(move || {
        let mut runner = runner;
        let mut id = RecordingIdentity::default();
        let mut err = Vec::new();
        let status = rexexec_serve(
            &mut m,
            || Ok((call.try_clone().unwrap(), call)),
            &mut id,
            "glenda",
            &mut *runner,
            hangup,
            Duration::from_millis(10),
            &mut err,
        );
        Served { status, stderr: String::from_utf8(err).unwrap(), id }
    })
}

fn no_hangup() -> Hangup {
    Arc::new(|| {})
}

fn dialer(c: UnixStream) -> impl FnOnce(&str, u16) -> Result<Conversation, String> {
    move |host, port| {
        assert_eq!((host, port), ("10.0.0.2", REXEXEC_PORT));
        Ok((Box::new(c.try_clone().unwrap()), Box::new(c)))
    }
}

#[test]
fn rx_runs_a_command_on_rexexec_over_the_mesh() {
    let (crl, _) = crl();
    let (cs, ss) = UnixStream::pair().unwrap();
    let seen = Seen::default();
    let srv = method(server_core(), Arc::clone(&crl));
    let server = serve(srv, ss, Box::new(Upcase(seen.clone())), no_hangup());

    let mut cli = method(client_core(CertFlags::NODE | CertFlags::USER, 0x1), crl);
    cli.dom_root = tree();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = rx_with(
        &mut cli,
        &args(&["tcp!10.0.0.2", "tr", "a-z", "A-Z"]),
        dialer(cs),
        Box::new(std::io::Cursor::new(b"hello, mesh".to_vec())),
        &mut out,
        &mut err,
    );
    let served = server.join().unwrap();
    assert_eq!(served.stderr, "");
    assert_eq!((status, served.status), (3, 3), "the remote status comes back");
    assert_eq!(out, b"HELLO, MESH");
    assert_eq!(String::from_utf8(err).unwrap(), "warn\n", "stderr stays apart");
    assert_eq!(seen.cmd.lock().unwrap().as_deref(), Some("tr a-z A-Z"));
    assert_eq!(served.id.namespaces, [("glenda".to_string(), None)]);
    assert!(served.id.caps.is_empty(), "already the user: no capability is used");
}

/// The call the server sees, run to its end; nothing must have run.
fn refused(m: NoiseIk, peer: &[u8]) -> Served {
    let (mut cs, ss) = UnixStream::pair().unwrap();
    let seen = Seen::default();
    let server = serve(m, ss, Box::new(Upcase(seen.clone())), no_hangup());
    let _ = cs.write_all(peer);
    let _ = cs.shutdown(std::net::Shutdown::Write);
    let served = server.join().unwrap();
    assert_eq!(served.status, 1);
    assert!(seen.cmd.lock().unwrap().is_none(), "nothing ran");
    assert!(served.id.namespaces.is_empty() && served.id.caps.is_empty());
    served
}

#[test]
fn rexexec_refuses_unauthenticated_ticket_and_anonymous_peers() {
    let (crl, _) = crl();
    for peer in [&b"rm -rf /\0"[..], &b"p9sk1 dom\0echo hi\0"[..], &b"v.2 p9sk1@dom\0"[..], b""] {
        let served = refused(method(server_core(), Arc::clone(&crl)), peer);
        assert!(served.stderr.starts_with("rexexec: "), "{}", served.stderr);
    }
}

fn rx_against(srv: NoiseIk, client: Core) -> (i32, String, Served) {
    let (crl, _) = crl();
    let (cs, ss) = UnixStream::pair().unwrap();
    let seen = Seen::default();
    let server = serve(srv, ss, Box::new(Upcase(seen.clone())), no_hangup());
    let mut cli = method(client, crl);
    cli.keyspec = format!("node={}", node());
    let mut err = Vec::new();
    let status = rx_with(
        &mut cli,
        &args(&["10.0.0.2", "echo"]),
        dialer(cs),
        Box::new(std::io::empty()),
        &mut Vec::new(),
        &mut err,
    );
    let served = server.join().unwrap();
    assert!(seen.cmd.lock().unwrap().is_none(), "nothing ran");
    (status, String::from_utf8(err).unwrap(), served)
}

#[test]
fn rexexec_refuses_node_certs_unlisted_users_and_callers_without_the_group() {
    let (crl, _) = crl();
    let srv = |c: &Arc<LiveCrl>| method(server_core(), Arc::clone(c));
    let (status, err, served) = rx_against(srv(&crl), client_core(CertFlags::NODE, 0x1));
    assert_eq!((status, served.status), (1, 1));
    assert!(err.contains("node certificate"), "{err}");

    let (_, err, _) = rx_against(srv(&crl), client_core(CertFlags::NODE | CertFlags::USER, 0x2));
    assert!(err.contains("lacks required groups 0x1"), "{err}");

    let unlisted = method(server_core_users("1002:bob::\n"), Arc::clone(&crl));
    let (status, err, _) = rx_against(unlisted, client_core(CertFlags::NODE | CertFlags::USER, 1));
    assert_eq!(status, 1);
    assert!(err.contains("no directory entry"), "{err}");
}

#[test]
fn rexexec_switches_the_caller_in_with_factotums_capability() {
    let (crl, _) = crl();
    let (cs, ss) = UnixStream::pair().unwrap();
    let seen = Seen::default();
    let srv = method(server_core_users("1001:alice::\n"), Arc::clone(&crl));
    let server = serve(srv, ss, Box::new(Upcase(seen.clone())), no_hangup());
    let mut cli = method(client_core(CertFlags::NODE | CertFlags::USER, 1), crl);
    cli.keyspec = format!("node={}", node());
    cli.uname = "alice".into();
    let mut out = Vec::new();
    let status = rx_with(
        &mut cli,
        &args(&["-l", "alice", "10.0.0.2", "id"]),
        dialer(cs),
        Box::new(std::io::Cursor::new(b"x".to_vec())),
        &mut out,
        &mut Vec::new(),
    );
    let served = server.join().unwrap();
    assert_eq!((status, out.as_slice()), (3, &b"X"[..]), "{}", served.stderr);
    assert_eq!(served.id.caps.len(), 1);
    assert!(served.id.caps[0].starts_with("glenda@alice@"), "{:?}", served.id.caps);
    assert_eq!(served.id.namespaces, [("alice".to_string(), None)]);
}

#[test]
fn a_stale_crl_refuses_before_any_io() {
    let (_, path) = crl();
    let old = std::time::SystemTime::now() - Duration::from_secs(3 * 86_400);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    let authority = InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&CA),
        delegated: None,
    };
    let stale = Arc::new(LiveCrl::open(&path, DOM, authority));

    let mut opened = false;
    let mut err = Vec::new();
    let status = rexexec_serve(
        &mut method(server_core(), Arc::clone(&stale)),
        || {
            opened = true;
            Ok((std::io::empty(), std::io::sink()))
        },
        &mut RecordingIdentity::default(),
        "glenda",
        &mut Upcase(Seen::default()),
        no_hangup(),
        Duration::from_millis(10),
        &mut err,
    );
    assert_eq!(status, 1);
    assert!(!opened, "the call is never opened");
    assert!(String::from_utf8(err).unwrap().contains("refreshed"));

    let mut dialed = false;
    let mut err = Vec::new();
    let status = rx_with(
        &mut method(client_core(CertFlags::NODE | CertFlags::USER, 1), stale),
        &args(&["10.0.0.2", "echo"]),
        |_, _| {
            dialed = true;
            Err("no".into())
        },
        Box::new(std::io::empty()),
        &mut Vec::new(),
        &mut err,
    );
    assert_eq!(status, 1);
    assert!(!dialed, "rx never dials");
    assert!(String::from_utf8(err).unwrap().contains("refreshed"));
}

/// Waits for the test, then writes once.
struct Held {
    ready: mpsc::Sender<()>,
    go: mpsc::Receiver<()>,
    wrote: Arc<Mutex<Option<bool>>>,
}

impl Runner for Held {
    fn run(
        &mut self,
        _cmd: &str,
        _stdin: Box<dyn Read + Send>,
        mut stdout: Box<dyn Write + Send>,
        _stderr: Box<dyn Write + Send>,
    ) -> i32 {
        stdout.write_all(b"before\n").unwrap();
        self.ready.send(()).unwrap();
        let _ = self.go.recv();
        *self.wrote.lock().unwrap() = Some(stdout.write_all(b"after\n").is_ok());
        0
    }
}

#[test]
fn revoking_the_caller_mid_call_hangs_it_up() {
    let (crl, path) = crl();
    let (cs, ss) = UnixStream::pair().unwrap();
    let (ready_tx, ready) = mpsc::channel();
    let (go, go_rx) = mpsc::channel();
    let wrote = Arc::new(Mutex::new(None));
    let hung = Arc::new(AtomicBool::new(false));
    let h = Arc::clone(&hung);
    let srv = method(server_core(), Arc::clone(&crl));
    let runner = Held { ready: ready_tx, go: go_rx, wrote: Arc::clone(&wrote) };
    let server =
        serve(srv, ss, Box::new(runner), Arc::new(move || h.store(true, Ordering::SeqCst)));

    let client_crl = Arc::clone(&crl);
    let client = std::thread::spawn(move || {
        let mut cli = method(client_core(CertFlags::NODE | CertFlags::USER, 1), client_crl);
        cli.keyspec = format!("node={}", node());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let status = rx_with(
            &mut cli,
            &args(&["10.0.0.2", "cat"]),
            dialer(cs),
            Box::new(std::io::empty()),
            &mut out,
            &mut err,
        );
        (status, out)
    });
    ready.recv_timeout(Duration::from_secs(10)).expect("the call is live");
    publish(&path, 2, &[701]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !hung.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the watch never hung up");
        std::thread::sleep(Duration::from_millis(5));
    }
    go.send(()).unwrap();
    let served = server.join().unwrap();
    let (status, out) = client.join().unwrap();
    assert_eq!(*wrote.lock().unwrap(), Some(false), "nothing passes after the revocation");
    assert_eq!(out, b"before\n", "live before");
    assert_eq!(status, 1, "no exit status crosses a revoked session");
    let _ = served;
}

#[test]
fn rexexec_names_its_domain_from_factotum() {
    let ctl = "key proto=mesh_ca dom=lab.r9 kid=1 pub=00\nkey proto=mesh_id role=server dom=lab.r9 !priv?\n";
    assert_eq!(server_domain(ctl).as_deref(), Some("lab.r9"));
    assert_eq!(server_domain("key proto=mesh_id role=client dom=x\n"), None);
    assert_eq!(dial_parts("tcp!h!1", 9), Ok(("h".into(), 1)));
    assert_eq!(dial_parts("tcp!h", 9), Ok(("h".into(), 9)));
    assert_eq!(dial_parts("h:2", 9), Ok(("h".into(), 2)));
    assert_eq!(dial_parts("h", 9), Ok(("h".into(), 9)));
}

#[test]
fn dial_forms() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = [0u8; 3];
        s.read_exact(&mut buf).unwrap();
        s.write_all(&buf).unwrap();
    });
    let mut s = connect_port(&addr.to_string(), REXEXEC_PORT).unwrap();
    s.write_all(b"abc").unwrap();
    let mut out = [0u8; 3];
    s.read_exact(&mut out).unwrap();
    assert_eq!(&out, b"abc");
    server.join().unwrap();
}
