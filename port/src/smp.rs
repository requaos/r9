//! Portable SMP coordination for r9 (SMP-02, SMP-07, SMP-12; D-22, D-25,
//! D-26, D-31): the per-CPU architecture hook boundary, the documented
//! lock-rank table with debug/gate assertions, the per-CPU progress
//! watchdog, and the lock-free TLB shootdown coordinator.
//!
//! # The SmpArch boundary (SMP-02, D-25)
//!
//! Everything architecture-specific the portable SMP core needs is one
//! [`SmpArch`] vtable of plain function pointers, registered once during
//! single-CPU early boot by the arch crate (`TPIDR_EL1` per-CPU access on
//! aarch64, `%gs:0` `Mach` on x86_64) through
//! [`register_arch`].  Before registration every hook is a safe single-CPU
//! default: cpu 0, one online cpu, no-op IRQ mask/restore, no-op IPIs, no
//! TLB flush, a frozen tick counter, no-op [`prepare_block`].  Host tests
//! override cpu id / ticks / IRQ state / online mask per thread (the
//! `#[cfg(test)] thread_local!` pattern of `aarch64/src/fpu.rs:201-210`),
//! so the lock ranker, the watchdog and the shootdown coordinator run
//! multi-threaded under `cargo test -p port` with zero arch dependencies.
//!
//! # The lock-rank table (SMP-12, D-26)
//!
//! `IrqSpinLock` and `Lock::new_ranked` use [`LockRank`]; `Lock::new`
//! is unranked. A CPU takes ranked locks only in strictly increasing rank
//! order.  In `#[cfg(debug_assertions)]` builds (dev, test and the gate
//! profiles) [`rank_before_acquire`] panics naming BOTH the held and the
//! requested lock when the order is violated, and the per-CPU progress
//! watchdog ([`watchdog_check_all`]) names a stuck cpu, the lock it waits
//! on and that lock's owner cpu, so a deadlock is a named failure and not
//! a gate timeout.  Release builds compile the rank stack and the watchdog
//! out completely: every entry point is an `#[inline(always)]` no-op, the
//! per-cpu state does not exist, and no Cargo feature or custom cfg is
//! declared (no `unexpected_cfgs`).
//!
//! # The shootdown coordinator (SMP-07, Pitfall 1)
//!
//! r9 runs kernel syscalls with IRQs masked, so a cpu waiting for a remote
//! TLB-shootdown IPI ack while holding a lock deadlocks against a remote
//! cpu spinning on that same lock — the spinner cannot take the IPI.  The
//! coordinator is therefore lock-free on the service side:
//! [`request_shootdown`] publishes a generation + target VA and waits for
//! every other online cpu's ack, while [`poll_shootdown_if_pending`] —
//! called inside BOTH `MCSLock` and `IrqSpinLock` spin loops
//! (`port/src/mcslock.rs`) — services a pending request inline from any
//! IRQ-masked spin.  The request path spins on the claim with
//! `poll_shootdown_if_pending` in its loop, so two racing initiators
//! cannot wedge each other either, and the claim holds the target VA
//! stable until every online cpu has acked the generation it belongs to.

use core::hint;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::mcslock::OnceStatic;

/// The most cpus the portable SMP core covers (D-23: never hard-code 2).
/// Per-cpu state is indexed by `SmpArch::current_cpu_id`; a cpu id at or
/// beyond MAX_CPUS is a loud panic, never another cpu's slot.
pub const MAX_CPUS: usize = 64;

// ---------------------------------------------------------------------------
// SmpArch: the per-CPU architecture hook boundary (SMP-02, D-25).
// ---------------------------------------------------------------------------

/// The architecture hooks the portable SMP core needs, one vtable of plain
/// function pointers registered by the arch crate before CPU 1 starts
/// (D-25: each arch crate supplies only CPU start, per-CPU register access
/// and the IPI; everything else lives here in `port/`).
pub struct SmpArch {
    /// The calling cpu's index (0..MAX_CPUS).
    pub current_cpu_id: fn() -> usize,
    /// The number of cpus currently online (dense 0..n).
    pub num_online_cpus: fn() -> usize,
    /// Save the IRQ state and mask interrupts; the returned value is
    /// opaque and pairs with `irq_restore`.
    pub irq_save_disable: fn() -> usize,
    /// Restore the IRQ state saved by `irq_save_disable`.
    pub irq_restore: fn(usize),
    /// Send the reschedule IPI to a remote cpu.
    pub send_resched_ipi: fn(usize),
    /// Send the TLB-shootdown IPI to a remote cpu.
    pub send_shootdown_ipi: fn(usize),
    /// Flush the calling cpu's TLB: None = full flush, Some(va) = the one
    /// page.
    pub local_tlb_flush: fn(Option<usize>),
    /// A monotonic tick counter (the arch timer), for the watchdog.
    pub ticks: fn() -> u64,
    /// A monotonic cycle counter (TSC / CNTPCT_EL0 / `rdtime`), for the
    /// SMP-14 load, idle and interrupt accounting.  Only differences
    /// matter, so no frequency is needed.
    pub cycles: fn() -> u64,
    /// Prepare the calling cpu's current proc to block (the SMP-03
    /// lost-wakeup seam; the proc-side wake_pending work lands with the
    /// scheduler plans).
    pub prepare_block: fn(),
}

fn default_current_cpu_id() -> usize {
    0
}
fn default_num_online_cpus() -> usize {
    1
}
fn default_irq_save_disable() -> usize {
    0
}
fn default_irq_restore(_saved: usize) {}
fn default_send_ipi(_cpu: usize) {}
fn default_local_tlb_flush(_va: Option<usize>) {}
fn default_ticks() -> u64 {
    0
}
fn default_cycles() -> u64 {
    0
}
fn default_prepare_block() {}

/// The safe single-CPU defaults every hook falls back to before
/// [`register_arch`] runs (and always, in host tests: registration state
/// is observable there but never swapped under a running test — see
/// [`arch`]).
static DEFAULT_ARCH: SmpArch = SmpArch {
    current_cpu_id: default_current_cpu_id,
    num_online_cpus: default_num_online_cpus,
    irq_save_disable: default_irq_save_disable,
    irq_restore: default_irq_restore,
    send_resched_ipi: default_send_ipi,
    send_shootdown_ipi: default_send_ipi,
    local_tlb_flush: default_local_tlb_flush,
    ticks: default_ticks,
    cycles: default_cycles,
    prepare_block: default_prepare_block,
};

/// The registered arch hooks; published exactly once during single-CPU
/// early boot, before CPU 1 starts (D-25).  The publish-once cell lives in
/// the `mcslock` floor module: this module is `#[forbid(unsafe_code)]`,
/// and the cell's one pointer dereference carries its SAFETY there.
static ARCH: OnceStatic<SmpArch> = OnceStatic::new();

/// Register the arch hooks.  Boot discipline: called exactly once, before
/// the second cpu is brought up; a second call panics.
pub fn register_arch(arch: &'static SmpArch) {
    ARCH.publish(arch);
}

/// The live hooks: the registered arch set, or the safe single-CPU
/// defaults before registration.  Host tests always see the defaults (plus
/// their per-thread overrides), so one test's registration cannot leak
/// custom hooks into a parallel test.
fn arch() -> &'static SmpArch {
    #[cfg(test)]
    {
        &DEFAULT_ARCH
    }
    #[cfg(not(test))]
    {
        ARCH.get().unwrap_or(&DEFAULT_ARCH)
    }
}

/// The calling cpu's index (0 on the single-CPU default path).
pub fn current_cpu_id() -> usize {
    #[cfg(test)]
    if let Some(id) = test_hooks::cpu_id_override() {
        return id;
    }
    (arch().current_cpu_id)()
}

/// The number of cpus currently online (1 on the single-CPU default path).
pub fn num_online_cpus() -> usize {
    #[cfg(test)]
    {
        return test_hooks::online_mask().count_ones() as usize;
    }
    #[cfg(not(test))]
    {
        (arch().num_online_cpus)()
    }
}

/// A cpu's counts, as `#c/sysstat` prints them: totals since boot or
/// since the last write to the file (cons(3)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuCounts {
    /// Context switches: the times this cpu took a proc to run.
    pub context_switches: u64,
    /// Interrupts: the times this cpu took one.
    pub interrupts: u64,
    /// System calls: the times this cpu entered one.
    pub syscalls: u64,
    /// Page faults: the times this cpu took one.
    pub page_faults: u64,
    /// TLB purges: the flushes of this cpu's TLB, a shootdown's included.
    pub tlb_purges: u64,
    /// The decayed load average in milli-CPUs (cons(3)): 0 idle,
    /// 1000 one runnable process, 2000 two.
    pub load_milli: u64,
    /// The share of accounted cycles the cpu spent in its idle window,
    /// as a percentage clamped to 0..=100.
    pub idle_pct: u64,
    /// The share of accounted cycles the cpu spent servicing
    /// interrupts, as a percentage clamped to 0..=100.
    pub irq_pct: u64,
}

/// One cpu's counts.  Each is raised by the cpu it happens on — a relaxed
/// add to its own slot: nothing reads a count ordered against the event
/// it counts, and a reader takes no lock.
///
/// Cache-line aligned (SMP-14): a cpu's tick raises only its own slot,
/// so two cpus' slots must never share a line or every tick would
/// false-share a neighbour's counters.
#[repr(align(64))]
#[derive(Debug)]
pub struct CpuCounters {
    context_switches: AtomicU64,
    interrupts: AtomicU64,
    syscalls: AtomicU64,
    page_faults: AtomicU64,
    tlb_purges: AtomicU64,
    /// Decayed milli-CPU load (`account_tick`).
    load_milli: AtomicU64,
    /// Cycles in the idle window, the interrupt handlers', and the
    /// accounted wall time ([`percent`] turns the first two into the
    /// shares `#c/sysstat` prints).
    idle_cycles: AtomicU64,
    irq_cycles: AtomicU64,
    total_cycles: AtomicU64,
    /// The cycle counter's last tick sample (0 = not armed yet, so the
    /// first tick after boot or a reset only seeds it).
    last_tick_cycles: AtomicU64,
    /// The idle window's start cycle (0 = not idle).
    idle_start: AtomicU64,
    /// The outermost interrupt handler's start cycle (0 = not armed).
    irq_start: AtomicU64,
    /// Interrupt nesting depth: only the outermost entry arms the start,
    /// so overlapping handlers are never counted twice.
    irq_depth: AtomicU64,
    /// Whether the cpu is in its idle window (`enter_idle`/`exit_idle`).
    in_idle: AtomicBool,
}

