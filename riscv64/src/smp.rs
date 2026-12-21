//! riscv64 S-mode SMP hooks for `port::smp` (RV-01).
//!
//! `tp` holds `&CPU_LOCAL[cpu_id]`, set by [`init_bsp`] before the first
//! `port::smp` call.  The table is indexed by hartid (QEMU virt's hartids
//! are dense 0..n), so the same state serves the Sv39 kernel this crate
//! grows into without a second lookup.
//!
//! The hooks are the same set the other two architectures implement:
//! hart identity, online count, `sstatus.SIE` save/restore, SBI IPIs,
//! `sfence.vma`, the `time` CSR, and the SMP-03 `prepare_block` wake seam.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use port::smp::{self, SmpArch};

/// The most harts this bring-up supports; matches the portable core's
/// per-cpu tables.
pub const MAX_CPUS: usize = smp::MAX_CPUS;

/// `sstatus.SIE` — the supervisor interrupt-enable bit.
pub const SSTATUS_SIE: usize = 1 << 1;
/// `sip.SSIP` — a pending supervisor software interrupt.
const SIP_SSIP: usize = 1 << 1;

/// Per-CPU kernel state, addressed through `tp`.  Cache-line aligned so
/// two harts' hot fields never share a line.
#[repr(C, align(64))]
pub struct CpuLocal {
    hartid: AtomicUsize,
    cpu_id: AtomicUsize,
    online: AtomicBool,
    /// SMP-03 lost-wakeup seam: a wake landed for the proc this cpu is
    /// about to block.  Cleared by [`prepare_block`].
    wake_pending: AtomicBool,
}

impl CpuLocal {
    const fn new() -> CpuLocal {
        CpuLocal {
            hartid: AtomicUsize::new(0),
            cpu_id: AtomicUsize::new(0),
            online: AtomicBool::new(false),
            wake_pending: AtomicBool::new(false),
        }
    }

    pub fn hartid(&self) -> usize {
        self.hartid.load(Ordering::Relaxed)
    }

    pub fn cpu_id(&self) -> usize {
        self.cpu_id.load(Ordering::Relaxed)
    }

    pub fn online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    pub fn wake_pending(&self) -> bool {
        self.wake_pending.load(Ordering::Acquire)
    }
}

/// The hartid-indexed table; `tp` points at one entry for the hart's life.
#[cfg(not(test))]
static CPU_LOCAL: [CpuLocal; MAX_CPUS] = [const { CpuLocal::new() }; MAX_CPUS];

/// Online harts, published as each completes bring-up (Acquire by readers).
static ONLINE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Software IPIs taken by secondary harts (proves HSM + SBI IPI delivery).
static SECONDARY_IPIS: AtomicU64 = AtomicU64::new(0);

/// This hart's state, via `tp`.
///
/// # Safety contract
///
/// [`init_bsp`] sets `tp = &CPU_LOCAL[hartid]` before the first
/// `port::smp` call and never changes it afterwards, so the reference is
/// `'static` and points at a live table entry.
pub fn this_cpu() -> &'static CpuLocal {
    #[cfg(test)]
    {
        TEST_CPU.with(|cpu| *cpu)
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let ptr: usize;
        // SAFETY: reads tp, a pure register read with no memory operands.
        // The pointer it yields is &CPU_LOCAL[hartid] per init_bsp's
        // contract, a live, aligned, 'static entry.
        unsafe {
            core::arch::asm!("mv {}, tp", out(reg) ptr, options(nomem, nostack));
            &*(ptr as *const CpuLocal)
        }
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        panic!("riscv64::smp::this_cpu called on a non-riscv64 build")
    }
}

/// Install the boot hart's state and anchor it in `tp`.  Returns its cpu
/// id (dense hartid on the platforms this crate boots).
pub fn init_bsp(hartid: usize) -> usize {
    assert!(hartid < MAX_CPUS, "smp: hartid {hartid} at or beyond MAX_CPUS ({MAX_CPUS})");
    #[cfg(test)]
    {
        set_test_cpu(hartid);
        mark_online(this_cpu());
        hartid
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let cpu = &CPU_LOCAL[hartid];
        cpu.hartid.store(hartid, Ordering::Relaxed);
        cpu.cpu_id.store(hartid, Ordering::Relaxed);
        // SAFETY: `cpu` is a live entry of the static CPU_LOCAL table and
        // outlives the kernel; the write anchors this hart's state before
        // any port::smp hook runs.
        unsafe {
            core::arch::asm!(
                "mv tp, {}",
                in(reg) cpu as *const CpuLocal as usize,
                options(nomem, nostack),
            );
        }
        mark_online(cpu);
        hartid
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        hartid
    }
}

