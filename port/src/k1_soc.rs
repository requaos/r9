//! SpacemiT K1 SoC bring-up glue: GPIO, PCIe APMU/link, combo/PCIe PHY, DMA ranges.

use crate::Result;

pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

// ---------------------------------------------------------------------------
// GPIO
// ---------------------------------------------------------------------------

pub const GPIO_BASE: usize = 0xD401_9000;
pub const GPIO_BANK_OFFSETS: [usize; 4] = [0x00, 0x04, 0x08, 0x100];
pub const GPIO_MAX_PINS: usize = 128;

pub const GPIO_GPLR: usize = 0x00;
pub const GPIO_GPDR: usize = 0x0C;
pub const GPIO_GPSR: usize = 0x18;
pub const GPIO_GPCR: usize = 0x24;
pub const GPIO_GEDR: usize = 0x48;
pub const GPIO_GSDR: usize = 0x54;
pub const GPIO_GCDR: usize = 0x60;
pub const GPIO_GAPMASK: usize = 0x9C;

pub fn bank_base_off(bank: usize) -> Result<usize> {
    GPIO_BANK_OFFSETS.get(bank).copied().ok_or("invalid gpio bank")
}

fn pin_bank_bit(pin: usize) -> Result<(usize, u32)> {
    if pin >= GPIO_MAX_PINS {
        return Err("gpio pin out of range");
    }
    let base = bank_base_off(pin / 32)?;
    Ok((base, 1u32 << (pin % 32)))
}

pub fn pin_reg_off(pin: usize, reg: usize) -> Result<usize> {
    let (base, _) = pin_bank_bit(pin)?;
    Ok(base + reg)
}

pub struct K1Gpio<'a, M: Mmio32> {
    mmio: &'a M,
}

impl<'a, M: Mmio32> K1Gpio<'a, M> {
    pub fn new(mmio: &'a M) -> Self {
        Self { mmio }
    }

    fn rmw(&self, off: usize, f: impl FnOnce(u32) -> u32) {
        let val = self.mmio.read32(off);
        self.mmio.write32(off, f(val));
    }

    pub fn set_output(&self, pin: usize, high: bool) -> Result<()> {
        let (base, mask) = pin_bank_bit(pin)?;
        self.rmw(base + GPIO_GPDR, |v| v | mask);
        if high {
            self.mmio.write32(base + GPIO_GPSR, mask);
        } else {
            self.mmio.write32(base + GPIO_GPCR, mask);
        }
        Ok(())
    }

    pub fn set_input(&self, pin: usize) -> Result<()> {
        let (base, mask) = pin_bank_bit(pin)?;
        self.rmw(base + GPIO_GPDR, |v| v & !mask);
        Ok(())
    }

    pub fn read_pin(&self, pin: usize) -> Result<bool> {
        let (base, mask) = pin_bank_bit(pin)?;
        Ok(self.mmio.read32(base + GPIO_GPLR) & mask != 0)
    }

    pub fn disable_all_irqs(&self) {
        for base in GPIO_BANK_OFFSETS {
            self.mmio.write32(base + GPIO_GAPMASK, 0);
            self.mmio.write32(base + GPIO_GEDR, u32::MAX);
        }
    }
}

// ---------------------------------------------------------------------------
// PCIe APMU + link glue
// ---------------------------------------------------------------------------

pub const APMU_BASE: usize = 0xD428_2800;
pub const PCIE1_APMU_OFF: usize = 0x3D4;
pub const PCIE2_APMU_OFF: usize = 0x3DC;
pub const PCIE1_LINK_BASE: usize = 0xC0C2_0000;
pub const PCIE2_LINK_BASE: usize = 0xC0D2_0000;
pub const PCIE1_PHY_BASE: usize = 0xC0C1_0000;
pub const PCIE2_PHY_BASE: usize = 0xC0D1_0000;

pub const PCIE_CLK_RESET_CONTROL: usize = 0x00;
pub const PCIE_CONTROL_LOGIC: usize = 0x04;
pub const LTSSM_EN: u32 = 1 << 6;
pub const PCIE_AUX_PWR_DET: u32 = 1 << 9;
pub const PCIE_RC_PERST: u32 = 1 << 12;
pub const APP_HOLD_PHY_RST: u32 = 1 << 30;
pub const DEVICE_TYPE_RC: u32 = 1 << 31;
pub const PCIE_SOFT_RESET: u32 = 1 << 0;

