//! MCS locks
//!
//! Reference:
//!
//! John M. Mellor-Crummey and Michael L. Scott. 1991. Algorithms
//! for Scalable Synchronization on Shared Memory Multiprocessors.
//! ACM Transactions on Computer Systems 9, 1 (Feb. 1991), 21–65.
//! DOI: https://doi.org/10.1145/103727.103729

use core::cell::UnsafeCell;
use core::hint;
use core::marker::{Send, Sized, Sync};
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::ptr::NonNull;
#[cfg(debug_assertions)]
use core::sync::atomic::AtomicU32;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::smp::LockRank;

/// Use a distinct, stationary node per acquisition, alive until unlock
/// completes. A second enqueue would overwrite the first queue's links.
#[repr(align(64))]
pub struct LockNode {
    next: AtomicPtr<LockNode>,
    locked: AtomicBool,
}

impl LockNode {
    pub const fn new() -> LockNode {
        LockNode { next: AtomicPtr::new(ptr::null_mut()), locked: AtomicBool::new(false) }
    }
}

impl Default for LockNode {
    fn default() -> Self {
        Self::new()
    }
}

/// An MCS lock.
pub struct MCSLock {
    _name: &'static str,
    queue: AtomicPtr<LockNode>,
}

/// Per-cpu spin probe for the wedge autopsy: the lock name a cpu is
/// spinning on right now (zero length when it is not spinning).  An MCS
/// spin runs with IRQs masked; a cpu stuck here never takes its timer or
/// device interrupts, so the dump must be able to name the lock.
static SPIN_NAMES: [core::sync::atomic::AtomicUsize; crate::smp::MAX_CPUS] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; crate::smp::MAX_CPUS];
static SPIN_LENS: [core::sync::atomic::AtomicUsize; crate::smp::MAX_CPUS] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; crate::smp::MAX_CPUS];

/// The lock `cpu` is spinning on, if it is spinning in an MCS acquire.
pub fn debug_spin_lock(cpu: usize) -> Option<&'static str> {
    let len = SPIN_LENS.get(cpu)?.load(Ordering::Acquire);
    if len == 0 {
        return None;
    }
    let ptr = SPIN_NAMES.get(cpu)?.load(Ordering::Acquire) as *const u8;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the pointer and length were stored from the `&'static str`
    // the lock was built with; those bytes outlive every process.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    core::str::from_utf8(bytes).ok()
}

/// Per-pid contention-park note for the wedge dump: the message a process
/// parked on when it last called `devmnt::contention_park`.  Indexed by pid
/// modulo the table size (a collision can only confuse a diagnostic).
const PARK_NOTES: usize = 128;
static PARK_PTR: [core::sync::atomic::AtomicUsize; PARK_NOTES] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; PARK_NOTES];
static PARK_LEN: [core::sync::atomic::AtomicUsize; PARK_NOTES] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; PARK_NOTES];

/// Record the contention message `pid` is parking on (empty clears it).
pub fn set_park_note(pid: u64, note: &'static str) {
    let i = (pid as usize) % PARK_NOTES;
    if note.is_empty() {
        PARK_LEN[i].store(0, Ordering::Release);
        return;
    }
    let bytes = note.as_bytes();
    PARK_PTR[i].store(bytes.as_ptr() as usize, Ordering::Relaxed);
    PARK_LEN[i].store(bytes.len(), Ordering::Release);
}

/// The contention message `pid` is parked on right now, if any.
pub fn debug_park_note(pid: u64) -> Option<&'static str> {
    let i = (pid as usize) % PARK_NOTES;
    let len = PARK_LEN[i].load(Ordering::Acquire);
    if len == 0 {
        return None;
    }
    let ptr = PARK_PTR[i].load(Ordering::Acquire) as *const u8;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the pointer and length were stored from a `&'static str`.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    core::str::from_utf8(bytes).ok()
}

fn record_spin(name: &'static str) {
    let cpu = crate::smp::current_cpu_id();
    if cpu < crate::smp::MAX_CPUS {
        let bytes = name.as_bytes();
        SPIN_NAMES[cpu].store(bytes.as_ptr() as usize, Ordering::Relaxed);
        SPIN_LENS[cpu].store(bytes.len(), Ordering::Release);
    }
}

