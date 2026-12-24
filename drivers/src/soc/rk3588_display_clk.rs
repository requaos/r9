//! RK3588S display clock, reset and PMU power-domain sequencing for the
//! Orange Pi 5 Pro native HDMI/VOP2 path.
//!
//! Derived from mainline Linux:
//! - `drivers/clk/rockchip/clk.h`: RK3588 CLKSEL/CLKGATE/SOFTRST/PLL offsets
//! - `drivers/clk/rockchip/clk-rk3588.c`: clock gates, parents, V0PLL layout
//! - `drivers/clk/rockchip/rst-rk3588.c`: reset IDs -> SOFTRST register/bit
//! - `drivers/pmdomain/rockchip/pm-domains.c`: rk3588 PMU offsets/domain bits
//! - `include/dt-bindings/{clock,reset}/rockchip,rk3588-cru.h`: IDs
//! - `include/dt-bindings/power/rk3588-power.h`: power domain IDs
//! - `arch/arm64/boot/dts/rockchip/rk3588-base.dtsi`: CRU/PMU resources
//!
//! All hardware access goes through the 32-bit `RegMmio` trait; this core is
//! host-testable and `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use port::Result;

use super::rk3588_accel::AccelNode;

/// 32-bit MMIO window implemented by the platform mapping layer or a mock.
pub trait RegMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: RegMmio + ?Sized> RegMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val)
    }
}

pub const CRU_BASE: u64 = 0xFD7C_0000;
pub const CRU_SIZE: usize = 0x5C000;
pub const PMU_BASE: u64 = 0xFD8D_8000;
pub const PMU_SIZE: usize = 0x400;
pub const REF_CLK_HZ: u32 = 24_000_000;

pub const fn hiword_update(val: u32, mask: u32, shift: u32) -> u32 {
    ((val & mask) << shift) | (mask << (shift + 16))
}

pub const fn cru_clksel_con(n: usize) -> usize {
    0x300 + n * 4
}
pub const fn cru_clkgate_con(n: usize) -> usize {
    0x800 + n * 4
}
pub const fn cru_softrst_con(n: usize) -> usize {
    0xa00 + n * 4
}
pub const fn cru_pll_con(n: usize) -> usize {
    n * 4
}
pub const MODE_CON0: usize = 0x280;
pub const PMU1_CRU_OFFSET: usize = 0x30000;
pub const fn pmu1_cru_softrst_con(n: usize) -> usize {
    PMU1_CRU_OFFSET + 0xa00 + n * 4
}

// Clock IDs (include/dt-bindings/clock/rockchip,rk3588-cru.h).
pub const ACLK_TOP_ROOT: u32 = 256;
pub const PCLK_TOP_ROOT: u32 = 257;
pub const PCLK_HDMITX0: u32 = 528;
pub const CLK_HDMITX0_EARC: u32 = 529;
pub const CLK_HDMITX0_REF: u32 = 530;
pub const ACLK_HDCP1_ROOT: u32 = 537;
pub const HCLK_VO1_ROOT: u32 = 539;
pub const HCLK_VO1_S_ROOT: u32 = 540;
pub const PCLK_VO1_ROOT: u32 = 541;
pub const PCLK_VO1_S_ROOT: u32 = 542;
pub const ACLK_VO1USB_TOP_ROOT: u32 = 592;
pub const HCLK_VO1USB_TOP_ROOT: u32 = 593;
pub const CLK_HDMIHDP0: u32 = 594;
pub const PCLK_HDPTX0: u32 = 596;
pub const ACLK_VOP_ROOT: u32 = 600;
pub const ACLK_VOP_LOW_ROOT: u32 = 601;
pub const HCLK_VOP_ROOT: u32 = 602;
pub const PCLK_VOP_ROOT: u32 = 603;
pub const HCLK_VOP: u32 = 604;
pub const ACLK_VOP: u32 = 605;
pub const DCLK_VOP0_SRC: u32 = 606;
pub const DCLK_VOP0: u32 = 609;
pub const CLK_USB2PHY_HDPTXRXPHY_REF: u32 = 672;
pub const ACLK_HDCP1_PRE: u32 = 716;
pub const HCLK_VO1: u32 = 717;
pub const PCLK_VO1GRF: u32 = 721;
pub const ACLK_HDCP1: u32 = 518;
pub const HCLK_HDCP1: u32 = 519;

