//! The serve loop — lib9p's `srv()` (sys/src/lib9p/srv.c) without its
//! threads: one conversation, one message at a time, in safe Rust.
//!
//! [`serve`] reads a message from the connection, keeps the fids, and
//! makes the checks the donor's `s*` functions make before it asks the
//! [`Handler`] — the donor's `Srv`'s functions — and writes the reply.
//! The words of a refusal are the donor's: `unknown fid`, `duplicate
//! fid`, `9P protocol botch`, `is a directory`, `walk in non-directory`,
//! `bad offset`, and the rest.  A synchronous server has no request
//! pending to flush, so `Tflush` is answered at once.
//!
//! However the conversation ends, the loop hands every fid it still holds
//! to [`Handler::clunked`] and calls [`Handler::ended`].  At end of file
//! it returns `Ok(())`.  What the donor passes over in silence or dies
//! of is an error here: a message that does not decode (the donor ends
//! the session), a reply-type message arriving as a request and a reply
//! that will not fit the negotiated msize (the donor kills its process:
//! `respond` asserts, or aborts), a read or a write that fails.
//!
//! Four corners of the donor's are not carried:
//!
//! * A `Tflush` whose oldtag is its own tag: lib9p queues the flush on
//!   itself and never answers it, and its tag is then `duplicate tag` to
//!   every later request that carries it.  A synchronous server has
//!   nothing outstanding, so the flush is answered here.
//! * A walk from an authentication fid to a new one: lib9p copies the
//!   fid's uid, which it never gave an authentication fid, and faults.
//!   The uid is empty here, and the clone is answered.
//! * A `Tread` under a negotiated msize under [`IO_HDR_SZ`]: the donor's
//!   cut of the count compares against a negative number read as
//!   unsigned, and cuts nothing — it gives its handler the whole count,
//!   and aborts on any answer that does not fit.  The buffer here is what
//!   an `Rread` could carry.
//! * What a server must give.  [`Handler::attach`], [`Handler::walk1`],
//!   [`Handler::read`] and [`Handler::write`] have no defaults, where
//!   lib9p answers a server without them by its own words (`no
//!   srv->read`) or not at all (`sysfatal`).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use crate::fcall::{HEADER_LEN, IO_HDR_SZ, Msg, NOFID, Qid, VERSION};
use crate::frame::{read_message, write_message};
use crate::stat::{DMDIR, Stat};

/// A handler's answer: the value, or the words of the refusal — an
/// `Rerror`'s `ename`.
pub type Result<T, E = String> = std::result::Result<T, E>;

/// `OREAD`.
pub const OREAD: u8 = 0;
/// `OWRITE`.
pub const OWRITE: u8 = 1;
/// `ORDWR`.
pub const ORDWR: u8 = 2;
/// `OEXEC`.
pub const OEXEC: u8 = 3;
/// `OTRUNC`.
pub const OTRUNC: u8 = 16;
/// `OCEXEC`.
pub const OCEXEC: u8 = 32;
/// `ORCLOSE`.
pub const ORCLOSE: u8 = 64;

/// What a server is allowed to do with a fid: the donor's `A…` bits.
const AREAD: u8 = 1;
const AWRITE: u8 = 2;
const AEXEC: u8 = 4;

/// A fid as the loop keeps it — the donor's `Fid`, with what a handler
/// may read and what it may keep.
pub struct Fid<A> {
    /// The fid's number, as the client named it.
    pub number: u32,
    /// Where the fid is: the qid of its attach, its last walk, its open
    /// or its create.
    pub qid: Qid,
    /// The open mode, or -1 for a fid not open.  This is the donor's
    /// `char omode`: an open mode over 127 is kept as a negative number,
    /// and 0xff is -1 again, a fid not open.
    pub omode: i8,
    /// The user who attached the fid.
    pub uid: Vec<u8>,
    /// How far a directory read has gone: what the next one must ask for.
    pub diroffset: i64,
    /// The handler's own: whatever it keeps for this fid, handed back
    /// when the fid goes.
    pub aux: Option<A>,
}

impl<A> Fid<A> {
    /// A fid as `allocfid` makes one: not open, nowhere.
    pub fn new(number: u32) -> Fid<A> {
        Fid { number, qid: Qid::default(), omode: -1, uid: Vec::new(), diroffset: 0, aux: None }
    }

    /// The low two bits of the open mode: which of read, write and exec
    /// the fid was opened for.
    pub fn access(&self) -> u8 {
        (self.omode & 3) as u8
    }

    /// Whether the fid is open.
    pub fn is_open(&self) -> bool {
        self.omode != -1
    }
}

/// A 9P server: the donor's `Srv`'s functions, one a method.  Each is
/// called after the loop's own checks, with the fid as the loop keeps
/// it; each answers the reply's fields or the words of a refusal.
pub trait Handler {
    /// What a fid carries for the handler: its [`Fid::aux`].
    type Aux;

    /// The name a message of the server's own begins with — the donor's
    /// `argv0`.
    fn name(&self) -> &str {
        "r9-9p"
    }

    /// `Tauth` for `uname` at `aname`: the new fid's, to keep something
    /// in, and the qid of the authentication file.  The default is the
    /// donor's answer of a server with no `auth`: `<name>:
    /// authentication not required`.
    fn auth(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let _ = (fid, uname, aname);
        Err(format!("{}: authentication not required", self.name()))
    }

    /// `Tattach`: where the fid begins.  The qid answered is the
    /// reply's and becomes the fid's.  (The donor's loop leaves the fid's
    /// qid alone for a server without a file tree — the server's `attach`
    /// sets both itself.)
    fn attach(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid>;

    /// A walk to a new fid: the handler's copy of what it kept for the
    /// old one.  The new fid's qid and uid are already the old's.
    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> Result<()> {
        let _ = (from, to);
        Ok(())
    }

    /// One element of a walk: the qid the fid has after the step, which
    /// becomes its.  A refusal leaves it where it was.
    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> Result<Qid>;

    /// `Topen`: the qid answered and the iounit.  The default is the
    /// donor's server with no `open`: the fid's qid and no iounit.
    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> Result<(Qid, u32)> {
        let _ = mode;
        Ok((fid.qid, 0))
    }

    /// `Tcreate`: the new file's qid and the iounit.  The default is the
    /// donor's `create prohibited`.
    fn create(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        name: &[u8],
        perm: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        let _ = (fid, name, perm, mode);
        Err("create prohibited".into())
    }

    /// `Tread`: fill `buf` with what the fid has at `offset`, and say how
    /// much.  `buf` is as long as the count the loop allows.
    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> Result<usize>;

    /// `Twrite`: take `data` at `offset`, and say how much.
    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> Result<u32>;

    /// `Tremove`.  The fid is already gone from the loop's table.  The
    /// default is the donor's `remove prohibited`.
    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> Result<()> {
        let _ = fid;
        Err("remove prohibited".into())
    }

    /// `Tstat`: the record.  The default is the donor's `stat prohibited`.
    fn stat(&mut self, fid: &Fid<Self::Aux>) -> Result<Stat> {
        let _ = fid;
        Err("stat prohibited".into())
    }

    /// Whether the server takes [`Handler::wstat`] — the donor's
    /// `srv->wstat != nil`.  It is not, by default: a `Twstat` is then
    /// refused `wstat prohibited` before its record is read, as the
    /// donor's is.
    fn has_wstat(&self) -> bool {
        false
    }

    /// `Twstat`: `stat` is the record read, its "don't touch" values as
    /// they came, and whole by the donor's rules — it is called only when
    /// [`Handler::has_wstat`] says so.
    fn wstat(&mut self, fid: &mut Fid<Self::Aux>, stat: &Stat) -> Result<()> {
        let _ = (fid, stat);
        Err("wstat prohibited".into())
    }

    /// A fid went — clunked, removed, refused at its attach or its walk,
    /// or left when the conversation ended.  Every fid the loop made is
    /// handed over exactly once.
    fn clunked(&mut self, fid: Fid<Self::Aux>) {
        let _ = fid;
    }

    /// The conversation ended: end of file on the connection.
    fn ended(&mut self) {}
}

/// A synchronous server's state across messages: the fid table and the
/// negotiated msize, without the socket loop.  [`serve`] is this state
/// plus [`read_message`]/[`write_message`]; a VirtIO-9P backend that
/// carries one message per descriptor chain uses [`Server::handle`].
pub struct Server<H: Handler> {
    msize: usize,
    fids: BTreeMap<u32, Fid<H::Aux>>,
}

impl<H: Handler> Default for Server<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: Handler> Server<H> {
    /// A fresh server: lib9p's default 16 KiB plus a head's room.
    pub fn new() -> Self {
        Self { msize: 16 * 1024 + IO_HDR_SZ, fids: BTreeMap::new() }
    }

