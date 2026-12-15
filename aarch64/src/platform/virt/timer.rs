// EL1 physical timer on virt. Derive the countdown from CNTFRQ_EL0 rather
// than assuming the same counter frequency under TCG and HVF. CNTP is PPI 14
// (INTID 30); enabling it with IMASK clear raises the interrupt.

use core::sync::atomic::{AtomicU64, Ordering};

use aarch64_cpu::registers::{
    CNTFRQ_EL0, CNTKCTL_EL1, CNTP_CTL_EL0, CNTP_TVAL_EL0, CNTPCT_EL0, Readable, Writeable,
};
use port::fdt::DeviceTree;

#[cfg(not(dev_exec))]
use port::iprintln;
#[cfg(not(test))]
use port::println;

/// CNTP's PPI mapping (PPI 14 -> INTID 16+14), matching the committed
/// virt-gicv2.dtb timer node.  init() re-discovers it from the DTB and warns
/// if it ever disagrees; this constant is the documented fallback.
pub const CNTP_INTID: u32 = 30;

/// The 1 kHz tick gives a 1 ms round-robin slice. Only CPU 0 advances the
/// global clock; secondaries rearm their own timer for preemption.
const TICKS_PER_SEC: u64 = 1000;
/// Non-exec profiles report once per second.
#[cfg(not(dev_exec))]
const PRINT_EVERY: u64 = TICKS_PER_SEC;

static TICKS: AtomicU64 = AtomicU64::new(0);

/// Sleep and alarm deadlines use this millisecond clock.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Re-discover CNTP's INTID from the DTB timer node: interrupts is a list of
/// <type, num, flags> triples; CNTP is the PPI triple (type 0x01) with num
/// 0x0e.  PPIs map to INTID 16+num.  Fall back to CNTP_INTID if parsing finds
/// nothing (the committed virt-gicv2.dtb always carries it).
fn discover_intid(dt: &DeviceTree) -> u32 {
    let Some(node) = dt.find_compatible("arm,armv8-timer").next() else {
        return CNTP_INTID;
    };
    let Some(interrupts) = dt.property(&node, "interrupts") else {
        return CNTP_INTID;
    };
    let mut cells = dt.property_value_as_u32_iter(&interrupts);
    while let (Some(irq_type), Some(num), Some(_flags)) =
        (cells.next(), cells.next(), cells.next())
    {
        // PPI triples have type 0x01; CNTP is PPI 14.
        if irq_type == 0x01 && num == 14 {
            return 16 + num;
        }
    }
    CNTP_INTID
}

/// Arm the generic timer.  Called by main9 after the GIC is up and before
/// trap::unmask_irq() (research P5 ordering).
pub fn init(dt: &DeviceTree) {
    let intid = discover_intid(dt);
    if intid != CNTP_INTID {
        println!("timer: DTB reports CNTP intid {intid}, expected {CNTP_INTID}");
    }

    enable_el0_counter_reads();
    arm();

    // ENABLE with IMASK clear: assert the interrupt when the countdown ends.
    CNTP_CTL_EL0.write(CNTP_CTL_EL0::ENABLE::SET);
}

/// Let EL0 read the virtual counter and the frequency register — the
/// std's `Instant`: `mrs x, cntvct_el0` and
/// `mrs x, cntfrq_el0`, scaled together.  Both are trapped at EL0
/// otherwise (CNTKCTL_EL1 resets to trapping), and the register is
/// per-CPU, so every CPU runs this in its own bring-up.  The kernel
/// publishes the same rate at exec as the Tos's `cyclefreq`.
fn enable_el0_counter_reads() {
    CNTKCTL_EL1.write(CNTKCTL_EL1::EL0VCTEN::TrappedNone + CNTKCTL_EL1::EL0PCTEN::TrappedNone);
}

/// Arm a SECONDARY CPU's own generic timer.  The CNTP registers
/// are per-CPU architectural state (each core's EL1 physical timer), so
/// the secondary's bring-up tail re-runs just the arm + enable: the DTB
/// re-discovery is the BSP's (one INTID, already warned on), and the
/// GIC-side PPI 30 enable for this CPU already ran in
/// gic::init_secondary_cpu (the banked ISENABLER0 write).
pub fn init_secondary() {
    enable_el0_counter_reads();
    arm();
    CNTP_CTL_EL0.write(CNTP_CTL_EL0::ENABLE::SET);
}

/// The raw physical counter (CNTPCT_EL0) — the wall-clock source the SMP
/// bring-up's bounded online-wait measures with (the BSP spins there with
/// IRQs masked, so the 1 kHz TICKS cannot advance).
pub fn raw_counter() -> u64 {
    CNTPCT_EL0.get()
}

