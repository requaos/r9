//! Broadcom BCM2711 PCIe root complex core (Raspberry Pi 4B).

use port::Result;

/// 32-bit MMIO window, implemented by the platform mapping layer.
pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub const PCIE_BASE: u64 = 0xFD50_0000;
pub const RC_CFG_SIZE: usize = 0x1000;

// RC registers.
pub const PCIE_MISC_MISC_CTRL: usize = 0x4008;
pub const MISC_CTRL_PCIE_RCB_64B_MODE: u32 = 1 << 7;
pub const MISC_CTRL_PCIE_RCB_MPS_MODE: u32 = 1 << 10;
pub const MISC_CTRL_SCB_ACCESS_EN: u32 = 1 << 12;
pub const MISC_CTRL_CFG_READ_UR_MODE: u32 = 1 << 13;
pub const MISC_CTRL_MAX_BURST_SIZE_MASK: u32 = 0x3 << 20;
pub const MISC_CTRL_MAX_BURST_SIZE_128: u32 = 0;
pub const MISC_CTRL_SCB0_SIZE_SHIFT: u32 = 27;
pub const MISC_CTRL_SCB0_SIZE_MASK: u32 = 0x1F << 27;
// ilog2(4 GiB) - 15; the 3 GiB inbound window rounds up to 4 GiB.
pub const SCB0_SIZE_4G: u32 = 0x11;

pub const PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LO: usize = 0x400C;
pub const PCIE_MISC_CPU_2_PCIE_MEM_WIN0_HI: usize = 0x4010;
pub const PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_LIMIT: usize = 0x4070;
pub const PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_HI: usize = 0x4080;
pub const PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LIMIT_HI: usize = 0x4084;

// Inbound DMA BARs. The size code occupies the low five bits of CONFIG_LO.
pub const PCIE_MISC_RC_BAR1_CONFIG_LO: usize = 0x402C;
pub const PCIE_MISC_RC_BAR1_CONFIG_HI: usize = 0x4030;
pub const PCIE_MISC_RC_BAR2_CONFIG_LO: usize = 0x4034;
pub const PCIE_MISC_RC_BAR2_CONFIG_HI: usize = 0x4038;
pub const PCIE_MISC_RC_BAR3_CONFIG_LO: usize = 0x403C;
pub const PCIE_MISC_RC_BAR3_CONFIG_HI: usize = 0x4040;
pub const PCIE_MISC_UBUS_BAR2_CONFIG_REMAP: usize = 0x40B4;
pub const UBUS_BAR2_ACCESS_EN: u32 = 1 << 0;
pub const RC_BAR_CONFIG_SIZE_MASK: u32 = 0x1F;
pub const RC_BAR_MIN_SIZE: u64 = 4 * 1024;
pub const RC_BAR_MAX_SIZE: u64 = 1u64 << 36;

pub const INBOUND_DMA_BASE: u64 = 0;
pub const INBOUND_DMA_SIZE: u64 = 0xC000_0000;
pub const OUTBOUND_CPU_BASE: u64 = 0x6_0000_0000;
pub const OUTBOUND_PCIE_BASE: u64 = 0xF800_0000;
pub const OUTBOUND_SIZE: u64 = 0x0400_0000;

pub const PCIE_MISC_PCIE_STATUS: usize = 0x4068;
pub const PCIE_STATUS_PHYLINKUP: u32 = 1 << 4;
pub const PCIE_STATUS_DL_ACTIVE: u32 = 1 << 5;
pub const PCIE_STATUS_LINK_UP: u32 = PCIE_STATUS_PHYLINKUP | PCIE_STATUS_DL_ACTIVE;
pub const LINK_TIMEOUT_POLLS: usize = 100;

pub const PCIE_MISC_HARD_PCIE_HARD_DEBUG: usize = 0x4204;
pub const HARD_DEBUG_CLKREQ_DEBUG_ENABLE: u32 = 1 << 1;

