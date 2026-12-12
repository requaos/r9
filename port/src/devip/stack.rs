//! devip/stack.rs — THE SEAM (D-05; contract §12.1/§12.2): single ownership
//! of the smoltcp `Interface` + `SocketSet` + Device-adapter state, driven
//! by EVENTS ONLY — no periodic polling anywhere (the phase prohibition:
//! a hidden timer poller is a seam rewrite, never a fallback).
//!
//! LOCKING (the load-bearing invariants — netif.rs's documentation
//! discipline):
//!
//! - `STACK` is a `Lock<StackState>` ranked [`LockRank::DevNetStack`] (14)
//!   owning the stack core (SMP-03, D-22, D-26): two CPUs may contend for
//!   a drive, so the single-CPU `BusyCell` fail-fast is gone in favor of
//!   the ranked MCS queue.  The lock is NEVER held across `block()` (the
//!   conv block loops register their waiter, drop every lock, then park),
//!   so a blocked holder can never wedge a spinning contender.
//! - `NET_WAITERS` and `PENDING_WAKES` are [`IrqSpinLock`]s ranked
//!   [`LockRank::NetIrq`] (90): both are touched from the IRQ-side legs
//!   (the tick sweep and the RX retire), so the lock itself masks IRQs on
//!   entry — the single-CPU "syscalls run IRQ-masked, so the cell is
//!   uncontended" invariant is replaced by a per-lock discipline that
//!   holds on two CPUs (D-22).
//! - `Interface::poll` NEVER runs in IRQ context — r9's no-alloc-in-IRQ and
//!   mcslock-LEAF rules hold (RESEARCH Pattern 1's three verified reasons).
//!   The RX-IRQ leg WAKES a devip waiter; the woken SYSCALL context drives.
//! - Wake ALWAYS after guard drop: the waker bridge fires mid-poll with the
//!   STACK lock held (14 < 90, so recording into PENDING_WAKES under STACK
//!   is a legal rank nesting; PENDING_CONVS is lock-free), and the arch
//!   wake hook takes PROC_TABLE — so the bridge only RECORDS
//!   (`note_wake`: a pid into `PENDING_WAKES`, or the conv into
//!   `PENDING_CONVS`); `drive_stack` drains both after the STACK guard
//!   drops (netif.rs's "IRQ-side wake call happens AFTER the guard drops"
//!   rule, verbatim).
//! - No allocation in IRQ context: the tick sweep's `tick_check` touches
//!   only atomics and the fixed-capacity waiter set; socket/frame storage
//!   is allocated at conv/bind time in syscall context.
//!
//! THE THREE DRIVE LEGS (D-05's locked surface):
//!
//! 1. RX-IRQ wake — the ether adapter's RX-pending interest wakes the
//!    registered devip waiter(s); the WOKEN context runs `drive_stack()`
//!    before re-testing its own file-op condition.  On loopback there is no
//!    IRQ: the TX-write loops the packet synchronously and leg 3's poll in
//!    the same file-op context subsumes it (this replaces the donor's
//!    loopback kproc reader).
//! 2. One-shot deadline armed from `poll_at()` — after each drive the next
//!    soft deadline is recorded in `NET_DEADLINE` (TICK UNITS: 1 tick = 1 ms
//!    — the aarch64 generic-timer tick, TICKS_PER_SEC=1000).  The existing
//!    1 ms tick sweep calls `tick_check(now)` (wired in 08-04 beside
//!    `proc::tick_timeouts`): a passed deadline wakes the devip waiters
//!    (they drive from their woken syscall context); with NO registered
//!    waiters it sets `STACK_DEBT` (the idle-stack-debt corner — TCP timers
//!    are soft state, QoS never correctness) and the next devip-dispatched
//!    op drains it via `drain_debt_if_set()`.
//! 3. Local file-op activity — every devip file op that mutates socket
//!    state ends with `drive_stack()` in the same syscall context.
//!
//! THE CLOCK BRIDGE: smoltcp's `Instant::from_millis(ticks())` — the arch's
//! 1 ms tick counter, registered once via `set_clock` (port cannot see the
//! arch's `timer::ticks`; the DevipHooks triple is the devpipe/devether
//! shape VERBATIM, so the tick source gets its own registration point).
//! CNTFRQ is read at runtime arch-side (62.5 MHz TCG / 24 MHz HVF, both
//! measured) — nothing here is hardcoded.
//!
//! The seam's wake precision comes from the per-socket waker bridge
//! (`crate::devip_waker`): smoltcp's one-shot wakers fire mid-poll into
//! `PENDING_CONVS` (a conv's slot: every waiter of the conv wakes) or, for
//! a pid-only slot, `PENDING_WAKES`; convs re-arm + re-register after EVERY
//! wake and re-check `can_recv`/`can_send` (spurious-wake discipline, P-C).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use smoltcp::iface::{Config, Interface, PollIngressSingleResult, SocketHandle, SocketSet};
use smoltcp::socket::tcp;
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpCidr};

use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;
use crate::{MAX_WAITERS, Result, WAKE_BATCH};

use super::phyadapt::{EtherDev, LoopbackDev, StackDev};

// ---------------------------------------------------------------------------
// The two-core shape (contract §12.4 — one smoltcp Interface per bound
// ipifc): the loopback core (`core`, 08-04's field — the host pins' home)
// and the ether core (`ether`, 08-06).  A conv's core is picked at socket
// creation by the address-class demux and recorded on the conv (CoreSel).
// ---------------------------------------------------------------------------

/// Which bound medium's core a conv lives on.  Recorded at connect/
/// announce/bind time via the demux; every later conv op reads it back
/// (a conv's socket handle is valid only in its OWN core's SocketSet).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CoreSel {
    Loopback,
    Ether,
}

/// The address class (contract §12.4): 127/8 (v4-mapped) and ::1 are the
/// loopback class.
pub(crate) fn is_loopback_class(a: &[u8; 16]) -> bool {
    if let Some(v) = super::v4_of(a) {
        return v[0] == 127;
    }
    a[..15].iter().all(|&b| b == 0) && a[15] == 1
}

