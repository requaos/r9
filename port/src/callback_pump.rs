//! Callback pump primitives (locked specification §6.2; plan P0.6/P0.7).
//!
//! [`OrderedControl`] serializes a Control seal+write pair from concurrent
//! producers.  [`OrderedControlQueue`] additionally preserves the order in
//! which producers reserved their slot.  [`IdleWake`] is the lost-wakeup-free
//! edge flag an idle loop uses to notice queued server callbacks without
//! polling on every ordinary RPC.

use core::hint;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::mcslock::{Lock, LockNode};

/// A mutual-exclusion section covering one Control seal+write pair.
///
/// The caller seals and writes inside [`OrderedControl::run`], so concurrent
/// Control producers cannot interleave sealing one frame before writing
/// another.  Ordinary RPCs never take this lock; the lock order is
/// `OrderedControl` -> session lock -> writer lock.
pub struct OrderedControl {
    lock: Lock<()>,
}

impl OrderedControl {
    /// Create an unlocked Control ordering gate.
    pub const fn new(name: &'static str) -> OrderedControl {
        OrderedControl { lock: Lock::new(name, ()) }
    }

    /// Run `f` (normally seal followed by write) with the Control ordering
    /// lock held.  A panic releases the lock through the guard.
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let node = LockNode::new();
        let _guard = self.lock.lock(&node);
        f()
    }
}

/// A FIFO ticket queue over Control seal+write pairs.
///
/// Producers reserve a ticket when they enter [`OrderedControlQueue::run`];
/// execution starts strictly in ticket order.  Critical sections must be
/// short and non-blocking: waiters spin with shootdown polling, so integration
/// should prefer [`OrderedControl`] when a Control write may block.
pub struct OrderedControlQueue {
    next_ticket: AtomicU64,
    serving: AtomicU64,
    _name: &'static str,
}

struct TicketRelease<'a> {
    serving: &'a AtomicU64,
}

impl Drop for TicketRelease<'_> {
    fn drop(&mut self) {
        self.serving.fetch_add(1, Ordering::Release);
    }
}

impl OrderedControlQueue {
    /// Create an empty ordered Control queue.
    pub const fn new(name: &'static str) -> OrderedControlQueue {
        OrderedControlQueue {
            next_ticket: AtomicU64::new(0),
            serving: AtomicU64::new(0),
            _name: name,
        }
    }

    /// Run `f` in ticket allocation order.
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        self.run_numbered(|_| f())
    }

    /// Like [`OrderedControlQueue::run`], passing the allocated ticket to `f`.
    pub fn run_numbered<R>(&self, f: impl FnOnce(u64) -> R) -> R {
        let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed);
        while self.serving.load(Ordering::Acquire) != ticket {
            hint::spin_loop();
            crate::smp::poll_shootdown_if_pending();
        }
        let _release = TicketRelease { serving: &self.serving };
        f(ticket)
    }

    /// The next ticket that will be handed out.
    pub fn next_ticket(&self) -> u64 {
        self.next_ticket.load(Ordering::Relaxed)
    }
}

/// Coalescing wakeup flag for an idle callback pump.
///
/// A producer queues work and calls [`IdleWake::notify`]; the idle loop calls
/// [`IdleWake::take`] and then drains its callback source.  Draining after
/// the take closes the race where a callback arrives between the check and
/// the poll: the producer's `notify` leaves `pending` set for the next pass.
#[derive(Default)]
pub struct IdleWake {
    pending: AtomicBool,
}

impl IdleWake {
    /// Create a clear wake flag.
    pub const fn new() -> IdleWake {
        IdleWake { pending: AtomicBool::new(false) }
    }

    /// Mark callback work pending; returns `true` when this call changed the
    /// flag from clear to set.
    pub fn notify(&self) -> bool {
        !self.pending.swap(true, Ordering::AcqRel)
    }

    /// Consume a pending wakeup; returns `true` when work was requested.
    pub fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }

    /// Peek without consuming.
    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    /// Clear a pending wakeup.
    pub fn clear(&self) {
        self.pending.store(false, Ordering::Release);
    }
}
