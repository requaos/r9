//! Supervisor timer: Sstc `stimecmp` when available, legacy SBI timer
//! (`SBI_SET_TIMER`) as fallback.  Timebase comes from the DTB.

use core::sync::atomic::{AtomicU64, Ordering};

use port::fdt::DeviceTree;

use crate::platform::virt::board;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerMode {
    Sstc,
    Sbi,
}

static FREQ_HZ: AtomicU64 = AtomicU64::new(10_000_000);
static INTERVAL: AtomicU64 = AtomicU64::new(100_000);
static TICKS: AtomicU64 = AtomicU64::new(0);
static MODE: AtomicU64 = AtomicU64::new(0); // 0=none, 1=sstc, 2=sbi

const CSR_STIMECMP: u64 = 0x14d;

pub fn timebase_hz() -> u64 {
    FREQ_HZ.load(Ordering::Relaxed)
}

pub fn interval_ticks() -> u64 {
    INTERVAL.load(Ordering::Relaxed)
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn mode() -> Option<TimerMode> {
    match MODE.load(Ordering::Relaxed) {
        1 => Some(TimerMode::Sstc),
        2 => Some(TimerMode::Sbi),
        _ => None,
    }
}

pub fn mode_name() -> &'static str {
    match mode() {
        Some(TimerMode::Sstc) => "sstc",
        Some(TimerMode::Sbi) => "sbi",
        None => "none",
    }
}

/// Convert raw `time` ticks to microseconds.
pub fn ticks_to_us(time: u64, freq_hz: u64) -> u64 {
    if freq_hz == 0 {
        return 0;
    }
    let mhz = freq_hz / 1_000_000;
    if mhz == 0 {
        time.saturating_mul(1_000_000) / freq_hz
    } else {
        time / mhz
    }
}

pub fn monotonic_us() -> Option<u64> {
    let freq = timebase_hz();
    if mode().is_none() || freq == 0 {
        return None;
    }
    Some(ticks_to_us(read_time(), freq))
}

#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn read_time() -> u64 {
    let now: u64;
    // SAFETY: rdtime reads the architected time CSR; no memory operands.
    unsafe {
        core::arch::asm!("rdtime {now}", now = out(reg) now, options(nomem, nostack));
    }
    now
}

#[cfg(not(all(not(test), target_arch = "riscv64")))]
pub fn read_time() -> u64 {
    0
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn write_stimecmp(v: u64) {
    // SAFETY: stimecmp (CSR 0x14d) is the Sstc supervisor timer compare
    // register, writable when the extension is present.
    unsafe {
        core::arch::asm!("csrw 0x14d, {v}", v = in(reg) v, options(nostack));
    }
}

#[cfg(not(all(not(test), target_arch = "riscv64")))]
fn write_stimecmp(_v: u64) {}

#[cfg(all(not(test), not(target_arch = "riscv64")))]
fn write_stimecmp(_v: u64) {}

pub fn arm_next(delta: u64) {
    let next = read_time().saturating_add(delta);
    match mode() {
        Some(TimerMode::Sstc) => write_stimecmp(next),
        Some(TimerMode::Sbi) => {
            crate::sbi::set_timer(next);
        }
        None => {}
    }
}

/// Programme the first deadline and enable STIE.
pub fn init(dt: &DeviceTree) {
    let freq = board::timebase_frequency(dt).max(1);
    FREQ_HZ.store(freq, Ordering::Relaxed);
    // 100 Hz tick (10 ms); at least one tick.
    let interval = (freq / 100).max(1);
    INTERVAL.store(interval, Ordering::Relaxed);
    let sstc = board::cpu_has_extension(dt, "sstc");
    let mode = if sstc { TimerMode::Sstc } else { TimerMode::Sbi };
    MODE.store(
        match mode {
            TimerMode::Sstc => 1,
            TimerMode::Sbi => 2,
        },
        Ordering::Relaxed,
    );
    crate::trap::enable_irq_source(crate::trap::SIE_STIE);
    arm_next(interval);
}

/// Re-arm this hart's timer after a timer interrupt and count the tick.
pub fn handle_interrupt() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    arm_next(interval_ticks());
}

/// Arm a secondary hart's own timer (per-hart stimecmp/SBI timer).
pub fn init_secondary() {
    if mode().is_some() {
        crate::trap::enable_irq_source(crate::trap::SIE_STIE);
        arm_next(interval_ticks());
    }
}

/// Spin (with IRQs enabled through `idle_wait`) until `want` more ticks or
/// roughly 200 ms elapse.  Returns the number of ticks observed.
pub fn self_check() -> (bool, u64) {
    if mode().is_none() {
        return (false, 0);
    }
    let start = ticks();
    let freq = timebase_hz();
    let deadline = read_time().saturating_add(freq / 5);
    crate::trap::unmask_irq();
    while ticks() < start + 3 && read_time() < deadline {
        core::hint::spin_loop();
    }
    let got = ticks().saturating_sub(start);
    (got >= 1, got)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microsecond_conversion() {
        assert_eq!(ticks_to_us(10_000_000, 10_000_000), 1_000_000);
        assert_eq!(ticks_to_us(24_000_000, 24_000_000), 1_000_000);
        assert_eq!(ticks_to_us(5, 0), 0);
        assert_eq!(ticks_to_us(0, 10_000_000), 0);
    }

    #[test]
    fn mode_names() {
        MODE.store(1, Ordering::Relaxed);
        assert_eq!(mode(), Some(TimerMode::Sstc));
        assert_eq!(mode_name(), "sstc");
        MODE.store(2, Ordering::Relaxed);
        assert_eq!(mode(), Some(TimerMode::Sbi));
        MODE.store(0, Ordering::Relaxed);
        assert_eq!(mode(), None);
    }
}