impl CpuCounters {
    const fn new() -> CpuCounters {
        CpuCounters {
            context_switches: AtomicU64::new(0),
            interrupts: AtomicU64::new(0),
            syscalls: AtomicU64::new(0),
            page_faults: AtomicU64::new(0),
            tlb_purges: AtomicU64::new(0),
            load_milli: AtomicU64::new(0),
            idle_cycles: AtomicU64::new(0),
            irq_cycles: AtomicU64::new(0),
            total_cycles: AtomicU64::new(0),
            last_tick_cycles: AtomicU64::new(0),
            idle_start: AtomicU64::new(0),
            irq_start: AtomicU64::new(0),
            irq_depth: AtomicU64::new(0),
            in_idle: AtomicBool::new(false),
        }
    }

    /// The counts so far.
    fn counts(&self) -> CpuCounts {
        let total = self.total_cycles.load(Ordering::Relaxed);
        CpuCounts {
            context_switches: self.context_switches.load(Ordering::Relaxed),
            interrupts: self.interrupts.load(Ordering::Relaxed),
            syscalls: self.syscalls.load(Ordering::Relaxed),
            page_faults: self.page_faults.load(Ordering::Relaxed),
            tlb_purges: self.tlb_purges.load(Ordering::Relaxed),
            load_milli: self.load_milli.load(Ordering::Relaxed),
            idle_pct: percent(self.idle_cycles.load(Ordering::Relaxed), total),
            irq_pct: percent(self.irq_cycles.load(Ordering::Relaxed), total),
        }
    }

    /// Zero every counted field and disarm the in-flight windows.  The
    /// nesting depth is left alone: an interrupt already inside its
    /// handler still exits through `exit_irq` and must pair its decrement;
    /// its start is disarmed, so the window is simply not counted (a
    /// statistic, as in the donor).
    fn reset(&self) {
        for field in [
            &self.context_switches,
            &self.interrupts,
            &self.syscalls,
            &self.page_faults,
            &self.tlb_purges,
            &self.load_milli,
            &self.idle_cycles,
            &self.irq_cycles,
            &self.total_cycles,
            &self.last_tick_cycles,
            &self.idle_start,
            &self.irq_start,
        ] {
            field.store(0, Ordering::Relaxed);
        }
        self.in_idle.store(false, Ordering::Relaxed);
    }
}

/// `part` of `whole` as a percentage clamped to 0..=100 (cons(3)'s idle
/// and interrupt units).  0 when nothing has been accounted yet.
pub fn percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    (part.saturating_mul(100) / whole).min(100)
}

/// The cpus' counts, by cpu index (`current_cpu_id`).
pub static CPU_COUNTERS: [CpuCounters; MAX_CPUS] = [const { CpuCounters::new() }; MAX_CPUS];

/// Serializes the tests that touch the kernel's one table of per-cpu
/// counts (SMP-14): a test's deltas are its own only while no other test
/// raises a count, samples a window or resets the table.
#[cfg(test)]
pub(crate) static CPU_COUNTS_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// An event `#c/sysstat` counts, on the cpu it happens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuEvent {
    ContextSwitch,
    Interrupt,
    Syscall,
    PageFault,
    TlbPurge,
}

/// Raise the calling cpu's count of `event` (the architecture's entry
/// points: an interrupt taken, a syscall entered, a page fault, a proc
/// taken to run, a TLB flushed).  An index past the table raises nothing.
pub fn count(event: CpuEvent) {
    let Some(counters) = CPU_COUNTERS.get(current_cpu_id()) else { return };
    let slot = match event {
        CpuEvent::ContextSwitch => &counters.context_switches,
        CpuEvent::Interrupt => &counters.interrupts,
        CpuEvent::Syscall => &counters.syscalls,
        CpuEvent::PageFault => &counters.page_faults,
        CpuEvent::TlbPurge => &counters.tlb_purges,
    };
    slot.fetch_add(1, Ordering::Relaxed);
}

/// A cpu's counts, for `#c/sysstat` (none for an index no cpu has).
pub fn cpu_counts(id: usize) -> Option<CpuCounts> {
    CPU_COUNTERS.get(id).map(CpuCounters::counts)
}

/// Zero every cpu's counts: a write to `#c/sysstat` (cons(3)).  Every
/// slot, the offline ones too — a count raised on its cpu as the zero
/// lands is lost to the statistic, as it is in the donor.  The load and
/// the idle/interrupt windows reset with the counts (SMP-14).
pub fn reset_cpu_counts() {
    for counters in &CPU_COUNTERS {
        counters.reset();
    }
}

// ---------------------------------------------------------------------------
// Per-CPU load, idle and interrupt accounting (SMP-14, cons(3)).
//
// Every hook raises only the calling cpu's slot with relaxed atomics —
// no lock is ever taken on the tick, interrupt or idle path.  The donor
// (`proc.c::accounttime`) accumulates clock deltas at the idle window's
// edges and around every interrupt handler, then decays them per tick;
// so does this: `enter_idle`/`exit_idle` and `enter_irq`/`exit_irq`
// read the arch cycle counter, and `account_tick` folds the elapsed
// cycles into `total_cycles` and decays the load.  The percentages are
// computed on read, clamped to 0..=100.
//
// The arch supplies the cycle counter ([`SmpArch::cycles`]): TSC on
// x86_64, CNTPCT_EL0 on aarch64, `rdtime` on riscv64.  No frequency is
// needed — a share is a ratio of the same counter.
// ---------------------------------------------------------------------------

/// The calling cpu's monotonic cycle counter (0 before the arch
/// registers one; host tests override it per thread).
pub fn cycles() -> u64 {
    #[cfg(test)]
    {
        return test_hooks::cycles();
    }
    #[cfg(not(test))]
    {
        (arch().cycles)()
    }
}

/// The calling cpu's counters, if its id names a slot.
fn this_counters() -> Option<&'static CpuCounters> {
    CPU_COUNTERS.get(current_cpu_id())
}

/// Enter the idle window (the arch's halt arm, around `hlt`/`wfi`):
/// remember the cycle counter so the window's share can be accounted
/// when it ends.
pub fn enter_idle() {
    let Some(counters) = this_counters() else { return };
    counters.in_idle.store(true, Ordering::Relaxed);
    counters.idle_start.store(cycles(), Ordering::Relaxed);
}

/// Leave the idle window: add its cycles to this cpu's idle time.
pub fn exit_idle() {
    let Some(counters) = this_counters() else { return };
    counters.in_idle.store(false, Ordering::Relaxed);
    let start = counters.idle_start.swap(0, Ordering::Relaxed);
    if start != 0 {
        let elapsed = cycles().wrapping_sub(start);
        counters.idle_cycles.fetch_add(elapsed, Ordering::Relaxed);
    }
}

/// Whether the calling cpu is in its idle window (the load sample's
/// "is a process running here?" term).
pub fn is_idle() -> bool {
    this_counters().is_some_and(|counters| counters.in_idle.load(Ordering::Relaxed))
}

/// Enter an interrupt handler: the outermost entry arms the start cycle,
/// a nested one only raises the depth (overlapping handlers are one
/// interrupt window, never double-counted).
pub fn enter_irq() {
    let Some(counters) = this_counters() else { return };
    let depth = counters.irq_depth.fetch_add(1, Ordering::Relaxed);
    if depth == 0 {
        counters.irq_start.store(cycles(), Ordering::Relaxed);
    }
}

/// Leave an interrupt handler: the outermost exit adds the window's
/// cycles to this cpu's interrupt time.
pub fn exit_irq() {
    let Some(counters) = this_counters() else { return };
    let depth = counters.irq_depth.fetch_sub(1, Ordering::Relaxed);
    if depth == 1 {
        let start = counters.irq_start.swap(0, Ordering::Relaxed);
        if start != 0 {
            let elapsed = cycles().wrapping_sub(start);
            counters.irq_cycles.fetch_add(elapsed, Ordering::Relaxed);
        }
    }
}

/// The tick's accounting (the donor's `accounttime`): fold the cycles
/// since the last tick into `total_cycles` and decay the load toward
/// `runnable * 1000` milli-CPUs with the 20-tick fixed-point average
/// `load = (load * 19 + runnable * 1000) / 20` — no floating point, no
/// lock.  `runnable` is the cpu's runnable count: its queued pids plus
/// one when a process is running.
pub fn account_tick(runnable: u64) {
    let Some(counters) = this_counters() else { return };
    let now = cycles();
    let last = counters.last_tick_cycles.load(Ordering::Relaxed);
    if last != 0 {
        counters.total_cycles.fetch_add(now.wrapping_sub(last), Ordering::Relaxed);
    }
    counters.last_tick_cycles.store(now, Ordering::Relaxed);
    let load = counters.load_milli.load(Ordering::Relaxed);
    let next = load.saturating_mul(19).saturating_add(runnable.saturating_mul(1000)) / 20;
    counters.load_milli.store(next, Ordering::Relaxed);
}

/// Save the IRQ state and mask interrupts — `IrqSpinLock`'s entry half
/// (`port/src/mcslock.rs`).
pub fn irq_save_disable() -> usize {
    #[cfg(test)]
    {
        return test_hooks::irq_save_disable();
    }
    #[cfg(not(test))]
    {
        (arch().irq_save_disable)()
    }
}

/// Restore the IRQ state saved by [`irq_save_disable`].
pub fn irq_restore(saved: usize) {
    #[cfg(test)]
    {
        return test_hooks::irq_restore(saved);
    }
    #[cfg(not(test))]
    {
        (arch().irq_restore)(saved)
    }
}

/// Send the reschedule IPI to a remote cpu.
pub fn send_resched_ipi(cpu: usize) {
    (arch().send_resched_ipi)(cpu)
}

/// Send the TLB-shootdown IPI to a remote cpu.
pub fn send_shootdown_ipi(cpu: usize) {
    #[cfg(test)]
    test_hooks::record_shootdown_ipi();
    (arch().send_shootdown_ipi)(cpu)
}

/// Flush the calling cpu's TLB: None = full flush, Some(va) = one page.
pub fn local_tlb_flush(va: Option<usize>) {
    #[cfg(test)]
    test_hooks::record_flush(va);
    (arch().local_tlb_flush)(va)
}

