//! `fsys.c`: the plumber's 9P file server — `.`, `rules`, `send` and a
//! file per port — as one message machine.
//!
//! [`Fsys::handle`] takes one request and gives the replies it makes now,
//! in order. A read of a port is answered later, when a message comes
//! for the port: a `send` write answers every waiting read it reaches
//! before its own `Rwrite`, as the donor's `dispose` does. Each reader of
//! a port gets each message once; a reader's message can take several
//! reads; a reader's queued reads are answered newest first, as the
//! donor's list is kept. `plumb start` and `plumb client` actions are
//! handed to a [`Starter`].
//!
//! Where this is not the donor:
//!
//! * The donor's attach refuses a `uname` other than `$user`. The r9
//!   kernel attaches every mount as `glenda` (`port/src/devmnt.rs`), and
//!   authority is the mesh's, so the attach is accepted; the `/srv`
//!   entry is the owner's, 0600, as the donor posts it.
//! * A request on a fid that was never attached or walked to is refused
//!   `unknown fid`, where the donor uses a zeroed fid (and faults on its
//!   nil file).
//! * A directory read never answers more bytes than it was asked for.

use std::collections::HashMap;

use r9_9p::{DMDIR, IO_HDR_SZ, Msg, Qid, Stat};
use r9_plumb::{Plumbmsg, pack, unpackpartial};

use crate::matching::Exec;
use crate::rules::{NQID, Rules};

const QDIR: u64 = 0;
const QRULES: u64 = 1;
const QSEND: u64 = 2;

const OREAD: u8 = 0;
const OWRITE: u8 = 1;
const ORDWR: u8 = 2;
const OEXEC: u8 = 3;
const OTRUNC: u8 = 16;
const OCEXEC: u8 = 32;
const ORCLOSE: u8 = 64;

/// The donor's errors.
pub const EBADFCALL: &str = "bad fcall type";
pub const EPERM: &str = "permission denied";
pub const ENOTDIR: &str = "not a directory";
pub const ENOEXIST: &str = "plumb file does not exist";
pub const EISDIR: &str = "file is a directory";
pub const EBADMSG: &str = "bad plumb message format";
pub const ENOPORT: &str = "couldn't find destination for message";
pub const EINUSE: &str = "file already open";

/// Runs a `plumb start` or `plumb client` command (`execproc`).
pub trait Starter {
    fn start(&mut self, argv: Vec<Vec<u8>>);
}

impl<F: FnMut(Vec<Vec<u8>>)> Starter for F {
    fn start(&mut self, argv: Vec<Vec<u8>>) {
        self(argv)
    }
}

struct Dirtab {
    name: Vec<u8>,
    qtype: u8,
    qid: u64,
    perm: u32,
    nopen: usize,
    /// Fids open on the file, newest first.
    fopen: Vec<u32>,
    holdq: Vec<Plumbmsg>,
    /// Waiting reads, newest first.
    readq: Vec<Readreq>,
    sendq: Vec<Sendreq>,
}

struct Readreq {
    fid: u32,
    tag: u16,
    count: u32,
}

struct Sendreq {
    fids: Vec<Option<u32>>,
    nleft: usize,
    msg: Plumbmsg,
    pack: Option<Vec<u8>>,
}

#[derive(Default)]
struct Fid {
    busy: bool,
    open: bool,
    mode: u8,
    qid: Qid,
    dir: usize,
    offset: usize,
    writebuf: Vec<u8>,
}

/// The plumber: its rules and its file tree.
pub struct Fsys {
    pub rules: Rules,
    user: Vec<u8>,
    dir: Vec<Dirtab>,
    fids: HashMap<u32, Fid>,
    rulesref: usize,
    messagesize: usize,
    clock: u32,
    starter: Box<dyn Starter + Send>,
}

fn dirtab(name: &[u8], qtype: u8, qid: u64, perm: u32) -> Dirtab {
    Dirtab {
        name: name.to_vec(),
        qtype,
        qid,
        perm,
        nopen: 0,
        fopen: Vec::new(),
        holdq: Vec::new(),
        readq: Vec::new(),
        sendq: Vec::new(),
    }
}

fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}

fn rerror(tag: u16, ename: &str) -> Msg {
    Msg::Rerror { tag, ename: ename.as_bytes().to_vec() }
}