// ---------------------------------------------------------------------------
// The block/wake hooks (the devpipe/devether shape verbatim) + the tick
// source (its own registration point — port cannot see the arch timer).
// ---------------------------------------------------------------------------

/// The arch-side block/wake hooks (devpipe's PipeHooks / netif's
/// EtherHooks shape): `current` names the calling proc (pid), `block`
/// parks the caller mid-syscall, `wake` readies the listed pids.
#[derive(Clone, Copy)]
pub struct DevipHooks {
    pub current: fn() -> u64,
    pub block: fn(),
    /// Park for at most `ms` milliseconds (a wake may return earlier).
    pub block_timeout: fn(u64),
    pub wake: fn(&[u64]),
    /// The blocking loops' note probe (the donor's notepending check
    /// around sleep): true = a queued note interrupts this read.
    pub note_pending: fn() -> bool,
}

static HOOKS: Lock<Option<DevipHooks>> = Lock::new("devip", None);

/// Register the arch-side hooks.  Called once during boot before any user
/// process exists; a second registration is a boot bug.
pub fn set_hooks(hooks: DevipHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "devip: hooks registered twice");
    *guard = Some(hooks);
}

pub(crate) fn hooks() -> Result<DevipHooks> {
    let node = LockNode::new();
    HOOKS.lock(&node).ok_or("devip: block/wake hooks not registered")
}

static CLOCK: Lock<Option<fn() -> u64>> = Lock::new("devipclock", None);

/// Register the tick source (`aarch64::platform::timer::ticks` — 1 tick =
/// 1 ms).  Called once during boot; a second registration is a boot bug.
pub fn set_clock(f: fn() -> u64) {
    let node = LockNode::new();
    let mut guard = CLOCK.lock(&node);
    assert!(guard.is_none(), "devip: clock registered twice");
    *guard = Some(f);
}

/// The current tick count (1 tick = 1 ms), for the timed read paths.
pub(crate) fn now_ticks() -> u64 {
    ticks_now()
}

/// The current tick count (1 tick = 1 ms).
fn ticks_now() -> u64 {
    let node = LockNode::new();
    let guard = CLOCK.lock(&node);
    let Some(f) = *guard else { panic!("devip: clock not registered") };
    f()
}

/// The Instant bridge: `Instant::from_millis(ticks())` — 1 tick = 1 ms
/// (TICKS_PER_SEC=1000 arch-side), CNTFRQ runtime-read, never hardcoded.
pub(crate) fn instant_now() -> Instant {
    Instant::from_millis(ticks_now() as i64)
}

/// The raw tick count for seeding conv.rs's local-port PRNG (the
/// donor's nrand role — the port crate cannot see the arch timer, so
/// the seam exposes its registered clock).
pub(crate) fn ticks_for_seed() -> u64 {
    ticks_now()
}

/// Instant → tick units (1 tick = 1 ms).
fn instant_to_ticks(at: Instant) -> u64 {
    at.total_millis() as u64
}

// ---------------------------------------------------------------------------
// The fixed-capacity pid sets (netif.rs's WaitSet shape): one waiter per
// proc, sized by the shared MAX_WAITERS const to the live proc table on
// both arches (512 by default, 2,048 under dev_churn, compile-time
// asserted against MAX_PROCS).  pid 0 marks an empty slot.  NO allocation
// ANYWHERE — the IRQ-side tick sweep and the waker bridge move pids
// through a small WAKE_BATCH stack buffer.
// ---------------------------------------------------------------------------

pub(crate) struct WaitSet {
    pids: [u64; MAX_WAITERS],
    /// Registrations dropped because the set was full (WR-05's loud
    /// arm: counted + reported, never silent).
    dropped: u64,
}

impl WaitSet {
    pub(crate) const fn new() -> WaitSet {
        WaitSet { pids: [0; MAX_WAITERS], dropped: 0 }
    }
    pub(crate) fn register(&mut self, pid: u64) {
        if pid == 0 || self.pids.contains(&pid) {
            return;
        }
        if let Some(slot) = self.pids.iter_mut().find(|p| **p == 0) {
            *slot = pid;
        } else {
            // WR-05: the set is full — count + report, never a silent
            // drop and never a panic.  The caller still blocks and would
            // rely on a wake this set can no longer deliver, so the drop
            // must be VISIBLE (a lost wakeup silently wedges a proc).
            self.dropped += 1;
            crate::println!(
                "devip: waiter set full — registration for pid {pid} dropped (total dropped {})",
                self.dropped
            );
        }
    }
    /// Drain up to `out.len()` pids starting at `*cursor`, clearing each
    /// drained slot and advancing `*cursor` monotonically toward
    /// `MAX_WAITERS`.
    pub(crate) fn take_from(&mut self, cursor: &mut usize, out: &mut [u64]) -> usize {
        let mut n = 0;
        while *cursor < self.pids.len() && n < out.len() {
            let p = &mut self.pids[*cursor];
            *cursor += 1;
            if *p != 0 {
                out[n] = *p;
                *p = 0;
                n += 1;
            }
        }
        n
    }
    /// Drain the set into `out` from index 0 — returns the count; every
    /// drained slot clears.
    #[cfg(test)]
    pub(crate) fn take(&mut self, out: &mut [u64]) -> usize {
        let mut cursor = 0;
        self.take_from(&mut cursor, out)
    }
    /// Clear every slot without a stack buffer (test reset).
    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.pids.fill(0);
    }
    /// Remove one pid (CR-07/17-07: the block-loop EXIT path's arm — the
    /// deregister counterpart register never had).  A pid not present is
    /// a no-op (a wake already drained it and the loop never re-blocked).
    pub(crate) fn remove(&mut self, pid: u64) {
        if pid == 0 {
            return;
        }
        if let Some(slot) = self.pids.iter_mut().find(|p| **p == pid) {
            *slot = 0;
        }
    }
    /// The full-arm drop count (WR-05's loud observable; 0 whenever
    /// capacity held).
    #[cfg(test)]
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// Drain `set` in [`WAKE_BATCH`] stack chunks, dropping the `IrqSpinLock`
/// before every wake call.  Returns whether at least one pid was woken.
pub(crate) fn drain_and_wake(set: &IrqSpinLock<WaitSet>) -> bool {
    let mut pids = [0u64; WAKE_BATCH];
    let mut cursor = 0;
    let mut woke_any = false;
    let mut cached_hooks = None;
    while cursor < MAX_WAITERS {
        let n = {
            let node = LockNode::new();
            set.lock(&node).take_from(&mut cursor, &mut pids)
        };
        if n > 0 {
            woke_any = true;
            if cached_hooks.is_none() {
                cached_hooks = hooks().ok();
            }
            if let Some(h) = cached_hooks {
                (h.wake)(&pids[..n]);
            }
        }
    }
    woke_any
}