fn clear_spin() {
    let cpu = crate::smp::current_cpu_id();
    if cpu < crate::smp::MAX_CPUS {
        SPIN_LENS[cpu].store(0, Ordering::Release);
    }
}

impl MCSLock {
    pub const fn new(name: &'static str) -> MCSLock {
        MCSLock { _name: name, queue: AtomicPtr::new(ptr::null_mut()) }
    }

    pub fn lock<'a>(&self, node: &'a LockNode) -> &'a LockNode {
        node.next.store(ptr::null_mut(), Ordering::Release);
        node.locked.store(false, Ordering::Release);
        let p = node as *const _ as *mut _;
        let predecessor = self.queue.swap(p, Ordering::AcqRel);
        if !predecessor.is_null() {
            // SAFETY: the swap acquired the preceding node and replaced
            // the tail. Its owner can no longer CAS that node out on unlock;
            // it must wait for our release store to `next` before leaving.
            let predecessor = unsafe { &*predecessor };
            node.locked.store(true, Ordering::Release);
            predecessor.next.store(p, Ordering::Release);
            record_spin(self._name);
            while node.locked.load(Ordering::Acquire) {
                // SMP-07 (Pitfall 1): a cpu spinning here may have IRQs
                // masked; service any pending TLB shootdown inline so a
                // remote initiator's wait barrier can always complete.
                crate::smp::poll_shootdown_if_pending();
                hint::spin_loop();
            }
            clear_spin();
        }
        node
    }

    /// A non-blocking acquire: true when the queue was empty and `node`
    /// now holds the lock, false (without linking or waiting) otherwise.
    pub fn try_lock(&self, node: &LockNode) -> bool {
        node.next.store(ptr::null_mut(), Ordering::Release);
        node.locked.store(false, Ordering::Release);
        let p = node as *const _ as *mut _;
        // The uncontended fast path of the MCS protocol: claim a null
        // queue tail.  A miss never linked the node, so it stays reusable.
        self.queue
            .compare_exchange(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    pub fn unlock(&self, node: &LockNode) {
        if node.next.load(Ordering::Acquire).is_null() {
            let p = node as *const _ as *mut _;
            loop {
                if self
                    .queue
                    .compare_exchange_weak(p, ptr::null_mut(), Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
                {
                    return;
                }
                // A weak CAS may fail SPURIOUSLY (aarch64 stlxr: the
                // exclusive monitor clears on any interference — under hvf
                // every vcpu exit does it, so this fires constantly where
                // TCG never sees it).  If no successor has linked, the queue
                // tail is still us: retry the CAS — waiting on node.next
                // here would wedge on a successor that doesn't exist.
                if !node.next.load(Ordering::Acquire).is_null() {
                    break;
                }
                hint::spin_loop();
            }
        }
        let next = node.next.load(Ordering::Acquire);
        // SAFETY: next names the live successor LockNode the lock()
        // handshake linked (the spin above guarantees the link landed);
        // its owner spins on locked until this store releases it.
        let next = unsafe { &*next };
        next.locked.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// OnceStatic: the publish-once boot cell.
//
// The portable SMP core (`port/src/smp.rs`, SMP-02) keeps its arch hook
// vtable in one of these: registered exactly once during single-CPU early
// boot, read on hot paths thereafter.  The read is lock-free — one atomic
// load — so it is safe from IRQ-masked contexts where taking even an MCS
// lock could deadlock (the hooks are called from the lock machinery
// itself).  The cell lives in this floor module because `smp` is
// `#[forbid(unsafe_code)]` and the published-pointer dereference is the
// one unsafe site the mechanism needs.
// ---------------------------------------------------------------------------

/// Lock-free publication of static references. `publish` requires an empty
/// cell; `republish` permits replacement. Cross-CPU readers require `T: Sync`.
pub struct OnceStatic<T> {
    ptr: AtomicPtr<T>,
}

impl<T> OnceStatic<T> {
    pub const fn new() -> OnceStatic<T> {
        OnceStatic { ptr: AtomicPtr::new(ptr::null_mut()) }
    }

    /// Publish `val`.  Boot discipline: called exactly once, before the
    /// second cpu starts; a second call panics.
    pub fn publish(&self, val: &'static T) {
        let p = val as *const T as *mut T;
        if self
            .ptr
            .compare_exchange(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            panic!("OnceStatic: published twice");
        }
    }

    /// Replace the published value.  The caller is alone with every
    /// reader of what the two values name (the page allocator re-seeds
    /// under its own lock): a reader that loaded the old one keeps a live
    /// reference, since a published value is `&'static` and is never
    /// dropped.
    pub fn republish(&self, val: &'static T) {
        let p = val as *const T as *mut T;
        self.ptr.store(p, Ordering::Release);
    }

    /// The published value, or None before publication.
    pub fn get(&self) -> Option<&'static T> {
        let p = self.ptr.load(Ordering::Acquire);
        if p.is_null() {
            return None;
        }
        // SAFETY: Acquire observes `publish`'s AcqRel CAS or `republish`'s
        // Release store. Both publish a `&'static T`, so even a superseded
        // pointer stays valid for readers that already loaded it.
        Some(unsafe { &*p })
    }
}

impl<T> Default for OnceStatic<T> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Lock<T: ?Sized> {
    lock: UnsafeCell<MCSLock>,
    /// The lock's static name (read only by the debug/gate rank and
    /// watchdog hooks; release builds carry neither — D-26).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    name: &'static str,
    /// Only `new_ranked` opts into rank checks and the wait watchdog.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    rank: Option<LockRank>,
    /// The cpu currently holding the lock (the watchdog's "held by cpu
    /// <owner>"), NO_OWNER when free.
    #[cfg(debug_assertions)]
    owner_cpu: AtomicU32,
    data: UnsafeCell<T>,
}
// SAFETY: moving a lock also transfers its payload. Users must ensure that
// transfer is valid for T; the impl has no `T: Send` bound.
unsafe impl<T: ?Sized> Send for Lock<T> {}
// SAFETY: MCS handoff serializes payload borrows. Successive owners may
// run on different CPUs, so the same payload transfer requirement applies.
unsafe impl<T: ?Sized> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(name: &'static str, data: T) -> Lock<T> {
        Lock {
            lock: UnsafeCell::new(MCSLock::new(name)),
            name,
            rank: None,
            #[cfg(debug_assertions)]
            owner_cpu: AtomicU32::new(crate::smp::NO_OWNER),
            data: UnsafeCell::new(data),
        }
    }

    /// Debug builds check strictly increasing nested ranks and record waits
    /// in the per-CPU watchdog. `Lock::new` skips both checks.
    pub const fn new_ranked(name: &'static str, rank: LockRank, data: T) -> Lock<T> {
        Lock {
            lock: UnsafeCell::new(MCSLock::new(name)),
            name,
            rank: Some(rank),
            #[cfg(debug_assertions)]
            owner_cpu: AtomicU32::new(crate::smp::NO_OWNER),
            data: UnsafeCell::new(data),
        }
    }

    pub fn lock<'a>(&'a self, node: &'a LockNode) -> LockGuard<'a, T> {
        #[cfg(debug_assertions)]
        if let Some(rank) = self.rank {
            crate::smp::rank_before_acquire(rank, self.name);
            crate::smp::watchdog_begin_wait(self.name, self.owner_cpu.load(Ordering::Relaxed));
        }
        // SAFETY: contenders share the queue and mutate only its atomic
        // tail and node fields. Exclusivity applies to the payload alone.
        let node = unsafe { &*self.lock.get() }.lock(node);
        #[cfg(debug_assertions)]
        if self.rank.is_some() {
            crate::smp::watchdog_end_wait();
            self.owner_cpu.store(crate::smp::current_cpu_id() as u32, Ordering::Relaxed);
        }
        // Borrow only on dereference. A stored `&mut T` could outlive the
        // unlock in Drop and overlap the next holder's borrow.
        LockGuard {
            lock: &self.lock,
            node,
            // SAFETY: UnsafeCell::get never returns null, and the lock is
            // held (above), so the data is this guard's until the Drop.
            data: unsafe { NonNull::new_unchecked(self.data.get()) },
            #[cfg(debug_assertions)]
            rank: self.rank,
            #[cfg(debug_assertions)]
            name: self.name,
            #[cfg(debug_assertions)]
            owner_cpu: &self.owner_cpu,
        }
    }

    /// A non-blocking acquire: Some(guard) when the lock was free, None
    /// (without waiting) otherwise.  The rank order is still enforced (a
    /// successful take would violate it); a miss pushes nothing.
    pub fn try_lock<'a>(&'a self, node: &'a LockNode) -> Option<LockGuard<'a, T>> {
        #[cfg(debug_assertions)]
        if let Some(rank) = self.rank {
            crate::smp::rank_before_acquire(rank, self.name);
        }
        // SAFETY: UnsafeCell::get on the lock is the protocol entry; a
        // shared reference is all it needs (`Lock::lock`).
        if !unsafe { &*self.lock.get() }.try_lock(node) {
            #[cfg(debug_assertions)]
            if let Some(rank) = self.rank {
                // Pop the rank pushed by rank_before_acquire above.
                crate::smp::rank_after_release(rank, self.name);
            }
            return None;
        }
        #[cfg(debug_assertions)]
        if self.rank.is_some() {
            self.owner_cpu.store(crate::smp::current_cpu_id() as u32, Ordering::Relaxed);
        }
        // SAFETY: the lock is held (the CAS above claimed the empty
        // queue), so the data borrow is exclusive for the guard's
        // lifetime; the guard's Drop releases.
        Some(LockGuard {
            lock: &self.lock,
            node,
            // SAFETY: UnsafeCell::get never returns null, and the lock is
            // held (the CAS above claimed the empty queue), so the data is
            // this guard's until the Drop.
            data: unsafe { NonNull::new_unchecked(self.data.get()) },
            #[cfg(debug_assertions)]
            rank: self.rank,
            #[cfg(debug_assertions)]
            name: self.name,
            #[cfg(debug_assertions)]
            owner_cpu: &self.owner_cpu,
        })
    }
}

pub struct LockGuard<'a, T: ?Sized + 'a> {
    lock: &'a UnsafeCell<MCSLock>,
    node: &'a LockNode,
    /// The guarded data, reached through `Deref`/`DerefMut` while the
    /// guard lives (a pointer: `Lock::lock` says why it is not a
    /// reference).
    data: NonNull<T>,
    #[cfg(debug_assertions)]
    rank: Option<LockRank>,
    #[cfg(debug_assertions)]
    name: &'static str,
    #[cfg(debug_assertions)]
    owner_cpu: &'a AtomicU32,
}
impl<T> Deref for LockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard's existence proves this context holds the lock,
        // so no other context reaches the data; the reference borrows the
        // guard, and the guard's Drop releases the lock after it.
        unsafe { self.data.as_ref() }
    }
}

