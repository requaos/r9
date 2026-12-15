//! The 9P2000 message set and its codec: `convM2S.c` and `convS2M.c`
//! (libc/9sys) in safe Rust, pinned against them as compiled.
//!
//! Every message is a head of seven bytes — its size, its type and its
//! tag — and what its type says, in [`Msg`]: the whole of stat(5)'s
//! `Fcall`, both ways, under the numbers of [`Type`].  Nothing here talks
//! to a file: [`Msg::decode`] turns bytes into a message and
//! [`Msg::encode_into`] a message into bytes; [`super::frame`] finds one
//! message's bytes in a stream; [`super::serve`] answers them.
//!
//! The rules are the donor's, and no more — there are no syntactic checks:
//!
//! * A message decodes when its fields fit the buffer, it holds no more
//!   than [`MAX_WELEM`] names or qids, and its size field counts exactly
//!   the bytes its fields took.  [`Msg::decode`] answers with that size:
//!   the bytes the message took, which may leave bytes after it.
//! * A string is its bytes: a 16-bit length and as many bytes, whatever
//!   they are.  (A C string of the donor's stops at a zero byte inside;
//!   a message here keeps every byte the wire carried.)
//! * What the wire cannot say is refused, not written.  A string longer
//!   than [`MAX_STRING`] bytes the donor writes with its length cut to
//!   sixteen bits — a message it cannot read back — and the same for a
//!   stat record ([`super::Stat`]); here neither encodes.

use std::fmt;

/// `VERSION9P`: what a version exchange answers.
pub const VERSION: &[u8] = b"9P2000";

/// `MAXWELEM`: the names a walk may ask for, and the qids it may answer.
pub const MAX_WELEM: usize = 16;

/// `NOTAG`: the tag of a message that needs none — a version's.
pub const NOTAG: u16 = 0xffff;

/// `NOFID`: no fid — an attach's `afid` when it authenticates with none.
pub const NOFID: u32 = 0xffff_ffff;

/// `IOHDRSZ`: the room a read's or a write's head takes over its data.
pub const IO_HDR_SZ: usize = 24;

/// The head every message begins with: `size[4] type[1] tag[2]`.
pub const HEADER_LEN: usize = 4 + 1 + 2;

/// The most bytes a 16-bit length can say: a string's.
pub const MAX_STRING: usize = 0xffff;

/// The type of a message: `Tversion` (100) to `Rwstat` (127) in the
/// wire's order, a request on every even number and its reply on the odd
/// one after it.  The donor's 106, `Terror`, is illegal and is not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    Tversion = 100,
    Rversion,
    Tauth,
    Rauth,
    Tattach,
    Rattach,
    Rerror = 107,
    Tflush,
    Rflush,
    Twalk,
    Rwalk,
    Topen,
    Ropen,
    Tcreate,
    Rcreate,
    Tread,
    Rread,
    Twrite,
    Rwrite,
    Tclunk,
    Rclunk,
    Tremove,
    Rremove,
    Tstat,
    Rstat,
    Twstat,
    Rwstat,
}

impl Type {
    /// The type of the byte `n`: `None` for every number but the twenty-seven.
    pub fn from_u8(n: u8) -> Option<Type> {
        Some(match n {
            100 => Type::Tversion,
            101 => Type::Rversion,
            102 => Type::Tauth,
            103 => Type::Rauth,
            104 => Type::Tattach,
            105 => Type::Rattach,
            // 106 is Terror, which no one sends.
            107 => Type::Rerror,
            108 => Type::Tflush,
            109 => Type::Rflush,
            110 => Type::Twalk,
            111 => Type::Rwalk,
            112 => Type::Topen,
            113 => Type::Ropen,
            114 => Type::Tcreate,
            115 => Type::Rcreate,
            116 => Type::Tread,
            117 => Type::Rread,
            118 => Type::Twrite,
            119 => Type::Rwrite,
            120 => Type::Tclunk,
            121 => Type::Rclunk,
            122 => Type::Tremove,
            123 => Type::Rremove,
            124 => Type::Tstat,
            125 => Type::Rstat,
            126 => Type::Twstat,
            127 => Type::Rwstat,
            _ => return None,
        })
    }

    /// The type's number on the wire.
    pub fn number(self) -> u8 {
        self as u8
    }

    /// Whether a client sends this type and a server answers it.
    pub fn is_request(self) -> bool {
        self.number() % 2 == 0
    }

    /// The type that answers this one — the number after it, as the
    /// donor's `respond` writes `ifcall.type + 1`.  `None` for a reply.
    pub fn reply(self) -> Option<Type> {
        self.is_request().then(|| Type::from_u8(self.number() + 1)).flatten()
    }

