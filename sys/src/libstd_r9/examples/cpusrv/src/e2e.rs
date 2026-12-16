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
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, NoRevocations,
    hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use meshsession::{RpcLine, ServerFactotum};
use r9_9p::{Fid, Handler, Msg, NOFID, NOTAG, Qid, read_message, write_message};

use crate::client::{ClientOpts, ClientOs, Exported};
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
        false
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

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn server_core() -> Core {
    Core::new(
        0x1234_5678,
        &[
            format!(
                "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
                hex(&DalekEd25519.pubkey_from_seed(&CA))
            ),
            format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&SERVER)),
            format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)),
        ],
    )
}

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
}

impl ClientOs for FakeClient {
    fn dial(&mut self, host: &str, port: u16) -> Result<(Reader, Writer), String> {
        assert_eq!((host, port), ("cpuhost", 564));
        let s = self.conn.take().unwrap();
        Ok((Box::new(s.try_clone().unwrap()), Box::new(s)))
    }
    fn factotum(&mut self) -> Result<Box<dyn RpcLine>, String> {
        Ok(Box::new(client_core(0x05)))
    }
    fn user(&mut self) -> String {
        "glenda".into()
    }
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
}

struct FakeSession {
    exists: HashSet<String>,
    term: Arc<Mutex<Option<UnixStream>>>,
    log: Arc<Mutex<SessionLog>>,
    note_reader: Option<UnixStream>,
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
}

struct Outcome {
    log: Arc<Mutex<SessionLog>>,
    seen: Arc<Mutex<Seen>>,
    written: Arc<Mutex<Vec<u8>>>,
    client: Result<i32, String>,
}

fn run(cmd: Option<&str>, dir_exists: bool, groups_required: u64) -> Outcome {
    run_owned(cmd, dir_exists, groups_required, Some(1001))
}

fn run_owned(cmd: Option<&str>, dir_exists: bool, groups_required: u64, owner: Option<u32>) -> Outcome {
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
        note_reader: Some(note_r),
    };
    let hangup = server_net.try_clone().unwrap();
    let server = thread::spawn(move || {
        let conn = crate::session::Duplex {
            r: Box::new(server_net.try_clone().unwrap()),
            w: Box::new(server_net),
        };
        let cfg = SessionConfig {
            domain: DOM.into(),
            max_msize: 65_536,
            required_groups: groups_required,
            epoch: 1,
            owner_uid: owner,
        };
        let mut f = ServerFactotum::new(server_core());
        let out = start_session(conn, &mut f, &cfg, Arc::new(NoRevocations), &mut os, 1_000);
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
    };
    let opts = ClientOpts {
        system: Some("tcp!cpuhost!cpu".into()),
        keyspec: format!("dom={DOM} node={}", node()),
        cmd: cmd.map(str::to_string),
        ..ClientOpts::default()
    };
    if let Some(mut w) = note_w.take() {
        w.write_all(b"interrupt").unwrap();
    }
    let client = crate::client::run(&opts, &mut fake);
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
    assert_eq!(crate::client::dial_target("cpu1"), Ok(("cpu1".into(), 564)));
    assert_eq!(crate::client::dial_target("tcp!cpu1!17019"), Ok(("cpu1".into(), 17019)));
    assert_eq!(crate::client::dial_target("10.0.0.2:999"), Ok(("10.0.0.2".into(), 999)));
    assert!(crate::client::dial_target("il!cpu1!1").is_err());
}

#[test]
fn a_principal_this_server_cannot_become_gets_no_session() {
    let out = run_owned(Some(" echo hi"), true, 0, None);
    assert!(out.client.is_err(), "uname glenda is not the certificate's user 1001");
    assert!(out.log.lock().unwrap().spec.is_none());
    let out = run_owned(Some(" echo hi"), true, 0, Some(77));
    assert!(out.client.is_err(), "another principal is the owner");
}
