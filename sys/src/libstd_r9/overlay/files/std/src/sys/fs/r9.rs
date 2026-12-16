//! `std::fs` for r9 uses Plan 9 file syscalls directly, without a POSIX layer:
//!
//!   * a descriptor's I/O is `pread(2)` and `pwrite(2)` at an offset, -1
//!     meaning the descriptor's own offset, advanced by the call;
//!   * `stat(2)` and `fstat(2)` write a stat(5) wire record — 41 fixed
//!     bytes, then the name, uid, gid and muid, each with its length —
//!     decoded here: the kernel has no `Dir`, and needs none;
//!   * a read of a directory returns whole stat(5) records, so `read_dir`
//!     is `pread` at growing offsets and a decode of each record, and
//!     every entry carries its own metadata without a second call;
//!   * `create(2)` is the kernel's open-or-create: a name that exists is
//!     opened — emptied, unless OEXCL made the create refuse it — and a
//!     name that does not is made;
//!   * `remove(2)` takes a file and an empty directory alike;
//!   * `wstat(2)` is every change to a name — rename, mode, times — and
//!     r9's kernel refuses it for every device today, so those answer with
//!     the kernel's words.
//!
//! Not here, because the kernel has none: hard and symbolic links, a
//! truncate of an open descriptor (OTRUNC is an open's bit), file locks,
//! and an append open mode (an append handle seeks to the end before each
//! of its writes instead).

#![forbid(unsafe_code)]

mod nulldir;

use crate::ffi::{OsStr, OsString};
use crate::fmt;
use crate::fs::TryLockError;
use crate::hash::Hash;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom};
use crate::os::fd::{AsFd, AsRawFd, BorrowedFd, IntoRawFd, OwnedFd, RawFd};
use crate::path::{Component, Path, PathBuf};
use crate::sys::fs::common::NOT_FILE_ERROR;
use crate::sys::os_str::Buf;
use crate::sys::pal::{cvt, fd2path, named, raw, rt, unsupported, unsupported_err};
use crate::sys::time::{SystemTime, UNIX_EPOCH};
use crate::sys::{AsInner, FromInner, IntoInner};
use crate::time::Duration;

// What std's own `fs` layer needs and the kernel gives as it is.
pub use crate::sys::fs::common::{Dir, exists, remove_dir_all};

// What no Plan 9 file has, in upstream's own words for it.  Of that file
// the rest is unused here, and its own `common::Dir` import is too (the
// name is re-exported above, by the arm's own path): both expectations are
// checked, and a nightly that changes either says so.
#[expect(dead_code, unused_imports)]
#[path = "unsupported.rs"]
mod unsupported_fs;
pub use unsupported_fs::{link, readlink, symlink};

/// The fixed part of a stat(5) record: `size[2] type[2] dev[4] qid.type[1]
/// qid.vers[4] qid.path[8] mode[4] atime[4] mtime[4] length[8]`, all
/// little-endian; the name, uid, gid and muid follow, each `len[2]` and its
/// bytes.  The kernel's own `seek` reads the length at 33 the same way.
const FIXED: usize = 41;

/// Where the fixed part's fields sit.
const TYPE: usize = 2;
const DEV: usize = 4;
const QID_TYPE: usize = 8;
const QID_VERS: usize = 9;
const QID_PATH: usize = 13;
const MODE: usize = 21;
const ATIME: usize = 25;
const MTIME: usize = 29;
const LENGTH: usize = 33;

/// The most one record can be: the fixed part, a name as long as the
/// kernel's longest, and the three owner names.
const STAT_MAX: usize = raw::PATHMAX + 128;

/// What one directory read asks for.
const DIR_READ: usize = 8 * 1024;

/// stat(5)'s mode bits beyond the permissions.  DMDIR makes the entry a
/// directory.  DMAPPEND and DMEXCL — a file that is append-only, or open
/// by one at a time — are a file server's, kept whole in the permission
/// word and named by its `Debug`; no `OpenOptions` here can ask for them,
/// since neither is an open or create flag. `readonly()` tests DMWRITE.
const DMDIR: u32 = raw::DMDIR as u32;
const DMAPPEND: u32 = 0x4000_0000;
const DMEXCL: u32 = 0x2000_0000;
const DMWRITE: u32 = 0o200;