/// A monotonic tick counter for the watchdog (frozen at 0 before the arch
/// registers a real one).
pub fn ticks() -> u64 {
    #[cfg(test)]
    {
        return test_hooks::ticks();
    }
    #[cfg(not(test))]
    {
        (arch().ticks)()
    }
}

/// Prepare the calling cpu's current proc to block — the SMP-03
/// lost-wakeup seam.  A no-op on the single-CPU default path.
pub fn prepare_block() {
    (arch().prepare_block)()
}

// ---------------------------------------------------------------------------
// The lock-rank table (SMP-12, D-26).
// ---------------------------------------------------------------------------

/// The single documented lock-rank table.  A cpu takes locks only in
/// strictly increasing rank order; debug/gate builds enforce the order
/// (a panic naming both locks), release builds carry nothing.
///
/// | Rank | Lock | Guards |
/// |------|------|--------|
/// | 10 | `DevTop` | AEAD loopback server and q35 PCI configuration ports |
/// | 12 | `DevMid` | lease table and union route cache |
/// | 14 | `DevNetStack` | devip `STACK` (smoltcp core and device adapter) |
/// | 20 | `PageCache` | the TPHT image page cache / rmap (MEM-16) |
/// | 30 | `VmShared` | shared vm state (SHARED_PAGES, RFMEM_FAMILIES, SEM_WAITERS) |
/// | 40 | `FidShard` | a FidTable shard's AllocMeta |
/// | 50 | `ProcTable` | the process table and per-proc state |
/// | 55 | `SwapStore` | compressed size classes, scratch pool and block tier |
/// | 56 | `SwapIndex` | cold swap index, address spaces and alias counts |
/// | 57 | `PageOut` | pager state and epoch-quarantined frames |
/// | 60 | `RunQueue` | one per-cpu run queue; steals try-lock, never nest |
/// | 65 | `KernelVm` | aarch64 recursive mappings through kernel root slot 511 |
/// | 70 | `PageAlloc` | the Roaring frame pools |
/// | 80 | `HeapAlloc` | the global heap — above every lock that may allocate while held |
/// | 90 | `NetIrq` | IRQ-path net state (INGRESS, NET_WAITERS, PENDING_WAKES) |
/// | 91 | `BlkIrq` | IRQ-path block state (devsd's `XFER`: a unit's owner, waiters, completion) |
/// | 92 | `InputIrq` | VirtIO input queues and GPU events |
/// | 93 | `MouseIrq` | the bounded `#i/mouse` record stream and its timer peek |
/// | 100 | `Console` | the console/UART leaf lock — never acquires anything |
///
/// devip's conversation `TABLES` uses unranked `Lock::new`. Callers must
/// enforce `TABLES` → `STACK` themselves and release both before blocking.
///
/// Roaring upgrades may take `HeapAlloc` (80) under `PageAlloc` (70).
/// Extent growth releases the heap lock before calling the frame supplier
/// and skips that call when this CPU holds `PageAlloc`.  On aarch64 the
/// supplier maps the new extent through `KernelVm` (65) and its page-table
/// allocations through `PageAlloc` (70), so `KernelVm` sits above every
/// ranked lock that may allocate while held and below `PageAlloc`. Ranks
/// above 80 must not allocate.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockRank {
    DevTop = 10,
    DevMid = 12,
    DevNetStack = 14,
    PageCache = 20,
    VmShared = 30,
    FidShard = 40,
    ProcTable = 50,
    SwapStore = 55,
    SwapIndex = 56,
    PageOut = 57,
    RunQueue = 60,
    KernelVm = 65,
    PageAlloc = 70,
    HeapAlloc = 80,
    NetIrq = 90,
    BlkIrq = 91,
    InputIrq = 92,
    MouseIrq = 93,
    Console = 100,
}

// ---------------------------------------------------------------------------
// Rank stack + progress watchdog (SMP-12, D-26) — debug/gate builds only.
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
mod rank_watch {
    use super::{LockRank, current_cpu_id, ticks};
    #[cfg(not(test))]
    use super::MAX_CPUS;
    use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};

    /// Depth of the per-cpu held-lock rank stack.  The deepest documented
    /// nesting (DEV_TOP -> ... -> HEAP_ALLOC chains) never approaches this;
    /// an overflow is a loud panic, not a wrap.
    pub const RANK_DEPTH: usize = 16;
    /// Max lock-name bytes recorded per stack slot / wait.  Kernel lock
    /// names are short static strings; longer names truncate (diagnostics
    /// only).
    pub const NAME_CAP: usize = 48;
    /// `waiting_since` sentinel: this cpu is not waiting on any lock.
    pub const NOT_WAITING: u64 = u64::MAX;
    /// `owner_cpu` sentinel on a lock / wait: no owner recorded.
    pub const NO_OWNER: u32 = u32::MAX;

    /// One held lock on a cpu's rank stack: its rank plus its name bytes
    /// (stored as bytes so the module stays `#[forbid(unsafe_code)]` — a
    /// `&str` is rebuilt with the safe `core::str::from_utf8`, never with
    /// raw-pointer reconstruction).
    struct RankSlot {
        rank: AtomicU16,
        name_len: AtomicUsize,
        name: [AtomicU8; NAME_CAP],
    }

    impl RankSlot {
        const fn new() -> RankSlot {
            RankSlot {
                rank: AtomicU16::new(0),
                name_len: AtomicUsize::new(0),
                name: [const { AtomicU8::new(0) }; NAME_CAP],
            }
        }

        fn write(&self, rank: LockRank, name: &'static str) {
            let bytes = name.as_bytes();
            let len = bytes.len().min(NAME_CAP);
            for (i, slot) in self.name.iter().enumerate() {
                slot.store(if i < len { bytes[i] } else { 0 }, Ordering::Relaxed);
            }
            self.name_len.store(len, Ordering::Relaxed);
            self.rank.store(rank as u16, Ordering::Release);
        }

        fn read_name<'a>(&self, buf: &'a mut [u8; NAME_CAP]) -> &'a str {
            let len = self.name_len.load(Ordering::Relaxed).min(NAME_CAP);
            for (i, b) in buf.iter_mut().enumerate() {
                *b = if i < len { self.name[i].load(Ordering::Relaxed) } else { 0 };
            }
            core::str::from_utf8(&buf[..len]).unwrap_or("<name>")
        }
    }

    /// One cpu's rank/watchdog state.  Touched only by the owning cpu
    /// except the watchdog's cross-cpu reads (kernel build); atomics make
    /// the shared reference sound.  Fixed size, zero heap (D-26).
    pub struct CpuDebug {
        /// Bumped by `watchdog_heartbeat` (the arch timer tick).  A cpu
        /// whose heartbeat moves while it waits is making progress.
        heartbeat: AtomicU64,
        /// The ticks() value when the current wait began; NOT_WAITING when
        /// the cpu is not waiting on a lock.
        waiting_since: AtomicU64,
        /// The heartbeat value when the current wait began.
        waiting_heartbeat: AtomicU64,
        /// The cpu holding the lock this cpu waits on (NO_OWNER: unknown).
        waiting_owner: AtomicU32,
        waiting_name_len: AtomicUsize,
        waiting_name: [AtomicU8; NAME_CAP],
        /// Live entries in `stack` (strictly increasing ranks).
        stack_len: AtomicUsize,
        stack: [RankSlot; RANK_DEPTH],
    }

    impl CpuDebug {
        const fn new() -> CpuDebug {
            CpuDebug {
                heartbeat: AtomicU64::new(0),
                waiting_since: AtomicU64::new(NOT_WAITING),
                waiting_heartbeat: AtomicU64::new(0),
                waiting_owner: AtomicU32::new(NO_OWNER),
                waiting_name_len: AtomicUsize::new(0),
                waiting_name: [const { AtomicU8::new(0) }; NAME_CAP],
                stack_len: AtomicUsize::new(0),
                stack: [const { RankSlot::new() }; RANK_DEPTH],
            }
        }

        /// The top-of-stack (highest) held rank, or None when no lock is
        /// held.
        fn top_rank(&self) -> Option<u16> {
            let len = self.stack_len.load(Ordering::Relaxed);
            if len == 0 { None } else { Some(self.stack[len - 1].rank.load(Ordering::Relaxed)) }
        }

        /// The top-of-stack held lock's name (call only when top_rank() is
        /// Some).
        fn top_name<'a>(&self, buf: &'a mut [u8; NAME_CAP]) -> &'a str {
            let len = self.stack_len.load(Ordering::Relaxed);
            self.stack[len - 1].read_name(buf)
        }

        fn push(&self, rank: LockRank, name: &'static str) {
            let len = self.stack_len.load(Ordering::Relaxed);
            assert!(
                len < RANK_DEPTH,
                "smp: lock rank stack overflow (depth {RANK_DEPTH}) on cpu {}",
                current_cpu_id()
            );
            self.stack[len].write(rank, name);
            self.stack_len.store(len + 1, Ordering::Release);
        }

        /// Remove `rank` from the held set.  Releases need not be LIFO
        /// (SMP-12: "releasing in LIFO or non-LIFO order clears held ranks
        /// cleanly"), so the entry is found by rank — the stack is strictly
        /// increasing, so a rank occurs at most once — and the tail shifts
        /// down.  Releasing a lock this cpu does not hold panics by name.
        fn remove(&self, rank: LockRank, name: &'static str) {
            let len = self.stack_len.load(Ordering::Relaxed);
            let target = rank as u16;
            let mut found = None;
            for i in (0..len).rev() {
                if self.stack[i].rank.load(Ordering::Relaxed) == target {
                    found = Some(i);
                    break;
                }
            }
            let Some(i) = found else {
                panic!(
                    "smp: cpu {} released lock \"{name}\" (rank {target}) it does not hold",
                    current_cpu_id()
                );
            };
            for j in i..len.saturating_sub(1) {
                let src_rank = self.stack[j + 1].rank.load(Ordering::Relaxed);
                let src_len = self.stack[j + 1].name_len.load(Ordering::Relaxed).min(NAME_CAP);
                let mut buf = [0u8; NAME_CAP];
                for (k, b) in buf.iter_mut().enumerate() {
                    *b = if k < src_len { self.stack[j + 1].name[k].load(Ordering::Relaxed) } else { 0 };
                }
                for (k, b) in buf.iter().enumerate() {
                    self.stack[j].name[k].store(*b, Ordering::Relaxed);
                }
                self.stack[j].name_len.store(src_len, Ordering::Relaxed);
                self.stack[j].rank.store(src_rank, Ordering::Relaxed);
            }
            self.stack_len.store(len - 1, Ordering::Release);
        }

        fn read_waiting_name<'a>(&self, buf: &'a mut [u8; NAME_CAP]) -> &'a str {
            let len = self.waiting_name_len.load(Ordering::Relaxed).min(NAME_CAP);
            for (i, b) in buf.iter_mut().enumerate() {
                *b = if i < len { self.waiting_name[i].load(Ordering::Relaxed) } else { 0 };
            }
            core::str::from_utf8(&buf[..len]).unwrap_or("<name>")
        }
    }

    /// The per-cpu state table (kernel builds), indexed by cpu id.
    #[cfg(not(test))]
    static CPUS: [CpuDebug; MAX_CPUS] = [const { CpuDebug::new() }; MAX_CPUS];

    #[cfg(not(test))]
    pub fn this_cpu_debug() -> &'static CpuDebug {
        let id = current_cpu_id();
        assert!(id < MAX_CPUS, "smp: cpu id {id} at or beyond MAX_CPUS ({MAX_CPUS})");
        &CPUS[id]
    }

    // Host tests: every test thread is its own "cpu" (the fpu.rs
    // `thread_local!` pattern), so parallel tests never share rank or
    // watchdog state.
    #[cfg(test)]
    std::thread_local! {
        static CPU_DEBUG: &'static CpuDebug = alloc::boxed::Box::leak(alloc::boxed::Box::new(CpuDebug::new()));
    }

    #[cfg(test)]
    pub fn this_cpu_debug() -> &'static CpuDebug {
        CPU_DEBUG.with(|c| *c)
    }

    /// Record a lock acquisition on the calling cpu's rank stack.
    pub fn acquire(rank: LockRank, name: &'static str) {
        let cpu = this_cpu_debug();
        if let Some(top) = cpu.top_rank() {
            if (rank as u16) <= top {
                let mut buf = [0u8; NAME_CAP];
                let held = cpu.top_name(&mut buf);
                panic!(
                    "smp: LOCK RANK VIOLATION on cpu {}: holds \"{}\" (rank {}); requested \"{}\" (rank {}) — locks are taken in strictly increasing rank order (D-26)",
                    current_cpu_id(),
                    held,
                    top,
                    name,
                    rank as u16,
                );
            }
        }
        cpu.push(rank, name);
    }

    /// Record a lock release on the calling cpu's rank stack.
    pub fn release(rank: LockRank, name: &'static str) {
        this_cpu_debug().remove(rank, name);
    }

    /// The calling cpu made progress (the arch timer tick calls this).
    pub fn heartbeat() {
        this_cpu_debug().heartbeat.fetch_add(1, Ordering::Relaxed);
    }

    /// The calling cpu begins waiting on a lock (records the lock name and
    /// its current owner for the watchdog's named panic).
    pub fn begin_wait(name: &'static str, owner_cpu: u32) {
        let cpu = this_cpu_debug();
        let bytes = name.as_bytes();
        let len = bytes.len().min(NAME_CAP);
        for (i, slot) in cpu.waiting_name.iter().enumerate() {
            slot.store(if i < len { bytes[i] } else { 0 }, Ordering::Relaxed);
        }
        cpu.waiting_name_len.store(len, Ordering::Relaxed);
        cpu.waiting_owner.store(owner_cpu, Ordering::Relaxed);
        cpu.waiting_heartbeat.store(cpu.heartbeat.load(Ordering::Relaxed), Ordering::Relaxed);
        // Published last: a cross-cpu reader that sees the wait sees its
        // fields.
        cpu.waiting_since.store(ticks(), Ordering::Release);
    }

    /// The calling cpu's wait ended (it acquired the lock).
    pub fn end_wait() {
        this_cpu_debug().waiting_since.store(NOT_WAITING, Ordering::Release);
    }

    fn check_one(cpu: &CpuDebug, id: usize, threshold_ticks: u64) {
        let since = cpu.waiting_since.load(Ordering::Acquire);
        if since == NOT_WAITING {
            return; // an idle cpu never trips the watchdog
        }
        if cpu.heartbeat.load(Ordering::Acquire) != cpu.waiting_heartbeat.load(Ordering::Relaxed)
        {
            return; // active: the cpu made progress during this wait
        }
        let elapsed = ticks().wrapping_sub(since);
        if elapsed <= threshold_ticks {
            return; // a brief wait is contention, not a deadlock
        }
        let mut buf = [0u8; NAME_CAP];
        let name = cpu.read_waiting_name(&mut buf);
        let owner = cpu.waiting_owner.load(Ordering::Relaxed);
        panic!(
            "WATCHDOG: cpu {id} stuck for {elapsed} ticks waiting on lock \"{name}\" (held by cpu {owner})"
        );
    }

    /// Check every online cpu for a stuck wait.  The kernel build walks
    /// the dense online range; host tests check the calling thread's own
    /// simulated cpu (the test plays every cpu role on its own thread).
    pub fn check_all(threshold_ticks: u64) {
        #[cfg(not(test))]
        {
            let n = super::num_online_cpus().min(MAX_CPUS);
            for id in 0..n {
                check_one(&CPUS[id], id, threshold_ticks);
            }
        }
        #[cfg(test)]
        {
            check_one(this_cpu_debug(), current_cpu_id(), threshold_ticks);
        }
    }

    /// The calling thread's held-lock count (host tests only).
    #[cfg(test)]
    pub fn held_lock_count() -> usize {
        this_cpu_debug().stack_len.load(Ordering::Relaxed)
    }
}