// Reset IDs (include/dt-bindings/reset/rockchip,rk3588-cru.h).
pub const SRST_H_VOP: u32 = 411;
pub const SRST_A_VOP: u32 = 412;
pub const SRST_D_VOP0: u32 = 413;
pub const SRST_P_VOPGRF: u32 = 419;
pub const SRST_P_HDMITX0: u32 = 461;
pub const SRST_HDMITX0_REF: u32 = 462;
pub const SRST_P_HDPTX0: u32 = 538;
pub const SRST_HDPTX0_ROPLL: u32 = 545;
pub const SRST_HDPTX0_LCPLL: u32 = 546;
pub const SRST_HDPTX0: u32 = 547;
pub const SRST_HDMIHDP0: u32 = 560;
pub const SRST_HDPTX0_INIT: u32 = 611;
pub const SRST_HDPTX0_CMN: u32 = 612;
pub const SRST_HDPTX0_LANE: u32 = 613;

// Power domain IDs (include/dt-bindings/power/rk3588-power.h).
pub const PD_VOP: u32 = 24;
pub const PD_VO0: u32 = 25;
pub const PD_VO1: u32 = 26;

// PMU register offsets (drivers/pmdomain/rockchip/pm-domains.c rk3588_pmu).
pub const PMU_PWR_OFFSET: usize = 0x14C;
pub const PMU_REQ_OFFSET: usize = 0x10C;
pub const PMU_ACK_OFFSET: usize = 0x118;
pub const PMU_IDLE_OFFSET: usize = 0x120;
pub const PMU_MEM_PWR_OFFSET: usize = 0x1A0;
pub const PMU_CHAIN_STATUS_OFFSET: usize = 0x1F0;
pub const PMU_MEM_STATUS_OFFSET: usize = 0x1F8;
pub const PMU_REPAIR_STATUS_OFFSET: usize = 0x290;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockGate {
    pub id: u32,
    pub reg: usize,
    pub bit: u8,
}

impl ClockGate {
    pub const fn new(id: u32, reg: usize, bit: u8) -> Self {
        Self { id, reg, bit }
    }
    pub const fn mask(&self) -> u32 {
        1u32 << self.bit
    }
}