/// Pids blocked in devip file ops — the timer leg's wake set (the tick
/// sweep wakes them so a SYSCALL context drives the stack; poll never runs
/// in IRQ context).  SMP-03 (D-22, D-26): an IrqSpinLock at NetIrq (90),
/// so a 2-CPU IRQ/syscall overlap serializes through the lock instead of
/// tripping the old single-CPU BusyCell.
static NET_WAITERS: IrqSpinLock<WaitSet> =
    IrqSpinLock::new("net_waiters", LockRank::NetIrq, WaitSet::new());

/// Pids whose per-socket wakers fired mid-poll.  The bridge records here
/// (never the wake hook directly); `drive_stack` drains after the STACK
/// guard drops.  SMP-03: IrqSpinLock at NetIrq (90) — recorded mid-poll
/// with STACK (14) held, a legal 14 < 90 nesting (D-26).
static PENDING_WAKES: IrqSpinLock<WaitSet> =
    IrqSpinLock::new("pending_wakes", LockRank::NetIrq, WaitSet::new());

/// "No conv" in a `WakeSlot`: a pid-only slot (the test statics).
pub const NO_CONV: u64 = u64::MAX;

/// A conv as a `WakeSlot` names it: the protocol's table index above the
/// conv's id.
pub(crate) fn conv_key(p: super::conv::Proto, id: usize) -> u64 {
    debug_assert!(id < super::conv::NCONV);
    (p.index() << 32) | id as u64
}

/// The convs whose socket wakers fired mid-poll: one bit per conv, a word
/// per protocol's table.  Lock-free — recorded mid-poll with STACK held,
/// so there is no lock to nest — and swapped whole by the drain
/// (`drain_pending_convs`).
static PENDING_CONVS: [AtomicU64; super::conv::Proto::ALL.len()] =
    [const { AtomicU64::new(0) }; super::conv::Proto::ALL.len()];
const _: () = assert!(super::conv::NCONV <= 64);

/// The waker bridge's record entry (called from `devip_waker`'s vtable,
/// mid-poll with the STACK lock held — recording only, never the hook).
/// A pid-only slot's wake is the pid's; a conv's slot names the conv, and
/// the wake is the conv's — EVERY waiter of it: the slot holds the last
/// waiter to block, and a pid-only wake left the others asleep (two
/// readers on one conversation, the first never returned — 2026-12-05).
pub(crate) fn note_wake(pid: u64, conv: u64) {
    if conv == NO_CONV {
        let node = LockNode::new();
        PENDING_WAKES.lock(&node).register(pid);
    } else {
        let table = (conv >> 32) as usize;
        let id = (conv & 0xffff_ffff) as usize;
        PENDING_CONVS[table].fetch_or(1u64 << id, Ordering::Release);
    }
}

/// Wake every waiter of each conv whose socket waker fired — after the
/// STACK guard drops (the hook takes PROC_TABLE; `wake_conv` takes TABLES
/// a chunk at a time and never holds it across the hook).  A conv with no
/// registered waiter has nothing to wake; its bit clears all the same.
pub(crate) fn drain_pending_convs() {
    for (table, bits) in PENDING_CONVS.iter().enumerate() {
        let mut pending = bits.swap(0, Ordering::AcqRel);
        while pending != 0 {
            let id = pending.trailing_zeros() as usize;
            pending &= pending - 1;
            if let Some(p) = super::conv::Proto::from_index(table as u64) {
                super::conv::wake_conv(p, id);
            }
        }
    }
}

/// Register a blocked devip waiter (the conv's block path registers BEFORE
/// `block()`; the 2-CPU lost-wakeup discipline is `prepare_block` before
/// registration + the arch `block()`'s `wake_pending` check — see
/// `port/src/devip/conv.rs`'s `WaitPids::register`).
pub fn register_net_waiter(pid: u64) {
    let node = LockNode::new();
    NET_WAITERS.lock(&node).register(pid);
}

/// Remove a pid from the devip waiter set — the block-loop EXIT path's
/// arm (CR-07/17-07: register_net_waiter had eleven call sites and NO
/// deregister counterpart, so stale registrations survived loop exits —
/// the drain-all wake set then carried pids of procs blocked in OTHER
/// subsystems (spurious kicks on every RX/tick wake) and of exited
/// procs.  The sem machinery's own register/deregister pairing —
/// CR-03's fix precedent — brought to devip).  Syscall context only
/// (the loops' exit paths); the lock discipline of register applies
/// unchanged.
pub fn deregister_net_waiter(pid: u64) {
    let node = LockNode::new();
    NET_WAITERS.lock(&node).remove(pid);
}

