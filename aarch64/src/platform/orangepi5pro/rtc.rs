//! Orange Pi 5 Pro wall clock: HYM8563 RTC on i2c6 (0xFEC8_0000, 0x51)
//! plus its 32.768 kHz CLKOUT feeding the AP6256 Wi-Fi/BT LPO input.
//!
//! The wall clock is anchored once at boot from the HYM8563 time against
//! the 24 MHz ARM generic counter through `port::tod`.

#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use port::fdt::DeviceTree;
#[cfg(any(test, feature = "drv-rk3588-aux"))]
use drivers::rk3588_aux::{RkI2c, HYM8563_ADDR, HYM8563_REG_CTRL2, hym8563_read_time};
#[cfg(dev_exec)]
use port::tod::Adjust;
use port::tod::Tod;

#[cfg(not(test))]
use port::println;

#[cfg(any(test, feature = "drv-rk3588-aux"))]
use super::drivers::{map_block, Mmio};

pub const I2C6_FALLBACK_BASE: u64 = 0xFEC8_0000;
pub const I2C6_SIZE: usize = 0x1000;
pub const I2C6_CLK_HZ: u32 = 200_000_000;
pub const I2C6_SCL_HZ: u32 = 100_000;
/// HYM8563 CLKOUT control register (outside the rk3588_aux time regs).
pub const HYM8563_REG_CLKOUT: u8 = 0x0D;
/// FE=1 (clock output enabled), FD=00 (32.768 kHz).
pub const HYM8563_CLKOUT_32K: u8 = 0x80;

static TOD: Tod = Tod::new();
static ANCHORED: AtomicBool = AtomicBool::new(false);
static BOOT_COUNTER: AtomicU64 = AtomicU64::new(0);
static BOOT_EPOCH_NS: AtomicU64 = AtomicU64::new(0);

fn find_i2c6_base(dt: &DeviceTree) -> u64 {
    for node in dt
        .find_compatible("rockchip,rk3588-i2c")
        .chain(dt.find_compatible("rockchip,rk3399-i2c"))
    {
        if let Some(reg) = dt
            .property_translated_reg_iter(node)
            .next()
            .and_then(|reg| reg.regblock())
        {
            let start = reg.addr;
            if start == I2C6_FALLBACK_BASE {
                return start;
            }
        }
    }
    I2C6_FALLBACK_BASE
}

/// Probe the HYM8563, anchor the wall clock and enable the 32.768 kHz
/// CLKOUT that the AP6256 requires as its LPO clock.
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub fn init(dt: &DeviceTree) {
    let base = find_i2c6_base(dt);
    let mmio: Mmio = match map_block("i2c6", base, I2C6_SIZE) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: rtc: i2c6 map failed: {e}");
            return;
        }
    };
    let i2c = RkI2c::new(mmio);
    if let Err(e) = i2c.init(I2C6_CLK_HZ, I2C6_SCL_HZ) {
        println!("orangepi5pro: rtc: i2c6 init failed: {e}");
        return;
    }
    match hym8563_read_time(&i2c) {
        Ok((time, voltage_low)) => match time.to_unix() {
            Ok(secs) => {
                let ns = u64::try_from(secs.saturating_mul(1_000_000_000)).unwrap_or(0);
                BOOT_EPOCH_NS.store(ns, Ordering::Relaxed);
                BOOT_COUNTER.store(super::timer::raw_counter(), Ordering::Relaxed);
                ANCHORED.store(true, Ordering::Release);
                println!(
                    "orangepi5pro: hym8563: {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC (epoch {secs}){}",
                    time.year,
                    time.month,
                    time.day,
                    time.hour,
                    time.minute,
                    time.second,
                    if voltage_low { " [VL: battery low]" } else { "" }
                );
            }
            Err(e) => println!("orangepi5pro: hym8563: time decode failed: {e}"),
        },
        Err(e) => println!(
            "orangepi5pro: hym8563: not detected on i2c6 ({e}); wall clock starts at boot epoch 0"
        ),
    }
    // CTRL2 interrupt enables off, then CLKOUT enabled at 32.768 kHz.
    if let Err(e) = i2c.write(HYM8563_ADDR, &[HYM8563_REG_CTRL2, 0])
        .and_then(|_| i2c.write(HYM8563_ADDR, &[HYM8563_REG_CLKOUT, HYM8563_CLKOUT_32K]))
    {
        println!("orangepi5pro: hym8563: 32.768 kHz CLKOUT setup failed: {e}");
    } else {
        println!("orangepi5pro: hym8563: 32.768 kHz CLKOUT enabled (AP6256 LPO)");
    }
}

#[cfg(not(any(test, feature = "drv-rk3588-aux")))]
pub fn init(_dt: &DeviceTree) {}

fn reading_at(cntpct: u64, cntfrq: u64) -> Option<(u64, u64)> {
    if let Some(clock) = TOD.get(cntpct) {
        return Some(clock);
    }
    if cntfrq == 0 {
        return None;
    }
    let epoch_ns = if ANCHORED.load(Ordering::Acquire) {
        let boot_counter = BOOT_COUNTER.load(Ordering::Relaxed);
        let elapsed = cntpct.wrapping_sub(boot_counter) as u128;
        let elapsed_ns = elapsed * 1_000_000_000 / u128::from(cntfrq);
        BOOT_EPOCH_NS
            .load(Ordering::Relaxed)
            .saturating_add(u64::try_from(elapsed_ns).unwrap_or(u64::MAX))
    } else {
        0
    };
    TOD.publish(cntpct, cntfrq, epoch_ns);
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