/// `b[at..at + 2]` as the little-endian length it is.
fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// The bytes as an `OsString`: r9's encoding is bytes without restriction.
fn os_string(bytes: &[u8]) -> OsString {
    OsString::from_inner(Buf::from_inner(bytes.to_vec()))
}

/// A name with its `..` resolved — where the resolution is the same file.
///
/// The kernel keeps a name as it was walked, `..` elements and all, and
/// Plan 9 has no symbolic links, so a `..` is most often the lexical
/// parent.  Not always: the kernel's `..` is the file server's, and a
/// server's root is its own parent, so a `..` that climbs out of a mount
/// point stays inside it (`/tmp/..` is `/tmp` when a file server is
/// mounted there).  The lexical name is kept only when it opens the same
/// file — the stat(5) record's device and qid say so; otherwise the
/// kernel's own name is, since that one walks again to this file.
pub(crate) fn resolved(name: PathBuf) -> PathBuf {
    let clean = cleaned(&name);
    match (identity(&name), identity(&clean)) {
        (Some(walked), Some(lexical)) if walked == lexical => clean,
        _ => name,
    }
}

/// The name with every `..` taken as the lexical parent.
fn cleaned(name: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in name.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A file's identity, as far as the kernel and one file server know it:
/// the record's device (`dev[4]`) and qid (`qid.type[1] qid.vers[4]
/// qid.path[8]`), the 17 bytes after the size and the type.
fn identity(p: &Path) -> Option<[u8; 17]> {
    named(p, &|name| {
        let mut buf = [0u8; STAT_MAX];
        let n = cvt(raw::stat(name, &mut buf))?;
        let mut id = [0u8; 17];
        id.copy_from_slice(&record(&buf[..n])?.fixed[4..21]);
        Ok(id)
    })
    .ok()
}

/// A stat(5) record that is not one: too short for the fixed part, a size
/// that ends before the fixed part or past the buffer, or a name or owner
/// that runs past the record's end.
const NOT_ONE_RECORD: io::Error =
    io::const_error!(io::ErrorKind::InvalidData, "not one whole stat record");

/// One whole stat(5) record at `b`'s start: its fixed part, its name, its
/// owners (uid, gid and muid, in the record's order) and its whole length.
struct Record<'a> {
    fixed: &'a [u8; FIXED],
    name: &'a [u8],
    owners: [&'a [u8]; 3],
    /// The size word and what it counts: where the next record starts.
    whole: usize,
}

/// The length-prefixed string at `at` within the record that ends at
/// `whole`; `InvalidData` when its length word or its bytes run past it.
fn field<'a>(b: &'a [u8], at: &mut usize, whole: usize) -> io::Result<&'a [u8]> {
    if *at + 2 > whole {
        return Err(NOT_ONE_RECORD);
    }
    let start = *at + 2;
    let end = start + u16_at(b, *at) as usize;
    if end > whole {
        return Err(NOT_ONE_RECORD);
    }
    *at = end;
    Ok(&b[start..end])
}

/// A stat(5) record starting at `b`'s first byte, decoded as one whole
/// record (`Record`); `InvalidData` when what is there is not one.
fn record(b: &[u8]) -> io::Result<Record<'_>> {
    if b.len() < FIXED {
        return Err(NOT_ONE_RECORD);
    }
    let whole = 2 + u16_at(b, 0) as usize;
    if whole < FIXED || whole > b.len() {
        return Err(NOT_ONE_RECORD);
    }
    let mut at = FIXED;
    let name = field(b, &mut at, whole)?;
    let uid = field(b, &mut at, whole)?;
    let gid = field(b, &mut at, whole)?;
    let muid = field(b, &mut at, whole)?;
    Ok(Record { fixed: b[..FIXED].try_into().unwrap(), name, owners: [uid, gid, muid], whole })
}

/// What a file is, as its stat(5) record: the fixed part kept as it came,
/// so that every field of it stays reachable, and the owners the record's
/// variable tail holds.
#[derive(Clone, PartialEq, Eq)]
pub struct FileAttr {
    stat: [u8; FIXED],
    uid: OsString,
    gid: OsString,
    muid: OsString,
}

