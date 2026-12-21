//! Board identity shim for the non-`virt` main.rs board-info print.
//!
//! RK3588S Orange Pi 5 Pro has no VideoCore mailbox; the board identity
//! comes from the FDT root `model`/`compatible` strings.  The `mailbox`
//! symbol names are preserved so the existing non-virt `main.rs` block
//! compiles unchanged.

#![allow(dead_code)]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use port::fdt::DeviceTree;
#[cfg(not(test))]
use port::println;

#[derive(Debug, Clone, Copy)]
pub struct MacAddress {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub f: u8,
}

static MODEL_HASH: AtomicU32 = AtomicU32::new(0);
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Read the FDT root model/compatible to seed the board identity words.
pub fn init(dt: &DeviceTree) {
    let Some(root) = dt.root() else { return };
    let mut model_bytes: &[u8] = &[];
    if let Some(prop) = dt.property(&root, "model")
        && let Some(bytes) = dt.property_value_bytes(&prop)
    {
        model_bytes = bytes;
        println!(
            "orangepi5pro: board model: {}",
            core::str::from_utf8(bytes).unwrap_or("?").trim_end_matches('\0')
        );
    }
    if let Some(prop) = dt.property(&root, "compatible")
        && let Some(bytes) = dt.property_value_bytes(&prop)
    {
        let compats = core::str::from_utf8(bytes).unwrap_or("?").trim_end_matches('\0');
        println!("orangepi5pro: compatible: {compats}");
    }
    MODEL_HASH.store(fnv1a(model_bytes), Ordering::Relaxed);
    SERIAL.store(u64::from(fnv1a(model_bytes)), Ordering::Relaxed);
}

pub fn get_board_revision() -> u32 {
    MODEL_HASH.load(Ordering::Relaxed)
}

pub fn get_board_model() -> u32 {
    MODEL_HASH.load(Ordering::Relaxed)
}

pub fn get_board_serial() -> u64 {
    SERIAL.load(Ordering::Relaxed)
}

pub fn get_board_macaddr() -> MacAddress {
    let seed = SERIAL.load(Ordering::Relaxed) as u32;
    MacAddress {
        a: 0x02,
        b: (seed >> 24) as u8,
        c: (seed >> 16) as u8,
        d: (seed >> 8) as u8,
        e: seed as u8,
        f: 0x01,
    }
}

pub fn get_firmware_revision() -> u32 {
    0
}

pub fn set_clock_rate(_clock_id: u32, _rate_hz: u32, _skip_setting_turbo: u32) {}
