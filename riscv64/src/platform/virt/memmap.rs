//! Kernel identity address space: low IO window, DTB RAM windows, kernel
//! section permissions (RX/RO/RW) and PCI MMIO windows.

use port::fdt::DeviceTree;
use port::Result;

use crate::platform::virt::board;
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

/// Physical span of the loaded kernel image (for DMA pool exclusion).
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

/// Identity-map every physical window the kernel touches and activate the
/// Sv39 kernel root.
#[cfg(not(test))]
pub fn init(dt: &DeviceTree) -> Result<()> {
    let mut mem = HeapMemory;
    let mut root = Sv39::new(&mut mem)?;
    let svpbmt = board::cpu_has_extension(dt, "svpbmt");
    let io_flags = if svpbmt { Flags::mmio() } else { Flags::mmio_pma() };

    // Low 32 GiB: device MMIO by default (PBMT=IO when Svpbmt exists,
    // otherwise PMA), NX.  The high PCIe 64-bit window on QEMU virt
    // (16 GiB..32 GiB) lands in this span, and K1's memory banks are
    // overlaid cacheable below.
    for i in 0..32u64 {
        let base = i * vm::PAGE_SIZE_1G;
        root.map_replace(&mut mem, base, base, PageSize::Page1G, io_flags)?;
    }

    // DTB RAM windows (multi-bank aware) mapped cacheable RW, NX.
    for (base, len) in board::memory_ranges(dt) {
        root.map_range(&mut mem, base, base, len, Flags::kernel_rw())?;
    }

    // Kernel image sections, 2 MiB-aligned by kernel.ld.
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

    // PCIe windows from the DTB: IO/strongly ordered, NX.
    if let Some(pci) = board::pci_info(dt) {
        if pci.ecam_size != 0 {
            root.map_range(
                &mut mem,
                pci.ecam_base,
                pci.ecam_base,
                pci.ecam_size,
                io_flags,
            )?;
        }
        for range in pci.ranges.iter().filter(|r| r.is_mem()) {
            if range.len != 0 {
                root.map_range(
                    &mut mem,
                    range.parent,
                    range.parent,
                    range.len,
                    io_flags,
                )?;
            }
        }
    }

    vm::set_kernel_root(root.root());
    vm::activate(root.root());
    Ok(())
}

#[cfg(test)]
pub fn init(_dt: &DeviceTree) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_section_symbols_are_ordered() {
        // Host tests have no linker script symbols; only assert the
        // mapping helper accepts an identity region.
        let mut mem = vm::VecMemory::new();
        let mut root = Sv39::new(&mut mem).unwrap();
        root.map_range(&mut mem, 0x8000_0000, 0x8000_0000, 0x4000_0000, Flags::kernel_rw())
            .unwrap();
        let t = root.translate(&mem, 0x8020_1234).unwrap();
        assert_eq!(t.pa, 0x8020_1234);
        assert_eq!(t.flags.pbmt, vm::Pbmt::Pma);
        assert!(!t.flags.x);
    }
}