// MSI controller.
pub const PCIE_MSI_BAR_CONFIG_LO: usize = 0x4044;
pub const PCIE_MSI_BAR_CONFIG_HI: usize = 0x4048;
pub const PCIE_MSI_DATA_CONFIG: usize = 0x404C;
pub const PCIE_MSI_INTR2_STATUS: usize = 0x4500;
pub const PCIE_MSI_INTR2_CLR: usize = 0x4508;
pub const PCIE_MSI_INTR2_MASK_SET: usize = 0x4510;
pub const PCIE_MSI_INTR2_MASK_CLR: usize = 0x4514;
pub const MSI_BAR_ENABLE: u32 = 1 << 0;
pub const MSI_TARGET_ADDR_LT_4GB: u64 = 0x0000_0000_FFFF_FFFC;
pub const MSI_TARGET_ADDR_GT_4GB: u64 = 0x0000_000F_FFFF_FFFC;
pub const MSI_DATA_CONFIG_VAL_32: u32 = 0xFFE0_6540;
pub const MSI_DATA_CONFIG_VAL_8: u32 = 0xFFF8_6540;
pub const MSI_ALL_INTERRUPTS: u32 = 0xFFFF_FFFF;

// Outbound config access and reset.
pub const PCIE_EXT_CFG_DATA: usize = 0x8000;
pub const PCIE_EXT_CFG_INDEX: usize = 0x9000;
pub const PCIE_RGR1_SW_INIT_1: usize = 0x9210;
pub const SW_INIT_1_PERST: u32 = 1 << 0;
pub const SW_INIT_1_INIT: u32 = 1 << 1;
pub const SW_INIT_1_RESET_MASK: u32 = SW_INIT_1_PERST | SW_INIT_1_INIT;

// Standard PCI config header offsets and command bits.
pub const PCI_VENDOR_DEVICE_OFF: usize = 0x00;
pub const PCI_COMMAND_OFF: usize = 0x04;
pub const PCI_CLASS_REV_OFF: usize = 0x08;
pub const PCI_HEADER_TYPE_OFF: usize = 0x0C;
pub const PCI_BAR0_OFF: usize = 0x10;
pub const PCI_BAR0_HI_OFF: usize = 0x14;
pub const PCI_COMMAND_IO: u16 = 1 << 0;
pub const PCI_COMMAND_MSE: u16 = 1 << 1;
pub const PCI_COMMAND_BME: u16 = 1 << 2;
pub const PCI_HEADER_MULTIFUNCTION: u32 = 0x80;

// VL805 xHCI endpoint.
pub const VL805_VENDOR_ID: u16 = 0x1106;
pub const VL805_DEVICE_ID: u16 = 0x3483;
pub const VL805_CLASS_CODE: u32 = 0x0C_03_30;
pub const VL805_BUS: u8 = 1;
pub const VL805_BAR0_BASE: u64 = 0xF800_0000;

/// Non-linear inbound BAR size encoding (matches Linux `brcm_pcie_encode_ibar_size`):
/// - 4 KiB..32 KiB (`log2` 12..=15) -> `0x1C..=0x1F`
/// - 64 KiB..64 GiB (`log2` 16..=36) -> `log2 - 15` (`0x01..=0x15`)
/// Non-powers-of-two round up; sizes below 4 KiB round up to 4 KiB.
pub fn rc_bar_size(bytes: u64) -> Result<u32> {
    if bytes == 0 {
        return Err("bcm2711-pcie: zero BAR size");
    }
    if bytes > RC_BAR_MAX_SIZE {
        return Err("bcm2711-pcie: BAR size exceeds 64 GiB");
    }
    if bytes <= RC_BAR_MIN_SIZE {
        return Ok(0x1C);
    }
    let exp = 64 - (bytes - 1).leading_zeros();
    if exp <= 15 { Ok(0x1C + (exp - 12)) } else { Ok(exp - 15) }
}

/// Alias for [`rc_bar_size`].
pub fn encode_rc_bar_size(bytes: u64) -> Result<u32> {
    rc_bar_size(bytes)
}

