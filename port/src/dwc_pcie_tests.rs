//! Host tests for the shared DesignWare PCIe core using logging mocks.

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use crate::dwc_pcie::{
    self, AtuType, BarAllocator, BarAssignment, DwcAtu, DwcCfgWindow, DwcDbi, IATU_CTRL1,
    IATU_CTRL2, IATU_CTRL2_ENABLE, IATU_LIMIT, IATU_LOWER_BASE, IATU_LOWER_TARGET,
    IATU_REGION_STRIDE, IATU_UNROLL_BASE, IATU_UPPER_BASE, IATU_UPPER_TARGET, LINK_CAP_SPEED_MASK,
    LinkSpeed, N_FTS_MASK, OutboundRegion, PCI_BUS_NUMBERS_OFF, PCI_CAP_ID_EXP, PCI_CAP_ID_MSI,
    PCI_CAP_ID_MSIX, PCI_CLASS_NVME, PCI_CLASS_REV_OFF, PCI_COMMAND_OFF, PCI_EXP_LNKCAP_ASPM_L1,
    PCI_EXP_LNKCAP_OFF, PCI_EXP_LNKCTL_ASPM_L1, PCI_EXP_LNKCTL_OFF, PCI_IO_BASE_LIMIT_OFF,
    PCI_MEM_BASE_LIMIT_OFF, PCIE_LINK_CAPABILITIES_OFF, PCIE_LINK_WIDTH_SPEED_CONTROL_OFF,
    PCIE_MISC_CONTROL_1_OFF, PCIE_MSI_ADDR_HI_OFF, PCIE_MSI_ADDR_LO_OFF, PCIE_MSI_INTR0_ENABLE_OFF,
    PCIE_MSI_INTR0_MASK_OFF, PCIE_MSI_INTR0_STATUS_OFF, PCIE_PORT_LINK_CONTROL_OFF,
    PORT_AFAC_CC_N_FTS_MASK, PORT_AFAC_N_FTS_MASK, PORT_AFAC_OFF, PORT_LINK_DLL_LINK_EN,
    PORT_LINK_FAST_LINK_MODE, PORT_LINK_MODE_1_LANE, PORT_LINK_MODE_2_LANES, PORT_LINK_MODE_MASK,
    PORT_LOGIC_LINK_WIDTH_1_LANE, PORT_LOGIC_LINK_WIDTH_2_LANES, PORT_LOGIC_LINK_WIDTH_MASK,
    PORT_LOGIC_SPEED_CHANGE, RK3588_N_FTS, RcConfig, cfg_offset, probe_endpoint,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Read(&'static str, usize),
    Write(&'static str, usize, u32),
}

struct MockDbi {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<Op>>,
}

impl MockDbi {
    fn new() -> Self {
        Self { regs: RefCell::new(BTreeMap::new()), log: RefCell::new(Vec::new()) }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }
}

impl DwcDbi for MockDbi {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read("dbi", off));
        self.get(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write("dbi", off, val));
        self.set(off, val);
    }
}

struct MockAtu {
    regs: RefCell<BTreeMap<usize, u32>>,
    stuck: Cell<bool>,
}

impl MockAtu {
    fn new() -> Self {
        Self { regs: RefCell::new(BTreeMap::new()), stuck: Cell::new(false) }
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }
}

impl DwcAtu for MockAtu {
    fn read32(&self, off: usize) -> u32 {
        if self.stuck.get() { 0 } else { self.get(off) }
    }

    fn write32(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }
}

struct MockCfg {
    words: RefCell<BTreeMap<usize, u32>>,
    bar_masks: BTreeMap<usize, u32>,
    log: RefCell<Vec<(usize, u32)>>,
}

impl MockCfg {
    fn new() -> Self {
        Self::with_masks(&[])
    }

    fn with_masks(masks: &[(usize, u32)]) -> Self {
        Self {
            words: RefCell::new(BTreeMap::new()),
            bar_masks: masks.iter().copied().collect(),
            log: RefCell::new(Vec::new()),
        }
    }