    /// The type's name as the protocol's headers spell it.
    pub fn name(self) -> &'static str {
        match self {
            Type::Tversion => "Tversion",
            Type::Rversion => "Rversion",
            Type::Tauth => "Tauth",
            Type::Rauth => "Rauth",
            Type::Tattach => "Tattach",
            Type::Rattach => "Rattach",
            Type::Rerror => "Rerror",
            Type::Tflush => "Tflush",
            Type::Rflush => "Rflush",
            Type::Twalk => "Twalk",
            Type::Rwalk => "Rwalk",
            Type::Topen => "Topen",
            Type::Ropen => "Ropen",
            Type::Tcreate => "Tcreate",
            Type::Rcreate => "Rcreate",
            Type::Tread => "Tread",
            Type::Rread => "Rread",
            Type::Twrite => "Twrite",
            Type::Rwrite => "Rwrite",
            Type::Tclunk => "Tclunk",
            Type::Rclunk => "Rclunk",
            Type::Tremove => "Tremove",
            Type::Rremove => "Rremove",
            Type::Tstat => "Tstat",
            Type::Rstat => "Rstat",
            Type::Twstat => "Twstat",
            Type::Rwstat => "Rwstat",
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A qid — `stat(5)`'s: the kind of file, its version and its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Qid {
    /// The type bits, or'd: one of the `QT…` kinds and `QTDIR`.
    pub r#type: u8,
    /// The version: what a server changes when the file changes.
    pub vers: u32,
    /// The path: the file's number at its server.
    pub path: u64,
}

impl Qid {
    /// `QTFILE`: a plain file.
    pub const QTFILE: u8 = 0x00;
    /// `QTAPPEND`: an append-only file.
    pub const QTAPPEND: u8 = 0x40;
    /// `QTEXCL`: a file open by one at a time.
    pub const QTEXCL: u8 = 0x20;
    /// `QTMOUNT`: a mounted channel.
    pub const QTMOUNT: u8 = 0x10;
    /// `QTAUTH`: an authentication file.
    pub const QTAUTH: u8 = 0x08;
    /// `QTTMP`: a file not backed up.
    pub const QTTMP: u8 = 0x04;
    /// `QTDIR`: a directory.
    pub const QTDIR: u8 = 0x80;

    /// A qid of the given parts.
    pub const fn new(r#type: u8, vers: u32, path: u64) -> Qid {
        Qid { r#type, vers, path }
    }

    /// Whether `QTDIR` is among the type bits.
    pub const fn is_dir(self) -> bool {
        self.r#type & Qid::QTDIR != 0
    }
}

/// One 9P2000 message: a head's tag and the fields of its type, in the
/// wire's order.  A string is a `Vec<u8>` and what the wire carries is
/// counted — a write's data is its `data`'s length, a walk's names its
/// `wname`'s — where the wire counts each before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Tversion { tag: u16, msize: u32, version: Vec<u8> },
    Rversion { tag: u16, msize: u32, version: Vec<u8> },
    Tauth { tag: u16, afid: u32, uname: Vec<u8>, aname: Vec<u8> },
    Rauth { tag: u16, aqid: Qid },
    Tattach { tag: u16, fid: u32, afid: u32, uname: Vec<u8>, aname: Vec<u8> },
    Rattach { tag: u16, qid: Qid },
    Rerror { tag: u16, ename: Vec<u8> },
    Tflush { tag: u16, oldtag: u16 },
    Rflush { tag: u16 },
    Twalk { tag: u16, fid: u32, newfid: u32, wname: Vec<Vec<u8>> },
    Rwalk { tag: u16, wqid: Vec<Qid> },
    Topen { tag: u16, fid: u32, mode: u8 },
    Ropen { tag: u16, qid: Qid, iounit: u32 },
    Tcreate { tag: u16, fid: u32, name: Vec<u8>, perm: u32, mode: u8 },
    Rcreate { tag: u16, qid: Qid, iounit: u32 },
    Tread { tag: u16, fid: u32, offset: i64, count: u32 },
    Rread { tag: u16, data: Vec<u8> },
    Twrite { tag: u16, fid: u32, offset: i64, data: Vec<u8> },
    Rwrite { tag: u16, count: u32 },
    Tclunk { tag: u16, fid: u32 },
    Rclunk { tag: u16 },
    Tremove { tag: u16, fid: u32 },
    Rremove { tag: u16 },
    Tstat { tag: u16, fid: u32 },
    Rstat { tag: u16, stat: Vec<u8> },
    Twstat { tag: u16, fid: u32, stat: Vec<u8> },
    Rwstat { tag: u16 },
}

/// The reader's place in a buffer: what `convM2S` keeps in `p` and `ep`.
pub(crate) struct Cursor<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) p: usize,
}

