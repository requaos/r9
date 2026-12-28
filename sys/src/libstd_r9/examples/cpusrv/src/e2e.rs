//! Canonical CPU/import end-to-end fixtures. The profile/RBAC admission tests
//! live in [`admission`]; this module owns the shared fake terminal, shell and
//! exportfs used by the end-to-end socket tests.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ::factotum::env::Env;
use ::factotum::keyring::KeyRing;
use ::factotum::rpc::{CoreCtx, LogBuf, ctl_write};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use r9_9p::{Fid, Handler, Msg, NOFID, NOTAG, Qid, read_message, write_message};

use crate::client::ClientOs;
use crate::notefs::NoteFs;
use crate::pump::{Reader, Writer};
use crate::session::{BindFlag, PidNotePoster, SessionOs, Shell, ShellSpec};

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
        };
        for k in keys {
            ctl_write(&mut ctx!(c), k, false).expect("key");
        }
        c
    }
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

impl crate::client::Exported for FakeExport {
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

impl crate::client::MeshDial for FakeClient {
    fn dial(&mut self, _host: &str, _port: u16) -> Result<(Reader, Writer), String> {
        match self.conn.take() {
            Some(stream) => Ok((
                Box::new(stream.try_clone().map_err(|e| e.to_string())?),
                Box::new(stream),
            )),
            None => Err("no test connection".into()),
        }
    }
    fn factotum(&mut self) -> Result<Box<dyn meshsession::RpcLine>, String> {
        Err("no test factotum".into())
    }
    fn user(&mut self) -> String {
        "glenda".into()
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
    ) -> Result<(Reader, Writer, Box<dyn crate::client::Exported>), String> {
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
    after: Option<bool>,
    exportfs: Vec<String>,
}

struct FakeSession {
    exists: HashSet<String>,
    term: Arc<Mutex<Option<UnixStream>>>,
    log: Arc<Mutex<SessionLog>>,
    note_reader: Option<UnixStream>,
    hold: Option<Hold>,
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
    fn note_poster(&mut self) -> PidNotePoster {
        let log = Arc::clone(&self.log);
        Arc::new(move |pid, note| log.lock().unwrap().notes.push((pid, note.to_string())))
    }
    fn warn(&mut self, _line: &str) {}
    fn spawn_exportfs(
        &mut self,
        argv: &[String],
    ) -> Result<(Reader, Writer, Box<dyn crate::client::Exported>), String> {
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