/// A scoped NET_WAITERS membership: registers the CURRENT pid at
/// construction and deregisters on DROP — the exit-path counterpart
/// the block loops' per-iteration registers need, so the drain-all
/// wake set is EXACTLY the set of pids currently inside a devip
/// blocking path.  The per-block `register_net_waiter` calls inside
/// the loops stay verbatim (a wake DRAINS the set — every re-block
/// re-registers; the block/wake discipline is preserved untouched);
/// registration is idempotent (WaitSet::register drops duplicates), so
/// the scope's construction-time register is belt-and-braces.  The
/// Drop fires on EVERY exit path — returns and `?` errors alike —
/// which is exactly the coverage the eleven hand-written loop exits
/// could not each be trusted to remember.
pub struct NetWaiterScope {
    pid: u64,
}

impl NetWaiterScope {
    /// Resolve the current pid through the hooks and register it.
    pub fn enter() -> Result<NetWaiterScope> {
        let pid = (hooks()?.current)();
        register_net_waiter(pid);
        Ok(NetWaiterScope { pid })
    }
}

impl Drop for NetWaiterScope {
    fn drop(&mut self) {
        deregister_net_waiter(self.pid);
    }
}

// ---------------------------------------------------------------------------
// The one-shot deadline + the stack-debt flag (D-05 leg 2 + the idle
// corner).
// ---------------------------------------------------------------------------

/// The disarmed sentinel for `NET_DEADLINE` (a deadline of "never").
pub const DEADLINE_DISARMED: u64 = u64::MAX;

/// The armed one-shot deadline, in TICK units (1 tick = 1 ms).  Armed from
/// `poll_at()` at the end of every drive; disarmed when smoltcp has no
/// pending timers.  The aarch64 1 ms tick sweep reads it (08-04 wires the
/// call into `timer.rs::tick()`).
pub static NET_DEADLINE: AtomicU64 = AtomicU64::new(DEADLINE_DISARMED);

/// The currently armed deadline (None = disarmed).
pub fn net_deadline() -> Option<u64> {
    match NET_DEADLINE.load(Ordering::Acquire) {
        DEADLINE_DISARMED => None,
        t => Some(t),
    }
}

/// A link-state change is pending: the devip poller flushes the address-
/// dependent caches and drives before the next idle park.
static LINK_DEBT: AtomicBool = AtomicBool::new(false);

/// The devip poller kproc (0 = not spawned), its enable latch and the
/// wake flag that closes the check-then-park window.
static POLLER_PID: AtomicU64 = AtomicU64::new(0);
static POLLER_ENABLED: AtomicBool = AtomicBool::new(false);
static POLLER_WAKE: AtomicBool = AtomicBool::new(false);

/// The stack-debt flag: set when the deadline fires with NO registered
/// waiters (the idle corner — nothing is blocked, so nothing would drive
/// the retransmit).  The next devip-dispatched op drains it.
pub static STACK_DEBT: AtomicBool = AtomicBool::new(false);

/// Mark a link-state change.  IRQ-safe: atomics only, then the poller
/// wake.  The flush/drive runs in the poller's kernel context.
pub fn link_changed() {
    LINK_DEBT.store(true, Ordering::Release);
    wake_poller();
}

/// Spawn the devip poller on the first ether bind and enable it.
pub fn ensure_poller() {
    POLLER_ENABLED.store(true, Ordering::Release);
    if POLLER_PID.load(Ordering::Acquire) == 0 {
        if let Ok(pid) = crate::kproc::kproc_create("devip-poll", devip_poller) {
            POLLER_PID.store(pid, Ordering::Release);
        }
    }
    wake_poller();
}

/// Park the poller on unbind (a later bind re-enables and wakes it).
pub fn stop_poller() {
    POLLER_ENABLED.store(false, Ordering::Release);
    wake_poller();
}

fn wake_poller() {
    let pid = POLLER_PID.load(Ordering::Acquire);
    if pid == 0 || !POLLER_ENABLED.load(Ordering::Acquire) {
        STACK_DEBT.store(true, Ordering::Release);
        return;
    }
    POLLER_WAKE.store(true, Ordering::Release);
    let _ = crate::kproc::wake(&[pid]);
}

#[cfg(test)]
pub(crate) fn drain_link_debt_for_test() {
    drain_link_debt();
}

fn drain_link_debt() {
    if !LINK_DEBT.swap(false, Ordering::AcqRel) {
        return;
    }
    {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        if let Some(core) = guard.ether.as_mut() {
            // update_ip_addrs flushes smoltcp's neighbor cache; the empty
            // closure leaves the address list unchanged.
            core.iface.update_ip_addrs(|_| {});
        }
    }
    super::arp::flush_all();
}

/// The idle-guest poller: on every RX/deadline/link wake it flushes
/// address-dependent state, drains the debt and drives the stack in a
/// kernel context.  It parks on the kproc block/wake seam when idle.
fn devip_poller() -> ! {
    loop {
        POLLER_WAKE.store(false, Ordering::Release);
        if !POLLER_ENABLED.load(Ordering::Acquire) {
            let _ = crate::kproc::block_here();
            continue;
        }
        drain_link_debt();
        drain_debt_if_set();
        drive_stack();
        if !POLLER_WAKE.load(Ordering::Acquire) {
            let _ = crate::kproc::block_here();
        }
    }
}

/// The timer leg's tick-sweep entry (08-04 wires it into the 1 ms tick):
/// when the armed deadline has passed, wake the devip waiters — the WOKEN
/// contexts drive the stack (poll NEVER runs in IRQ context).  With no
/// registered waiters, set the stack-debt flag instead.  Re-arms happen at
/// the end of the woken/draining drive.
pub fn tick_check(now_ticks: u64) {
    let Some(deadline) = net_deadline() else { return };
    if now_ticks < deadline {
        return;
    }
    if !drain_and_wake(&NET_WAITERS) {
        STACK_DEBT.store(true, Ordering::Release);
        wake_poller();
    }
}