    pub fn msize(&self) -> usize {
        self.msize
    }

    /// Answer one request.  A reply type handed in as a request is
    /// refused with `Rerror`, never stepped.
    pub fn handle(&mut self, message: Msg, handler: &mut H) -> Msg {
        if !message.kind().is_request() {
            return Msg::Rerror { tag: message.tag(), ename: b"a reply is not a request".to_vec() };
        }
        step(&mut self.msize, &mut self.fids, handler, message)
    }

    /// Clunk every fid still open and tell the handler the conversation
    /// ended.
    pub fn close(&mut self, handler: &mut H) {
        for (_, fid) in std::mem::take(&mut self.fids) {
            handler.clunked(fid);
        }
        handler.ended();
    }
}

/// `srv()`: answer the conversation on `conn` until end of file.
pub fn serve<S, H>(conn: &mut S, handler: &mut H) -> io::Result<()>
where
    S: Read + Write,
    H: Handler,
{
    // lib9p's default: 16 KiB and a head's room.
    let mut msize = 16 * 1024 + IO_HDR_SZ;
    let mut fids: BTreeMap<u32, Fid<H::Aux>> = BTreeMap::new();
    let outcome = loop {
        // A message that is not one ends the conversation: the donor's
        // `getreq` returns nil and says nothing.
        let bytes = match read_message(conn, msize) {
            Err(e) => break Err(e),
            Ok(None) => break Ok(()),
            Ok(Some(bytes)) => bytes,
        };
        let Some((message, _)) = Msg::decode(&bytes) else {
            break Err(io::Error::new(io::ErrorKind::InvalidData, "a message that is not one"));
        };
        if !message.kind().is_request() {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a reply's type as a request: {}", message.kind()),
            ));
        }
        let reply = step(&mut msize, &mut fids, handler, message);
        let bytes = reply.to_vec().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "a reply the wire cannot say")
        });
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(e) => break Err(e),
        };
        // `respond`: a reply the negotiated size cannot carry.  The donor
        // aborts here; the conversation ends.
        if bytes.len() > msize {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a reply the negotiated msize cannot carry",
            ));
        }
        if let Err(e) = write_message(conn, &bytes) {
            break Err(e);
        }
    };
    for (_, fid) in fids {
        handler.clunked(fid);
    }
    handler.ended();
    outcome
}