impl<'a> Cursor<'a> {
    /// `n` bytes, or `None` where they would run past the buffer's end.
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        let bytes = self.buf.get(self.p..end)?;
        self.p = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// A 64-bit field as the donor's `vlong`: the wire's bits, signed.
    pub(crate) fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    /// `gqid`: thirteen bytes.
    pub(crate) fn qid(&mut self) -> Option<Qid> {
        let r#type = self.u8()?;
        let vers = self.u32()?;
        let path = self.i64()? as u64;
        Some(Qid { r#type, vers, path })
    }

    /// `gstring`: a 16-bit length, then as many bytes — moved down over
    /// its length and ended with a zero by the donor, copied here.
    pub(crate) fn string(&mut self) -> Option<Vec<u8>> {
        let n = self.u16()? as usize;
        Some(self.take(n)?.to_vec())
    }
}

/// Where a message is written as its size is found: counted, or put in a
/// buffer of a given room.
pub(crate) enum Target<'a> {
    Count(usize),
    Write { out: &'a mut [u8], p: usize },
}

impl<'a> Target<'a> {
    /// Room for `n` bytes more: `false` where the buffer has none.
    pub(crate) fn room(&mut self, n: usize) -> bool {
        let Self::Write { out, p } = self else {
            if let Self::Count(size) = self {
                let Some(end) = size.checked_add(n) else {
                    return false;
                };
                *size = end;
            }
            return true;
        };
        match p.checked_add(n).filter(|&end| end <= out.len()) {
            Some(end) => {
                *p = end;
                true
            }
            None => false,
        }
    }

    /// `bytes` go where the last room asked for was.
    pub(crate) fn put(&mut self, bytes: &[u8]) {
        if let Self::Write { out, p } = self {
            let start = *p - bytes.len();
            out[start..*p].copy_from_slice(bytes);
        }
    }

    /// How much has been asked for so far.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Count(size) => *size,
            Self::Write { p, .. } => *p,
        }
    }
}

fn put_u8(t: &mut Target<'_>, v: u8) -> Option<()> {
    t.room(1).then(|| t.put(&[v]))
}

pub(crate) fn put_u16(t: &mut Target<'_>, v: u16) -> Option<()> {
    t.room(2).then(|| t.put(&v.to_le_bytes()))
}

pub(crate) fn put_u32(t: &mut Target<'_>, v: u32) -> Option<()> {
    t.room(4).then(|| t.put(&v.to_le_bytes()))
}

pub(crate) fn put_i64(t: &mut Target<'_>, v: i64) -> Option<()> {
    t.room(8).then(|| t.put(&v.to_le_bytes()))
}

