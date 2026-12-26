//! Kernel process creation and block/wake hooks. The pager starts through
//! [`kproc_create`]; pipes can use the same registry for blocking and waking.
//!
//! The arch crate registers [`KprocHooks`] once during boot before any user
//! process or kernel worker starts.  Safe Rust only (mounted under
//! `#[forbid(unsafe_code)]` in `port/src/lib.rs`).

use crate::mcslock::{Lock, LockNode};

/// Entry function for a kernel process; a kernel process never returns.
pub type KprocEntry = fn() -> !;

/// Arch callback that allocates and enqueues a kernel-only process.
pub type KprocCreateFn = fn(&str, KprocEntry) -> Result<u64, &'static str>;

/// Architecture hooks backing kernel-process creation, blocking, waking, and
/// timed sleep — registered once during boot before the first user process or
/// kernel worker runs.
#[derive(Clone, Copy)]
pub struct KprocHooks {
    /// PID of the calling process (user or kernel).
    pub current: fn() -> u64,
    /// Park the calling context (`ProcState::Blocked`, `blocked_in_kernel`)
    /// until woken.  Callers with a subsystem wait condition must arm the
    /// lost-wakeup seam (`port::smp::prepare_block()`) before publishing their
    /// waiter registration.
    pub block: fn(),
    /// Like `block`, with a timeout in scheduler ticks. Never prepares again.
    pub block_for: fn(u64),
    /// Ready the given PIDs (marking `wake_pending` and enqueueing on the run
    /// queue).
    pub wake: fn(&[u64]),
    /// True when a posted note interrupts a blocking user syscall (always
    /// `false` for a kernel process).
    pub note_pending: fn() -> bool,
    /// Timed sleep for at least `ms` milliseconds (`Proc::sleep_until`),
    /// wakeable early by [`wake`].
    pub sleep_ms: fn(u64),
    /// Give the CPU to queued work and come back Ready (sys_sleep(0)'s
    /// reschedule); a no-op for a kernel process.  The caller holds no
    /// spin lock.
    pub yield_now: fn(),
    /// Create and enqueue a kernel-only process (process-table slot, kernel
    /// stack from the arena, kernel-half-only page table, `is_kproc = true`,
    /// no fds, no user segments, seeded to `entry`).  Returns its PID.
    pub create: KprocCreateFn,
}

static HOOKS: Lock<Option<KprocHooks>> = Lock::new("kproc", None);

/// Register the architecture's kproc/block/wake hooks.  Called once during
/// boot before any user process or kernel worker exists; a second registration
/// panics.
pub fn set_hooks(hooks: KprocHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "kproc: hooks registered twice");
    *guard = Some(hooks);
}

/// Read the registered hooks, if boot has published them.  Shared by
/// `port::devpipe` so pipes and kernel workers use one block/wake registry.
pub(crate) fn hooks() -> Option<KprocHooks> {
    let node = LockNode::new();
    *HOOKS.lock(&node)
}

fn require_hooks() -> Result<KprocHooks, &'static str> {
    hooks().ok_or("kproc: hooks not registered")
}

/// Create and enqueue a kernel process running `entry` on its own kernel stack
/// and a kernel-half-only page table.  Returns its PID.
///
/// A kernel process never returns (enforced by the `!` return type) and has no
/// preopened file descriptors or user segments.
pub fn kproc_create(name: &str, entry: fn() -> !) -> Result<u64, &'static str> {
    let h = require_hooks()?;
    (h.create)(name, entry)
}

/// Spawn the P4A pager-recovery worker (outside trap context).  The worker
/// drains bounded refetch jobs from [`crate::pager_bridge::global_recovery`]
/// and parks/wakes faulting processes through the same block/wake hooks.
pub fn spawn_pager_recovery_worker() -> Result<u64, &'static str> {
    kproc_create("pager-recovery", crate::pager_bridge::pager_recovery_worker_entry)
}

/// Spawn the P5B asynchronous burst-journal drain worker.  It steps registered
/// mounts through [`crate::burst::step_drain_targets`]; ordinary RPCs and the
/// callback pump never wait on it.
pub fn spawn_burst_drain_worker() -> Result<u64, &'static str> {
    kproc_create("burst-drain", crate::burst::burst_drain_worker_entry)
}

/// Spawn the idle-session poller.  It runs `devmnt::poll_sessions` outside the
/// timer tick so callback and reclaim sweeps never allocate in IRQ context.
pub fn spawn_session_poller_worker() -> Result<u64, &'static str> {
    kproc_create("mnt-poll", crate::devmnt::session_poller_entry)
}

/// PID of the calling process (user or kernel).
pub fn current_pid() -> Result<u64, &'static str> {
    let h = require_hooks()?;
    Ok((h.current)())
}

/// Park the calling context until woken through [`wake`].
pub fn block_here() -> Result<(), &'static str> {
    let h = require_hooks()?;
    (h.block)();
    Ok(())
}

/// Ready every process named in `pids`.
pub fn wake(pids: &[u64]) -> Result<(), &'static str> {
    let h = require_hooks()?;
    (h.wake)(pids);
    Ok(())
}

