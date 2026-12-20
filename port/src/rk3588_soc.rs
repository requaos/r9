//! RK3588 SoC bring-up glue for GPIO v2, PCIe APB, CombPHY and GMAC1 GRF.

use crate::Result;

/// 32-bit MMIO window, implemented by the platform mapping layer.
pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

/// Rockchip write-mask encoding: upper half selects bits, lower half is data.
pub const fn write_mask16(mask: u16, val: u16) -> u32 {
    ((mask as u32) << 16) | ((val as u32) & (mask as u32))
}

pub const PCIE_APB_BASE: u64 = 0xFE19_0000;
pub const COMBO_PHY_BASE: u64 = 0xFEE0_0000;
pub const PIPE_PHY0_GRF_BASE: u64 = 0xFD5B_C000;
pub const SYS_GRF_BASE: u64 = 0xFD58_C000;
pub const PHP_GRF_BASE: u64 = 0xFD5B_0000;
pub const GMAC1_TX_DELAY: u8 = 0x42;

// ---------------------------------------------------------------------------
// Rockchip GPIO v2
// ---------------------------------------------------------------------------

const GPIO_SWPORT_DR_L: usize = 0x00;
const GPIO_SWPORT_DR_H: usize = 0x04;
const GPIO_SWPORT_DDR_L: usize = 0x08;
const GPIO_SWPORT_DDR_H: usize = 0x0C;
const GPIO_EXT_PORT: usize = 0x70;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpioPin {
    pub bank: u8,
    pub port: u8,
    pub pin: u8,
    pub active_high: bool,
}

impl GpioPin {
    pub const fn new(bank: u8, port: u8, pin: u8, active_high: bool) -> Self {
        Self { bank, port, pin, active_high }
    }

    pub const fn index(&self) -> Result<u32> {
        gpio_pin_index(self.port, self.pin)
    }
}

/// Map port A..D (0..=3) and pin 0..=7 to a bit index 0..=31.
pub const fn gpio_pin_index(port: u8, pin: u8) -> Result<u32> {
    if port > 3 || pin > 7 {
        return Err("invalid gpio port or pin");
    }
    Ok((port as u32) * 8 + pin as u32)
}

pub const fn gpio_bank_base(bank: u8) -> Result<u64> {
    match bank {
        0 => Ok(0xFD8A_0000),
        1 => Ok(0xFEC2_0000),
        2 => Ok(0xFEC3_0000),
        3 => Ok(0xFEC4_0000),
        4 => Ok(0xFEC5_0000),
        _ => Err("invalid gpio bank"),
    }
}

pub const GPIO_PCIE_3V3_EN: GpioPin = GpioPin::new(0, 2, 5, true);
pub const GPIO_PCIE_PERST: GpioPin = GpioPin::new(3, 3, 1, true);
pub const GPIO_PHY_RESET: GpioPin = GpioPin::new(3, 1, 2, false);
pub const GPIO_SD_POWER: GpioPin = GpioPin::new(4, 1, 5, false);

fn pin_half(port: u8, pin: u8) -> Result<(bool, u16)> {
    let index = gpio_pin_index(port, pin)?;
    let high = index >= 16;
    let mask = 1u16 << (index % 16);
    Ok((high, mask))
}

pub struct GpioV2<'a, M: Mmio32 + ?Sized> {
    regs: &'a M,
}

impl<'a, M: Mmio32 + ?Sized> GpioV2<'a, M> {
    pub const fn new(regs: &'a M) -> Self {
        Self { regs }
    }

    pub fn set_direction(&self, port: u8, pin: u8, dir: Direction) -> Result<()> {
        let (high, mask) = pin_half(port, pin)?;
        let off = if high { GPIO_SWPORT_DDR_H } else { GPIO_SWPORT_DDR_L };
        let val = match dir {
            Direction::Output => mask,
            Direction::Input => 0,
        };
        self.regs.write32(off, write_mask16(mask, val));
        Ok(())
    }

    pub fn set_level(&self, port: u8, pin: u8, level: Level) -> Result<()> {
        let (high, mask) = pin_half(port, pin)?;
        let off = if high { GPIO_SWPORT_DR_H } else { GPIO_SWPORT_DR_L };
        let val = match level {
            Level::High => mask,
            Level::Low => 0,
        };
        self.regs.write32(off, write_mask16(mask, val));
        Ok(())
    }

    pub fn read_direction(&self, port: u8, pin: u8) -> Result<Direction> {
        let (high, mask) = pin_half(port, pin)?;
        let off = if high { GPIO_SWPORT_DDR_H } else { GPIO_SWPORT_DDR_L };
        let raw = self.regs.read32(off);
        Ok(if raw & u32::from(mask) != 0 { Direction::Output } else { Direction::Input })
    }