fn mark_online(cpu: &CpuLocal) {
    if !cpu.online.swap(true, Ordering::AcqRel) {
        ONLINE_COUNT.fetch_add(1, Ordering::AcqRel);
    }
}

/// Install a secondary hart's CPU-local state (called from secondary_main
/// after OpenSBI HSM hart_start enters secondary_start with the hart's own
/// boot stack).
pub fn init_secondary(hartid: usize) -> usize {
    assert!(hartid < MAX_CPUS, "smp: secondary hartid {hartid} >= MAX_CPUS");
    #[cfg(test)]
    {
        set_test_cpu(hartid);
        mark_online(this_cpu());
        hartid
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let cpu = &CPU_LOCAL[hartid];
        cpu.hartid.store(hartid, Ordering::Relaxed);
        cpu.cpu_id.store(hartid, Ordering::Relaxed);
        // SAFETY: CPU_LOCAL[hartid] is a live static entry; the write
        // anchors this secondary hart's tp before port::smp hooks run.
        unsafe {
            core::arch::asm!(
                "mv tp, {}",
                in(reg) cpu as *const CpuLocal as usize,
                options(nomem, nostack),
            );
        }
        mark_online(cpu);
        hartid
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        hartid
    }
}

pub fn note_software_ipi() {
    SECONDARY_IPIS.fetch_add(1, Ordering::Relaxed);
}

pub fn secondary_ipi_count() -> u64 {
    SECONDARY_IPIS.load(Ordering::Relaxed)
}

#[cfg(all(not(test), target_arch = "riscv64"))]
unsafe extern "C" {
    fn secondary_start();
}

/// Start every non-boot hart listed by the DTB through OpenSBI HSM.
pub fn start_secondaries(harts: &[usize]) -> usize {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        // SAFETY: secondary_start is the l.S entry symbol; its address is
        // a valid physical start address for SBI HSM hart_start.
        let entry = secondary_start as *const () as usize;
        let me = this_cpu().hartid();
        let mut started = 0;
        for &h in harts {
            if h == me {
                continue;
            }
            if crate::sbi::hart_start(h, entry, h) {
                started += 1;
            }
        }
        started
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = harts;
        0
    }
}

/// The calling hart's dense cpu index.
fn current_cpu_id() -> usize {
    this_cpu().cpu_id()
}

/// The number of harts that have completed bring-up.
fn num_online_cpus() -> usize {
    #[cfg(test)]
    {
        return TEST_ONLINE.with(|n| n.get());
    }
    #[cfg(not(test))]
    {
        ONLINE_COUNT.load(Ordering::Acquire) as usize
    }
}

/// Whether `sstatus.SIE` is set on the calling hart.
pub fn interrupts_enabled() -> bool {
    #[cfg(test)]
    {
        return TEST_IRQ_ENABLED.with(|enabled| enabled.get());
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let sstatus: usize;
        // SAFETY: csrr reads sstatus, a pure control-register read with no
        // memory operands.
        unsafe {
            core::arch::asm!("csrr {}, sstatus", out(reg) sstatus, options(nomem, nostack));
        }
        sstatus & SSTATUS_SIE != 0
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        false
    }
}

/// Save the SIE state and mask interrupts (`csrrci sstatus, SIE`).  The
/// returned mask pairs with [`irq_restore`]; nesting is exact because each
/// save returns the state its caller found.
fn irq_save_disable() -> usize {
    #[cfg(test)]
    {
        let was = TEST_IRQ_ENABLED.with(|enabled| enabled.replace(false));
        return if was { SSTATUS_SIE } else { 0 };
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let old: usize;
        // SAFETY: csrrci atomically reads sstatus and clears its SIE bit —
        // a control-register operation with no memory operands.
        unsafe {
            core::arch::asm!(
                "csrrci {}, sstatus, 2",
                out(reg) old,
                options(nomem, nostack),
            );
        }
        old & SSTATUS_SIE
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        0
    }
}

