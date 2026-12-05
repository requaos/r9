//! The futex over the kernel's rendezvous (plan 09-09, STD-04): the parking
//! under `std`'s locks, condition variables, `Once`, the channels and the
//! thread parker — upstream's futex-shaped locks, compiled as they are
//! over this module.
//!
//! The kernel's `rendezvous(2)` is symmetric: of two callers on one tag
//! the first sleeps and the second wakes it, whatever each came for.  So a
//! tag is never a waiter's to share — two waiters on one tag would wake
//! each other and each believe it was called — and the shape is the
//! donor's own `qlock`: every waiter sleeps on a tag only it ever uses,
//! and `waiters` is the table a waker picks from, by the futex's address.
//!
//! * `futex_wait`: the waiter queues a node on the futex's address, then
//!   looks at the futex once more (changed, and nobody has picked it: it
//!   leaves at once), and parks on its own tag.
//! * `futex_wake`: the waker takes the queue's first node nobody has
//!   picked, and calls rendezvous on that waiter's tag.  The waiter is
//!   parked and wakes, or is still on its way and finds the waker asleep
//!   on the tag and wakes it: either way one wake reaches exactly the
//!   waiter that was picked, and a waker never sleeps on a tag whose
//!   waiter will not come — the node is the waiter's promise to.
//! * A timed park cannot be rendezvous, which no note interrupts: the
//!   waiter sleeps its timeout and the waker posts it a note.  The waker
//!   says so in the node before it posts and after, and a waiter that
//!   wakes by its deadline waits for the word: a note left on its way
//!   would interrupt whatever the thread did next.
//!
//! The queue (`waiters`) is plain memory under one spin lock (`Locked`).
//! Nothing under it makes a syscall or allocates — an allocation can grow
//! the heap by one, and a note that kills a thread at a syscall's return
//! would leave the lock held for good.  Only memory is touched: nodes are
//! made before the lock and given back under it, which frees and never
//! grows.
//!
//! No clock is read (plan 09-10): a timeout is one `sleep(2)` of its
//! length, so it is as long as the kernel's tick rounds it.

#![forbid(unsafe_code)]

use crate::ptr::from_ref;
use crate::sync::atomic::{Atomic, AtomicUsize, Ordering::Relaxed};
use crate::time::Duration;

use super::os;
use super::waiters::{Entry, Park, Picked, Table, Waiter};
use super::{Locked, raw};

/// An atomic for use as a futex that is at least 32-bits but may be larger
pub type Futex = Atomic<Primitive>;
/// Must be the underlying type of Futex
pub type Primitive = u32;

/// An atomic for use as a futex that is at least 8-bits but may be larger.
pub type SmallFutex = Atomic<SmallPrimitive>;
/// Must be the underlying type of SmallFutex
pub type SmallPrimitive = u32;

/// What each party of a wake leaves in the rendezvous.  Neither reads the
/// other's back — a pairing is all either needs — but the kernel's records
/// then say who came for what.
const WAITING: usize = 0;
const WOKEN: usize = 1;

/// Every waiter's tag: its own, from a counter that never repeats.  (The
/// join's tags are heap addresses, far above these.)
static NEXT_TAG: AtomicUsize = AtomicUsize::new(1);

/// The waiters of every futex, under the one lock.
static TABLE: Locked<Table> = Locked::new(Table::new());

/// Queue a waiter for `addr` and answer its tag.  The node is made here,
/// outside the lock; so is an entry the chain lacks, linked only if it
/// lacks it still — and an entry seen there a moment ago that has gone
/// since sends the waiter round again.
fn queue(addr: usize, park: Park) -> usize {
    let tag = NEXT_TAG.fetch_add(1, Relaxed);
    let mut waiter = Waiter::new(tag, park);
    loop {
        if !TABLE.lock(|table| table.has(addr)) {
            let spare = Entry::new(addr);
            drop(TABLE.lock(|table| table.queue(addr, waiter, Some(spare))));
            return tag;
        }
        match TABLE.lock(|table| table.queue(addr, waiter, None)) {
            Ok(()) => return tag,
            Err(back) => waiter = back,
        }
    }
}

/// May the waiter `tag` leave without its park?  When nobody picked it:
/// its node goes, and it may.  A picked waiter has a waker on its tag or
/// its note on the way, and keeps its appointment.
fn leave(addr: usize, tag: usize) -> bool {
    TABLE.lock(|table| match table.state(addr, tag) {
        Some((false, _)) => {
            drop(table.take(addr, tag));
            true
        }
        _ => false,
    })
}

/// Queue a waiter, take the look that must follow the queueing, and park
/// in rendezvous unless the futex changed under a waker nobody is.
fn wait_rendezvous(futex: &Atomic<u32>, expected: u32) -> bool {
    let addr = from_ref(futex).addr();
    let tag = queue(addr, Park::Rendezvous);
    if futex.load(Relaxed) != expected && leave(addr, tag) {
        return true;
    }
    let _ = raw::rendezvous(tag, WAITING);
    drop(TABLE.lock(|table| table.take(addr, tag)));
    true
}