    fn poke32(&self, off: usize, val: u32) {
        self.words.borrow_mut().insert(off, val);
    }

    fn poke_byte(&self, off: usize, val: u8) {
        let word_off = off & !3;
        let shift = (off & 3) * 8;
        let mut words = self.words.borrow_mut();
        let word = words.get(&word_off).copied().unwrap_or(0);
        let word = (word & !(0xFFu32 << shift)) | (u32::from(val) << shift);
        words.insert(word_off, word);
    }

    fn word(&self, off: usize) -> u32 {
        self.words.borrow().get(&off).copied().unwrap_or(0)
    }
}

impl DwcCfgWindow for MockCfg {
    fn read32(&self, off: usize) -> u32 {
        self.word(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push((off, val));
        let stored =
            if val == 0xFFFF_FFFF { self.bar_masks.get(&off).copied().unwrap_or(val) } else { val };
        self.poke32(off, stored);
    }
}

fn nvme_mock() -> (MockCfg, usize) {
    let base = cfg_offset(2, 0, 0, 0);
    let masks = [
        (base + 0x10, 0xFFFF_C004),
        (base + 0x14, 0xFFFF_FFFF),
        (base + 0x18, 0xFFFF_F000),
        (base + 0x1C, 0xFFFF_0000),
        (base + 0x20, 0),
        (base + 0x24, 0),
        (base + 0x28, 0),
    ];
    let cfg = MockCfg::with_masks(&masks);
    cfg.poke32(base, (0x0010 << 16) | 0x1B36);
    cfg.poke32(base + PCI_CLASS_REV_OFF, 0x0108_0201);
    cfg.poke32(base + 0x04, 0x0010_0000);
    cfg.poke32(base + 0x10, 0x0000_0004);
    cfg.poke32(base + 0x14, 0);
    cfg.poke32(base + 0x18, 0);
    cfg.poke32(base + 0x1C, 0);
    (cfg, base)
}

#[test]
fn dbi_ro_write_brackets_unlock_and_lock() {
    let dbi = MockDbi::new();
    dbi.set(PCIE_MISC_CONTROL_1_OFF, 0x8);
    let out: crate::Result<u32> = dwc_pcie::with_dbi_ro(&dbi, || {
        dbi.write32(PCIE_PORT_LINK_CONTROL_OFF, 0x1234);
        Ok(7)
    });
    assert_eq!(out, Ok(7));
    let misc_writes: Vec<u32> = dbi
        .log
        .borrow()
        .iter()
        .filter_map(|op| match op {
            Op::Write("dbi", off, v) if *off == PCIE_MISC_CONTROL_1_OFF => Some(*v),
            _ => None,
        })
        .collect();
    assert_eq!(misc_writes, vec![0x9, 0x8]);
    assert_eq!(dbi.get(PCIE_PORT_LINK_CONTROL_OFF), 0x1234);

    let err: crate::Result<()> = dwc_pcie::with_dbi_ro(&dbi, || Err("boom"));
    assert_eq!(err, Err("boom"));
    assert_eq!(dbi.get(PCIE_MISC_CONTROL_1_OFF) & 1, 0);
}

#[test]
fn root_complex_setup_programs_link_bus_windows_and_command() {
    let dbi = MockDbi::new();
    dbi.set(PCIE_PORT_LINK_CONTROL_OFF, 0x10 | PORT_LINK_FAST_LINK_MODE);
    dbi.set(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF, PORT_LOGIC_SPEED_CHANGE);
    dbi.set(PCIE_LINK_CAPABILITIES_OFF, 0x23);
    dbi.set(PCI_BUS_NUMBERS_OFF, 0xAA00_0000);
    dbi.set(PCI_COMMAND_OFF, 0x0010_0000);
    let cfg = RcConfig {
        lanes: 2,
        max_speed: LinkSpeed::Gen2,
        primary_bus: 0,
        secondary_bus: 1,
        subordinate_bus: 2,
        mem_base: 0x4000_0000,
        mem_limit: 0x401F_FFFF,
        io_base: 0x0000_1000,
        io_limit: 0x0000_1FFF,
    };
    dwc_pcie::setup_root_complex(&dbi, &cfg).unwrap();
    let plc = dbi.get(PCIE_PORT_LINK_CONTROL_OFF);
    assert_eq!(plc & PORT_LINK_MODE_MASK, PORT_LINK_MODE_2_LANES);
    assert_eq!(plc & PORT_LINK_FAST_LINK_MODE, 0);
    assert_eq!(plc & PORT_LINK_DLL_LINK_EN, PORT_LINK_DLL_LINK_EN);
    assert_eq!(plc & 0x10, 0x10);
    let lwsc = dbi.get(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF);
    assert_eq!(lwsc & PORT_LOGIC_LINK_WIDTH_MASK, PORT_LOGIC_LINK_WIDTH_2_LANES);
    assert_eq!(lwsc & PORT_LOGIC_SPEED_CHANGE, PORT_LOGIC_SPEED_CHANGE);
    assert_eq!(dbi.get(PCIE_LINK_CAPABILITIES_OFF) & LINK_CAP_SPEED_MASK, 2);
    assert_eq!(dbi.get(PCIE_LINK_CAPABILITIES_OFF) & !LINK_CAP_SPEED_MASK, 0x20);
    assert_eq!(dbi.get(PCI_BUS_NUMBERS_OFF), 0xAA02_0100);
    assert_eq!(dbi.get(PCI_IO_BASE_LIMIT_OFF), 0x0011_0011);
    assert_eq!(dbi.get(PCI_MEM_BASE_LIMIT_OFF), 0x4000_4010);
    let cmd = dbi.get(PCI_COMMAND_OFF);
    assert_eq!(cmd & 0xFFFF, 0x7);
    assert_eq!(cmd & 0xFFFF_0000, 0x0010_0000);
    assert_eq!(dbi.get(PCIE_MISC_CONTROL_1_OFF) & 1, 0);
}

#[test]
fn root_complex_rejects_bad_lane_and_bus_config() {
    let dbi = MockDbi::new();
    let mut cfg = RcConfig {
        lanes: 3,
        max_speed: LinkSpeed::Gen1,
        primary_bus: 0,
        secondary_bus: 1,
        subordinate_bus: 1,
        mem_base: 0,
        mem_limit: 0,
        io_base: 0,
        io_limit: 0,
    };
    assert_eq!(dwc_pcie::setup_root_complex(&dbi, &cfg), Err("dwc-pcie: unsupported lane count"));
    cfg.lanes = 1;
    cfg.primary_bus = 2;
    cfg.secondary_bus = 1;
    assert_eq!(dwc_pcie::setup_root_complex(&dbi, &cfg), Err("dwc-pcie: invalid bus numbers"));
    cfg.primary_bus = 0;
    dwc_pcie::setup_root_complex(&dbi, &cfg).unwrap();
    assert_eq!(dbi.get(PCIE_PORT_LINK_CONTROL_OFF) & PORT_LINK_MODE_MASK, PORT_LINK_MODE_1_LANE);
    assert_eq!(
        dbi.get(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF) & PORT_LOGIC_LINK_WIDTH_MASK,
        PORT_LOGIC_LINK_WIDTH_1_LANE
    );
    assert_eq!(dbi.get(PCIE_LINK_CAPABILITIES_OFF) & LINK_CAP_SPEED_MASK, 1);
}

#[test]
fn iatu_programs_mem_io_and_cfg_regions() {
    let atu = MockAtu::new();

    dwc_pcie::program_outbound_atu(
        &atu,
        &OutboundRegion::mem(0, 0xFE00_0000, 0x4000_0000, 0x0100_0000),
    )
    .unwrap();
    let b0 = IATU_UNROLL_BASE;
    assert_eq!(atu.get(b0 + IATU_CTRL1), AtuType::Mem as u32);
    assert_eq!(atu.get(b0 + IATU_CTRL2), IATU_CTRL2_ENABLE);
    assert_eq!(atu.get(b0 + IATU_LOWER_BASE), 0xFE00_0000);
    assert_eq!(atu.get(b0 + IATU_UPPER_BASE), 0);
    assert_eq!(atu.get(b0 + IATU_LIMIT), 0xFEFF_FFFF);
    assert_eq!(atu.get(b0 + IATU_LOWER_TARGET), 0x4000_0000);
    assert_eq!(atu.get(b0 + IATU_UPPER_TARGET), 0);

    dwc_pcie::program_outbound_atu(&atu, &OutboundRegion::io(1, 0x1000, 0x2000, 0x1000)).unwrap();
    let b1 = IATU_UNROLL_BASE + IATU_REGION_STRIDE;
    assert_eq!(atu.get(b1 + IATU_CTRL1), AtuType::Io as u32);
    assert_eq!(atu.get(b1 + IATU_LIMIT), 0x1FFF);
    assert_eq!(atu.get(b1 + IATU_LOWER_TARGET), 0x2000);

    dwc_pcie::program_outbound_atu(
        &atu,
        &OutboundRegion::cfg(2, 0xFD00_0000, 0x0010_0000, 1, 2, 3),
    )
    .unwrap();
    let b2 = IATU_UNROLL_BASE + 2 * IATU_REGION_STRIDE;
    assert_eq!(atu.get(b2 + IATU_CTRL1), AtuType::Cfg0 as u32);
    assert_eq!(atu.get(b2 + IATU_LOWER_TARGET), 0x0113_0000);
    assert_eq!(atu.get(b2 + IATU_LIMIT), 0xFD0F_FFFF);
    assert_eq!(atu.get(b2 + IATU_CTRL2), IATU_CTRL2_ENABLE);

    dwc_pcie::program_outbound_atu(
        &atu,
        &OutboundRegion::cfg(3, 0xFC00_0000, 0x0010_0000, 3, 0, 0),
    )
    .unwrap();
    let b3 = IATU_UNROLL_BASE + 3 * IATU_REGION_STRIDE;
    assert_eq!(atu.get(b3 + IATU_CTRL1), AtuType::Cfg1 as u32);
    assert_eq!(atu.get(b3 + IATU_LOWER_TARGET), 0x0300_0000);

    dwc_pcie::program_outbound_atu(
        &atu,
        &OutboundRegion::mem(4, 0x0000_0001_0000_0000, 0x0000_0005_0000_0000, 0x1_0000),
    )
    .unwrap();
    let b4 = IATU_UNROLL_BASE + 4 * IATU_REGION_STRIDE;
    assert_eq!(atu.get(b4 + IATU_LOWER_BASE), 0);
    assert_eq!(atu.get(b4 + IATU_UPPER_BASE), 1);
    assert_eq!(atu.get(b4 + IATU_LIMIT), 0xFFFF);
    assert_eq!(atu.get(b4 + IATU_LOWER_TARGET), 0);
    assert_eq!(atu.get(b4 + IATU_UPPER_TARGET), 5);
}

#[test]
fn iatu_enable_timeout_and_invalid_regions() {
    let atu = MockAtu::new();
    atu.stuck.set(true);
    assert_eq!(
        dwc_pcie::program_outbound_atu(&atu, &OutboundRegion::mem(0, 0, 0, 0x1000)),
        Err("dwc-pcie: iATU enable timeout")
    );
    let ok = MockAtu::new();
    assert_eq!(
        dwc_pcie::program_outbound_atu(&ok, &OutboundRegion::mem(8, 0, 0, 0x1000)),
        Err("dwc-pcie: iATU region out of range")
    );
    assert_eq!(
        dwc_pcie::program_outbound_atu(&ok, &OutboundRegion::mem(0, 0, 0, 0)),
        Err("dwc-pcie: iATU region size is zero")
    );
    assert_eq!(
        dwc_pcie::program_outbound_atu(&ok, &OutboundRegion::mem(0, u64::MAX, 0, 0x1000)),
        Err("dwc-pcie: iATU address overflow")
    );
}

#[test]
fn disable_aspm_l1_clears_only_l1_bits() {
    let cfg = MockCfg::new();
    let (bus, dev, func) = (2u8, 0u8, 0u8);
    let lnkcap_off = cfg_offset(bus, dev, func, 0x70 + PCI_EXP_LNKCAP_OFF);
    let lnkctl_off = cfg_offset(bus, dev, func, 0x70 + PCI_EXP_LNKCTL_OFF);
    let lnkcap = 0x0013_1C1A;
    let lnkctl = 0x0000_0053;
    cfg.poke32(lnkcap_off, lnkcap);
    cfg.poke32(lnkctl_off, lnkctl);
    dwc_pcie::disable_aspm_l1(&cfg, bus, dev, func, 0x70).unwrap();
    assert_eq!(cfg.word(lnkcap_off), lnkcap & !PCI_EXP_LNKCAP_ASPM_L1);
    assert_eq!(cfg.word(lnkcap_off) & (1 << 10), 1 << 10);
    assert_eq!(cfg.word(lnkctl_off), lnkctl & !PCI_EXP_LNKCTL_ASPM_L1);
    assert_eq!(cfg.word(lnkctl_off) & 1, 1);
    let log = cfg.log.borrow();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0], (lnkcap_off, lnkcap & !(1 << 11)));
    assert_eq!(log[1], (lnkctl_off, lnkctl & !(1 << 1)));
    drop(log);
    assert_eq!(
        dwc_pcie::disable_aspm_l1(&cfg, bus, dev, func, 0x20),
        Err("dwc-pcie: invalid express capability offset")
    );
}