impl FileAttr {
    /// The record at `b`'s start, which must be one whole record.
    fn of(b: &[u8]) -> io::Result<FileAttr> {
        let record = record(b)?;
        let [uid, gid, muid] = record.owners;
        Ok(FileAttr {
            stat: *record.fixed,
            uid: os_string(uid),
            gid: os_string(gid),
            muid: os_string(muid),
        })
    }

    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.stat[at..at + 4].try_into().unwrap())
    }

    fn u64_at(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.stat[at..at + 8].try_into().unwrap())
    }

    /// The record's `type`: the server's word for the file, "for kernel
    /// use" (stat(5)) — the kernel's own devices say zero.
    pub(crate) fn type_(&self) -> u16 {
        u16_at(&self.stat, TYPE)
    }

    /// The record's `dev`: the device the file lives on.
    pub(crate) fn dev(&self) -> u32 {
        self.u32_at(DEV)
    }

    /// The record's qid as (type, version, path).
    pub(crate) fn qid(&self) -> (u8, u32, u64) {
        (self.stat[QID_TYPE], self.u32_at(QID_VERS), self.u64_at(QID_PATH))
    }

    /// The record's mode word, the flags above the permission bits included.
    pub(crate) fn mode(&self) -> u32 {
        self.u32_at(MODE)
    }

    /// The record's `length`: the file's size in bytes.
    pub(crate) fn length(&self) -> u64 {
        self.u64_at(LENGTH)
    }

    /// The record's `atime`, in seconds since the epoch.
    pub(crate) fn atime(&self) -> u32 {
        self.u32_at(ATIME)
    }

    /// The record's `mtime`, in seconds since the epoch.
    pub(crate) fn mtime(&self) -> u32 {
        self.u32_at(MTIME)
    }

    /// The record's owner.
    pub(crate) fn uid(&self) -> &OsStr {
        self.uid.as_os_str()
    }

    /// The record's group.
    pub(crate) fn gid(&self) -> &OsStr {
        self.gid.as_os_str()
    }

    /// The record's last writer, which a server without one leaves its uid.
    pub(crate) fn muid(&self) -> &OsStr {
        self.muid.as_os_str()
    }

    pub fn size(&self) -> u64 {
        self.length()
    }

    pub fn perm(&self) -> FilePermissions {
        FilePermissions { mode: self.u32_at(MODE) }
    }

    pub fn file_type(&self) -> FileType {
        FileType { mode: self.u32_at(MODE) }
    }

    /// The time the record gives in its field `at`: stat(5)'s times are
    /// seconds since the epoch — a file server counts the guest's clock,
    /// and the kernel's devices say zero of both.
    fn time(&self, at: usize) -> io::Result<SystemTime> {
        // The time backend's own arithmetic, the epoch and the seconds since it.
        UNIX_EPOCH
            .checked_add_duration(&Duration::from_secs(self.u32_at(at) as u64))
            .ok_or_else(|| io::const_error!(io::ErrorKind::InvalidData, "a file time past the clock's range"))
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        self.time(MTIME)
    }

    pub fn accessed(&self) -> io::Result<SystemTime> {
        self.time(ATIME)
    }

    /// stat(5) has no creation time.
    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }
}

/// A mode word for `Debug`: its flags named, then the permission bits.
struct Mode(u32);

impl fmt::Debug for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for name in [(DMDIR, "DMDIR"), (DMAPPEND, "DMAPPEND"), (DMEXCL, "DMEXCL")] {
            if self.0 & name.0 != 0 {
                f.write_str(name.1)?;
                f.write_str("|")?;
            }
        }
        write!(f, "0o{:o}", self.0 & 0o777)
    }
}

/// A file's kind, off its mode word.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    mode: u32,
}

impl FileType {
    pub fn is_dir(&self) -> bool {
        self.mode & DMDIR != 0
    }

    /// Plan 9 has one other kind of entry, the file.
    pub fn is_file(&self) -> bool {
        self.mode & DMDIR == 0
    }

    /// Plan 9 has no symbolic links.
    pub fn is_symlink(&self) -> bool {
        false
    }
}

impl fmt::Debug for FileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileType").field("mode", &Mode(self.mode)).finish()
    }
}

/// A file's mode word: the permission bits `readonly()` reads, and the
/// rest as the file server set them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FilePermissions {
    mode: u32,
}