impl<T> DerefMut for LockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as `Deref::deref`, and the borrow of the guard is
        // exclusive, so the reference to the data is too.
        unsafe { self.data.as_mut() }
    }
}

impl<T: ?Sized> Drop for LockGuard<'_, T> {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        if let Some(rank) = self.rank {
            self.owner_cpu.store(crate::smp::NO_OWNER, Ordering::Relaxed);
            crate::smp::rank_after_release(rank, self.name);
        }
        // SAFETY: the guard's existence proves the lock is held by this
        // context; unlock publishes our node's release through the MCS
        // queue.  A shared reference to the lock is all unlock needs
        // (`Lock::lock`).
        unsafe { &*self.lock.get() }.unlock(self.node);
    }
}

// ---------------------------------------------------------------------------
// IrqSpinLock: the IRQ-safe ranked spin lock (SMP-07, SMP-12; D-25, D-26).
//
// The lock for IRQ-context shared state: lock() masks interrupts BEFORE
// acquiring (so an IRQ on this cpu can never re-enter a lock this cpu
// holds), takes the MCS queue (whose spin polls TLB shootdowns — see
// MCSLock::lock), and the guard's Drop restores the saved IRQ state after
// releasing.  Every IrqSpinLock carries a documented LockRank; debug/gate
// builds assert strictly increasing acquisition order and feed the
// per-cpu progress watchdog (port/src/smp.rs, D-26).
// ---------------------------------------------------------------------------