impl Fsys {
    /// A plumber with `rules` (its ports made), owned by `user`.
    pub fn new(rules: Rules, user: &str, starter: Box<dyn Starter + Send>) -> Fsys {
        let mut fsys = Fsys {
            rules,
            user: user.as_bytes().to_vec(),
            dir: vec![
                dirtab(b".", Qid::QTDIR, QDIR, 0o500 | DMDIR),
                dirtab(b"rules", Qid::QTFILE, QRULES, 0o600),
                dirtab(b"send", Qid::QTFILE, QSEND, 0o200),
            ],
            fids: HashMap::new(),
            rulesref: 0,
            messagesize: 8192 + IO_HDR_SZ,
            clock: now(),
            starter,
        };
        fsys.rules.makeports();
        fsys.syncports();
        fsys
    }

    /// The negotiated message size.
    pub fn msize(&self) -> usize {
        self.messagesize
    }

    /// The ports, in the order they were made.
    pub fn ports(&self) -> Vec<String> {
        self.dir[NQID..].iter().map(|d| String::from_utf8_lossy(&d.name).into_owned()).collect()
    }

    // addport's half in the file table: a file per port the rules made.
    fn syncports(&mut self) {
        while self.dir.len() - NQID < self.rules.ports.len() {
            let i = self.dir.len();
            let name = self.rules.ports[i - NQID].clone();
            self.dir.push(dirtab(&name, Qid::QTFILE, i as u64, 0o400));
        }
    }

    fn dostat(&self, d: usize, clock: u32) -> Stat {
        let d = &self.dir[d];
        Stat {
            qid: Qid::new(d.qtype, 0, d.qid),
            mode: d.perm,
            length: 0,
            name: d.name.clone(),
            uid: self.user.clone(),
            gid: self.user.clone(),
            muid: self.user.clone(),
            atime: clock,
            mtime: clock,
            ..Stat::default()
        }
    }

    fn queuesend(&mut self, d: usize, m: Plumbmsg) {
        let fids: Vec<Option<u32>> = self.dir[d].fopen.iter().map(|&f| Some(f)).collect();
        let nleft = fids.len();
        self.dir[d].sendq.push(Sendreq { fids, nleft, msg: m, pack: None });
    }

    fn queueread(&mut self, d: usize, fid: u32, tag: u16, count: u32) {
        self.dir[d].readq.insert(0, Readreq { fid, tag, count });
    }

    fn drainqueue(&mut self, d: usize, out: &mut Vec<Msg>) {
        let limit = self.messagesize - IO_HDR_SZ;
        let mut si = 0;
        while si < self.dir[d].sendq.len() {
            for i in 0..self.dir[d].sendq[si].fids.len() {
                let Some(fid) = self.dir[d].sendq[si].fids[i] else { continue };
                let Some(ri) = self.dir[d].readq.iter().position(|r| r.fid == fid) else {
                    continue;
                };
                let r = self.dir[d].readq.remove(ri);
                let s = &mut self.dir[d].sendq[si];
                let packed = s.pack.get_or_insert_with(|| pack(&s.msg));
                let offset = self.fids.get(&fid).map_or(0, |f| f.offset);
                let n = packed.len().saturating_sub(offset).min(limit).min(r.count as usize);
                let data = packed[offset.min(packed.len())..offset.min(packed.len()) + n].to_vec();
                let done = offset + n >= packed.len();
                out.push(Msg::Rread { tag: r.tag, data });
                if let Some(f) = self.fids.get_mut(&fid) {
                    f.offset = if done { 0 } else { offset + n };
                }
                if done {
                    s.fids[i] = None;
                    s.nleft -= 1;
                }
            }
            if self.dir[d].sendq[si].nleft == 0 {
                self.dir[d].sendq.remove(si);
            } else {
                si += 1;
            }
        }
    }

    fn flushqueue(&mut self, d: usize, oldtag: u16) {
        if let Some(i) = self.dir[d].readq.iter().position(|r| r.tag == oldtag) {
            self.dir[d].readq.remove(i);
        }
    }

    fn removesenders(&mut self, d: usize, fid: u32) {
        let mut si = 0;
        while si < self.dir[d].sendq.len() {
            let s = &mut self.dir[d].sendq[si];
            if let Some(slot) = s.fids.iter_mut().find(|f| **f == Some(fid)) {
                *slot = None;
                s.nleft -= 1;
            }
            if s.nleft == 0 {
                self.dir[d].sendq.remove(si);
            } else {
                si += 1;
            }
        }
    }

