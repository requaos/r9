//! The `std::sys::pal::os` items for r9.

#![forbid(unsafe_code)]

use super::{cvt, fd2path, named, raw};
use crate::ffi::{OsStr, OsString};
use crate::marker::PhantomData;
use crate::path::{self, PathBuf};
use crate::{fmt, io};

/// The working directory's name.  Plan 9 has no syscall for it: `.` is
/// opened and `fd2path(2)` asked what it opened (the donor's `getwd` does
/// the same).
pub fn getcwd() -> io::Result<PathBuf> {
    let fd = cvt(raw::open(b".\0", raw::OREAD))?;
    let path = fd2path(fd);
    raw::close(fd);
    path.map(crate::sys::fs::resolved)
}

/// `chdir(2)`.
pub fn chdir(path: &path::Path) -> io::Result<()> {
    named(path, &|name| cvt(raw::chdir(name)).map(|_| ()))
}

pub struct SplitPaths<'a>(!, PhantomData<&'a ()>);

pub fn split_paths(_unparsed: &OsStr) -> SplitPaths<'_> {
    panic!("unsupported")
}

impl<'a> Iterator for SplitPaths<'a> {
    type Item = PathBuf;
    fn next(&mut self) -> Option<PathBuf> {
        self.0
    }
}

#[derive(Debug)]
pub struct JoinPathsError;

pub fn join_paths<I, T>(_paths: I) -> Result<OsString, JoinPathsError>
where
    I: Iterator<Item = T>,
    T: AsRef<OsStr>,
{
    Err(JoinPathsError)
}

impl fmt::Display for JoinPathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        "not supported on this platform yet".fmt(f)
    }
}

impl crate::error::Error for JoinPathsError {}

/// The program as the exec named it: `argv[0]`, the first of the block
/// the kernel seeded (`args`).  Plan 9 keeps no link from a process to its
/// file — `/proc/<pid>/args` is this same record, space-joined, and a
/// space in a name would lose the ends — so the name is the one the
/// caller of `exec(2)` gave, relative or short as it was.
pub fn current_exe() -> io::Result<PathBuf> {
    crate::sys::args::args().next().map(PathBuf::from).ok_or_else(|| {
        io::const_error!(io::ErrorKind::Uncategorized, "the program was given no name")
    })
}

pub fn temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}

pub fn home_dir() -> Option<PathBuf> {
    None
}

/// `exit(code)`.  A Plan 9 process exits with a message, not a number, so
/// a Rust process spells its code in the message: 0 is the empty message,
/// any other code its decimal — what `rc` shows as `$status`, and what a
/// Rust parent reads back from `await(2)` (Phase 9's D-06).
pub fn exit(code: i32) -> ! {
    if code == 0 {
        raw::exits(b"")
    }
    // The decimal code, written right to left.
    let mut buf = [0u8; 16];
    let mut n = code.unsigned_abs();
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if code < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    raw::exits(&buf[i..])
}

/// The pid, from `#c/pid` (the kernel writes it there; a Plan 9 program
/// has no syscall for it).
pub fn getpid() -> u32 {
    const PATH: &[u8] = b"#c/pid\0";
    let fd = raw::open(PATH, 0);
    if fd < 0 {
        return 0;
    }
    let mut buf = [0u8; 16];
    let n = raw::pread(fd as usize, &mut buf, raw::STREAM);
    raw::close(fd as usize);
    if n <= 0 {
        return 0;
    }
    let text = core::str::from_utf8(&buf[..n as usize]).unwrap_or("");
    text.trim().parse().unwrap_or(0)
}

/// The page size: 4 KiB on r9's kernel today (a thread's stack and its
/// guard are made of them, plan 09-08).
pub fn page_size() -> usize {
    4096
}