pub const K1_PHY_AHB_IRQ_EN: usize = 0x00;
pub const K1_PHY_AHB_LINK_STS: usize = 0x04;
pub const INTR_ENABLE: usize = 0x14;
pub const PCIE_INTERRUPT_EN: u32 = 1 << 0;
pub const SMLH_LINK_UP: u32 = 1 << 1;
pub const RDLH_LINK_UP: u32 = 1 << 12;
pub const MSI_CTRL_INT: u32 = 1 << 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PciePort {
    Pcie1,
    Pcie2,
}

impl PciePort {
    pub fn apmu_off(self) -> usize {
        match self {
            Self::Pcie1 => PCIE1_APMU_OFF,
            Self::Pcie2 => PCIE2_APMU_OFF,
        }
    }

    pub fn link_base(self) -> usize {
        match self {
            Self::Pcie1 => PCIE1_LINK_BASE,
            Self::Pcie2 => PCIE2_LINK_BASE,
        }
    }

    pub fn phy_base(self) -> usize {
        match self {
            Self::Pcie1 => PCIE1_PHY_BASE,
            Self::Pcie2 => PCIE2_PHY_BASE,
        }
    }
}

pub struct K1Pcie<'a, A: Mmio32, L: Mmio32> {
    apmu: &'a A,
    link: &'a L,
    apmu_off: usize,
}

impl<'a, A: Mmio32, L: Mmio32> K1Pcie<'a, A, L> {
    pub fn new(apmu: &'a A, link: &'a L, port: PciePort) -> Self {
        Self { apmu, link, apmu_off: port.apmu_off() }
    }

    fn update_apmu(&self, reg: usize, f: impl FnOnce(u32) -> u32) {
        let off = self.apmu_off + reg;
        let val = self.apmu.read32(off);
        self.apmu.write32(off, f(val));
    }

    pub fn soft_reset(&self) -> Result<()> {
        self.update_apmu(PCIE_CONTROL_LOGIC, |v| v | PCIE_SOFT_RESET);
        self.update_apmu(PCIE_CONTROL_LOGIC, |v| v & !PCIE_SOFT_RESET);
        Ok(())
    }

    /// PERST# is active-low: asserting clears PCIE_RC_PERST.
    pub fn assert_perst(&self) -> Result<()> {
        self.update_apmu(PCIE_CLK_RESET_CONTROL, |v| v & !PCIE_RC_PERST);
        Ok(())
    }

    pub fn deassert_perst(&self) -> Result<()> {
        self.update_apmu(PCIE_CLK_RESET_CONTROL, |v| v | PCIE_RC_PERST);
        Ok(())
    }

    pub fn set_rc_mode(&self) -> Result<()> {
        self.update_apmu(PCIE_CLK_RESET_CONTROL, |v| v | DEVICE_TYPE_RC | PCIE_AUX_PWR_DET);
        Ok(())
    }

    pub fn start_link(&self) -> Result<()> {
        self.update_apmu(PCIE_CLK_RESET_CONTROL, |v| (v | LTSSM_EN) & !APP_HOLD_PHY_RST);
        let val = self.link.read32(K1_PHY_AHB_IRQ_EN);
        self.link.write32(K1_PHY_AHB_IRQ_EN, val | PCIE_INTERRUPT_EN);
        Ok(())
    }

    pub fn stop_link(&self) -> Result<()> {
        self.update_apmu(PCIE_CLK_RESET_CONTROL, |v| v & !LTSSM_EN);
        let val = self.link.read32(K1_PHY_AHB_IRQ_EN);
        self.link.write32(K1_PHY_AHB_IRQ_EN, val & !PCIE_INTERRUPT_EN);
        Ok(())
    }

    pub fn enable_msi_irq(&self) -> Result<()> {
        let val = self.link.read32(INTR_ENABLE);
        self.link.write32(INTR_ENABLE, val | MSI_CTRL_INT);
        Ok(())
    }

    pub fn disable_msi_irq(&self) -> Result<()> {
        let val = self.link.read32(INTR_ENABLE);
        self.link.write32(INTR_ENABLE, val & !MSI_CTRL_INT);
        Ok(())
    }

    pub fn is_link_up(&self) -> Result<bool> {
        let sts = self.link.read32(K1_PHY_AHB_LINK_STS);
        Ok(sts & (SMLH_LINK_UP | RDLH_LINK_UP) == (SMLH_LINK_UP | RDLH_LINK_UP))
    }
}

// ---------------------------------------------------------------------------
// Combo PHY + PCIe PHY
// ---------------------------------------------------------------------------

