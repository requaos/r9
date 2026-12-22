//! The cpu client and a cpusrv session end to end on the host: two real
//! factotum cores, a socket pair for the network, a fake exportfs serving
//! a small tree, and a fake kernel mount of `/mnt/term` whose shell reads
//! `/mnt/term/dev/cons` through the sealed lanes.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ::factotum::env::Env;
use ::factotum::keyring::KeyRing;
use ::factotum::rpc::{CoreCtx, FsState, LogBuf, ctl_write, rpc_read, rpc_write};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MESH_CERT_VERSION, MeshCert,
    RoaringSet, SignedCrlHeader, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use meshsession::LiveCrl;
use meshsession::{RpcLine, ServerFactotum};
use r9_9p::{Fid, Handler, Msg, NOFID, NOTAG, Qid, read_message, write_message};

use crate::client::{ClientOpts, ClientOs, Exported, MeshDial};
use crate::notefs::NoteFs;
use crate::pump::{Reader, Writer};
use crate::session::{BindFlag, SessionConfig, SessionOs, Shell, ShellSpec, start_session};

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

mod admission;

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

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- the domain CRL ----

fn publish_crl(path: &std::path::Path, seq: u64, serials: &[u32]) {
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

fn authority() -> InlineAuthorityDir {
    InlineAuthorityDir {
        root_kid: 1,
        root_ed25519_pub: DalekEd25519.pubkey_from_seed(&CA),
        delegated: None,
    }
}

/// A fresh, empty CRL at a new path.
fn live_crl() -> (Arc<LiveCrl>, std::path::PathBuf) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "cpusrv-e2e-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("revoked.roar");
    publish_crl(&path, 1, &[]);
    (Arc::new(LiveCrl::open(&path, DOM, authority())), path)
}

/// The server's factotum, with the signed user directory `users`.
fn server_core(users: Option<&str>) -> Core {
    let mut keys = vec![
        format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
            hex(&DalekEd25519.pubkey_from_seed(&CA))
        ),
        format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&SERVER)),
        format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)),
    ];
    if let Some(body) = users {
        use crypto::userdir::SignedUsersHeader;
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cpusrv-e2e-users-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sig = SignedUsersHeader::sign(&DalekEd25519, &CA, 1, 1, DOM, body.as_bytes());
        std::fs::write(dir.join("users"), body).unwrap();
        std::fs::write(dir.join("users.sig"), sig.to_bytes()).unwrap();
        keys.push(format!("key proto=mesh_users dom={DOM} path={}", dir.join("users").display()));
    }
    Core::new(0x1234_5678, &keys)
}

/// uid 1001 is glenda, the session process's own user.
const GLENDA: Option<&str> = Some("1001:glenda::\n");

fn node() -> String {
    hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER)))
}

