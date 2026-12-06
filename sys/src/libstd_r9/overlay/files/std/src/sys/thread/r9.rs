//! Threads for r9 (plan 09-08, Phase 9's D-03): a thread is a process.
//!
//! `std::thread::spawn` makes one by `rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)`:
//!
//! * RFPROC — a new process; the call returns 0 in it;
//! * RFMEM — the data segment and bss are the parent's pages: the heap, and
//!   every static.  So an `Arc` is one object in the whole family, the
//!   allocator's lock is one lock (it was a spin lock already), and the
//!   kernel moves every member's break together when any of them grows the
//!   heap;
//! * RFNOWAIT — no wait record is posted to the parent at exit: the join is
//!   `rt`'s own, and `await(2)` never sees a thread;
//! * RFSTACK (r9's own, plan 09-16) — the spawning thread's stack pages are
//!   the thread's, and the thread starts on the stack attached for it.  So
//!   a `thread::scope`'s thread reads and writes a local of the frame that
//!   lent it, where under RFMEM alone it had a copy made at the fork.
//!
//! The descriptor group is shared (neither RFFDG nor RFCFDG): a descriptor
//! is the family's.
//!
//! What is raw in a spawn is the `rt` floor's (`sys::pal::rt`): the stack —
//! a `memory` segment the kernel places, with a read-only guard page below
//! it —, the fork, the packet a join is made of and the handshake on it.
//! This module is the protocol's shape around it.
//!
//! What this backend does not do until the plans that follow:
//!
//! * park.  `std`'s mutexes and condition variables are single-threaded
//!   ones until plan 09-09, so threads must not contend on them — the
//!   standard output's lock among them: threads that print at once meet
//!   there;
//! * outlive a death.  A thread that panics dies alone (the profile
//!   aborts) and its joiner waits; the gate's timeout names the stage.  A
//!   thread killed while it holds the allocator's lock leaves the family's
//!   heap locked — nothing under that lock can fault but a stack's guard;
//! * name a thread to the kernel: the child has the spawning process's
//!   name, which the kernel's own lines carry.
//!
//! The processors: `available_parallelism` reads `#c/sysstat`, which is
//! Plan 9's (cons(3)) since 2026-12-04 — one line per processor, ten
//! numbers each, and nothing else — and answers the number of lines.

#![forbid(unsafe_code)]

use crate::io;
use crate::num::NonZero;
use crate::sys::pal::os;
use crate::sys::pal::rt;
use crate::sys::pal::{cvt, raw};
use crate::time::Duration;

/// The thread itself is the `rt` floor's: `Thread::new` is `unsafe` by
/// std's own signature, every backend's is.
pub use crate::sys::pal::rt::{DEFAULT_MIN_STACK_SIZE, Thread};

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    // Plan 9's `#c/sysstat` (cons(3)): one line per processor, ten numbers
    // each, and nothing else — so its lines are its processors, as the
    // donor's own `cpurc` counts them.  The whole file is read in pieces
    // (a processor's line is 121 bytes, and a machine may have more of
    // them than one buffer); the descriptor is closed on every road out.
    let fd = cvt(raw::open(b"#c/sysstat\0", raw::OREAD))?;
    let read = || -> io::Result<crate::vec::Vec<u8>> {
        let mut text = crate::vec::Vec::new();
        let mut piece = [0u8; 512];
        loop {
            let n = cvt(raw::pread(fd, &mut piece, text.len()))?;
            if n == 0 {
                return Ok(text);
            }
            text.extend_from_slice(&piece[..n]);
        }
    };
    let text = read();
    let _ = raw::close(fd);
    processors_in(&text?).ok_or(io::Error::UNKNOWN_THREAD_COUNT)
}

/// The processors `#c/sysstat` names: its lines, each ten numbers and
/// nothing else.  `None` for a text that is not that shape — no line, a
/// line that is not ten numbers, a file that does not end its last line.
pub(crate) fn processors_in(text: &[u8]) -> Option<NonZero<usize>> {
    let mut lines = 0usize;
    for line in text.strip_suffix(b"\n")?.split(|&b| b == b'\n') {
        let mut numbers = 0usize;
        for field in line.split(|&b| b == b' ').filter(|field| !field.is_empty()) {
            if !field.iter().all(u8::is_ascii_digit) {
                return None;
            }
            numbers += 1;
        }
        if numbers != 10 {
            return None;
        }
        lines += 1;
    }
    NonZero::new(lines)
}

pub fn current_os_id() -> Option<u64> {
    Some(os::getpid() as u64)
}

pub fn yield_now() {
    // `rt` reaches `raw` for the syscall: both are floors.
    rt::yield_now()
}

pub fn sleep(dur: Duration) {
    // The kernel's sleep takes an int of milliseconds: a longer wait is
    // pieces of it.
    let mut ms = dur.as_millis();
    while ms > 0 {
        let piece = ms.min(u32::MAX as u128) as u32;
        rt::sleep_ms(piece);
        ms -= piece as u128;
    }
}