/// Restore the SIE state saved by [`irq_save_disable`].
fn irq_restore(saved: usize) {
    #[cfg(test)]
    {
        TEST_IRQ_ENABLED.with(|enabled| enabled.set(saved & SSTATUS_SIE != 0));
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        if saved & SSTATUS_SIE != 0 {
            // SAFETY: csrsi sets sstatus.SIE — a control-register write with
            // no memory operands.
            unsafe {
                core::arch::asm!("csrsi sstatus, 2", options(nomem, nostack));
            }
        } else {
            // SAFETY: csrci clears sstatus.SIE — a control-register write
            // with no memory operands.
            unsafe {
                core::arch::asm!("csrci sstatus, 2", options(nomem, nostack));
            }
        }
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        let _ = saved;
    }
}

/// The SBI IPI the reschedule and shootdown hooks send.  SBI delivers it as
/// the target hart's `sip.SSIP`.
fn send_ipi(cpu: usize) {
    #[cfg(test)]
    {
        TEST_IPIS.with(|ipis| ipis.set(ipis.get() + 1));
        TEST_LAST_IPI.with(|last| last.set(Some(cpu)));
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let Some(local) = CPU_LOCAL.get(cpu) else { return };
        if local.online() {
            crate::sbi::send_ipi(local.hartid());
        }
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        let _ = cpu;
    }
}

fn send_resched_ipi(cpu: usize) {
    send_ipi(cpu);
}

fn send_shootdown_ipi(cpu: usize) {
    send_ipi(cpu);
}

/// Flush the calling hart's TLB: `None` flushes everything, `Some(va)`
/// one page (the `sfence.vma` broadcast the shootdown coordinator's local
/// half needs).
fn local_tlb_flush(va: Option<usize>) {
    port::smp::count(port::smp::CpuEvent::TlbPurge);
    #[cfg(test)]
    {
        TEST_FLUSHES.with(|flushes| flushes.set(flushes.get() + 1));
        TEST_LAST_FLUSH.with(|last| last.set(va));
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        match va {
            // SAFETY: sfence.vma is the architected TLB maintenance
            // instruction; the VA is the page operand.  No memory operands.
            Some(va) => unsafe {
                core::arch::asm!("sfence.vma {}, zero", in(reg) va, options(nomem, nostack));
            },
            // SAFETY: sfence.vma with both operands zero invalidates every
            // entry; no memory operands.
            None => unsafe {
                core::arch::asm!("sfence.vma zero, zero", options(nomem, nostack));
            },
        }
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        let _ = va;
    }
}

/// The `time` CSR, the watchdog's monotonic clock.  OpenSBI leaves
/// `mcounteren.TM` set for S-mode on the boards this crate boots.
fn arch_ticks() -> u64 {
    #[cfg(test)]
    {
        return TEST_TICKS.with(|ticks| ticks.get());
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let now: u64;
        // SAFETY: rdtime reads the architected real-time counter — no
        // memory operands.
        unsafe {
            core::arch::asm!("rdtime {}", out(reg) now, options(nomem, nostack));
        }
        now
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        0
    }
}

/// The arch cycle counter (SMP-14's accounting): `rdtime` is the one
/// free-running counter this platform has, so the watchdog's clock
/// doubles as the accounting clock (only differences are used).
fn arch_cycles() -> u64 {
    arch_ticks()
}

/// SMP-03 lost-wakeup seam: clear this cpu's wake flag before a block.
fn prepare_block() {
    this_cpu().wake_pending.store(false, Ordering::Release);
}

/// Publish that a wake landed for this cpu's block candidate.
pub fn set_wake_pending() {
    this_cpu().wake_pending.store(true, Ordering::Release);
}

/// Consume this cpu's wake flag (true when a wake raced the block).
pub fn take_wake_pending() -> bool {
    this_cpu().wake_pending.swap(false, Ordering::AcqRel)
}

pub fn wake_pending() -> bool {
    this_cpu().wake_pending()
}

/// Whether a supervisor software interrupt is pending (`sip.SSIP`).
pub fn software_interrupt_pending() -> bool {
    #[cfg(test)]
    {
        return TEST_SIP.with(|sip| sip.get() & SIP_SSIP != 0);
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        let sip: usize;
        // SAFETY: csrr reads sip, a pure control-register read.
        unsafe {
            core::arch::asm!("csrr {}, sip", out(reg) sip, options(nomem, nostack));
        }
        sip & SIP_SSIP != 0
    }
    #[cfg(all(not(test), not(target_arch = "riscv64")))]
    {
        false
    }
}