pub const COMBO_PHY_BASE: usize = 0xC0B1_0000;
pub const PMUA_USB_PHY_CTRL0: usize = 0x110;
pub const COMBO_PHY_SEL: u32 = 1 << 3;
pub const PCIE_RCAL_RESULT: usize = 0x84;
pub const R_TUNE_DONE: u32 = 1 << 10;
pub const RTERM_VALUE_RX_SHIFT: u32 = 0;
pub const RTERM_VALUE_TX_SHIFT: u32 = 4;
pub const RTERM_VALUE_MASK: u32 = 0xF;
pub const POLL_LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtermValues {
    pub rx: u32,
    pub tx: u32,
}

impl RtermValues {
    pub fn from_rcal(val: u32) -> Self {
        Self {
            rx: (val >> RTERM_VALUE_RX_SHIFT) & RTERM_VALUE_MASK,
            tx: (val >> RTERM_VALUE_TX_SHIFT) & RTERM_VALUE_MASK,
        }
    }
}

pub struct K1ComboPhy<'a, C: Mmio32, A: Mmio32> {
    combo: &'a C,
    apmu: &'a A,
}

impl<'a, C: Mmio32, A: Mmio32> K1ComboPhy<'a, C, A> {
    pub fn new(combo: &'a C, apmu: &'a A) -> Self {
        Self { combo, apmu }
    }

    pub fn calibrate_with_limit(&self, max_polls: usize) -> Result<RtermValues> {
        for _ in 0..max_polls {
            let val = self.combo.read32(PCIE_RCAL_RESULT);
            if val & R_TUNE_DONE != 0 {
                return Ok(RtermValues::from_rcal(val));
            }
        }
        Err("combo phy calibration timeout")
    }

    pub fn calibrate(&self) -> Result<RtermValues> {
        self.calibrate_with_limit(POLL_LIMIT)
    }

    pub fn select_mode(&self, usb3: bool) -> Result<()> {
        let val = self.apmu.read32(PMUA_USB_PHY_CTRL0);
        let val = if usb3 { val | COMBO_PHY_SEL } else { val & !COMBO_PHY_SEL };
        self.apmu.write32(PMUA_USB_PHY_CTRL0, val);
        Ok(())
    }
}

pub const PHY_LANE_OFFSET: usize = 0x400;
pub const PHY_LANE_COUNT: usize = 2;

pub const PCIE_PU_ADDR_CLK_CFG: usize = 0x08;
pub const PCIE_RC_DONE_STATUS: usize = 0x18;
pub const PCIE_RC_CAL_REG2: usize = 0x20;
pub const PCIE_PU_PLL_1: usize = 0x48;
pub const PCIE_PU_PLL_2: usize = 0x4C;
pub const PCIE_RX_REG1: usize = 0x50;
pub const PCIE_RX_REG2: usize = 0x54;
pub const PCIE_LTSSM_DIS_ENTRY: usize = 0x5C;
pub const PCIE_TX_REG1: usize = 0x64;

pub const EN_RTERM: u32 = 1 << 3;
pub const AFE_RTERM_REG_SHIFT: u32 = 8;
pub const AFE_RTERM_REG_MASK: u32 = 0xF << 8;
pub const RX_RTERM_SEL: u32 = 1 << 5;
pub const TX_RTERM_REG_SHIFT: u32 = 12;
pub const TX_RTERM_REG_MASK: u32 = 0xF << 12;
pub const TX_RTERM_SEL: u32 = 1 << 25;
pub const CLKSEL_24M: u32 = 3 << 29;
pub const RC_CAL_TOGGLE: u32 = 1 << 22;
pub const OVRD_REFCLK_MODE: u32 = 1 << 10;
pub const RFCLK_MODE_DRIVER: u32 = 1 << 8;
pub const TIMER_ADJ_PCIE: u32 = 6 << 7;
pub const TIMER_ADJ_MASK: u32 = 0x7 << 7;
pub const CFG_SW_PHY_INIT_DONE: u32 = 1 << 11;
pub const CFG_FORCE_RCV_RETRY: u32 = 1 << 10;
pub const REF_100_WSSC: u32 = 1 << 12;
pub const FREF_24M: u32 = 1 << 13;
/// Spread-spectrum depth field in PCIE_PU_PLL_1 bits [18:16]; SSC_DEP_NONE clears it.
pub const SSC_DEP_MASK: u32 = 0x7 << 16;
pub const SSC_DEP_NONE: u32 = 0;
pub const GEN_REF100: u32 = 1 << 4;
pub const PLL_READY: u32 = 1 << 0;

pub fn lane_reg_offset(lane: usize, reg: usize) -> Result<usize> {
    if lane >= PHY_LANE_COUNT {
        return Err("invalid pcie phy lane");
    }
    Ok(lane * PHY_LANE_OFFSET + reg)
}

pub struct K1PciePhy<'a, M: Mmio32> {
    mmio: &'a M,
}

