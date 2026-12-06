//! devip/waker.rs — the smoltcp socket-waker → r9 wake bridge (D-05;
//! contract §12.2).  smoltcp's sockets wake a `core::task::Waker`; r9 wakes
//! PIDs through the arch block/wake hooks.  This module is the translation
//! point — and the phase's ONE new unsafe site (constructing a `Waker` is
//! irreducibly unsafe: `Waker::from_raw` + the RawWaker vtable).
//!
//! MODULE MOUNT: this file is NOT a submodule of `devip` — it is mounted at
//! the crate root as `crate::devip_waker` via `#[path = "devip/waker.rs"]`
//! (see lib.rs), because the `#[forbid(unsafe_code)]` on the `devip` module
//! propagates into submodules and would make this named exception
//! uncompilable.  Every OTHER devip module carries the forbid.
//!
//! THE BRIDGE CONTRACT (P-C discipline, pinned host-side in
//! devip_tests.rs):
//!
//! - smoltcp wakers are one-per-direction, woken ONCE, spurious-allowed
//!   (0.14 docs, socket pages).  The CONV — not the waker — owns the waiter
//!   set: the blocking loop registers its pid on the conv, arms the conv's
//!   `WakeSlot` with its pid AND THE CONV, registers a fresh waker, and
//!   RE-ARMS + RE-REGISTERS after EVERY wake, re-checking
//!   `can_recv`/`can_send` on each wake (spurious-wake discipline).
//! - A wake reaches EVERY waiter of the conv, never the one pid last
//!   armed: the slot names the last waiter to block, and with two readers
//!   on one conversation the second arming displaced the first — the wake
//!   reached the second alone and the first slept on through data and the
//!   peer's close (2026-12-05).  `stack::note_wake` records the conv;
//!   `conv::wake_conv` drains the conv's waiter set after the guard drops.
//! - `will_wake` (same vtable + same slot pointer) makes a re-registration
//!   for the same slot a cheap no-clone.
//! - Wake AFTER guard drop: the vtable's wake NEVER calls the arch wake
//!   hook directly — it fires mid-`poll` with the seam's STACK cell held,
//!   and the hook takes PROC_TABLE.  It records the wake in the seam's
//!   pending sets (`stack::note_wake`: a pid for a pid-only slot, the conv
//!   otherwise); `drive_stack` drains them after the guard drops (the
//!   netif wake-after-drop discipline).
//!
//! The wakee-slot invariant (the UNSAFE-AUDIT.md entry's wording): the
//! slot is WRITTEN BEFORE REGISTRATION, READ AT WAKE, and NEVER OUTLIVES
//! the conv.

use core::sync::atomic::{AtomicU64, Ordering};
use core::task::{RawWaker, RawWakerVTable, Waker};

/// A per-conv wakee slot: what a socket's waker names when it fires — the
/// last pid armed, and the conv whose waiters the wake reaches.  The
/// owning conv's blocking loop arms it BEFORE registering the waker built
/// from it; the vtable's wake reads it.  Slots live in conv-table storage
/// (statics) or test statics — the `&'static` bound on `waker_for` is the
/// never-outlives-the-conv invariant made mechanical.
pub struct WakeSlot {
    pid: AtomicU64,
    /// The conv, as `stack::conv_key` writes it; `stack::NO_CONV`
    /// alone wakes the pid only (the test statics).
    conv: AtomicU64,
}

impl WakeSlot {
    pub const fn new() -> WakeSlot {
        WakeSlot { pid: AtomicU64::new(0), conv: AtomicU64::new(crate::devip::stack::NO_CONV) }
    }

    /// Arm the slot: the pid (0 = nobody) and the conv whose waiters a
    /// wake reaches.  Release-publishes BEFORE the registration that
    /// exposes it to the wake path — the conv first, the pid last, so a
    /// wake reading the pid sees the conv that goes with it.
    pub fn arm(&self, pid: u64, conv: u64) {
        self.conv.store(conv, Ordering::Release);
        self.pid.store(pid, Ordering::Release);
    }
}

impl Default for WakeSlot {
    fn default() -> WakeSlot {
        WakeSlot::new()
    }
}

/// The vtable's shared wake path: read the slot — its pid and its conv —
/// and record the wake in the seam's pending sets.  NEVER the wake hook
/// directly (see the module header — wake-after-drop).  `None` when the
/// slot names no proc.
fn fire(data: *const ()) -> Option<(u64, u64)> {
    // SAFETY: the RawWaker contract — `data` names a WakeSlot that is live
    // for the waker's whole registration lifetime (the conv owns both; the
    // slot is armed before registration and the registration is dropped by
    // smoltcp's one-shot wake before the conv can go away).
    let slot = unsafe { &*(data as *const WakeSlot) };
    let pid = slot.pid.load(Ordering::Acquire);
    let conv = slot.conv.load(Ordering::Acquire);
    (pid != 0).then_some((pid, conv))
}

/// # Safety
/// RawWaker vtable fn: `data` always names a live `WakeSlot` (armed by
/// `waker_for`; conv-owned, never freed through the waker).  Rebuilds the
/// waker trivially — the conv owns the registration and re-registers after
/// every wake (one-shot semantics), so clone bumps no refcount.
unsafe fn rw_clone(data: *const ()) -> RawWaker {
    RawWaker::new(data, &RW_VTABLE)
}

/// # Safety
/// RawWaker vtable fn: same `data` contract as `rw_clone`.
unsafe fn rw_wake(data: *const ()) {
    if let Some((pid, conv)) = fire(data) {
        crate::devip::stack::note_wake(pid, conv);
    }
}

/// # Safety
/// RawWaker vtable fn: same `data` contract as `rw_clone`.  Identical to
/// `rw_wake` — the seam's one-shot discipline lives in the conv's
/// re-registration, not in the vtable.
unsafe fn rw_wake_by_ref(data: *const ()) {
    if let Some((pid, conv)) = fire(data) {
        crate::devip::stack::note_wake(pid, conv);
    }
}

/// # Safety
/// RawWaker vtable fn: a no-op — WakeSlots are conv-owned and are never
/// allocated or freed through the waker.
unsafe fn rw_drop(_data: *const ()) {}

// RawWakerVTable::new is a SAFE const fn on this toolchain (nightly-2026-01-30)
// — the unsafe contract lives in the four vtable fns above and in
// Waker::from_raw below, each carrying its SAFETY comment.
static RW_VTABLE: RawWakerVTable =
    RawWakerVTable::new(rw_clone, rw_wake, rw_wake_by_ref, rw_drop);

/// Build a `Waker` that wakes the waiters of the conv recorded in `slot`
/// (via the seam's pending sets).  Wakers are recreated per registration,
/// never shared — the conv re-arms the slot and rebuilds after EVERY wake.
pub fn waker_for(slot: &'static WakeSlot) -> Waker {
    let raw = RawWaker::new(slot as *const WakeSlot as *const (), &RW_VTABLE);
    // SAFETY: RW_VTABLE's contract holds for every Waker built here: the
    // slot outlives the registration (conv-owned; &'static), wake reads a
    // live slot, clone/drop carry no ownership.
    unsafe { Waker::from_raw(raw) }
}