/// An IRQ-safe ranked spin lock (see the module note above).
pub struct IrqSpinLock<T: ?Sized> {
    /// The lock's static name (read only by the debug/gate rank and
    /// watchdog hooks; release builds carry neither — D-26).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    name: &'static str,
    /// The documented lock rank (SMP-12, D-26); every IrqSpinLock is
    /// ranked.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    rank: LockRank,
    lock: UnsafeCell<MCSLock>,
    /// The cpu currently holding the lock (the watchdog's "held by cpu
    /// <owner>"), NO_OWNER when free.
    #[cfg(debug_assertions)]
    owner_cpu: AtomicU32,
    data: UnsafeCell<T>,
}

// SAFETY: as with `Lock`, users must ensure the payload can transfer
// between CPUs; masking local IRQs does not establish `T: Send`.
unsafe impl<T: ?Sized> Send for IrqSpinLock<T> {}
// SAFETY: as above — &IrqSpinLock sharing is safe because data access
// only ever happens under the queue's mutual exclusion with IRQs masked.
unsafe impl<T: ?Sized> Sync for IrqSpinLock<T> {}

impl<T> IrqSpinLock<T> {
    pub const fn new(name: &'static str, rank: LockRank, data: T) -> IrqSpinLock<T> {
        IrqSpinLock {
            name,
            rank,
            lock: UnsafeCell::new(MCSLock::new(name)),
            #[cfg(debug_assertions)]
            owner_cpu: AtomicU32::new(crate::smp::NO_OWNER),
            data: UnsafeCell::new(data),
        }
    }
}

