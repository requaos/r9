//! DTB facts for the Orange Pi RV2 / SpacemiT K1 board.

use alloc::vec::Vec;

use port::fdt::{DeviceTree, Node};

pub const UART0_BASE: u64 = 0xD401_7000;
pub const UART0_SIZE: u64 = 0x100;
pub const UART0_IRQ: u32 = 42;
pub const UART_REG_SHIFT: u32 = 2;
pub const UART_REG_IO_WIDTH: u32 = 4;
pub const UART_BAUD: u32 = 115_200;
pub const UART_CLOCK_HZ: u32 = 14_745_600;

pub const PLIC_BASE: u64 = 0xE000_0000;
pub const PLIC_SIZE: u64 = 0x0400_0000;
pub const PLIC_NDEV: u32 = 159;

pub const K1_TIMEBASE_HZ: u64 = 24_000_000;
pub const K1_CACHE_BLOCK_SIZE: usize = 64;
pub const LOW_2G_LIMIT: u64 = 0x8000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UartInfo {
    pub base: u64,
    pub size: u64,
    pub irq: u32,
    pub reg_shift: u32,
    pub reg_io_width: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct PlicInfo {
    pub base: u64,
    pub size: u64,
    pub ndev: u32,
    pub harts: usize,
}

pub const fn requires_low_2g_dma() -> bool {
    true
}

pub const fn mmio_probe_addr() -> u64 {
    UART0_BASE
}

pub fn is_target_board(dt: &DeviceTree) -> bool {
    dt.find_compatible("xunlong,orangepi-rv2").next().is_some()
        || dt.find_compatible("spacemit,k1").next().is_some()
}

fn first_reg(dt: &DeviceTree, node: Node) -> Option<(u64, u64)> {
    for reg in dt.property_translated_reg_iter(node) {
        if let Some(rb) = reg.regblock() {
            return Some((rb.addr, rb.len.unwrap_or(0)));
        }
    }
    dt.property_reg_iter(node).next().map(|rb| (rb.addr, rb.len.unwrap_or(0)))
}

fn property_u32(dt: &DeviceTree, node: Node, name: &str) -> Option<u32> {
    let prop = dt.property(&node, name)?;
    dt.property_value_as_u32(&prop)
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
    K1_TIMEBASE_HZ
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
    K1_CACHE_BLOCK_SIZE
}

pub fn plic_info(dt: &DeviceTree) -> Option<PlicInfo> {
    let node = dt
        .find_compatible("spacemit,k1-plic")
        .next()
        .or_else(|| dt.find_compatible("sifive,plic-1.0.0").next())
        .or_else(|| dt.find_compatible("riscv,plic0").next())?;
    let (base, size) = first_reg(dt, node).unwrap_or((PLIC_BASE, PLIC_SIZE));
    let ndev = property_u32(dt, node, "riscv,ndev").unwrap_or(PLIC_NDEV);
    let harts = cpu_ids(dt).len().max(1);
    Some(PlicInfo { base, size, ndev, harts })
}

pub fn uart_info(dt: &DeviceTree) -> UartInfo {
    let node = dt
        .find_compatible("spacemit,k1-uart")
        .next()
        .or_else(|| dt.find_compatible("intel,xscale-uart").next());
    if let Some(node) = node {
        let (base, size) = first_reg(dt, node).unwrap_or((UART0_BASE, UART0_SIZE));
        let irq = dt
            .property(&node, "interrupts")
            .map(|prop| dt.property_value_as_u32_iter(&prop).next().unwrap_or(UART0_IRQ))
            .unwrap_or(UART0_IRQ);
        let reg_shift = property_u32(dt, node, "reg-shift").unwrap_or(UART_REG_SHIFT);
        let reg_io_width = property_u32(dt, node, "reg-io-width").unwrap_or(UART_REG_IO_WIDTH);
        return UartInfo {
            base,
            size: if size == 0 { UART0_SIZE } else { size },
            irq,
            reg_shift,
            reg_io_width,
        };
    }
    UartInfo {
        base: UART0_BASE,
        size: UART0_SIZE,
        irq: UART0_IRQ,
        reg_shift: UART_REG_SHIFT,
        reg_io_width: UART_REG_IO_WIDTH,
    }
}

pub fn uart_irq(dt: &DeviceTree) -> u32 {
    uart_info(dt).irq
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    struct FdtBuilder {
        structs: Vec<u8>,
        strings: Vec<u8>,
        names: Vec<(alloc::string::String, u32)>,
    }

    impl FdtBuilder {
        fn new() -> Self {
            Self { structs: Vec::new(), strings: Vec::new(), names: Vec::new() }
        }

        fn push_be(&mut self, value: u32) {
            self.structs.extend_from_slice(&value.to_be_bytes());
        }

        fn align4(&mut self) {
            while !self.structs.len().is_multiple_of(4) {
                self.structs.push(0);
            }
        }

        fn name_off(&mut self, name: &str) -> u32 {
            if let Some((_, off)) = self.names.iter().find(|(n, _)| n == name) {
                return *off;
            }
            let off = self.strings.len() as u32;
            self.strings.extend_from_slice(name.as_bytes());
            self.strings.push(0);
            self.names.push((alloc::string::String::from(name), off));
            off
        }

        fn begin_node(&mut self, name: &str) {
            self.push_be(1);
            self.structs.extend_from_slice(name.as_bytes());
            self.structs.push(0);
            self.align4();
        }

        fn end_node(&mut self) {
            self.push_be(2);
        }

        fn prop(&mut self, name: &str, value: &[u8]) {
            let off = self.name_off(name);
            self.push_be(3);
            self.push_be(value.len() as u32);
            self.push_be(off);
            self.structs.extend_from_slice(value);
            self.align4();
        }

        fn prop_u32(&mut self, name: &str, value: u32) {
            self.prop(name, &value.to_be_bytes());
        }

        fn prop_strings(&mut self, name: &str, values: &[&str]) {
            let mut bytes = Vec::new();
            for value in values {
                bytes.extend_from_slice(value.as_bytes());
                bytes.push(0);
            }
            self.prop(name, &bytes);
        }

        fn prop_cells(&mut self, name: &str, cells: &[u32]) {
            let mut bytes = Vec::new();
            for cell in cells {
                bytes.extend_from_slice(&cell.to_be_bytes());
            }
            self.prop(name, &bytes);
        }

        fn finish(mut self) -> Vec<u8> {
            self.push_be(9);
            let off_mem_rsvmap = 40u32;
            let off_dt_struct = 56u32;
            let off_dt_strings = off_dt_struct + self.structs.len() as u32;
            let totalsize = off_dt_strings + self.strings.len() as u32;
            let mut out = Vec::new();
            for word in [
                0xd00dfeed,
                totalsize,
                off_dt_struct,
                off_dt_strings,
                off_mem_rsvmap,
                17,
                16,
                0,
                self.strings.len() as u32,
                self.structs.len() as u32,
            ] {
                out.extend_from_slice(&word.to_be_bytes());
            }
            out.extend_from_slice(&[0u8; 16]);
            out.extend_from_slice(&self.structs);
            out.extend_from_slice(&self.strings);
            out
        }
    }

    fn rv2_dtb() -> Vec<u8> {
        let mut f = FdtBuilder::new();
        f.begin_node("");
        f.prop_u32("#address-cells", 2);
        f.prop_u32("#size-cells", 2);
        f.prop_strings("compatible", &["xunlong,orangepi-rv2", "spacemit,k1"]);

        f.begin_node("memory@0");
        f.prop_strings("device_type", &["memory"]);
        f.prop_cells("reg", &[0, 0, 0, 0x8000_0000]);
        f.end_node();

        f.begin_node("memory@100000000");
        f.prop_strings("device_type", &["memory"]);
        f.prop_cells("reg", &[1, 0, 1, 0x8000_0000]);
        f.end_node();

        f.begin_node("reserved-memory");
        f.prop_u32("#address-cells", 2);
        f.prop_u32("#size-cells", 2);
        f.begin_node("opensbi@0");
        f.prop_cells("reg", &[0, 0, 0, 0x20_0000]);
        f.end_node();
        f.end_node();

        f.begin_node("cpus");
        f.prop_u32("#address-cells", 1);
        f.prop_u32("#size-cells", 0);
        f.prop_u32("timebase-frequency", 24_000_000);
        for hart in 0..8u32 {
            let name = alloc::format!("cpu@{hart}");
            f.begin_node(&name);
            f.prop_strings("device_type", &["cpu"]);
            f.prop_strings("compatible", &["riscv"]);
            f.prop_u32("reg", hart);
            f.prop_strings(
                "riscv,isa-extensions",
                &["i", "m", "a", "f", "d", "c", "svpbmt", "sstc"],
            );
            f.end_node();
        }
        f.end_node();

        f.begin_node("plic@e0000000");
        f.prop_strings("compatible", &["spacemit,k1-plic", "sifive,plic-1.0.0"]);
        f.prop_cells("reg", &[0, 0xE000_0000, 0, 0x0400_0000]);
        f.prop_u32("riscv,ndev", 159);
        f.end_node();

        f.begin_node("serial@d4017000");
        f.prop_strings("compatible", &["spacemit,k1-uart", "intel,xscale-uart"]);
        f.prop_cells("reg", &[0, 0xD401_7000, 0, 0x100]);
        f.prop_cells("interrupts", &[42]);
        f.prop_u32("reg-shift", 2);
        f.prop_u32("reg-io-width", 4);
        f.end_node();

        f.end_node();
        f.finish()
    }

    #[test]
    fn parses_rv2_memory_reserved_cpus_plic_and_uart() {
        let bytes = rv2_dtb();
        let dt = DeviceTree::new(&bytes).expect("fixture DTB parses");
        assert!(is_target_board(&dt));
        assert_eq!(
            memory_ranges(&dt),
            alloc::vec![(0, 0x8000_0000), (0x1_0000_0000, 0x1_8000_0000)]
        );
        assert_eq!(reserved_ranges(&dt), alloc::vec![(0, 0x20_0000)]);
        assert_eq!(cpu_ids(&dt), alloc::vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(cpu_has_extension(&dt, "svpbmt"));
        assert!(cpu_has_extension(&dt, "sstc"));
        assert_eq!(timebase_frequency(&dt), 24_000_000);
        assert_eq!(cache_block_size(&dt), 64);
        let plic = plic_info(&dt).expect("PLIC node");
        assert_eq!(plic.base, PLIC_BASE);
        assert_eq!(plic.ndev, 159);
        assert_eq!(plic.harts, 8);
        let uart = uart_info(&dt);
        assert_eq!(uart.base, UART0_BASE);
        assert_eq!(uart.irq, 42);
        assert_eq!(uart.reg_shift, 2);
        assert_eq!(uart.reg_io_width, 4);
        assert_eq!(uart_irq(&dt), 42);
        assert!(requires_low_2g_dma());
        assert_eq!(mmio_probe_addr(), UART0_BASE);
    }

    #[test]
    fn fallback_facts_are_k1_defaults() {
        let mut f = FdtBuilder::new();
        f.begin_node("");
        f.prop_u32("#address-cells", 2);
        f.prop_u32("#size-cells", 2);
        f.prop_strings("compatible", &["xunlong,orangepi-rv2"]);
        f.end_node();
        let bytes = f.finish();
        let dt = DeviceTree::new(&bytes).unwrap();
        assert!(is_target_board(&dt));
        assert!(plic_info(&dt).is_none());
        let uart = uart_info(&dt);
        assert_eq!(uart.base, UART0_BASE);
        assert_eq!(uart.irq, UART0_IRQ);
        assert_eq!(uart.reg_shift, UART_REG_SHIFT);
        assert_eq!(uart.reg_io_width, UART_REG_IO_WIDTH);
        assert_eq!(timebase_frequency(&dt), K1_TIMEBASE_HZ);
        assert_eq!(cache_block_size(&dt), K1_CACHE_BLOCK_SIZE);
    }

    #[test]
    fn rejects_non_k1_compatible_board() {
        let mut f = FdtBuilder::new();
        f.begin_node("");
        f.prop_u32("#address-cells", 2);
        f.prop_u32("#size-cells", 2);
        f.prop_strings("compatible", &["riscv,virt"]);
        f.end_node();
        let bytes = f.finish();
        let dt = DeviceTree::new(&bytes).unwrap();
        assert!(!is_target_board(&dt));
    }
}