/// `/proc/<pid>/note`, NUL-terminated, in `out`: its length.
fn note_path(pid: u32, out: &mut [u8; 32]) -> usize {
    const HEAD: &[u8] = b"/proc/";
    const TAIL: &[u8] = b"/note\0";
    out[..HEAD.len()].copy_from_slice(HEAD);
    let mut digits = [0u8; 10];
    let mut n = 0;
    let mut rest = pid;
    loop {
        digits[n] = b'0' + (rest % 10) as u8;
        n += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    let at = HEAD.len();
    for (i, digit) in digits[..n].iter().rev().enumerate() {
        out[at + i] = *digit;
    }
    let at = at + n;
    out[at..at + TAIL.len()].copy_from_slice(TAIL);
    at + TAIL.len()
}

/// The wake note to `pid`, as the donor's `postnote` writes it.  A process
/// gone answers the open with an error, which is this waker's answer too.
fn post(pid: u32) {
    let mut path = [0u8; 32];
    let n = note_path(pid, &mut path);
    let fd = raw::open(&path[..n], raw::OWRITE);
    if fd < 0 {
        return;
    }
    let _ = raw::pwrite(fd as usize, raw::WAKE_NOTE, 0);
    let _ = raw::close(fd as usize);
}

/// Wake the waiter a waker picked.
fn wake(addr: usize, picked: Picked) {
    match picked.timed {
        None => {
            let _ = raw::rendezvous(picked.tag, WOKEN);
        }
        Some(pid) => {
            post(pid);
            TABLE.lock(|table| table.posted(addr, picked.tag));
        }
    }
}

/// How a sleeper comes out of its sleep.
enum Out {
    /// Nobody picked it: the sleep's own answer stands.
    Alone,
    /// Picked, and the note is out.
    Noted,
    /// Picked, and the note is on its way.
    Posting,
}

/// Queue a waiter, take the look, sleep the timeout — and come out woken
/// only once a waker's note has reached this thread, never with one on
/// its way to wherever the thread goes next.
fn wait_note(futex: &Atomic<u32>, expected: u32, timeout: Duration) -> bool {
    let addr = from_ref(futex).addr();
    // The handler goes in before the node a waker reads the pid from.
    let _ = raw::notify();
    let tag = queue(addr, Park::Note { pid: os::getpid(), posted: false });
    if futex.load(Relaxed) != expected && leave(addr, tag) {
        return true;
    }
    // `sleep(2)` takes an int of milliseconds; a longer wait is the
    // longest it takes.
    let ms = timeout.as_millis().min(i32::MAX as u128) as u32;
    let slept = raw::sleep(ms);
    loop {
        let out = TABLE.lock(|table| match table.state(addr, tag) {
            // Nobody picked it: its node goes, and the sleep's answer stands.
            Some((false, _)) => {
                drop(table.take(addr, tag));
                Out::Alone
            }
            Some((true, true)) => {
                drop(table.take(addr, tag));
                Out::Noted
            }
            Some((true, false)) => Out::Posting,
            None => unreachable!("a waiter's node stays until the waiter takes it"),
        });
        match out {
            // 0 is the deadline; -1, a note.  With nobody picking this
            // waiter the note is not one of ours (any other ends the
            // process in the handler), and the wait answers "woken" all
            // the same.
            Out::Alone => return slept < 0,
            Out::Noted => {
                // One yield: the kernel hands a thread its notes at a
                // syscall's return, and the note was out before `posted`.
                let _ = raw::sleep(0);
                return true;
            }
            // The waker takes the lock again when its note is out: give it
            // the processor till then.
            Out::Posting => {
                let _ = raw::sleep(0);
            }
        }
    }
}

/// Waits for a `futex_wake` operation to wake us.
///
/// Returns directly if the futex doesn't hold the expected value.
///
/// Returns false on timeout, and true in all other cases.
pub fn futex_wait(futex: &Atomic<u32>, expected: u32, timeout: Option<Duration>) -> bool {
    match timeout {
        None => wait_rendezvous(futex, expected),
        Some(timeout) => wait_note(futex, expected, timeout),
    }
}

/// Wakes up one thread that's blocked on `futex_wait` on this futex.
///
/// Returns true if this actually woke up such a thread,
/// or false if no thread was waiting on this futex.
pub fn futex_wake(futex: &Atomic<u32>) -> bool {
    let addr = from_ref(futex).addr();
    match TABLE.lock(|table| table.pick(addr, usize::MAX)) {
        Some(picked) => {
            wake(addr, picked);
            true
        }
        None => false,
    }
}

/// Wakes up every thread that was waiting on `futex_wait` on this futex
/// when the call began — a waiter queued after is a later call's.
pub fn futex_wake_all(futex: &Atomic<u32>) {
    let addr = from_ref(futex).addr();
    let before = NEXT_TAG.load(Relaxed);
    while let Some(picked) = TABLE.lock(|table| table.pick(addr, before)) {
        wake(addr, picked);
    }
}
