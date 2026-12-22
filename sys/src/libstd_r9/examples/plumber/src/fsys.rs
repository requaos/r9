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
//! The extended `9P2000.aead-local` dialect is negotiated by `Tversion`
//! with the classic fallback kept intact. Requests and replies then use
//! the cleartext extended envelope with volatility TLVs, `Tcompound`
//! metadata reads, and `Tstream`/`Rstream` credit-paced port readers.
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

use std::collections::{HashMap, VecDeque};

use r9_9p::{
    COMPOUND_EINVAL, COMPOUND_EIO, COMPOUND_ENOENT, COMPOUND_OK, DMDIR, EXT_IO_HDR_SZ, Exts,
    FID_CURRENT, IO_HDR_SZ, MAX_COMPOUND_OPS, Msg, Qid, QidVolatility, STREAM_CREDIT, STREAM_DATA,
    STREAM_FIN, STREAM_OPEN_READ, STREAM_OPEN_WRITE, STREAM_TIER_BULK, Stat, VERSION_EXTENDED,
    VolatilityClass, decode_ext_msg, encode_ext_msg,
};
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

const STREAM_CREDIT_WINDOW: u32 = 64 * 1024;
const CALLBACK_TAG_FIRST: u16 = 0x8000;
const CALLBACK_TAG_LAST: u16 = 0xFFFE;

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

enum ReadReply {
    Classic { tag: u16 },
    Stream { tag: u16, stream_id: u32, offset: u64 },
}

impl ReadReply {
    fn tag(&self) -> u16 {
        match *self {
            ReadReply::Classic { tag } | ReadReply::Stream { tag, .. } => tag,
        }
    }
}

struct Readreq {
    fid: u32,
    count: u32,
    reply: ReadReply,
}