/// Clear a pending supervisor software interrupt (`csrc sip, SSIP`).
pub fn clear_software_interrupt() {
    #[cfg(test)]
    {
        TEST_SIP.with(|sip| sip.set(sip.get() & !SIP_SSIP));
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        // SAFETY: csrc clears sip.SSIP, a control-register write with no
        // memory operands.
        unsafe {
            core::arch::asm!("csrc sip, 2", options(nomem, nostack));
        }
    }
}

/// Register the riscv64 vtable with `port::smp`, once, before any driver
/// or scheduler code calls a portable hook.
pub fn register_port_smp() {
    static ARCH: SmpArch = SmpArch {
        current_cpu_id,
        num_online_cpus,
        irq_save_disable,
        irq_restore,
        send_resched_ipi,
        send_shootdown_ipi,
        local_tlb_flush,
        ticks: arch_ticks,
        cycles: arch_cycles,
        prepare_block,
    };
    smp::register_arch(&ARCH);
}

// Host tests: each thread plays one hart, and every hook reads its own
// thread-local copy, so parallel tests never share cpu identity, IRQ
// state, counters or wake flags.
#[cfg(test)]
thread_local! {
    static TEST_CPU: &'static CpuLocal =
        std::boxed::Box::leak(std::boxed::Box::new(CpuLocal::new()));
    static TEST_ONLINE: core::cell::Cell<usize> = const { core::cell::Cell::new(1) };
    static TEST_IRQ_ENABLED: core::cell::Cell<bool> = const { core::cell::Cell::new(true) };
    static TEST_TICKS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    static TEST_FLUSHES: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    static TEST_LAST_FLUSH: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static TEST_IPIS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    static TEST_LAST_IPI: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static TEST_SIP: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn set_test_cpu(id: usize) {
    assert!(id < MAX_CPUS, "test cpu id {id} at or beyond MAX_CPUS ({MAX_CPUS})");
    TEST_CPU.with(|cpu| {
        cpu.hartid.store(id, Ordering::Relaxed);
        cpu.cpu_id.store(id, Ordering::Relaxed);
        cpu.online.store(true, Ordering::Relaxed);
        cpu.wake_pending.store(false, Ordering::Relaxed);
    });
    TEST_ONLINE.with(|n| n.set(1));
    TEST_IRQ_ENABLED.with(|enabled| enabled.set(true));
    TEST_TICKS.with(|ticks| ticks.set(0));
    TEST_FLUSHES.with(|flushes| flushes.set(0));
    TEST_LAST_FLUSH.with(|last| last.set(None));
    TEST_IPIS.with(|ipis| ipis.set(0));
    TEST_LAST_IPI.with(|last| last.set(None));
    TEST_SIP.with(|sip| sip.set(0));
}

#[cfg(test)]
fn set_test_interrupts(enabled: bool) {
    TEST_IRQ_ENABLED.with(|state| state.set(enabled));
}

#[cfg(test)]
fn set_test_ticks(now: u64) {
    TEST_TICKS.with(|ticks| ticks.set(now));
}

#[cfg(test)]
fn test_flush_count() -> u64 {
    TEST_FLUSHES.with(|flushes| flushes.get())
}

#[cfg(test)]
fn test_last_flush() -> Option<usize> {
    TEST_LAST_FLUSH.with(|last| last.get())
}

#[cfg(test)]
fn test_ipi_count() -> u64 {
    TEST_IPIS.with(|ipis| ipis.get())
}

#[cfg(test)]
fn test_last_ipi() -> Option<usize> {
    TEST_LAST_IPI.with(|last| last.get())
}

#[cfg(test)]
fn set_test_ssip(pending: bool) {
    TEST_SIP.with(|sip| sip.set(if pending { SIP_SSIP } else { 0 }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use port::smp::LockRank;
    use std::sync::Once;

    static NEXT_CPU: AtomicUsize = AtomicUsize::new(1);
    static REGISTERED: Once = Once::new();

    fn test_cpu() -> usize {
        let id = NEXT_CPU.fetch_add(1, Ordering::Relaxed);
        set_test_cpu(id);
        REGISTERED.call_once(register_port_smp);
        id
    }

    #[test]
    fn tp_state_identifies_the_calling_hart() {
        let id = test_cpu();
        assert_eq!(current_cpu_id(), id, "the registered hook reads tp's cpu id");
        assert_eq!(this_cpu().hartid(), id, "tp anchors the hart's own entry");
        assert_eq!(this_cpu().cpu_id(), id);
        assert!(this_cpu().online());
        assert_eq!(port::smp::current_cpu_id(), id, "port sees the arch's cpu id");
        assert_eq!(port::smp::num_online_cpus(), 1);
    }

    #[test]
    fn sie_save_restore_nests_and_is_exact() {
        test_cpu();
        set_test_interrupts(true);
        assert!(interrupts_enabled());
        let outer = port::smp::irq_save_disable();
        assert_eq!(outer, SSTATUS_SIE, "the first save reports SIE was set");
        assert!(!interrupts_enabled(), "SIE is clear while masked");
        let inner = port::smp::irq_save_disable();
        assert_eq!(inner, 0, "the nested save reports SIE was already clear");
        port::smp::irq_restore(inner);
        assert!(!interrupts_enabled(), "the nested restore keeps the mask");
        port::smp::irq_restore(outer);
        assert!(interrupts_enabled(), "the outer restore puts SIE back");

        // A boot that starts with interrupts masked restores them masked.
        set_test_interrupts(false);
        let saved = port::smp::irq_save_disable();
        assert_eq!(saved, 0);
        port::smp::irq_restore(saved);
        assert!(!interrupts_enabled());
    }

    #[test]
    fn prepare_block_clears_only_this_cpus_wake_flag() {
        test_cpu();
        set_wake_pending();
        assert!(wake_pending());
        assert!(take_wake_pending(), "the consume reports the racing wake");
        assert!(!take_wake_pending(), "the flag is one-shot");

        set_wake_pending();
        port::smp::prepare_block();
        assert!(!wake_pending(), "prepare_block closes the lost-wakeup window");
    }

    #[test]
    fn tlb_flush_ticks_and_ipis_reach_the_arch_hooks() {
        let id = test_cpu();
        assert_eq!(test_flush_count(), 0);

        port::smp::local_tlb_flush(Some(0x4000));
        assert_eq!(test_last_flush(), Some(0x4000));
        port::smp::local_tlb_flush(None);
        assert_eq!(test_last_flush(), None);
        assert_eq!(test_flush_count(), 2);
        assert_eq!(
            port::smp::cpu_counts(id).expect("this cpu has counters").tlb_purges,
            2,
            "the portable counter rides the arch flush"
        );

        port::smp::send_resched_ipi(7);
        port::smp::send_shootdown_ipi(8);
        assert_eq!(test_ipi_count(), 2);
        assert_eq!(test_last_ipi(), Some(8));

        set_test_ticks(42);
        assert_eq!(port::smp::ticks(), 42, "the watchdog clock is the arch's");
    }

    #[test]
    fn software_interrupt_pending_round_trips_through_sip() {
        test_cpu();
        assert!(!software_interrupt_pending());
        set_test_ssip(true);
        assert!(software_interrupt_pending(), "SSIP reads as pending");
        clear_software_interrupt();
        assert!(!software_interrupt_pending(), "csrc clears the pending bit");
    }

    #[test]
    fn port_rank_stack_enforces_strict_order_on_this_cpu() {
        test_cpu();
        port::smp::rank_before_acquire(LockRank::ProcTable, "proc_table");
        let inversion = std::panic::catch_unwind(|| {
            port::smp::rank_before_acquire(LockRank::DevTop, "dev_top");
        });
        assert!(inversion.is_err(), "50 -> 10 must panic");
        port::smp::rank_after_release(LockRank::ProcTable, "proc_table");

        port::smp::rank_before_acquire(LockRank::ProcTable, "proc_table");
        port::smp::rank_before_acquire(LockRank::PageAlloc, "page_alloc");
        // Non-LIFO release clears the held set cleanly (SMP-12).
        port::smp::rank_after_release(LockRank::ProcTable, "proc_table");
        port::smp::rank_after_release(LockRank::PageAlloc, "page_alloc");
    }
}