impl<T: ?Sized> IrqSpinLock<T> {
    /// Mask IRQs, check the rank, and acquire; the guard's Drop pops the
    /// rank, releases and restores the saved IRQ state.
    pub fn lock<'a>(&'a self, node: &'a LockNode) -> IrqLockGuard<'a, T> {
        let saved_irq = crate::smp::irq_save_disable();
        #[cfg(debug_assertions)]
        {
            crate::smp::rank_before_acquire(self.rank, self.name);
            crate::smp::watchdog_begin_wait(self.name, self.owner_cpu.load(Ordering::Relaxed));
        }
        // SAFETY: UnsafeCell::get on the lock is the protocol entry, and a
        // shared reference is all it needs (`Lock::lock`); the guard's &mut
        // data is unique because the lock was just acquired.  IRQs are
        // masked (above), so no IRQ on this cpu can re-enter the acquisition.
        let node = unsafe { &*self.lock.get() }.lock(node);
        #[cfg(debug_assertions)]
        {
            crate::smp::watchdog_end_wait();
            self.owner_cpu.store(crate::smp::current_cpu_id() as u32, Ordering::Relaxed);
        }
        // SAFETY: the lock is held (above), so the data borrow is
        // exclusive for the guard's lifetime; the guard's Drop releases.
        IrqLockGuard {
            lock: &self.lock,
            node,
            // SAFETY: UnsafeCell::get never returns null, and the lock is
            // held (above), so the data is this guard's until the Drop.
            // (A pointer, not a reference: `Lock::lock` says why.)
            data: unsafe { NonNull::new_unchecked(self.data.get()) },
            saved_irq,
            #[cfg(debug_assertions)]
            name: self.name,
            #[cfg(debug_assertions)]
            rank: self.rank,
            #[cfg(debug_assertions)]
            owner_cpu: &self.owner_cpu,
        }
    }

