//! The file service (Harvey exportfs/exportsrv.c and the tables of
//! exportfs.c): fids on a tree of walked names, qids made unique across
//! the devices beneath, the T-messages that do not block answered in the
//! reading loop, and open, read and write handed to worker threads so a
//! Tflush can find them.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use r9_9p::{IO_HDR_SZ, MAX_WELEM, Msg, Qid, Stat, read_message, write_message};

use crate::pattern::Patterns;
use crate::sys::{self, Handle, OEXEC, ORCLOSE, OREAD, OTRUNC};

pub const EBADFID: &str = "bad fid";
pub const ENOPSMT: &str = "out of pseudo mount points";
pub const EVERSION: &str = "bad 9P2000 version";
pub const EREADONLY: &str = "file system read only";
pub const ENOPROCS: &str = "out of processes";
const ENOTOPEN: &str = "fid not open";
const EBADNAME: &str = "bad character in file name";
const ENOFILE: &str = "file does not exist";

/// `Npsmpt`: the `-S` mount points under `/mnt/exportfs`.
const NPSMPT: usize = 32;
/// `QIDPATH`: the path bits a collision keeps.
const QIDPATH: u64 = (1 << 48) - 1;

/// One walked name (`File`): shared by every fid on it, freed with its
/// last reference, its parent's reference going with it.
#[derive(Debug)]
struct Node {
    name: String,
    refs: u32,
    qid: Qid,
    qkey: Option<QKey>,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// A qid's identity below exportfs: (type, dev, path) of the stat.
type QKey = (u16, u32, u64);

#[derive(Default)]
pub(crate) struct Tree {
    nodes: Vec<Option<Node>>,
    free: Vec<usize>,
    /// `Qidtab`: references and the unique path each identity was given.
    qids: HashMap<QKey, (u32, u64)>,
    used: HashSet<u64>,
    newqid: u64,
}

impl Tree {
    fn node(&self, id: usize) -> &Node {
        self.nodes[id].as_ref().expect("live file")
    }

    fn node_mut(&mut self, id: usize) -> &mut Node {
        self.nodes[id].as_mut().expect("live file")
    }

    fn alloc(&mut self, n: Node) -> usize {
        match self.free.pop() {
            Some(i) => {
                self.nodes[i] = Some(n);
                i
            }
            None => {
                self.nodes.push(Some(n));
                self.nodes.len() - 1
            }
        }
    }

