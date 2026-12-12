//! SMP-14's load, idle and interrupt accounting through the REGISTERED
//! arch vtable: `port/tests` binaries link `port` without `cfg(test)`, so
//! `smp::cycles()` here really is the arch hook (TSC / CNTPCT / rdtime in
//! a kernel build), not the unit tests' per-thread override.  One test:
//! the table is process-global and `register_arch` publishes once.
//!
//! cons(3): the load is the decayed milli-CPU average, the idle and
//! interrupt times are percentages, and a write resets every count.

use core::sync::atomic::{AtomicU64, Ordering};

use port::smp::{self, CpuCounts, CpuEvent, SmpArch};

/// The stand-in cycle counter: a host atomic, monotonic by the test's
/// own stores.
static CYCLES: AtomicU64 = AtomicU64::new(1_000);

fn cycles() -> u64 {
    CYCLES.load(Ordering::Relaxed)
}

static ARCH: SmpArch = SmpArch {
    current_cpu_id: || 0,
    num_online_cpus: || 1,
    irq_save_disable: || 0,
    irq_restore: |_| {},
    send_resched_ipi: |_| {},
    send_shootdown_ipi: |_| {},
    local_tlb_flush: |_| {},
    ticks: || 0,
    cycles,
    prepare_block: || {},
};

#[test]
fn accounting_rides_the_registered_cycle_hook() {
    smp::register_arch(&ARCH);
    smp::reset_cpu_counts();
    assert_eq!(smp::cpu_counts(0), Some(CpuCounts::default()));

    // Seed the tick window, then spend half of it in the idle loop.
    CYCLES.store(1_000, Ordering::Relaxed);
    smp::account_tick(1);
    smp::enter_idle();
    assert!(smp::is_idle());
    CYCLES.fetch_add(500, Ordering::Relaxed);
    smp::exit_idle();
    assert!(!smp::is_idle());
    CYCLES.fetch_add(500, Ordering::Relaxed);
    smp::account_tick(1);
    let idle = smp::cpu_counts(0).expect("cpu 0's counts");
    assert_eq!(idle.idle_pct, 50, "half the window idle");
    assert_eq!(idle.irq_pct, 0, "no handler time");
    assert!(idle.load_milli > 0, "one runnable decays toward 1000");

    // A quarter of the next window in the outermost handler, a nested
    // pair counted once.
    smp::enter_irq();
    CYCLES.fetch_add(100, Ordering::Relaxed);
    smp::enter_irq();
    CYCLES.fetch_add(100, Ordering::Relaxed);
    smp::exit_irq();
    CYCLES.fetch_add(50, Ordering::Relaxed);
    smp::exit_irq();
    CYCLES.fetch_add(750, Ordering::Relaxed);
    smp::account_tick(1);
    let after = smp::cpu_counts(0).expect("cpu 0's counts");
    assert_eq!(after.irq_pct, 12, "250 of the 2000 accounted cycles");

    // The plain counts ride the same slot, and a write zeroes everything.
    smp::count(CpuEvent::Syscall);
    smp::count(CpuEvent::ContextSwitch);
    assert_eq!(smp::cpu_counts(0).map(|c| (c.syscalls, c.context_switches)), Some((1, 1)));
    smp::reset_cpu_counts();
    assert_eq!(
        smp::cpu_counts(0),
        Some(CpuCounts::default()),
        "the reset zeroes the counts, the load and both windows"
    );
}