/// Whether the calling context's per-cpu debug identity is real.  The
/// rank/watchdog machinery is per-cpu state, so it only works where the
/// cpu identity is real:
///
/// - unit tests (`cfg(test)`): every thread simulates its own cpu (the
///   `thread_local!` overrides) — always real;
/// - the kernel after [`register_arch`]: per-cpu ids come from
///   TPIDR_EL1 / GS base — real;
/// - host INTEGRATION tests (`port/tests/*.rs` link port as a plain
///   dependency, so `cfg(test)` is unset): every thread falls through to
///   the default hooks and reports cpu 0, so ALL threads would share one
///   `CPUS[0]` rank stack — one thread's push looks like another's held
///   lock (spurious equal-rank violation panics and release-without-hold
///   panics under parallel `cargo test`).  Not real: the checks are
///   skipped there.  The MCS discipline itself is still fully exercised;
///   the rank/watchdog assertions keep their teeth in unit tests and in
///   debug/gate kernel builds (D-26), which is where the two-cpu gate
///   runs.
#[cfg(debug_assertions)]
#[inline(always)]
fn cpu_debug_identity_is_real() -> bool {
    #[cfg(test)]
    {
        true
    }
    #[cfg(not(test))]
    {
        ARCH.get().is_some()
    }
}

/// A lock acquisition of `rank`/`name` begins on this cpu: panics naming
/// BOTH the held and the requested lock when the order is violated
/// (`rank <= ` the top held rank), then records the hold.
#[cfg(debug_assertions)]
pub fn rank_before_acquire(rank: LockRank, name: &'static str) {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::acquire(rank, name);
}
/// Release builds carry no rank stack (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn rank_before_acquire(_rank: LockRank, _name: &'static str) {}

/// A lock release of `rank`/`name` on this cpu: removes it from the held
/// set (LIFO or not); releasing a lock not held panics by name.
#[cfg(debug_assertions)]
pub fn rank_after_release(rank: LockRank, name: &'static str) {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::release(rank, name);
}
/// Release builds carry no rank stack (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn rank_after_release(_rank: LockRank, _name: &'static str) {}

/// The calling cpu made progress (the arch timer tick calls this).
#[cfg(debug_assertions)]
pub fn watchdog_heartbeat() {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::heartbeat();
}
/// Release builds carry no watchdog (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn watchdog_heartbeat() {}

/// The calling cpu begins waiting on `name` (held by `owner_cpu`).
#[cfg(debug_assertions)]
pub fn watchdog_begin_wait(name: &'static str, owner_cpu: u32) {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::begin_wait(name, owner_cpu);
}
/// Release builds carry no watchdog (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn watchdog_begin_wait(_name: &'static str, _owner_cpu: u32) {}

/// The calling cpu's wait ended.
#[cfg(debug_assertions)]
pub fn watchdog_end_wait() {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::end_wait();
}
/// Release builds carry no watchdog (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn watchdog_end_wait() {}

/// Check every online cpu for a stuck wait, panicking with
/// `WATCHDOG: cpu <id> stuck for <ticks> ticks waiting on lock "<name>"
/// (held by cpu <owner>)` for the first cpu past `threshold_ticks`.
/// Idle cpus (no waiting lock) and active cpus (heartbeat moved during
/// the wait) never trip it.
#[cfg(debug_assertions)]
pub fn watchdog_check_all(threshold_ticks: u64) {
    if !cpu_debug_identity_is_real() {
        return;
    }
    rank_watch::check_all(threshold_ticks);
}
/// Release builds carry no watchdog (D-26): a zero-cost no-op.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn watchdog_check_all(_threshold_ticks: u64) {}

/// The `owner_cpu` sentinel shared with the lock metadata in
/// `port/src/mcslock.rs`.
#[cfg(debug_assertions)]
pub use rank_watch::NO_OWNER;

/// The calling thread's held-lock count (host-test inspection only).
#[cfg(test)]
pub fn test_held_lock_count() -> usize {
    #[cfg(debug_assertions)]
    {
        rank_watch::held_lock_count()
    }
    #[cfg(not(debug_assertions))]
    {
        0
    }
}

// ---------------------------------------------------------------------------
// The lock-free TLB shootdown coordinator (SMP-07, Pitfall 1).
// ---------------------------------------------------------------------------

