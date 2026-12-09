//! The `std::sys::pal::os` items for r9 — and, since plan 09-13, the exit's
//! first half: the family's threads end with the program.

#![forbid(unsafe_code)]

use super::family;
use super::{cvt, fd2path, named, raw};
use crate::ffi::{OsStr, OsString};
use crate::marker::PhantomData;
use crate::path::{self, PathBuf};
use crate::time::{Duration, Instant};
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
///
/// The family's threads end with it first (plan 09-13): [`end`].
pub fn exit(code: i32) -> ! {
    end();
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

// The exit's first half (plan 09-13, STD-07): the family's threads.  The
// pids are `family`'s; what is asked of the kernel about one is here.

/// How long the exit waits for a killed thread to be gone.  A thread that
/// takes a `kill` ends at its next return to user space or its next wake —
/// milliseconds, under TCG too — so one still there after this stands in a
/// wait the kernel's note does not end: a park, `rendezvous(2)` (the donor's
/// `postnote` pulls the sleeper out; the kernel looks for no note there).
/// It is left, and the exit goes on.  A child waiter of a live child is not
/// one: `await(2)` ends "interrupted" on a note since the plan's kernel
/// fix, and the `kill` is delivered at that return.
const END_LIMIT: Duration = Duration::from_millis(250);

/// "/proc/", ten digits, the longest of `/status`, and the NUL.
const PROC_NAME: usize = 6 + 10 + 7 + 1;

/// End the family's threads, as a process's exit ends its threads on every
/// platform: the note `kill` to each thread other than the caller, then a
/// bounded wait until they are gone.  The note is the kernel's own way,
/// and cannot be caught (proc(3)); whether a thread is gone is asked of
/// the kernel, by its status.  Nothing here allocates and no lock of
/// `std`'s is taken — an abort may come from under the allocator's.  A
/// family with no thread is through with no syscall: the count says so.
pub(super) fn end() {
    if let Some(me) = family_pid() {
        end_from(me);
    }
}

/// The exit's first half for an abort: the family's threads are ended
/// unless the CALLER is one of them.  A thread's panic ends that thread
/// alone — the profile aborts, and on r9 a thread is a process — and its
/// joiner is answered `Err`, a panicked thread's answer on every platform.
/// The main thread's abort is the family's.
pub(super) fn end_unless_thread() {
    if let Some(me) = family_pid()
        && !family::holds(me)
    {
        end_from(me);
    }
}

/// This process's pid, when the family has a thread to name it among.
fn family_pid() -> Option<u32> {
    family::any().then(getpid)
}

fn end_from(me: u32) {
    family::others(me, &mut |pid| post_kill(pid));
    let start = Instant::now();
    while start.elapsed() < END_LIMIT {
        let mut live = false;
        family::others(me, &mut |pid| live |= thread_live(pid));
        if !live {
            return;
        }
        raw::sleep(1);
    }
}

/// The note `kill` to the process `pid` — how a child is killed
/// (`sys::process`), and here a thread.  One already gone is as good as
/// ended, and a refusal is not this exit's to report.
fn post_kill(pid: u32) {
    let mut name = [0u8; PROC_NAME];
    let fd = raw::open(proc_name(pid, b"/note", &mut name), raw::OWRITE);
    if fd >= 0 {
        let _ = raw::pwrite(fd as usize, b"kill", raw::STREAM);
        let _ = raw::close(fd as usize);
    }
}

/// Is the process `pid` still in the kernel's table?  Its status is what
/// is asked: `#p`'s walk is the syntactic half, and the read finds a
/// process gone (`port/src/devproc.rs`).
pub(super) fn thread_live(pid: u32) -> bool {
    let mut name = [0u8; PROC_NAME];
    let fd = raw::open(proc_name(pid, b"/status", &mut name), raw::OREAD);
    if fd < 0 {
        return false;
    }
    let mut line = [0u8; 64];
    let n = raw::pread(fd as usize, &mut line, raw::STREAM);
    let _ = raw::close(fd as usize);
    n > 0
}

/// `waitstop` on the process `pid` (proc(3); plan 09-13's kernel half): the
/// write returns when that process has exited, however it exited — a
/// thread's join is made of it.  A note that ends the wait early is no
/// refusal: the kernel answers `interrupted`, as it does a pipe's read a
/// note ends, and the wait is taken again (the note itself is taken at the
/// return to user space, as any is).
pub(super) fn wait_for_exit(pid: u32) -> io::Result<()> {
    let mut name = [0u8; PROC_NAME];
    let name = proc_name(pid, b"/ctl", &mut name);
    loop {
        let fd = cvt(raw::open(name, raw::OWRITE))?;
        let written = raw::pwrite(fd, b"waitstop", raw::STREAM);
        // The kernel's words are read before the close can change them.
        let interrupted = written == -1 && error_holds(b"interrupted");
        let _ = raw::close(fd);
        if !interrupted {
            return cvt(written).map(drop);
        }
    }
}

/// Whether the last error holds `part`: the kernel's `errstr`, to its NUL.
fn error_holds(part: &[u8]) -> bool {
    let mut text = [0u8; raw::ERRMAX];
    raw::errstr(&mut text);
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    text[..end].windows(part.len()).any(|w| w == part)
}

/// "/proc/", the pid's digits, `file` and the NUL — the name as every
/// syscall that takes one wants it.
fn proc_name<'a>(pid: u32, file: &[u8], buf: &'a mut [u8; PROC_NAME]) -> &'a [u8] {
    buf[..6].copy_from_slice(b"/proc/");
    let mut n = 6 + decimal(pid, &mut buf[6..16]);
    buf[n..n + file.len()].copy_from_slice(file);
    n += file.len();
    buf[n] = 0;
    &buf[..=n]
}

/// `pid` in decimal into `buf`, from its start; the count of its digits.
fn decimal(mut n: u32, buf: &mut [u8]) -> usize {
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    buf[..digits.len() - i].copy_from_slice(&digits[i..]);
    digits.len() - i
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