/// `pqid`: type[1] vers[4] path[8].
pub(crate) fn put_qid(t: &mut Target<'_>, q: &Qid) -> Option<()> {
    put_u8(t, q.r#type)?;
    put_u32(t, q.vers)?;
    put_i64(t, q.path as i64)
}

/// `pstring`: a 16-bit length and the bytes — refused when the length
/// cannot be said in sixteen bits, where the donor would cut it.
pub(crate) fn put_string(t: &mut Target<'_>, s: &[u8]) -> Option<()> {
    let n = u16::try_from(s.len()).ok()?;
    put_u16(t, n)?;
    t.room(n as usize).then(|| t.put(s))
}

impl Msg {
    /// The message's type.
    pub fn kind(&self) -> Type {
        match self {
            Msg::Tversion { .. } => Type::Tversion,
            Msg::Rversion { .. } => Type::Rversion,
            Msg::Tauth { .. } => Type::Tauth,
            Msg::Rauth { .. } => Type::Rauth,
            Msg::Tattach { .. } => Type::Tattach,
            Msg::Rattach { .. } => Type::Rattach,
            Msg::Rerror { .. } => Type::Rerror,
            Msg::Tflush { .. } => Type::Tflush,
            Msg::Rflush { .. } => Type::Rflush,
            Msg::Twalk { .. } => Type::Twalk,
            Msg::Rwalk { .. } => Type::Rwalk,
            Msg::Topen { .. } => Type::Topen,
            Msg::Ropen { .. } => Type::Ropen,
            Msg::Tcreate { .. } => Type::Tcreate,
            Msg::Rcreate { .. } => Type::Rcreate,
            Msg::Tread { .. } => Type::Tread,
            Msg::Rread { .. } => Type::Rread,
            Msg::Twrite { .. } => Type::Twrite,
            Msg::Rwrite { .. } => Type::Rwrite,
            Msg::Tclunk { .. } => Type::Tclunk,
            Msg::Rclunk { .. } => Type::Rclunk,
            Msg::Tremove { .. } => Type::Tremove,
            Msg::Rremove { .. } => Type::Rremove,
            Msg::Tstat { .. } => Type::Tstat,
            Msg::Rstat { .. } => Type::Rstat,
            Msg::Twstat { .. } => Type::Twstat,
            Msg::Rwstat { .. } => Type::Rwstat,
        }
    }

    /// The message's tag: what ties a reply to its request.
    pub fn tag(&self) -> u16 {
        match self {
            Msg::Tversion { tag, .. }
            | Msg::Rversion { tag, .. }
            | Msg::Tauth { tag, .. }
            | Msg::Rauth { tag, .. }
            | Msg::Tattach { tag, .. }
            | Msg::Rattach { tag, .. }
            | Msg::Rerror { tag, .. }
            | Msg::Tflush { tag, .. }
            | Msg::Rflush { tag }
            | Msg::Twalk { tag, .. }
            | Msg::Rwalk { tag, .. }
            | Msg::Topen { tag, .. }
            | Msg::Ropen { tag, .. }
            | Msg::Tcreate { tag, .. }
            | Msg::Rcreate { tag, .. }
            | Msg::Tread { tag, .. }
            | Msg::Rread { tag, .. }
            | Msg::Twrite { tag, .. }
            | Msg::Rwrite { tag, .. }
            | Msg::Tclunk { tag, .. }
            | Msg::Rclunk { tag }
            | Msg::Tremove { tag, .. }
            | Msg::Rremove { tag }
            | Msg::Tstat { tag, .. }
            | Msg::Rstat { tag, .. }
            | Msg::Twstat { tag, .. }
            | Msg::Rwstat { tag } => *tag,
        }
    }

    /// Sets the message's tag.
    pub fn set_tag(&mut self, tag: u16) {
        *match self {
            Msg::Tversion { tag, .. }
            | Msg::Rversion { tag, .. }
            | Msg::Tauth { tag, .. }
            | Msg::Rauth { tag, .. }
            | Msg::Tattach { tag, .. }
            | Msg::Rattach { tag, .. }
            | Msg::Rerror { tag, .. }
            | Msg::Tflush { tag, .. }
            | Msg::Rflush { tag }
            | Msg::Twalk { tag, .. }
            | Msg::Rwalk { tag, .. }
            | Msg::Topen { tag, .. }
            | Msg::Ropen { tag, .. }
            | Msg::Tcreate { tag, .. }
            | Msg::Rcreate { tag, .. }
            | Msg::Tread { tag, .. }
            | Msg::Rread { tag, .. }
            | Msg::Twrite { tag, .. }
            | Msg::Rwrite { tag, .. }
            | Msg::Tclunk { tag, .. }
            | Msg::Rclunk { tag }
            | Msg::Tremove { tag, .. }
            | Msg::Rremove { tag }
            | Msg::Tstat { tag, .. }
            | Msg::Rstat { tag, .. }
            | Msg::Twstat { tag, .. }
            | Msg::Rwstat { tag } => tag,
        } = tag;
    }

    /// `convM2S`: the message at the buffer's start and the bytes it took
    /// — its own size field — or `None` when it is not one.
    ///
    /// The bounds are the buffer's, as the donor's are `nap`'s: a message
    /// whose size field counts fewer bytes than its fields take is none,
    /// and one whose fields fit with bytes to spare is itself, taking its
    /// size field's bytes and no more.
    pub fn decode(buf: &[u8]) -> Option<(Msg, usize)> {
        let mut c = Cursor { buf, p: 0 };
        let size = c.u32()? as usize;
        if size < HEADER_LEN || size > buf.len() {
            return None;
        }
        c.buf = &buf[..size];
        let number = c.u8()?;
        let tag = c.u16()?;
        let msg = match Type::from_u8(number)? {
            Type::Tversion | Type::Rversion => {
                let msize = c.u32()?;
                let version = c.string()?;
                match Type::from_u8(number) {
                    Some(Type::Tversion) => Msg::Tversion { tag, msize, version },
                    _ => Msg::Rversion { tag, msize, version },
                }
            }
            Type::Tauth => {
                let afid = c.u32()?;
                let uname = c.string()?;
                let aname = c.string()?;
                Msg::Tauth { tag, afid, uname, aname }
            }
            Type::Rauth => {
                let aqid = c.qid()?;
                Msg::Rauth { tag, aqid }
            }
            Type::Tattach => {
                let fid = c.u32()?;
                let afid = c.u32()?;
                let uname = c.string()?;
                let aname = c.string()?;
                Msg::Tattach { tag, fid, afid, uname, aname }
            }
            Type::Rattach => {
                let qid = c.qid()?;
                Msg::Rattach { tag, qid }
            }
            Type::Rerror => {
                let ename = c.string()?;
                Msg::Rerror { tag, ename }
            }
            Type::Tflush => {
                let oldtag = c.u16()?;
                Msg::Tflush { tag, oldtag }
            }
            Type::Rflush => Msg::Rflush { tag },
            Type::Twalk => {
                let fid = c.u32()?;
                let newfid = c.u32()?;
                let nwname = c.u16()? as usize;
                if nwname > MAX_WELEM {
                    return None;
                }
                let mut wname = Vec::with_capacity(nwname);
                for _ in 0..nwname {
                    wname.push(c.string()?);
                }
                Msg::Twalk { tag, fid, newfid, wname }
            }
            Type::Rwalk => {
                let nwqid = c.u16()? as usize;
                if nwqid > MAX_WELEM {
                    return None;
                }
                let mut wqid = Vec::with_capacity(nwqid);
                for _ in 0..nwqid {
                    wqid.push(c.qid()?);
                }
                Msg::Rwalk { tag, wqid }
            }
            Type::Topen => {
                let fid = c.u32()?;
                let mode = c.u8()?;
                Msg::Topen { tag, fid, mode }
            }
            Type::Ropen | Type::Rcreate => {
                let qid = c.qid()?;
                let iounit = c.u32()?;
                match Type::from_u8(number) {
                    Some(Type::Ropen) => Msg::Ropen { tag, qid, iounit },
                    _ => Msg::Rcreate { tag, qid, iounit },
                }
            }
            Type::Tcreate => {
                let fid = c.u32()?;
                let name = c.string()?;
                let perm = c.u32()?;
                let mode = c.u8()?;
                Msg::Tcreate { tag, fid, name, perm, mode }
            }
            Type::Tread => {
                let fid = c.u32()?;
                let offset = c.i64()?;
                let count = c.u32()?;
                Msg::Tread { tag, fid, offset, count }
            }
            Type::Rread => {
                let count = c.u32()? as usize;
                let data = c.take(count)?.to_vec();
                Msg::Rread { tag, data }
            }
            Type::Twrite => {
                let fid = c.u32()?;
                let offset = c.i64()?;
                let count = c.u32()? as usize;
                let data = c.take(count)?.to_vec();
                Msg::Twrite { tag, fid, offset, data }
            }
            Type::Rwrite => {
                let count = c.u32()?;
                Msg::Rwrite { tag, count }
            }
            Type::Tclunk => {
                let fid = c.u32()?;
                Msg::Tclunk { tag, fid }
            }
            Type::Rclunk => Msg::Rclunk { tag },
            Type::Tremove => {
                let fid = c.u32()?;
                Msg::Tremove { tag, fid }
            }
            Type::Rremove => Msg::Rremove { tag },
            Type::Tstat => {
                let fid = c.u32()?;
                Msg::Tstat { tag, fid }
            }
            Type::Rstat => {
                let nstat = c.u16()? as usize;
                let stat = c.take(nstat)?.to_vec();
                Msg::Rstat { tag, stat }
            }
            Type::Twstat => {
                let fid = c.u32()?;
                let nstat = c.u16()? as usize;
                let stat = c.take(nstat)?.to_vec();
                Msg::Twstat { tag, fid, stat }
            }
            Type::Rwstat => Msg::Rwstat { tag },
        };
        (c.p == size).then_some((msg, size))
    }

    /// The head and the fields, in the wire's order, to wherever the
    /// target keeps them: how many bytes the message is, or `None` for
    /// what the wire cannot say — a string over [`MAX_STRING`] bytes, more
    /// than [`MAX_WELEM`] names or qids, a count over thirty-two bits.
    fn write(&self, t: &mut Target<'_>) -> Option<usize> {
        put_u32(t, 0)?; // the size, put back by the caller once it is known
        put_u8(t, self.kind().number())?;
        put_u16(t, self.tag())?;
        match self {
            Msg::Tversion { msize, version, .. } | Msg::Rversion { msize, version, .. } => {
                put_u32(t, *msize)?;
                put_string(t, version)?;
            }
            Msg::Tauth { afid, uname, aname, .. } => {
                put_u32(t, *afid)?;
                put_string(t, uname)?;
                put_string(t, aname)?;
            }
            Msg::Rauth { aqid, .. } => put_qid(t, aqid)?,
            Msg::Tattach { fid, afid, uname, aname, .. } => {
                put_u32(t, *fid)?;
                put_u32(t, *afid)?;
                put_string(t, uname)?;
                put_string(t, aname)?;
            }
            Msg::Rattach { qid, .. } => put_qid(t, qid)?,
            Msg::Rerror { ename, .. } => put_string(t, ename)?,
            Msg::Tflush { oldtag, .. } => put_u16(t, *oldtag)?,
            Msg::Rflush { .. } | Msg::Rclunk { .. } | Msg::Rremove { .. } | Msg::Rwstat { .. } => {}
            Msg::Twalk { fid, newfid, wname, .. } => {
                put_u32(t, *fid)?;
                put_u32(t, *newfid)?;
                put_u16(t, u16::try_from(wname.len()).ok()?)?;
                if wname.len() > MAX_WELEM {
                    return None;
                }
                for name in wname {
                    put_string(t, name)?;
                }
            }
            Msg::Rwalk { wqid, .. } => {
                put_u16(t, u16::try_from(wqid.len()).ok()?)?;
                if wqid.len() > MAX_WELEM {
                    return None;
                }
                for qid in wqid {
                    put_qid(t, qid)?;
                }
            }
            Msg::Topen { fid, mode, .. } => {
                put_u32(t, *fid)?;
                put_u8(t, *mode)?;
            }
            Msg::Ropen { qid, iounit, .. } | Msg::Rcreate { qid, iounit, .. } => {
                put_qid(t, qid)?;
                put_u32(t, *iounit)?;
            }
            Msg::Tcreate { fid, name, perm, mode, .. } => {
                put_u32(t, *fid)?;
                put_string(t, name)?;
                put_u32(t, *perm)?;
                put_u8(t, *mode)?;
            }
            Msg::Tread { fid, offset, count, .. } => {
                put_u32(t, *fid)?;
                put_i64(t, *offset)?;
                put_u32(t, *count)?;
            }
            Msg::Rread { data, .. } => {
                put_u32(t, u32::try_from(data.len()).ok()?)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::Twrite { fid, offset, data, .. } => {
                put_u32(t, *fid)?;
                put_i64(t, *offset)?;
                put_u32(t, u32::try_from(data.len()).ok()?)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::Rwrite { count, .. } => put_u32(t, *count)?,
            Msg::Tclunk { fid, .. } | Msg::Tremove { fid, .. } | Msg::Tstat { fid, .. } => {
                put_u32(t, *fid)?;
            }
            Msg::Rstat { stat, .. } => {
                put_u16(t, u16::try_from(stat.len()).ok()?)?;
                t.room(stat.len()).then(|| t.put(stat))?;
            }
            Msg::Twstat { fid, stat, .. } => {
                put_u32(t, *fid)?;
                put_u16(t, u16::try_from(stat.len()).ok()?)?;
                t.room(stat.len()).then(|| t.put(stat))?;
            }
        }
        Some(t.len())
    }

    /// `sizeS2M`: how many bytes the message is on the wire — or `None`
    /// for what the wire cannot say (the module's last rule).
    pub fn encoded_size(&self) -> Option<usize> {
        let mut t = Target::Count(0);
        let size = self.write(&mut t)?;
        usize::try_from(u32::try_from(size).ok()?).ok()
    }

    /// `convS2M`: the message into `out`'s start, and how many bytes it
    /// took — `None` when it does not fit or cannot be said.
    pub fn encode_into(&self, out: &mut [u8]) -> Option<usize> {
        let size = self.encoded_size()?;
        if size > out.len() {
            return None;
        }
        let mut t = Target::Write { out, p: 0 };
        let written = self.write(&mut t)?;
        out[..4].copy_from_slice(&(written as u32).to_le_bytes());
        Some(written)
    }

    /// The message's bytes — `None` where [`Msg::encoded_size`] is.
    pub fn to_vec(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![0u8; self.encoded_size()?];
        self.encode_into(&mut bytes)?;
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        assert!(s.len() % 2 == 0, "{s}");
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// One of every type, as the donor's `convS2M` wrote it: a hand of
    /// fields over small tags, to be encoded to the same bytes.
    fn samples() -> Vec<Msg> {
        let q = Qid::new(Qid::QTDIR, 7, 0x0102_0304_0506_0708);
        vec![
            Msg::Tversion { tag: 0xffff, msize: 8216, version: VERSION.to_vec() },
            Msg::Rversion { tag: 0xffff, msize: 8216, version: VERSION.to_vec() },
            Msg::Tauth { tag: 1, afid: 999, uname: b"glenda".to_vec(), aname: b"".to_vec() },
            Msg::Rauth { tag: 1, aqid: q },
            Msg::Tattach {
                tag: 2,
                fid: 0,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Rattach { tag: 2, qid: q },
            Msg::Rerror { tag: 3, ename: b"file not found".to_vec() },
            Msg::Tflush { tag: 4, oldtag: 3 },
            Msg::Rflush { tag: 4 },
            Msg::Twalk { tag: 5, fid: 0, newfid: 1, wname: vec![b"a".to_vec(), b"bc".to_vec()] },
            Msg::Rwalk { tag: 5, wqid: vec![q, Qid::new(0, 0, 0)] },
            Msg::Topen { tag: 6, fid: 1, mode: 0 },
            Msg::Ropen { tag: 6, qid: q, iounit: 0 },
            Msg::Tcreate { tag: 7, fid: 1, name: b"x".to_vec(), perm: 0o644, mode: 1 },
            Msg::Rcreate { tag: 7, qid: q, iounit: 8216 },
            Msg::Tread { tag: 8, fid: 1, offset: -1, count: 8192 },
            Msg::Rread { tag: 8, data: b"hello".to_vec() },
            Msg::Twrite { tag: 9, fid: 1, offset: 1 << 40, data: b"hello".to_vec() },
            Msg::Rwrite { tag: 9, count: 5 },
            Msg::Tclunk { tag: 10, fid: 1 },
            Msg::Rclunk { tag: 10 },
            Msg::Tremove { tag: 11, fid: 1 },
            Msg::Rremove { tag: 11 },
            Msg::Tstat { tag: 12, fid: 1 },
            Msg::Rstat { tag: 12, stat: vec![1, 2, 3] },
            Msg::Twstat { tag: 13, fid: 1, stat: vec![9] },
            Msg::Rwstat { tag: 13 },
        ]
    }

    #[test]
    fn type_numbers_names_and_the_illegal_one() {
        let names = [
            "Tversion", "Rversion", "Tauth", "Rauth", "Tattach", "Rattach", "Rerror", "Tflush",
            "Rflush", "Twalk", "Rwalk", "Topen", "Ropen", "Tcreate", "Rcreate", "Tread", "Rread",
            "Twrite", "Rwrite", "Tclunk", "Rclunk", "Tremove", "Rremove", "Tstat", "Rstat",
            "Twstat", "Rwstat",
        ];
        let mut seen = Vec::new();
        for n in 0..=255u8 {
            match Type::from_u8(n) {
                Some(t) => seen.push((n, t.name())),
                None => assert!(!(100..=127).contains(&n) || n == 106, "{n} is a type"),
            }
        }
        assert_eq!(
            seen.iter().map(|&(n, _)| n).collect::<Vec<_>>(),
            (100..=127).filter(|&n| n != 106).collect::<Vec<_>>()
        );
        assert_eq!(seen.iter().map(|&(_, name)| name).collect::<Vec<_>>(), names.to_vec());
        for t in [Type::Tversion, Type::Tattach, Type::Twstat] {
            assert!(t.is_request());
            assert_eq!(t.reply().map(|r| r.number()), Some(t.number() + 1));
        }
        for t in [Type::Rerror, Type::Rwstat] {
            assert!(!t.is_request());
            assert_eq!(t.reply(), None);
        }
        assert_eq!(Type::Tversion.to_string(), "Tversion");
    }

    #[test]
    fn every_type_round_trips_through_its_own_bytes() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            assert_eq!(bytes.len(), msg.encoded_size().unwrap(), "{msg:?}");
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize, bytes.len());
            let (back, took) = Msg::decode(&bytes).unwrap_or_else(|| panic!("decodes {msg:?}"));
            assert_eq!(took, bytes.len(), "{msg:?}");
            assert_eq!(back, msg);
        }
    }

    #[test]
    fn the_wire_bytes_of_a_few_are_the_protocols() {
        // Written out by hand from stat(5), each one a whole message.
        let msg = Msg::Tversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() };
        assert_eq!(hex(&msg.to_vec().unwrap()), "1300000064ffff182000000600395032303030");
        let msg = Msg::Tflush { tag: 4, oldtag: 3 };
        assert_eq!(hex(&msg.to_vec().unwrap()), "090000006c04000300");
        let msg = Msg::Rwstat { tag: 13 };
        assert_eq!(hex(&msg.to_vec().unwrap()), "070000007f0d00");
    }

    #[test]
    fn a_truncated_message_is_none_at_every_length() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            for cut in 0..bytes.len() {
                assert!(Msg::decode(&bytes[..cut]).is_none(), "{msg:?} cut to {cut}");
            }
        }
    }

    #[test]
    fn the_size_field_must_count_the_message_exactly() {
        let bytes = samples()[0].to_vec().unwrap();
        for delta in [1u32, 2, 0xffff_ffffu32.wrapping_mul(2), 0xffff_ffff] {
            let mut wrong = bytes.clone();
            let size = (bytes.len() as u32).wrapping_add(delta);
            wrong[..4].copy_from_slice(&size.to_le_bytes());
            assert!(Msg::decode(&wrong).is_none(), "size off by {delta}");
        }
        // A size under seven is none before the type is read.
        for size in 0u32..7 {
            let mut wrong = bytes.clone();
            wrong[..4].copy_from_slice(&size.to_le_bytes());
            assert!(Msg::decode(&wrong).is_none(), "size {size}");
        }
        // Bytes after the message are not the message's: it still decodes,
        // taking its own size.
        let mut padded = bytes.clone();
        padded.extend_from_slice(b"junk");
        let (back, took) = Msg::decode(&padded).unwrap();
        assert_eq!((back, took), (samples()[0].clone(), bytes.len()));
    }

    #[test]
    fn an_unknown_type_is_none() {
        let mut bytes = samples()[0].to_vec().unwrap();
        for number in [99u8, 106, 128, 255] {
            bytes[4] = number;
            assert!(Msg::decode(&bytes).is_none(), "type {number}");
        }
    }

    #[test]
    fn a_count_the_buffer_does_not_hold_is_none() {
        // Twrite, count 5, three bytes of data.
        let bytes = unhex("1a00000076010000000000000000000000000005000000616263");
        assert!(Msg::decode(&bytes).is_none());
        let bytes = unhex("1c000000760100000000000500000000000000050000006162636465");
        let (msg, took) = Msg::decode(&bytes).unwrap();
        assert_eq!(took, 28);
        assert_eq!(msg, Msg::Twrite { tag: 1, fid: 0, offset: 5, data: b"abcde".to_vec() });
    }

    #[test]
    fn sixteen_names_are_a_walk_and_seventeen_are_none() {
        let q = Qid::new(Qid::QTFILE, 0, 1);
        let sixteen = Msg::Rwalk { tag: 0, wqid: vec![q; 16] };
        assert!(Msg::decode(&sixteen.to_vec().unwrap()).is_some());
        let seventeen = Msg::Rwalk { tag: 0, wqid: vec![q; 17] };
        assert!(seventeen.encoded_size().is_none());
        assert!(seventeen.to_vec().is_none());
        // And the donor's bytes for seventeen — nwqid 17, then the qids —
        // are not a message either way.
        let mut bytes = vec![0, 0, 0, 0, 111, 0, 0, 17, 0];
        for _ in 0..17 {
            bytes.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        }
        let size = bytes.len() as u32;
        bytes[..4].copy_from_slice(&size.to_le_bytes());
        assert!(Msg::decode(&bytes).is_none());
    }

    #[test]
    fn a_string_keeps_every_byte_including_a_zero() {
        let msg = Msg::Rerror { tag: 1, ename: b"ab\0cd".to_vec() };
        let bytes = msg.to_vec().unwrap();
        let (back, _) = Msg::decode(&bytes).unwrap();
        assert_eq!(back, msg);
        // An empty string is two zero bytes.
        let msg = Msg::Rerror { tag: 1, ename: Vec::new() };
        assert_eq!(hex(&msg.to_vec().unwrap()), "090000006b01000000");
    }

    #[test]
    fn a_string_the_wire_cannot_count_is_refused() {
        let longest = vec![b'x'; MAX_STRING];
        let msg = Msg::Rerror { tag: 0, ename: longest };
        let bytes = msg.to_vec().unwrap();
        assert_eq!(bytes.len(), 7 + 2 + MAX_STRING);
        assert_eq!(bytes[7..9], [0xff, 0xff]);
        assert!(Msg::decode(&bytes).is_some());

        let msg = Msg::Rerror { tag: 0, ename: vec![b'x'; MAX_STRING + 1] };
        assert!(msg.encoded_size().is_none());
        assert!(msg.to_vec().is_none());
    }

    #[test]
    fn encoding_into_a_short_buffer_writes_nothing() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            for room in 0..bytes.len() {
                let mut out = vec![0xaa; room];
                assert!(msg.encode_into(&mut out).is_none(), "{msg:?} in {room}");
                assert!(out.iter().all(|&b| b == 0xaa), "{msg:?} in {room} wrote");
            }
            let mut out = vec![0xaa; bytes.len() + 3];
            assert_eq!(msg.encode_into(&mut out), Some(bytes.len()));
            assert_eq!(out[..bytes.len()], bytes[..]);
            assert_eq!(&out[bytes.len()..], &[0xaa; 3]);
        }
    }

    #[test]
    fn tags_are_read_and_set_on_every_type() {
        for mut msg in samples() {
            assert_eq!(msg.kind().number(), msg.to_vec().unwrap()[4]);
            msg.set_tag(0xbeef);
            assert_eq!(msg.tag(), 0xbeef);
            let (back, _) = Msg::decode(&msg.to_vec().unwrap()).unwrap();
            assert_eq!(back.tag(), 0xbeef);
        }
    }

    #[test]
    fn fields_take_the_donor_widths() {
        // The negative offset and the big one come back bit for bit.
        let read = Msg::Tread { tag: 0, fid: u32::MAX, offset: -2, count: u32::MAX };
        let (back, _) = Msg::decode(&read.to_vec().unwrap()).unwrap();
        assert_eq!(back, read);
        // A qid's every bit.
        let q = Qid::new(0xff, u32::MAX, u64::MAX);
        let (back, _) = Msg::decode(&Msg::Rattach { tag: 0, qid: q }.to_vec().unwrap()).unwrap();
        assert_eq!(back, Msg::Rattach { tag: 0, qid: q });
        assert!(q.is_dir());
        assert!(Qid::new(Qid::QTDIR | Qid::QTAPPEND, 0, 0).is_dir());
        assert!(!Qid::new(Qid::QTAPPEND, 0, 0).is_dir());
    }
}