    fn queueheld(&mut self, d: usize) {
        for m in std::mem::take(&mut self.dir[d].holdq) {
            self.queuesend(d, m);
        }
    }

    fn startup(&mut self, rs: Option<usize>, m: &Plumbmsg, e: Option<&mut Exec>) -> Option<String> {
        let rs = rs.map(|i| &self.rules.rules[i]);
        match self.rules.startup(rs, m, e) {
            Ok(argv) => {
                self.starter.start(argv);
                None
            }
            Err(err) => Some(err.into()),
        }
    }

    fn dispose(
        &mut self,
        tag: u16,
        count: u32,
        m: Plumbmsg,
        rs: Option<usize>,
        mut e: Option<Exec>,
        out: &mut Vec<Msg>,
    ) {
        let mut err = None;
        if m.dst.is_empty() {
            err = Some(ENOPORT.to_string());
            if rs.is_some() {
                err = self.startup(rs, &m, e.as_mut());
            }
        } else if let Some(d) = (NQID..self.dir.len()).find(|&i| self.dir[i].name == m.dst) {
            if self.dir[d].nopen == 0 {
                err = self.startup(rs, &m, e.as_mut());
                if e.as_ref().is_some_and(|e| e.holdforclient) {
                    self.dir[d].holdq.push(m);
                }
            } else {
                self.queuesend(d, m);
                self.drainqueue(d, out);
            }
        }
        out.push(match err {
            Some(err) => rerror(tag, &err),
            None => Msg::Rwrite { tag, count },
        });
    }

    fn busy(&self, fid: u32) -> Option<&Fid> {
        self.fids.get(&fid).filter(|f| f.busy)
    }

    /// One request, and the replies it makes now. A port read makes none:
    /// its reply comes with the message for it.
    pub fn handle(&mut self, t: Msg) -> Vec<Msg> {
        let mut out = Vec::new();
        let tag = t.tag();
        let fid = match &t {
            Msg::Tversion { .. } | Msg::Tauth { .. } | Msg::Tattach { .. } | Msg::Tclunk { .. } => {
                None
            }
            Msg::Twalk { fid, .. }
            | Msg::Topen { fid, .. }
            | Msg::Tcreate { fid, .. }
            | Msg::Tread { fid, .. }
            | Msg::Twrite { fid, .. }
            | Msg::Tremove { fid, .. }
            | Msg::Tstat { fid, .. }
            | Msg::Twstat { fid, .. } => Some(*fid),
            _ => None,
        };
        if let Some(fid) = fid
            && self.busy(fid).is_none()
        {
            out.push(rerror(tag, "unknown fid"));
            return out;
        }
        match t {
            Msg::Tversion { msize, version, .. } => {
                if msize < 256 {
                    out.push(rerror(tag, "version: message size too small"));
                    return out;
                }
                self.messagesize = self.messagesize.min(msize as usize);
                if !version.starts_with(b"9P2000") {
                    out.push(rerror(tag, "unrecognized 9P version"));
                } else {
                    out.push(Msg::Rversion {
                        tag,
                        msize: self.messagesize as u32,
                        version: b"9P2000".to_vec(),
                    });
                }
            }
            Msg::Tauth { .. } => out.push(rerror(tag, "plumber: authentication not required")),
            Msg::Tattach { fid, .. } => {
                let f = self.fids.entry(fid).or_default();
                f.busy = true;
                f.open = false;
                f.qid = Qid::new(Qid::QTDIR, 0, QDIR);
                f.dir = 0;
                out.push(Msg::Rattach { tag, qid: f.qid });
            }
            Msg::Tflush { oldtag, .. } => {
                for d in NQID..self.dir.len() {
                    self.flushqueue(d, oldtag);
                }
                out.push(Msg::Rflush { tag });
            }
            Msg::Twalk { fid, newfid, wname, .. } => out.push(self.walk(tag, fid, newfid, &wname)),
            Msg::Topen { fid, mode, .. } => out.push(self.open(tag, fid, mode)),
            Msg::Tcreate { .. } | Msg::Twstat { .. } | Msg::Tremove { .. } => {
                out.push(rerror(tag, EPERM))
            }
            Msg::Tread { fid, offset, count, .. } => self.read(tag, fid, offset, count, &mut out),
            Msg::Twrite { fid, data, .. } => self.write(tag, fid, data, &mut out),
            Msg::Tclunk { fid, .. } => {
                self.clunk(fid);
                out.push(Msg::Rclunk { tag });
            }
            Msg::Tstat { fid, .. } => {
                let d = self.fids[&fid].dir;
                let stat = self.dostat(d, self.clock).to_vec().unwrap_or_default();
                out.push(Msg::Rstat { tag, stat });
            }
            _ => out.push(rerror(tag, EBADFCALL)),
        }
        out
    }