#[test]
fn set_n_fts_writes_255_and_preserves_other_fields() {
    let dbi = MockDbi::new();
    dbi.set(PCIE_MISC_CONTROL_1_OFF, 0x4);
    let lwsc = 0x0002_0205;
    let afac = 0x4012_3434;
    dbi.set(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF, lwsc);
    dbi.set(PORT_AFAC_OFF, afac);
    dwc_pcie::set_n_fts(&dbi).unwrap();
    let got_lwsc = dbi.get(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF);
    assert_eq!(got_lwsc, (lwsc & !N_FTS_MASK) | u32::from(RK3588_N_FTS));
    assert_eq!(got_lwsc & N_FTS_MASK, 255);
    assert_eq!(got_lwsc & PORT_LOGIC_LINK_WIDTH_MASK, lwsc & PORT_LOGIC_LINK_WIDTH_MASK);
    let got_afac = dbi.get(PORT_AFAC_OFF);
    assert_eq!(
        got_afac,
        (afac & !(PORT_AFAC_N_FTS_MASK | PORT_AFAC_CC_N_FTS_MASK)) | (0xFF << 8) | (0xFF << 16)
    );
    assert_eq!(got_afac & PORT_AFAC_N_FTS_MASK, 0xFF << 8);
    assert_eq!(got_afac & PORT_AFAC_CC_N_FTS_MASK, 0xFF << 16);
    assert_eq!(dbi.get(PCIE_MISC_CONTROL_1_OFF), 0x4);
}