pub const fn display_clock_gate(_id: u32) -> Option<ClockGate> {
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetLine {
    pub id: u32,
    pub reg: usize,
    pub bit: u8,
}

impl ResetLine {
    pub const fn new(id: u32, reg: usize, bit: u8) -> Self {
        Self { id, reg, bit }
    }
    pub const fn mask(&self) -> u32 {
        1u32 << self.bit
    }
}

pub const fn display_reset_line(_id: u32) -> Option<ResetLine> {
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerDomain {
    pub id: u32,
    pub name: &'static str,
    pub pwr_offset: usize,
    pub pwr_mask: u32,
    pub mem_offset: usize,
    pub mem_status_mask: u32,
    pub repair_status_mask: u32,
    pub req_offset: usize,
    pub req_mask: u32,
    pub idle_mask: u32,
    pub ack_mask: u32,
}

pub const fn display_power_domain(_id: u32) -> Option<PowerDomain> {
    None
}

pub const VOP_FDT_CLOCKS: &[u32] = &[ACLK_VOP, HCLK_VOP, DCLK_VOP0, PCLK_VOP_ROOT];
pub const VOP_FDT_RESETS: &[u32] = &[SRST_A_VOP, SRST_H_VOP, SRST_D_VOP0];
pub const VOP_FDT_POWER_DOMAINS: &[u32] = &[PD_VOP];
pub const HDMI_FDT_CLOCKS: &[u32] =
    &[PCLK_HDMITX0, CLK_HDMITX0_EARC, CLK_HDMITX0_REF, CLK_HDMIHDP0, HCLK_VO1];
pub const HDMI_FDT_RESETS: &[u32] = &[SRST_HDMITX0_REF, SRST_HDMIHDP0];
pub const HDMI_FDT_POWER_DOMAINS: &[u32] = &[PD_VO1];
pub const DISPLAY_CLOCKS: &[u32] = &[];
pub const DISPLAY_POWER_DOMAINS: &[u32] = &[PD_VOP, PD_VO0, PD_VO1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PllParams {
    pub m: u16,
    pub p: u8,
    pub s: u8,
    pub k: i16,
}

pub fn rk3588_pll_params(_rate_hz: u32) -> Result<PllParams> {
    Err("rk3588-clk: PLL calculation unimplemented")
}

pub fn pll_rate_hz(_params: PllParams) -> u64 {
    0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TmdsClock {
    pub pixel_clock_hz: u32,
    pub char_rate_hz: u64,
    pub bpc: u8,
    pub scrambler_required: bool,
}

pub fn validate_tmds_mode(_mode: &crate::display::edid::Mode, _bpc: u8) -> Result<TmdsClock> {
    Err("rk3588-clk: TMDS validation unimplemented")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayClockPlan {
    pub tmds: TmdsClock,
    pub dclk_rate_hz: u32,
    pub dclk_core_div_log2: u8,
    pub dclk_out_div_log2: u8,
    pub if_pixclk_div_log2: u8,
    pub if_dclk_div_log2: u8,
    pub pll: PllParams,
}

pub fn plan_hdmi_tmds(_mode: &crate::display::edid::Mode, _bpc: u8) -> Result<DisplayClockPlan> {
    Err("rk3588-clk: clock plan unimplemented")
}

pub struct Rk3588DisplayClk<'a, C: RegMmio + ?Sized, P: RegMmio + ?Sized> {
    cru: &'a C,
    pmu: &'a P,
    poll_limit: usize,
    poll_delay_us: u32,
    delay: fn(u32),
}

impl<'a, C: RegMmio + ?Sized, P: RegMmio + ?Sized> Rk3588DisplayClk<'a, C, P> {
    pub fn new(cru: &'a C, pmu: &'a P) -> Self {
        Self { cru, pmu, poll_limit: 1000, poll_delay_us: 10, delay: |_| {} }
    }

    pub fn with_delay(mut self, delay: fn(u32), poll_limit: usize, poll_delay_us: u32) -> Self {
        self.delay = delay;
        self.poll_limit = poll_limit;
        self.poll_delay_us = poll_delay_us;
        self
    }

    pub fn clock_is_enabled(&self, _id: u32) -> Result<bool> {
        Err("rk3588-clk: clock state unimplemented")
    }

    pub fn clock_enable(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: clock enable unimplemented")
    }

    pub fn clock_disable(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: clock disable unimplemented")
    }

    pub fn enable_clocks(&self, _ids: &[u32]) -> Result<()> {
        Err("rk3588-clk: clock group enable unimplemented")
    }

    pub fn disable_clocks(&self, _ids: &[u32]) -> Result<()> {
        Err("rk3588-clk: clock group disable unimplemented")
    }

    pub fn enable_display_clocks(&self) -> Result<()> {
        self.enable_clocks(DISPLAY_CLOCKS)
    }

    pub fn disable_display_clocks(&self) -> Result<()> {
        self.disable_clocks(DISPLAY_CLOCKS)
    }

    pub fn reset_assert(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: reset assert unimplemented")
    }

    pub fn reset_deassert(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: reset deassert unimplemented")
    }

    pub fn power_domain_is_on(&self, _id: u32) -> Result<bool> {
        Err("rk3588-clk: power state unimplemented")
    }

    pub fn power_domain_on(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: power on unimplemented")
    }

    pub fn power_domain_off(&self, _id: u32) -> Result<()> {
        Err("rk3588-clk: power off unimplemented")
    }

    pub fn enable_display_power(&self) -> Result<()> {
        for &id in DISPLAY_POWER_DOMAINS {
            self.power_domain_on(id)?;
        }
        Ok(())
    }

    pub fn disable_display_power(&self) -> Result<()> {
        for &id in DISPLAY_POWER_DOMAINS.iter().rev() {
            self.power_domain_off(id)?;
        }
        Ok(())
    }

    pub fn set_dclk_khz(&self, _khz: u32) -> Result<()> {
        Err("rk3588-clk: DCLK set rate unimplemented")
    }
}

pub fn validate_display_fdt(_vop: &AccelNode, _hdmi: &AccelNode) -> Result<()> {
    Err("rk3588-clk: FDT validation unimplemented")
}

pub fn validate_hdptx_phy_node(
    _dt: &port::fdt::DeviceTree<'_>,
    _node: &port::fdt::Node,
) -> Result<()> {
    Err("rk3588-clk: PHY FDT validation unimplemented")
}