    fn walk(&mut self, tag: u16, fid: u32, newfid: u32, wname: &[Vec<u8>]) -> Msg {
        let (open, fdir, fqid) = {
            let f = &self.fids[&fid];
            (f.open, f.dir, f.qid)
        };
        if open {
            return rerror(tag, "clone of an open fid");
        }
        let mut target = fid;
        let mut cloned = false;
        if fid != newfid {
            let nf = self.fids.entry(newfid).or_default();
            if nf.busy {
                return rerror(tag, "clone to a busy fid");
            }
            nf.busy = true;
            nf.open = false;
            nf.dir = fdir;
            nf.qid = fqid;
            target = newfid;
            cloned = true;
        }
        let mut wqid = Vec::new();
        let mut err = None;
        let mut dir = fdir;
        let mut q = fqid;
        for name in wname {
            if !q.is_dir() {
                err = Some(ENOTDIR);
                break;
            }
            if name == b".." {
                q = Qid::new(Qid::QTDIR, 0, QDIR);
                wqid.push(q);
                continue;
            }
            match (dir + 1..self.dir.len()).find(|&i| self.dir[i].name == *name) {
                Some(i) => {
                    q = Qid::new(self.dir[i].qtype, 0, self.dir[i].qid);
                    dir = i;
                    wqid.push(q);
                }
                None => {
                    err = Some(ENOEXIST);
                    break;
                }
            }
        }
        if err.is_some() || wqid.len() < wname.len() {
            if cloned && let Some(nf) = self.fids.get_mut(&newfid) {
                nf.busy = false;
            }
        } else if let Some(f) = self.fids.get_mut(&target) {
            f.qid = q;
            f.dir = dir;
        }
        match err {
            Some(err) => rerror(tag, err),
            None => Msg::Rwalk { tag, wqid },
        }
    }

    fn open(&mut self, tag: u16, fid: u32, tmode: u8) -> Msg {
        let (qid, d) = {
            let f = &self.fids[&fid];
            (f.qid, f.dir)
        };
        let mut clearrules = false;
        if tmode & OTRUNC != 0 {
            if qid.path != QRULES {
                return rerror(tag, EPERM);
            }
            clearrules = true;
        }
        let mode = tmode & !(OTRUNC | OCEXEC);
        if mode == OEXEC || mode & ORCLOSE != 0 {
            return rerror(tag, EPERM);
        }
        let m = match mode {
            OREAD => 0o400,
            OWRITE => 0o200,
            ORDWR => 0o600,
            _ => return rerror(tag, EPERM),
        };
        if (self.dir[d].perm & !DMDIR) & m != m {
            return rerror(tag, EPERM);
        }
        if qid.path == QRULES && (mode == OWRITE || mode == ORDWR) {
            if self.rulesref != 0 {
                return rerror(tag, EINUSE);
            }
            self.rulesref += 1;
        }
        if clearrules {
            self.rules.writerules(None);
            self.rules.rules.clear();
            self.syncports();
        }
        if let Some(f) = self.fids.get_mut(&fid) {
            f.mode = mode;
            f.open = true;
        }
        self.dir[d].nopen += 1;
        self.dir[d].fopen.insert(0, fid);
        self.queueheld(d);
        Msg::Ropen { tag, qid, iounit: 0 }
    }