#[test]
fn capability_walker_finds_exp_msi_msix() {
    let cfg = MockCfg::new();
    let base = cfg_offset(2, 0, 0, 0);
    cfg.poke32(base + 0x04, 0x0010_0007);
    cfg.poke_byte(base + 0x34, 0x50);
    cfg.poke_byte(base + 0x50, PCI_CAP_ID_EXP);
    cfg.poke_byte(base + 0x51, 0x60);
    cfg.poke_byte(base + 0x60, PCI_CAP_ID_MSI);
    cfg.poke_byte(base + 0x61, 0x70);
    cfg.poke_byte(base + 0x70, PCI_CAP_ID_MSIX);
    cfg.poke_byte(base + 0x71, 0);
    let caps = dwc_pcie::walk_capabilities(&cfg, 2, 0, 0).unwrap();
    assert_eq!(caps.exp, Some(0x50));
    assert_eq!(caps.msi, Some(0x60));
    assert_eq!(caps.msix, Some(0x70));
    assert_eq!(caps.list.len(), 3);
    assert_eq!(caps.list[0].offset, 0x50);
    assert_eq!(caps.list[2].id, PCI_CAP_ID_MSIX);

    let none = MockCfg::new();
    let caps = dwc_pcie::walk_capabilities(&none, 2, 0, 0).unwrap();
    assert!(caps.list.is_empty());
    assert_eq!(caps.exp, None);
}

