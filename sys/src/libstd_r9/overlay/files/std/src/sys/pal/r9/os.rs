//! `std::sys::pal::os` for r9. Exit ends the family's threads and releases
//! shared descriptors even when a thread cannot be interrupted.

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
/// Rust parent reads back from `await(2)`.
///
/// [`end`] first stops the family's threads. A thread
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

/// Run exit cleanup, then pass the caller's status directly to `exits(2)`
/// without encoding a numeric code. The caller must flush line-buffered
/// streams first: `cleanup()` is empty.
pub fn exit_with_message(message: &[u8]) -> ! {
    if end() {
        release();
    }
    raw::exits(message)
}

// `family` tracks pids; this module handles the kernel calls to end them.

/// How long the exit waits for a killed thread to be gone.  A thread that
/// takes a `kill` ends at its next return to user space or its next wake —
/// milliseconds, under TCG too — so one still there after this stands in a
/// wait the kernel's note does not end: a park, `rendezvous(2)` (the donor's
/// `postnote` pulls the sleeper out; the kernel looks for no note there).
/// It is left, and the exit goes on.  A child waiter of a live child is not
/// one: a note interrupts `await(2)` and the `kill` is delivered on return.
const END_LIMIT: Duration = Duration::from_millis(250);

/// The kernel's descriptor-table hard limit (`port/src/fdgrp.rs`:
/// `FD_LIMIT`), the sweeps' bound when `#d` cannot be read.
const MAX_FDS: usize = 4096;

/// The size of the `#d` read buffer, and the longest `#d` record kept.
const DUP_BUF: usize = 1024;
const DUP_RECORD: usize = 128;

/// One past the highest open descriptor, from the kernel's `#d` listing
/// (each record's qid path is `2*fd+1` or `2*fd+2`, devdup's scheme); the
/// table's limit when the listing cannot be read.  The table grows to
/// what a process opens, so a sweep to its limit would be thousands of
/// closes of nothing.  Stack only, and only the floor's calls: a child
/// between its fork and its exec runs this.
pub(crate) fn fd_end() -> usize {
    let dir = raw::open(b"#d\0", raw::OREAD);
    if dir < 0 {
        return MAX_FDS;
    }
    let dir = dir as usize;
    let (mut buf, mut record) = ([0u8; DUP_BUF], [0u8; DUP_RECORD]);
    let (mut at, mut have, mut end) = (0, 0, dir + 1);
    // devdup slices its listing at any byte, so records are put back
    // together across reads.
    let whole = loop {
        let n = raw::pread(dir, &mut buf, at);
        if n <= 0 {
            break n == 0 && have == 0;
        }
        at += n as usize;
        let mut torn = false;
        for &b in &buf[..n as usize] {
            record[have] = b;
            have += 1;
            if have < 2 {
                continue;
            }
            let size = 2 + u16::from_le_bytes([record[0], record[1]]) as usize;
            if size > DUP_RECORD || size < 21 {
                torn = true;
                break;
            }
            if have == size {
                let mut path = [0u8; 8];
                path.copy_from_slice(&record[13..21]);
                let fd = (u64::from_le_bytes(path).saturating_sub(1) / 2) as usize;
                end = end.max(fd + 1);
                have = 0;
            }
        }
        if torn {
            break false;
        }
    };
    raw::close(dir);
    if whole { end.min(MAX_FDS) } else { MAX_FDS }
}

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
    for fd in 0..fd_end() {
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

/// `waitstop` on the process `pid` (proc(3)): the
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
        // Read errstr once before close so ERRSTR(41)'s swap preserves the error.
        let written = cvt(raw::pwrite(fd, b"waitstop", raw::STREAM));
        let _ = raw::close(fd);
        match written {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            other => return other.map(drop),
        }
    }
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

/// Base page size for thread stacks and guard pages.
pub fn page_size() -> usize {
    4096
}