#[derive(Clone, Copy)]
struct StreamState {
    fid: u32,
    readable: bool,
    writable: bool,
    ceiling: u32,
    credit: u32,
    committed: u64,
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
    extended: bool,
    lease_gens: HashMap<u64, u64>,
    callbacks: VecDeque<Msg>,
    next_cb_tag: u16,
    streams: HashMap<u32, StreamState>,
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

fn compound_status(ename: &[u8]) -> u16 {
    match ename {
        b"file does not exist"
        | b"file not found"
        | b"plumb file does not exist"
        | b"unknown fid"
        | b"no such file"
        | b"bad fid" => COMPOUND_ENOENT,
        _ => COMPOUND_EIO,
    }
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
            extended: false,
            lease_gens: HashMap::new(),
            callbacks: VecDeque::new(),
            next_cb_tag: CALLBACK_TAG_FIRST,
            streams: HashMap::new(),
        };
        fsys.rules.makeports();
        fsys.syncports();
        fsys
    }

    /// The negotiated message size.
    pub fn msize(&self) -> usize {
        self.messagesize
    }

    /// Whether the extended dialect was negotiated on this session.
    pub fn is_extended(&self) -> bool {
        self.extended
    }

    /// Drain server-pushed callbacks (`Tlease_revoke`).
    pub fn take_callbacks(&mut self) -> Vec<Msg> {
        self.callbacks.drain(..).collect()
    }

    /// The ports, in the order they were made.
    pub fn ports(&self) -> Vec<String> {
        self.dir[NQID..].iter().map(|d| String::from_utf8_lossy(&d.name).into_owned()).collect()
    }

    fn volatility_class(path: u64) -> VolatilityClass {
        if path < NQID as u64 {
            VolatilityClass::Leased
        } else {
            VolatilityClass::Volatile
        }
    }

    fn stream_marked_path(path: u64) -> bool {
        path >= NQID as u64
    }

    fn stream_prio(credit: u32) -> u32 {
        (STREAM_TIER_BULK << 30) | (credit & 0x3fff_ffff)
    }

    fn stream_exts(path: u64, credit: u32) -> Exts {
        Exts {
            qid_volatility: (Self::volatility_class(path) == VolatilityClass::Volatile).then(|| {
                QidVolatility::new(VolatilityClass::Volatile, 0, 0)
            }),
            stream_prio: Some(Self::stream_prio(credit)),
            ..Exts::default()
        }
    }

    fn node_exts(&mut self, qid: Qid, granted_mode: u8) -> Exts {
        let class = Self::volatility_class(qid.path);
        let lease_gen = if class == VolatilityClass::Leased {
            *self.lease_gens.entry(qid.path).or_insert(1)
        } else {
            0
        };
        let mut exts = Exts {
            qid_volatility: Some(QidVolatility::new(class, lease_gen, granted_mode)),
            ..Exts::default()
        };
        if Self::stream_marked_path(qid.path) {
            exts.stream_prio = Some(Self::stream_prio(STREAM_CREDIT_WINDOW));
        }
        exts
    }

    fn next_callback_tag(&mut self) -> u16 {
        let tag = self.next_cb_tag;
        self.next_cb_tag = if tag >= CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
        tag
    }

    fn revoke(&mut self, path: u64) {
        let lease_gen = {
            let entry = self.lease_gens.entry(path).or_insert(1);
            *entry = entry.wrapping_add(1);
            if *entry == 0 {
                *entry = 2;
            }
            *entry
        };
        if !self.extended {
            return;
        }
        let tag = self.next_callback_tag();
        let mut block_ranges = Vec::with_capacity(8);
        block_ranges.extend_from_slice(&0u32.to_le_bytes());
        block_ranges.extend_from_slice(&u32::MAX.to_le_bytes());
        self.callbacks.push_back(Msg::TleaseRevoke {
            tag,
            qid_path: path,
            lease_gen,
            target_mode: 2,
            num_blocks: 1,
            block_ranges,
        });
    }

    // addport's half in the file table: a file per port the rules made.
    fn syncports(&mut self) -> bool {
        let before = self.dir.len();
        while self.dir.len() - NQID < self.rules.ports.len() {
            let i = self.dir.len();
            let name = self.rules.ports[i - NQID].clone();
            self.dir.push(dirtab(&name, Qid::QTFILE, i as u64, 0o400));
        }
        self.dir.len() != before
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

    fn queueread(&mut self, d: usize, fid: u32, reply: ReadReply, count: u32) {
        self.dir[d].readq.insert(0, Readreq { fid, count, reply });
    }

    fn drainqueue(&mut self, d: usize, out: &mut Vec<(Msg, Exts)>) {
        let classic_limit = self.messagesize.saturating_sub(IO_HDR_SZ);
        let stream_limit = self.messagesize.saturating_sub(EXT_IO_HDR_SZ + 16);
        let mut si = 0;
        while si < self.dir[d].sendq.len() {
            let nfids = self.dir[d].sendq[si].fids.len();
            for i in 0..nfids {
                let Some(fid) = self.dir[d].sendq[si].fids[i] else { continue };
                let Some(ri) = self.dir[d].readq.iter().position(|r| r.fid == fid) else {
                    continue;
                };
                let r = self.dir[d].readq.remove(ri);
                let offset = self.fids.get(&fid).map_or(0, |f| f.offset);
                let limit = match r.reply {
                    ReadReply::Classic { .. } => classic_limit,
                    ReadReply::Stream { .. } => stream_limit,
                };
                let (data, done) = {
                    let s = &mut self.dir[d].sendq[si];
                    let packed = s.pack.get_or_insert_with(|| pack(&s.msg));
                    let n = packed.len().saturating_sub(offset).min(limit).min(r.count as usize);
                    let start = offset.min(packed.len());
                    let end = start.saturating_add(n).min(packed.len());
                    (packed[start..end].to_vec(), offset.saturating_add(n) >= packed.len())
                };
                let data_len = data.len();
                match r.reply {
                    ReadReply::Classic { tag } => {
                        out.push((Msg::Rread { tag, data }, Exts::default()));
                    }
                    ReadReply::Stream { tag, stream_id, offset: req_offset } => {
                        let path = self.fids.get(&fid).map_or(0, |f| f.qid.path);
                        let n = data_len as u32;
                        let (chunk_seq, credit) = match self.streams.get_mut(&stream_id) {
                            Some(st) => {
                                st.credit = st.credit.saturating_sub(n);
                                if !st.writable && n > 0 {
                                    st.committed = req_offset.saturating_add(n as u64);
                                }
                                (st.committed, st.credit)
                            }
                            None => (req_offset.saturating_add(n as u64), 0),
                        };
                        out.push((
                            Msg::Rstream { tag, stream_id, chunk_seq, data },
                            Self::stream_exts(path, credit),
                        ));
                    }
                }
                if let Some(f) = self.fids.get_mut(&fid) {
                    f.offset = if done { 0 } else { offset.saturating_add(data_len) };
                }
                if done {
                    let s = &mut self.dir[d].sendq[si];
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
        if let Some(i) = self.dir[d].readq.iter().position(|r| r.reply.tag() == oldtag) {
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
        out: &mut Vec<(Msg, Exts)>,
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
            Some(err) => (rerror(tag, &err), Exts::default()),
            None => (Msg::Rwrite { tag, count }, Exts::default()),
        });
    }

    fn busy(&self, fid: u32) -> Option<&Fid> {
        self.fids.get(&fid).filter(|f| f.busy)
    }

    /// One request, and the replies it makes now. A port read makes none:
    /// its reply comes with the message for it.
    pub fn handle(&mut self, t: Msg) -> Vec<Msg> {
        self.handle_with_exts(t, &Exts::default()).into_iter().map(|(m, _)| m).collect()
    }

    /// Answer one request with the extension TLVs of its replies.
    pub fn handle_with_exts(&mut self, t: Msg, request_exts: &Exts) -> Vec<(Msg, Exts)> {
        let mut out = Vec::new();
        self.dispatch(t, &mut out);
        if request_exts.obinary {
            for (_, exts) in &mut out {
                exts.obinary = true;
            }
        }
        out
    }

    fn dispatch(&mut self, t: Msg, out: &mut Vec<(Msg, Exts)>) {
        let tag = t.tag();
        let fid = match &t {
            Msg::Tversion { .. }
            | Msg::Tauth { .. }
            | Msg::Tattach { .. }
            | Msg::Tflush { .. }
            | Msg::Tclunk { .. }
            | Msg::Tcompound { .. }
            | Msg::Tstream { .. }
            | Msg::RleaseAck { .. } => None,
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
            out.push((rerror(tag, "unknown fid"), Exts::default()));
            return;
        }
        match t {
            Msg::Tversion { msize, version, .. } => {
                if msize < 256 {
                    out.push((rerror(tag, "version: message size too small"), Exts::default()));
                    return;
                }
                self.messagesize = self.messagesize.min(msize as usize);
                if version == VERSION_EXTENDED {
                    self.extended = true;
                    out.push((
                        Msg::Rversion {
                            tag,
                            msize: self.messagesize as u32,
                            version: VERSION_EXTENDED.to_vec(),
                        },
                        Exts::default(),
                    ));
                } else if version.starts_with(b"9P") {
                    self.extended = false;
                    out.push((
                        Msg::Rversion {
                            tag,
                            msize: self.messagesize as u32,
                            version: b"9P2000".to_vec(),
                        },
                        Exts::default(),
                    ));
                } else {
                    self.extended = false;
                    out.push((rerror(tag, "unrecognized 9P version"), Exts::default()));
                }
            }
            Msg::Tauth { .. } => {
                out.push((rerror(tag, "plumber: authentication not required"), Exts::default()))
            }
            Msg::Tattach { fid, .. } => {
                let qid = {
                    let f = self.fids.entry(fid).or_default();
                    f.busy = true;
                    f.open = false;
                    f.qid = Qid::new(Qid::QTDIR, 0, QDIR);
                    f.dir = 0;
                    f.qid
                };
                let exts = self.node_exts(qid, 0);
                out.push((Msg::Rattach { tag, qid }, exts));
            }
            Msg::Tflush { oldtag, .. } => {
                for d in NQID..self.dir.len() {
                    self.flushqueue(d, oldtag);
                }
                out.push((Msg::Rflush { tag }, Exts::default()));
            }
            Msg::Twalk { fid, newfid, wname, .. } => {
                let reply = self.walk(tag, fid, newfid, &wname);
                out.push(reply);
            }
            Msg::Topen { fid, mode, .. } => {
                let reply = self.open(tag, fid, mode);
                out.push(reply);
            }
            Msg::Tcreate { .. } | Msg::Twstat { .. } | Msg::Tremove { .. } => {
                out.push((rerror(tag, EPERM), Exts::default()))
            }
            Msg::Tread { fid, offset, count, .. } => {
                self.read(tag, fid, offset, count, out);
            }
            Msg::Twrite { fid, data, .. } => self.write(tag, fid, data, out),
            Msg::Tclunk { fid, .. } => {
                self.clunk(fid);
                self.streams.retain(|_, st| st.fid != fid);
                out.push((Msg::Rclunk { tag }, Exts::default()));
            }
            Msg::Tstat { fid, .. } => {
                let d = self.fids[&fid].dir;
                let stat = self.dostat(d, self.clock).to_vec().unwrap_or_default();
                out.push((Msg::Rstat { tag, stat }, Exts::default()));
            }
            Msg::Tcompound { num_ops, op_stream, .. } => {
                if !self.extended {
                    out.push((rerror(tag, EBADFCALL), Exts::default()));
                    return;
                }
                let (num_completed, status, result_stream) =
                    self.handle_compound(num_ops, &op_stream);
                out.push((
                    Msg::Rcompound { tag, num_completed, status, result_stream },
                    Exts::default(),
                ));
            }
            Msg::Tstream { fid_handle, stream_id, offset, count, flags, data, .. } => {
                if !self.extended {
                    out.push((rerror(tag, EBADFCALL), Exts::default()));
                    return;
                }
                self.handle_stream(tag, fid_handle, stream_id, offset, count, flags, data, out);
            }
            Msg::RleaseAck { .. } => {}
            _ => out.push((rerror(tag, EBADFCALL), Exts::default())),
        }
    }

    fn walk(&mut self, tag: u16, fid: u32, newfid: u32, wname: &[Vec<u8>]) -> (Msg, Exts) {
        let (open, fdir, fqid) = {
            let f = &self.fids[&fid];
            (f.open, f.dir, f.qid)
        };
        if open {
            return (rerror(tag, "clone of an open fid"), Exts::default());
        }
        let mut target = fid;
        let mut cloned = false;
        if fid != newfid {
            let nf = self.fids.entry(newfid).or_default();
            if nf.busy {
                return (rerror(tag, "clone to a busy fid"), Exts::default());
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
            return (rerror(tag, err.unwrap_or(ENOEXIST)), Exts::default());
        }
        if let Some(f) = self.fids.get_mut(&target) {
            f.qid = q;
            f.dir = dir;
        }
        let exts = self.node_exts(q, 0);
        (Msg::Rwalk { tag, wqid }, exts)
    }

    fn open(&mut self, tag: u16, fid: u32, tmode: u8) -> (Msg, Exts) {
        let (qid, d) = {
            let f = &self.fids[&fid];
            (f.qid, f.dir)
        };
        let mut clearrules = false;
        if tmode & OTRUNC != 0 {
            if qid.path != QRULES {
                return (rerror(tag, EPERM), Exts::default());
            }
            clearrules = true;
        }
        let mode = tmode & !(OTRUNC | OCEXEC);
        if mode == OEXEC || mode & ORCLOSE != 0 {
            return (rerror(tag, EPERM), Exts::default());
        }
        let m = match mode {
            OREAD => 0o400,
            OWRITE => 0o200,
            ORDWR => 0o600,
            _ => return (rerror(tag, EPERM), Exts::default()),
        };
        if (self.dir[d].perm & !DMDIR) & m != m {
            return (rerror(tag, EPERM), Exts::default());
        }
        if qid.path == QRULES && (mode == OWRITE || mode == ORDWR) {
            if self.rulesref != 0 {
                return (rerror(tag, EINUSE), Exts::default());
            }
            self.rulesref += 1;
        }
        if clearrules {
            self.rules.writerules(None);
            self.rules.rules.clear();
            let ports_changed = self.syncports();
            self.revoke(QRULES);
            if ports_changed {
                self.revoke(QDIR);
            }
        }
        if let Some(f) = self.fids.get_mut(&fid) {
            f.mode = mode;
            f.open = true;
        }
        self.dir[d].nopen += 1;
        self.dir[d].fopen.insert(0, fid);
        self.queueheld(d);
        let granted = match tmode & 3 {
            OREAD => 1,
            OWRITE | ORDWR => 2,
            _ => 0,
        };
        let exts = self.node_exts(qid, granted);
        (Msg::Ropen { tag, qid, iounit: 0 }, exts)
    }

    fn read(&mut self, tag: u16, fid: u32, offset: i64, count: u32, out: &mut Vec<(Msg, Exts)>) {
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
                out.push((Msg::Rread { tag, data }, Exts::default()));
                return;
            }
            if (qid.path as usize) < NQID {
                out.push((rerror(tag, "internal error: unknown read port"), Exts::default()));
                return;
            }
            self.queueread(d, fid, ReadReply::Classic { tag }, count);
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
        out.push((Msg::Rread { tag, data: b }, Exts::default()));
    }

    fn write(&mut self, tag: u16, fid: u32, data: Vec<u8>, out: &mut Vec<(Msg, Exts)>) {
        let count = data.len() as u32;
        let qid = self.fids[&fid].qid;
        match qid.path {
            QDIR => out.push((rerror(tag, EISDIR), Exts::default())),
            QRULES => {
                self.clock = now();
                let err = self.rules.writerules(Some(&data));
                let ports_changed = self.syncports();
                self.revoke(QRULES);
                if ports_changed {
                    self.revoke(QDIR);
                }
                out.push(match err {
                    Some(err) => (rerror(tag, &err), Exts::default()),
                    None => (Msg::Rwrite { tag, count }, Exts::default()),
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
                        out.push((rerror(tag, EBADMSG), Exts::default()));
                        return;
                    }
                    f.offset = buf.len();
                    f.writebuf = buf;
                    out.push((Msg::Rwrite { tag, count }, Exts::default()));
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
            _ => out.push((rerror(tag, "internal error: write to unknown file"), Exts::default())),
        }
    }

    fn handle_stream(
        &mut self,
        tag: u16,
        fid_handle: [u8; 8],
        stream_id: u32,
        offset: u64,
        count: u32,
        flags: u16,
        data: Vec<u8>,
        out: &mut Vec<(Msg, Exts)>,
    ) {
        let refusal = |ename: &str| (rerror(tag, ename), Exts::default());
        let handle = u64::from_le_bytes(fid_handle);
        let Ok(fid_num) = u32::try_from(handle) else {
            out.push(refusal("bad stream handle"));
            return;
        };
        let open_flags = flags & (STREAM_OPEN_READ | STREAM_OPEN_WRITE);
        if open_flags != 0 && flags & (STREAM_DATA | STREAM_CREDIT) == 0 {
            let Some(f) = self.fids.get(&fid_num) else {
                out.push(refusal("unknown fid"));
                return;
            };
            if !f.open {
                out.push(refusal("fid not open"));
                return;
            }
            let path = f.qid.path;
            if !Self::stream_marked_path(path) {
                out.push(refusal("stream not supported"));
                return;
            }
            if flags & STREAM_OPEN_READ == 0 {
                out.push(refusal("stream is not open for reading"));
                return;
            }
            let credit = STREAM_CREDIT_WINDOW;
            self.streams.insert(
                stream_id,
                StreamState {
                    fid: fid_num,
                    readable: true,
                    writable: false,
                    ceiling: credit,
                    credit,
                    committed: offset,
                },
            );
            out.push((
                Msg::Rstream { tag, stream_id, chunk_seq: offset, data: Vec::new() },
                Self::stream_exts(path, credit),
            ));
            return;
        }
        let Some(mut st) = self.streams.get(&stream_id).copied() else {
            out.push(refusal("stream is not open"));
            return;
        };
        let path = match self.fids.get(&fid_num) {
            Some(f) if f.open && st.fid == fid_num => f.qid.path,
            Some(_) => {
                out.push(refusal("stream file mismatch"));
                return;
            }
            None => {
                out.push(refusal("unknown fid"));
                return;
            }
        };
        if flags & STREAM_CREDIT != 0 {
            let new_credit = if count == 0 { st.ceiling } else { count.min(0x3fff_ffff) };
            st.credit = new_credit;
            self.streams.insert(stream_id, st);
            out.push((
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: st.committed,
                    data: Vec::new(),
                },
                Self::stream_exts(path, new_credit),
            ));
            return;
        }
        if flags & STREAM_FIN != 0 {
            self.streams.remove(&stream_id);
            for d in NQID..self.dir.len() {
                self.dir[d].readq.retain(|r| {
                    !matches!(r.reply, ReadReply::Stream { stream_id: id, .. } if id == stream_id)
                });
            }
            out.push((
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: st.committed,
                    data: Vec::new(),
                },
                Self::stream_exts(path, 0),
            ));
            return;
        }
        if flags & STREAM_DATA == 0 {
            out.push(refusal("stream flag has no data"));
            return;
        }
        if count > st.credit {
            out.push(refusal("stream credit exceeded"));
            return;
        }
        if !data.is_empty() {
            if !st.writable {
                out.push(refusal("stream is not open for writing"));
                return;
            }
        }
        if !st.readable {
            out.push(refusal("stream is not open for reading"));
            return;
        }
        if count == 0 {
            out.push((
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: st.committed,
                    data: Vec::new(),
                },
                Self::stream_exts(path, st.credit),
            ));
            return;
        }
        let batch = self.messagesize.saturating_sub(EXT_IO_HDR_SZ + 16).max(1) as u32;
        let want = count.min(batch);
        let d = self.fids[&fid_num].dir;
        self.queueread(d, fid_num, ReadReply::Stream { tag, stream_id, offset }, want);
        self.drainqueue(d, out);
    }

    fn clunk_current(&mut self) {
        if self.fids.contains_key(&FID_CURRENT) {
            self.clunk(FID_CURRENT);
            self.fids.remove(&FID_CURRENT);
        }
    }

    fn handle_compound(&mut self, num_ops: u16, op_stream: &[u8]) -> (u16, u16, Vec<u8>) {
        if num_ops as usize > MAX_COMPOUND_OPS {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        let mut ops = Vec::new();
        let mut rest = op_stream;
        while !rest.is_empty() {
            if rest.len() < 7 {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if size < 7 || size > rest.len() {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let Some((message, took)) = Msg::decode(&rest[..size]) else {
                return (0, COMPOUND_EINVAL, Vec::new());
            };
            if took != size || !message.kind().is_request() {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            ops.push(message);
            rest = &rest[size..];
        }
        if ops.len() != num_ops as usize {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        let mut seen_mutator = false;
        let mut trailing = false;
        for message in &ops {
            let is_prefix = matches!(message, Msg::Twalk { .. } | Msg::Tstat { .. });
            let is_mutator = matches!(
                message,
                Msg::Topen { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tremove { .. }
                    | Msg::Twstat { .. }
            );
            let is_trailing = matches!(
                message,
                Msg::Tread { fid, .. } | Msg::Tclunk { fid, .. } if *fid == FID_CURRENT
            );
            if !is_prefix && !is_mutator && !is_trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_trailing {
                trailing = true;
                continue;
            }
            if trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_mutator {
                if seen_mutator {
                    return (0, COMPOUND_EINVAL, Vec::new());
                }
                seen_mutator = true;
            } else if seen_mutator {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
        }
        self.clunk_current();
        let mut results = Vec::new();
        let mut completed = 0u16;
        for message in ops {
            let mut step = Vec::new();
            self.dispatch(message, &mut step);
            if step.is_empty() {
                self.clunk_current();
                return (completed, COMPOUND_EIO, results);
            }
            if let Some((Msg::Rerror { ename, .. }, _)) =
                step.iter().find(|(m, _)| matches!(m, Msg::Rerror { .. }))
            {
                let status = compound_status(ename);
                self.clunk_current();
                return (completed, status, results);
            }
            for (reply, _) in step {
                let Some(frame) = reply.to_vec() else {
                    self.clunk_current();
                    return (completed, COMPOUND_EIO, results);
                };
                results.extend_from_slice(&frame);
            }
            completed += 1;
        }
        self.clunk_current();
        (completed, COMPOUND_OK, results)
    }

    fn clunk(&mut self, fid: u32) {
        let Some(f) = self.fids.get(&fid) else { return };
        if f.open {
            let (d, mode) = (f.dir, f.mode);
            self.dir[d].nopen -= 1;
            if self.dir[d].qid == QRULES && (mode == OWRITE || mode == ORDWR) {
                self.rules.writerules(None);
                let ports_changed = self.syncports();
                self.revoke(QRULES);
                if ports_changed {
                    self.revoke(QDIR);
                }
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
/// `fsysproc`, one message at a time, with extended negotiation.
pub fn serve<C: std::io::Read + std::io::Write>(
    conn: &mut C,
    fsys: &mut Fsys,
) -> std::io::Result<()> {
    loop {
        let Some(bytes) = r9_9p::read_message(conn, fsys.msize())? else { return Ok(()) };
        let was_extended = fsys.is_extended();
        let (t, request_exts) = if was_extended {
            let Some((message, frame)) = decode_ext_msg(&bytes) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "convert error in convM2S",
                ));
            };
            (message, frame.exts)
        } else {
            let Some((message, _)) = Msg::decode(&bytes) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "convert error in convM2S",
                ));
            };
            (message, Exts::default())
        };
        if matches!(t, Msg::RleaseAck { .. }) {
            if fsys.is_extended() {
                write_callbacks(conn, fsys)?;
            }
            continue;
        }
        let replies = fsys.handle_with_exts(t, &request_exts);
        let now_extended = fsys.is_extended();
        for (reply, exts) in replies {
            let encoded = if now_extended
                && !was_extended
                && matches!(reply, Msg::Rversion { .. })
            {
                reply.to_vec()
            } else if now_extended {
                encode_ext_msg(&reply, &exts)
            } else {
                reply.to_vec()
            };
            let Some(reply) = encoded else {
                return Err(std::io::Error::other("convert error in convS2M"));
            };
            r9_9p::write_message(conn, &reply)?;
        }
        if now_extended {
            write_callbacks(conn, fsys)?;
        }
    }
}

fn write_callbacks<C: std::io::Write>(conn: &mut C, fsys: &mut Fsys) -> std::io::Result<()> {
    for callback in fsys.take_callbacks() {
        let Some(bytes) = encode_ext_msg(&callback, &Exts::default()) else {
            return Err(std::io::Error::other("convert error in convS2M"));
        };
        r9_9p::write_message(conn, &bytes)?;
    }
    Ok(())
}