/// The physical counter's frequency (CNTFRQ_EL0) — pairs with
/// [`raw_counter`] to turn a tick budget into a wall-clock budget.
pub fn raw_counter_freq() -> u64 {
    CNTFRQ_EL0.get()
}

/// (Re-)arm the countdown from the runtime frequency.  CNTFRQ_EL0 is read
/// every time -- 62.5 MHz under TCG vs 24 MHz under HVF are both measured
/// values, so nothing is hardcoded.
fn arm() {
    let freq = CNTFRQ_EL0.get();
    CNTP_TVAL_EL0.set(freq / TICKS_PER_SEC);
}

/// The SMP-12 (D-26) cross-CPU deadlock watchdog threshold, in ticks
/// (1 tick = 1 ms), keyed off the runtime counter frequency rather than a
/// hardcoded venue flag: 24 MHz is HVF's measured CNTFRQ (5 s of guest
/// time is hugely generous against the microsecond-scale critical
/// sections), 62.5 MHz is TCG's — where the virtual counter tracks host
/// time while every guest critical section stretches under emulation, so
/// the same guest-time wait covers far less progress (05-RESEARCH 3.2's
/// x6 TCG scaling).
fn watchdog_threshold_ticks() -> u64 {
    if CNTFRQ_EL0.get() >= 50_000_000 { 30_000 } else { 5_000 }
}

/// Reload TVAL on each CPU. Only CPU 0 advances global time and sweeps shared
/// deadlines. The trap dispatcher preempts an interrupted EL0 context after
/// GIC EOI, so an off-CPU process cannot leave the line active.
///
/// Use bounded interrupt logging because interrupted code can hold the
/// regular console lock. Exec profiles suppress tick logging.
pub fn tick() {
    arm();
    // The per-CPU progress heartbeat — every CPU's tick, every
    // config (a no-op in release builds and before register_port_smp).
    port::smp::watchdog_heartbeat();
    // Poll on every CPU so pending epochs can progress without a dedicated SGI.
    // IRQ masking can delay the next tick.
    port::smp::poll_shootdown_if_pending();
    // The tick's per-CPU accounting — the load decay and the
    // window's cycle total; one cycle read and two relaxed stores, no lock.
    port::smp::account_tick(crate::proc::runnable_count());
    let cpu0 = crate::smp::this_cpu().cpu_id == 0;
    // The global 1 kHz timebase: CPU 0 only (T-05-18).
    let n = if cpu0 { TICKS.fetch_add(1, Ordering::Relaxed) } else { TICKS.load(Ordering::Relaxed) };
    #[cfg(not(dev_exec))]
    if cpu0 && n % PRINT_EVERY == 0 {
        iprintln!("tick {}", n / PRINT_EVERY);
    }
    #[cfg(dev_exec)]
    if cpu0 {
        // Only CPU 0 sweeps global deadlines and checks pager pressure.
        crate::proc::tick_timeouts(n + 1);
        port::pageout::on_cpu0_tick(n + 1);
        // The stack's deadlines are in milliseconds. Wake waiters from the IRQ;
        // polling runs in process context.
        #[cfg(dev_ip)]
        port::devip::stack::tick_check(n + 1);
        // The sealed-session poll hook (DIST-15): non-blocking and
        // allocation-free; a session's own deadline closes it.
        port::devmnt::poll_sessions(n + 1);
        // Poll the UART FIFO directly before the wake check
        // — a byte that misses its RX/RT interrupt is collected here
        // within one tick, never lost until the next byte arrives.
        crate::platform::pl011::cons_rx_poll();
        // Sample input at ingestion so modifiers pair with the right click.
        #[cfg(dev_gpu)]
        crate::platform::pci::pump_virtio_input();
        #[cfg(dev_gpu)]
        let input_pending = crate::platform::pci::virtio_input_pending();
        #[cfg(not(dev_gpu))]
        let input_pending = false;
        #[cfg(dev_gpu)]
        let mouse_pending = port::devdraw::mouse_pending();
        #[cfg(not(dev_gpu))]
        let mouse_pending = false;
        if crate::platform::pl011::cons_rx_pending() || input_pending || mouse_pending {
            crate::proc::cons_input_wake();
        }
    }
    // SMP-12 (D-26): CPU 0's tick runs the cross-CPU deadlock watchdog —
    // a waiting CPU whose heartbeat stopped past the threshold panics
    // naming the CPU, the lock and its owner (a no-op in release builds).
    if cpu0 {
        port::smp::watchdog_check_all(watchdog_threshold_ticks());
    }
}