/// D-05 leg 1's IRQ-side entry (08-06): the virtio-net RX retire's wake,
/// called from pci.rs's virtio_net_irq right after the rx_ingress demux
/// (cfg(dev_ip)-gated there).  Snapshots (drains) the devip waiter set and
/// wakes it AFTER the guard drop — the woken SYSCALL contexts run
/// drive_stack() (poll NEVER runs in IRQ context — the no-alloc-in-IRQ and
/// mcslock-LEAF invariants).  A WAKE, never a poll.  With no registered
/// waiters, sets the stack-debt flag (the unsolicited-frame corner — the
/// next devip-dispatched op drains it via drain_debt_if_set).
///
/// IRQ-context discipline (the tick_check sibling shape): NET_WAITERS is
/// an IrqSpinLock (NetIrq 90) — the lock's own IRQ mask/restore serializes
/// the IRQ against any syscall holder on either CPU (D-22); no other port
/// lock is taken; the wake hook (PROC_TABLE) runs after the guard drops.
pub fn note_rx_pending() {
    if !drain_and_wake(&NET_WAITERS) {
        STACK_DEBT.store(true, Ordering::Release);
        wake_poller();
    }
}

/// Drain the stack-debt flag: if a deadline fired while nobody was
/// blocked, drive the stack now (the next devip-dispatched op's first
/// move — the call site lands with the syscall arms in 08-04).  Returns
/// whether a debt was drained.
pub fn drain_debt_if_set() -> bool {
    if STACK_DEBT.swap(false, Ordering::AcqRel) {
        drive_stack();
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// The single-ownership stack core.
// ---------------------------------------------------------------------------

/// One bound medium's stack: the smoltcp Interface (one per bound ipifc —
/// contract §12.4), its SocketSet, and its Device adapter.
pub struct StackCore {
    pub iface: Interface,
    pub sockets: SocketSet<'static>,
    pub dev: StackDev,
    /// The close-linger list (the donor's closeconv → tcpclose shape: a
    /// tcp conv's last close() SEQUENCES the FIN but the tcb — here, the
    /// socket — must live until the close handshake completes/ages out,
    /// or the FIN and any queued TX tail never reach the wire).  A closed
    /// conv's socket parks here (still IN `sockets`, so poll_at's timers
    /// and the poll legs keep driving it); drive_stack reaps the entry
    /// once the socket reaches State::Closed.  The list dies WITH the
    /// core (an unbind drops both), so an entry's handle can never name
    /// a successor core's SocketSet.
    pub(crate) linger: Vec<SocketHandle>,
}

/// The Ethernet EUI-64 link-local address for `mac` (`fe80::/64`).
fn link_local_addr(mac: [u8; 6]) -> [u8; 16] {
    let mut addr = [0u8; 16];
    addr[0] = 0xfe;
    addr[1] = 0x80;
    addr[8] = mac[0] ^ 0x02;
    addr[9] = mac[1];
    addr[10] = mac[2];
    addr[11] = 0xff;
    addr[12] = 0xfe;
    addr[13] = mac[3];
    addr[14] = mac[4];
    addr[15] = mac[5];
    addr
}

#[cfg(test)]
pub(crate) fn link_local_addr_for_test(mac: [u8; 6]) -> [u8; 16] {
    link_local_addr(mac)
}

/// Install the link-local address once (idempotent across a re-bind).
fn add_link_local(iface: &mut Interface, mac: [u8; 6]) {
    let addr = link_local_addr(mac);
    iface.update_ip_addrs(|addrs| {
        let present = addrs.iter().any(|a| {
            matches!(a, IpCidr::Ipv6(c) if c.address().octets()[..2] == [0xfe, 0x80])
        });
        if !present {
            let _ = addrs.push(IpCidr::Ipv6(smoltcp::wire::Ipv6Cidr::new(
                smoltcp::wire::Ipv6Address::from(addr),
                64,
            )));
        }
    });
}

impl StackCore {
    /// Construct the loopback core (the `bind loopback` medium — 08-04's
    /// ipifc path installs it into the seam).
    pub fn new_loopback(dev: LoopbackDev) -> StackCore {
        Self::new(StackDev::Loopback(dev))
    }

    /// Construct the ether core (the `bind ether` medium — 08-06): Config
    /// from the negotiated MAC (devether's published addr — the Interface's
    /// hardware_addr), slaac=false (REQUIREMENTS Out-of-Scope; contract
    /// §12), random_seed from devcons's D-17 DRBG (the kernel-internal
    /// draw — seeding it if this is the first read).
    pub fn new_ether(dev: EtherDev) -> StackCore {
        let mac = dev.mac();
        let mut cfg = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(mac)));
        // "strongly recommended… different on each boot" (docs.rs Config)
        // — the D-17 DRBG's draw (a real CSPRNG seed, vs the loopback
        // era's tick mix).
        cfg.random_seed = crate::devcons::random_u64();
        // RA6/SLAAC acceptance (06-12): the link-local EUI-64 address is
        // installed below; a router advertisement may add a global prefix.
        cfg.slaac = true;
        let mut dev = dev;
        let mut iface = Interface::new(cfg, &mut dev, instant_now());
        add_link_local(&mut iface, mac);
        StackCore { iface, sockets: SocketSet::new(Vec::new()), dev: StackDev::Ether(dev), linger: Vec::new() }
    }

    /// Construct the scripted-test core (host pins only).
    #[cfg(test)]
    pub(crate) fn new_scripted(dev: super::phyadapt::ScriptedDev) -> StackCore {
        Self::new(StackDev::Scripted(dev))
    }

    /// The scripted ETHER core (the 08-06 ether pins' device —
    /// Medium::Ethernet, the snoop live, TX captured).
    #[cfg(test)]
    pub(crate) fn new_scripted_ether(dev: super::phyadapt::ScriptedEtherDev) -> StackCore {
        let mac = dev.mac;
        let mut cfg = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(mac)));
        cfg.random_seed = 0x9e37_79b9_7f4a_7c15;
        cfg.slaac = false;
        let mut dev = dev;
        let iface = Interface::new(cfg, &mut dev, instant_now());
        StackCore { iface, sockets: SocketSet::new(Vec::new()), dev: StackDev::ScriptedEther(dev), linger: Vec::new() }
    }

    fn new(dev: StackDev) -> StackCore {
        let mut dev = dev;
        let mut cfg = Config::new(HardwareAddress::Ip);
        // "strongly recommended… different on each boot" (docs.rs Config);
        // needs no crypto.  The tick counter mixes the boot's wall time in;
        // tests override the clock to 0 and get deterministic ISNs (the
        // pins parse captured frames, never hardcoded sequences).
        cfg.random_seed = ticks_now() ^ 0x9e37_79b9_7f4a_7c15;
        cfg.slaac = false; // Out-of-Scope (REQUIREMENTS; contract §12)
        let iface = Interface::new(cfg, &mut dev, instant_now());
        StackCore { iface, sockets: SocketSet::new(Vec::new()), dev, linger: Vec::new() }
    }
}