/// One request: the donor's `s*` checks, the handler, and its `r*`.
fn step<H: Handler>(
    msize: &mut usize,
    fids: &mut BTreeMap<u32, Fid<H::Aux>>,
    handler: &mut H,
    message: Msg,
) -> Msg {
    let tag = message.tag();
    let refusal = |ename: &str| Msg::Rerror { tag, ename: ename.as_bytes().to_vec() };
    match message {
        Msg::Tversion { msize: asked, version, .. } => {
            // `sversion`: "9P" or nothing; `rversion` then makes the
            // server's buffer the size answered — none, for "unknown".
            if version.starts_with(b"9P") {
                *msize = asked as usize;
                Msg::Rversion { tag, msize: asked, version: VERSION.to_vec() }
            } else {
                *msize = 0;
                Msg::Rversion { tag, msize: 0, version: b"unknown".to_vec() }
            }
        }
        Msg::Tauth { afid, uname, aname, .. } => {
            if fids.contains_key(&afid) {
                return refusal("duplicate fid");
            }
            let mut fid = Fid::new(afid);
            match handler.auth(&mut fid, &uname, &aname) {
                Ok(aqid) => {
                    fids.insert(afid, fid);
                    Msg::Rauth { tag, aqid }
                }
                Err(words) => {
                    handler.clunked(fid);
                    refusal(&words)
                }
            }
        }
        Msg::Tattach { fid: number, afid, uname, aname, .. } => {
            if fids.contains_key(&number) {
                return refusal("duplicate fid");
            }
            let mut fid = Fid::new(number);
            fid.uid = uname.clone();
            // The donor allocates the fid before it looks the afid up: a
            // fid attached in its own name is known to itself.
            if afid != NOFID && afid != number && !fids.contains_key(&afid) {
                handler.clunked(fid);
                return refusal("unknown fid");
            }
            match handler.attach(&mut fid, &uname, &aname) {
                Ok(qid) => {
                    fid.qid = qid;
                    fids.insert(number, fid);
                    Msg::Rattach { tag, qid }
                }
                Err(words) => {
                    handler.clunked(fid);
                    refusal(&words)
                }
            }
        }
        // A synchronous server has answered every request it has read.
        Msg::Tflush { .. } => Msg::Rflush { tag },
        Msg::Twalk { fid: from, newfid: to, wname, .. } => {
            let Some(old) = fids.get(&from) else {
                return refusal("unknown fid");
            };
            let (old_qid, old_omode) = (old.qid, old.omode);
            if old_omode != -1 {
                return refusal("cannot clone open fid");
            }
            if !wname.is_empty() && !old_qid.is_dir() {
                return refusal("walk in non-directory");
            }
            // The new fid is the old one's: its qid, its uid, not open.
            let mut new = if from == to {
                fids.remove(&from).unwrap_or_else(|| Fid::new(to))
            } else {
                if fids.contains_key(&to) {
                    return refusal("duplicate fid");
                }
                let mut new = Fid::new(to);
                new.qid = old_qid;
                new.uid = old.uid.clone();
                if let Err(words) = handler.clone(old, &mut new) {
                    handler.clunked(new);
                    return refusal(&words);
                }
                new
            };
            // `walkandclone`.
            let mut wqid = Vec::with_capacity(wname.len());
            let mut failure = None;
            if from == to && wname.len() > 1 {
                failure = Some("lib9p: unused documented feature not implemented".to_string());
            } else {
                for name in &wname {
                    match handler.walk1(&mut new, name) {
                        Ok(qid) => new.qid = qid,
                        Err(words) => {
                            failure = Some(words);
                            break;
                        }
                    }
                    wqid.push(new.qid);
                }
            }
            let walked = wqid.len();
            match (failure, walked) {
                // A whole walk, or a clone: `rwalk` leaves the new fid
                // where the last qid says.
                (None, _) => {
                    new.qid = if wqid.is_empty() { old_qid } else { wqid[walked - 1] };
                    fids.insert(to, new);
                    Msg::Rwalk { tag, wqid }
                }
                // A partial walk answers its qids, and the new fid is
                // dropped all the same; one walked in place keeps its
                // place, as far as it got.
                (Some(_), n) if n > 0 => {
                    if from == to {
                        fids.insert(to, new);
                    } else {
                        handler.clunked(new);
                    }
                    Msg::Rwalk { tag, wqid }
                }
                (Some(words), _) => {
                    if from == to {
                        fids.insert(to, new);
                    } else {
                        handler.clunked(new);
                    }
                    refusal(&words)
                }
            }
        }
        Msg::Topen { fid: number, mode, .. } => {
            let Some(fid) = fids.get_mut(&number) else {
                return refusal("unknown fid");
            };
            if fid.omode != -1 {
                return refusal("9P protocol botch");
            }
            if fid.qid.is_dir() && mode & !ORCLOSE != OREAD {
                return refusal("is a directory");
            }
            // `sopen`'s access: the two low bits, and truncation a write.
            let access = match mode & 3 {
                OREAD => AREAD,
                OWRITE => AWRITE,
                ORDWR => AREAD | AWRITE,
                _ => AEXEC,
            } | if mode & OTRUNC != 0 { AWRITE } else { 0 };
            if fid.qid.is_dir() && access != AREAD {
                return refusal("permission denied");
            }
            match handler.open(fid, mode) {
                Ok((qid, iounit)) => {
                    fid.omode = mode as i8;
                    fid.qid = qid;
                    if qid.is_dir() {
                        fid.diroffset = 0;
                    }
                    Msg::Ropen { tag, qid, iounit }
                }
                Err(words) => refusal(&words),
            }
        }
        Msg::Tcreate { fid: number, name, perm, mode, .. } => {
            let Some(fid) = fids.get_mut(&number) else {
                return refusal("unknown fid");
            };
            if fid.omode != -1 {
                return refusal("9P protocol botch");
            }
            if !fid.qid.is_dir() {
                return refusal("create in non-directory");
            }
            match handler.create(fid, &name, perm, mode) {
                Ok((qid, iounit)) => {
                    fid.omode = mode as i8;
                    fid.qid = qid;
                    if qid.is_dir() {
                        fid.diroffset = 0;
                    }
                    Msg::Rcreate { tag, qid, iounit }
                }
                Err(words) => refusal(&words),
            }
        }
        Msg::Tread { fid: number, offset, count, .. } => {
            let Some(fid) = fids.get_mut(&number) else {
                return refusal("unknown fid");
            };
            if i32::try_from(count).is_err() {
                return refusal("9P protocol botch");
            }
            if offset < 0 || (fid.qid.is_dir() && offset != 0 && offset != fid.diroffset) {
                return refusal("bad offset");
            }
            // `sread`: the count is cut to the room a reply has.  Under an
            // msize that leaves none the donor's cut compares against a
            // negative number read as unsigned, and cuts nothing: a small
            // read is answered.  There the room is what an Rread's own
            // head leaves — the most its reply could carry.
            let room = match msize.checked_sub(IO_HDR_SZ) {
                Some(room) => (count as usize).min(room),
                None => (count as usize).min(msize.saturating_sub(HEADER_LEN + 4)),
            };
            if !matches!(fid.access(), OREAD | ORDWR | OEXEC) {
                return refusal("9P protocol botch");
            }
            let mut buf = vec![0u8; room];
            match handler.read(fid, offset, &mut buf) {
                Ok(n) if n <= room => {
                    let is_dir = fid.qid.is_dir();
                    if is_dir {
                        fid.diroffset = offset.saturating_add(n as i64);
                    }
                    buf.truncate(n);
                    Msg::Rread { tag, data: buf }
                }
                Ok(_) => refusal("read answered more than its buffer holds"),
                Err(words) => refusal(&words),
            }
        }
        Msg::Twrite { fid: number, offset, data, .. } => {
            let Some(fid) = fids.get_mut(&number) else {
                return refusal("unknown fid");
            };
            if i32::try_from(data.len()).is_err() || offset < 0 {
                return refusal("9P protocol botch");
            }
            let room = data.len().min(msize.saturating_sub(IO_HDR_SZ));
            if !matches!(fid.access(), OWRITE | ORDWR) {
                // The donor prints its `char` as an unsigned int — and its
                // format ends `%ux`: the number in decimal, then an x.
                let words = format!("write on fid with open mode 0x{}x", fid.omode as i32 as u32);
                return Msg::Rerror { tag, ename: words.into_bytes() };
            }
            match handler.write(fid, offset, &data[..room]) {
                Ok(count) => Msg::Rwrite { tag, count },
                Err(words) => refusal(&words),
            }
        }
        Msg::Tclunk { fid: number, .. } => match fids.remove(&number) {
            Some(fid) => {
                handler.clunked(fid);
                Msg::Rclunk { tag }
            }
            None => refusal("unknown fid"),
        },
        Msg::Tremove { fid: number, .. } => match fids.remove(&number) {
            None => refusal("unknown fid"),
            Some(mut fid) => {
                // The fid is gone whatever the handler says.
                let reply = match handler.remove(&mut fid) {
                    Ok(()) => Msg::Rremove { tag },
                    Err(words) => Msg::Rerror { tag, ename: words.into_bytes() },
                };
                handler.clunked(fid);
                reply
            }
        },
        Msg::Tstat { fid: number, .. } => {
            let Some(fid) = fids.get(&number) else {
                return refusal("unknown fid");
            };
            match handler.stat(fid) {
                Ok(stat) => match stat.to_vec() {
                    Some(bytes) => Msg::Rstat { tag, stat: bytes },
                    None => refusal("convD2M fails"),
                },
                Err(words) => refusal(&words),
            }
        }
        Msg::Twstat { fid: number, stat, .. } => {
            let Some(fid) = fids.get_mut(&number) else {
                return refusal("unknown fid");
            };
            // `swstat`: a server with no wstat is told so before its
            // record is read.
            if !H::has_wstat(handler) {
                return refusal("wstat prohibited");
            }
            // `swstat`: what convM2D reads must be the whole record.  Of
            // no record convM2D reads none — and that is the whole of it:
            // the donor goes on with the Dir as its request was allocated,
            // all zero, and refuses that as a change of type.
            let record = if stat.is_empty() {
                Stat::default()
            } else {
                let Some((record, took)) = Stat::decode(&stat) else {
                    return refusal("bad directory in wstat");
                };
                if took != stat.len() {
                    return refusal("bad directory in wstat");
                }
                record
            };
            // `swstat`: what may not change must say so.
            if record.r#type != 0xffff {
                return refusal("wstat -- attempt to change type");
            }
            if record.dev != 0xffff_ffff {
                return refusal("wstat -- attempt to change dev");
            }
            if record.qid.r#type != 0xff
                || record.qid.vers != 0xffff_ffff
                || record.qid.path != u64::MAX
            {
                return refusal("wstat -- attempt to change qid");
            }
            // The donor reads a C string: a zero first is empty.
            if record.muid.first().is_some_and(|&b| b != 0) {
                return refusal("wstat -- attempt to change muid");
            }
            if record.mode != 0xffff_ffff
                && (record.mode & DMDIR) >> 24 != u32::from(fid.qid.r#type & Qid::QTDIR)
            {
                return refusal("wstat -- attempt to change DMDIR bit");
            }
            match handler.wstat(fid, &record) {
                Ok(()) => Msg::Rwstat { tag },
                Err(words) => refusal(&words),
            }
        }
        _ => unreachable!("a reply is not a request: step is called after serve's check"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NOTAG;
    use crate::frame::BAD_LENGTH;
    use crate::stat::DMDIR;

    /// A connection in memory: what the client wrote, and what the
    /// server answered.
    #[derive(Default)]
    struct Duplex {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.inbox.len() - self.at);
            buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The oracle's server — the same one is written in C beside the
    /// donor's lib9p (srvharness.c) — over a handful of names, so that
    /// its answer is a function of the request alone.  `Sample` gives every
    /// function; `Bare` gives the four a handler must, so that the trait's
    /// own answers are what runs, as lib9p's are for a server that gives
    /// no `auth`, `open`, `create`, `remove` or `stat`.
    #[derive(Default)]
    struct Sample {
        wstats: bool,
        clunked: usize,
        ended: usize,
    }

    /// What a C string of the bytes is: to the first zero.
    fn c(bytes: &[u8]) -> &[u8] {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        &bytes[..end]
    }

    fn sample_attach(fid: &mut Fid<u32>, aname: &[u8]) -> Result<Qid> {
        if aname == b"fail" {
            return Err("no attach".into());
        }
        fid.aux = Some(c(aname).len() as u32);
        Ok(Qid::new(Qid::QTDIR, 1, 1))
    }

    fn sample_walk1(fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
        match name {
            b"ok" => Ok(Qid::new(Qid::QTFILE, 2, 2)),
            b"dir" => Ok(Qid::new(Qid::QTDIR, 3, 3)),
            b"me" => Ok(fid.qid),
            b"alias" => Ok(Qid::new(Qid::QTFILE, 6, 6)),
            b"four" => Ok(Qid::new(Qid::QTFILE, 4, 4)),
            b"five" => Ok(Qid::new(Qid::QTFILE, 5, 5)),
            b"ten" => Ok(Qid::new(Qid::QTFILE, 10, 10)),
            b"err" => Err("no err".into()),
            b"bad" => Err(String::new()),
            b"" => Err("empty name".into()),
            other => Err(format!("no {}", String::from_utf8_lossy(c(other)))),
        }
    }

    fn sample_read(fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if fid.qid.path == 10 {
            return Err("no read".into());
        }
        let base = if fid.qid.is_dir() { 200u64 } else { 100 };
        let offset = u64::try_from(offset).map_err(|_| "negative".to_string())?;
        let n = if offset < base { (buf.len() as u64).min(base - offset) as usize } else { 0 };
        for (i, byte) in buf[..n].iter_mut().enumerate() {
            *byte = (offset + i as u64) as u8;
        }
        Ok(n)
    }

    fn sample_write(fid: &mut Fid<u32>, data: &[u8]) -> Result<u32> {
        if fid.qid.is_dir() {
            return Err("is a directory".into());
        }
        if data.len() > 20 {
            return Err("too long".into());
        }
        Ok(data.len().min(15) as u32)
    }

    fn sample_wstat(stat: &Stat) -> Result<()> {
        Err(format!(
            "wstat {} {} {}",
            stat.length,
            stat.mode,
            String::from_utf8_lossy(c(&stat.name))
        ))
    }

    impl Handler for Sample {
        type Aux = u32;

        fn name(&self) -> &str {
            "sample"
        }

        fn auth(&mut self, _fid: &mut Fid<u32>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
            if uname == b"none" { Err("no auth".into()) } else { Ok(Qid::new(Qid::QTAUTH, 4, 4)) }
        }

        fn attach(&mut self, fid: &mut Fid<u32>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
            sample_attach(fid, aname)
        }

        fn clone(&mut self, from: &Fid<u32>, to: &mut Fid<u32>) -> Result<()> {
            // Attached at a name of five characters: refused.
            if from.aux == Some(5) {
                return Err("clone of five".into());
            }
            to.aux = from.aux;
            Ok(())
        }

        fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
            sample_walk1(fid, name)
        }

        fn open(&mut self, fid: &mut Fid<u32>, _mode: u8) -> Result<(Qid, u32)> {
            match fid.qid.path {
                5 => Err("no open".into()),
                // A file that opens as a directory: the fid becomes one.
                6 => Ok((Qid::new(Qid::QTDIR, 7, 7), 0)),
                _ => Ok((fid.qid, 7)),
            }
        }

        fn create(
            &mut self,
            _fid: &mut Fid<u32>,
            name: &[u8],
            _perm: u32,
            _mode: u8,
        ) -> Result<(Qid, u32)> {
            match name {
                b"" => Err("no name".into()),
                b"dir" => Ok((Qid::new(Qid::QTDIR, 8, 8), 0)),
                _ => Ok((Qid::new(Qid::QTFILE, 9, 9), 0)),
            }
        }

        fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
            sample_read(fid, offset, buf)
        }

        fn write(&mut self, fid: &mut Fid<u32>, _offset: i64, data: &[u8]) -> Result<u32> {
            sample_write(fid, data)
        }

        fn remove(&mut self, fid: &mut Fid<u32>) -> Result<()> {
            if fid.qid.is_dir() { Err("directory not removed".into()) } else { Ok(()) }
        }

        fn stat(&mut self, fid: &Fid<u32>) -> Result<Stat> {
            if fid.qid.path == 4 {
                return Err("no stat".into());
            }
            let dir = fid.qid.is_dir();
            Ok(Stat {
                qid: fid.qid,
                mode: if dir { DMDIR | 0o755 } else { 0o644 },
                atime: 1,
                mtime: 2,
                length: if dir { 0 } else { 100 },
                name: format!("n{}", fid.qid.path).into_bytes(),
                uid: fid.uid.clone(),
                gid: b"g".to_vec(),
                muid: Vec::new(),
                ..Stat::default()
            })
        }

        fn has_wstat(&self) -> bool {
            self.wstats
        }

        fn wstat(&mut self, _fid: &mut Fid<u32>, stat: &Stat) -> Result<()> {
            sample_wstat(stat)
        }

        fn clunked(&mut self, _fid: Fid<u32>) {
            self.clunked += 1;
        }

        fn ended(&mut self) {
            self.ended += 1;
        }
    }

    /// The server that gives the four a handler must — `attach`, `walk1`,
    /// `read` and `write` — and of the rest at most a wstat.
    #[derive(Default)]
    struct Bare {
        wstats: bool,
        clunked: usize,
        ended: usize,
    }

    impl Handler for Bare {
        type Aux = u32;

        fn name(&self) -> &str {
            "sample"
        }

        fn attach(&mut self, fid: &mut Fid<u32>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
            sample_attach(fid, aname)
        }

        fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
            sample_walk1(fid, name)
        }

        fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
            sample_read(fid, offset, buf)
        }

        fn write(&mut self, fid: &mut Fid<u32>, _offset: i64, data: &[u8]) -> Result<u32> {
            sample_write(fid, data)
        }

        fn has_wstat(&self) -> bool {
            self.wstats
        }

        fn wstat(&mut self, _fid: &mut Fid<u32>, stat: &Stat) -> Result<()> {
            sample_wstat(stat)
        }

        fn clunked(&mut self, _fid: Fid<u32>) {
            self.clunked += 1;
        }

        fn ended(&mut self) {
            self.ended += 1;
        }
    }

    /// A conversation: the requests' bytes are the client's, and the
    /// server's answers come back as messages.
    fn talk_with<H: Handler<Aux = u32>>(
        stream: &[u8],
        handler: &mut H,
    ) -> (io::Result<()>, Vec<Msg>) {
        let mut conn = Duplex { inbox: stream.to_vec(), ..Duplex::default() };
        let result = serve(&mut conn, handler);
        let mut replies = Vec::new();
        let mut rest = conn.outbox.as_slice();
        while !rest.is_empty() {
            let (reply, took) = Msg::decode(rest).expect("a whole reply");
            replies.push(reply);
            rest = &rest[took..];
        }
        (result, replies)
    }

    fn talk(stream: &[u8], wstats: bool) -> (io::Result<()>, Vec<Msg>, Sample) {
        let mut sample = Sample { wstats, ..Sample::default() };
        let (result, replies) = talk_with(stream, &mut sample);
        (result, replies, sample)
    }

    fn wire(requests: &[Msg]) -> Vec<u8> {
        let mut stream = Vec::new();
        for request in requests {
            stream.extend_from_slice(&request.to_vec().unwrap());
        }
        stream
    }

    /// The answers to the requests, with the loop's own outcome unsaid.
    fn answers(requests: &[Msg]) -> Vec<Msg> {
        talk(&wire(requests), false).1
    }

    fn attach(fid: u32, tag: u16) -> Msg {
        Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() }
    }

    fn error(tag: u16, words: &str) -> Msg {
        Msg::Rerror { tag, ename: words.as_bytes().to_vec() }
    }

    fn root() -> Qid {
        Qid::new(Qid::QTDIR, 1, 1)
    }

    #[test]
    fn a_version_is_answered_and_its_size_taken() {
        let asked = Msg::Tversion { tag: NOTAG, msize: 8216, version: b"9P2000".to_vec() };
        assert_eq!(
            answers(&[asked]),
            vec![Msg::Rversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() }]
        );
        // Anything not beginning "9P" is answered "unknown", with no size.
        let asked = Msg::Tversion { tag: 1, msize: 99, version: b"9P2000.L".to_vec() };
        assert_eq!(
            answers(&[asked.clone()]),
            vec![Msg::Rversion { tag: 1, msize: 99, version: VERSION.to_vec() }]
        );
        // Anything else is answered "unknown" — with no size, so the donor
        // has no room for that answer either and dies there: here the
        // conversation ends the same way, with nothing said.
        let asked = Msg::Tversion { tag: 2, msize: 99, version: b"unknown".to_vec() };
        let (result, replies, _) = talk(&wire(&[asked]), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    #[test]
    fn a_reply_the_negotiated_size_cannot_carry_ends_the_conversation() {
        // 19 bytes is the least that carries the answer to a version — and
        // a Tflush after it, 9 bytes, is answered in 7.
        let requests = vec![
            Msg::Tversion { tag: 0, msize: 19, version: VERSION.to_vec() },
            Msg::Tflush { tag: 1, oldtag: 0 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies.len(), 2);
        result.unwrap();
        // With 18 the donor aborts before writing a byte.
        let (result, replies, _) =
            talk(&wire(&[Msg::Tversion { tag: 0, msize: 18, version: VERSION.to_vec() }]), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
        // An answer too long for a small size: the ones before it are said.
        // Every answer here is at most 28 bytes but the last, a stat of the
        // root: 7 + 2 + 58.
        assert_eq!(stat_of(root()).len(), 58);
        let requests = vec![
            Msg::Tversion { tag: 0, msize: 60, version: VERSION.to_vec() },
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Tclunk { tag: 3, fid: 1 },
            // 7 + "unknown fid" is 19.
            Msg::Tstat { tag: 4, fid: 1 },
            Msg::Tattach {
                tag: 5,
                fid: 0,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Topen { tag: 6, fid: 0, mode: 0 },
            // 7 + "cannot clone open fid" is 28.
            Msg::Twalk { tag: 7, fid: 0, newfid: 2, wname: vec![] },
            Msg::Tstat { tag: 8, fid: 0 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies.len(), 8);
        assert_eq!(replies[7], error(7, "cannot clone open fid"));
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    fn file2() -> Qid {
        Qid::new(Qid::QTFILE, 2, 2)
    }

    fn dir3() -> Qid {
        Qid::new(Qid::QTDIR, 3, 3)
    }

    fn stat_of(qid: Qid) -> Vec<u8> {
        let dir = qid.is_dir();
        Stat {
            qid,
            mode: if dir { DMDIR | 0o755 } else { 0o644 },
            atime: 1,
            mtime: 2,
            length: if dir { 0 } else { 100 },
            name: format!("n{}", qid.path).into_bytes(),
            uid: b"glenda".to_vec(),
            gid: b"g".to_vec(),
            ..Stat::default()
        }
        .to_vec()
        .unwrap()
    }

    fn bytes(range: std::ops::Range<u64>) -> Vec<u8> {
        range.map(|n| n as u8).collect()
    }

    #[test]
    fn the_default_msize_cuts_a_read_and_an_unknown_one_cuts_all() {
        // The default is 16 KiB and a head's room, 16400 bytes: a read of
        // 65536 gets a buffer of 16376 — and the file has 100.
        let requests = vec![
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
            Msg::Tread { tag: 4, fid: 1, offset: 0, count: 65_536 },
            // 16000 bytes of data fit a message; more than 20 the handler refuses.
            Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![7; 16_000] },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![file2()] },
                Msg::Ropen { tag: 3, qid: file2(), iounit: 7 },
                Msg::Rread { tag: 4, data: bytes(0..100) },
                error(5, "too long"),
            ]
        );
        // A version that asks for messages of 30 bytes leaves a read 6:
        // the handler is given 6, and answers 6.
        let mut requests = vec![
            Msg::Tversion { tag: 0, msize: 30, version: VERSION.to_vec() },
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
            Msg::Tread { tag: 4, fid: 1, offset: 0, count: 100 },
            // A message itself is bounded the same way: 100 bytes of data
            // do not fit 30, and the conversation ends with the donor's error.
            Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![1; 100] },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies[4], Msg::Rread { tag: 4, data: bytes(0..6) });
        assert_eq!(replies.len(), 5);
        assert_eq!(result.unwrap_err().to_string(), BAD_LENGTH);
        // With 6 bytes of data it is a write of 6.
        requests.truncate(5);
        requests.push(Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![1; 6] });
        assert_eq!(answers(&requests)[5], Msg::Rwrite { tag: 5, count: 6 });
    }

    #[test]
    fn a_walk_clones_and_walks_and_says_no() {
        let walk = |tag, from, to, names: &[&[u8]]| Msg::Twalk {
            tag,
            fid: from,
            newfid: to,
            wname: names.iter().map(|n| n.to_vec()).collect(),
        };
        let requests = vec![
            attach(0, 1),
            // A clone: the new fid is where the old one is.
            walk(2, 0, 1, &[]),
            // Two elements in one walk to a new fid.
            walk(3, 0, 2, &[b"dir", b"ok"]),
            // A clone of a fid not known.
            walk(4, 9, 3, &[]),
            // The same fid with one element.
            walk(5, 1, 1, &[b"dir"]),
            // An unknown name first: the error, and the new fid is gone.
            walk(6, 0, 3, &[b"nope"]),
            Msg::Tstat { tag: 7, fid: 3 },
            // A known one then an unknown: a partial walk answers its qids,
            // and the new fid is gone all the same.
            walk(8, 0, 3, &[b"dir", b"nope"]),
            Msg::Tstat { tag: 9, fid: 3 },
            // Two elements in place: the donor has not implemented it.
            walk(10, 1, 1, &[b"ok", b"nope"]),
            // The fid is where it was: the directory.
            Msg::Tstat { tag: 11, fid: 1 },
            walk(12, 1, 1, &[b"ok", b"me"]),
            // From a directory, a name walks.
            walk(13, 1, 4, &[b"ok"]),
            // Into a fid that exists.
            walk(14, 0, 1, &[b"dir"]),
            // A refusal with no words is an Rerror with an empty name.
            walk(15, 0, 5, &[b"bad"]),
            walk(16, 0, 6, &[b""]),
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![] },
                Msg::Rwalk { tag: 3, wqid: vec![dir3(), file2()] },
                error(4, "unknown fid"),
                Msg::Rwalk { tag: 5, wqid: vec![dir3()] },
                error(6, "no nope"),
                error(7, "unknown fid"),
                Msg::Rwalk { tag: 8, wqid: vec![dir3()] },
                error(9, "unknown fid"),
                error(10, "lib9p: unused documented feature not implemented"),
                Msg::Rstat { tag: 11, stat: stat_of(dir3()) },
                error(12, "lib9p: unused documented feature not implemented"),
                Msg::Rwalk { tag: 13, wqid: vec![file2()] },
                error(14, "duplicate fid"),
                error(15, ""),
                error(16, "empty name"),
            ]
        );
    }

    #[test]
    fn an_open_fid_cannot_be_cloned_or_opened_twice() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            // Open already: before anything else is looked at.
            Msg::Topen { tag: 3, fid: 0, mode: OWRITE },
            Msg::Twalk { tag: 4, fid: 0, newfid: 1, wname: vec![] },
            Msg::Tcreate { tag: 5, fid: 0, name: b"x".to_vec(), perm: 0o644, mode: OREAD },
            Msg::Tclunk { tag: 6, fid: 0 },
            attach(0, 7),
            // A directory opens for reading alone: truncation is a write.
            Msg::Topen { tag: 8, fid: 0, mode: OWRITE },
            Msg::Topen { tag: 9, fid: 0, mode: OREAD | OTRUNC },
            Msg::Topen { tag: 10, fid: 0, mode: OREAD | ORCLOSE },
            Msg::Tstat { tag: 11, fid: 9 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                error(3, "9P protocol botch"),
                error(4, "cannot clone open fid"),
                error(5, "9P protocol botch"),
                Msg::Rclunk { tag: 6 },
                Msg::Rattach { tag: 7, qid: root() },
                error(8, "is a directory"),
                error(9, "is a directory"),
                Msg::Ropen { tag: 10, qid: root(), iounit: 7 },
                error(11, "unknown fid"),
            ]
        );
    }

    #[test]
    fn the_open_mode_is_the_donor_char() {
        let requests = vec![
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            // An open mode of 0xff is -1 in the donor's char: the fid is
            // not open again, and opens twice.
            Msg::Topen { tag: 3, fid: 1, mode: 0xff },
            Msg::Topen { tag: 4, fid: 1, mode: 0xff },
            // -1 & 3 is OEXEC: the fid reads.
            Msg::Tread { tag: 5, fid: 1, offset: 0, count: 10 },
            // And does not write: the donor prints its -1 in decimal, as
            // its format says, with an x after it.
            Msg::Twrite { tag: 6, fid: 1, offset: 0, data: b"x".to_vec() },
            // 0x80 is -128, whose low bits are OREAD.
            Msg::Topen { tag: 7, fid: 1, mode: 0x80 },
            Msg::Twrite { tag: 8, fid: 1, offset: 0, data: b"x".to_vec() },
            Msg::Tread { tag: 9, fid: 1, offset: 0, count: 4 },
            // A fid never opened.
            attach(2, 10),
            Msg::Twrite { tag: 11, fid: 2, offset: 0, data: b"x".to_vec() },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![file2()] },
                Msg::Ropen { tag: 3, qid: file2(), iounit: 7 },
                Msg::Ropen { tag: 4, qid: file2(), iounit: 7 },
                Msg::Rread { tag: 5, data: bytes(0..10) },
                error(6, "write on fid with open mode 0x4294967295x"),
                Msg::Ropen { tag: 7, qid: file2(), iounit: 7 },
                error(8, "write on fid with open mode 0x4294967168x"),
                Msg::Rread { tag: 9, data: bytes(0..4) },
                Msg::Rattach { tag: 10, qid: root() },
                error(11, "write on fid with open mode 0x4294967295x"),
            ]
        );
    }

    #[test]
    fn reads_and_writes_are_checked_and_cut() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            // A directory reads from 0 and then from where it got to.
            Msg::Tread { tag: 3, fid: 0, offset: 1, count: 10 },
            Msg::Tread { tag: 4, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 5, fid: 0, offset: 10, count: 10 },
            Msg::Tread { tag: 6, fid: 0, offset: 20, count: 10 },
            // Not where it got to: bad offset.
            Msg::Tread { tag: 7, fid: 0, offset: 5, count: 10 },
            // A negative offset and a count over thirty-one bits.
            Msg::Tread { tag: 8, fid: 0, offset: -1, count: 10 },
            Msg::Tread { tag: 9, fid: 0, offset: 0, count: 0x8000_0000 },
            // A directory does not write.
            Msg::Twrite { tag: 10, fid: 0, offset: 0, data: b"a".to_vec() },
            Msg::Tclunk { tag: 11, fid: 0 },
            attach(0, 12),
            Msg::Twalk { tag: 13, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            // Opened for writing, a fid does not read.
            Msg::Topen { tag: 14, fid: 1, mode: OWRITE },
            Msg::Tread { tag: 15, fid: 1, offset: 0, count: 10 },
            Msg::Twrite { tag: 16, fid: 1, offset: -1, data: b"a".to_vec() },
            Msg::Twrite { tag: 17, fid: 1, offset: 0, data: b"abcdef".to_vec() },
            // A file that opens as a directory reads as one, from 0 on:
            // 200 bytes of it.
            Msg::Twalk { tag: 18, fid: 0, newfid: 2, wname: vec![b"alias".to_vec()] },
            Msg::Topen { tag: 19, fid: 2, mode: OREAD },
            Msg::Tread { tag: 20, fid: 2, offset: 190, count: 20 },
            Msg::Tread { tag: 21, fid: 2, offset: 0, count: 20 },
            Msg::Tread { tag: 22, fid: 2, offset: 20, count: 300 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                error(3, "bad offset"),
                Msg::Rread { tag: 4, data: bytes(0..10) },
                Msg::Rread { tag: 5, data: bytes(10..20) },
                Msg::Rread { tag: 6, data: bytes(20..30) },
                error(7, "bad offset"),
                error(8, "bad offset"),
                error(9, "9P protocol botch"),
                error(10, "write on fid with open mode 0x0x"),
                Msg::Rclunk { tag: 11 },
                Msg::Rattach { tag: 12, qid: root() },
                Msg::Rwalk { tag: 13, wqid: vec![file2()] },
                Msg::Ropen { tag: 14, qid: file2(), iounit: 7 },
                error(15, "9P protocol botch"),
                error(16, "9P protocol botch"),
                Msg::Rwrite { tag: 17, count: 6 },
                Msg::Rwalk { tag: 18, wqid: vec![Qid::new(Qid::QTFILE, 6, 6)] },
                Msg::Ropen { tag: 19, qid: Qid::new(Qid::QTDIR, 7, 7), iounit: 0 },
                error(20, "bad offset"),
                Msg::Rread { tag: 21, data: bytes(0..20) },
                Msg::Rread { tag: 22, data: bytes(20..200) },
            ]
        );
    }

    #[test]
    fn create_remove_stat_and_wstat_have_the_donor_words() {
        let untouched = Stat {
            r#type: 0xffff,
            dev: 0xffff_ffff,
            qid: Qid::new(0xff, 0xffff_ffff, u64::MAX),
            mode: 0xffff_ffff,
            ..Stat::default()
        };
        let wstat = |tag: u16, fid: u32, stat: &[u8]| Msg::Twstat { tag, fid, stat: stat.to_vec() };
        // A record with a byte after it.
        let mut long = untouched.to_vec().unwrap();
        long.push(0);
        let requests = vec![
            attach(0, 1),
            Msg::Tcreate { tag: 2, fid: 0, name: b"".to_vec(), perm: 0o644, mode: OREAD },
            // The fid becomes the new directory, open.
            Msg::Tcreate { tag: 3, fid: 0, name: b"dir".to_vec(), perm: 0o755, mode: OREAD },
            Msg::Tcreate { tag: 4, fid: 0, name: b"f".to_vec(), perm: 0o644, mode: OREAD },
            // A directory is not removed; the fid is gone all the same.
            Msg::Tremove { tag: 5, fid: 0 },
            Msg::Tremove { tag: 6, fid: 0 },
            wstat(7, 0, &untouched.to_vec().unwrap()),
            attach(0, 8),
            Msg::Tstat { tag: 9, fid: 0 },
            // To a server with no wstat, the record is not read: a record
            // that is not one, with and without a byte after it, and a
            // whole one, are all refused alike.
            wstat(10, 0, &[1, 2, 3]),
            wstat(11, 0, &long),
            wstat(12, 0, &untouched.to_vec().unwrap()),
            // No record at all.
            wstat(13, 0, &[]),
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "no name"),
                Msg::Rcreate { tag: 3, qid: Qid::new(Qid::QTDIR, 8, 8), iounit: 0 },
                error(4, "9P protocol botch"),
                error(5, "directory not removed"),
                error(6, "unknown fid"),
                error(7, "unknown fid"),
                Msg::Rattach { tag: 8, qid: root() },
                Msg::Rstat { tag: 9, stat: stat_of(root()) },
                error(10, "wstat prohibited"),
                error(11, "wstat prohibited"),
                error(12, "wstat prohibited"),
                error(13, "wstat prohibited"),
            ]
        );
    }

    #[test]
    fn what_the_handler_refuses_leaves_the_fid_where_it_was() {
        // An attach, a clone, a stat, an open and a read refused by the
        // handler: the handler's words, and each fid where the donor's
        // `r*` function leaves it.
        let at = |fid: u32, aname: &[u8], tag: u16| Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: aname.to_vec(),
        };
        let there = |fid: u32, name: &[u8], tag: u16| Msg::Twalk {
            tag,
            fid,
            newfid: fid,
            wname: vec![name.to_vec()],
        };
        let requests = vec![
            at(0, b"fail", 1),
            // Gone again.
            Msg::Tstat { tag: 2, fid: 0 },
            at(0, b"12345", 3),
            // A clone of a fid attached at five characters: refused before
            // any step, and the new fid is gone.
            Msg::Twalk { tag: 4, fid: 0, newfid: 1, wname: vec![] },
            Msg::Tstat { tag: 5, fid: 1 },
            Msg::Twalk { tag: 6, fid: 0, newfid: 2, wname: vec![b"four".to_vec()] },
            Msg::Tstat { tag: 7, fid: 2 },
            // In place is no clone.
            there(0, b"four", 8),
            Msg::Tstat { tag: 9, fid: 0 },
            at(10, b"12345", 10),
            there(10, b"five", 11),
            Msg::Topen { tag: 12, fid: 10, mode: OREAD },
            // Still not open: this is not a second open.
            Msg::Topen { tag: 13, fid: 10, mode: OWRITE },
            at(20, b"", 14),
            there(20, b"ten", 15),
            Msg::Topen { tag: 16, fid: 20, mode: ORDWR },
            Msg::Tread { tag: 17, fid: 20, offset: 0, count: 10 },
            // A write of it is the handler's to take.
            Msg::Twrite { tag: 18, fid: 20, offset: 0, data: b"a".to_vec() },
        ];
        let (result, replies, sample) = talk(&wire(&requests), false);
        result.unwrap();
        let four = Qid::new(Qid::QTFILE, 4, 4);
        let five = Qid::new(Qid::QTFILE, 5, 5);
        let ten = Qid::new(Qid::QTFILE, 10, 10);
        assert_eq!(
            replies,
            vec![
                error(1, "no attach"),
                error(2, "unknown fid"),
                Msg::Rattach { tag: 3, qid: root() },
                error(4, "clone of five"),
                error(5, "unknown fid"),
                error(6, "clone of five"),
                error(7, "unknown fid"),
                Msg::Rwalk { tag: 8, wqid: vec![four] },
                error(9, "no stat"),
                Msg::Rattach { tag: 10, qid: root() },
                Msg::Rwalk { tag: 11, wqid: vec![five] },
                error(12, "no open"),
                error(13, "no open"),
                Msg::Rattach { tag: 14, qid: root() },
                Msg::Rwalk { tag: 15, wqid: vec![ten] },
                Msg::Ropen { tag: 16, qid: ten, iounit: 7 },
                error(17, "no read"),
                Msg::Rwrite { tag: 18, count: 1 },
            ]
        );
        // The attach refused, the two clones refused, and the three left.
        assert_eq!((sample.clunked, sample.ended), (6, 1));
    }

    #[test]
    fn wstat_may_not_change_what_cannot_change() {
        // Everything says "don't touch".
        let untouched = Stat {
            r#type: 0xffff,
            dev: 0xffff_ffff,
            qid: Qid::new(0xff, 0xffff_ffff, u64::MAX),
            mode: 0xffff_ffff,
            ..Stat::default()
        };
        // What the sample answers a record it is given: computed here from
        // the same record, so that the expectation is not typed.
        fn given(stat: &Stat) -> String {
            format!(
                "wstat {} {} {}",
                stat.length,
                stat.mode,
                String::from_utf8_lossy(c(&stat.name))
            )
        }
        // A record that passes the loop's checks, and one for each check.
        let whole = untouched.clone();
        let shorter = Stat { length: -1, ..untouched.clone() };
        let renamed = Stat { name: b"new".to_vec(), ..untouched.clone() };
        let no_muid = Stat { muid: vec![0, b'm'], ..untouched.clone() };
        let still_dir = Stat { mode: DMDIR | 0o700, ..untouched.clone() };
        let cases: Vec<(Stat, String)> = vec![
            (whole.clone(), given(&whole)),
            (Stat { r#type: 1, ..untouched.clone() }, "wstat -- attempt to change type".into()),
            (Stat { dev: 1, ..untouched.clone() }, "wstat -- attempt to change dev".into()),
            (
                Stat { qid: Qid::new(0xfe, 0xffff_ffff, u64::MAX), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { qid: Qid::new(0xff, 1, u64::MAX), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { qid: Qid::new(0xff, 0xffff_ffff, 1), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { muid: b"m".to_vec(), ..untouched.clone() },
                "wstat -- attempt to change muid".into(),
            ),
            // A zero first is the empty string to the donor.
            (no_muid.clone(), given(&no_muid)),
            (
                Stat { mode: 0o644, ..untouched.clone() },
                "wstat -- attempt to change DMDIR bit".into(),
            ),
            // The directory bit, kept.
            (still_dir.clone(), given(&still_dir)),
            (shorter.clone(), given(&shorter)),
            (renamed.clone(), given(&renamed)),
        ];
        let mut requests = vec![attach(0, 1)];
        let mut expected = vec![Msg::Rattach { tag: 1, qid: root() }];
        // No record at all: the donor reads none of it, which is all of it,
        // and its own zeros are a change of type.
        requests.push(Msg::Twstat { tag: 90, fid: 0, stat: Vec::new() });
        expected.push(error(90, "wstat -- attempt to change type"));
        for (i, (stat, words)) in cases.iter().enumerate() {
            let tag = 2 + i as u16;
            requests.push(Msg::Twstat { tag, fid: 0, stat: stat.to_vec().unwrap() });
            expected.push(error(tag, words));
        }
        let (result, replies, _) = talk(&wire(&requests), true);
        result.unwrap();
        assert_eq!(replies, expected);
    }

    #[test]
    fn every_fid_is_handed_over_once_and_the_end_is_said_once() {
        let (result, _, sample) = talk(
            &wire(&[
                attach(0, 1),
                attach(2, 2),
                Msg::Tclunk { tag: 3, fid: 2 },
                Msg::Tattach { tag: 4, fid: 3, afid: 9, uname: b"g".to_vec(), aname: b"".to_vec() },
                Msg::Tauth { tag: 5, afid: 4, uname: b"none".to_vec(), aname: b"".to_vec() },
                Msg::Twalk { tag: 6, fid: 0, newfid: 5, wname: vec![b"nope".to_vec()] },
                Msg::Twalk {
                    tag: 7,
                    fid: 0,
                    newfid: 6,
                    wname: vec![b"dir".to_vec(), b"nope".to_vec()],
                },
                Msg::Tremove { tag: 8, fid: 6 },
                // 0 is left at the end.
            ]),
            false,
        );
        result.unwrap();
        // 2 at its clunk, 3 and 5 and 6 refused, 4 refused, 0 at the end.
        assert_eq!((sample.clunked, sample.ended), (6, 1));
    }

    #[test]
    fn clunk_removes_the_fid_and_a_refused_fid_is_free_again() {
        let requests = vec![
            attach(0, 1),
            Msg::Tclunk { tag: 2, fid: 0 },
            Msg::Tclunk { tag: 3, fid: 0 },
            attach(0, 4),
            Msg::Tflush { tag: 5, oldtag: 1 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rclunk { tag: 2 },
                error(3, "unknown fid"),
                Msg::Rattach { tag: 4, qid: root() },
                Msg::Rflush { tag: 5 },
            ]
        );
    }

    #[test]
    fn what_ends_a_conversation() {
        // End of file: well.
        let (result, replies, sample) = talk(&wire(&[attach(0, 1)]), false);
        result.unwrap();
        assert_eq!(replies.len(), 1);
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // Nothing at all: well, and still the end is said.
        let (result, _, sample) = talk(&[], false);
        result.unwrap();
        assert_eq!((sample.clunked, sample.ended), (0, 1));
        // However else it ends, the fid is handed back and the end said,
        // as the donor's srv() does before it returns: a message that is
        // not one.
        let stream = wire(&[attach(0, 1)]);
        let mut stream = stream;
        stream.extend_from_slice(&[5, 0, 0, 0, 109, 0]);
        let (result, _, sample) = talk(&stream, false);
        assert_eq!(result.unwrap_err().to_string(), "a message that is not one");
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // A reply's type as a request: an Rread of nothing.
        let rread = Msg::Rread { tag: 0, data: Vec::new() }.to_vec().unwrap();
        let (result, replies, sample) =
            talk(&wire(&[attach(0, 1)]).iter().chain(&rread).cloned().collect::<Vec<u8>>(), false);
        assert_eq!(replies.len(), 1);
        assert_eq!(result.unwrap_err().to_string(), "a reply's type as a request: Rread");
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // A length the buffer cannot hold.
        let (result, _, _) = talk(&[0xff, 0xff, 0xff, 0xff, 0, 0], false);
        assert_eq!(result.unwrap_err().to_string(), BAD_LENGTH);
    }

    #[test]
    fn auth_and_attach_need_a_free_fid_and_an_attach_a_known_afid() {
        let auth = |afid: u32, uname: &[u8], tag: u16| Msg::Tauth {
            tag,
            afid,
            uname: uname.to_vec(),
            aname: Vec::new(),
        };
        let to = |fid: u32, afid: u32, tag: u16| Msg::Tattach {
            tag,
            fid,
            afid,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        };
        let requests = vec![
            attach(0, 1),
            // An authentication to a fid that is not free: refused.
            auth(0, b"glenda", 2),
            // Refused by the handler: the fid is free again, and taken.
            auth(1, b"none", 3),
            auth(1, b"glenda", 4),
            auth(1, b"glenda", 5),
            // An attach through a fid nobody holds: refused, and gone again.
            to(2, 9, 6),
            Msg::Tstat { tag: 7, fid: 2 },
            // Through one that is held: the fid's qid is not the loop's to check.
            to(2, 1, 8),
            // An attach to a fid that is not free: refused, and that fid
            // untouched.
            attach(0, 9),
            Msg::Tstat { tag: 10, fid: 0 },
            attach(3, 11),
            // An authentication fid clunked, its number free again.
            Msg::Tclunk { tag: 12, fid: 1 },
            attach(1, 13),
        ];
        let (result, replies, sample) = talk(&wire(&requests), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "duplicate fid"),
                error(3, "no auth"),
                Msg::Rauth { tag: 4, aqid: Qid::new(Qid::QTAUTH, 4, 4) },
                error(5, "duplicate fid"),
                error(6, "unknown fid"),
                error(7, "unknown fid"),
                Msg::Rattach { tag: 8, qid: root() },
                error(9, "duplicate fid"),
                Msg::Rstat { tag: 10, stat: stat_of(root()) },
                Msg::Rattach { tag: 11, qid: root() },
                Msg::Rclunk { tag: 12 },
                Msg::Rattach { tag: 13, qid: root() },
            ]
        );
        // The authentication refused, the attach refused, the one clunked,
        // and the four left.
        assert_eq!((sample.clunked, sample.ended), (7, 1));
    }

    #[test]
    fn a_fid_attached_in_its_own_name_is_known_to_itself() {
        // The donor allocates the fid before it looks the afid up.
        let own =
            Msg::Tattach { tag: 1, fid: 0, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        let through =
            Msg::Tattach { tag: 2, fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        assert_eq!(
            answers(&[own, through]),
            vec![Msg::Rattach { tag: 1, qid: root() }, Msg::Rattach { tag: 2, qid: root() }]
        );
        // A number nobody holds is still not known.
        let through =
            Msg::Tattach { tag: 3, fid: 2, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        let (result, replies, _) = talk(&wire(&[through]), false);
        result.unwrap();
        assert_eq!(replies, vec![error(3, "unknown fid")]);
    }

    #[test]
    fn a_server_that_gives_the_four_a_handler_must_gets_the_donor_words() {
        // The trait's own answers, as lib9p's are for a server with no
        // auth, open, create, remove, stat or wstat.
        let requests = vec![
            attach(0, 1),
            Msg::Tauth { tag: 2, afid: 3, uname: b"glenda".to_vec(), aname: Vec::new() },
            attach(3, 3),
            // No open: the fid's own qid, and no iounit.
            Msg::Topen { tag: 4, fid: 3, mode: OREAD },
            Msg::Tcreate { tag: 5, fid: 0, name: b"x".to_vec(), perm: 0o644, mode: OWRITE },
            Msg::Tremove { tag: 6, fid: 0 },
            Msg::Tstat { tag: 7, fid: 3 },
            Msg::Twstat { tag: 8, fid: 3, stat: stat_of(root()) },
            // A read is the handler's.
            Msg::Tread { tag: 9, fid: 3, offset: 0, count: 10 },
        ];
        let mut bare = Bare::default();
        let (result, replies) = talk_with(&wire(&requests), &mut bare);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "sample: authentication not required"),
                Msg::Rattach { tag: 3, qid: root() },
                Msg::Ropen { tag: 4, qid: root(), iounit: 0 },
                error(5, "create prohibited"),
                error(6, "remove prohibited"),
                error(7, "stat prohibited"),
                error(8, "wstat prohibited"),
                Msg::Rread { tag: 9, data: bytes(0..10) },
            ]
        );
        // The refused authentication's fid, the removed one, and the one
        // left at the end.
        assert_eq!((bare.clunked, bare.ended), (3, 1));
    }

    #[test]
    fn a_read_under_a_small_msize_has_what_its_reply_could_carry() {
        // 23 bytes carries a version, an attach and a read, and an attach
        // is answered in 20: nothing can be opened under it, and a fid not
        // open reads (the donor's -1 has OEXEC in its low bits).
        let attach =
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: Vec::new(), aname: Vec::new() };
        let requests = vec![
            Msg::Tversion { tag: NOTAG, msize: 23, version: VERSION.to_vec() },
            attach,
            Msg::Tread { tag: 2, fid: 0, offset: 0, count: 5 },
            // 11 + 12 is the whole msize.
            Msg::Tread { tag: 3, fid: 0, offset: 5, count: 12 },
            // The donor's cut compares against -1 read as unsigned here, so
            // it gives its handler all 13 — and aborts on the answer.  The
            // buffer is what the reply could carry.
            Msg::Tread { tag: 4, fid: 0, offset: 17, count: 13 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rversion { tag: NOTAG, msize: 23, version: VERSION.to_vec() },
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rread { tag: 2, data: bytes(0..5) },
                Msg::Rread { tag: 3, data: bytes(5..17) },
                Msg::Rread { tag: 4, data: bytes(17..29) },
            ]
        );
        // An msize an Rread cannot be answered in: the conversation ends.
        let requests = vec![
            Msg::Tversion { tag: NOTAG, msize: 12, version: VERSION.to_vec() },
            Msg::Tread { tag: 2, fid: 0, offset: 0, count: 1 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    /// A stream from its hex; `-` is none.
    fn unhex(hex: &str) -> Vec<u8> {
        fn value(c: u8) -> u8 {
            match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                _ => panic!("not hex"),
            }
        }
        if hex == "-" {
            return Vec::new();
        }
        hex.as_bytes().chunks(2).map(|pair| (value(pair[0]) << 4) | value(pair[1])).collect()
    }

    /// A stream as its hex.
    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            hex.push(DIGITS[(b >> 4) as usize] as char);
            hex.push(DIGITS[(b & 15) as usize] as char);
        }
        hex
    }

    /// A conversation served as the oracle's line says: the profile picks
    /// the server.  How it ended, the fids handed over, the end said, the
    /// answers as hex.
    fn served(profile: u8, stream: &[u8]) -> (String, usize, usize, String) {
        fn run<H: Handler<Aux = u32>>(
            stream: &[u8],
            handler: &mut H,
            counts: impl Fn(&H) -> (usize, usize),
        ) -> (String, usize, usize, String) {
            let mut conn = Duplex { inbox: stream.to_vec(), ..Duplex::default() };
            let outcome = match serve(&mut conn, handler) {
                Ok(()) => "done".to_string(),
                Err(e) => format!("err: {e}"),
            };
            let (clunked, ended) = counts(handler);
            (outcome, clunked, ended, hex(&conn.outbox))
        }
        if profile & 2 == 0 {
            run(stream, &mut Sample { wstats: profile & 1 == 1, ..Sample::default() }, |s| {
                (s.clunked, s.ended)
            })
        } else {
            run(stream, &mut Bare { wstats: profile & 1 == 1, ..Bare::default() }, |b| {
                (b.clunked, b.ended)
            })
        }
    }

    /// The donor's answers to the scripted conversations: lib9p's `srv()`
    /// as it is compiled, read by the serve oracle of plan 09-19 and kept
    /// in tests/donor.txt — this Sample server, a line each: the profile,
    /// the fids handed over, the client's bytes, the answers, and how the
    /// conversation ends here, which is an error wherever the donor died.
    #[test]
    fn rewinding_a_directory_resets_diroffset_to_the_new_read() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            Msg::Tread { tag: 3, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 4, fid: 0, offset: 10, count: 10 },
            // Rewind to 0: diroffset must become 10, not 30.
            Msg::Tread { tag: 5, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 6, fid: 0, offset: 30, count: 10 },
            Msg::Tread { tag: 7, fid: 0, offset: 10, count: 10 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                Msg::Rread { tag: 3, data: bytes(0..10) },
                Msg::Rread { tag: 4, data: bytes(10..20) },
                Msg::Rread { tag: 5, data: bytes(0..10) },
                error(6, "bad offset"),
                Msg::Rread { tag: 7, data: bytes(10..20) },
            ]
        );
    }

    #[test]
    fn the_donors_answers_to_the_scripted_conversations() {
        let mut lines = 0;
        for line in include_str!("../tests/donor.txt").lines().filter(|line| !line.starts_with('#'))
        {
            let mut fields = line.splitn(5, ' ');
            let profile: u8 = fields.next().unwrap().parse().unwrap();
            let clunked: usize = fields.next().unwrap().parse().unwrap();
            let stream = unhex(fields.next().unwrap());
            let answers = fields.next().unwrap();
            let answers = if answers == "-" { String::new() } else { answers.to_string() };
            let outcome = fields.next().unwrap().to_string();
            lines += 1;
            assert_eq!(served(profile, &stream), (outcome, clunked, 1, answers), "line {lines}");
        }
        assert_eq!(lines, 78);
    }
}
