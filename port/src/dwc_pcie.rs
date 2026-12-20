//! Shared Synopsys DesignWare PCIe Root Complex core.
//! Safe trait-based register access lets RK3588S (inline iATU) and
//! SpacemiT K1 (separate ATU window) share one driver.

use alloc::vec::Vec;

use crate::Result;

pub trait DwcDbi {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub trait DwcAtu {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub trait DwcCfgWindow {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

// DWC DBI port logic registers.
pub const PCIE_MISC_CONTROL_1_OFF: usize = 0x8BC;
pub const DBI_RO_WR_EN: u32 = 1 << 0;
pub const PCIE_PORT_LINK_CONTROL_OFF: usize = 0x710;
pub const PORT_LINK_MODE_MASK: u32 = 0x003F_0000;
pub const PORT_LINK_MODE_1_LANE: u32 = 1 << 16;
pub const PORT_LINK_MODE_2_LANES: u32 = 3 << 16;
pub const PORT_LINK_DLL_LINK_EN: u32 = 1 << 5;
pub const PORT_LINK_FAST_LINK_MODE: u32 = 1 << 7;
pub const PCIE_LINK_WIDTH_SPEED_CONTROL_OFF: usize = 0x80C;
pub const PORT_LOGIC_LINK_WIDTH_MASK: u32 = 0x1F00;
pub const PORT_LOGIC_LINK_WIDTH_1_LANE: u32 = 1 << 8;
pub const PORT_LOGIC_LINK_WIDTH_2_LANES: u32 = 2 << 8;
pub const PORT_LOGIC_SPEED_CHANGE: u32 = 1 << 17;
pub const N_FTS_MASK: u32 = 0xFF;
pub const PORT_AFAC_OFF: usize = 0x70C;
pub const PORT_AFAC_N_FTS_MASK: u32 = 0xFF << 8;
pub const PORT_AFAC_CC_N_FTS_MASK: u32 = 0xFF << 16;
pub const PCIE_LINK_CAPABILITIES_OFF: usize = 0x7C;
pub const LINK_CAP_SPEED_MASK: u32 = 0xF;
pub const RK3588_N_FTS: u8 = 255;

// Built-in DWC iMSI controller registers.
pub const PCIE_MSI_ADDR_LO_OFF: usize = 0x820;
pub const PCIE_MSI_ADDR_HI_OFF: usize = 0x824;
pub const PCIE_MSI_INTR0_ENABLE_OFF: usize = 0x828;
pub const PCIE_MSI_INTR0_MASK_OFF: usize = 0x82C;
pub const PCIE_MSI_INTR0_STATUS_OFF: usize = 0x830;

// Standard PCI/PCIe config header offsets and bits.
pub const PCI_COMMAND_OFF: usize = 0x04;
pub const PCI_COMMAND_IO: u16 = 0x1;
pub const PCI_COMMAND_MEM: u16 = 0x2;
pub const PCI_COMMAND_MASTER: u16 = 0x4;
pub const PCI_STATUS_OFF: usize = 0x06;
pub const PCI_STATUS_CAP_LIST: u16 = 0x10;
pub const PCI_CLASS_REV_OFF: usize = 0x08;
pub const PCI_BAR0_OFF: usize = 0x10;
pub const PCI_BUS_NUMBERS_OFF: usize = 0x18;
pub const PCI_IO_BASE_LIMIT_OFF: usize = 0x1C;
pub const PCI_MEM_BASE_LIMIT_OFF: usize = 0x20;
pub const PCI_CAP_PTR_OFF: usize = 0x34;
pub const PCI_CLASS_NVME: u32 = 0x01_08_02;

pub const PCI_CAP_ID_MSI: u8 = 0x05;
pub const PCI_CAP_ID_EXP: u8 = 0x10;
pub const PCI_CAP_ID_MSIX: u8 = 0x11;
pub const MAX_PCI_CAPS: usize = 48;

pub const PCI_EXP_LNKCAP_OFF: usize = 0x0C;
pub const PCI_EXP_LNKCTL_OFF: usize = 0x10;
pub const PCI_EXP_LNKCAP_ASPM_L1: u32 = 1 << 11;
pub const PCI_EXP_LNKCTL_ASPM_L1: u32 = 1 << 1;

// Unrolled iATU layout.
pub const IATU_UNROLL_BASE: usize = 0x30000;
pub const IATU_REGION_STRIDE: usize = 0x200;
pub const IATU_MAX_REGIONS: usize = 8;
pub const IATU_CTRL1: usize = 0x0;
pub const IATU_CTRL2: usize = 0x4;
pub const IATU_LOWER_BASE: usize = 0x8;
pub const IATU_UPPER_BASE: usize = 0xC;
pub const IATU_LIMIT: usize = 0x10;
pub const IATU_LOWER_TARGET: usize = 0x14;
pub const IATU_UPPER_TARGET: usize = 0x18;
pub const IATU_CTRL1_TYPE_MASK: u32 = 0x1F;
pub const IATU_CTRL2_ENABLE: u32 = 1 << 31;
pub const IATU_POLL_LIMIT: usize = 100;

pub fn dbi_ro_unlock(dbi: &impl DwcDbi) {
    let v = dbi.read32(PCIE_MISC_CONTROL_1_OFF);
    dbi.write32(PCIE_MISC_CONTROL_1_OFF, v | DBI_RO_WR_EN);
}

pub fn dbi_ro_lock(dbi: &impl DwcDbi) {
    let v = dbi.read32(PCIE_MISC_CONTROL_1_OFF);
    dbi.write32(PCIE_MISC_CONTROL_1_OFF, v & !DBI_RO_WR_EN);
}

pub fn with_dbi_ro<T>(dbi: &impl DwcDbi, f: impl FnOnce() -> Result<T>) -> Result<T> {
    dbi_ro_unlock(dbi);
    let result = f();
    dbi_ro_lock(dbi);
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpeed {
    Gen1,
    Gen2,
}

impl LinkSpeed {
    const fn sls(self) -> u32 {
        match self {
            Self::Gen1 => 1,
            Self::Gen2 => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RcConfig {
    pub lanes: u8,
    pub max_speed: LinkSpeed,
    pub primary_bus: u8,
    pub secondary_bus: u8,
    pub subordinate_bus: u8,
    pub mem_base: u32,
    pub mem_limit: u32,
    pub io_base: u32,
    pub io_limit: u32,
}

pub fn type1_mem_base_limit(base: u32, limit: u32) -> u32 {
    (base & 0xFFF0_0000) | ((limit & 0xFFF0_0000) >> 16)
}

pub fn type1_io_base_limit(base: u32, limit: u32) -> u32 {
    (((base & 0xF000) >> 8) | 0x1) | ((((limit & 0xF000) >> 8) | 0x1) << 16)
}

pub fn setup_root_complex(dbi: &impl DwcDbi, cfg: &RcConfig) -> Result<()> {
    let (mode, width) = match cfg.lanes {
        1 => (PORT_LINK_MODE_1_LANE, PORT_LOGIC_LINK_WIDTH_1_LANE),
        2 => (PORT_LINK_MODE_2_LANES, PORT_LOGIC_LINK_WIDTH_2_LANES),
        _ => return Err("dwc-pcie: unsupported lane count"),
    };
    if cfg.primary_bus > cfg.secondary_bus || cfg.secondary_bus > cfg.subordinate_bus {
        return Err("dwc-pcie: invalid bus numbers");
    }
    with_dbi_ro(dbi, || {
        let v = dbi.read32(PCIE_PORT_LINK_CONTROL_OFF);
        let v =
            (v & !(PORT_LINK_MODE_MASK | PORT_LINK_FAST_LINK_MODE)) | mode | PORT_LINK_DLL_LINK_EN;
        dbi.write32(PCIE_PORT_LINK_CONTROL_OFF, v);

        let v = dbi.read32(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF);
        dbi.write32(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF, (v & !PORT_LOGIC_LINK_WIDTH_MASK) | width);

        let v = dbi.read32(PCIE_LINK_CAPABILITIES_OFF);
        dbi.write32(PCIE_LINK_CAPABILITIES_OFF, (v & !LINK_CAP_SPEED_MASK) | cfg.max_speed.sls());

        let v = dbi.read32(PCI_BUS_NUMBERS_OFF);
        let bus = u32::from(cfg.primary_bus)
            | (u32::from(cfg.secondary_bus) << 8)
            | (u32::from(cfg.subordinate_bus) << 16);
        dbi.write32(PCI_BUS_NUMBERS_OFF, (v & 0xFF00_0000) | bus);

        dbi.write32(PCI_IO_BASE_LIMIT_OFF, type1_io_base_limit(cfg.io_base, cfg.io_limit));
        dbi.write32(PCI_MEM_BASE_LIMIT_OFF, type1_mem_base_limit(cfg.mem_base, cfg.mem_limit));

        let cmd = dbi.read32(PCI_COMMAND_OFF);
        dbi.write32(
            PCI_COMMAND_OFF,
            cmd | u32::from(PCI_COMMAND_IO | PCI_COMMAND_MEM | PCI_COMMAND_MASTER),
        );
        Ok(())
    })
}

// iATU outbound regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtuType {
    Mem = 0,
    Io = 2,
    Cfg0 = 4,
    Cfg1 = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboundRegion {
    pub region: u8,
    pub kind: AtuType,
    pub cpu_base: u64,
    pub pci_target: u64,
    pub size: u64,
}

impl OutboundRegion {
    pub fn mem(region: u8, cpu_base: u64, pci_target: u64, size: u64) -> Self {
        Self { region, kind: AtuType::Mem, cpu_base, pci_target, size }
    }

    pub fn io(region: u8, cpu_base: u64, pci_target: u64, size: u64) -> Self {
        Self { region, kind: AtuType::Io, cpu_base, pci_target, size }
    }

    pub fn cfg(region: u8, cpu_base: u64, size: u64, bus: u8, dev: u8, func: u8) -> Self {
        let kind = if bus == 1 { AtuType::Cfg0 } else { AtuType::Cfg1 };
        let pci_target =
            (u64::from(bus) << 24) | (u64::from(dev & 0x1F) << 19) | (u64::from(func & 0x7) << 16);
        Self { region, kind, cpu_base, pci_target, size }
    }
}

pub fn program_outbound_atu(atu: &impl DwcAtu, region: &OutboundRegion) -> Result<()> {
    let idx = usize::from(region.region);
    if idx >= IATU_MAX_REGIONS {
        return Err("dwc-pcie: iATU region out of range");
    }
    if region.size == 0 {
        return Err("dwc-pcie: iATU region size is zero");
    }
    let end =
        region.cpu_base.checked_add(region.size - 1).ok_or("dwc-pcie: iATU address overflow")?;
    let base = IATU_UNROLL_BASE + idx * IATU_REGION_STRIDE;

    atu.write32(base + IATU_LOWER_BASE, region.cpu_base as u32);
    atu.write32(base + IATU_UPPER_BASE, (region.cpu_base >> 32) as u32);
    atu.write32(base + IATU_LIMIT, end as u32);
    atu.write32(base + IATU_LOWER_TARGET, region.pci_target as u32);
    atu.write32(base + IATU_UPPER_TARGET, (region.pci_target >> 32) as u32);
    atu.write32(base + IATU_CTRL1, (region.kind as u32) & IATU_CTRL1_TYPE_MASK);
    atu.write32(base + IATU_CTRL2, IATU_CTRL2_ENABLE);

    for _ in 0..IATU_POLL_LIMIT {
        if atu.read32(base + IATU_CTRL2) & IATU_CTRL2_ENABLE != 0 {
            return Ok(());
        }
    }
    Err("dwc-pcie: iATU enable timeout")
}

// Config window access (ECAM-style offset).
pub const fn cfg_offset(bus: u8, dev: u8, func: u8, reg: usize) -> usize {
    ((bus as usize) << 20)
        | (((dev as usize) & 0x1F) << 15)
        | (((func as usize) & 0x7) << 12)
        | (reg & 0xFFC)
}

pub fn cfg_read32(win: &impl DwcCfgWindow, bus: u8, dev: u8, func: u8, reg: usize) -> u32 {
    win.read32(cfg_offset(bus, dev, func, reg))
}

pub fn cfg_write32(win: &impl DwcCfgWindow, bus: u8, dev: u8, func: u8, reg: usize, val: u32) {
    win.write32(cfg_offset(bus, dev, func, reg), val);
}

pub fn cfg_read16(win: &impl DwcCfgWindow, bus: u8, dev: u8, func: u8, reg: usize) -> u16 {
    let v = cfg_read32(win, bus, dev, func, reg);
    let shift = (reg & 2) * 8;
    (v >> shift) as u16
}

pub fn cfg_read8(win: &impl DwcCfgWindow, bus: u8, dev: u8, func: u8, reg: usize) -> u8 {
    let v = cfg_read32(win, bus, dev, func, reg);
    let shift = (reg & 3) * 8;
    (v >> shift) as u8
}

// Capability walker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciCap {
    pub id: u8,
    pub offset: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PciCaps {
    pub list: Vec<PciCap>,
    pub exp: Option<u8>,
    pub msi: Option<u8>,
    pub msix: Option<u8>,
}

fn valid_cap_ptr(ptr: u8) -> bool {
    ptr >= 0x40 && ptr & 3 == 0
}

pub fn walk_capabilities(win: &impl DwcCfgWindow, bus: u8, dev: u8, func: u8) -> Result<PciCaps> {
    let mut caps = PciCaps::default();
    if cfg_read16(win, bus, dev, func, PCI_STATUS_OFF) & PCI_STATUS_CAP_LIST == 0 {
        return Ok(caps);
    }
    let mut ptr = cfg_read8(win, bus, dev, func, PCI_CAP_PTR_OFF);
    if ptr != 0 && !valid_cap_ptr(ptr) {
        return Err("dwc-pcie: malformed capability pointer");
    }
    let mut steps = 0usize;
    while ptr != 0 {
        steps += 1;
        if steps > MAX_PCI_CAPS {
            return Err("dwc-pcie: capability list too long");
        }
        let off = usize::from(ptr);
        let id = cfg_read8(win, bus, dev, func, off);
        let next = cfg_read8(win, bus, dev, func, off + 1);
        caps.list.push(PciCap { id, offset: ptr });
        match id {
            PCI_CAP_ID_EXP => caps.exp = caps.exp.or(Some(ptr)),
            PCI_CAP_ID_MSI => caps.msi = caps.msi.or(Some(ptr)),
            PCI_CAP_ID_MSIX => caps.msix = caps.msix.or(Some(ptr)),
            _ => {}
        }
        if next == 0 {
            break;
        }
        if !valid_cap_ptr(next) {
            return Err("dwc-pcie: malformed capability pointer");
        }
        ptr = next;
    }
    Ok(caps)
}

// Board quirks.
pub fn disable_aspm_l1(
    win: &impl DwcCfgWindow,
    bus: u8,
    dev: u8,
    func: u8,
    exp_cap: u8,
) -> Result<()> {
    let exp = usize::from(exp_cap);
    if exp < 0x40 || exp & 3 != 0 {
        return Err("dwc-pcie: invalid express capability offset");
    }
    let lnkcap = cfg_read32(win, bus, dev, func, exp + PCI_EXP_LNKCAP_OFF);
    cfg_write32(win, bus, dev, func, exp + PCI_EXP_LNKCAP_OFF, lnkcap & !PCI_EXP_LNKCAP_ASPM_L1);
    let lnkctl = cfg_read32(win, bus, dev, func, exp + PCI_EXP_LNKCTL_OFF);
    cfg_write32(win, bus, dev, func, exp + PCI_EXP_LNKCTL_OFF, lnkctl & !PCI_EXP_LNKCTL_ASPM_L1);
    Ok(())
}

pub fn set_n_fts(dbi: &impl DwcDbi) -> Result<()> {
    let n = u32::from(RK3588_N_FTS);
    with_dbi_ro(dbi, || {
        let v = dbi.read32(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF);
        dbi.write32(PCIE_LINK_WIDTH_SPEED_CONTROL_OFF, (v & !N_FTS_MASK) | (n & N_FTS_MASK));
        let v = dbi.read32(PORT_AFAC_OFF);
        dbi.write32(
            PORT_AFAC_OFF,
            (v & !(PORT_AFAC_N_FTS_MASK | PORT_AFAC_CC_N_FTS_MASK)) | (n << 8) | (n << 16),
        );
        Ok(())
    })
}

// Built-in iMSI helpers.
pub fn msi_set_address(dbi: &impl DwcDbi, addr: u64) {
    dbi.write32(PCIE_MSI_ADDR_LO_OFF, addr as u32);
    dbi.write32(PCIE_MSI_ADDR_HI_OFF, (addr >> 32) as u32);
}

pub fn msi_set_enable(dbi: &impl DwcDbi, enable: u32) {
    dbi.write32(PCIE_MSI_INTR0_ENABLE_OFF, enable);
}

pub fn msi_set_mask(dbi: &impl DwcDbi, mask: u32) {
    dbi.write32(PCIE_MSI_INTR0_MASK_OFF, mask);
}

pub fn msi_status(dbi: &impl DwcDbi) -> u32 {
    dbi.read32(PCIE_MSI_INTR0_STATUS_OFF)
}

pub fn msi_ack(dbi: &impl DwcDbi, status: u32) {
    dbi.write32(PCIE_MSI_INTR0_STATUS_OFF, status);
}

// Endpoint enumeration and BAR allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarAssignment {
    pub index: u8,
    pub address: u64,
    pub size: u64,
    pub is_64bit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u32,
    pub is_nvme: bool,
    pub bars: Vec<BarAssignment>,
}

#[derive(Debug, Clone, Copy)]
pub struct BarAllocator {
    next: u64,
    end: u64,
}

impl BarAllocator {
    pub fn new(base: u64, size: u64) -> Result<Self> {
        if size == 0 {
            return Err("dwc-pcie: empty BAR range");
        }
        let end = base.checked_add(size).ok_or("dwc-pcie: BAR range overflow")?;
        Ok(Self { next: base, end })
    }

    fn align_up(value: u64, align: u64) -> Result<u64> {
        let mask = align - 1;
        value.checked_add(mask).map(|v| v & !mask).ok_or("dwc-pcie: BAR alignment overflow")
    }

    pub fn alloc(&mut self, size: u64, is_64bit: bool) -> Result<u64> {
        if size == 0 || !size.is_power_of_two() {
            return Err("dwc-pcie: invalid BAR size");
        }
        let addr = Self::align_up(self.next, size)?;
        let end = addr.checked_add(size).ok_or("dwc-pcie: BAR address overflow")?;
        if end > self.end {
            return Err("dwc-pcie: BAR range exhausted");
        }
        if !is_64bit && end > u64::from(u32::MAX) + 1 {
            return Err("dwc-pcie: 32-bit BAR outside 32-bit space");
        }
        self.next = end;
        Ok(addr)
    }
}

pub fn probe_endpoint(
    win: &impl DwcCfgWindow,
    bus: u8,
    dev: u8,
    func: u8,
    alloc: &mut BarAllocator,
) -> Result<Endpoint> {
    let id = cfg_read32(win, bus, dev, func, 0x00);
    let vendor_id = (id & 0xFFFF) as u16;
    if vendor_id == 0xFFFF {
        return Err("dwc-pcie: endpoint not present");
    }
    let device_id = (id >> 16) as u16;
    let class_rev = cfg_read32(win, bus, dev, func, PCI_CLASS_REV_OFF);
    let class_code = (class_rev >> 8) & 0x00FF_FFFF;

    let mut bars = Vec::new();
    let mut index = 0u8;
    while index < 6 {
        let bar_off = PCI_BAR0_OFF + usize::from(index) * 4;
        let orig = cfg_read32(win, bus, dev, func, bar_off);
        if orig & 1 != 0 {
            index += 1;
            continue;
        }
        let is_64bit = (orig >> 1) & 0x3 == 0x2;
        if is_64bit && index + 1 >= 6 {
            return Err("dwc-pcie: 64-bit BAR at last slot");
        }
        let orig_hi = if is_64bit { cfg_read32(win, bus, dev, func, bar_off + 4) } else { 0 };

        cfg_write32(win, bus, dev, func, bar_off, 0xFFFF_FFFF);
        let mask_lo = cfg_read32(win, bus, dev, func, bar_off);
        if mask_lo == 0 {
            cfg_write32(win, bus, dev, func, bar_off, orig);
            index += 1;
            continue;
        }
        let size = if is_64bit {
            cfg_write32(win, bus, dev, func, bar_off + 4, 0xFFFF_FFFF);
            let mask_hi = cfg_read32(win, bus, dev, func, bar_off + 4);
            let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo & !0xF);
            (!mask).wrapping_add(1)
        } else {
            u64::from((!(mask_lo & !0xF)).wrapping_add(1))
        };
        if size == 0 || !size.is_power_of_two() {
            cfg_write32(win, bus, dev, func, bar_off, orig);
            if is_64bit {
                cfg_write32(win, bus, dev, func, bar_off + 4, orig_hi);
            }
            return Err("dwc-pcie: invalid BAR size");
        }

        let address = match alloc.alloc(size, is_64bit) {
            Ok(addr) => addr,
            Err(e) => {
                cfg_write32(win, bus, dev, func, bar_off, orig);
                if is_64bit {
                    cfg_write32(win, bus, dev, func, bar_off + 4, orig_hi);
                }
                return Err(e);
            }
        };
        cfg_write32(win, bus, dev, func, bar_off, address as u32);
        if is_64bit {
            cfg_write32(win, bus, dev, func, bar_off + 4, (address >> 32) as u32);
        }
        bars.push(BarAssignment { index, address, size, is_64bit });
        index += if is_64bit { 2 } else { 1 };
    }

    let cmd = cfg_read32(win, bus, dev, func, PCI_COMMAND_OFF);
    cfg_write32(
        win,
        bus,
        dev,
        func,
        PCI_COMMAND_OFF,
        cmd | u32::from(PCI_COMMAND_MASTER | PCI_COMMAND_MEM),
    );

    Ok(Endpoint {
        bus,
        dev,
        func,
        vendor_id,
        device_id,
        class_code,
        is_nvme: class_code == PCI_CLASS_NVME,
        bars,
    })
}