#[test]
fn capability_walker_rejects_malformed_lists() {
    let cfg = MockCfg::new();
    let base = cfg_offset(2, 0, 0, 0);
    cfg.poke32(base + 0x04, 0x0010_0007);
    cfg.poke_byte(base + 0x34, 0x50);
    cfg.poke_byte(base + 0x50, 0x01);
    cfg.poke_byte(base + 0x51, 0x60);
    cfg.poke_byte(base + 0x60, 0x01);
    cfg.poke_byte(base + 0x61, 0x50);
    assert_eq!(
        dwc_pcie::walk_capabilities(&cfg, 2, 0, 0),
        Err("dwc-pcie: capability list too long")
    );

    cfg.poke_byte(base + 0x51, 0x51);
    assert_eq!(
        dwc_pcie::walk_capabilities(&cfg, 2, 0, 0),
        Err("dwc-pcie: malformed capability pointer")
    );
    cfg.poke_byte(base + 0x34, 0x20);
    assert_eq!(
        dwc_pcie::walk_capabilities(&cfg, 2, 0, 0),
        Err("dwc-pcie: malformed capability pointer")
    );
}

#[test]
fn imsi_programs_address_enable_mask_and_acks_status() {
    let dbi = MockDbi::new();
    dwc_pcie::msi_set_address(&dbi, 0x0000_0001_FEE0_1000);
    assert_eq!(dbi.get(PCIE_MSI_ADDR_LO_OFF), 0xFEE0_1000);
    assert_eq!(dbi.get(PCIE_MSI_ADDR_HI_OFF), 1);
    dwc_pcie::msi_set_enable(&dbi, 0xFFFF_FFFF);
    assert_eq!(dbi.get(PCIE_MSI_INTR0_ENABLE_OFF), 0xFFFF_FFFF);
    dwc_pcie::msi_set_mask(&dbi, 0xF0);
    assert_eq!(dbi.get(PCIE_MSI_INTR0_MASK_OFF), 0xF0);
    dbi.set(PCIE_MSI_INTR0_STATUS_OFF, 0x5);
    assert_eq!(dwc_pcie::msi_status(&dbi), 5);
    dwc_pcie::msi_ack(&dbi, 0x5);
    let writes: Vec<u32> = dbi
        .log
        .borrow()
        .iter()
        .filter_map(|op| match op {
            Op::Write("dbi", off, v) if *off == PCIE_MSI_INTR0_STATUS_OFF => Some(*v),
            _ => None,
        })
        .collect();
    assert_eq!(writes, vec![5]);
}