pub const fn ext_cfg_index(bus: u8, dev: u8, func: u8) -> u32 {
    ((bus as u32) << 20) | (((dev as u32) & 0x1F) << 15) | (((func as u32) & 0x7) << 12)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboundWinRegs {
    pub win_lo: u32,
    pub win_hi: u32,
    pub base_limit: u32,
    pub base_hi: u32,
    pub limit_hi: u32,
}

/// Encode the outbound memory window registers (1 MiB granularity).
pub fn outbound_win_regs(cpu_base: u64, pcie_base: u64, size: u64) -> Result<OutboundWinRegs> {
    if size == 0 {
        return Err("bcm2711-pcie: zero outbound window size");
    }
    if cpu_base & 0xF_FFFF != 0 {
        return Err("bcm2711-pcie: unaligned outbound CPU base");
    }
    let cpu_end = cpu_base.checked_add(size - 1).ok_or("bcm2711-pcie: outbound window overflow")?;
    let base_mb = cpu_base >> 20;
    let limit_mb = cpu_end >> 20;
    if limit_mb > 0xF_FFFF {
        return Err("bcm2711-pcie: outbound CPU window exceeds 1 TiB");
    }
    let base_limit = (((base_mb as u32) & 0xFFF) << 4) | (((limit_mb as u32) & 0xFFF) << 20);
    Ok(OutboundWinRegs {
        win_lo: pcie_base as u32,
        win_hi: (pcie_base >> 32) as u32,
        base_limit,
        base_hi: ((base_mb >> 12) & 0xFF) as u32,
        limit_hi: ((limit_mb >> 12) & 0xFF) as u32,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar0Assignment {
    pub address: u64,
    pub size: u64,
    pub is_64bit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vl805Info {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u32,
    pub bar0: u64,
}

pub struct Bcm2711Pcie<'a, M: Mmio32 + ?Sized> {
    regs: &'a M,
}

impl<'a, M: Mmio32 + ?Sized> Bcm2711Pcie<'a, M> {
    pub const fn new(regs: &'a M) -> Self {
        Self { regs }
    }

    pub fn assert_reset(&self) {
        let v = self.regs.read32(PCIE_RGR1_SW_INIT_1);
        self.regs.write32(PCIE_RGR1_SW_INIT_1, v | SW_INIT_1_RESET_MASK);
    }

    pub fn deassert_bridge_reset(&self) {
        let v = self.regs.read32(PCIE_RGR1_SW_INIT_1);
        self.regs.write32(PCIE_RGR1_SW_INIT_1, v & !SW_INIT_1_INIT);
    }

    pub fn deassert_perst(&self) {
        let v = self.regs.read32(PCIE_RGR1_SW_INIT_1);
        self.regs.write32(PCIE_RGR1_SW_INIT_1, v & !SW_INIT_1_PERST);
    }

    pub fn deassert_reset(&self) {
        let v = self.regs.read32(PCIE_RGR1_SW_INIT_1);
        self.regs.write32(PCIE_RGR1_SW_INIT_1, v & !SW_INIT_1_RESET_MASK);
    }

    pub fn configure_misc(&self) {
        let v = self.regs.read32(PCIE_MISC_MISC_CTRL);
        let v = (v & !(MISC_CTRL_SCB0_SIZE_MASK | MISC_CTRL_MAX_BURST_SIZE_MASK))
            | MISC_CTRL_PCIE_RCB_64B_MODE
            | MISC_CTRL_PCIE_RCB_MPS_MODE
            | MISC_CTRL_SCB_ACCESS_EN
            | MISC_CTRL_CFG_READ_UR_MODE
            | MISC_CTRL_MAX_BURST_SIZE_128
            | (SCB0_SIZE_4G << MISC_CTRL_SCB0_SIZE_SHIFT);
        self.regs.write32(PCIE_MISC_MISC_CTRL, v);
    }

    pub fn program_inbound_window(&self, base: u64, size: u64) -> Result<()> {
        let code = rc_bar_size(size)?;
        let lo = ((base as u32) & !RC_BAR_CONFIG_SIZE_MASK) | code;
        // Disable unused inbound BAR1 and BAR3 so only BAR2 maps DMA.
        self.regs.write32(PCIE_MISC_RC_BAR1_CONFIG_LO, 0);
        self.regs.write32(PCIE_MISC_RC_BAR2_CONFIG_LO, lo);
        self.regs.write32(PCIE_MISC_RC_BAR2_CONFIG_HI, (base >> 32) as u32);
        self.regs.write32(PCIE_MISC_RC_BAR3_CONFIG_LO, 0);
        // Enable UBUS inbound DMA translation on BCM2711.
        self.regs.write32(PCIE_MISC_UBUS_BAR2_CONFIG_REMAP, UBUS_BAR2_ACCESS_EN);
        Ok(())
    }

    pub fn program_inbound_dma(&self) -> Result<()> {
        self.program_inbound_window(INBOUND_DMA_BASE, INBOUND_DMA_SIZE)
    }

    pub fn program_outbound_mem(&self) -> Result<()> {
        let r = outbound_win_regs(OUTBOUND_CPU_BASE, OUTBOUND_PCIE_BASE, OUTBOUND_SIZE)?;
        self.regs.write32(PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LO, r.win_lo);
        self.regs.write32(PCIE_MISC_CPU_2_PCIE_MEM_WIN0_HI, r.win_hi);
        self.regs.write32(PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_LIMIT, r.base_limit);
        self.regs.write32(PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_HI, r.base_hi);
        self.regs.write32(PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LIMIT_HI, r.limit_hi);
        Ok(())
    }

    pub fn set_clkreq_debug(&self, enable: bool) {
        let v = self.regs.read32(PCIE_MISC_HARD_PCIE_HARD_DEBUG);
        let v = if enable {
            v | HARD_DEBUG_CLKREQ_DEBUG_ENABLE
        } else {
            v & !HARD_DEBUG_CLKREQ_DEBUG_ENABLE
        };
        self.regs.write32(PCIE_MISC_HARD_PCIE_HARD_DEBUG, v);
    }

    pub fn link_up(&self) -> bool {
        self.regs.read32(PCIE_MISC_PCIE_STATUS) & PCIE_STATUS_LINK_UP == PCIE_STATUS_LINK_UP
    }

    pub fn wait_link_up(&self, timeout: usize) -> Result<()> {
        for _ in 0..timeout {
            if self.link_up() {
                return Ok(());
            }
        }
        Err("bcm2711-pcie: link-up timeout")
    }

    pub fn init(&self) -> Result<()> {
        self.init_with_timeout(LINK_TIMEOUT_POLLS)
    }

    pub fn init_with_timeout(&self, link_timeout: usize) -> Result<()> {
        self.assert_reset();
        self.deassert_reset();
        self.configure_misc();
        self.program_inbound_dma()?;
        self.program_outbound_mem()?;
        self.set_clkreq_debug(true);
        self.wait_link_up(link_timeout)
    }

    fn cfg_data_addr(&self, bus: u8, dev: u8, func: u8, reg: usize) -> Option<usize> {
        let off = reg & 0xFFC;
        if bus == 0 {
            if dev == 0 && func == 0 { Some(off) } else { None }
        } else {
            self.regs.write32(PCIE_EXT_CFG_INDEX, ext_cfg_index(bus, dev, func));
            Some(PCIE_EXT_CFG_DATA + off)
        }
    }

    pub fn cfg_read32(&self, bus: u8, dev: u8, func: u8, reg: usize) -> u32 {
        match self.cfg_data_addr(bus, dev, func, reg) {
            Some(off) => self.regs.read32(off),
            None => 0xFFFF_FFFF,
        }
    }

    pub fn cfg_write32(&self, bus: u8, dev: u8, func: u8, reg: usize, val: u32) {
        if let Some(off) = self.cfg_data_addr(bus, dev, func, reg) {
            self.regs.write32(off, val);
        }
    }

    pub fn cfg_read16(&self, bus: u8, dev: u8, func: u8, reg: usize) -> u16 {
        let v = self.cfg_read32(bus, dev, func, reg & !3);
        (v >> ((reg & 2) * 8)) as u16
    }

    pub fn cfg_read8(&self, bus: u8, dev: u8, func: u8, reg: usize) -> u8 {
        let v = self.cfg_read32(bus, dev, func, reg & !3);
        (v >> ((reg & 3) * 8)) as u8
    }

    pub fn cfg_write16(&self, bus: u8, dev: u8, func: u8, reg: usize, val: u16) {
        let aligned = reg & !3;
        let shift = (reg & 2) * 8;
        let cur = self.cfg_read32(bus, dev, func, aligned);
        let next = (cur & !(0xFFFFu32 << shift)) | (u32::from(val) << shift);
        self.cfg_write32(bus, dev, func, aligned, next);
    }

    pub fn cfg_write8(&self, bus: u8, dev: u8, func: u8, reg: usize, val: u8) {
        let aligned = reg & !3;
        let shift = (reg & 3) * 8;
        let cur = self.cfg_read32(bus, dev, func, aligned);
        let next = (cur & !(0xFFu32 << shift)) | (u32::from(val) << shift);
        self.cfg_write32(bus, dev, func, aligned, next);
    }

    pub fn program_msi(&self, target_addr: u64, data_config: u32) {
        self.regs.write32(PCIE_MSI_INTR2_MASK_CLR, MSI_ALL_INTERRUPTS);
        self.regs.write32(PCIE_MSI_INTR2_CLR, MSI_ALL_INTERRUPTS);
        self.regs.write32(PCIE_MSI_BAR_CONFIG_LO, (target_addr as u32) | MSI_BAR_ENABLE);
        self.regs.write32(PCIE_MSI_BAR_CONFIG_HI, (target_addr >> 32) as u32);
        self.regs.write32(PCIE_MSI_DATA_CONFIG, data_config);
    }

    pub fn enable_msi(&self) {
        self.program_msi(MSI_TARGET_ADDR_GT_4GB, MSI_DATA_CONFIG_VAL_32);
    }

    pub fn msi_status(&self) -> u32 {
        self.regs.read32(PCIE_MSI_INTR2_STATUS)
    }

    pub fn msi_ack(&self, status: u32) {
        self.regs.write32(PCIE_MSI_INTR2_CLR, status);
    }

    pub fn msi_mask_set(&self, bits: u32) {
        self.regs.write32(PCIE_MSI_INTR2_MASK_SET, bits);
    }

    pub fn msi_mask_clear(&self, bits: u32) {
        self.regs.write32(PCIE_MSI_INTR2_MASK_CLR, bits);
    }

    fn read_bar0(&self, bus: u8, dev: u8, func: u8) -> (u64, bool) {
        let lo = self.cfg_read32(bus, dev, func, PCI_BAR0_OFF);
        let is_64bit = (lo >> 1) & 0x3 == 0x2;
        let hi = if is_64bit { self.cfg_read32(bus, dev, func, PCI_BAR0_HI_OFF) } else { 0 };
        (u64::from(lo & !0xF) | (u64::from(hi) << 32), is_64bit)
    }

    pub fn probe_vl805(&self, bus: u8, dev: u8, func: u8) -> Result<Vl805Info> {
        let id = self.cfg_read32(bus, dev, func, PCI_VENDOR_DEVICE_OFF);
        let vendor_id = (id & 0xFFFF) as u16;
        let device_id = (id >> 16) as u16;
        if vendor_id != VL805_VENDOR_ID || device_id != VL805_DEVICE_ID {
            return Err("bcm2711-pcie: VL805 not present");
        }
        let class_code = (self.cfg_read32(bus, dev, func, PCI_CLASS_REV_OFF) >> 8) & 0x00FF_FFFF;
        if class_code != VL805_CLASS_CODE {
            return Err("bcm2711-pcie: VL805 class mismatch");
        }
        let (bar0, _) = self.read_bar0(bus, dev, func);
        Ok(Vl805Info { bus, dev, func, vendor_id, device_id, class_code, bar0 })
    }

    pub fn find_vl805(&self) -> Result<Vl805Info> {
        for dev in 0..32u8 {
            let id = self.cfg_read32(VL805_BUS, dev, 0, PCI_VENDOR_DEVICE_OFF);
            if id == 0xFFFF_FFFF {
                continue;
            }
            let header = self.cfg_read32(VL805_BUS, dev, 0, PCI_HEADER_TYPE_OFF);
            let multifunction = header & (PCI_HEADER_MULTIFUNCTION << 16) != 0;
            let funcs = if multifunction { 8 } else { 1 };
            for func in 0..funcs {
                let id = if func == 0 {
                    id
                } else {
                    self.cfg_read32(VL805_BUS, dev, func, PCI_VENDOR_DEVICE_OFF)
                };
                if (id & 0xFFFF) as u16 == VL805_VENDOR_ID && (id >> 16) as u16 == VL805_DEVICE_ID {
                    return self.probe_vl805(VL805_BUS, dev, func);
                }
            }
        }
        Err("bcm2711-pcie: VL805 not found")
    }

    pub fn assign_bar0(&self, bus: u8, dev: u8, func: u8, base: u64) -> Result<Bar0Assignment> {
        let lo = self.cfg_read32(bus, dev, func, PCI_BAR0_OFF);
        if lo == 0xFFFF_FFFF {
            return Err("bcm2711-pcie: endpoint not present");
        }
        if lo & 1 != 0 {
            return Err("bcm2711-pcie: BAR0 is not a memory BAR");
        }
        let bar_type = (lo >> 1) & 0x3;
        let is_64bit = bar_type == 0x2;
        if bar_type == 0x3 {
            return Err("bcm2711-pcie: unsupported BAR0 type");
        }
        let orig_lo = lo;
        let orig_hi = if is_64bit { self.cfg_read32(bus, dev, func, PCI_BAR0_HI_OFF) } else { 0 };

        if is_64bit {
            self.cfg_write32(bus, dev, func, PCI_BAR0_HI_OFF, 0xFFFF_FFFF);
        }
        self.cfg_write32(bus, dev, func, PCI_BAR0_OFF, 0xFFFF_FFFF);
        let mask_lo = self.cfg_read32(bus, dev, func, PCI_BAR0_OFF);
        let size = if is_64bit {
            let mask_hi = self.cfg_read32(bus, dev, func, PCI_BAR0_HI_OFF);
            let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo & !0xF);
            (!mask).wrapping_add(1)
        } else {
            u64::from((!(mask_lo & !0xF)).wrapping_add(1))
        };
        if size == 0 || !size.is_power_of_two() {
            self.cfg_write32(bus, dev, func, PCI_BAR0_OFF, orig_lo);
            if is_64bit {
                self.cfg_write32(bus, dev, func, PCI_BAR0_HI_OFF, orig_hi);
            }
            return Err("bcm2711-pcie: invalid BAR0 size");
        }

        let align_mask = size - 1;
        let address = base
            .checked_add(align_mask)
            .map(|v| v & !align_mask)
            .ok_or("bcm2711-pcie: BAR0 alignment overflow")?;
        let end = address.checked_add(size).ok_or("bcm2711-pcie: BAR0 address overflow")?;
        if !is_64bit && end > u64::from(u32::MAX) + 1 {
            self.cfg_write32(bus, dev, func, PCI_BAR0_OFF, orig_lo);
            if is_64bit {
                self.cfg_write32(bus, dev, func, PCI_BAR0_HI_OFF, orig_hi);
            }
            return Err("bcm2711-pcie: 32-bit BAR0 outside 32-bit space");
        }

        self.cfg_write32(bus, dev, func, PCI_BAR0_OFF, address as u32);
        if is_64bit {
            self.cfg_write32(bus, dev, func, PCI_BAR0_HI_OFF, (address >> 32) as u32);
        }
        Ok(Bar0Assignment { address, size, is_64bit })
    }

    pub fn enable_bme_mse(&self, bus: u8, dev: u8, func: u8) {
        let cmd = self.cfg_read16(bus, dev, func, PCI_COMMAND_OFF);
        self.cfg_write16(bus, dev, func, PCI_COMMAND_OFF, cmd | PCI_COMMAND_BME | PCI_COMMAND_MSE);
    }

    pub fn configure_root_bridge(&self, mem_base: u32, mem_limit: u32) {
        // Primary bus 0, secondary bus 1, subordinate bus 1.
        self.cfg_write32(0, 0, 0, 0x18, 0x0001_0100);
        // Non-prefetchable memory base/limit (top 12 bits of 1 MiB-aligned addresses).
        let base_field = (mem_base >> 16) & 0xFFF0;
        let limit_field = (mem_limit >> 16) & 0xFFF0;
        self.cfg_write32(0, 0, 0, 0x20, (limit_field << 16) | base_field);
        self.enable_bme_mse(0, 0, 0);
    }

    pub fn setup_vl805(&self, bar0_base: u64) -> Result<Vl805Info> {
        let mem_base = OUTBOUND_PCIE_BASE as u32;
        let mem_limit = (OUTBOUND_PCIE_BASE + OUTBOUND_SIZE - 1) as u32;
        self.configure_root_bridge(mem_base, mem_limit);
        let mut info = self.find_vl805()?;
        let assignment = self.assign_bar0(info.bus, info.dev, info.func, bar0_base)?;
        self.enable_bme_mse(info.bus, info.dev, info.func);
        info.bar0 = assignment.address;
        Ok(info)
    }

    pub fn bring_up_vl805(&self) -> Result<Vl805Info> {
        self.setup_vl805(VL805_BAR0_BASE)
    }
}