/// Serializes request VA publication (initiator side only; the service
/// path is lock-free).  A contender spins with
/// [`poll_shootdown_if_pending`] in its loop, so an IRQ-masked waiter
/// still services the in-flight request.
static SHOOTDOWN_CLAIM: AtomicBool = AtomicBool::new(false);
/// The current shootdown generation; 0 = no request has ever been issued.
static SHOOTDOWN_SEQ: AtomicU64 = AtomicU64::new(0);
/// Highest generation that requires a full TLB flush (`request_epoch` or
/// `request_shootdown(None)`).  A remote CPU whose ack is below this must run
/// a full flush even if a newer single-page shootdown overwrote `SHOOTDOWN_VA`.
static FULL_FLUSH_SEQ: AtomicU64 = AtomicU64::new(0);
/// The current generation's target: 0 = full flush, non-zero = one page VA.
static SHOOTDOWN_VA: AtomicUsize = AtomicUsize::new(0);
/// Per-cpu ack generations.
static SHOOTDOWN_ACK: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Service a pending shootdown request aimed at this cpu, if any: flush
/// the target locally and ack the generation.  Lock-free and wait-free —
/// this is the call inside both `MCSLock` and `IrqSpinLock` spin loops
/// that keeps an IRQ-masked spinner from deadlocking a remote initiator
/// (SMP-07), and the call in each architecture's `tick()` that bounds
/// zero-IPI epoch quiescence (MEM-23, D-08).
pub fn poll_shootdown_if_pending() {
    let seq = SHOOTDOWN_SEQ.load(Ordering::Acquire);
    if seq == 0 {
        return;
    }
    let cpu = current_cpu_id();
    if cpu >= MAX_CPUS {
        // A cpu id outside the table is an arch bring-up bug; skipping the
        // service leaves the initiator to the watchdog rather than
        // panicking inside a spin loop.
        return;
    }
    let ack = SHOOTDOWN_ACK[cpu].load(Ordering::Relaxed);
    if ack < seq {
        // If any un-acked full-flush epoch or full shootdown sits at or before
        // `seq`, a later single-page `SHOOTDOWN_VA` must not mask it: run a
        // full flush so both are satisfied together.
        let need_full = ack < FULL_FLUSH_SEQ.load(Ordering::Acquire);
        let va = if need_full { 0 } else { SHOOTDOWN_VA.load(Ordering::Relaxed) };
        // The VA and FULL_FLUSH_SEQ writes happen-before the seq bump
        // (Release), and the claim serializes every initiator, so a poller
        // always flushes at least everything required up to `seq`.
        local_tlb_flush(if va == 0 { None } else { Some(va) });
        SHOOTDOWN_ACK[cpu].fetch_max(seq, Ordering::Release);
    }
}

/// The IPI handler entry: the arch IRQ path calls this on the shootdown
/// vector.
pub fn service_shootdown_ipi() {
    poll_shootdown_if_pending();
}

/// Request a TLB shootdown of `target_va` (None = full flush) on every
/// other online cpu, returning the completed generation once all of them
/// have acked.  The wait loop polls its own pending requests, so an
/// initiator holding IRQ-masked locks can never wedge against a remote
/// spinner (Pitfall 1).  The caller flushes its own TLB; the initiator's
/// ack slot is pre-acked so its next poll does not reflush.
pub fn request_shootdown(target_va: Option<usize>) -> u64 {
    while SHOOTDOWN_CLAIM.swap(true, Ordering::AcqRel) {
        poll_shootdown_if_pending();
        hint::spin_loop();
    }
    // A prior zero-IPI `request_epoch()` releases `SHOOTDOWN_CLAIM` while
    // remote CPUs still have `SHOOTDOWN_ACK[cpu] < FULL_FLUSH_SEQ`.  Service
    // any pending epoch on THIS CPU before overwriting `SHOOTDOWN_VA` and
    // pre-acking `SHOOTDOWN_ACK[my]` to `seq`, otherwise we would falsely ack
    // an epoch whose cleared frames are still cached in this CPU's TLB.
    poll_shootdown_if_pending();
    let va = target_va.unwrap_or(0);
    SHOOTDOWN_VA.store(va, Ordering::Relaxed);
    let seq = SHOOTDOWN_SEQ.load(Ordering::Relaxed) + 1;
    if va == 0 {
        FULL_FLUSH_SEQ.store(seq, Ordering::Relaxed);
    }
    SHOOTDOWN_SEQ.store(seq, Ordering::Release);
    let my = current_cpu_id();
    if my < MAX_CPUS {
        SHOOTDOWN_ACK[my].fetch_max(seq, Ordering::Release);
    }
    each_online_remote(my, send_shootdown_ipi);
    loop {
        poll_shootdown_if_pending();
        let mut done = true;
        each_online_remote(my, |cpu| {
            if SHOOTDOWN_ACK[cpu].load(Ordering::Acquire) < seq {
                done = false;
            }
        });
        if done {
            break;
        }
        hint::spin_loop();
    }
    SHOOTDOWN_CLAIM.store(false, Ordering::Release);
    seq
}

/// Start a zero-IPI generational TLB epoch:
/// flushes the calling CPU's TLB, advances the global generation under
/// `SHOOTDOWN_CLAIM`, records that every other CPU needs a full flush up to
/// this sequence, pre-acks the caller, and returns immediately without
/// sending any IPI or spinning on remote CPUs.
///
/// Remote CPUs ack when they reload their page-table root (`switch_cr3` /
/// `vm::switch`) via [`shootdown_seq_before_flush`] + [`ack_full_flush`], or
/// at their timer tick / spin-loop poll via [`poll_shootdown_if_pending`].
/// Call [`epoch_passed`] to test whether every online CPU has passed the
/// returned sequence (frames cleared before this call stay quarantined until
/// it answers `true`).
pub fn request_epoch() -> u64 {
    while SHOOTDOWN_CLAIM.swap(true, Ordering::AcqRel) {
        poll_shootdown_if_pending();
        hint::spin_loop();
    }
    local_tlb_flush(None);
    SHOOTDOWN_VA.store(0, Ordering::Relaxed);
    let seq = SHOOTDOWN_SEQ.load(Ordering::Relaxed) + 1;
    FULL_FLUSH_SEQ.store(seq, Ordering::Relaxed);
    SHOOTDOWN_SEQ.store(seq, Ordering::Release);
    let my = current_cpu_id();
    if my < MAX_CPUS {
        SHOOTDOWN_ACK[my].fetch_max(seq, Ordering::Release);
    }
    SHOOTDOWN_CLAIM.store(false, Ordering::Release);
    seq
}

/// True once every online CPU has acknowledged a full TLB flush at or past
/// `seq` (MEM-23, D-08).  `seq == 0` is trivially passed.
pub fn epoch_passed(seq: u64) -> bool {
    if seq == 0 {
        return true;
    }
    let mut passed = true;
    each_online(|cpu| {
        if SHOOTDOWN_ACK[cpu].load(Ordering::Acquire) < seq {
            passed = false;
        }
    });
    passed
}

/// The current global shootdown/epoch generation (for `#c/swap` diagnostics).
pub fn current_epoch() -> u64 {
    SHOOTDOWN_SEQ.load(Ordering::Acquire)
}

/// Sample the current generation immediately BEFORE a hardware full-TLB
/// reload (`switch_cr3` on x86_64, `vm::switch(User)` on aarch64), paired
/// with [`ack_full_flush`] immediately AFTER the reload.  Sampling before
/// guarantees every PTE clear published into `seq` happened-before the
/// reload, and an epoch published during the reload is never falsely acked.
pub fn shootdown_seq_before_flush() -> u64 {
    SHOOTDOWN_SEQ.load(Ordering::Acquire)
}

/// Acknowledge a full TLB flush for the `seq` sampled via
/// [`shootdown_seq_before_flush`] before the hardware reload completed.
/// Lock-free and wait-free; a no-op during early boot when `seq == 0`.
pub fn ack_full_flush(seq: u64) {
    if seq == 0 {
        return;
    }
    let cpu = current_cpu_id();
    if cpu < MAX_CPUS {
        SHOOTDOWN_ACK[cpu].fetch_max(seq, Ordering::Release);
    }
}

/// Iterate every online cpu (the kernel build walks `0..num_online_cpus()`).
#[cfg(not(test))]
fn each_online(mut f: impl FnMut(usize)) {
    let n = num_online_cpus().min(MAX_CPUS);
    for cpu in 0..n {
        f(cpu);
    }
}

/// Host tests iterate the calling thread's own online mask.
#[cfg(test)]
fn each_online(mut f: impl FnMut(usize)) {
    let mask = test_hooks::online_mask();
    for cpu in 0..MAX_CPUS {
        if mask & (1u64 << cpu) != 0 {
            f(cpu);
        }
    }
}

/// Iterate every online cpu except `my` (the kernel build walks the dense
/// `0..num_online_cpus()` range the arch reports).
#[cfg(not(test))]
fn each_online_remote(my: usize, mut f: impl FnMut(usize)) {
    let n = num_online_cpus().min(MAX_CPUS);
    for cpu in 0..n {
        if cpu != my {
            f(cpu);
        }
    }
}

/// Host tests iterate the calling thread's own online mask, so two
/// shootdown tests running in parallel (on disjoint cpu-id sets) never
/// wait on — or get acked by — each other's cpus.
#[cfg(test)]
fn each_online_remote(my: usize, mut f: impl FnMut(usize)) {
    let mask = test_hooks::online_mask();
    for cpu in 0..MAX_CPUS {
        if cpu != my && mask & (1u64 << cpu) != 0 {
            f(cpu);
        }
    }
}

