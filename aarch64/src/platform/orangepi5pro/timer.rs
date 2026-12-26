//! 24 MHz ARM Generic Timer on RK3588S (Orange Pi 5 Pro).
//!
//! The counter runs from the board's 24 MHz `xin24m` reference; CNTP PPI 14
//! maps to INTID 30.  The 1 kHz tick drives the shared scheduler clock,
//! watchdog heartbeat and dev_exec input/deadline sweeps.

#![allow(dead_code)]

use core::sync::atomic::{AtomicU64, Ordering};

use aarch64_cpu::registers::{
    CNTFRQ_EL0, CNTKCTL_EL1, CNTP_CTL_EL0, CNTP_TVAL_EL0, CNTPCT_EL0, Readable, Writeable,
};
use port::fdt::DeviceTree;

#[cfg(not(dev_exec))]
use port::iprintln;
#[cfg(not(test))]
use port::println;

pub const TIMER_FREQ_HZ: u64 = 24_000_000;
pub const CNTP_INTID: u32 = 30;

const TICKS_PER_SEC: u64 = 1000;
#[cfg(not(dev_exec))]
const PRINT_EVERY: u64 = TICKS_PER_SEC;

static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

fn discover_intid(dt: &DeviceTree) -> u32 {
    let Some(node) = dt.find_compatible("arm,armv8-timer").next() else {
        return CNTP_INTID;
    };
    let Some(interrupts) = dt.property(&node, "interrupts") else {
        return CNTP_INTID;
    };
    let mut cells = dt.property_value_as_u32_iter(&interrupts);
    while let (Some(irq_type), Some(num), Some(_flags)) = (cells.next(), cells.next(), cells.next())
    {
        if irq_type == 0x01 && num == 14 {
            return 16 + num;
        }
    }
    CNTP_INTID
}

pub fn init(dt: &DeviceTree) {
    let intid = discover_intid(dt);
    if intid != CNTP_INTID {
        println!("orangepi5pro: timer: DTB reports CNTP intid {intid}, expected {CNTP_INTID}");
    }

    if CNTFRQ_EL0.get() == 0 {
        // SAFETY: CNTFRQ_EL0 is the architected counter frequency register,
        // writable at EL1; the DTB marks it firmware-unconfigured.
        unsafe {
            core::arch::asm!(
                "msr cntfrq_el0, {}",
                in(reg) TIMER_FREQ_HZ,
                options(nomem, nostack, preserves_flags),
            );
        }
    }
    enable_el0_counter_reads();
    arm();
    enable_cntp_timer();
}

fn enable_cntp_timer() {
    CNTP_CTL_EL0.write(CNTP_CTL_EL0::ENABLE::SET);
}

fn enable_el0_counter_reads() {
    CNTKCTL_EL1.write(CNTKCTL_EL1::EL0VCTEN::TrappedNone + CNTKCTL_EL1::EL0PCTEN::TrappedNone);
}

pub fn init_secondary() {
    enable_el0_counter_reads();
    arm();
    enable_cntp_timer();
}

pub fn raw_counter() -> u64 {
    CNTPCT_EL0.get()
}

pub fn raw_counter_freq() -> u64 {
    let freq = CNTFRQ_EL0.get();
    if freq == 0 { TIMER_FREQ_HZ } else { freq }
}

fn arm() {
    let freq = raw_counter_freq();
    CNTP_TVAL_EL0.set(freq / TICKS_PER_SEC);
}

fn watchdog_threshold_ticks() -> u64 {
    if raw_counter_freq() >= 50_000_000 { 30_000 } else { 5_000 }
}

pub fn tick() {
    arm();
    port::smp::watchdog_heartbeat();
    port::smp::poll_shootdown_if_pending();
    port::smp::account_tick(crate::proc::runnable_count());
    let cpu0 = crate::smp::this_cpu().cpu_id == 0;
    let n =
        if cpu0 { TICKS.fetch_add(1, Ordering::Relaxed) } else { TICKS.load(Ordering::Relaxed) };
    #[cfg(not(dev_exec))]
    if cpu0 && n % PRINT_EVERY == 0 {
        iprintln!("tick {}", n / PRINT_EVERY);
    }
    #[cfg(dev_exec)]
    if cpu0 {
        crate::platform::pl011::cons_rx_poll();
        crate::platform::board::poll_usb_hid();
        crate::platform::board::poll_yt6801();
        if crate::platform::pl011::cons_rx_pending()
            || crate::platform::board::usb_kbd_pending()
            || port::devdraw::mouse_pending()
        {
            crate::proc::cons_input_wake();
        }
        crate::proc::tick_timeouts(n + 1);
        port::pageout::on_cpu0_tick(n + 1);
        #[cfg(dev_ip)]
        port::devip::stack::tick_check(n + 1);
        // Session polling runs in the mnt-poll kproc, not here.
    }
    if cpu0 {
        crate::platform::board::heartbeat();
        #[cfg(feature = "drv-rknn")]
        super::npu::tick();
        port::smp::watchdog_check_all(watchdog_threshold_ticks());
    }
}