/// The seam's owned state: one core per bound medium (contract §12.4).
/// Both are `None` at boot; `bind loopback` / `bind ether` install them.
pub struct StackState {
    /// The loopback core (08-04's single `core` field — the host pins'
    /// `g.core` home; the name stays for the pin surface).
    pub core: Option<StackCore>,
    /// The ether core (08-06).
    pub ether: Option<StackCore>,
}

impl StackState {
    /// The address-class demux (contract §12.4/OQ-5): the loopback class
    /// (127/8, ::1) rides the loopback core; EVERYTHING ELSE rides the
    /// ether core WHEN BOUND — else the loopback core serves it (the
    /// single-core fallback: the 08-04/08-05 loopback gates never bind
    /// ether, so their wildcard announces and any-address connects stay
    /// on the loopback core — byte-identical behavior there).
    pub(crate) fn demux(&self, addr: &[u8; 16]) -> CoreSel {
        if is_loopback_class(addr) {
            CoreSel::Loopback
        } else if self.ether.is_some() {
            CoreSel::Ether
        } else {
            CoreSel::Loopback
        }
    }

    /// The selected core, mutably (None when that medium isn't bound).
    pub(crate) fn core_mut(&mut self, sel: CoreSel) -> Option<&mut StackCore> {
        match sel {
            CoreSel::Loopback => self.core.as_mut(),
            CoreSel::Ether => self.ether.as_mut(),
        }
    }

    /// The selected core, read-only.
    pub(crate) fn core_ref(&self, sel: CoreSel) -> Option<&StackCore> {
        match sel {
            CoreSel::Loopback => self.core.as_ref(),
            CoreSel::Ether => self.ether.as_ref(),
        }
    }
}

/// THE single-ownership stack core lock.  SMP-03 (D-22, D-26): a ranked
/// `Lock` at DevNetStack (14) — beneath the conv TABLES (DevMid 12)'s
/// documented TABLES → STACK nesting and below every lock that may nest
/// under it; never held across `block()` (matching netif.rs's leaf
/// discipline), so two-CPU contention serializes on the MCS queue instead
/// of tripping the old single-CPU BusyCell's fail-fast.  See the module
/// header for the locking invariants.
pub(crate) static STACK: Lock<StackState> =
    Lock::new_ranked("devip_stack", LockRank::DevNetStack, StackState { core: None, ether: None });

/// The explicit per-drive ingress bound (P-D — never an unbounded full
/// `poll()`; docs.rs's own DoS warning).  The adapter queues are bounded by
/// construction (LOOPBACK_Q_CAP / the virtio ring), and the cap keeps the
/// syscall-latency envelope gate-visible.
pub const RX_DRIVE_CAP: usize = 64;

/// The flag-guarded drive counter print (D-13 — devcons-style static
/// flag): when set, each drive_stack completion prints `devip: drive ok
/// <n>`.  Default off; the debug surface for the seam's event flow.
pub static DRIVE_PRINT: AtomicBool = AtomicBool::new(false);
static DRIVE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Set the drive-print flag (debug wiring — the gates never set it).
pub fn set_drive_print(on: bool) {
    DRIVE_PRINT.store(on, Ordering::Relaxed);
}