impl FilePermissions {
    /// Nobody may write it.
    pub fn readonly(&self) -> bool {
        self.mode & DMWRITE == 0
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.mode &= !0o222;
        } else {
            self.mode |= 0o222;
        }
    }

    /// The whole mode word, as stat(5) gives it: the permission bits and
    /// the flags above them (`std::os::r9::fs::PermissionsExt`).
    pub fn mode(&self) -> u32 {
        self.mode
    }
}

impl FromInner<u32> for FilePermissions {
    fn from_inner(mode: u32) -> FilePermissions {
        FilePermissions { mode }
    }
}

/// The access and modification times a `wstat(2)` sets; one not given is
/// sent as ~0, "don't touch".  stat(5)'s times are whole seconds since the
/// epoch in a u32 whose ~0 means "don't touch", so a time is truncated to
/// its second, and one before the epoch or past 0xfffffffe seconds is
/// refused before anything is sent.  A server may refuse an atime change
/// (stat(5) names only the mtime as changeable); that refusal is the answer.
#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {
    accessed: Option<SystemTime>,
    modified: Option<SystemTime>,
}

impl FileTimes {
    pub fn set_accessed(&mut self, t: SystemTime) {
        self.accessed = Some(t);
    }

    pub fn set_modified(&mut self, t: SystemTime) {
        self.modified = Some(t);
    }

    fn record(&self) -> io::Result<Vec<u8>> {
        let record = nulldir::Nulldir {
            atime: plan9_time(self.accessed)?,
            mtime: plan9_time(self.modified)?,
            ..Default::default()
        };
        Ok(record.record().expect("an empty name fits a record"))
    }
}

/// `t` as stat(5)'s seconds, or the refusal of a time it cannot hold.
fn plan9_time(t: Option<SystemTime>) -> io::Result<Option<u32>> {
    let Some(t) = t else { return Ok(None) };
    t.sub_time(&UNIX_EPOCH)
        .ok()
        .and_then(|since| u32::try_from(since.as_secs()).ok())
        .filter(|&seconds| seconds != u32::MAX)
        .map(Some)
        .ok_or(io::const_error!(
            io::ErrorKind::InvalidInput,
            "a file time before the epoch or past a Plan 9 file time's range"
        ))
}

/// One flag of an `OpenOptions`'s mode word, set or cleared.
fn set_bit(word: &mut usize, bit: usize, yes: bool) {
    if yes {
        *word |= bit;
    } else {
        *word &= !bit;
    }
}

impl fmt::Debug for FilePermissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilePermissions").field("mode", &Mode(self.mode)).finish()
    }
}

/// A directory being read: its descriptor, where the next read starts, and
/// what the last read returned that is not decoded yet.
pub struct ReadDir {
    fd: usize,
    at: u64,
    /// The directory's own name: each entry's path is under it.
    root: PathBuf,
    buf: Box<[u8]>,
    pos: usize,
    end: usize,
    /// Set once a read or a decode failed: the error is yielded once, and
    /// the iterator ends.
    done: bool,
}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // This will only be called from std::fs::ReadDir, which will add a "ReadDir()" frame.
        // Thus the result is e g 'ReadDir("/tmp")'
        fmt::Debug::fmt(&*self.root, f)
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<io::Result<DirEntry>> {
        if self.done {
            return None;
        }
        loop {
            if self.pos == self.end {
                // A directory read from `at`: its records whole, and 0 the end.
                match cvt(raw::pread(self.fd, &mut self.buf, self.at as usize)) {
                    Ok(0) => return None,
                    Ok(n) => {
                        self.pos = 0;
                        self.end = n;
                    }
                    Err(err) => {
                        self.done = true;
                        return Some(Err(err));
                    }
                }
            }
            match record(&self.buf[self.pos..self.end]) {
                // The directory's own entry, and its parent's, are not entries.
                Ok(record) if record.name == &b"."[..] || record.name == &b".."[..] => {
                    self.pos += record.whole;
                    self.at += record.whole as u64;
                }
                Ok(record) => {
                    // The record the listing already holds is the entry's
                    // metadata: its owners are read from it, no second stat.
                    let stat = match FileAttr::of(&self.buf[self.pos..self.end]) {
                        Ok(stat) => stat,
                        Err(err) => {
                            self.done = true;
                            return Some(Err(err));
                        }
                    };
                    let path = self.root.join(os_string(record.name));
                    self.pos += record.whole;
                    self.at += record.whole as u64;
                    return Some(Ok(DirEntry { path, stat }));
                }
                Err(err) => {
                    self.done = true;
                    return Some(Err(err));
                }
            }
        }
    }
}