impl<'a, M: Mmio32> K1PciePhy<'a, M> {
    pub fn new(mmio: &'a M) -> Self {
        Self { mmio }
    }

    fn rmw(&self, off: usize, f: impl FnOnce(u32) -> u32) {
        let val = self.mmio.read32(off);
        self.mmio.write32(off, f(val));
    }

    pub fn init(&self, rterm: RtermValues) -> Result<()> {
        for lane in 0..PHY_LANE_COUNT {
            self.init_lane(lane, rterm)?;
        }
        Ok(())
    }

    pub fn init_lane(&self, lane: usize, rterm: RtermValues) -> Result<()> {
        let base = lane_reg_offset(lane, 0)?;
        let off = |reg: usize| base + reg;

        self.rmw(off(PCIE_RX_REG1), |v| {
            (v & !AFE_RTERM_REG_MASK)
                | ((rterm.rx & RTERM_VALUE_MASK) << AFE_RTERM_REG_SHIFT)
                | EN_RTERM
        });
        self.rmw(off(PCIE_RX_REG2), |v| v & !RX_RTERM_SEL);
        self.rmw(off(PCIE_TX_REG1), |v| {
            (v & !TX_RTERM_REG_MASK)
                | ((rterm.tx & RTERM_VALUE_MASK) << TX_RTERM_REG_SHIFT)
                | TX_RTERM_SEL
        });

        self.rmw(off(PCIE_RC_CAL_REG2), |v| (v & !CLKSEL_24M) | CLKSEL_24M | RC_CAL_TOGGLE);
        self.rmw(off(PCIE_RC_CAL_REG2), |v| v & !RC_CAL_TOGGLE);

        self.rmw(off(PCIE_LTSSM_DIS_ENTRY), |v| v | OVRD_REFCLK_MODE | RFCLK_MODE_DRIVER);
        self.rmw(off(PCIE_PU_ADDR_CLK_CFG), |v| {
            (v & !TIMER_ADJ_MASK) | TIMER_ADJ_PCIE | CFG_SW_PHY_INIT_DONE
        });
        self.rmw(off(PCIE_RC_DONE_STATUS), |v| v | CFG_FORCE_RCV_RETRY);
        self.rmw(off(PCIE_PU_PLL_1), |v| (v & !(REF_100_WSSC | SSC_DEP_MASK)) | FREF_24M);
        self.rmw(off(PCIE_PU_PLL_2), |v| v | GEN_REF100);

        for _ in 0..POLL_LIMIT {
            if self.mmio.read32(off(PCIE_PU_ADDR_CLK_CFG)) & PLL_READY != 0 {
                return Ok(());
            }
        }
        Err("pcie phy pll timeout")
    }
}

// ---------------------------------------------------------------------------
// dma-ranges address translation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum K1Bus {
    Storage,
    Network,
    Pcie,
}

pub const DMA_LOW_END: u64 = 0x8000_0000;
pub const DMA_HIGH_START: u64 = 0x1_0000_0000;
pub const NETWORK_HIGH_END: u64 = 0x1_8000_0000;
pub const PCIE_HIGH_START: u64 = 0x1_3800_0000;
pub const PCIE_BLIND_SPOT_END: u64 = 0x1_3800_0000;
pub const PCIE_HIGH_END: u64 = 0x4_8000_0000;
pub const DMA_HIGH_OFFSET: u64 = 0x8000_0000;

pub fn cpu_to_dma(bus: K1Bus, cpu_phys: u64, len: usize) -> Result<u64> {
    let len = len as u64;
    let end = cpu_phys.checked_add(len).ok_or("dma range overflow")?;
    match bus {
        K1Bus::Storage => map_window(cpu_phys, end, 0, DMA_LOW_END, 0),
        K1Bus::Network => {
            match map_window(cpu_phys, end, 0, DMA_LOW_END, 0) {
                Ok(dma) => Ok(dma),
                Err(_) => {
                    map_window(cpu_phys, end, DMA_HIGH_START, NETWORK_HIGH_END, DMA_HIGH_OFFSET)
                }
            }
        }
        K1Bus::Pcie => {
            match map_window(cpu_phys, end, 0, DMA_LOW_END, 0) {
                Ok(dma) => Ok(dma),
                Err(_) => map_window(cpu_phys, end, PCIE_HIGH_START, PCIE_HIGH_END, DMA_HIGH_OFFSET),
            }
        }
    }
}

fn map_window(cpu_phys: u64, end: u64, start: u64, stop: u64, offset: u64) -> Result<u64> {
    if cpu_phys < start || cpu_phys >= stop || end > stop {
        return Err("dma address out of range");
    }
    cpu_phys.checked_sub(offset).ok_or("dma offset underflow")
}
