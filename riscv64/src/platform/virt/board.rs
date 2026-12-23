//! DTB facts for the QEMU `virt` machine (and the same parser shapes
//! reused on the K1 device tree).

use alloc::vec::Vec;

use port::fdt::{DeviceTree, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciRange {
    pub flags: u32,
    pub child: u64,
    pub parent: u64,
    pub len: u64,
}

impl PciRange {
    /// PCI space code in the high cell: 1 = I/O, 2 = 32-bit memory,
    /// 3 = 64-bit memory.
    pub const fn space(&self) -> u32 {
        (self.flags >> 24) & 0x3
    }

    pub const fn is_mem(&self) -> bool {
        self.space() == 2 || self.space() == 3
    }

    pub const fn is_64bit_mem(&self) -> bool {
        self.space() == 3
    }
}

#[derive(Clone, Debug)]
pub struct PciInfo {
    pub ecam_base: u64,
    pub ecam_size: u64,
    pub ranges: Vec<PciRange>,
}

#[derive(Clone, Copy, Debug)]
pub struct PlicInfo {
    pub base: u64,
    pub size: u64,
    pub ndev: u32,
    pub harts: usize,
}

fn be32(bytes: &[u8], off: usize) -> Option<u32> {
    bytes.get(off..off + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()))
}

/// Decode a PCI host-bridge `ranges` property: each entry is
/// `[flags, child_hi, child_lo, parent_hi, parent_lo, size_hi, size_lo]`.
pub fn parse_pci_ranges(bytes: &[u8]) -> Vec<PciRange> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 28 <= bytes.len() {
        let flags = be32(bytes, i).unwrap();
        let child = (u64::from(be32(bytes, i + 4).unwrap()) << 32)
            | u64::from(be32(bytes, i + 8).unwrap());
        let parent = (u64::from(be32(bytes, i + 12).unwrap()) << 32)
            | u64::from(be32(bytes, i + 16).unwrap());
        let len = (u64::from(be32(bytes, i + 20).unwrap()) << 32)
            | u64::from(be32(bytes, i + 24).unwrap());
        out.push(PciRange { flags, child, parent, len });
        i += 28;
    }
    out
}

pub fn memory_ranges(dt: &DeviceTree) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for node in dt.find_device_type("memory") {
        for reg in dt.property_translated_reg_iter(node) {
            if let Some(rb) = reg.regblock()
                && let Some(len) = rb.len
                && len > 0
            {
                out.push((rb.addr, len));
            }
        }
    }
    if out.is_empty() {
        for node in dt.find_device_type("memory") {
            for rb in dt.property_reg_iter(node) {
                if let Some(len) = rb.len
                    && len > 0
                {
                    out.push((rb.addr, len));
                }
            }
        }
    }
    out
}

fn first_reg(dt: &DeviceTree, node: Node) -> Option<(u64, u64)> {
    for reg in dt.property_translated_reg_iter(node) {
        if let Some(rb) = reg.regblock() {
            return Some((rb.addr, rb.len.unwrap_or(0)));
        }
    }
    dt.property_reg_iter(node).next().map(|rb| (rb.addr, rb.len.unwrap_or(0)))
}

