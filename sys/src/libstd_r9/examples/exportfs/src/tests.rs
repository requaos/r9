//! exportfs end to end on the host: the server on one end of a socket
//! pair, a 9P client on the other, serving a temporary directory.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::Duration;

use r9_9p::{DMDIR, Msg, NOFID, NOTAG, Qid, Stat, read_message, write_message};

use super::*;
use crate::sys::{OREAD, ORCLOSE, ORDWR, OTRUNC, OWRITE};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("exportfs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("sub")).unwrap();
        std::fs::write(p.join("hello"), b"hello, world\n").unwrap();
        std::fs::write(p.join("sub/inner"), b"inner\n").unwrap();
        Dir(p)
    }
    fn s(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Client {
    s: UnixStream,
    tag: u16,
}

impl Client {
    fn send(&mut self, mut m: Msg) -> u16 {
        self.tag += 1;
        m.set_tag(self.tag);
        write_message(&mut self.s, &m.to_vec().unwrap()).unwrap();
        self.tag
    }
    fn recv(&mut self) -> Msg {
        let b = read_message(&mut self.s, 1 << 20).unwrap().expect("a reply");
        Msg::decode(&b).unwrap().0
    }
    fn rpc(&mut self, m: Msg) -> Msg {
        let tag = self.send(m);
        let r = self.recv();
        assert_eq!(r.tag(), tag, "{r:?}");
        r
    }
    fn err(&mut self, m: Msg) -> String {
        match self.rpc(m) {
            Msg::Rerror { ename, .. } => String::from_utf8(ename).unwrap(),
            other => panic!("wanted an error, got {other:?}"),
        }
    }
    fn version(&mut self, msize: u32) -> u32 {
        match self.rpc(Msg::Tversion { tag: NOTAG, msize, version: b"9P2000".to_vec() }) {
            Msg::Rversion { msize, version, .. } => {
                assert_eq!(version, b"9P2000");
                msize
            }
            other => panic!("{other:?}"),
        }
    }
    fn attach(&mut self, fid: u32) -> Qid {
        match self.rpc(Msg::Tattach { tag: 0, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] }) {
            Msg::Rattach { qid, .. } => qid,
            other => panic!("{other:?}"),
        }
    }
    fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Msg {
        let wname = names.iter().map(|n| n.as_bytes().to_vec()).collect();
        self.rpc(Msg::Twalk { tag: 0, fid, newfid, wname })
    }
    fn open(&mut self, fid: u32, mode: u8) -> Msg {
        self.rpc(Msg::Topen { tag: 0, fid, mode })
    }
    fn read(&mut self, fid: u32, offset: i64, count: u32) -> Vec<u8> {
        match self.rpc(Msg::Tread { tag: 0, fid, offset, count }) {
            Msg::Rread { data, .. } => data,
            other => panic!("{other:?}"),
        }
    }
    fn stat(&mut self, fid: u32) -> Stat {
        match self.rpc(Msg::Tstat { tag: 0, fid }) {
            Msg::Rstat { stat, .. } => Stat::decode(&stat).unwrap().0,
            other => panic!("{other:?}"),
        }
    }
    fn clunk(&mut self, fid: u32) {
        assert!(matches!(self.rpc(Msg::Tclunk { tag: 0, fid }), Msg::Rclunk { .. }));
    }
    fn names(&mut self, fid: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut off = 0i64;
        loop {
            let data = self.read(fid, off, 8192);
            if data.is_empty() {
                return out;
            }
            off += data.len() as i64;
            let mut p = 0;
            while p < data.len() {
                let (d, n) = Stat::decode(&data[p..]).unwrap();
                out.push(String::from_utf8(d.name).unwrap());
                p += n;
            }
        }
    }
}

/// exportfs with `args`, its conversation the far end of a socket pair.
fn start(args: &[&str]) -> (Client, JoinHandle<Result<(), String>>) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let o = parse(&args).unwrap();
    let (a, b) = UnixStream::pair().unwrap();
    b.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let w = a.try_clone().unwrap();
    let h = std::thread::spawn(move || run(&o, Box::new(a), Box::new(w)));
    (Client { s: b, tag: 0 }, h)
}