#[test]
fn probe_nvme_endpoint_assigns_64bit_and_32bit_bars() {
    let (cfg, base) = nvme_mock();
    let mut alloc = dwc_pcie::BarAllocator::new(0x4000_0100, 0x0020_0000).unwrap();
    let ep = probe_endpoint(&cfg, 2, 0, 0, &mut alloc).unwrap();
    assert_eq!(ep.vendor_id, 0x1B36);
    assert_eq!(ep.device_id, 0x0010);
    assert_eq!(ep.class_code, PCI_CLASS_NVME);
    assert!(ep.is_nvme);
    assert_eq!(ep.bars.len(), 3);
    assert_eq!(
        ep.bars[0],
        BarAssignment { index: 0, address: 0x4000_4000, size: 0x4000, is_64bit: true }
    );
    assert_eq!(
        ep.bars[1],
        BarAssignment { index: 2, address: 0x4000_8000, size: 0x1000, is_64bit: false }
    );
    assert_eq!(
        ep.bars[2],
        BarAssignment { index: 3, address: 0x4001_0000, size: 0x10000, is_64bit: false }
    );
    assert_eq!(cfg.word(base + 0x10), 0x4000_4000);
    assert_eq!(cfg.word(base + 0x14), 0);
    assert_eq!(cfg.word(base + 0x18), 0x4000_8000);
    assert_eq!(cfg.word(base + 0x1C), 0x4001_0000);
    assert_eq!(cfg.word(base + 0x04), 0x0010_0006);
    assert_eq!(alloc.alloc(0x1000, false).unwrap(), 0x4002_0000);
}