    pub fn read_level(&self, port: u8, pin: u8) -> Result<Level> {
        let index = gpio_pin_index(port, pin)?;
        let raw = self.regs.read32(GPIO_EXT_PORT);
        Ok(if raw & (1u32 << index) != 0 { Level::High } else { Level::Low })
    }

    /// Drive a board pin to its asserted or deasserted state.
    pub fn drive(&self, pin: GpioPin, asserted: bool) -> Result<()> {
        let high = if pin.active_high { asserted } else { !asserted };
        let level = if high { Level::High } else { Level::Low };
        self.set_level(pin.port, pin.pin, level)?;
        self.set_direction(pin.port, pin.pin, Direction::Output)
    }
}

// ---------------------------------------------------------------------------
// RK3588 PCIe client APB
// ---------------------------------------------------------------------------

const PCIE_CLIENT_GENERAL_CON: usize = 0x00;
const PCIE_CLIENT_INTR_STATUS_LEGACY: usize = 0x08;
const PCIE_CLIENT_INTR_MASK_LEGACY: usize = 0x1C;
const PCIE_CLIENT_POWER_CON: usize = 0x2C;
const PCIE_CLIENT_HOT_RESET_CTRL: usize = 0x180;
const PCIE_CLIENT_LTSSM_STATUS: usize = 0x300;
const PCIE_INTX_LINES: u8 = 4;

fn intx_bit(line: u8) -> Result<u16> {
    if line >= PCIE_INTX_LINES {
        return Err("invalid pcie intx line");
    }
    Ok(1u16 << line)
}

pub struct PcieApb<'a, M: Mmio32 + ?Sized> {
    apb: &'a M,
}

impl<'a, M: Mmio32 + ?Sized> PcieApb<'a, M> {
    pub const fn new(apb: &'a M) -> Self {
        Self { apb }
    }

    pub fn init_rc(&self) {
        // LTSSM enable control mode.
        self.apb.write32(PCIE_CLIENT_HOT_RESET_CTRL, write_mask16(1 << 4, 1 << 4));
        // RC mode: mode field [7:4] = 4.
        self.apb.write32(PCIE_CLIENT_GENERAL_CON, write_mask16(0x00F0, 4 << 4));
        self.pull_down_clkreq();
    }

    pub fn pull_down_clkreq(&self) {
        // CLKREQ# pull-down field [13:12] = 1, ready bit 0 = 0.
        self.apb.write32(
            PCIE_CLIENT_POWER_CON,
            write_mask16(0x3000, 1 << 12) | write_mask16(0x0001, 0),
        );
    }

    pub fn enable_ltssm(&self) {
        self.apb.write32(PCIE_CLIENT_GENERAL_CON, write_mask16(1 << 2, 1 << 2));
    }

    pub fn disable_ltssm(&self) {
        self.apb.write32(PCIE_CLIENT_GENERAL_CON, write_mask16(1 << 2, 0));
    }

    pub fn link_up(&self) -> bool {
        ((self.apb.read32(PCIE_CLIENT_LTSSM_STATUS) >> 16) & 0b11) == 0b11
    }

    pub fn intx_status(&self) -> u32 {
        self.apb.read32(PCIE_CLIENT_INTR_STATUS_LEGACY) & 0x0F
    }

    pub fn mask_intx(&self, line: u8) -> Result<()> {
        let bit = intx_bit(line)?;
        self.apb.write32(PCIE_CLIENT_INTR_MASK_LEGACY, write_mask16(bit, bit));
        Ok(())
    }

    pub fn unmask_intx(&self, line: u8) -> Result<()> {
        let bit = intx_bit(line)?;
        self.apb.write32(PCIE_CLIENT_INTR_MASK_LEGACY, write_mask16(bit, 0));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Naneng CombPHY (pipe_phy0_grf)
// ---------------------------------------------------------------------------

const PHY_REG11: usize = 0x28;
const PHY_REG12: usize = 0x2C;
const PHY_REG26: usize = 0x64;
const PHY_REG27: usize = 0x6C;
const PHY_REG32: usize = 0x7C;
const PHY_REG33: usize = 0x80;
const PIPE_PHY_GRF_CON0: usize = 0x00;
const PIPE_PHY_GRF_CON1: usize = 0x04;
const PIPE_PHY_GRF_CON2: usize = 0x08;
const PIPE_PHY_GRF_CON3: usize = 0x0C;

fn update_bits<M: Mmio32 + ?Sized>(mmio: &M, off: usize, mask: u32, val: u32) {
    let cur = mmio.read32(off);
    mmio.write32(off, (cur & !mask) | (val & mask));
}

pub struct CombPhy<'a, P: Mmio32 + ?Sized, G: Mmio32 + ?Sized> {
    phy: &'a P,
    grf: &'a G,
}

impl<'a, P: Mmio32 + ?Sized, G: Mmio32 + ?Sized> CombPhy<'a, P, G> {
    pub const fn new(phy: &'a P, grf: &'a G) -> Self {
        Self { phy, grf }
    }

