//! Kernel identity address space for the Orange Pi RV2 / SpacemiT K1.

use port::Result;
use port::fdt::DeviceTree;

#[cfg(not(test))]
use crate::platform::orangepi_rv2::board;
#[cfg(not(test))]
use crate::vm::{self, Flags, HeapMemory, PageSize, Sv39};

#[cfg(not(test))]
unsafe extern "C" {
    static __text_start: u8;
    static etext: u8;
    static erodata: u8;
    static edata: u8;
    static end: u8;
}

#[cfg(not(test))]
fn symbol_addr(sym: &u8) -> u64 {
    sym as *const u8 as u64
}

#[cfg(not(test))]
pub fn kernel_image_range() -> (u64, u64) {
    // SAFETY: kernel.ld defines these symbols as the image bounds; only
    // their addresses are read.
    unsafe { (symbol_addr(&__text_start), symbol_addr(&end)) }
}

#[cfg(test)]
pub fn kernel_image_range() -> (u64, u64) {
    (0, 0)
}

#[cfg(not(test))]
pub fn init(dt: &DeviceTree) -> Result<()> {
    let mut mem = HeapMemory;
    let mut root = Sv39::new(&mut mem)?;
    let svpbmt = board::cpu_has_extension(dt, "svpbmt");
    let io_flags = if svpbmt { Flags::mmio() } else { Flags::mmio_pma() };

    // K1 MMIO and both RAM banks live below 32 GiB; map the low window as
    // device memory, then overlay DTB RAM cacheable RW.
    for i in 0..32u64 {
        let base = i * vm::PAGE_SIZE_1G;
        root.map_replace(&mut mem, base, base, PageSize::Page1G, io_flags)?;
    }

    for (base, len) in board::memory_ranges(dt) {
        root.map_range(&mut mem, base, base, len, Flags::kernel_rw())?;
    }

    // SAFETY: the linker script defines these symbols as the live bounds
    // of the kernel image; their addresses (not contents) are the bounds.
    let (text_start, text_end, ro_end, data_end, bss_end) = unsafe {
        (
            symbol_addr(&__text_start),
            symbol_addr(&etext),
            symbol_addr(&erodata),
            symbol_addr(&edata),
            symbol_addr(&end),
        )
    };
    if text_end > text_start {
        root.map_range(
            &mut mem,
            text_start,
            text_start,
            text_end - text_start,
            Flags::kernel_rx(),
        )?;
    }
    if ro_end > text_end {
        root.map_range(&mut mem, text_end, text_end, ro_end - text_end, Flags::kernel_ro())?;
    }
    if bss_end > ro_end {
        root.map_range(&mut mem, ro_end, ro_end, bss_end - ro_end, Flags::kernel_rw())?;
    }
    let _ = data_end;

    vm::set_kernel_root(root.root());
    vm::activate(root.root());
    Ok(())
}

#[cfg(test)]
pub fn init(_dt: &DeviceTree) -> Result<()> {
    Ok(())
}
