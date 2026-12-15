//! Report firmware IOMMU translation state without changing it. Drivers
//! submit physical DMA addresses, which assume translation is disabled or
//! identity-mapped. Read each unit's status through the DMAR table to expose
//! this assumption at boot.

#[cfg(not(test))]
use port::println;

use super::acpi::Acpi;

/// A unit's Global Status Register, at the address its Global Command
/// Register is written to (offset 0x18: a read returns status, a write
/// issues a command — VT-d spec 10.4.3 and 10.4.4).
const GSTS: usize = 0x18;
/// Translation Enable Status, the Global Status Register's bit 31.
const TES: u32 = 1 << 31;

/// Whether a unit's Global Status Register says it is translating.
pub(crate) fn translating(gsts: u32) -> bool {
    gsts & TES != 0
}

/// The kernel address of a unit's register set, one 4 KiB page at
/// `base`.  Below the alias it is reachable as it is; above it, it is a
/// device window (directmap.rs).  `None`, named on the console, when it
/// cannot be reached.
fn unit_registers(base: u64) -> Option<usize> {
    let why = match super::pci::above_alias(base, 4096) {
        Ok(None) => None,
        Ok(Some((pa, len))) => crate::directmap::map_device(pa, len).err(),
        Err(why) => Some(why),
    };
    match why {
        None => Some(crate::proc::kaddr(base)),
        Some(why) => {
            println!("q35: iommu: the unit at {base:#x} cannot be reached: {why}");
            None
        }
    }
}

/// Print the machine's IOMMU: none, one the kernel does not read (AMD),
/// or each Intel unit with whether it is translating.  One `q35: iommu:`
/// line a fact; a unit found translating gets a second line, because
/// the DMA the kernel programs may not reach its frames on it.
pub fn report(acpi: &Acpi) {
    if acpi.ivrs {
        println!("q35: iommu: an AMD IVRS table is present — its units are not read (the kernel has no driver for them)");
    }
    let Some(dmar) = acpi.dmar else {
        if !acpi.ivrs {
            println!("q35: iommu: none — no DMAR table; devices address physical memory");
        }
        return;
    };
    println!(
        "q35: iommu: DMAR — devices form {}-bit addresses, {} unit(s)",
        dmar.host_address_width, dmar.nunits
    );
    for unit in &dmar.units[..dmar.nunits] {
        let Some(registers) = unit_registers(unit.base) else { continue };
        // SAFETY: the unit's status register, named by a table that
        // passed its checksum and gates; a 32-bit MMIO read inside the
        // page mapped above, with volatile as the MMIO floor.
        let gsts = unsafe { core::ptr::read_volatile((registers + GSTS) as *const u32) };
        println!(
            "q35: iommu: unit {:#x} segment {}{}: translation {}",
            unit.base,
            unit.segment,
            if unit.includes_all { ", every function" } else { "" },
            if translating(gsts) { "on" } else { "off" }
        );
        if translating(gsts) {
            println!(
                "q35: iommu: the firmware left translation ON — the kernel programs no IOMMU and writes physical DMA addresses, which may not reach their frames"
            );
        }
    }
    println!("q35: iommu: the kernel programs none; its DMA addresses are physical, 64 bits wide");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status bit is the top one; every other bit is the firmware's
    /// and the kernel's business is only the one.
    #[test]
    fn translation_is_the_top_status_bit() {
        assert!(!translating(0));
        assert!(!translating(1 << 30), "root table set is not translating");
        assert!(!translating(u32::MAX & !TES));
        assert!(translating(TES));
        assert!(translating(u32::MAX));
    }
}