/// `exportfs -r dir` with a version and an attach on fid 1.
fn served(dir: &Dir, more: &[&str]) -> (Client, JoinHandle<Result<(), String>>) {
    let root = dir.s();
    let mut args = vec!["-r", root.as_str()];
    args.extend_from_slice(more);
    let (mut c, h) = start(&args);
    c.version(8192 + 24);
    c.attach(1);
    (c, h)
}

fn hangup(c: Client, h: JoinHandle<Result<(), String>>) {
    drop(c);
    assert_eq!(h.join().unwrap(), Ok(()));
}

#[test]
fn cpu_style_tree_handshake_then_version() {
    let dir = Dir::new("cpu");
    let (mut c, h) = start(&["-m", "8216"]);
    // cpu's writestr: the tree with its NUL; then the OK, then 9P at once.
    c.s.write_all(format!("{}\0", dir.s()).as_bytes()).unwrap();
    let mut ok = [0u8; 2];
    c.s.read_exact(&mut ok).unwrap();
    assert_eq!(&ok, b"OK");
    assert_eq!(c.version(64 * 1024), 8216, "the -m msize caps the client's");
    let q = c.attach(1);
    assert!(q.is_dir());
    assert_eq!(c.stat(1).qid.path, q.path);
    hangup(c, h);
}