    /// `uniqueqid`: the same file below gets the same path; a different
    /// one that collides gets a new top sixteen bits.
    pub(crate) fn uniqueqid(&mut self, d: &Stat) -> (QKey, u64) {
        let key = (d.r#type, d.dev, d.qid.path);
        if let Some((refs, uniq)) = self.qids.get_mut(&key) {
            *refs += 1;
            return (key, *uniq);
        }
        let mut path = d.qid.path;
        while self.used.contains(&path) {
            path &= QIDPATH;
            self.newqid += 1;
            if self.newqid >= 1 << 16 {
                self.newqid = 1;
            }
            path |= self.newqid << 48;
        }
        self.used.insert(path);
        self.qids.insert(key, (1, path));
        (key, path)
    }

    fn freeqid(&mut self, key: QKey) {
        if let Some((refs, uniq)) = self.qids.get_mut(&key) {
            *refs -= 1;
            if *refs == 0 {
                let uniq = *uniq;
                self.qids.remove(&key);
                self.used.remove(&uniq);
            }
        }
    }

    fn root(&mut self, name: &str, d: &Stat) -> usize {
        let (key, uniq) = self.uniqueqid(d);
        let qid = Qid::new(d.qid.r#type, d.qid.vers, uniq);
        self.alloc(Node { name: name.into(), refs: 1, qid, qkey: Some(key), parent: None, children: Vec::new() })
    }

    /// `freefile`: one reference less, and up the tree while that was the
    /// last.
    fn freefile(&mut self, mut id: usize) {
        loop {
            let n = self.node_mut(id);
            n.refs -= 1;
            if n.refs > 0 {
                return;
            }
            let Some(parent) = n.parent else { return };
            let n = self.nodes[id].take().expect("live file");
            self.free.push(id);
            if let Some(key) = n.qkey {
                self.freeqid(key);
            }
            self.node_mut(parent).children.retain(|&c| c != id);
            id = parent;
        }
    }

    /// `makepath`: the names from the tree's root, `/`-joined.
    fn makepath(&self, id: usize, name: &str) -> String {
        let mut segs = vec![name.to_string()];
        let mut p = Some(id);
        while let Some(i) = p {
            let n = self.node(i);
            segs.push(n.name.clone());
            p = n.parent;
        }
        let mut path = String::new();
        for s in segs.iter().rev() {
            path.push_str(s);
            path.push('/');
        }
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
        path
    }
}

/// One fid: its file, and once opened its descriptor.
struct Fid {
    file: usize,
    handle: Option<Arc<Handle>>,
    mode: u8,
    mid: Option<usize>,
    dir: Arc<Mutex<DirState>>,
}

/// `preaddir`'s state: the records read and not yet sent, and where the
/// filtered listing is.
#[derive(Default)]
struct DirState {
    entries: Vec<Stat>,
    next: usize,
    offset: u64,
    raw: u64,
}

struct State {
    fids: HashMap<u32, Fid>,
    tree: Tree,
    root: usize,
    psmpt: Option<usize>,
    psmap: [bool; NPSMPT],
}

/// What a worker is doing: its request's tag, and the flushes waiting on
/// it.
struct Busy {
    tag: u16,
    flushes: Vec<u16>,
}

/// One worker thread (`Proc`).
struct Proc {
    busy: Mutex<Option<Busy>>,
    tx: Sender<Msg>,
    pid: AtomicU32,
}

/// What exportfs was asked to serve.
#[derive(Default)]
pub struct Config {
    pub readonly: bool,
    pub patterns: Option<Patterns>,
    pub msize: u32,
    pub srvfd: Option<Handle>,
    pub debug: Option<Box<dyn Write + Send>>,
}

pub struct Srv {
    state: Mutex<State>,
    out: Mutex<Box<dyn Write + Send>>,
    msize: AtomicU32,
    readonly: bool,
    patterns: Option<Patterns>,
    srvfd: Option<Handle>,
    base: String,
    procs: Mutex<Vec<Arc<Proc>>>,
    debug: Option<Mutex<Box<dyn Write + Send>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Srv {
    /// `initroot`: the tree's root is `.`, the directory served (`base`
    /// on the system's side); under `-S` the pseudo mount points hang off
    /// `/mnt/exportfs`.
    pub fn new(base: String, out: Box<dyn Write + Send>, cfg: Config) -> Result<Arc<Srv>, String> {
        let mut tree = Tree::default();
        let d = sys::stat(&base).map_err(|_| "root stat".to_string())?;
        let root = tree.root(".", &d);
        tree.node_mut(root).qid.r#type = Qid::QTDIR;
        let mut st = State { fids: HashMap::new(), tree, root, psmpt: None, psmap: [false; NPSMPT] };
        let srv = Srv {
            state: Mutex::new(State { fids: HashMap::new(), tree: Tree::default(), root: 0, psmpt: None, psmap: [false; NPSMPT] }),
            out: Mutex::new(out),
            msize: AtomicU32::new(cfg.msize),
            readonly: cfg.readonly,
            patterns: cfg.patterns,
            srvfd: cfg.srvfd,
            base,
            procs: Mutex::new(Vec::new()),
            debug: cfg.debug.map(Mutex::new),
        };
        if srv.srvfd.is_some()
            && let Ok(d) = sys::stat("/")
        {
            let top = st.tree.root("/", &d);
            st.psmpt = srv.file(&mut st, top, "mnt").ok().and_then(|mnt| srv.file(&mut st, mnt, "exportfs").ok());
        }
        *lock(&srv.state) = st;
        Ok(Arc::new(srv))
    }

    pub fn msize(&self) -> u32 {
        self.msize.load(Ordering::Relaxed)
    }

    /// A tree path as the system names it.
    fn syspath(&self, path: &str) -> String {
        if self.base == "." || !(path == "." || path.starts_with("./")) {
            return path.to_string();
        }
        let base = self.base.trim_end_matches('/');
        if path == "." { if base.is_empty() { "/".into() } else { base.into() } } else { format!("{base}{}", &path[1..]) }
    }

    fn dbg(&self, line: std::fmt::Arguments<'_>) {
        if let Some(d) = &self.debug {
            let _ = writeln!(lock(d), "{line}");
        }
    }

    /// `reply`: one whole message; a failed write is not fatal (the
    /// client may have gone with a flush).
    fn reply(&self, mut r: Msg, tag: u16) {
        r.set_tag(tag);
        self.dbg(format_args!("\t{r:?}"));
        let Some(bytes) = r.to_vec() else {
            eprintln!("exportfs: reply too big to encode");
            return;
        };
        if let Err(e) = write_message(&mut *lock(&self.out), &bytes) {
            eprintln!("exportfs: short write in reply: {e}");
        }
    }

    fn error(&self, tag: u16, e: &str) {
        self.reply(Msg::Rerror { tag, ename: e.as_bytes().to_vec() }, tag);
    }

    /// `file`: `name` under `parent`, stat'd, entered in the tree with a
    /// reference for the caller.
    fn file(&self, st: &mut State, parent: usize, name: &str) -> Result<usize, String> {
        if name.is_empty() || name == "." || name.contains('/') {
            return Err(EBADNAME.into());
        }
        let path = st.tree.makepath(parent, name);
        if self.patterns.as_ref().is_some_and(|p| p.excluded(&path)) {
            return Err(ENOFILE.into());
        }
        let d = sys::stat(&self.syspath(&path))?;
        let tree = &mut st.tree;
        let found = tree.node(parent).children.iter().copied().find(|&c| tree.node(c).name == name);
        let id = match found {
            Some(id) => id,
            None => {
                let id = tree.alloc(Node {
                    name: name.into(),
                    refs: 0,
                    qid: Qid::default(),
                    qkey: None,
                    parent: Some(parent),
                    children: Vec::new(),
                });
                let p = tree.node_mut(parent);
                p.children.push(id);
                p.refs += 1;
                id
            }
        };
        let (key, uniq) = tree.uniqueqid(&d);
        let old = {
            let n = tree.node_mut(id);
            n.refs += 1;
            n.qid = Qid::new(d.qid.r#type, d.qid.vers, uniq);
            n.qkey.replace(key)
        };
        if let Some(old) = old {
            tree.freeqid(old);
        }
        Ok(id)
    }

    fn freefid(&self, st: &mut State, nr: u32) -> bool {
        let Some(f) = st.fids.remove(&nr) else { return false };
        if let Some(mid) = f.mid {
            sys::unmount(&format!("/mnt/exportfs/{mid}"));
            st.psmap[mid] = false;
        }
        st.tree.freefile(f.file);
        true
    }

    fn newfid(st: &mut State, nr: u32, file: usize) -> bool {
        if st.fids.contains_key(&nr) {
            return false;
        }
        st.fids.insert(nr, Fid { file, handle: None, mode: 0, mid: None, dir: Arc::default() });
        true
    }

    /// One request: the reading loop's dispatch (`fcalls`).
    pub fn request(self: &Arc<Self>, m: Msg) {
        self.dbg(format_args!("{m:?}"));
        let tag = m.tag();
        match m {
            Msg::Tversion { msize, version, .. } => self.xversion(tag, msize, &version),
            Msg::Tauth { .. } => self.error(tag, "exportfs: authentication not required"),
            Msg::Tflush { oldtag, .. } => self.xflush(tag, oldtag),
            Msg::Tattach { fid, aname, .. } => self.xattach(tag, fid, &String::from_utf8_lossy(&aname)),
            Msg::Twalk { fid, newfid, wname, .. } => self.xwalk(tag, fid, newfid, &wname),
            Msg::Tcreate { fid, name, perm, mode, .. } => {
                self.xcreate(tag, fid, &String::from_utf8_lossy(&name), perm, mode)
            }
            Msg::Tclunk { fid, .. } => self.xclunk(tag, fid),
            Msg::Tremove { fid, .. } => self.xremove(tag, fid),
            Msg::Tstat { fid, .. } => self.xstat(tag, fid),
            Msg::Twstat { fid, stat, .. } => self.xwstat(tag, fid, &stat),
            m @ (Msg::Topen { .. } | Msg::Tread { .. } | Msg::Twrite { .. }) => self.slave(m),
            _ => self.error(tag, "exportfs: bad message type"),
        }
    }

    fn xversion(&self, tag: u16, msize: u32, version: &[u8]) {
        if msize < 256 {
            return self.error(tag, "version: message size too small");
        }
        let msize = msize.min(self.msize());
        self.msize.store(msize, Ordering::Relaxed);
        if !version.starts_with(b"9P2000") {
            return self.error(tag, EVERSION);
        }
        self.reply(Msg::Rversion { tag, msize, version: b"9P2000".to_vec() }, tag);
    }

    fn xflush(&self, tag: u16, oldtag: u16) {
        for p in lock(&self.procs).iter() {
            let mut busy = lock(&p.busy);
            if let Some(b) = busy.as_mut()
                && b.tag == oldtag
            {
                b.flushes.push(tag);
                self.dbg(format_args!("\tset flushtag {tag}"));
                sys::interrupt(p.pid.load(Ordering::Relaxed));
                return;
            }
        }
        self.reply(Msg::Rflush { tag }, tag);
    }

    fn xattach(&self, tag: u16, nr: u32, aname: &str) {
        let mut st = lock(&self.state);
        let root = st.root;
        if !Self::newfid(&mut st, nr, root) {
            return self.error(tag, EBADFID);
        }
        // newfid's file is filled below; root's reference is the fid's.
        let qid = if let Some(srvfd) = &self.srvfd {
            let slot = st.psmap.iter().position(|used| !used);
            let mounted = st.psmpt.zip(slot).and_then(|(psmpt, i)| {
                self.file(&mut st, psmpt, &i.to_string()).ok().map(|f| (f, i))
            });
            let Some((file, i)) = mounted else {
                st.fids.remove(&nr);
                return self.error(tag, ENOPSMT);
            };
            st.fids.get_mut(&nr).expect("new fid").file = file;
            if let Err(e) = sys::mount_srv(srvfd, &format!("/mnt/exportfs/{i}"), aname) {
                self.freefid(&mut st, nr);
                return self.error(tag, &e);
            }
            st.psmap[i] = true;
            st.fids.get_mut(&nr).expect("new fid").mid = Some(i);
            st.tree.node(file).qid
        } else {
            st.tree.node_mut(root).refs += 1;
            st.tree.node(root).qid
        };
        drop(st);
        self.reply(Msg::Rattach { tag, qid }, tag);
    }

    /// `Xwalk`: a clone replaces a fid already on its number (`clonefid`);
    /// the fid moves only when every name was walked.
    fn xwalk(&self, tag: u16, nr: u32, newnr: u32, wname: &[Vec<u8>]) {
        let mut st = lock(&self.state);
        let Some(start) = st.fids.get(&nr).map(|f| f.file) else {
            return self.error(tag, EBADFID);
        };
        if wname.len() > MAX_WELEM {
            return self.error(tag, "walk: too many names");
        }
        if newnr != nr && st.fids.contains_key(&newnr) {
            self.freefid(&mut st, newnr);
        }
        st.tree.node_mut(start).refs += 1;
        let mut cur = start;
        let mut wqid = Vec::new();
        let mut err = None;
        for name in wname {
            let name = String::from_utf8_lossy(name);
            let next = if name == ".." {
                let up = st.tree.node(cur).parent.unwrap_or(cur);
                st.tree.node_mut(up).refs += 1;
                up
            } else {
                match self.file(&mut st, cur, &name) {
                    Ok(f) => f,
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            };
            st.tree.freefile(cur);
            wqid.push(st.tree.node(next).qid);
            cur = next;
        }
        if wqid.len() == wname.len() {
            if newnr == nr {
                let fid = st.fids.get_mut(&nr).expect("walked fid");
                let old = std::mem::replace(&mut fid.file, cur);
                st.tree.freefile(old);
            } else {
                Self::newfid(&mut st, newnr, cur);
            }
        } else {
            st.tree.freefile(cur);
        }
        drop(st);
        match err {
            Some(e) if wqid.is_empty() => self.error(tag, &e),
            _ => self.reply(Msg::Rwalk { tag, wqid }, tag),
        }
    }

    fn xclunk(&self, tag: u16, nr: u32) {
        if !self.freefid(&mut lock(&self.state), nr) {
            return self.error(tag, EBADFID);
        }
        self.reply(Msg::Rclunk { tag }, tag);
    }

    fn xstat(&self, tag: u16, nr: u32) {
        let st = lock(&self.state);
        let Some(f) = st.fids.get(&nr) else { return self.error(tag, EBADFID) };
        let (handle, file) = (f.handle.clone(), f.file);
        let path = self.syspath(&st.tree.makepath(file, ""));
        let uniq = st.tree.node(file).qid.path;
        drop(st);
        let d = match &handle {
            Some(h) => sys::fstat(h),
            None => sys::stat(&path),
        };
        match d {
            Ok(mut d) => {
                d.qid.path = uniq;
                match d.to_vec() {
                    Some(stat) => self.reply(Msg::Rstat { tag, stat }, tag),
                    None => self.error(tag, "stat: record too big"),
                }
            }
            Err(e) => self.error(tag, &e),
        }
    }

    fn iounit(&self, h: &Handle) -> u32 {
        sys::iounit(h).min(self.msize().saturating_sub(IO_HDR_SZ as u32))
    }

    fn xcreate(&self, tag: u16, nr: u32, name: &str, perm: u32, mode: u8) {
        if self.readonly {
            return self.error(tag, EREADONLY);
        }
        let mut st = lock(&self.state);
        let Some(parent) = st.fids.get(&nr).map(|f| f.file) else {
            return self.error(tag, EBADFID);
        };
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return self.error(tag, EBADNAME);
        }
        let path = st.tree.makepath(parent, name);
        if self.patterns.as_ref().is_some_and(|p| p.excluded(&path)) {
            return self.error(tag, "permission denied");
        }
        let h = match sys::create(&self.syspath(&path), mode, perm) {
            Ok(h) => h,
            Err(e) => return self.error(tag, &e),
        };
        let nf = match self.file(&mut st, parent, name) {
            Ok(nf) => nf,
            Err(e) => return self.error(tag, &e),
        };
        let iounit = self.iounit(&h);
        let fid = st.fids.get_mut(&nr).expect("create fid");
        fid.handle = Some(Arc::new(h));
        fid.mode = mode;
        fid.file = nf;
        *lock(&fid.dir) = DirState::default();
        st.tree.freefile(parent);
        let qid = st.tree.node(nf).qid;
        drop(st);
        self.reply(Msg::Rcreate { tag, qid, iounit }, tag);
    }

    /// `Xremove`; the fid is clunked whether or not the remove took, as
    /// remove(5) says.
    fn xremove(&self, tag: u16, nr: u32) {
        if self.readonly {
            return self.error(tag, EREADONLY);
        }
        let mut st = lock(&self.state);
        let Some(file) = st.fids.get(&nr).map(|f| f.file) else {
            return self.error(tag, EBADFID);
        };
        let path = st.tree.makepath(file, "");
        self.dbg(format_args!("\tremove: {path}"));
        let result = sys::remove(&self.syspath(&path));
        self.freefid(&mut st, nr);
        drop(st);
        match result {
            Ok(()) => self.reply(Msg::Rremove { tag }, tag),
            Err(e) => self.error(tag, &e),
        }
    }

    /// `Xwstat`: the record is the client's, passed through; a new name
    /// renames the walked file too.
    fn xwstat(&self, tag: u16, nr: u32, rec: &[u8]) {
        if self.readonly {
            return self.error(tag, EREADONLY);
        }
        let Some((d, _)) = Stat::decode(rec) else {
            return self.error(tag, "bad stat format");
        };
        let mut st = lock(&self.state);
        let Some(f) = st.fids.get(&nr) else { return self.error(tag, EBADFID) };
        let (handle, file) = (f.handle.clone(), f.file);
        let path = self.syspath(&st.tree.makepath(file, ""));
        let r = match &handle {
            Some(h) => sys::fwstat(h, rec),
            None => sys::wstat(&path, rec),
        };
        match r {
            Ok(()) => {
                let name = String::from_utf8_lossy(&d.name).into_owned();
                let n = st.tree.node_mut(file);
                if !name.is_empty() && name != n.name {
                    n.name = name;
                }
                drop(st);
                self.reply(Msg::Rwstat { tag }, tag);
            }
            Err(e) => {
                drop(st);
                self.error(tag, &e)
            }
        }
    }

    /// `slave`: `-R` refuses what would write, then an idle worker — or a
    /// new one — takes the request.
    fn slave(self: &Arc<Self>, m: Msg) {
        let tag = m.tag();
        if self.readonly {
            match &m {
                Msg::Twrite { .. } => return self.error(tag, EREADONLY),
                Msg::Topen { mode, .. } => {
                    let omode = mode & 3;
                    if (omode != OREAD && omode != OEXEC) || mode & (OTRUNC | ORCLOSE) != 0 {
                        return self.error(tag, EREADONLY);
                    }
                }
                _ => {}
            }
        }
        let mut procs = lock(&self.procs);
        for p in procs.iter() {
            let mut busy = lock(&p.busy);
            if busy.is_none() {
                *busy = Some(Busy { tag, flushes: Vec::new() });
                drop(busy);
                if p.tx.send(m).is_ok() {
                    return;
                }
                return self.error(tag, ENOPROCS);
            }
        }
        let (tx, rx) = channel();
        let p = Arc::new(Proc { busy: Mutex::new(Some(Busy { tag, flushes: Vec::new() })), tx, pid: AtomicU32::new(0) });
        let (srv, me) = (Arc::clone(self), Arc::clone(&p));
        if std::thread::Builder::new().name("exportfs-slave".into()).spawn(move || srv.blockingslave(&me, rx)).is_err() {
            return self.error(tag, ENOPROCS);
        }
        let _ = p.tx.send(m);
        procs.push(p);
    }

    /// `blockingslave`: a flush that came before the work skips it; one
    /// that came during is answered after the request's own reply.
    fn blockingslave(&self, me: &Proc, rx: Receiver<Msg>) {
        me.pid.store(std::process::id(), Ordering::Relaxed);
        sys::install_flush_handler();
        while let Ok(m) = rx.recv() {
            let flushed = lock(&me.busy).as_ref().is_some_and(|b| !b.flushes.is_empty());
            if !flushed {
                let tag = m.tag();
                match m {
                    Msg::Topen { fid, mode, .. } => self.slaveopen(tag, fid, mode),
                    Msg::Tread { fid, offset, count, .. } => self.slaveread(tag, fid, offset as u64, count),
                    Msg::Twrite { fid, offset, data, .. } => self.slavewrite(tag, fid, offset as u64, &data),
                    _ => self.error(tag, "exportfs: slave type error"),
                }
            }
            let flushes = lock(&me.busy).take().map(|b| b.flushes).unwrap_or_default();
            for tag in flushes {
                self.reply(Msg::Rflush { tag }, tag);
            }
        }
    }

    fn slaveopen(&self, tag: u16, nr: u32, mode: u8) {
        let mut st = lock(&self.state);
        let Some(f) = st.fids.get_mut(&nr) else { return self.error(tag, EBADFID) };
        f.handle = None;
        let file = f.file;
        let path = self.syspath(&st.tree.makepath(file, ""));
        drop(st);
        self.dbg(format_args!("\topen: {path} {mode}"));
        let opened = sys::open(&path, mode).and_then(|h| sys::fstat(&h).map(|d| (h, d)));
        let (h, d) = match opened {
            Ok(x) => x,
            Err(e) => return self.error(tag, &e),
        };
        let iounit = self.iounit(&h);
        let mut st = lock(&self.state);
        let Some(f) = st.fids.get_mut(&nr) else { return self.error(tag, EBADFID) };
        f.handle = Some(Arc::new(h));
        f.mode = mode;
        *lock(&f.dir) = DirState::default();
        let n = st.tree.node_mut(file);
        n.qid.r#type = d.qid.r#type;
        n.qid.vers = d.qid.vers;
        let qid = n.qid;
        drop(st);
        self.reply(Msg::Ropen { tag, qid, iounit }, tag);
    }

    fn slaveread(&self, tag: u16, nr: u32, offset: u64, count: u32) {
        let st = lock(&self.state);
        let Some(f) = st.fids.get(&nr) else { return self.error(tag, EBADFID) };
        let Some(h) = f.handle.clone() else { return self.error(tag, ENOTOPEN) };
        let dir = st.tree.node(f.file).qid.is_dir().then(|| (Arc::clone(&f.dir), st.tree.makepath(f.file, "")));
        drop(st);
        let n = count.min(self.msize().saturating_sub(IO_HDR_SZ as u32)) as usize;
        let mut data = vec![0u8; n];
        let r = match (&self.patterns, dir) {
            (Some(p), Some((ds, path))) => self.preaddir(p, &h, &mut lock(&ds), &path, &mut data, offset),
            _ => sys::pread(&h, &mut data, offset),
        };
        match r {
            Ok(r) => {
                data.truncate(r);
                self.reply(Msg::Rread { tag, data }, tag);
            }
            Err(e) => self.error(tag, &e),
        }
    }

    fn slavewrite(&self, tag: u16, nr: u32, offset: u64, data: &[u8]) {
        let h = {
            let st = lock(&self.state);
            let Some(f) = st.fids.get(&nr) else { return self.error(tag, EBADFID) };
            let Some(h) = f.handle.clone() else { return self.error(tag, ENOTOPEN) };
            h
        };
        let n = data.len().min(self.msize().saturating_sub(IO_HDR_SZ as u32) as usize);
        match sys::pwrite(&h, &data[..n], offset) {
            Ok(n) => self.reply(Msg::Rwrite { tag, count: n as u32 }, tag),
            Err(e) => self.error(tag, &e),
        }
    }

    /// `preaddir`: a directory read with the excluded names left out, so
    /// the offsets are exportfs's own and only a continuing read (or one
    /// from 0) is served.
    fn preaddir(
        &self,
        pats: &Patterns,
        h: &Handle,
        ds: &mut DirState,
        dirpath: &str,
        data: &mut [u8],
        offset: u64,
    ) -> Result<usize, String> {
        if offset == 0 && ds.offset != 0 {
            *ds = DirState::default();
        } else if offset != ds.offset {
            return Err(format!("can't seek dir {} to {offset}", ds.offset));
        }
        let mut r = 0;
        while r < data.len() {
            if ds.next >= ds.entries.len() {
                ds.entries = sys::dirread(h, &mut ds.raw)?;
                ds.next = 0;
                if ds.entries.is_empty() {
                    break;
                }
            }
            let d = &ds.entries[ds.next];
            ds.next += 1;
            let child = format!("{dirpath}/{}", String::from_utf8_lossy(&d.name));
            if pats.excluded(&child) {
                continue;
            }
            let rec = d.to_vec().ok_or("stat: record too big")?;
            if rec.len() > data.len() - r {
                ds.next -= 1;
                break;
            }
            data[r..r + rec.len()].copy_from_slice(&rec);
            r += rec.len();
            ds.offset += rec.len() as u64;
        }
        Ok(r)
    }

    /// The reading loop: one message at a time until end of file.
    pub fn serve(self: &Arc<Self>, rd: &mut dyn Read) -> Result<(), String> {
        let result = loop {
            match read_message(&mut &mut *rd, self.msize() as usize) {
                Ok(Some(bytes)) => match Msg::decode(&bytes) {
                    Some((m, _)) if m.kind().is_request() => self.request(m),
                    Some((m, _)) => self.error(m.tag(), "exportfs: bad message type"),
                    None => break Err("convM2S format error".to_string()),
                },
                Ok(None) => break Ok(()),
                Err(e) => break Err(e.to_string()),
            }
        };
        // fatal: the workers go with the conversation.
        lock(&self.procs).clear();
        result
    }
}

#[cfg(test)]
pub(crate) fn tests_tree() -> Tree {
    Tree::default()
}
