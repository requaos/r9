//! On r9 each thread is a process.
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
//! * RFSTACK (r9-specific) — the spawning thread's stack pages are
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
//! Join needs no syscall if the thread marked its packet `DONE`. Otherwise
//! the joiner writes `waitstop` to `#p/<pid>/ctl` and rechecks the packet
//! after exit. A panic, fault or fatal note can prevent the thread's final
//! step; the kernel still wakes the joiner, which returns `Err`.
//!
//! `std::process::exit` posts the note `kill` to each
//! thread of the family and waits, bounded, until they are gone
//! (`sys::pal::r9::family`, `os::end`).  A thread that outlives it is one
//! the kernel's note does not reach where it waits: parked in
//! `rendezvous(2)` — on a mutex, a channel's receive, a condvar.  The exit
//! closes the program's descriptors itself then (`os::release`): the
//! thread holds no pipe of the program's, and a parent reading its output
//! sees the end.  A child waiter is not one: its `await(2)` ends
//! "interrupted" on a note, and the `kill` is delivered at that return.
//!
//! What this backend does not do:
//!
//! * run a dead thread's destructors.  A thread that ends without its
//!   last step — by a panic, a fault or a note — takes none of its
//!   thread-locals' with it, and its closure is leaked; a thread killed
//!   while it holds the allocator's lock leaves the family's heap locked —
//!   nothing under that lock can fault but a stack's guard;
//! * end a `thread::scope` round such a thread: the scope counts the
//!   packets not yet closed, and only the thread's last step closes its
//!   own;
//! * name a thread to the kernel: the child has the spawning process's
//!   name, which the kernel's own lines carry.
//!
//! `available_parallelism` counts the lines of `#c/sysstat`: one line
//! of ten numbers per processor (cons(3)).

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
    // The kernel's sleep takes a signed 32-bit int of milliseconds (<= 0 yields);
    // cap each piece at i32::MAX and round sub-millisecond remainders up.
    let mut ms = dur.as_millis() + u128::from(dur.subsec_nanos() % 1_000_000 != 0);
    while ms > 0 {
        let piece = ms.min(i32::MAX as u128) as u32;
        rt::sleep_ms(piece);
        ms -= piece as u128;
    }
}