#[test]
fn probe_endpoint_reports_exhausted_range_and_absent_device() {
    let (cfg, base) = nvme_mock();
    let mut alloc = dwc_pcie::BarAllocator::new(0x4000_0000, 0x0001_0000).unwrap();
    assert_eq!(probe_endpoint(&cfg, 2, 0, 0, &mut alloc), Err("dwc-pcie: BAR range exhausted"));
    assert_eq!(cfg.word(base + 0x1C), 0);

    let absent = MockCfg::new();
    let base = cfg_offset(2, 0, 0, 0);
    absent.poke32(base, 0x0000_FFFF);
    let mut alloc = dwc_pcie::BarAllocator::new(0x4000_0000, 0x1000).unwrap();
    assert_eq!(probe_endpoint(&absent, 2, 0, 0, &mut alloc), Err("dwc-pcie: endpoint not present"));
}

#[test]
fn probe_endpoint_detects_non_nvme_class() {
    let base = cfg_offset(3, 0, 0, 0);
    let masks = [
        (base + 0x10, 0),
        (base + 0x14, 0),
        (base + 0x18, 0),
        (base + 0x1C, 0),
        (base + 0x20, 0),
        (base + 0x24, 0),
        (base + 0x28, 0),
    ];
    let cfg = MockCfg::with_masks(&masks);
    cfg.poke32(base, (0x1234 << 16) | 0x8086);
    cfg.poke32(base + PCI_CLASS_REV_OFF, 0x0200_0001);
    let mut alloc = dwc_pcie::BarAllocator::new(0x4000_0000, 0x10000).unwrap();
    let ep = probe_endpoint(&cfg, 3, 0, 0, &mut alloc).unwrap();
    assert_eq!(ep.class_code, 0x020000);
    assert!(!ep.is_nvme);
    assert!(ep.bars.is_empty());
    assert_eq!(cfg.word(base + PCI_COMMAND_OFF) & 0x6, 0x6);
}

#[test]
fn bar_allocator_aligns_and_enforces_bounds_and_u32_limit() {
    let mut alloc = BarAllocator::new(0x4000_0100, 0x0001_0000).unwrap();
    assert_eq!(alloc.alloc(0x4000, true).unwrap(), 0x4000_4000);
    assert_eq!(alloc.alloc(0x1000, false).unwrap(), 0x4000_8000);
    assert_eq!(alloc.alloc(0x1_0000, false), Err("dwc-pcie: BAR range exhausted"));
    assert_eq!(alloc.alloc(3, false), Err("dwc-pcie: invalid BAR size"));
    let mut high = BarAllocator::new(0x1_0000_0000, 0x1000_0000).unwrap();
    assert_eq!(high.alloc(0x1000, false), Err("dwc-pcie: 32-bit BAR outside 32-bit space"));
    assert_eq!(high.alloc(0x1000, true).unwrap(), 0x1_0000_0000);
    assert_eq!(BarAllocator::new(0, 0).err(), Some("dwc-pcie: empty BAR range"));
    assert_eq!(BarAllocator::new(u64::MAX, 0x1000).err(), Some("dwc-pcie: BAR range overflow"));
}