    /// RK3588 PCIe PIPE init with the 100 MHz internal reference clock.
    pub fn init_pcie_100mhz(&self) {
        // Hardware errata: force RTERM detect ready.
        update_bits(self.phy, PHY_REG26, 1 << 5, 1 << 5);
        // PIPE mode configuration for PCIe.
        self.grf.write32(PIPE_PHY_GRF_CON0, write_mask16(0xFFFF, 0x1000));
        self.grf.write32(PIPE_PHY_GRF_CON1, write_mask16(0xFFFF, 0x0000));
        self.grf.write32(PIPE_PHY_GRF_CON2, write_mask16(0xFFFF, 0x0101));
        self.grf.write32(PIPE_PHY_GRF_CON3, write_mask16(0xFFFF, 0x0200));
        // Select the 100 MHz reference clock.
        self.grf.write32(PIPE_PHY_GRF_CON1, write_mask16(0x6000, 0x4000));
        // PLL KVCO, loop filter, RX trim and SU trim.
        update_bits(self.phy, PHY_REG33, 0x001C, 0x0010);
        self.phy.write32(PHY_REG12, 0x0004);
        self.phy.write32(PHY_REG27, 0x004C);
        self.phy.write32(PHY_REG11, 0x00F0);
        // Common config: downward spread spectrum.
        update_bits(self.phy, PHY_REG32, 0x00F0, 0x0010);
    }
}

// ---------------------------------------------------------------------------
// RK3588 GMAC1 GRF
// ---------------------------------------------------------------------------

const SYS_GRF_GMAC_CON7: usize = 0x031C;
const SYS_GRF_GMAC_CON9: usize = 0x0324;
const PHP_GRF_GMAC_CON0: usize = 0x0008;
const PHP_GRF_CLK_CON1: usize = 0x0070;

pub struct Gmac1Grf<'a, S: Mmio32 + ?Sized, P: Mmio32 + ?Sized> {
    sys_grf: &'a S,
    php_grf: &'a P,
}

impl<'a, S: Mmio32 + ?Sized, P: Mmio32 + ?Sized> Gmac1Grf<'a, S, P> {
    pub const fn new(sys_grf: &'a S, php_grf: &'a P) -> Self {
        Self { sys_grf, php_grf }
    }

    pub fn set_rgmii_mode(&self) {
        // GMAC1 phy_intf_sel [11:9] = RGMII (1).
        self.php_grf.write32(PHP_GRF_GMAC_CON0, write_mask16(0x0E00, 1 << 9));
    }

    /// Select MAC output clock (CRU, true) or external PHY input clock (false).
    pub fn set_clock_output(&self, output: bool) {
        let val = if output { 1 << 9 } else { 0 };
        self.php_grf.write32(PHP_GRF_CLK_CON1, write_mask16(1 << 9, val));
    }

    pub fn set_rgmii_speed(&self, speed_mbps: u16) -> Result<()> {
        let div: u16 = match speed_mbps {
            1000 => 0,
            100 => 3,
            10 => 2,
            _ => return Err("invalid rgmii speed"),
        };
        self.php_grf.write32(PHP_GRF_CLK_CON1, write_mask16(0x0180, div << 7));
        Ok(())
    }

    pub fn set_delay_lines(&self, tx_delay: u8, rx_delay: u8) {
        // GMAC1 TX/RX delay-line enable bits [5:4].
        self.sys_grf.write32(SYS_GRF_GMAC_CON7, write_mask16(0x0030, 0x0030));
        // RX delay [15:8], TX delay [7:0].
        let delays = ((rx_delay as u16) << 8) | tx_delay as u16;
        self.sys_grf.write32(SYS_GRF_GMAC_CON9, write_mask16(0xFFFF, delays));
    }

    pub fn init_rgmii(&self, tx_delay: u8, rx_delay: u8, clock_output: bool) -> Result<()> {
        self.set_rgmii_mode();
        self.set_clock_output(clock_output);
        self.set_rgmii_speed(1000)?;
        self.set_delay_lines(tx_delay, rx_delay);
        Ok(())
    }
}