impl Drop for ReadDir {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

/// One entry of a directory, as its own record told it.
pub struct DirEntry {
    path: PathBuf,
    stat: FileAttr,
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn file_name(&self) -> OsString {
        self.path.file_name().unwrap_or_default().to_os_string()
    }

    /// The entry's record, read with the directory: no second call, its
    /// owners among what it holds.
    pub fn metadata(&self) -> io::Result<FileAttr> {
        Ok(self.stat.clone())
    }

    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(self.stat.file_type())
    }
}

#[derive(Clone, Debug)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
    /// The permission bits a name made here takes (a unix `OpenOptions`'s
    /// `mode`, 0o666 as there).
    perm: u32,
    /// `open(2)`'s bits beyond the access mode, as
    /// `std::os::r9::fs::OpenOptionsExt` sets them: `OCEXEC` and
    /// `ORCLOSE`.
    extra: usize,
}

impl OpenOptions {
    pub fn new() -> OpenOptions {
        OpenOptions {
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
            perm: 0o666,
            extra: 0,
        }
    }

    pub fn read(&mut self, read: bool) {
        self.read = read;
    }

    pub fn write(&mut self, write: bool) {
        self.write = write;
    }

    pub fn append(&mut self, append: bool) {
        self.append = append;
    }

    pub fn truncate(&mut self, truncate: bool) {
        self.truncate = truncate;
    }

    pub fn create(&mut self, create: bool) {
        self.create = create;
    }

    pub fn create_new(&mut self, create_new: bool) {
        self.create_new = create_new;
    }

    /// The permission bits a name made by this open takes.
    pub fn mode(&mut self, perm: u32) {
        self.perm = perm;
    }

    /// `OCEXEC`: the descriptor leaves the table at `exec(2)`.
    pub fn close_on_exec(&mut self, yes: bool) {
        set_bit(&mut self.extra, raw::OCEXEC, yes);
    }

    /// `ORCLOSE`: the name goes with the open's last reference.
    pub fn remove_on_close(&mut self, yes: bool) {
        set_bit(&mut self.extra, raw::ORCLOSE, yes);
    }

    /// The open's access mode, after the two checks every platform's
    /// `OpenOptions` makes of its flags: an access mode must be asked for,
    /// and a create or a truncate needs one that can write.
    fn access(&self) -> io::Result<usize> {
        const NO_ACCESS: io::Error = io::const_error!(
            io::ErrorKind::InvalidInput,
            "must specify at least one of read, write, or append access"
        );
        const CANNOT_WRITE: io::Error = io::const_error!(
            io::ErrorKind::InvalidInput,
            "creating or truncating a file requires write or append access"
        );
        match (self.read, self.write, self.append) {
            (true, false, false) => Ok(raw::OREAD),
            (false, true, false) => Ok(raw::OWRITE),
            (true, true, false) => Ok(raw::ORDWR),
            (false, _, true) => Ok(raw::OWRITE),
            (true, _, true) => Ok(raw::ORDWR),
            (false, false, false) => {
                Err(if self.create || self.create_new || self.truncate { CANNOT_WRITE } else { NO_ACCESS })
            }
        }
    }

    fn check_creation(&self) -> io::Result<()> {
        const CANNOT_WRITE: io::Error = io::const_error!(
            io::ErrorKind::InvalidInput,
            "creating or truncating a file requires write or append access"
        );
        match (self.write, self.append) {
            (true, false) => {}
            (false, false) if self.truncate || self.create || self.create_new => return Err(CANNOT_WRITE),
            (_, true) if self.truncate && !self.create_new => return Err(CANNOT_WRITE),
            _ => {}
        }
        Ok(())
    }
}

/// An open file: its descriptor, and whether its writes append.
pub struct File {
    fd: usize,
    /// `OpenOptions::append`: r9 has no append open mode, so the handle
    /// seeks to the end before each of its writes — and so needs a file
    /// that can be seeked.
    append: bool,
}