/// Dense hart ids of every enabled `riscv` CPU node under `/cpus`.
pub fn cpu_ids(dt: &DeviceTree) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(root) = dt.root() else { return out };
    for child in dt.children(&root) {
        if dt.node_name(&child) != Some("cpus") {
            continue;
        }
        for cpu in dt.children(&child) {
            let is_cpu = dt
                .property(&cpu, "device_type")
                .and_then(|p| dt.property_value_bytes(&p))
                .is_some_and(|b| b.starts_with(b"cpu\0"));
            if !is_cpu {
                continue;
            }
            if let Some(reg) = dt.property_reg_iter(cpu).next() {
                let id = reg.addr as usize;
                if id < crate::smp::MAX_CPUS && !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

pub fn cpu_has_extension(dt: &DeviceTree, ext: &str) -> bool {
    let want = ext.as_bytes();
    for node in dt.find_compatible("riscv") {
        let Some(prop) = dt.property(&node, "riscv,isa-extensions") else { continue };
        let Some(bytes) = dt.property_value_bytes(&prop) else { continue };
        for item in bytes.split(|&b| b == 0) {
            if item == want {
                return true;
            }
        }
        return false;
    }
    false
}

/// Timebase frequency from `/cpus/timebase-frequency` (10 MHz on QEMU
/// virt, 24 MHz on SpacemiT K1).
pub fn timebase_frequency(dt: &DeviceTree) -> u64 {
    if let Some(root) = dt.root() {
        for child in dt.children(&root) {
            if dt.node_name(&child) == Some("cpus")
                && let Some(prop) = dt.property(&child, "timebase-frequency")
                && let Some(v) = dt.property_value_as_u32(&prop)
                && v != 0
            {
                return u64::from(v);
            }
        }
    }
    10_000_000
}

pub fn cache_block_size(dt: &DeviceTree) -> usize {
    for node in dt.find_compatible("riscv") {
        let Some(prop) = dt.property(&node, "riscv,cbom-block-size") else { continue };
        if let Some(v) = dt.property_value_as_u32(&prop)
            && v > 0
        {
            return v as usize;
        }
    }
    64
}

pub fn plic_info(dt: &DeviceTree) -> Option<PlicInfo> {
    let node = dt
        .find_compatible("sifive,plic-1.0.0")
        .next()
        .or_else(|| dt.find_compatible("riscv,plic0").next())?;
    let (base, size) = first_reg(dt, node)?;
    let ndev = dt
        .property(&node, "riscv,ndev")
        .and_then(|p| dt.property_value_as_u32(&p))
        .unwrap_or(95);
    let harts = cpu_ids(dt).len().max(1);
    Some(PlicInfo { base, size, ndev, harts })
}

pub const fn requires_low_2g_dma() -> bool {
    false
}

pub const fn mmio_probe_addr() -> u64 {
    0x1000_0000
}

pub fn uart_irq(dt: &DeviceTree) -> u32 {
    let Some(node) = dt.find_compatible("ns16550a").next() else { return 10 };
    let Some(prop) = dt.property(&node, "interrupts") else { return 10 };
    dt.property_value_as_u32_iter(&prop).next().unwrap_or(10)
}

/// Reserved-memory child windows (OpenSBI/OP-TEE/DTB reservations).
pub fn reserved_ranges(dt: &DeviceTree) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let Some(root) = dt.root() else { return out };
    for child in dt.children(&root) {
        if dt.node_name(&child) != Some("reserved-memory") {
            continue;
        }
        for rsv in dt.children(&child) {
            for reg in dt.property_translated_reg_iter(rsv) {
                if let Some(rb) = reg.regblock()
                    && let Some(len) = rb.len
                    && len > 0
                {
                    out.push((rb.addr, len));
                }
            }
        }
    }
    out
}

pub fn pci_info(dt: &DeviceTree) -> Option<PciInfo> {
    let node = dt.find_compatible("pci-host-ecam-generic").next()?;
    let (ecam_base, ecam_size) = first_reg(dt, node)?;
    let ranges = dt
        .property(&node, "ranges")
        .and_then(|p| dt.property_value_bytes(&p))
        .map(parse_pci_ranges)
        .unwrap_or_default();
    Some(PciInfo { ecam_base, ecam_size, ranges })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qemu_virt_pci_ranges() {
        // big-endian cells from the committed qemu virt DTB shape.
        let cells: [u32; 21] = [
            0x0100_0000, 0x0, 0x0, 0x0, 0x0300_0000, 0x0, 0x0001_0000, // I/O
            0x0200_0000, 0x0, 0x4000_0000, 0x0, 0x4000_0000, 0x0, 0x4000_0000, // 32-bit mem
            0x0300_0000, 0x4, 0x0, 0x4, 0x0, 0x4, 0x0, // 64-bit mem
        ];
        let mut bytes = std::vec::Vec::new();
        for c in cells {
            bytes.extend_from_slice(&c.to_be_bytes());
        }
        let ranges = parse_pci_ranges(&bytes);
        assert_eq!(ranges.len(), 3);
        assert_eq!(ranges[0].space(), 1);
        assert_eq!(ranges[0].parent, 0x0300_0000);
        assert_eq!(ranges[1].space(), 2);
        assert!(ranges[1].is_mem() && !ranges[1].is_64bit_mem());
        assert_eq!(ranges[1].parent, 0x4000_0000);
        assert_eq!(ranges[1].len, 0x4000_0000);
        assert_eq!(ranges[2].space(), 3);
        assert!(ranges[2].is_64bit_mem());
        assert_eq!(ranges[2].parent, 0x4_0000_0000);
        assert_eq!(ranges[2].len, 0x4_0000_0000);
    }
}