#[test]
fn import_style_tree_and_impo_preamble() {
    let dir = Dir::new("impo");
    let (mut c, h) = start(&[]);
    c.s.write_all(dir.s().as_bytes()).unwrap();
    let mut ok = [0u8; 2];
    c.s.read_exact(&mut ok).unwrap();
    assert_eq!(&ok, b"OK");
    c.s.write_all(b"impo nofilter clear\n").unwrap();
    c.version(8216);
    c.attach(1);
    assert!(matches!(c.walk(1, 2, &["hello"]), Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    hangup(c, h);
}

#[test]
fn a_bad_tree_is_told_to_the_client() {
    let (mut c, h) = start(&[]);
    c.s.write_all(b"/no/such/tree/here").unwrap();
    let mut reply = String::new();
    c.s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("chdir(18:\"/no/such/tree/here\"): "), "{reply}");
    assert!(h.join().unwrap().is_err());
}

#[test]
fn impo_asking_for_aan_or_ssl_is_refused() {
    assert!(check_impo("nofilter clear").is_ok());
    assert!(check_impo("aan clear").unwrap_err().contains("aan"));
    assert!(check_impo("nofilter ssl").unwrap_err().contains("unsupported: ssl"));
    assert!(check_impo("nofilter tls").unwrap_err().contains("tls"));
    assert!(check_impo("nofilter").unwrap_err().contains("invalid"));
    let dir = Dir::new("impo-ssl");
    let (mut c, h) = start(&["-r", &dir.s()]);
    c.s.write_all(b"impo nofilter ssl\n").unwrap();
    assert!(h.join().unwrap().unwrap_err().contains("ssl"));
}

#[test]
fn network_and_auth_flags_are_refused() {
    let p = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    for flag in ["-a", "-A tcp!*!0", "-B host", "-e rc4_256", "-k key", "-N ns"] {
        let args: Vec<&str> = flag.split(' ').collect();
        let e = p(&args).unwrap_err();
        assert!(e.starts_with(&format!("{}:", args[0])), "{flag}: {e}");
    }
    assert!(p(&["-S", "/srv/x", "-r", "/"]).unwrap_err().contains("-S cannot be used"));
    assert_eq!(p(&["-m0x2018", "-R", "-s"]).unwrap(), Opts { msize: 0x2018, readonly: true, srv: Some("/".into()), ..Opts::default() });
    assert_eq!(p(&["-x"]).unwrap_err(), USAGE);
}

#[test]
fn version_rules() {
    let dir = Dir::new("version");
    let (mut c, h) = start(&["-r", &dir.s()]);
    assert_eq!(c.err(Msg::Tversion { tag: 0, msize: 100, version: b"9P2000".to_vec() }), "version: message size too small");
    assert_eq!(c.err(Msg::Tversion { tag: 0, msize: 8192, version: b"9P1999".to_vec() }), srv::EVERSION);
    // As Harvey's Xversion, the msize is kept before the version is checked.
    assert_eq!(c.version(1 << 20), 8192);
    assert_eq!(c.version(4096), 4096);
    assert_eq!(c.err(Msg::Tauth { tag: 0, afid: 9, uname: vec![], aname: vec![] }), "exportfs: authentication not required");
    hangup(c, h);
}

#[test]
fn walk_open_read_write_stat() {
    let dir = Dir::new("rw");
    let (mut c, h) = served(&dir, &[]);
    let root = c.stat(1).qid;
    match c.walk(1, 2, &["sub", "inner"]) {
        Msg::Rwalk { wqid, .. } => assert!(wqid[0].is_dir() && !wqid[1].is_dir()),
        other => panic!("{other:?}"),
    }
    assert!(matches!(c.open(2, OREAD), Msg::Ropen { .. }));
    assert_eq!(c.read(2, 0, 100), b"inner\n");
    assert_eq!(c.read(2, 2, 2), b"ne");
    // `..` at the root stays at the root.
    match c.walk(1, 3, &["..", "sub", ".."]) {
        Msg::Rwalk { wqid, .. } => assert_eq!(wqid[2], root),
        other => panic!("{other:?}"),
    }
    c.walk(1, 4, &["hello"]);
    assert!(matches!(c.open(4, ORDWR), Msg::Ropen { .. }));
    assert!(matches!(c.rpc(Msg::Twrite { tag: 0, fid: 4, offset: 0, data: b"HELLO".to_vec() }), Msg::Rwrite { count: 5, .. }));
    assert_eq!(std::fs::read(dir.0.join("hello")).unwrap(), b"HELLO, world\n");
    let d = c.stat(4);
    assert_eq!((d.name.as_slice(), d.length), (&b"hello"[..], 13));
    assert_eq!(c.err(Msg::Tstat { tag: 0, fid: 99 }), srv::EBADFID);
    assert_eq!(c.err(Msg::Tread { tag: 0, fid: 3, offset: 0, count: 1 }), "fid not open");
    c.clunk(2);
    assert_eq!(c.err(Msg::Tclunk { tag: 0, fid: 2 }), srv::EBADFID);
    hangup(c, h);
}

#[test]
fn walks_fail_cleanly() {
    let dir = Dir::new("walk");
    let (mut c, h) = served(&dir, &[]);
    // A partial walk: the qids walked, and no new fid.
    match c.walk(1, 2, &["sub", "nothing"]) {
        Msg::Rwalk { wqid, .. } => assert_eq!(wqid.len(), 1),
        other => panic!("{other:?}"),
    }
    assert_eq!(c.err(Msg::Tstat { tag: 0, fid: 2 }), srv::EBADFID);
    assert_eq!(c.err(Msg::Twalk { tag: 0, fid: 1, newfid: 2, wname: vec![b"nothing".to_vec()] }), "file does not exist");
    // A fid walked in place stays where it was when the walk is partial.
    c.walk(1, 5, &[]);
    c.walk(5, 5, &["sub", "nothing"]);
    assert_eq!(c.stat(5).qid, c.stat(1).qid);
    // A clone onto a fid in use replaces it (clonefid).
    c.walk(1, 6, &["hello"]);
    c.walk(1, 6, &["sub"]);
    assert!(c.stat(6).qid.is_dir());
    assert_eq!(c.err(Msg::Twalk { tag: 0, fid: 1, newfid: 7, wname: vec![b"a/b".to_vec()] }), "bad character in file name");
    assert_eq!(c.err(Msg::Tattach { tag: 0, fid: 1, afid: NOFID, uname: vec![], aname: vec![] }), srv::EBADFID);
    hangup(c, h);
}

#[test]
fn create_list_rename_remove() {
    let dir = Dir::new("create");
    let (mut c, h) = served(&dir, &[]);
    c.walk(1, 2, &[]);
    match c.rpc(Msg::Tcreate { tag: 0, fid: 2, name: b"new".to_vec(), perm: 0o644, mode: OWRITE }) {
        Msg::Rcreate { qid, .. } => assert!(!qid.is_dir()),
        other => panic!("{other:?}"),
    }
    c.rpc(Msg::Twrite { tag: 0, fid: 2, offset: 0, data: b"made".to_vec() });
    c.clunk(2);
    assert_eq!(std::fs::read(dir.0.join("new")).unwrap(), b"made");
    c.walk(1, 3, &[]);
    match c.rpc(Msg::Tcreate { tag: 0, fid: 3, name: b"newdir".to_vec(), perm: DMDIR | 0o755, mode: OREAD }) {
        Msg::Rcreate { qid, .. } => assert!(qid.is_dir()),
        other => panic!("{other:?}"),
    }
    c.clunk(3);
    assert!(dir.0.join("newdir").is_dir());
    c.walk(1, 4, &[]);
    c.open(4, OREAD);
    let mut names = c.names(4);
    names.sort();
    assert_eq!(names, ["hello", "new", "newdir", "sub"]);
    // wstat as a rename: a nulldir record with only the name.
    c.walk(1, 5, &["new"]);
    let rec = Stat {
        r#type: !0,
        dev: !0,
        qid: Qid::new(!0, !0, !0),
        mode: !0,
        atime: !0,
        mtime: !0,
        length: -1,
        name: b"renamed".to_vec(),
        ..Stat::default()
    };
    assert!(matches!(c.rpc(Msg::Twstat { tag: 0, fid: 5, stat: rec.to_vec().unwrap() }), Msg::Rwstat { .. }));
    assert!(dir.0.join("renamed").exists() && !dir.0.join("new").exists());
    assert_eq!(c.stat(5).name, b"renamed");
    let chmod = Stat { mode: 0o600, name: vec![], ..rec.clone() };
    c.rpc(Msg::Twstat { tag: 0, fid: 5, stat: chmod.to_vec().unwrap() });
    assert_eq!(c.stat(5).mode & 0o777, 0o600);
    // remove clunks the fid.
    assert!(matches!(c.rpc(Msg::Tremove { tag: 0, fid: 5 }), Msg::Rremove { .. }));
    assert!(!dir.0.join("renamed").exists());
    assert_eq!(c.err(Msg::Tclunk { tag: 0, fid: 5 }), srv::EBADFID);
    c.walk(1, 6, &["sub"]);
    assert!(matches!(c.rpc(Msg::Tremove { tag: 0, fid: 6 }), Msg::Rerror { .. }), "a full directory stays");
    assert_eq!(c.err(Msg::Tclunk { tag: 0, fid: 6 }), srv::EBADFID, "and its fid goes");
    hangup(c, h);
}

#[test]
fn rclose_removes_at_clunk() {
    let dir = Dir::new("rclose");
    let (mut c, h) = served(&dir, &[]);
    c.walk(1, 2, &["hello"]);
    c.open(2, OREAD | ORCLOSE);
    assert!(dir.0.join("hello").exists());
    c.clunk(2);
    assert!(!dir.0.join("hello").exists());
    hangup(c, h);
}

#[test]
fn readonly_refuses_every_change() {
    let dir = Dir::new("ro");
    let (mut c, h) = served(&dir, &["-R"]);
    c.walk(1, 2, &["hello"]);
    for mode in [OWRITE, ORDWR, OREAD | OTRUNC, OREAD | ORCLOSE] {
        assert_eq!(c.err(Msg::Topen { tag: 0, fid: 2, mode }), srv::EREADONLY);
    }
    assert!(matches!(c.open(2, OREAD), Msg::Ropen { .. }));
    assert_eq!(c.err(Msg::Twrite { tag: 0, fid: 2, offset: 0, data: b"x".to_vec() }), srv::EREADONLY);
    assert_eq!(c.err(Msg::Tcreate { tag: 0, fid: 1, name: b"x".to_vec(), perm: 0o644, mode: OWRITE }), srv::EREADONLY);
    assert_eq!(c.err(Msg::Tremove { tag: 0, fid: 2 }), srv::EREADONLY);
    let rec = Stat { name: b"y".to_vec(), mode: !0, length: -1, atime: !0, mtime: !0, ..Stat::default() };
    assert_eq!(c.err(Msg::Twstat { tag: 0, fid: 2, stat: rec.to_vec().unwrap() }), srv::EREADONLY);
    assert_eq!(c.read(2, 0, 5), b"hello");
    assert_eq!(std::fs::read(dir.0.join("hello")).unwrap(), b"hello, world\n");
    hangup(c, h);
}

#[test]
fn patterns_hide_names_from_walks_and_listings() {
    let dir = Dir::new("pat");
    std::fs::write(dir.0.join("key.secret"), b"k").unwrap();
    let pf = dir.0.with_extension("pat");
    std::fs::write(&pf, "- \\.secret$\n- ^/sub/inner$\n").unwrap();
    let (mut c, h) = served(&dir, &["-P", &pf.to_string_lossy()]);
    assert_eq!(c.err(Msg::Twalk { tag: 0, fid: 1, newfid: 2, wname: vec![b"key.secret".to_vec()] }), "file does not exist");
    assert!(matches!(c.walk(1, 2, &["sub"]), Msg::Rwalk { .. }));
    c.open(2, OREAD);
    assert!(c.names(2).is_empty(), "sub/inner is excluded");
    c.walk(1, 3, &[]);
    c.open(3, OREAD);
    let mut names = c.names(3);
    names.sort();
    assert_eq!(names, ["hello", "sub"]);
    assert_eq!(c.err(Msg::Tread { tag: 0, fid: 3, offset: 5, count: 100 }).split(' ').take(3).collect::<Vec<_>>(), ["can't", "seek", "dir"]);
    assert_eq!(c.err(Msg::Tcreate { tag: 0, fid: 1, name: b"b.secret".to_vec(), perm: 0o644, mode: OWRITE }), "permission denied");
    let _ = std::fs::remove_file(pf);
    hangup(c, h);
}

#[test]
fn msize_bounds_reads_and_writes() {
    let dir = Dir::new("msize");
    std::fs::write(dir.0.join("big"), vec![7u8; 10000]).unwrap();
    let root = dir.s();
    let (mut c, h) = start(&["-r", &root]);
    assert_eq!(c.version(1024), 1024);
    c.attach(1);
    c.walk(1, 2, &["big"]);
    c.open(2, ORDWR);
    assert_eq!(c.read(2, 0, 5000).len(), 1024 - 24);
    hangup(c, h);
}

#[test]
fn flush_of_a_finished_request_answers_at_once() {
    let dir = Dir::new("flush0");
    let (mut c, h) = served(&dir, &[]);
    assert!(matches!(c.rpc(Msg::Tflush { tag: 0, oldtag: 500 }), Msg::Rflush { .. }));
    hangup(c, h);
}

#[test]
fn flush_waits_for_a_blocked_open_and_others_are_served_meanwhile() {
    let dir = Dir::new("flush");
    let fifo = dir.0.join("fifo");
    assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let (mut c, h) = served(&dir, &[]);
    c.walk(1, 2, &["fifo"]);
    // The open blocks in a worker until the fifo has a writer.
    let open = c.send(Msg::Topen { tag: 0, fid: 2, mode: OREAD });
    // Let the worker reach the open: a flush before it starts skips it.
    std::thread::sleep(Duration::from_millis(100));
    let flush = c.send(Msg::Tflush { tag: 0, oldtag: open });
    // The reading loop is free: a stat is answered first.
    let stat = c.send(Msg::Tstat { tag: 0, fid: 1 });
    let r = c.recv();
    assert_eq!(r.tag(), stat, "{r:?}");
    let writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
    let r = c.recv();
    assert_eq!(r.tag(), open, "the request's own reply comes first: {r:?}");
    let r = c.recv();
    assert!(matches!(r, Msg::Rflush { .. }) && r.tag() == flush, "{r:?}");
    drop(writer);
    hangup(c, h);
}

#[test]
fn qids_stay_unique_across_devices() {
    let mut t = srv::tests_tree();
    let d = |dev: u32, path: u64| Stat { dev, qid: Qid::new(0, 0, path), ..Stat::default() };
    let (_, a) = t.uniqueqid(&d(1, 5));
    let (_, b) = t.uniqueqid(&d(2, 5));
    let (_, a2) = t.uniqueqid(&d(1, 5));
    assert_eq!(a, 5);
    assert_eq!(a, a2);
    assert_ne!(a, b);
    assert_eq!(b & ((1 << 48) - 1), 5);
}