impl File {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<File> {
        let mode = opts.access()? | opts.extra;
        opts.check_creation()?;
        named(path, &|name| {
            let fd = if opts.create_new {
                cvt(raw::create(name, mode | raw::OEXCL, opts.perm as usize))?
            } else if opts.truncate && !opts.create {
                cvt(raw::open(name, mode | raw::OTRUNC))?
            } else if opts.truncate {
                // The kernel's create: a name that is there is opened emptied, one that is not is made.
                cvt(raw::create(name, mode, opts.perm as usize))?
            } else if !opts.create {
                cvt(raw::open(name, mode))?
            } else {
                // Made if absent, opened as it is if there: a plain open first.
                match cvt(raw::open(name, mode)) {
                    Ok(fd) => fd,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        cvt(raw::create(name, mode, opts.perm as usize))?
                    }
                    Err(err) => return Err(err),
                }
            };
            Ok(File { fd, append: opts.append })
        })
    }

    pub fn file_attr(&self) -> io::Result<FileAttr> {
        let mut buf = [0u8; STAT_MAX];
        let n = cvt(raw::fstat(self.fd, &mut buf))?;
        FileAttr::of(&buf[..n])
    }

    /// Plan 9 has no sync: a write has not returned before the file server
    /// answered it.
    pub fn fsync(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn datasync(&self) -> io::Result<()> {
        Ok(())
    }

    // Plan 9 has no file locks.
    pub fn lock(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(unsupported_err()))
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(unsupported_err()))
    }

    pub fn unlock(&self) -> io::Result<()> {
        unsupported()
    }

    /// OTRUNC is an open's bit: an open descriptor cannot be truncated.
    pub fn truncate(&self, _size: u64) -> io::Result<()> {
        unsupported()
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(raw::pread(self.fd, buf, raw::STREAM))
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        crate::io::default_read_vectored(|b| self.read(b), bufs)
    }

    #[inline]
    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_>) -> io::Result<()> {
        crate::io::default_read_buf(|b| self.read(b), cursor)
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        if self.append {
            self.seek(SeekFrom::End(0))?;
        }
        cvt(raw::pwrite(self.fd, buf, raw::STREAM))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        crate::io::default_write_vectored(|b| self.write(b), bufs)
    }

    #[inline]
    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let (off, base) = match pos {
            SeekFrom::Start(n) => {
                let off = i64::try_from(n).map_err(|_| {
                    io::const_error!(io::ErrorKind::InvalidInput, "cannot cast `u64` offset to `i64`")
                })?;
                (off, 0)
            }
            SeekFrom::End(n) => (n, 2),
            SeekFrom::Current(n) => (n, 1),
        };
        let mut at = 0u64;
        cvt(raw::seek(&mut at, self.fd, off, base))?;
        Ok(at)
    }

    pub fn size(&self) -> Option<io::Result<u64>> {
        Some(self.file_attr().map(|m| m.size()))
    }

    pub fn tell(&self) -> io::Result<u64> {
        self.seek(SeekFrom::Current(0))
    }

    /// `dup(2)`: another descriptor for the same open file, its offset as
    /// it stood at the dup — on r9 a channel is a value (`port/src/dat.rs`,
    /// `Chan::dup`), so the two offsets part after it, where Plan 9 would
    /// keep the one.
    pub fn duplicate(&self) -> io::Result<File> {
        cvt(raw::dup(self.fd, -1)).map(|fd| File { fd, append: self.append })
    }

    /// The mode word of this file's record, changed through `fwstat(2)`.
    pub fn set_permissions(&self, perm: FilePermissions) -> io::Result<()> {
        let mut buf = [0u8; STAT_MAX];
        let n = cvt(raw::fstat(self.fd, &mut buf))?;
        let edited = mode_record(&buf[..n], perm)?;
        cvt(raw::fwstat(self.fd, &edited)).map(|_| ())
    }

    /// The times of this file's record, changed through `fwstat(2)`.
    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        let edited = times.record()?;
        cvt(raw::fwstat(self.fd, &edited)).map(|_| ())
    }

    /// The descriptor itself: `IsTerminal` asks `fd2path(2)` its name.
    pub(crate) fn descriptor(&self) -> usize {
        self.fd
    }
}