    /// A non-blocking acquire: Some(guard) when the lock was free, None
    /// (without waiting) otherwise.  A miss restores the saved IRQ state
    /// immediately and leaks no rank.
    pub fn try_lock<'a>(&'a self, node: &'a LockNode) -> Option<IrqLockGuard<'a, T>> {
        let saved_irq = crate::smp::irq_save_disable();
        #[cfg(debug_assertions)]
        crate::smp::rank_before_acquire(self.rank, self.name);
        // SAFETY: UnsafeCell::get on the lock is the protocol entry; a
        // shared reference is all it needs (`Lock::lock`).
        if !unsafe { &*self.lock.get() }.try_lock(node) {
            #[cfg(debug_assertions)]
            crate::smp::rank_after_release(self.rank, self.name);
            crate::smp::irq_restore(saved_irq);
            return None;
        }
        #[cfg(debug_assertions)]
        self.owner_cpu.store(crate::smp::current_cpu_id() as u32, Ordering::Relaxed);
        // SAFETY: the lock is held (the CAS claimed the empty queue), so
        // the data borrow is exclusive for the guard's lifetime.
        Some(IrqLockGuard {
            lock: &self.lock,
            node,
            // SAFETY: UnsafeCell::get never returns null, and the lock is
            // held (the CAS claimed the empty queue), so the data is this
            // guard's until the Drop.  (A pointer: `Lock::lock` says why.)
            data: unsafe { NonNull::new_unchecked(self.data.get()) },
            saved_irq,
            #[cfg(debug_assertions)]
            name: self.name,
            #[cfg(debug_assertions)]
            rank: self.rank,
            #[cfg(debug_assertions)]
            owner_cpu: &self.owner_cpu,
        })
    }
}

/// The IrqSpinLock ownership guard (the LockGuard analogue): Drop pops the
/// rank, releases the MCS queue and restores the IRQ state saved at
/// acquisition — in that order, so the rank stack and the IRQ mask always
/// balance.
pub struct IrqLockGuard<'a, T: ?Sized + 'a> {
    lock: &'a UnsafeCell<MCSLock>,
    node: &'a LockNode,
    /// The guarded data, reached through `Deref`/`DerefMut` while the
    /// guard lives (a pointer: `Lock::lock` says why it is not a
    /// reference).
    data: NonNull<T>,
    saved_irq: usize,
    #[cfg(debug_assertions)]
    name: &'static str,
    #[cfg(debug_assertions)]
    rank: LockRank,
    #[cfg(debug_assertions)]
    owner_cpu: &'a AtomicU32,
}

impl<T> Deref for IrqLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard's existence proves this context holds the lock
        // with IRQs masked, so no other context reaches the data; the
        // reference borrows the guard, and the guard's Drop releases the
        // lock after it.
        unsafe { self.data.as_ref() }
    }
}

impl<T> DerefMut for IrqLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as `Deref::deref`, and the borrow of the guard is
        // exclusive, so the reference to the data is too.
        unsafe { self.data.as_mut() }
    }
}

impl<T: ?Sized> Drop for IrqLockGuard<'_, T> {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        {
            self.owner_cpu.store(crate::smp::NO_OWNER, Ordering::Relaxed);
            crate::smp::rank_after_release(self.rank, self.name);
        }
        // SAFETY: the guard's existence proves the lock is held by this
        // context; unlock publishes our node's release through the MCS
        // queue.  A shared reference to the lock is all unlock needs
        // (`Lock::lock`).
        unsafe { &*self.lock.get() }.unlock(self.node);
        crate::smp::irq_restore(self.saved_irq);
    }
}

// ---------------------------------------------------------------------------
// BusyCell: the try-enter exclusivity cell.
//
// devmnt serializes each I/O direction independently. A read can block on
// a pipe, so a contender must be able to yield instead of spinning on an
// MCS lock held by a sleeping reader.
// ---------------------------------------------------------------------------

/// A cell with try-enter exclusivity (see the module note above): at most
/// one live guard owns the data; contention fails fast instead of spinning.
pub struct BusyCell<T> {
    busy: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: the busy flag is the ownership discipline (exactly one guard owns
// the data at a time; every other enter() gets None) — the same protocol
// shape as Lock, with failure instead of the spin.
unsafe impl<T: Send> Send for BusyCell<T> {}
// SAFETY: as above — &BusyCell sharing is safe because data access only
// ever happens through the one live guard the flag admits.
unsafe impl<T: Send> Sync for BusyCell<T> {}

impl<T> BusyCell<T> {
    pub const fn new(data: T) -> BusyCell<T> {
        BusyCell { busy: AtomicBool::new(false), data: UnsafeCell::new(data) }
    }

    /// Try to take exclusive ownership: Some(guard) when the cell is free,
    /// None on contention. Dropping the guard releases the cell.
    pub fn enter(&self) -> Option<BusyGuard<'_, T>> {
        if self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(BusyGuard { cell: self })
    }

    /// Whether a guard currently holds the cell (diagnostics only).
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
}

/// The BusyCell ownership guard (the LockGuard analogue).
pub struct BusyGuard<'a, T> {
    cell: &'a BusyCell<T>,
}