// ---------------------------------------------------------------------------
// Host-test hooks (cfg(test) only; never shipped).  Every hook is
// thread-local: each test thread simulates its own cpu, so `cargo test`'s
// parallel threads never observe one another's clocks, IRQ depths or
// registrations.
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod test_hooks {
    use super::{FULL_FLUSH_SEQ, SHOOTDOWN_ACK, SHOOTDOWN_CLAIM, SHOOTDOWN_SEQ, SHOOTDOWN_VA};
    use core::cell::Cell;
    use core::sync::atomic::Ordering;

    std::thread_local! {
        static CPU_ID: Cell<Option<usize>> = const { Cell::new(None) };
        static TICKS: Cell<u64> = const { Cell::new(0) };
        static CYCLES: Cell<u64> = const { Cell::new(0) };
        static IRQ_DEPTH: Cell<usize> = const { Cell::new(0) };
        static ONLINE_MASK: Cell<u64> = const { Cell::new(0b1) };
        static FLUSH_COUNT: Cell<u64> = const { Cell::new(0) };
        static LAST_FLUSH_VA: Cell<Option<usize>> = const { Cell::new(None) };
        static SHOOTDOWN_IPI_COUNT: Cell<u64> = const { Cell::new(0) };
        /// The epoch this thread's flushes are judged against, and the VA of
        /// the first flush that carried its ack to or past it.
        static EPOCH_ARM: Cell<Option<u64>> = const { Cell::new(None) };
        static FIRST_PAST: Cell<Option<Option<usize>>> = const { Cell::new(None) };
    }

    /// The per-thread cpu-id override (None: the default arch's, cpu 0).
    pub fn cpu_id_override() -> Option<usize> {
        CPU_ID.with(|c| c.get())
    }
    pub fn set_cpu_id(id: usize) {
        CPU_ID.with(|c| c.set(Some(id)));
    }
    pub fn ticks() -> u64 {
        TICKS.with(|c| c.get())
    }
    pub fn set_ticks(v: u64) {
        TICKS.with(|c| c.set(v));
    }
    pub fn advance_ticks(d: u64) {
        TICKS.with(|c| c.set(c.get() + d));
    }
    /// The fake cycle counter (SMP-14): tests drive the idle/interrupt
    /// windows and the tick's total by setting it directly.
    pub fn cycles() -> u64 {
        CYCLES.with(|c| c.get())
    }
    pub fn set_cycles(v: u64) {
        CYCLES.with(|c| c.set(v));
    }
    pub fn advance_cycles(d: u64) {
        CYCLES.with(|c| c.set(c.get() + d));
    }
    /// The fake IRQ model: a nesting depth; save returns the previous
    /// depth, restore sets the depth back to the saved value (so a missed
    /// restore on a try_lock failure path is observable).
    pub fn irq_save_disable() -> usize {
        IRQ_DEPTH.with(|c| {
            let prev = c.get();
            c.set(prev + 1);
            prev
        })
    }
    pub fn irq_restore(saved: usize) {
        IRQ_DEPTH.with(|c| c.set(saved));
    }
    pub fn irq_depth() -> usize {
        IRQ_DEPTH.with(|c| c.get())
    }
    /// The calling thread's online-cpu mask (default: cpu 0 only).
    pub fn online_mask() -> u64 {
        ONLINE_MASK.with(|c| c.get())
    }
    pub fn set_online_mask(mask: u64) {
        ONLINE_MASK.with(|c| c.set(mask));
    }
    pub fn record_flush(va: Option<usize>) {
        FLUSH_COUNT.with(|c| c.set(c.get() + 1));
        LAST_FLUSH_VA.with(|c| c.set(va));
        // A flush is recorded before the ack it earns, so the ack still stands
        // where it was: a flush that carries it to or past the armed epoch is
        // the one to judge, and the first such is kept.
        if let Some(epoch) = EPOCH_ARM.with(Cell::get)
            && FIRST_PAST.with(Cell::get).is_none()
        {
            let ack = SHOOTDOWN_ACK[super::current_cpu_id()].load(Ordering::Relaxed);
            if ack < epoch && epoch <= SHOOTDOWN_SEQ.load(Ordering::Relaxed) {
                FIRST_PAST.with(|c| c.set(Some(va)));
            }
        }
    }
    /// Arm this thread with an epoch: the first flush to carry its ack to or
    /// past it is kept.
    pub fn arm_epoch(epoch: u64) {
        EPOCH_ARM.with(|c| c.set(Some(epoch)));
        FIRST_PAST.with(|c| c.set(None));
    }
    /// The VA of the flush that carried this thread's ack to or past the armed
    /// epoch (`None` inside: a full flush); `None` outside: none has yet.
    pub fn flush_past_the_epoch() -> Option<Option<usize>> {
        FIRST_PAST.with(Cell::get)
    }
    pub fn flush_count() -> u64 {
        FLUSH_COUNT.with(|c| c.get())
    }
    pub fn last_flush_va() -> Option<usize> {
        LAST_FLUSH_VA.with(|c| c.get())
    }
    pub fn record_shootdown_ipi() {
        SHOOTDOWN_IPI_COUNT.with(|c| c.set(c.get() + 1));
    }
    pub fn shootdown_ipi_count() -> u64 {
        SHOOTDOWN_IPI_COUNT.with(|c| c.get())
    }

    /// Inject a pending shootdown without an initiator (single-threaded
    /// poll tests).  The caller holds the claim (`claim_shootdown`) so a
    /// parallel request test cannot interleave a VA bump.  Returns the new
    /// generation.
    pub fn inject_shootdown(va: Option<usize>) -> u64 {
        let raw = va.unwrap_or(0);
        SHOOTDOWN_VA.store(raw, Ordering::Relaxed);
        let seq = SHOOTDOWN_SEQ.load(Ordering::Relaxed) + 1;
        if raw == 0 {
            FULL_FLUSH_SEQ.store(seq, Ordering::Relaxed);
        }
        SHOOTDOWN_SEQ.store(seq, Ordering::Release);
        seq
    }
    pub fn claim_shootdown() {
        while SHOOTDOWN_CLAIM.swap(true, Ordering::AcqRel) {
            std::thread::yield_now();
        }
        // Catch this test CPU up to any prior parallel test's full-flush epoch
        // before injecting a single-page shootdown, so `FULL_FLUSH_SEQ` from an
        // unrelated parallel test does not override the injected VA.
        let cur = SHOOTDOWN_SEQ.load(Ordering::Acquire);
        SHOOTDOWN_ACK[super::current_cpu_id()].store(cur, Ordering::Release);
    }
    pub fn release_shootdown() {
        SHOOTDOWN_CLAIM.store(false, Ordering::Release);
    }
    /// The ack generation of the calling thread's cpu slot.
    pub fn my_ack() -> u64 {
        SHOOTDOWN_ACK[super::current_cpu_id()].load(Ordering::Acquire)
    }
    /// Set a specific cpu's ack generation directly (test setup / ack-injection seam).
    pub fn set_ack(cpu: usize, seq: u64) {
        SHOOTDOWN_ACK[cpu].store(seq, Ordering::Release);
    }
    /// The current global shootdown generation.
    pub fn current_seq() -> u64 {
        SHOOTDOWN_SEQ.load(Ordering::Acquire)
    }
    /// Whether an arch vtable has been registered (registration state is
    /// observable in tests; registered hooks are never called there).
    pub fn registered() -> bool {
        super::ARCH.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panic_message(payload: Box<dyn core::any::Any + Send>) -> String {
        if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else {
            String::new()
        }
    }

    // -- SMP-12: strictly increasing ranks acquire and release cleanly --

    #[test]
    fn lock_rank_valid_order_succeeds() {
        test_hooks::set_cpu_id(20);
        for (rank, name) in [
            (LockRank::DevTop, "dev_top"),
            (LockRank::FidShard, "fid_shard"),
            (LockRank::ProcTable, "proc_table"),
            (LockRank::SwapStore, "swap_store"),
            (LockRank::SwapIndex, "swap_index"),
            (LockRank::PageOut, "page_out"),
            (LockRank::RunQueue, "run_queue"),
            (LockRank::PageAlloc, "page_alloc"),
            (LockRank::HeapAlloc, "heap_alloc"),
            (LockRank::Console, "console"),
        ] {
            rank_before_acquire(rank, name);
        }
        assert_eq!(test_held_lock_count(), 10);
        // Non-LIFO release clears held ranks cleanly (SMP-12 empty).
        rank_after_release(LockRank::PageOut, "page_out");
        rank_after_release(LockRank::SwapIndex, "swap_index");
        rank_after_release(LockRank::SwapStore, "swap_store");
        rank_after_release(LockRank::RunQueue, "run_queue");
        rank_after_release(LockRank::ProcTable, "proc_table");
        rank_after_release(LockRank::DevTop, "dev_top");
        rank_after_release(LockRank::Console, "console");
        rank_after_release(LockRank::FidShard, "fid_shard");
        rank_after_release(LockRank::HeapAlloc, "heap_alloc");
        assert_eq!(test_held_lock_count(), 1);
        rank_after_release(LockRank::PageAlloc, "page_alloc");
        assert_eq!(test_held_lock_count(), 0);
    }

    /// On aarch64, heap growth while holding any ranked lock below
    /// PageAlloc takes KernelVm (to map the new extent) and then PageAlloc
    /// (for the walk's intermediate table pages).  KernelVm must therefore
    /// rank above all such locks and below PageAlloc; the old rank 25
    /// panicked when SHARED_PAGES ("rfmem", rank 30) allocated a BTreeMap
    /// node that grew the heap.
    #[test]
    fn kernel_vm_nests_inside_allocating_locks_and_below_page_alloc() {
        test_hooks::set_cpu_id(44);
        for rank in [
            LockRank::PageCache,
            LockRank::VmShared,
            LockRank::FidShard,
            LockRank::ProcTable,
            LockRank::SwapStore,
            LockRank::SwapIndex,
            LockRank::PageOut,
            LockRank::RunQueue,
        ] {
            rank_before_acquire(rank, "allocator_holder");
            rank_before_acquire(LockRank::KernelVm, "kernel_vm");
            rank_before_acquire(LockRank::PageAlloc, "page_alloc");
            rank_after_release(LockRank::PageAlloc, "page_alloc");
            rank_after_release(LockRank::KernelVm, "kernel_vm");
            rank_after_release(rank, "allocator_holder");
        }
        assert!(LockRank::RunQueue < LockRank::KernelVm);
        assert!(LockRank::KernelVm < LockRank::PageAlloc);
        assert_eq!(test_held_lock_count(), 0);
    }

    // -- SMP-12: equal or lower rank panics naming BOTH locks (D-26) --

    #[test]
    fn lock_rank_inversion_panics_naming_both_locks() {
        test_hooks::set_cpu_id(21);
        rank_before_acquire(LockRank::ProcTable, "proc_table");
        let result = std::panic::catch_unwind(|| {
            rank_before_acquire(LockRank::FidShard, "fid_shard");
        });
        let Err(payload) = result else {
            panic!("rank inversion 50 -> 40 was not caught");
        };
        let msg = panic_message(payload);
        assert!(msg.contains("proc_table"), "names the held lock: {msg}");
        assert!(msg.contains("fid_shard"), "names the requested lock: {msg}");
        assert!(msg.contains("50") && msg.contains("40"), "names both ranks: {msg}");
        // Equal rank is an inversion too (50 -> 50).
        let result = std::panic::catch_unwind(|| {
            rank_before_acquire(LockRank::ProcTable, "proc_table_again");
        });
        assert!(result.is_err(), "equal-rank acquire 50 -> 50 must panic");
        // The panics fired before any push; only the original hold remains.
        rank_after_release(LockRank::ProcTable, "proc_table");
        assert_eq!(test_held_lock_count(), 0);
    }

    // -- SMP-12: the watchdog names the stuck cpu, lock and owner (D-26) --

    #[test]
    fn watchdog_reports_stuck_cpu_and_lock() {
        test_hooks::set_cpu_id(22);
        test_hooks::set_ticks(1_000);
        // A stuck cpu: waiting since tick 1_000, no heartbeat progress,
        // now tick 7_000 with a 5_000-tick threshold.
        watchdog_begin_wait("proc_table", 0);
        test_hooks::advance_ticks(6_000);
        let result = std::panic::catch_unwind(|| watchdog_check_all(5_000));
        let Err(payload) = result else {
            panic!("the watchdog did not trip on a stuck cpu");
        };
        let msg = panic_message(payload);
        assert!(msg.contains("WATCHDOG: cpu 22"), "names the stuck cpu: {msg}");
        assert!(msg.contains("6000 ticks"), "names the elapsed ticks: {msg}");
        assert!(msg.contains("\"proc_table\""), "names the waiting lock: {msg}");
        assert!(msg.contains("held by cpu 0"), "names the owner cpu: {msg}");
        watchdog_end_wait();

        // An idle cpu (no waiting lock) never trips, however stale.
        let result = std::panic::catch_unwind(|| watchdog_check_all(1));
        assert!(result.is_ok(), "an idle cpu must not trip the watchdog");

        // An active cpu (heartbeat advanced during the wait) does not trip.
        test_hooks::set_ticks(1_000);
        watchdog_begin_wait("heap_alloc", 1);
        test_hooks::advance_ticks(100_000);
        watchdog_heartbeat();
        let result = std::panic::catch_unwind(|| watchdog_check_all(5_000));
        assert!(result.is_ok(), "an active cpu must not trip the watchdog");
        watchdog_end_wait();

        // A brief wait (within threshold) does not trip.
        test_hooks::set_ticks(1_000);
        watchdog_begin_wait("page_alloc", 0);
        test_hooks::advance_ticks(10);
        let result = std::panic::catch_unwind(|| watchdog_check_all(5_000));
        assert!(result.is_ok(), "a brief wait must not trip the watchdog");
        watchdog_end_wait();
    }

    // -- SMP-07: the shootdown coordinator's poll services and acks --

    #[test]
    fn smp_shootdown_poll_flushes_target_va_and_acks() {
        test_hooks::set_cpu_id(23);
        test_hooks::claim_shootdown();
        let seq = test_hooks::inject_shootdown(Some(0x5000));
        poll_shootdown_if_pending();
        assert_eq!(test_hooks::flush_count(), 1);
        assert_eq!(test_hooks::last_flush_va(), Some(0x5000));
        assert_eq!(test_hooks::my_ack(), seq, "the poll acks the generation");
        // A full flush carries no VA.
        let seq = test_hooks::inject_shootdown(None);
        poll_shootdown_if_pending();
        assert_eq!(test_hooks::last_flush_va(), None);
        assert_eq!(test_hooks::my_ack(), seq);
        // No new request: polling is a no-op.
        let before = test_hooks::flush_count();
        poll_shootdown_if_pending();
        assert_eq!(test_hooks::flush_count(), before);
        test_hooks::release_shootdown();
    }

    #[test]
    fn smp_shootdown_request_completes_when_remote_polls() {
        use std::sync::{Arc, Barrier};
        test_hooks::set_cpu_id(24);
        test_hooks::set_online_mask((1 << 24) | (1 << 25));
        let start = Arc::new(Barrier::new(2));
        let stop = Arc::new(AtomicBool::new(false));
        let start_b = Arc::clone(&start);
        let stop_b = Arc::clone(&stop);
        let poller = std::thread::spawn(move || {
            test_hooks::set_cpu_id(25);
            start_b.wait();
            while !stop_b.load(Ordering::Relaxed) {
                poll_shootdown_if_pending();
                std::thread::yield_now();
            }
            test_hooks::flush_count()
        });
        start.wait();
        // Returns only after cpu 25's poll services and acks the request.
        let seq = request_shootdown(Some(0x9000));
        stop.store(true, Ordering::Relaxed);
        let remote_flushes = poller.join().expect("poller thread");
        assert!(remote_flushes >= 1, "the remote cpu flushed through its poll");
        assert_eq!(test_hooks::my_ack(), seq, "the initiator's ack is current");
    }

    // -- SMP-02: the arch vtable registers exactly once (D-25) --

    #[test]
    fn register_arch_publishes_once() {
        static TEST_ARCH: SmpArch = SmpArch {
            current_cpu_id: default_current_cpu_id,
            num_online_cpus: default_num_online_cpus,
            irq_save_disable: default_irq_save_disable,
            irq_restore: default_irq_restore,
            send_resched_ipi: default_send_ipi,
            send_shootdown_ipi: default_send_ipi,
            local_tlb_flush: default_local_tlb_flush,
            ticks: default_ticks,
            cycles: default_cycles,
            prepare_block: default_prepare_block,
        };
        register_arch(&TEST_ARCH);
        assert!(test_hooks::registered());
        let result = std::panic::catch_unwind(|| register_arch(&TEST_ARCH));
        assert!(result.is_err(), "a second registration must panic");
    }

    // Zero-IPI generational TLB epoch.

    #[test]
    fn epoch_sends_no_ipi_and_holds_until_every_cpu_acks() {
        test_hooks::set_cpu_id(26);
        test_hooks::set_online_mask((1 << 26) | (1 << 27));
        test_hooks::set_ack(27, 0);

        let ipis_before = test_hooks::shootdown_ipi_count();
        let flushes_before = test_hooks::flush_count();
        let seq = request_epoch();

        assert_eq!(test_hooks::shootdown_ipi_count(), ipis_before, "request_epoch sends zero IPIs");
        assert!(test_hooks::flush_count() > flushes_before, "initiator flushes locally");
        assert_eq!(test_hooks::last_flush_va(), None, "initiator runs a full flush");
        assert_eq!(test_hooks::my_ack(), seq, "initiator pre-acks itself");
        assert!(!epoch_passed(seq), "quarantined frame stays until remote cpu 27 acks");

        // Remote cpu 27 acks -> epoch passes.
        test_hooks::set_ack(27, seq);
        assert!(epoch_passed(seq), "epoch passes once every online cpu has acked");
        assert!(epoch_passed(0), "epoch 0 is always passed");
    }

    #[test]
    fn table_reload_acks_sampled_epoch_without_masking_newer_one() {
        test_hooks::set_cpu_id(28);
        test_hooks::set_online_mask((1 << 28) | (1 << 29));
        test_hooks::set_ack(29, 0);

        let seq1 = request_epoch();
        assert!(!epoch_passed(seq1));

        // Simulate cpu 29 sampling seq before its CR3/TTBR0 reload.
        let sampled = shootdown_seq_before_flush();
        assert!(sampled >= seq1);

        // Another epoch starts while cpu 29 is mid-reload.
        let seq2 = request_epoch();
        assert!(seq2 > sampled);

        // Cpu 29 finishes its reload and acks only `sampled`.
        test_hooks::set_cpu_id(29);
        let flushes_before = test_hooks::flush_count();
        ack_full_flush(sampled);
        assert_eq!(test_hooks::flush_count(), flushes_before, "reload ack does not double-flush");

        test_hooks::set_cpu_id(28);
        assert!(epoch_passed(seq1), "first epoch passed by reload");
        assert!(!epoch_passed(seq2), "epoch published during reload is not falsely acked");

        // Next reload/tick on cpu 29 catches seq2.
        test_hooks::set_cpu_id(29);
        poll_shootdown_if_pending();
        test_hooks::set_cpu_id(28);
        assert!(epoch_passed(seq2));
    }

    #[test]
    fn tick_poll_acks_pending_epoch_with_full_flush() {
        test_hooks::set_cpu_id(30);
        test_hooks::set_online_mask((1 << 30) | (1 << 31));
        test_hooks::set_ack(31, 0);

        let seq = request_epoch();
        assert!(!epoch_passed(seq));

        // Cpu 31's timer tick calls poll_shootdown_if_pending().
        test_hooks::set_cpu_id(31);
        let before = test_hooks::flush_count();
        poll_shootdown_if_pending();
        assert_eq!(test_hooks::flush_count(), before + 1);
        assert_eq!(test_hooks::last_flush_va(), None, "epoch requires a full flush");

        test_hooks::set_cpu_id(30);
        assert!(epoch_passed(seq), "tick poll satisfies the epoch");
    }

    #[test]
    fn eager_single_page_shootdown_after_epoch_still_full_flushes_unacked_cpu() {
        use std::sync::{Arc, Barrier};
        // Cpu 32 issues an epoch, then immediately an eager single-page
        // shootdown before cpu 33 has acked the epoch. Cpu 33 must run a FULL
        // flush (None), not just the single page 0x4000, so the epoch's
        // cleared pages are not left stale in cpu 33's TLB.
        test_hooks::set_cpu_id(32);
        test_hooks::set_online_mask((1 << 32) | (1 << 33));
        test_hooks::set_ack(33, 0);

        let epoch_seq = request_epoch();
        assert!(!epoch_passed(epoch_seq));

        let ready = Arc::new(Barrier::new(2));
        let stop = Arc::new(AtomicBool::new(false));
        let ready_b = Arc::clone(&ready);
        let stop_b = Arc::clone(&stop);
        let poller = std::thread::spawn(move || {
            test_hooks::set_cpu_id(33);
            ready_b.wait();
            let mut saw_full = false;
            while !stop_b.load(Ordering::Relaxed) {
                let before = test_hooks::flush_count();
                poll_shootdown_if_pending();
                if test_hooks::flush_count() > before && test_hooks::last_flush_va().is_none() {
                    saw_full = true;
                }
                std::thread::yield_now();
            }
            saw_full
        });

        ready.wait();
        let eager_seq = request_shootdown(Some(0x4000));
        stop.store(true, Ordering::Relaxed);
        let saw_full = poller.join().expect("poller thread");
        assert!(eager_seq > epoch_seq);
        assert!(saw_full, "unacked remote cpu must full-flush when an eager VA follows an epoch");
        assert!(epoch_passed(epoch_seq));
    }

    #[test]
    fn eager_round_and_epoch_never_interleave_generations() {
        use std::sync::{Arc, Barrier};
        // Cpu 34 runs eager shootdowns and cpu 35 polls + issues epochs in
        // parallel: SHOOTDOWN_CLAIM serializes them so both complete cleanly
        // with strictly monotonic generations and zero deadlock.
        let start = Arc::new(Barrier::new(2));
        let start_b = Arc::clone(&start);
        let done_eager = Arc::new(AtomicBool::new(false));
        let done_b = Arc::clone(&done_eager);

        let worker = std::thread::spawn(move || {
            test_hooks::set_cpu_id(35);
            test_hooks::set_online_mask((1 << 34) | (1 << 35));
            start_b.wait();
            let mut prev = 0u64;
            let mut epochs = 0usize;
            while !done_b.load(Ordering::Relaxed) {
                poll_shootdown_if_pending();
                if epochs < 8 {
                    let s = request_epoch();
                    assert!(s > prev);
                    prev = s;
                    epochs += 1;
                }
                std::thread::yield_now();
            }
            poll_shootdown_if_pending();
            prev
        });

        test_hooks::set_cpu_id(34);
        test_hooks::set_online_mask((1 << 34) | (1 << 35));
        start.wait();
        let mut prev_eager = 0u64;
        for i in 0..8usize {
            let s = request_shootdown(Some(0x1000 * (i + 1)));
            assert!(s > prev_eager);
            prev_eager = s;
        }
        done_eager.store(true, Ordering::Relaxed);
        let last_epoch = worker.join().expect("epoch worker");
        assert!(last_epoch > 0);
        poll_shootdown_if_pending();
        assert!(epoch_passed(last_epoch));
    }

    #[test]
    fn request_shootdown_flushes_pending_epoch_before_pre_acking_self() {
        use std::sync::{Arc, Barrier};
        // Cpu 36 posts a zero-IPI epoch and releases SHOOTDOWN_CLAIM while
        // cpu 37 has not flushed yet.  Cpu 37 then immediately starts an eager
        // single-page shootdown: it must full-flush its own TLB for the
        // pending epoch before advancing SHOOTDOWN_ACK[37] past `epoch_seq`.
        //
        // The flush to judge is the one that carried cpu 37's ack to the
        // epoch, not its last: the tests run in parallel on shared
        // generations, and after the epoch's flush a poll flushes whatever
        // another test has asked for since — a single page.
        test_hooks::set_cpu_id(36);
        test_hooks::set_online_mask((1 << 36) | (1 << 37));
        test_hooks::set_ack(37, 0);

        let epoch_seq = request_epoch();
        assert!(!epoch_passed(epoch_seq));

        let start = Arc::new(Barrier::new(2));
        let start_b = Arc::clone(&start);
        let initiator = std::thread::spawn(move || {
            test_hooks::set_cpu_id(37);
            test_hooks::set_online_mask((1 << 36) | (1 << 37));
            test_hooks::arm_epoch(epoch_seq);
            start_b.wait();
            let flushes_before = test_hooks::flush_count();
            let eager_seq = request_shootdown(Some(0x7000));
            (eager_seq, test_hooks::flush_count() - flushes_before, test_hooks::flush_past_the_epoch())
        });

        start.wait();
        while !initiator.is_finished() {
            poll_shootdown_if_pending();
            std::thread::yield_now();
        }
        let (eager_seq, local_flushes, past) = initiator.join().expect("initiator thread");
        assert!(eager_seq > epoch_seq);
        assert!(local_flushes >= 1, "initiator must flush pending epoch before pre-acking itself");
        assert_eq!(
            past,
            Some(None),
            "the flush that carried the initiator's ack past the epoch must be a full flush"
        );
        assert!(epoch_passed(epoch_seq));
    }

    /// An initiator that waits: another holds the claim from before cpu 39
    /// starts, and a cpu waiting for the claim polls, servicing whatever
    /// generation stands — the epoch first, then the other's page.  The
    /// epoch's flush is a whole one, the page's is the page's own, and cpu
    /// 39's round comes last, on a claim it takes cleanly.  This is the
    /// interleaving that broke the test above, made to happen.  (Its own
    /// pair of cpus: the test above sets its remote's ack back to zero at
    /// its start, and these two must not read each other's.)
    #[test]
    fn an_initiator_waiting_for_the_claim_flushes_the_pending_epoch_whole() {
        use std::sync::{Arc, Barrier};
        test_hooks::set_cpu_id(38);
        test_hooks::set_online_mask((1 << 38) | (1 << 39));
        test_hooks::set_ack(39, 0);

        let epoch_seq = request_epoch();
        assert!(!epoch_passed(epoch_seq));

        test_hooks::claim_shootdown();
        let start = Arc::new(Barrier::new(2));
        let start_b = Arc::clone(&start);
        let initiator = std::thread::spawn(move || {
            test_hooks::set_cpu_id(39);
            test_hooks::set_online_mask((1 << 38) | (1 << 39));
            test_hooks::arm_epoch(epoch_seq);
            start_b.wait();
            let flushes_before = test_hooks::flush_count();
            let eager_seq = request_shootdown(Some(0x7000));
            (eager_seq, test_hooks::flush_count() - flushes_before, test_hooks::flush_past_the_epoch())
        });

        start.wait();
        // Cpu 39, spinning for the claim, flushes for the epoch...
        while !epoch_passed(epoch_seq) {
            std::thread::yield_now();
        }
        // ...and then the other initiator's page comes, and cpu 39 flushes
        // that page alone.
        let other_seq = test_hooks::inject_shootdown(Some(0x5000));
        poll_shootdown_if_pending();
        while !epoch_passed(other_seq) {
            std::thread::yield_now();
        }
        test_hooks::release_shootdown();
        while !initiator.is_finished() {
            poll_shootdown_if_pending();
            std::thread::yield_now();
        }
        let (eager_seq, local_flushes, past) = initiator.join().expect("initiator thread");
        assert!(eager_seq > other_seq);
        assert!(local_flushes >= 2, "the epoch's full flush, then the other initiator's page");
        assert_eq!(
            past,
            Some(None),
            "the flush that carried the initiator's ack past the epoch must be a full flush"
        );
        assert!(epoch_passed(epoch_seq));
    }

    // -- SMP-14: per-CPU load, idle and interrupt accounting (cons(3)) --

    fn lock_counts() -> std::sync::MutexGuard<'static, ()> {
        CPU_COUNTS_TESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn load_decays_toward_the_runnable_count_and_to_zero() {
        let _alone = lock_counts();
        test_hooks::set_cpu_id(40);
        reset_cpu_counts();
        test_hooks::set_cycles(1_000);
        assert_eq!(cpu_counts(40).map(|c| c.load_milli), Some(0), "a fresh slot is idle");
        // One runnable process: the fixed-point average climbs toward
        // 1000 milli-CPUs (integer truncation settles anywhere in
        // 981..=1000 depending on the direction it approaches from).
        for _ in 0..1_000 {
            account_tick(1);
        }
        let load = cpu_counts(40).expect("cpu 40's counts").load_milli;
        assert!((981..=1000).contains(&load), "one runnable converges toward 1000: {load}");
        // Two runnable processes converge toward 2000.
        for _ in 0..1_000 {
            account_tick(2);
        }
        let load = cpu_counts(40).expect("cpu 40's counts").load_milli;
        assert!((1_981..=2_000).contains(&load), "two runnable converge toward 2000: {load}");
        // Nothing runnable: the load decays all the way to zero.
        for _ in 0..500 {
            account_tick(0);
        }
        assert_eq!(cpu_counts(40).map(|c| c.load_milli), Some(0), "an idle cpu decays to zero");
    }

    #[test]
    fn idle_percent_is_one_hundred_when_always_idle_and_zero_when_busy() {
        let _alone = lock_counts();
        test_hooks::set_cpu_id(41);
        reset_cpu_counts();
        test_hooks::set_cycles(1_000);
        account_tick(1); // seed the tick window
        // A whole window inside the idle loop: 100%.
        enter_idle();
        assert!(is_idle());
        test_hooks::advance_cycles(1_000);
        exit_idle();
        assert!(!is_idle());
        account_tick(1);
        assert_eq!(cpu_counts(41).map(|c| c.idle_pct), Some(100), "all idle");
        // A reset window with no idle time: 0%.
        reset_cpu_counts();
        test_hooks::set_cycles(10_000);
        account_tick(1);
        test_hooks::advance_cycles(1_000);
        account_tick(1);
        assert_eq!(cpu_counts(41).map(|c| c.idle_pct), Some(0), "all busy");
    }

    #[test]
    fn irq_percent_counts_handler_cycles_once_per_window() {
        let _alone = lock_counts();
        test_hooks::set_cpu_id(42);
        reset_cpu_counts();
        test_hooks::set_cycles(1_000);
        account_tick(1); // seed the tick window
        // 250 of 1000 cycles in the outermost handler: 25%.
        enter_irq();
        test_hooks::advance_cycles(250);
        exit_irq();
        test_hooks::advance_cycles(750);
        account_tick(1);
        assert_eq!(cpu_counts(42).map(|c| c.irq_pct), Some(25), "a quarter in the handler");
        // A nested pair is ONE interrupt window (the outermost start),
        // never double-counted: 300 more cycles of 1000.
        enter_irq();
        test_hooks::advance_cycles(100);
        enter_irq();
        test_hooks::advance_cycles(100);
        exit_irq();
        test_hooks::advance_cycles(100);
        exit_irq();
        test_hooks::advance_cycles(700);
        account_tick(1);
        assert_eq!(cpu_counts(42).map(|c| c.irq_pct), Some(27), "nested handlers are one window");
        // The share is clamped: a part larger than the whole reads 100.
        assert_eq!(percent(200, 100), 100);
        assert_eq!(percent(1, 0), 0);
    }

    #[test]
    fn reset_zeroes_the_load_idle_and_irq_windows() {
        let _alone = lock_counts();
        test_hooks::set_cpu_id(43);
        reset_cpu_counts();
        test_hooks::set_cycles(1_000);
        for _ in 0..50 {
            account_tick(2);
        }
        enter_idle();
        test_hooks::advance_cycles(500);
        exit_idle();
        enter_irq();
        test_hooks::advance_cycles(100);
        exit_irq();
        let before = cpu_counts(43).expect("cpu 43's counts");
        assert!(before.load_milli > 0);
        // A write to #c/sysstat: every counted field is zero again.
        reset_cpu_counts();
        assert_eq!(
            cpu_counts(43),
            Some(CpuCounts::default()),
            "the reset zeroes the counts, the load and both windows"
        );
        // The next tick re-seeds the cycle base instead of folding the
        // pre-reset wall time in.
        test_hooks::advance_cycles(1_000);
        account_tick(0);
        assert_eq!(cpu_counts(43).map(|c| c.idle_pct), Some(0));
    }
}