/// Whether descriptor `fd` is the console file, by its stat: the devcons
/// device's cons qid.  The kernel preopens fd 0/1/2 as devcons chans with
/// no path, so `fd2path(2)` cannot name them — their stat can.
pub(crate) fn console_descriptor(fd: usize) -> bool {
    let mut buf = [0u8; STAT_MAX];
    let Ok(n) = cvt(raw::fstat(fd, &mut buf)) else { return false };
    let Ok(attr) = FileAttr::of(&buf[..n]) else { return false };
    attr.dev() == DEV_CONS && attr.qid().2 == QID_CONS
}

/// `#c`'s device index (`port/src/dat.rs`).
const DEV_CONS: u32 = 1;
/// The console file's qid path (`port/src/devcons.rs`).
const QID_CONS: u64 = 1;

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File").field("fd", &self.fd).finish()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

// The descriptor as `std::os::fd` has it.  A `File` keeps its
// descriptor as a number and closes it itself; the floor is what adopts the
// number into an `OwnedFd` and what lends it as a `BorrowedFd`.
impl AsFd for File {
    #[inline]
    fn as_fd(&self) -> BorrowedFd<'_> {
        rt::borrowed(self, self.fd)
    }
}

impl AsRawFd for File {
    #[inline]
    fn as_raw_fd(&self) -> RawFd {
        self.fd as RawFd
    }
}

impl IntoInner<OwnedFd> for File {
    /// The descriptor's ownership leaves with this file: the file is not
    /// dropped, so nothing closes the descriptor twice.
    fn into_inner(self) -> OwnedFd {
        let fd = self.fd;
        core::mem::forget(self);
        rt::adopt(fd)
    }
}

impl FromInner<OwnedFd> for File {
    /// A file over a descriptor somebody adopted: not an append handle.  The
    /// `OwnedFd` is spent, its close moving to the file.
    fn from_inner(owned: OwnedFd) -> File {
        File { fd: owned.into_raw_fd() as usize, append: false }
    }
}

/// A directory made by `create(2)`, DMDIR in the permission word.  Asked
/// for exclusively: `create(2)` alone opens a directory that exists, where
/// a `mkdir` refuses it.
#[derive(Debug)]
pub struct DirBuilder {
    mode: u32,
}

impl Default for DirBuilder {
    fn default() -> DirBuilder {
        DirBuilder::new()
    }
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder { mode: 0o755 }
    }

    /// The permission word `create(2)` is given with DMDIR
    /// (`std::os::r9::fs::DirBuilderExt`); the server masks it by the
    /// parent's, as the donor's `mkdir -m` relies on.
    pub fn set_mode(&mut self, mode: u32) {
        self.mode = mode;
    }

    /// `create(2)` also opens the new directory. Close its descriptor here
    /// so creating a deep tree cannot exhaust the descriptor table.
    pub fn mkdir(&self, p: &Path) -> io::Result<()> {
        let perm = raw::DMDIR | self.mode as usize;
        named(p, &|name| {
            cvt(raw::create(name, raw::OREAD | raw::OEXCL, perm)).map(|fd| {
                raw::close(fd);
            })
        })
    }
}

/// The directory `p` opened for reading, after a look that it is one: a
/// file's bytes would otherwise be taken for records.
pub fn readdir(p: &Path) -> io::Result<ReadDir> {
    let fd = named(p, &|name| cvt(raw::open(name, raw::OREAD)))?;
    let mut buf = [0u8; STAT_MAX];
    let n = match cvt(raw::fstat(fd, &mut buf)) {
        Ok(n) => n,
        Err(err) => {
            raw::close(fd);
            return Err(err);
        }
    };
    let is_dir = match FileAttr::of(&buf[..n]) {
        Ok(attr) => attr.file_type().is_dir(),
        Err(err) => {
            raw::close(fd);
            return Err(err);
        }
    };
    if !is_dir {
        raw::close(fd);
        return Err(io::const_error!(io::ErrorKind::NotADirectory, "not a directory"));
    }
    Ok(ReadDir {
        fd,
        at: 0,
        root: p.to_path_buf(),
        buf: vec![0u8; DIR_READ].into_boxed_slice(),
        pos: 0,
        end: 0,
        done: false,
    })
}