/// Drive the stack: bounded ingress, egress, maintenance on EACH bound
/// core (08-06's ether core joined the loopback core), then re-arm the
/// one-shot deadline from the EARLIEST of the cores' `poll_at()` — and
/// AFTER the cell drops, wake every pid whose socket waker fired mid-poll.
///
/// Called from exactly the three D-05 legs: the RX-woken context, the
/// deadline-woken context (or the debt drain), and every mutating devip
/// file op.  Never from IRQ context.
pub fn drive_stack() {
    let now = instant_now();
    {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        let mut next: Option<u64> = None; // the earliest armed deadline across the cores
        // Destructure the guard to borrow the two slots disjointly (an
        // array of &mut to both fields would double-borrow `guard`).
        let StackState { core: lb, ether: eth } = &mut *guard;
        for core in [lb, eth].into_iter().flatten() {
            // The ether adapter's staged-TX retry FIRST (a ring-full
            // consume staged one frame; it retries before new work — the
            // gate's traffic never fills the 256-slot ring, so the retry
            // lands on the next drive's timer/file-op/RX-wake leg).
            core.dev.flush_tx();
            // THE LOOPBACK-FEEDBACK LOOP (and the ether queues' drain): a
            // TX on the loopback Device loops the packet INTO the device's
            // RX queue — egress produces ingress work.  Drive until the
            // queue drains (bounded: each round's ingress is capped at
            // RX_DRIVE_CAP and consumes the queue; the queue's own cap
            // bounds the total; the ether leg's queues are ring-bounded
            // the same way — ether TX never loops back, so no feedback
            // cycle exists there).  Without the loop a write's drive would
            // leave the looped packet un-ingested until the NEXT drive —
            // with all procs blocked, that drive never comes (the wedge
            // the 08-04 tracer exists to catch).
            loop {
                // Bounded ingress (P-D): at most RX_DRIVE_CAP packets
                // per round.
                for _ in 0..RX_DRIVE_CAP {
                    match core.iface.poll_ingress_single(now, &mut core.dev, &mut core.sockets) {
                        PollIngressSingleResult::None => break,
                        PollIngressSingleResult::PacketProcessed
                        | PollIngressSingleResult::SocketStateChanged => {}
                    }
                }
                core.iface.poll_egress(now, &mut core.dev, &mut core.sockets);
                if !core.dev.rx_pending() {
                    break;
                }
            }
            core.iface.poll_maintenance(now);
            // The close-linger reap (the donor's tcb-free at the close
            // handshake's end): a conv-closed tcp socket parked in the
            // linger list was driven by the polls above — once it reaches
            // State::Closed (the FIN acked / the close timer aged out —
            // poll_at below keeps the deadline armed while it lingers)
            // removal is safe.  BEFORE the poll_at read so a reaped
            // socket's timers stop counting now.
            {
                let mut i = 0;
                while i < core.linger.len() {
                    let h = core.linger[i];
                    if core.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed {
                        core.sockets.remove(h);
                        core.linger.swap_remove(i);
                    } else {
                        i += 1;
                    }
                }
            }
            if let Some(at) = core.iface.poll_at(now, &core.sockets) {
                let t = instant_to_ticks(at);
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        }
        match next {
            Some(t) => NET_DEADLINE.store(t, Ordering::Release),
            None => NET_DEADLINE.store(DEADLINE_DISARMED, Ordering::Release),
        }
    }
    // Wake AFTER the guard drops — never the wake hook while the lock is
    // held (the hook takes PROC_TABLE).
    drain_and_wake(&PENDING_WAKES);
    drain_pending_convs();
    if DRIVE_PRINT.load(Ordering::Relaxed) {
        let n = DRIVE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        crate::println!("devip: drive ok {n}");
    }
}

// ---------------------------------------------------------------------------
// Host-test seams (crate-internal; compiled only in test builds).
// ---------------------------------------------------------------------------

impl StackCore {
    /// The scripted device (pins only — asserts the core is the scripted one).
    #[cfg(test)]
    pub(crate) fn dev_scripted(&self) -> &super::phyadapt::ScriptedDev {
        match &self.dev {
            #[cfg(test)]
            StackDev::Scripted(d) => d,
            _ => panic!("pin: not a scripted core"),
        }
    }

    /// The scripted device, mutably (the pins push inbound frames).
    #[cfg(test)]
    pub(crate) fn dev_scripted_mut(&mut self) -> &mut super::phyadapt::ScriptedDev {
        match &mut self.dev {
            #[cfg(test)]
            StackDev::Scripted(d) => d,
            _ => panic!("pin: not a scripted core"),
        }
    }
}

/// Install a fresh stack core for a pin, resetting the seam's global flags
/// and wake sets (the devether_tests publish-once discipline: the pins
/// serialize through a test lock and each gets a clean seam).  The ether
/// slot clears too (a pin never inherits a sibling pin's ether core).
#[cfg(test)]
pub(crate) fn install_test_stack(core: StackCore) {
    {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        guard.core = Some(core);
        guard.ether = None;
    }
    NET_DEADLINE.store(DEADLINE_DISARMED, Ordering::Release);
    STACK_DEBT.store(false, Ordering::Release);
    {
        let node = LockNode::new();
        PENDING_WAKES.lock(&node).clear();
    }
    for bits in PENDING_CONVS.iter() {
        bits.store(0, Ordering::Release);
    }
    {
        let node = LockNode::new();
        NET_WAITERS.lock(&node).clear();
    }
}

/// Install the ETHER core for a pin (08-6 — the two-core pins: the demux
/// table + the scripted ether device's drives).  The loopback core from
/// install_test_stack stays.
#[cfg(test)]
pub(crate) fn install_test_ether(core: StackCore) {
    let node = LockNode::new();
    let mut guard = STACK.lock(&node);
    guard.ether = Some(core);
}

/// Whether the ETHER core is bound (a mesh listener must announce on it,
/// never on the loopback fallback).
pub fn ether_bound() -> bool {
    let node = LockNode::new();
    STACK.lock(&node).ether.is_some()
}

/// Enter the stack lock (pin surgery on the core under the real ownership
/// discipline — the pins drive the seam's actual lock, never a side copy).
/// The lock is a static; the guard borrows a per-call LEAKED LockNode (the
/// pins' pre-existing `'static` guard shape survives the BusyCell → Lock
/// conversion — the smp.rs test_hooks leak precedent).
#[cfg(test)]
pub(crate) fn enter_stack() -> crate::mcslock::LockGuard<'static, StackState> {
    STACK.lock(alloc::boxed::Box::leak(alloc::boxed::Box::new(LockNode::new())))
}

// ---------------------------------------------------------------------------
// The accept pool (contract §12.3; Pitfall P-A).
// ---------------------------------------------------------------------------

/// The devip-exact accept-pool depth (devip `Maxincall`, contract §12.3):
/// 128 members × (2048 + 2048)-byte socket buffers = 512 KiB per announced
/// conv, allocated AT announce.  The pool manager's depth is a parameter so
/// the host pins run test-scaled pools — the demux shape is
/// depth-independent.
pub const ACCEPT_POOL_DEPTH: usize = 128;

/// The TCP socket buffer size per pool member (contract §12.3).
pub const POOL_SOCK_BUF: usize = 2048;

/// The accept pool: smoltcp has NO listen backlog — excess SYNs to a
/// listening socket are RSTed (docs.rs verbatim) — so devip's Maxincall
/// incall queue maps onto N smoltcp sockets all `listen(port)`.  smoltcp's
/// `accepts()` lets the FIRST still-Listen member absorb each SYN (its
/// tuple is unset); the tuple binds on the SynReceived transition, so the
/// next SYN falls through to the next member.  The listen-file open pops
/// the oldest connected member and the pool refills.
///
/// The pool's ops enter the STACK cell themselves (short acquisitions;
/// never hold the cell across a pool op).
pub struct AcceptPool {
    members: Vec<SocketHandle>,
    port: u16,
    depth: usize,
    /// The core the pool's sockets live in (the announcing conv's demux
    /// — 08-06's two-core seam: a pool is valid only in its own core's
    /// SocketSet).
    sel: CoreSel,
}

