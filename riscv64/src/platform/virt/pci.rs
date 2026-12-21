//! PCIe ECAM config-space access and endpoint discovery on QEMU virt.

use drivers::dwc_pcie::{
    BarAllocator, DwcCfgWindow, Endpoint, PciCaps, cfg_read32, probe_endpoint, walk_capabilities,
};
use port::fdt::DeviceTree;
use port::Result;

use crate::platform::virt::board::{self, PciInfo, PciRange};

pub struct Ecam {
    base: usize,
}

impl Ecam {
    pub fn new(base: u64) -> Ecam {
        Ecam { base: base as usize }
    }
}

impl DwcCfgWindow for Ecam {
    fn read32(&self, off: usize) -> u32 {
        // SAFETY: ECAM base..base+size is the identity-mapped PCIe config
        // window from the DTB; off is the ECAM register offset.
        unsafe { ((self.base + off) as *const u32).read_volatile() }
    }

    fn write32(&self, off: usize, val: u32) {
        // SAFETY: as read32; volatile 32-bit store to PCIe config space.
        unsafe { ((self.base + off) as *mut u32).write_volatile(val) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvmeProbe {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u32,
    pub bar_addr: u64,
    pub bar_size: u64,
    pub is_64bit: bool,
}

/// Choose the BAR allocation window matching the endpoint's BAR width.
pub fn select_bar_window(ranges: &[PciRange], is_64bit: bool) -> Option<(u64, u64)> {
    ranges
        .iter()
        .find(|r| {
            if is_64bit {
                r.is_64bit_mem()
            } else {
                r.space() == 2
            }
        })
        .map(|r| (r.parent, r.len))
}

fn bar_is_64bit(ecam: &Ecam, bus: u8, dev: u8, func: u8) -> bool {
    let bar0 = cfg_read32(ecam, bus, dev, func, 0x10);
    ((bar0 >> 1) & 0x3) == 0x2
}

fn probe_one(ecam: &Ecam, idx: &PciInfo, bus: u8, dev: u8, func: u8) -> Result<Option<(Endpoint, PciCaps)>> {
    let id = cfg_read32(ecam, bus, dev, func, 0x00);
    if id & 0xffff == 0xffff {
        return Ok(None);
    }
    let class_rev = cfg_read32(ecam, bus, dev, func, 0x08);
    let class_code = (class_rev >> 8) & 0x00ff_ffff;
    if class_code != drivers::dwc_pcie::PCI_CLASS_NVME {
        return Ok(None);
    }
    let is64 = bar_is_64bit(ecam, bus, dev, func);
    let (base, len) = select_bar_window(&idx.ranges, is64)
        .ok_or("pci: DTB has no matching BAR window")?;
    let mut alloc = BarAllocator::new(base, len)?;
    let ep = probe_endpoint(ecam, bus, dev, func, &mut alloc)?;
    let caps = walk_capabilities(ecam, bus, dev, func)?;
    Ok(Some((ep, caps)))
}

/// Walk the root bus for an NVMe-class endpoint and assign its BARs.
pub fn probe_nvme(dt: &DeviceTree) -> Result<Option<(NvmeProbe, PciCaps)>> {
    let info = board::pci_info(dt).ok_or("pci: no ECAM node in DTB")?;
    let ecam = Ecam::new(info.ecam_base);
    for dev in 0u8..32 {
        for func in 0u8..8 {
            if let Some((ep, caps)) = probe_one(&ecam, &info, 0, dev, func)? {
                let bar = ep
                    .bars
                    .iter()
                    .find(|b| b.index == 0)
                    .ok_or("pci: NVMe endpoint has no BAR0")?;
                let probe = NvmeProbe {
                    bus: ep.bus,
                    dev: ep.dev,
                    func: ep.func,
                    vendor_id: ep.vendor_id,
                    device_id: ep.device_id,
                    class_code: ep.class_code,
                    bar_addr: bar.address,
                    bar_size: bar.size,
                    is_64bit: bar.is_64bit,
                };
                return Ok(Some((probe, caps)));
            }
        }
    }
    Ok(None)
}

/// Direct config-space write helper for tests/diagnostics.
pub fn write_cfg(base: usize, off: usize, val: u32) {
    let ecam = Ecam { base };
    ecam.write32(off, val);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::virt::board::parse_pci_ranges;

    #[test]
    fn chooses_32bit_and_64bit_bar_windows() {
        let cells: [u32; 21] = [
            0x0100_0000, 0x0, 0x0, 0x0, 0x0300_0000, 0x0, 0x0001_0000,
            0x0200_0000, 0x0, 0x4000_0000, 0x0, 0x4000_0000, 0x0, 0x4000_0000,
            0x0300_0000, 0x4, 0x0, 0x4, 0x0, 0x4, 0x0,
        ];
        let mut bytes = std::vec::Vec::new();
        for c in cells {
            bytes.extend_from_slice(&c.to_be_bytes());
        }
        let ranges = parse_pci_ranges(&bytes);
        assert_eq!(select_bar_window(&ranges, false), Some((0x4000_0000, 0x4000_0000)));
        assert_eq!(select_bar_window(&ranges, true), Some((0x4_0000_0000, 0x4_0000_0000)));
    }
}
