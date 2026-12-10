//! The family's threads (plan 09-13, STD-07): the pids of the `std::thread`s
//! that live in this image, so that the image's exit can end them.
//!
//! A thread is a process (`sys::thread`), and until plan 09-13 a program's
//! exit was its main thread's alone: a thread asleep when `main` returned
//! went on sleeping — for ever, if nothing was to wake it — and it held
//! the descriptors the family shares, a pipe's end among them, so a parent
//! that read its child's output to the end waited for the thread too.
//! Every other platform's exit ends the process's threads; here they are
//! the kernel's processes, so the exit ends them itself: `os::exit` posts
//! the note `kill` to each and waits, bounded, until they are gone.  A
//! thread the note cannot end — one parked in `rendezvous(2)`, where the
//! kernel looks for no note — is left; the exit then closes the program's
//! descriptors itself (`os::release`), so the parent's read ends all the
//! same.  A thread only TAKEN FOR — its spawner killed between its fork
//! and its naming — is left the same way, and is held to as well: the exit
//! asks whether any slot is still taken, not whether it can name a thread.
//!
//! Plain memory, and nothing else — atomics under no lock — so this file is
//! compiled on the host too, by `xtask`'s test `family_threads`, the way
//! `waiters.rs` is by `futex_waiters`.  In a guest the memory is the
//! family's (`RFMEM`): every member reads the same table.  A `spawn`
//! reserves a slot BEFORE its fork — a thread the exit will have to end is
//! one it can name as soon as the fork answers — and fills in the pid
//! after; the thread leaves at its last step, and a joiner takes the leave
//! for a thread that had none.  The table orders nothing: whether a thread
//! is still there is the kernel's answer (`os::thread_live`), and a join's
//! own handshake is its packet's (`rt`).
//!
//! What the table does not hold: a thread whose fork has not answered —
//! nothing names it yet, so one forked while the family exits may escape
//! (its slot stays taken for good if the spawner is the one the exit's
//! kill takes there; the exit closes the descriptors all the same) —
//! and a process that is nobody's thread, a child a `Command` forked
//! (another image's).  A fork that stays in THIS image clears its copy
//! (`rt::fork_under`): the child's exit must not end its parent's threads.
//!
//! The cost is 8 KiB of bss, of which a program with no thread reads the
//! count's line alone: the count says whether any slot is in use.

#![forbid(unsafe_code)]

use crate::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

/// The kernel's largest process table (`MAX_PROCS` under `dev_churn`,
/// `x86_64/src/proc.rs`, which `port::MAX_WAITERS` mirrors): a family's
/// threads are processes of one table, so none is short of a slot while
/// the kernel has one.
const CAPACITY: usize = 2048;

/// A slot that holds no thread.  No process has the pid: the kernel's
/// start at 1.
const FREE: u32 = 0;

/// A slot taken for a thread whose fork has not answered.
const RESERVED: u32 = u32::MAX;

/// The pids of a family's threads, one slot each.
pub(super) struct Family {
    /// The slots in use, reserved or holding a pid: the one word an exit
    /// reads when the family has no thread.
    in_use: AtomicUsize,
    slots: [AtomicU32; CAPACITY],
}

impl Family {
    pub(super) const fn new() -> Family {
        Family { in_use: AtomicUsize::new(0), slots: [const { AtomicU32::new(FREE) }; CAPACITY] }
    }

    /// Take a slot for a thread about to be forked: `None` when the table
    /// is full (`evict` lets the gone ones out).
    pub(super) fn reserve(&self) -> Option<usize> {
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.compare_exchange(FREE, RESERVED, Relaxed, Relaxed).is_ok() {
                self.in_use.fetch_add(1, Relaxed);
                return Some(index);
            }
        }
        None
    }

    /// The pid the fork answered, into the slot taken for it.
    pub(super) fn fill(&self, slot: usize, pid: u32) {
        self.slots[slot].store(pid, Relaxed);
    }

    /// A slot back that named no thread: the fork failed.
    pub(super) fn release(&self, slot: usize) {
        self.vacate(&self.slots[slot], RESERVED);
    }

    /// The thread `pid` is nobody's to end: its slot is free, whoever
    /// takes the leave — the thread at its last step or its joiner — and
    /// counted once.  A pid the table does not hold (one the spawner has
    /// not written yet) leaves nothing.
    pub(super) fn leave(&self, pid: u32) {
        if pid != FREE {
            for slot in self.slots.iter() {
                if slot.load(Relaxed) == pid {
                    self.vacate(slot, pid);
                    return;
                }
            }
        }
    }

    /// Is `pid` one of the family's threads?
    pub(super) fn holds(&self, pid: u32) -> bool {
        pid != FREE && self.slots.iter().any(|slot| slot.load(Relaxed) == pid)
    }

    /// Every thread other than `own`, to `each` — a thread taken but not
    /// yet a pid is nobody's here.
    pub(super) fn others(&self, own: u32, each: &mut dyn FnMut(u32)) {
        for slot in self.slots.iter() {
            let pid = slot.load(Relaxed);
            if pid != FREE && pid != RESERVED && pid != own {
                each(pid);
            }
        }
    }

    /// Free every slot whose thread `gone` says is no more.
    pub(super) fn evict(&self, gone: &mut dyn FnMut(u32) -> bool) {
        for slot in self.slots.iter() {
            let pid = slot.load(Relaxed);
            if pid != FREE && pid != RESERVED && gone(pid) {
                self.vacate(slot, pid);
            }
        }
    }

    /// The copy a fork left: no thread is this image's.
    pub(super) fn clear(&self) {
        for slot in self.slots.iter() {
            slot.store(FREE, Relaxed);
        }
        self.in_use.store(0, Relaxed);
    }

    /// The slots in use, reserved or holding a pid.
    pub(super) fn in_use(&self) -> usize {
        self.in_use.load(Relaxed)
    }

    /// `slot` free, if it still holds `was`: the exchange is what keeps
    /// the count right when two takers of a leave meet at one slot.
    fn vacate(&self, slot: &AtomicU32, was: u32) {
        if slot.compare_exchange(was, FREE, Relaxed, Relaxed).is_ok() {
            self.in_use.fetch_sub(1, Relaxed);
        }
    }
}

/// The family: one table for the image.
static FAMILY: Family = Family::new();

/// Take a slot for a thread about to be forked.
pub(super) fn reserve() -> Option<usize> {
    FAMILY.reserve()
}

/// The pid the fork answered, into the slot taken for it.
pub(super) fn fill(slot: usize, pid: u32) {
    FAMILY.fill(slot, pid)
}

/// A slot back that named no thread: the fork failed.
pub(super) fn release(slot: usize) {
    FAMILY.release(slot)
}

/// The thread `pid` is nobody's to end (see [`Family::leave`]).
pub(super) fn leave(pid: u32) {
    FAMILY.leave(pid)
}

/// Is `pid` one of the family's threads?
pub(super) fn holds(pid: u32) -> bool {
    FAMILY.holds(pid)
}

/// Every thread other than `own`, to `each`.
pub(super) fn others(own: u32, each: &mut dyn FnMut(u32)) {
    FAMILY.others(own, each)
}

/// Free every slot whose thread `gone` says is no more.
pub(super) fn evict(gone: &mut dyn FnMut(u32) -> bool) {
    FAMILY.evict(gone)
}

/// The copy a fork left: no thread is this image's.
pub(super) fn clear() {
    FAMILY.clear()
}

/// Does the family have a thread — or a slot taken for one about to be?
pub(super) fn any() -> bool {
    FAMILY.in_use() != 0
}
