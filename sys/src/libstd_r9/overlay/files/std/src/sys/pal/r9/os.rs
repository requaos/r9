//! The `std::sys::pal::os` items for r9 — and, since plan 09-13, the exit's
//! first half: the family's threads end with the program, and where the
//! kernel's note cannot end one, the program's descriptors go anyway.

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
/// The family's threads end with it first (plan 09-13): [`end`].  A thread
/// the kernel's note cannot end is left, and the program's descriptors are
/// closed anyway: [`release`].
pub fn exit(code: i32) -> ! {
    if end() {
        release();
    }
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

/// `exits(2)` with the caller's message as the process's status (plan
/// 11-01): `exit`'s first half — the family's threads end, the program's
/// descriptors close — and then the message, with no code spelled into it.
/// What a tool whose status is its own words (the donor's `exits`) calls;
/// it flushes no std buffer, and cannot: `cleanup()` is empty and the
/// streams are line-buffered, so the caller flushes first.
pub fn exit_with_message(message: &[u8]) -> ! {
    if end() {
        release();
    }
    raw::exits(message)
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

/// The kernel's descriptor table, as `sys::process::r9` closes at an exec
/// (`x86_64/src/proc.rs`: `MAX_FDS`).
const MAX_FDS: usize = 32;

/// "/proc/", ten digits, the longest of `/status`, and the NUL.
const PROC_NAME: usize = 6 + 10 + 7 + 1;

/// End the family's threads, as a process's exit ends its threads on every
/// platform: the note `kill` to each thread other than the caller, then a
/// bounded wait until they are gone.  The note is the kernel's own way,
/// and cannot be caught (proc(3)); whether a thread is gone is asked of
/// the kernel, by its status.  Nothing here allocates and no lock of
/// `std`'s is taken — an abort may come from under the allocator's.  A
/// family with no thread is through with no syscall: the count says so.
/// Whether a thread is left.
pub(super) fn end() -> bool {
    family_pid().is_some_and(end_from)
}

/// The exit's first half for an abort: the family's threads are ended
/// unless the CALLER is one of them.  A thread's panic ends that thread
/// alone — the profile aborts, and on r9 a thread is a process — and its
/// joiner is answered `Err`, a panicked thread's answer on every platform.
/// The main thread's abort is the family's.
pub(super) fn end_unless_thread() -> bool {
    match family_pid() {
        Some(me) if !family::holds(me) => end_from(me),
        _ => false,
    }
}

/// This process's pid, when the family has a thread to name it among.
fn family_pid() -> Option<u32> {
    family::any().then(getpid)
}

/// Whether a thread is left after the wait — or only taken for.  A thread
/// is named in the table when its spawner's fork ANSWERS (a slot is
/// reserved before the fork and filled after it), and a spawner the `kill`
/// takes on that answer's return to user space never fills it: the thread
/// it forked is in the kernel, and nothing here names it.  Upstream's
/// `sync` leaves one so — a receiver whose sender went with its own
/// spawner, parked for good, the exit's note never posted to it — and it
/// holds the table as any thread does.  So the question is the table's —
/// is any slot still taken — and not what can be named.  A thread the
/// kernel ended keeps its slot too (it runs no last step): that is no
/// thread left, and it costs the exit its closes of descriptors nobody
/// holds.
fn end_from(me: u32) -> bool {
    family::others(me, &mut |pid| post_kill(pid));
    let start = Instant::now();
    loop {
        let mut live = false;
        family::others(me, &mut |pid| live |= thread_live(pid));
        if !live || start.elapsed() >= END_LIMIT {
            return family::any();
        }
        raw::sleep(1);
    }
}

/// Close the program's descriptors — what a process's exit does with them
/// on every platform, and what the kernel's exit does here for a process
/// that is the last of its family to leave.  A thread left behind keeps
/// the family's one descriptor table, and with it the pipes a parent reads
/// this program's output through: libtest's harness, reading a test that
/// passed, never saw their end.  So the exit closes them itself, and a
/// thread that is left holds no descriptor of the program's.  The streams
/// go too, after what was written to them (the caller flushed); a refusal
/// — a descriptor not open — is not this exit's to report.
pub(super) fn release() {
    for fd in 0..MAX_FDS {
        raw::close(fd);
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