fn client_core(groups: u64) -> Core {
    let public = X25519.pubkey_from_secret(&CLIENT);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = CertFlags::NODE | CertFlags::USER;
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

// ---- the fake exportfs: `/dev/cons` and the tree handshake ----

struct Tree {
    cons: Vec<u8>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Handler for Tree {
    type Aux = ();
    fn attach(&mut self, _f: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> r9_9p::Result<Qid> {
        Ok(Qid::new(Qid::QTDIR, 0, 0))
    }
    fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> r9_9p::Result<Qid> {
        match (fid.qid.path, name) {
            (0, b"dev") => Ok(Qid::new(Qid::QTDIR, 0, 1)),
            (1, b"cons") => Ok(Qid::new(Qid::QTFILE, 0, 2)),
            _ => Err("file does not exist".into()),
        }
    }
    fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> r9_9p::Result<usize> {
        if fid.qid.path != 2 {
            return Ok(0);
        }
        let data = self.cons.get(offset as usize..).unwrap_or(&[]);
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
    fn write(&mut self, _fid: &mut Fid<()>, _o: i64, data: &[u8]) -> r9_9p::Result<u32> {
        self.written.lock().unwrap().extend_from_slice(data);
        Ok(data.len() as u32)
    }
}

struct FakeExport(JoinHandle<()>, UnixStream);

impl Exported for FakeExport {
    fn try_wait(&mut self) -> Option<i32> {
        self.0.is_finished().then_some(0)
    }
    fn kill(&mut self) {
        let _ = self.1.shutdown(std::net::Shutdown::Both);
    }
}

#[derive(Default)]
struct Seen {
    exportfs_argv: Vec<String>,
    tree: Vec<u8>,
}

struct FakeClient {
    conn: Option<UnixStream>,
    seen: Arc<Mutex<Seen>>,
    written: Arc<Mutex<Vec<u8>>>,
    /// The domain tree the server's node is looked up in.
    tree: Option<std::path::PathBuf>,
}

impl MeshDial for FakeClient {
    fn dial(&mut self, host: &str, port: u16) -> Result<(Reader, Writer), String> {
        assert_eq!((host, port), ("cpuhost", 17010), "the cpu port");
        let s = self.conn.take().unwrap();
        Ok((Box::new(s.try_clone().unwrap()), Box::new(s)))
    }
    fn factotum(&mut self) -> Result<Box<dyn RpcLine>, String> {
        Ok(Box::new(client_core(0x05)))
    }
    fn user(&mut self) -> String {
        "glenda".into()
    }
    fn dom_root(&mut self, dom: &str) -> std::path::PathBuf {
        assert_eq!(dom, DOM);
        self.tree.clone().unwrap_or_else(|| "/nonexistent".into())
    }
    fn host_addrs(&mut self, host: &str) -> Vec<std::net::IpAddr> {
        assert_eq!(host, "cpuhost");
        vec!["10.0.0.2".parse().unwrap()]
    }
    fn crl_fresh(&mut self, _dom: &str) -> Result<(), String> {
        Ok(())
    }
}

impl ClientOs for FakeClient {
    fn getwd(&mut self) -> Option<String> {
        Some("/usr/glenda/src".into())
    }
    fn mount_notefs(&mut self, _user: &str) -> Option<Arc<NoteFs>> {
        None
    }
    fn spawn_exportfs(
        &mut self,
        argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn Exported>), String> {
        self.seen.lock().unwrap().exportfs_argv = argv.to_vec();
        let (mine, mut theirs) = UnixStream::pair().unwrap();
        let seen = Arc::clone(&self.seen);
        let written = Arc::clone(&self.written);
        let killer = theirs.try_clone().unwrap();
        let t = thread::spawn(move || {
            let mut tree = [0u8; 2];
            theirs.read_exact(&mut tree).unwrap();
            seen.lock().unwrap().tree = tree.to_vec();
            theirs.write_all(b"OK").unwrap();
            let mut h = Tree { cons: b"terminal cons".to_vec(), written };
            let _ = r9_9p::serve(&mut theirs, &mut h);
        });
        Ok((Box::new(mine.try_clone().unwrap()), Box::new(mine), Box::new(FakeExport(t, killer))))
    }
    fn poll_note(&mut self) -> Option<String> {
        None
    }
}

// ---- the fake session process ----

struct FakeShell(JoinHandle<Vec<u8>>);

impl Shell for FakeShell {
    fn pid(&self) -> u32 {
        42
    }
    fn wait(&mut self) -> Result<i32, String> {
        while !self.0.is_finished() {
            thread::sleep(Duration::from_millis(5));
        }
        Ok(0)
    }
}

#[derive(Default)]
struct SessionLog {
    newns: Vec<String>,
    binds: Vec<(String, String, BindFlag)>,
    nolegacy: bool,
    spec: Option<ShellSpec>,
    cons: Option<Vec<u8>>,
    notes: Vec<(u32, String)>,
    caps: Vec<String>,
    /// The shell's one request after the test let it go on.
    after: Option<bool>,
    exportfs: Vec<String>,
}

struct FakeSession {
    exists: HashSet<String>,
    term: Arc<Mutex<Option<UnixStream>>>,
    log: Arc<Mutex<SessionLog>>,
    note_reader: Option<UnixStream>,
    /// Hold the shell open: say it is ready, wait, then make one more request.
    hold: Option<Hold>,
    /// What an importer wrote to the export's tree.
    served: Arc<Mutex<Vec<u8>>>,
}

struct Hold {
    ready: std::sync::mpsc::Sender<()>,
    go: std::sync::mpsc::Receiver<()>,
}

fn rpc(s: &mut UnixStream, m: Msg) -> Msg {
    write_message(s, &m.to_vec().unwrap()).unwrap();
    Msg::decode(&read_message(s, 65_536).unwrap().unwrap()).unwrap().0
}

impl SessionOs for FakeSession {
    type Mountable = UnixStream;
    fn current_user(&mut self) -> String {
        "glenda".into()
    }
    fn capuse(&mut self, cap: &str) -> Result<(), String> {
        self.log.lock().unwrap().caps.push(cap.to_string());
        Ok(())
    }
    fn newns(&mut self, user: &str) -> Result<(), String> {
        self.log.lock().unwrap().newns.push(user.into());
        Ok(())
    }
    fn pipe(&mut self) -> Result<(Reader, Writer, UnixStream), String> {
        let (a, b) = UnixStream::pair().unwrap();
        Ok((Box::new(a.try_clone().unwrap()), Box::new(a), b))
    }
    fn mount_term(&mut self, mut end: UnixStream) -> Result<(), String> {
        let v = rpc(
            &mut end,
            Msg::Tversion { tag: NOTAG, msize: 8192 + 24, version: b"9P2000".to_vec() },
        );
        assert!(matches!(v, Msg::Rversion { .. }), "{v:?}");
        let a = rpc(
            &mut end,
            Msg::Tattach { tag: 1, fid: 1, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] },
        );
        if !matches!(a, Msg::Rattach { .. }) {
            return Err(format!("attach: {a:?}"));
        }
        *self.term.lock().unwrap() = Some(end);
        Ok(())
    }
    fn exists(&mut self, path: &str) -> bool {
        self.exists.contains(path)
    }
    fn bind(&mut self, src: &str, dst: &str, flag: BindFlag) -> Result<(), String> {
        self.log.lock().unwrap().binds.push((src.into(), dst.into(), flag));
        Ok(())
    }
    fn nolegacy(&mut self) -> Result<(), String> {
        self.log.lock().unwrap().nolegacy = true;
        Ok(())
    }
    fn stage(&mut self, _p: &str, _t: &str) -> Result<(), String> {
        Ok(())
    }
    fn spawn_shell(&mut self, spec: &ShellSpec) -> Result<Box<dyn Shell>, String> {
        self.log.lock().unwrap().spec = Some(spec.clone());
        let mut term = self.term.lock().unwrap().take().expect("mounted");
        let log = Arc::clone(&self.log);
        let hold = self.hold.take();
        let t = thread::spawn(move || {
            let w = rpc(
                &mut term,
                Msg::Twalk {
                    tag: 2,
                    fid: 1,
                    newfid: 2,
                    wname: vec![b"dev".to_vec(), b"cons".to_vec()],
                },
            );
            assert!(matches!(w, Msg::Rwalk { ref wqid, .. } if wqid.len() == 2), "{w:?}");
            assert!(matches!(
                rpc(&mut term, Msg::Topen { tag: 3, fid: 2, mode: 2 }),
                Msg::Ropen { .. }
            ));
            let Msg::Rread { data, .. } =
                rpc(&mut term, Msg::Tread { tag: 4, fid: 2, offset: 0, count: 100 })
            else {
                panic!("read")
            };
            let wrote =
                rpc(&mut term, Msg::Twrite { tag: 5, fid: 2, offset: 0, data: b"cpu% ".to_vec() });
            assert_eq!(wrote, Msg::Rwrite { tag: 5, count: 5 });
            log.lock().unwrap().cons = Some(data.clone());
            if let Some(hold) = hold {
                let _ = hold.ready.send(());
                let _ = hold.go.recv();
                let req = Msg::Tread { tag: 6, fid: 2, offset: 0, count: 100 };
                let ok = write_message(&mut term, &req.to_vec().unwrap()).is_ok()
                    && matches!(read_message(&mut term, 65_536), Ok(Some(_)));
                log.lock().unwrap().after = Some(ok);
            }
            data
        });
        Ok(Box::new(FakeShell(t)))
    }
    fn note_reader(&mut self) -> Option<Reader> {
        self.note_reader.take().map(|s| Box::new(s) as Reader)
    }
    fn note_poster(&mut self) -> crate::session::PidNotePoster {
        let log = Arc::clone(&self.log);
        Arc::new(move |pid, note| log.lock().unwrap().notes.push((pid, note.to_string())))
    }
    fn warn(&mut self, _line: &str) {}
    fn spawn_exportfs(
        &mut self,
        argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn Exported>), String> {
        self.log.lock().unwrap().exportfs = argv.to_vec();
        let (mine, mut theirs) = UnixStream::pair().unwrap();
        let killer = theirs.try_clone().unwrap();
        let written = Arc::clone(&self.served);
        let t = thread::spawn(move || {
            let mut h = Tree { cons: b"server cons".to_vec(), written };
            let _ = r9_9p::serve(&mut theirs, &mut h);
        });
        Ok((Box::new(mine.try_clone().unwrap()), Box::new(mine), Box::new(FakeExport(t, killer))))
    }
}

struct Outcome {
    log: Arc<Mutex<SessionLog>>,
    seen: Arc<Mutex<Seen>>,
    written: Arc<Mutex<Vec<u8>>>,
    client: Result<i32, String>,
}

fn run(cmd: Option<&str>, dir_exists: bool, groups_required: u64) -> Outcome {
    run_owned(cmd, dir_exists, groups_required, GLENDA)
}

fn run_owned(
    cmd: Option<&str>,
    dir_exists: bool,
    groups_required: u64,
    users: Option<&'static str>,
) -> Outcome {
    run_full(cmd, dir_exists, groups_required, users, live_crl().0, None, None)
}

fn run_full(
    cmd: Option<&str>,
    dir_exists: bool,
    groups_required: u64,
    users: Option<&'static str>,
    crl: Arc<LiveCrl>,
    hold: Option<Hold>,
    tree: Option<std::path::PathBuf>,
) -> Outcome {
    let (client_net, server_net) = UnixStream::pair().unwrap();
    let (note_w, note_r) = UnixStream::pair().unwrap();
    let log = Arc::new(Mutex::new(SessionLog::default()));
    let mut exists: HashSet<String> = ["/mnt/term/dev".to_string()].into();
    if dir_exists {
        exists.insert("/usr/glenda/src".into());
    }
    let mut os = FakeSession {
        exists,
        term: Arc::new(Mutex::new(None)),
        log: Arc::clone(&log),
        note_reader: if hold.is_some() { None } else { Some(note_r) },
        hold,
        served: Arc::default(),
    };
    let hangup = server_net.try_clone().unwrap();
    let closer = server_net.try_clone().unwrap();
    let server = thread::spawn(move || {
        let close: crate::pump::Hangup = Arc::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        });
        let conn = crate::session::Duplex {
            r: Box::new(server_net.try_clone().unwrap()),
            w: Box::new(server_net),
            close: Some(close),
        };
        let cfg = SessionConfig {
            domain: DOM.into(),
            max_msize: 65_536,
            required_groups: groups_required,
            import_groups: 0x04,
            export_patterns: None,
            epoch: 1,
            crl_poll: Duration::from_millis(10),
        };
        let mut f = ServerFactotum::new(server_core(users));
        let out = start_session(conn, &mut f, &cfg, crl, &mut os, 1_000);
        let status = out.map(|mut running| running.shell.wait());
        let _ = hangup.shutdown(std::net::Shutdown::Both);
        status
    });
    let mut note_w = Some(note_w);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let written = Arc::new(Mutex::new(Vec::new()));
    let mut fake = FakeClient {
        conn: Some(client_net),
        seen: Arc::clone(&seen),
        written: Arc::clone(&written),
        tree: tree.clone(),
    };
    let opts = ClientOpts {
        system: Some("tcp!cpuhost!cpu".into()),
        keyspec: match tree {
            Some(_) => format!("dom={DOM}"),
            None => format!("dom={DOM} node={}", node()),
        },
        cmd: cmd.map(str::to_string),
        // The terminal's user is the directory's name for uid 1001.
        user: users.and_then(|u| u.contains(":alice:").then(|| "alice".to_string())),
        ..ClientOpts::default()
    };
    if let Some(mut w) = note_w.take() {
        w.write_all(b"interrupt").unwrap();
    }
    let client = crate::client::run(&opts, &mut fake);
    drop(fake);
    let _ = server.join().unwrap();
    Outcome { log, seen, written, client }
}

#[test]
fn a_session_runs_harveys_shell_over_the_terminals_cons() {
    let out = run(Some(" echo hi"), true, 0x01);
    assert_eq!(out.client, Ok(0));
    let log = out.log.lock().unwrap();
    let spec = log.spec.clone().expect("the shell ran");
    assert_eq!(spec.argv, ["/bin/rc", "-lc", " echo hi"]);
    assert_eq!(
        spec.env,
        [
            ("service".into(), "cpu".into()),
            ("user".into(), "glenda".into()),
            ("home".into(), "/usr/glenda".into())
        ]
    );
    assert_eq!(spec.dir, "/usr/glenda/src");
    assert_eq!(spec.banner, None);
    assert_eq!(log.newns, ["glenda"]);
    assert_eq!(log.binds, [("/mnt/term/dev".into(), "/dev".into(), BindFlag::Before)]);
    assert!(log.nolegacy);
    assert_eq!(
        log.cons.as_deref(),
        Some(&b"terminal cons"[..]),
        "the terminal's cons, through the sealed lanes"
    );
    assert_eq!(*out.written.lock().unwrap(), b"cpu% ");
    let seen = out.seen.lock().unwrap();
    assert_eq!(seen.tree, b"/\0", "Harvey's tree string");
    assert_eq!(seen.exportfs_argv, ["/bin/exportfs", "-m", "65456"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    drop(log);
    loop {
        let notes = out.log.lock().unwrap().notes.clone();
        if notes.len() >= 2 || Instant::now() > deadline {
            assert_eq!(notes[0], (42, "interrupt".to_string()));
            assert_eq!(notes[1], (42, "hangup".to_string()), "a closed note file is a hangup");
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn no_command_is_an_interactive_login_and_a_missing_dir_is_home() {
    let out = run(None, false, 0);
    assert_eq!(out.client, Ok(0));
    let spec = out.log.lock().unwrap().spec.clone().unwrap();
    assert_eq!(spec.argv, ["/bin/rc", "-li"]);
    assert_eq!(spec.dir, "/usr/glenda");
    assert_eq!(spec.banner.as_deref(), Some("cpu: failed to chdir to '/usr/glenda/src'\n"));
}

#[test]
fn a_caller_without_the_cpu_group_gets_no_session() {
    let out = run(Some(" echo hi"), true, 0x02);
    assert!(out.client.is_err());
    assert!(out.log.lock().unwrap().spec.is_none());
}

#[test]
fn harvey_flags_parse_and_legacy_methods_are_refused() {
    use crate::client::parse_args;
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let o = parse_args(&a(&[
        "-h",
        "tcp!cpu1!564",
        "-k",
        "dom=lab.r9",
        "-u",
        "glenda",
        "-c",
        "ls",
        "-l",
    ]))
    .unwrap();
    assert_eq!(o.system.as_deref(), Some("tcp!cpu1!564"));
    assert_eq!(o.keyspec, "dom=lab.r9 user=glenda");
    assert_eq!(o.cmd.as_deref(), Some(" ls -l"));
    assert!(parse_args(&a(&["-a", "p9"])).unwrap_err().contains("noise_ik"));
    assert!(parse_args(&a(&["-e", "rc4_256 sha1"])).unwrap_err().contains("refused"));
    assert!(parse_args(&a(&["-R"])).is_err());
    assert!(parse_args(&a(&["stray"])).is_err());
    assert_eq!(crate::client::dial_target("cpu1"), Ok(("cpu1".into(), 17010)));
    assert_eq!(crate::client::dial_target("tcp!cpu1"), Ok(("cpu1".into(), 17010)));
    assert_eq!(crate::client::dial_target("tcp!cpu1!ncpu"), Ok(("cpu1".into(), 17010)));
    assert_eq!(crate::client::dial_target("tcp!cpu1!564"), Ok(("cpu1".into(), 564)));
    assert_eq!(crate::client::dial_target("tcp!cpu1!17019"), Ok(("cpu1".into(), 17019)));
    assert_eq!(crate::client::dial_target("10.0.0.2:999"), Ok(("10.0.0.2".into(), 999)));
    assert!(crate::client::dial_target("il!cpu1!1").is_err());
}

#[test]
fn an_interactive_session_needs_a_directory_entry() {
    let out = run_owned(Some(" echo hi"), true, 0, None);
    let err = out.client.expect_err("no directory");
    assert!(err.contains("no directory entry"), "{err}");
    assert!(out.log.lock().unwrap().spec.is_none());
    let out = run_owned(Some(" echo hi"), true, 0, Some("77:glenda::\n"));
    assert!(out.client.is_err(), "uid 1001 is not listed");
    assert!(out.log.lock().unwrap().spec.is_none());
}

#[test]
fn the_caller_is_switched_in_with_factotums_capability() {
    let out = run_owned(Some(" echo hi"), true, 0, Some("1001:alice::\n"));
    assert_eq!(out.client, Ok(0));
    let log = out.log.lock().unwrap();
    assert_eq!(log.caps.len(), 1, "one capuse");
    assert!(log.caps[0].starts_with("glenda@alice@"), "{:?}", log.caps);
    assert_eq!(log.newns, ["alice"]);
    let spec = log.spec.clone().unwrap();
    assert!(spec.env.contains(&("user".into(), "alice".into())));
    assert!(spec.env.contains(&("home".into(), "/usr/alice".into())));
}

#[test]
fn a_stale_crl_refuses_the_session() {
    let (_, path) = live_crl();
    let old = std::time::SystemTime::now() - Duration::from_secs(3 * 86_400);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    let stale = Arc::new(LiveCrl::open(&path, DOM, authority()));
    let out = run_full(Some(" echo hi"), true, 0, GLENDA, stale, None, None);
    let err = out.client.expect_err("refused while the CRL is stale");
    assert!(err.contains("refreshed"), "{err}");
    assert!(out.log.lock().unwrap().spec.is_none(), "no shell");
}

#[test]
fn revoking_the_caller_mid_session_hangs_the_session_up() {
    let (crl, path) = live_crl();
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (go, go_rx) = std::sync::mpsc::channel::<()>();
    let hold = Hold { ready: ready_tx, go: go_rx };
    let session_crl = Arc::clone(&crl);
    let runner = thread::spawn(move || {
        run_full(Some(" cat"), true, 0, GLENDA, session_crl, Some(hold), None)
    });
    ready.recv_timeout(Duration::from_secs(10)).expect("the session is live");
    publish_crl(&path, 2, &[701]);
    let deadline = Instant::now() + Duration::from_secs(5);
    let caller = meshsession::MeshIdentity { leaf_serial: 701, ..Default::default() };
    while !crl.revokes(&caller) {
        assert!(Instant::now() < deadline, "the watch never refreshed");
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(100));
    drop(go);
    let out = runner.join().unwrap();
    let log = out.log.lock().unwrap();
    assert_eq!(log.cons.as_deref(), Some(&b"terminal cons"[..]), "live before the revocation");
    assert_eq!(log.notes, [(42, "hangup".to_string())], "the shell's note group is hung up");
    assert_eq!(log.after, Some(false), "no request passes after the hang-up");
    assert_eq!(out.client, Ok(0), "the client's exportfs stops when the channel goes");
}

#[test]
fn the_servers_node_is_looked_up_in_the_domain_tree() {
    let tree = std::env::temp_dir().join(format!("cpusrv-e2e-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tree);
    std::fs::create_dir_all(tree.join("peers")).unwrap();
    std::fs::create_dir_all(tree.join("services/cpu/0")).unwrap();
    std::fs::write(
        tree.join("services/cpu/0").join(node()),
        format!("node={}\nendpoint=10.0.0.2!17010\nstatus=healthy\nserial=7\n", node()),
    )
    .unwrap();
    let out = run_full(Some(" echo hi"), true, 0, GLENDA, live_crl().0, None, Some(tree.clone()));
    let err = out.client.expect_err("an uncertified node is not looked up");
    assert!(err.contains("-k node="), "{err}");

    std::fs::write(tree.join("peers").join(format!("{}.cert", node())), [0u8; 152]).unwrap();
    let out = run_full(Some(" echo hi"), true, 0, GLENDA, live_crl().0, None, Some(tree));
    assert_eq!(out.client, Ok(0), "no node= given; the projection named it");
}

// ---- import: the export attach and the relay, end to end ----

struct ImportRun {
    client: Result<(), String>,
    cons: Option<Vec<u8>>,
    attach_error: Option<String>,
    exportfs: Vec<String>,
    newns: Vec<String>,
    served: Vec<u8>,
}

struct FakeImport {
    client: Option<FakeClient>,
    net: UnixStream,
    cons: Arc<Mutex<Option<Vec<u8>>>>,
    attach_error: Arc<Mutex<Option<String>>>,
}

impl crate::import::ImportOs for FakeImport {
    type End = UnixStream;
    fn start_relay(&mut self, o: &crate::import::ImportOpts) -> Result<UnixStream, String> {
        let (mnt, relay_end) = UnixStream::pair().unwrap();
        let mut client = self.client.take().unwrap();
        let o = o.clone();
        let net = self.net.try_clone().unwrap();
        thread::spawn(move || {
            let r = Box::new(relay_end.try_clone().unwrap());
            if let Ok(pump) = crate::import::relay(&o, &mut client, r, Box::new(relay_end)) {
                while !pump.outbound.is_finished() && !pump.inbound.is_finished() {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            let _ = net.shutdown(std::net::Shutdown::Both);
        });
        Ok(mnt)
    }
    fn post(&mut self, _end: &UnixStream, _srvname: &str) -> Result<(), String> {
        Ok(())
    }
    fn mount(
        &mut self,
        mut end: UnixStream,
        mtpt: &str,
        _want: crate::import::MountWant,
        aname: &str,
    ) -> Result<(), String> {
        assert_eq!(mtpt, "/n/g");
        let v = rpc(
            &mut end,
            Msg::Tversion { tag: NOTAG, msize: 8192 + 24, version: b"9P2000".to_vec() },
        );
        assert!(matches!(v, Msg::Rversion { .. }), "{v:?}");
        let attach = Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: aname.as_bytes().to_vec(),
        };
        write_message(&mut end, &attach.to_vec().unwrap()).unwrap();
        let Ok(Some(reply)) = read_message(&mut end, 65_536) else {
            return Err("hangup".into());
        };
        if let Msg::Rerror { ename, .. } = Msg::decode(&reply).unwrap().0 {
            let e = String::from_utf8_lossy(&ename).into_owned();
            *self.attach_error.lock().unwrap() = Some(e.clone());
            return Err(e);
        }
        let w = rpc(
            &mut end,
            Msg::Twalk {
                tag: 2,
                fid: 1,
                newfid: 2,
                wname: vec![b"dev".to_vec(), b"cons".to_vec()],
            },
        );
        assert!(matches!(w, Msg::Rwalk { ref wqid, .. } if wqid.len() == 2), "{w:?}");
        assert!(matches!(rpc(&mut end, Msg::Topen { tag: 3, fid: 2, mode: 2 }), Msg::Ropen { .. }));
        let Msg::Rread { data, .. } =
            rpc(&mut end, Msg::Tread { tag: 4, fid: 2, offset: 0, count: 100 })
        else {
            panic!("read")
        };
        let wrote =
            rpc(&mut end, Msg::Twrite { tag: 5, fid: 2, offset: 0, data: b"imported".to_vec() });
        assert_eq!(wrote, Msg::Rwrite { tag: 5, count: 8 });
        *self.cons.lock().unwrap() = Some(data);
        Ok(())
    }
}

fn run_import(
    tree: &str,
    import_groups: u64,
    users: Option<&'static str>,
    crl: Arc<LiveCrl>,
) -> ImportRun {
    let (client_net, server_net) = UnixStream::pair().unwrap();
    let log = Arc::new(Mutex::new(SessionLog::default()));
    let served = Arc::new(Mutex::new(Vec::new()));
    let mut os = FakeSession {
        exists: ["/usr/glenda".to_string()].into(),
        term: Arc::new(Mutex::new(None)),
        log: Arc::clone(&log),
        note_reader: None,
        hold: None,
        served: Arc::clone(&served),
    };
    let hangup = server_net.try_clone().unwrap();
    let server = thread::spawn(move || {
        let conn = crate::session::Duplex {
            r: Box::new(server_net.try_clone().unwrap()),
            w: Box::new(server_net),
            close: None,
        };
        let cfg = SessionConfig {
            domain: DOM.into(),
            max_msize: 65_536,
            required_groups: 0x01,
            import_groups,
            export_patterns: Some("/lib/exportpat".into()),
            epoch: 1,
            crl_poll: Duration::from_millis(10),
        };
        let mut f = ServerFactotum::new(server_core(users));
        let out = start_session(conn, &mut f, &cfg, crl, &mut os, 1_000);
        let status = out.map(|mut running| running.shell.wait());
        let _ = hangup.shutdown(std::net::Shutdown::Both);
        status
    });
    let net = client_net.try_clone().unwrap();
    let fake = FakeClient {
        conn: Some(client_net),
        seen: Arc::default(),
        written: Arc::default(),
        tree: None,
    };
    let mut import =
        FakeImport { client: Some(fake), net, cons: Arc::default(), attach_error: Arc::default() };
    let args: Vec<String> =
        ["-k", &format!("dom={DOM} node={}", node()), "tcp!cpuhost!17010", tree, "/n/g"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let opts = crate::import::parse_args(&args).unwrap();
    let client = crate::import::run(&opts, &mut import);
    let _ = import.net.shutdown(std::net::Shutdown::Both);
    let _ = server.join().unwrap();
    let log = log.lock().unwrap();
    let cons = import.cons.lock().unwrap().clone();
    let attach_error = import.attach_error.lock().unwrap().clone();
    let served = served.lock().unwrap().clone();
    ImportRun {
        client,
        cons,
        attach_error,
        exportfs: log.exportfs.clone(),
        newns: log.newns.clone(),
        served,
    }
}

#[test]
fn an_import_mounts_the_users_tree_through_exportfs() {
    let out = run_import("/usr/glenda", 0x04, GLENDA, live_crl().0);
    assert_eq!(out.client, Ok(()));
    assert_eq!(out.cons.as_deref(), Some(&b"server cons"[..]), "read through the sealed lanes");
    assert_eq!(out.served, b"imported");
    assert_eq!(out.newns, ["glenda"], "the verified user's namespace");
    assert_eq!(
        out.exportfs,
        ["/bin/exportfs", "-r", "/usr/glenda", "-m", "65456", "-P", "/lib/exportpat"]
    );
}

#[test]
fn cpu_access_alone_does_not_grant_import() {
    let out = run_import("/usr/glenda", 0x02, GLENDA, live_crl().0);
    assert!(out.client.is_err(), "{:?}", out.client);
    assert!(out.exportfs.is_empty(), "no exportfs");
    assert!(out.newns.is_empty());
    let out = run_import("/usr/glenda", 0, GLENDA, live_crl().0);
    assert!(out.client.is_err(), "no import_groups= exports nothing");
    assert!(out.exportfs.is_empty());
}

#[test]
fn an_unlisted_principal_cannot_import() {
    let out = run_import("/usr/glenda", 0x04, None, live_crl().0);
    let err = out.client.expect_err("no directory");
    assert!(err.contains("no directory entry"), "{err}");
    assert!(out.exportfs.is_empty());
    let out = run_import("/usr/glenda", 0x04, Some("77:glenda::\n"), live_crl().0);
    assert!(out.client.is_err());
    assert!(out.exportfs.is_empty());
}

#[test]
fn a_stale_crl_refuses_the_import() {
    let (_, path) = live_crl();
    let old = std::time::SystemTime::now() - Duration::from_secs(3 * 86_400);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    let stale = Arc::new(LiveCrl::open(&path, DOM, authority()));
    let out = run_import("/usr/glenda", 0x04, GLENDA, stale);
    let err = out.client.expect_err("refused while the CRL is stale");
    assert!(err.contains("refreshed"), "{err}");
    assert!(out.exportfs.is_empty());
}

#[test]
fn a_bad_tree_is_refused_at_the_attach() {
    let out = run_import("/usr/nobody", 0x04, GLENDA, live_crl().0);
    assert!(out.client.is_err());
    let err = out.attach_error.expect("a sealed Rerror");
    assert!(err.contains("/usr/nobody: does not exist"), "{err}");
    assert!(out.exportfs.is_empty());
    assert_eq!(crate::session::export_tree("/mnt/export"), Ok("/".into()));
    assert_eq!(crate::session::export_tree("/mnt/export/a/b"), Ok("/a/b".into()));
    for bad in
        ["/mnt/cpu", "/mnt/exporter", "/mnt/export/../x", "/mnt/export//x", "/mnt/export/a/."]
    {
        assert!(crate::session::export_tree(bad).is_err(), "{bad}");
    }
}