/// True when a posted note is pending on the calling process.
pub fn note_pending() -> Result<bool, &'static str> {
    let h = require_hooks()?;
    Ok((h.note_pending)())
}

/// Park the calling process for at least `ms` milliseconds (or until woken
/// early by [`wake`]).
pub fn sleep_ms(ms: u64) -> Result<(), &'static str> {
    let h = require_hooks()?;
    (h.sleep_ms)(ms);
    Ok(())
}

/// Let queued work run before the caller continues (a long syscall's
/// voluntary preemption point).
pub fn yield_now() -> Result<(), &'static str> {
    let h = require_hooks()?;
    (h.yield_now)();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// Serialize tests that swap the global hook table.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    static LAST_PID: AtomicU64 = AtomicU64::new(0);
    static BLOCK_CALLS: AtomicUsize = AtomicUsize::new(0);
    static WAKE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LAST_WOKEN: AtomicU64 = AtomicU64::new(0);
    static SLEEP_TOTAL_MS: AtomicU64 = AtomicU64::new(0);
    static CREATE_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn swap_hooks(new: Option<KprocHooks>) -> Option<KprocHooks> {
        let node = LockNode::new();
        let mut guard = HOOKS.lock(&node);
        core::mem::replace(&mut *guard, new)
    }

    fn fake_current() -> u64 {
        42
    }
    fn fake_block() {
        BLOCK_CALLS.fetch_add(1, Ordering::Relaxed);
    }
    fn fake_wake(pids: &[u64]) {
        WAKE_CALLS.fetch_add(1, Ordering::Relaxed);
        if let Some(&p) = pids.last() {
            LAST_WOKEN.store(p, Ordering::Relaxed);
        }
    }
    fn fake_note_pending() -> bool {
        false
    }
    fn fake_sleep_ms(ms: u64) {
        SLEEP_TOTAL_MS.fetch_add(ms, Ordering::Relaxed);
    }
    fn fake_create(_name: &str, _entry: fn() -> !) -> Result<u64, &'static str> {
        CREATE_CALLS.fetch_add(1, Ordering::Relaxed);
        let pid = LAST_PID.fetch_add(1, Ordering::Relaxed) + 100;
        Ok(pid)
    }

    fn dummy_kproc_entry() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }

    fn test_hooks() -> KprocHooks {
        KprocHooks {
            current: fake_current,
            block: fake_block,
            block_for: |_| fake_block(),
            wake: fake_wake,
            note_pending: fake_note_pending,
            sleep_ms: fake_sleep_ms,
            yield_now: || {},
            create: fake_create,
        }
    }

    #[test]
    fn kproc_create_block_wake_and_sleep_route_through_registry() {
        let _guard = TEST_LOCK.lock().unwrap();
        let saved = swap_hooks(None);

        // Before registration every call reports an error rather than panicking.
        assert!(kproc_create("pager", dummy_kproc_entry).is_err());
        assert!(block_here().is_err());
        assert!(wake(&[1]).is_err());
        assert!(sleep_ms(1).is_err());

        set_hooks(test_hooks());
        // A second set_hooks panics (single-registration contract).
        let second = std::panic::catch_unwind(|| set_hooks(test_hooks()));
        assert!(second.is_err(), "a second kproc::set_hooks must panic");

        let blocks_before = BLOCK_CALLS.load(Ordering::Relaxed);
        let wakes_before = WAKE_CALLS.load(Ordering::Relaxed);
        let sleep_before = SLEEP_TOTAL_MS.load(Ordering::Relaxed);
        let creates_before = CREATE_CALLS.load(Ordering::Relaxed);

        let pid = kproc_create("pager", dummy_kproc_entry).expect("kproc created");
        assert!(pid >= 100);
        assert_eq!(CREATE_CALLS.load(Ordering::Relaxed), creates_before + 1);
        assert_eq!(current_pid().unwrap(), 42);
        assert!(!note_pending().unwrap());

        block_here().unwrap();
        assert_eq!(BLOCK_CALLS.load(Ordering::Relaxed), blocks_before + 1);

        wake(&[pid]).unwrap();
        assert_eq!(WAKE_CALLS.load(Ordering::Relaxed), wakes_before + 1);
        assert_eq!(LAST_WOKEN.load(Ordering::Relaxed), pid);

        sleep_ms(5).unwrap();
        assert_eq!(SLEEP_TOTAL_MS.load(Ordering::Relaxed), sleep_before + 5);

        swap_hooks(saved);
    }

    #[test]
    fn devpipe_reads_block_wake_hooks_from_kproc_registry() {
        let _guard = TEST_LOCK.lock().unwrap();
        let saved = swap_hooks(Some(test_hooks()));
        // When devpipe has no standalone hooks registered, it resolves its
        // block/wake callbacks directly from kproc's unified registry.
        let ph = crate::devpipe::hooks_for_test().expect("devpipe falls back to kproc");
        assert_eq!((ph.current)(), 42);
        assert!(!(ph.note_pending)());
        swap_hooks(saved);
    }
}