impl<T> Deref for BusyGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard's construction is the only live ownership of
        // the cell (enter()'s swap excludes every other contender for its
        // lifetime) — the borrow is exclusive in practice.
        unsafe { &*self.cell.data.get() }
    }
}

impl<T> DerefMut for BusyGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: Deref's invariant — the guard is the cell's single owner.
        unsafe { &mut *self.cell.data.get() }
    }
}

impl<T> Drop for BusyGuard<'_, T> {
    fn drop(&mut self) {
        self.cell.busy.store(false, Ordering::Release);
    }
}

// SAFETY: each session half has its own BusyCell, so only one guard can
// use that half at a time. `MntIo` lacks a Send bound: cross-CPU backends
// must also permit transfer and synchronize any state shared by both halves.
unsafe impl Send for crate::devmnt::MntIoBox {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smp::{self, LockRank};

    // -- SMP-07/SMP-12: IrqSpinLock masks IRQs on entry and restores the
    // -- saved state on drop, nesting cleanly (D-25) --

    #[test]
    fn irq_spinlock_nested_save_restore() {
        smp::test_hooks::set_cpu_id(30);
        static L_A: IrqSpinLock<u8> = IrqSpinLock::new("test_irq_a", LockRank::ProcTable, 0);
        static L_B: IrqSpinLock<u8> = IrqSpinLock::new("test_irq_b", LockRank::RunQueue, 0);
        let node_a = LockNode::new();
        let node_b = LockNode::new();
        assert_eq!(smp::test_hooks::irq_depth(), 0);
        {
            let mut g_a = L_A.lock(&node_a);
            assert_eq!(smp::test_hooks::irq_depth(), 1, "lock masks IRQs");
            *g_a = 1;
            {
                let mut g_b = L_B.lock(&node_b);
                assert_eq!(
                    smp::test_hooks::irq_depth(),
                    2,
                    "a nested lock saves the masked state"
                );
                *g_b = 2;
            }
            assert_eq!(smp::test_hooks::irq_depth(), 1, "drop restores the saved state");
            assert_eq!(*g_a, 1);
        }
        assert_eq!(smp::test_hooks::irq_depth(), 0, "the outermost drop unmasks");
        assert_eq!(smp::test_held_lock_count(), 0, "the rank stack is empty");
    }

    // -- SMP-07: try_lock fails fast when held, restoring the saved IRQ
    // -- state and leaking no rank (SMP-12) --

    #[test]
    fn irq_spinlock_try_lock_restores_irq_on_miss() {
        use std::sync::{Arc, Barrier};
        static L: IrqSpinLock<u8> = IrqSpinLock::new("test_irq_try", LockRank::HeapAlloc, 0);
        // The holder takes L on another cpu, so the try below misses on the
        // queue — never on this cpu's rank stack (re-trying a lock at a
        // rank this cpu already holds is itself a violation, D-26).
        let hold = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let hold_h = Arc::clone(&hold);
        let release_h = Arc::clone(&release);
        let holder = std::thread::spawn(move || {
            smp::test_hooks::set_cpu_id(36);
            let node = LockNode::new();
            let g = L.lock(&node);
            hold_h.wait(); // L held
            release_h.wait(); // main has tried and seen the miss
            drop(g);
        });
        smp::test_hooks::set_cpu_id(31);
        // Uncontended fast path on a FREE lock first.
        static L2: IrqSpinLock<u8> = IrqSpinLock::new("test_irq_try_free", LockRank::HeapAlloc, 0);
        let n1 = LockNode::new();
        {
            let g = L2.try_lock(&n1).expect("an uncontended try_lock succeeds");
            assert_eq!(smp::test_hooks::irq_depth(), 1, "try_lock masks IRQs");
            assert_eq!(smp::test_held_lock_count(), 1, "the rank is recorded");
            drop(g);
            assert_eq!(smp::test_hooks::irq_depth(), 0);
            assert_eq!(smp::test_held_lock_count(), 0);
        }
        // The contended try: L is held on the other cpu; this cpu's rank
        // stack is empty, so the rank check passes and the CAS misses.
        hold.wait();
        let n2 = LockNode::new();
        assert!(L.try_lock(&n2).is_none(), "a held lock fails immediately");
        assert_eq!(
            smp::test_hooks::irq_depth(),
            0,
            "a miss restores the saved IRQ state immediately"
        );
        assert_eq!(smp::test_held_lock_count(), 0, "a miss leaks no rank");
        release.wait();
        holder.join().expect("holder thread");
    }