    fn read(&mut self, tag: u16, fid: u32, offset: i64, count: u32, out: &mut Vec<Msg>) {
        let (qid, d) = {
            let f = &self.fids[&fid];
            (f.qid, f.dir)
        };
        if qid.path != QDIR {
            if qid.path == QRULES {
                let p = self.rules.printrules();
                let n = p.len();
                let o = usize::try_from(offset).unwrap_or(usize::MAX);
                let data =
                    if o >= n { Vec::new() } else { p[o..n.min(o + count as usize)].to_vec() };
                out.push(Msg::Rread { tag, data });
                return;
            }
            if (qid.path as usize) < NQID {
                out.push(rerror(tag, "internal error: unknown read port"));
                return;
            }
            self.queueread(d, fid, tag, count);
            self.drainqueue(d, out);
            return;
        }
        let o = usize::try_from(offset).unwrap_or(usize::MAX);
        let e = o.saturating_add(count as usize);
        let clock = now();
        let room = (self.messagesize - IO_HDR_SZ).min(count as usize);
        let mut b = Vec::new();
        let mut i = 0;
        for d in 1..self.dir.len() {
            if i >= e {
                break;
            }
            let Some(stat) = self.dostat(d, clock).to_vec() else { break };
            let len = stat.len();
            if i >= o {
                if b.len() + len > room {
                    break;
                }
                b.extend_from_slice(&stat);
            }
            i += len;
        }
        out.push(Msg::Rread { tag, data: b });
    }

    fn write(&mut self, tag: u16, fid: u32, data: Vec<u8>, out: &mut Vec<Msg>) {
        let count = data.len() as u32;
        let qid = self.fids[&fid].qid;
        match qid.path {
            QDIR => out.push(rerror(tag, EISDIR)),
            QRULES => {
                self.clock = now();
                let err = self.rules.writerules(Some(&data));
                self.syncports();
                out.push(match err {
                    Some(err) => rerror(tag, &err),
                    None => Msg::Rwrite { tag, count },
                });
            }
            QSEND => {
                let f = self.fids.get_mut(&fid).expect("busy fid");
                let buf = if f.offset == 0 {
                    data
                } else {
                    let mut buf = std::mem::take(&mut f.writebuf);
                    buf.truncate(f.offset);
                    buf.extend_from_slice(&data);
                    buf
                };
                let (m, more) = unpackpartial(&buf);
                let Some(mut m) = m else {
                    if more == 0 {
                        f.offset = 0;
                        f.writebuf.clear();
                        out.push(rerror(tag, EBADMSG));
                        return;
                    }
                    f.offset = buf.len();
                    f.writebuf = buf;
                    out.push(Msg::Rwrite { tag, count });
                    return;
                };
                f.offset = 0;
                f.writebuf.clear();
                for i in 0..self.rules.rules.len() {
                    if let Some(e) = self.rules.matchruleset(&mut m, &self.rules.rules[i]) {
                        self.dispose(tag, count, m, Some(i), Some(e), out);
                        return;
                    }
                }
                self.dispose(tag, count, m, None, None, out);
            }
            _ => out.push(rerror(tag, "internal error: write to unknown file")),
        }
    }

    fn clunk(&mut self, fid: u32) {
        let Some(f) = self.fids.get(&fid) else { return };
        if f.open {
            let (d, mode) = (f.dir, f.mode);
            self.dir[d].nopen -= 1;
            if self.dir[d].qid == QRULES && (mode == OWRITE || mode == ORDWR) {
                self.rules.writerules(None);
                self.syncports();
                self.rulesref -= 1;
            }
            if let Some(i) = self.dir[d].fopen.iter().position(|&x| x == fid) {
                self.dir[d].fopen.remove(i);
                self.removesenders(d, fid);
            }
        }
        if let Some(f) = self.fids.get_mut(&fid) {
            f.busy = false;
            f.open = false;
            f.offset = 0;
            f.writebuf.clear();
        }
    }
}

/// Serve one conversation on `conn` until it ends: the donor's
/// `fsysproc`, one message at a time.
pub fn serve<C: std::io::Read + std::io::Write>(
    conn: &mut C,
    fsys: &mut Fsys,
) -> std::io::Result<()> {
    loop {
        let Some(bytes) = r9_9p::read_message(conn, fsys.msize())? else { return Ok(()) };
        let Some((t, _)) = Msg::decode(&bytes) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "convert error in convM2S",
            ));
        };
        for r in fsys.handle(t) {
            let Some(reply) = r.to_vec() else {
                return Err(std::io::Error::other("convert error in convS2M"));
            };
            r9_9p::write_message(conn, &reply)?;
        }
    }
}
