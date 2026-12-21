//! Raspberry Pi 4B time-of-day clock anchored on the 54 MHz ARM generic timer.
//!
//! Pi 4B has no onboard battery-backed RTC; epoch starts at boot (0) until
//! userland adjusts `#c/bintime` via NTP or an external I2C RTC.

#![cfg_attr(not(dev_exec), allow(dead_code))]

use port::tod::{Adjust, Tod};

static TOD: Tod = Tod::new();

fn reading_at(cntpct: u64, cntfrq: u64) -> Option<(u64, u64)> {
    if let Some(clock) = TOD.get(cntpct) {
        return Some(clock);
    }
    if cntfrq == 0 {
        return None;
    }
    TOD.publish(cntpct, cntfrq, 0);
    TOD.get(cntpct)
}

#[cfg(dev_exec)]
pub fn nsec_epoch() -> Option<u64> {
    reading_at(super::timer::raw_counter(), super::timer::raw_counter_freq()).map(|(nsec, _)| nsec)
}

#[cfg(dev_exec)]
pub fn bintime() -> Option<port::devcons::BinTime> {
    let cntpct = super::timer::raw_counter();
    let (nsec, hz) = reading_at(cntpct, super::timer::raw_counter_freq())?;
    Some(port::devcons::BinTime { nsec, ticks: cntpct, hz })
}

#[cfg(dev_exec)]
pub fn adjust(adjust: Adjust) -> Result<(), &'static str> {
    TOD.adjust(super::timer::raw_counter(), adjust)
}

#[cfg(dev_exec)]
pub fn wait_millis(ms: u64) {
    let hz = super::timer::raw_counter_freq();
    if hz == 0 {
        return;
    }
    let delta = hz.saturating_mul(ms) / 1000;
    let start = super::timer::raw_counter();
    while super::timer::raw_counter().wrapping_sub(start) < delta {
        core::hint::spin_loop();
    }
}