    // -- The plain Lock gains a non-blocking acquire (SMP-11 work
    // -- stealing's victim-queue probe) --

    #[test]
    fn lock_try_lock_returns_none_when_held() {
        smp::test_hooks::set_cpu_id(32);
        static L: Lock<u8> = Lock::new("test_lock_try", 0);
        let n1 = LockNode::new();
        let n2 = LockNode::new();
        let g = L.try_lock(&n1).expect("an uncontended try_lock succeeds");
        assert!(L.try_lock(&n2).is_none(), "a held lock fails immediately");
        drop(g);
        assert!(L.try_lock(&n2).is_some(), "the queue is clean after release");
    }

    // -- SMP-12: ranked Lock acquisitions push/pop the per-cpu rank stack;
    // -- unranked locks never touch it (D-26) --

    #[test]
    #[cfg(debug_assertions)]
    fn lock_rank_hooks_track_ranked_lock_acquisition() {
        smp::test_hooks::set_cpu_id(33);
        static L: Lock<u8> = Lock::new_ranked("test_ranked", LockRank::FidShard, 0);
        let node = LockNode::new();
        {
            let _g = L.lock(&node);
            assert_eq!(smp::test_held_lock_count(), 1, "a ranked lock holds a rank");
        }
        assert_eq!(smp::test_held_lock_count(), 0, "guard drop pops the rank");
        static L2: Lock<u8> = Lock::new("test_unranked", 0);
        let node2 = LockNode::new();
        {
            let _g = L2.lock(&node2);
            assert_eq!(smp::test_held_lock_count(), 0, "an unranked lock holds no rank");
        }
        assert_eq!(smp::test_held_lock_count(), 0);
    }

    // -- SMP-07 (Pitfall 1): a cpu spinning on an IrqSpinLock with IRQs
    // -- masked still services a remote TLB shootdown, so the initiator's
    // -- wait barrier always completes (no deadlock) --

    #[test]
    fn irq_spinlock_shootdown_poll_prevents_deadlock() {
        use std::sync::{Arc, Barrier};
        static L: IrqSpinLock<u8> = IrqSpinLock::new("test_shootdown", LockRank::HeapAlloc, 0);
        smp::test_hooks::set_cpu_id(34);
        smp::test_hooks::set_online_mask((1 << 34) | (1 << 35));
        let start = Arc::new(Barrier::new(2));
        let start_b = Arc::clone(&start);
        let spinner = std::thread::spawn(move || {
            smp::test_hooks::set_cpu_id(35);
            start_b.wait();
            let node = LockNode::new();
            // Spins on L while the main thread holds it; the MCS spin
            // loop's poll_shootdown_if_pending() services the shootdown
            // the holder is waiting on — no deadlock.
            let guard = L.lock(&node);
            let flushes = smp::test_hooks::flush_count();
            drop(guard);
            flushes
        });
        let node = LockNode::new();
        let guard = L.lock(&node);
        start.wait();
        // The spinner is (or is about to be) spinning on L; requesting a
        // shootdown must not deadlock: its spin polls and acks.
        smp::request_shootdown(Some(0x12000));
        drop(guard);
        let remote_flushes = spinner.join().expect("spinner thread");
        assert!(remote_flushes >= 1, "the spinning cpu serviced the shootdown");
    }
}

