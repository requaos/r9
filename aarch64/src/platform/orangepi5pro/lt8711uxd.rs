//! Orange Pi 5 Pro LT8711UXD bridge boot power hold.
//!
//! The board gates the bridge's 1.25 V and 3.3 V rails from GPIO3_PC2
//! (`vcc3v3_dp`/`dp_en`, active high).  The bridge is strap-configured and
//! invisible on I2C, and HPD cannot assert until this rail is enabled, so the
//! line is driven high during early boot when `drv-lt8711uxd` is compiled in.

#![allow(dead_code)]

use port::Result;
use port::mcslock::{IrqSpinLock, LockNode};
use port::smp::LockRank;

use drivers::lt8711uxd::{
    BridgePowerHold, PowerActiveLevel, PowerHoldConfig, PowerLine,
};

#[cfg(not(test))]
use port::println;

use super::drivers::{Mmio, map_block};

const GPIO3_BASE: u64 = 0xFEC4_0000;
const GPIO_BANK_SIZE: usize = 0x100;
const SWPORT_DR_H: usize = 0x04;
const SWPORT_DDR_H: usize = 0x0C;
const PORT_C: u8 = 2;
const PIN_2: u8 = 2;

static BRIDGE_POWER: IrqSpinLock<Option<BridgePowerHold<Gpio3Pc2PowerLine>>> =
    IrqSpinLock::new("orangepi5pro-lt8711uxd-power", LockRank::DevMid, None);

fn wm16(mask: u16, val: u16) -> u32 {
    ((mask as u32) << 16) | (val as u32 & mask as u32)
}

struct Gpio3Pc2PowerLine {
    mmio: Mmio,
}

impl Gpio3Pc2PowerLine {
    fn map() -> Result<Self> {
        Ok(Self { mmio: map_block("gpio3", GPIO3_BASE, GPIO_BANK_SIZE)? })
    }
}

impl PowerLine for Gpio3Pc2PowerLine {
    fn available(&self) -> bool {
        true
    }

    fn set_level(&mut self, high: bool) -> Result<()> {
        let (offset, mask) = if PORT_C as u32 * 8 + PIN_2 as u32 >= 16 {
            let bit = (PORT_C as u32 * 8 + PIN_2 as u32 - 16) as u16;
            (SWPORT_DR_H, 1u16 << bit)
        } else {
            return Err("lt8711uxd: unexpected low GPIO half");
        };
        // Data first, then output direction, matching GpioV2::drive.
        self.mmio.write32(offset, wm16(mask, if high { mask } else { 0 }));
        self.mmio.write32(SWPORT_DDR_H, wm16(mask, mask));
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        if us > 0 {
            crate::io::delay(us.saturating_mul(1500));
        }
    }
}

/// Drive the bridge power rail high once during boot and keep the hold state.
pub fn init_boot_power() {
    let node = LockNode::new();
    let mut guard = BRIDGE_POWER.lock(&node);
    if guard.is_some() {
        return;
    }
    let line = match Gpio3Pc2PowerLine::map() {
        Ok(line) => line,
        Err(e) => {
            println!("orangepi5pro: lt8711uxd power map failed: {e}");
            return;
        }
    };
    let config = PowerHoldConfig::new(PowerActiveLevel::ActiveHigh);
    let mut hold = BridgePowerHold::new(line, config);
    match hold.hold_from_boot() {
        Ok(()) => {
            println!("orangepi5pro: lt8711uxd bridge power held from boot (GPIO3_PC2)");
            *guard = Some(hold);
        }
        Err(e) => println!("orangepi5pro: lt8711uxd power hold failed: {e}"),
    }
}

/// Whether the bridge power hold has been applied successfully.
pub fn power_held() -> bool {
    let node = LockNode::new();
    BRIDGE_POWER.lock(&node).as_ref().is_some_and(|hold| hold.is_held())
}

/// Idempotently re-check/re-apply the bridge power hold.
pub fn ensure_power() -> Result<()> {
    let node = LockNode::new();
    let mut guard = BRIDGE_POWER.lock(&node);
    let Some(hold) = guard.as_mut() else {
        return Err("lt8711uxd: power hold not initialized");
    };
    hold.ensure_enabled()
}