/// The nulldir record that sets `perm`'s mode word on the file `current`
/// describes, DMDIR kept as the file has it: no wstat may change it.
fn mode_record(current: &[u8], perm: FilePermissions) -> io::Result<Vec<u8>> {
    let fixed = record(current)?.fixed;
    let was = u32::from_le_bytes(fixed[MODE..MODE + 4].try_into().unwrap());
    let mode = (perm.mode & !DMDIR) | (was & DMDIR);
    Ok(nulldir::Nulldir { mode: Some(mode), ..Default::default() }
        .record()
        .expect("an empty name fits a record"))
}

/// `remove(2)`: a file.
pub fn unlink(p: &Path) -> io::Result<()> {
    remove(p)
}

/// `remove(2)`: a directory, which must be empty — the file server says so
/// if it is not.
pub fn rmdir(p: &Path) -> io::Result<()> {
    remove(p)
}

fn remove(p: &Path) -> io::Result<()> {
    named(p, &|name| cvt(raw::remove(name)).map(|_| ()))
}

/// A rename is `wstat(2)` of a nulldir record with the new name in its
/// name slot, as the donor's `mv` sends it.  r9's kernel forwards `wstat`
/// to mounted 9P servers; every other device refuses it, and that refusal
/// is the answer, of kind `Unsupported`.  A name already taken in the
/// directory is the server's refusal too: Plan 9 renames onto no file.
pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    let Some(last) = new.file_name() else {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "cannot rename to a path without a last element"
        ));
    };
    let last = last.as_encoded_bytes();
    let edited = nulldir::Nulldir { name: last, ..Default::default() }
        .record()
        .ok_or(io::const_error!(io::ErrorKind::InvalidInput, "the new name is too long"))?;
    named(old, &|old| cvt(raw::wstat(old, &edited)).map(|_| ()))
}

/// The mode word of `p`'s record, changed through `wstat(2)`.
pub fn set_perm(p: &Path, perm: FilePermissions) -> io::Result<()> {
    named(p, &|name| {
        let mut buf = [0u8; STAT_MAX];
        let n = cvt(raw::stat(name, &mut buf))?;
        let edited = mode_record(&buf[..n], perm)?;
        cvt(raw::wstat(name, &edited)).map(|_| ())
    })
}

/// The times of `p`'s record, changed through `wstat(2)`.
pub fn set_times(p: &Path, times: FileTimes) -> io::Result<()> {
    let edited = times.record()?;
    named(p, &|name| cvt(raw::wstat(name, &edited)).map(|_| ()))
}

/// Plan 9 has no symbolic links: the file itself.
pub fn set_times_nofollow(p: &Path, times: FileTimes) -> io::Result<()> {
    set_times(p, times)
}

pub fn stat(p: &Path) -> io::Result<FileAttr> {
    named(p, &|name| {
        let mut buf = [0u8; STAT_MAX];
        let n = cvt(raw::stat(name, &mut buf))?;
        FileAttr::of(&buf[..n])
    })
}

/// Plan 9 has no symbolic links: every stat is of the file itself.
pub fn lstat(p: &Path) -> io::Result<FileAttr> {
    stat(p)
}

/// The name the kernel opened, by `fd2path(2)` — after the unions and the
/// mounts — with its `..` resolved where that is the same file.  The name
/// is opened for reading to be asked, so one that will not open for
/// reading cannot be canonicalized.
pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    let fd = named(p, &|name| cvt(raw::open(name, raw::OREAD)))?;
    let name = fd2path(fd);
    raw::close(fd);
    name.map(resolved)
}

/// The contents copied, and the permission bits with them as Plan 9's `cp`
/// carries them: in the `create`.  A destination made here takes them
/// exactly; one that was there keeps its own unless `wstat(2)` takes these
/// — and r9's kernel refuses it for every device today, which is no
/// failure of the copy (`cp` goes on past the same refusal).
pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut reader = crate::fs::File::open(from)?;
    let meta = reader.metadata()?;
    if !meta.is_file() {
        return Err(NOT_FILE_ERROR);
    }
    let perm = meta.as_inner().perm().mode & 0o777;
    let opts = OpenOptions { write: true, create: true, truncate: true, perm, ..OpenOptions::new() };
    let mut writer = crate::fs::File::from_inner(File::open(to, &opts)?);
    let copied = io::copy(&mut reader, &mut writer)?;
    match writer.set_permissions(meta.permissions()) {
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {}
        other => other?,
    }
    Ok(copied)
}