impl AcceptPool {
    /// devip's `announce <port>`: allocate `depth` listening sockets
    /// (production callers pass ACCEPT_POOL_DEPTH) in the demuxed core.
    /// On a mid-allocation failure the partial pool is torn down — no
    /// half-announced conv.
    pub(crate) fn announce(depth: usize, port: u16, sel: CoreSel) -> Result<AcceptPool> {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        let core = guard.core_mut(sel).ok_or("devip: no bound medium")?;
        let mut members = Vec::with_capacity(depth);
        for _ in 0..depth {
            match Self::spawn_listener(core, port) {
                Ok(h) => members.push(h),
                Err(e) => {
                    for h in members {
                        core.sockets.remove(h);
                    }
                    return Err(e);
                }
            }
        }
        Ok(AcceptPool { members, port, depth, sel })
    }

    /// Pop the OLDEST pool member that has left Listen (an incoming call
    /// landed — SynReceived and beyond).  devip's listen-file open consumes
    /// the returned handle's conv; the caller refills the pool after.
    /// Members whose handshake died mid-way (RST → Closed) are PRUNED here
    /// (they can never materialize; the slot returns to the pool via the
    /// caller's refill).
    pub fn take_connected(&mut self) -> Option<SocketHandle> {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        let core = guard.core_mut(self.sel)?;
        self.prune_closed(core);
        let pos = self.members.iter().position(|&h| {
            let s = core.sockets.get::<tcp::Socket>(h);
            s.state() != tcp::State::Listen && s.is_open()
        })?;
        Some(self.members.remove(pos))
    }

    /// Top the pool back up to its depth with fresh Listen sockets (after
    /// pruning dead members — a SYN RSTed mid-handshake leaves a Closed
    /// socket that must not count against the depth).
    pub fn refill(&mut self) -> Result<()> {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        let core = guard.core_mut(self.sel).ok_or("devip: no bound medium")?;
        self.prune_closed(core);
        while self.members.len() < self.depth {
            let h = Self::spawn_listener(core, self.port)?;
            self.members.push(h);
        }
        Ok(())
    }

    /// Remove fully-Closed members from the pool and the SocketSet (the
    /// T-08-09 hygiene: an RSTed half-open never occupies a pool slot
    /// forever).
    fn prune_closed(&mut self, core: &mut StackCore) {
        let mut i = 0;
        while i < self.members.len() {
            let h = self.members[i];
            if core.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed {
                core.sockets.remove(h);
                self.members.remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Tear the pool down: abort every member (RST where a handshake is in
    /// flight; Listen members close silently) and remove the sockets from
    /// the seam's SocketSet.  A dropped pool NEVER leaves live sockets
    /// behind.  (The donor's listener close FINs its in-progress incall
    /// convs; the abort-instead is a recorded mapping corner — an unpopped
    /// member has no conv to carry a graceful close.)
    pub fn teardown(mut self) {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        if let Some(core) = guard.core_mut(self.sel) {
            for h in self.members.drain(..) {
                core.sockets.get_mut::<tcp::Socket>(h).abort();
                core.sockets.remove(h);
            }
        }
    }

    /// Allocate one listening pool member: 2048/2048 buffers (contract
    /// §12.3) and hop limit 255 (contract §12.8 — devip's MAXTTL; smoltcp's
    /// 64 default must never leak).
    ///
    /// 19-02 (D-08, CR-03): the DONOR's TCP shape — no Nagle, no delayed
    /// ACK — mirrored from `tcp_socket` (18-07) exactly.  A pool member is
    /// the accepted connection's socket FOR LIFE (take_connected hands
    /// the handle to the listen-file conv; nothing re-defaults at accept
    /// time), so the member's options are the announced connection's
    /// options: under the stock defaults a >POOL_SOCK_BUF bulk write into
    /// the announced connection (exportfs into tcp17010, a secstore PUT)
    /// parks forever in tcp_write_data's send arm — the peer's delayed
    /// pure ACK only egresses in a post-deadline drive, and a fully
    /// parked venue runs none.  Nothing else changes (buffers, hop limit,
    /// listen order stay).  Pinned by `tcp_pool_members_carry_the_donor_tcp_shape`,
    /// `tcp_accepted_connection_keeps_the_donor_shape_for_life`, and the
    /// WR-04 bulk-drain leg
    /// `tcp_announced_connection_bulk_write_round_trips`.
    fn spawn_listener(core: &mut StackCore, port: u16) -> Result<SocketHandle> {
        let mut s = tcp::Socket::new(
            tcp::SocketBuffer::new(alloc::vec![0; POOL_SOCK_BUF]),
            tcp::SocketBuffer::new(alloc::vec![0; POOL_SOCK_BUF]),
        );
        s.set_hop_limit(Some(255));
        s.set_nagle_enabled(false);
        s.set_ack_delay(None);
        s.listen(port).map_err(|_| "devip: listen failed")?;
        Ok(core.sockets.add(s))
    }

    /// The pool's current members (the listen open arms their recv wakers
    /// on the parked pid; the pins assert on the set).
    pub(crate) fn members(&self) -> &[SocketHandle] {
        &self.members
    }

    /// Count of members still in Listen (pin assertions).
    #[cfg(test)]
    pub(crate) fn listening_count(&self) -> usize {
        let node = LockNode::new();
        let mut guard = STACK.lock(&node);
        let Some(core) = guard.core_mut(self.sel) else { return 0 };
        self.members
            .iter()
            .filter(|&&h| core.sockets.get::<tcp::Socket>(h).state() == tcp::State::Listen)
            .count()
    }

    /// All members in Listen (pin assertions).
    #[cfg(test)]
    pub(crate) fn all_listening(&self) -> bool {
        !self.members.is_empty() && self.listening_count() == self.members.len()
    }
}
