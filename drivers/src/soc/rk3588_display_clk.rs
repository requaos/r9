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

use port::fdt::{DeviceTree, Node};
use port::Result;

use super::rk3588_accel::AccelNode;
use crate::display::edid::Mode;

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
        (**self).write32(off, val);
    }
}

/// Rockchip write-mask-16 encoding: lower 16 bits data, upper 16 mask.
pub const fn hiword_update(val: u32, mask: u32, shift: u32) -> u32 {
    ((val & mask) << shift) | (mask << (shift + 16))
}

// CRU at 0xFD7C0000 (rk3588-base.dtsi cru reg 0x5c000); PMU at 0xFD8D8000
// (rk3588-base.dtsi power-management@fd8d8000 reg 0x400).
pub const CRU_BASE: u64 = 0xFD7C_0000;
pub const CRU_SIZE: usize = 0x5C000;
pub const PMU_BASE: u64 = 0xFD8D_8000;
pub const PMU_SIZE: usize = 0x400;
pub const REF_CLK_HZ: u32 = 24_000_000;

// drivers/clk/rockchip/clk.h RK3588_* register offsets.
pub const fn cru_clksel_con(n: usize) -> usize {
    0x300 + n * 4
}
pub const fn cru_clkgate_con(n: usize) -> usize {
    0x800 + n * 4
}
pub const fn cru_softrst_con(n: usize) -> usize {
    0xA00 + n * 4
}
/// RK3588_PLL_CON(x) == RK2928_PLL_CON(x) == x * 4 (clk.h).
pub const fn cru_pll_con(n: usize) -> usize {
    n * 4
}
pub const MODE_CON0: usize = 0x280;
/// PMU1CRU sub-block inside the 0xFD7C0000 CRU window (0xFD7F0000).
pub const PMU1_CRU_OFFSET: usize = 0x30000;
pub const fn pmu1_cru_softrst_con(n: usize) -> usize {
    PMU1_CRU_OFFSET + 0xA00 + n * 4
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
pub const ACLK_HDCP1: u32 = 518;
pub const HCLK_HDCP1: u32 = 519;
pub const ACLK_HDCP1_PRE: u32 = 716;
pub const HCLK_VO1: u32 = 717;
pub const PCLK_VO1GRF: u32 = 721;
pub const CLK_USB2PHY_HDPTXRXPHY_REF: u32 = 672;

// Reset IDs (include/dt-bindings/reset/rockchip,rk3588-cru.h). The register
// offsets/bits come from drivers/clk/rockchip/rst-rk3588.c.
pub const SRST_H_VOP: u32 = 411;
pub const SRST_A_VOP: u32 = 412;
pub const SRST_D_VOP0: u32 = 413;
pub const SRST_D_VOP1: u32 = 416;
pub const SRST_D_VOP2: u32 = 417;
pub const SRST_D_VOP3: u32 = 418;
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
pub const PD_USB: u32 = 31;

// PMU register offsets (drivers/pmdomain/rockchip/pm-domains.c rk3588_pmu).
pub const PMU_PWR_OFFSET: usize = 0x14C;
pub const PMU_REQ_OFFSET: usize = 0x10C;
pub const PMU_ACK_OFFSET: usize = 0x118;
pub const PMU_IDLE_OFFSET: usize = 0x120;
pub const PMU_MEM_PWR_OFFSET: usize = 0x1A0;
pub const PMU_CHAIN_STATUS_OFFSET: usize = 0x1F0;
pub const PMU_MEM_STATUS_OFFSET: usize = 0x1F8;
pub const PMU_REPAIR_STATUS_OFFSET: usize = 0x290;

const MASK_M: u32 = 0x3FF;
const MASK_P: u32 = 0x3F;
const MASK_S: u32 = 0x7;
const MASK_K: u32 = 0xFFFF;
const PLL_PWRDOWN: u32 = 1 << 13;
const PLL_LOCK: u32 = 1 << 15;
const V0PLL_MODE_SHIFT: u32 = 4; // RK3588_MODE_CON0 mode_shift=4 for V0PLL
const V0PLL_MODE_MASK: u32 = 0x3;
const PLL_MODE_SLOW: u32 = 0;
const PLL_MODE_NORM: u32 = 1;
const V0PLL_MUX: u32 = 2; // gpll=0, cpll=1, v0pll=2, aupll=3
const DCLK_VOP0_SRC_DIV: u32 = 0; // field is div-1; 0 => /1

const TMDS_SCRAMBLER_THRESHOLD_HZ: u64 = 340_000_000;
const TMDS_MAX_CHAR_RATE_HZ: u64 = 600_000_000;
const MAX_TMDS_PIXEL_CLOCK_KHZ: u32 = 600_000;
const MIN_PLL_VCO_HZ: u64 = 2_250_000_000;
const MAX_PLL_VCO_HZ: u64 = 4_500_000_000;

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

/// Map a display clock ID to its CRU gate register/bit. Gates are
/// CLK_GATE_SET_TO_DISABLE with HIWORD_MASK (clk-rk3588.c GFLAGS).
pub const fn display_clock_gate(id: u32) -> Option<ClockGate> {
    let (con, bit) = match id {
        ACLK_TOP_ROOT => (1, 0),                 // clk-rk3588.c CLKGATE_CON(1)
        PCLK_TOP_ROOT => (1, 1),
        ACLK_VOP_ROOT => (52, 0),
        ACLK_VOP_LOW_ROOT => (52, 1),
        HCLK_VOP_ROOT => (52, 2),
        PCLK_VOP_ROOT => (52, 3),
        HCLK_VOP => (52, 8),
        ACLK_VOP => (52, 9),
        DCLK_VOP0_SRC => (52, 10),
        DCLK_VOP0 => (52, 13),
        ACLK_HDCP1_ROOT => (59, 0),
        HCLK_VO1_ROOT => (59, 2),
        HCLK_VO1_S_ROOT => (59, 3),
        PCLK_VO1_ROOT => (59, 4),
        PCLK_VO1_S_ROOT => (59, 5),
        ACLK_HDCP1_PRE => (59, 6),
        HCLK_VO1 => (59, 9),
        PCLK_VO1GRF => (59, 12),
        ACLK_HDCP1 => (60, 5),
        HCLK_HDCP1 => (60, 6),
        PCLK_HDMITX0 => (60, 11),
        CLK_HDMITX0_EARC => (60, 15),
        CLK_HDMITX0_REF => (61, 0),
        PCLK_HDPTX0 => (72, 5),
        CLK_HDMIHDP0 => (73, 12),
        ACLK_VO1USB_TOP_ROOT => (74, 0),
        HCLK_VO1USB_TOP_ROOT => (74, 2),
        // CLK_USB2PHY_HDPTXRXPHY_REF: PMU_CLKGATE_CON(4) bit 7 at PMU1CRU.
        CLK_USB2PHY_HDPTXRXPHY_REF => {
            return Some(ClockGate::new(id, PMU1_CRU_OFFSET + 0x800 + 4 * 4, 7));
        }
        _ => return None,
    };
    Some(ClockGate::new(id, cru_clkgate_con(con), bit))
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

/// Map a display reset ID to its SOFTRST register/bit (rst-rk3588.c).
pub const fn display_reset_line(id: u32) -> Option<ResetLine> {
    let (reg, bit) = match id {
        SRST_H_VOP => (cru_softrst_con(52), 8),
        SRST_A_VOP => (cru_softrst_con(52), 9),
        SRST_D_VOP0 => (cru_softrst_con(52), 13),
        SRST_D_VOP1 => (cru_softrst_con(53), 0),
        SRST_D_VOP2 => (cru_softrst_con(53), 1),
        SRST_D_VOP3 => (cru_softrst_con(53), 2),
        SRST_P_VOPGRF => (cru_softrst_con(53), 3),
        SRST_P_HDMITX0 => (cru_softrst_con(60), 11),
        SRST_HDMITX0_REF => (cru_softrst_con(61), 0),
        SRST_P_HDPTX0 => (cru_softrst_con(72), 5),
        SRST_HDPTX0_ROPLL => (cru_softrst_con(72), 12),
        SRST_HDPTX0_LCPLL => (cru_softrst_con(72), 13),
        SRST_HDPTX0 => (cru_softrst_con(72), 14),
        SRST_HDMIHDP0 => (cru_softrst_con(73), 12),
        SRST_HDPTX0_INIT => (pmu1_cru_softrst_con(3), 11),
        SRST_HDPTX0_CMN => (pmu1_cru_softrst_con(3), 12),
        SRST_HDPTX0_LANE => (pmu1_cru_softrst_con(3), 13),
        _ => return None,
    };
    Some(ResetLine::new(id, reg, bit))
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

/// Map a display power domain ID to the rk3588_pm_domains[] bit layout
/// (drivers/pmdomain/rockchip/pm-domains.c; DOMAIN_RK3588).
pub const fn display_power_domain(id: u32) -> Option<PowerDomain> {
    match id {
        PD_VOP => Some(PowerDomain {
            id,
            name: "vop",
            pwr_offset: 0x4,
            pwr_mask: 1 << 1,
            mem_offset: 0x0,
            mem_status_mask: 1 << 25,
            repair_status_mask: 1 << 16,
            req_offset: 0x0,
            req_mask: (1 << 13) | (1 << 14),
            idle_mask: (1 << 13) | (1 << 14),
            ack_mask: (1 << 13) | (1 << 14),
        }),
        PD_VO0 => Some(PowerDomain {
            id,
            name: "vo0",
            pwr_offset: 0x4,
            pwr_mask: 1 << 2,
            mem_offset: 0x0,
            mem_status_mask: 1 << 26,
            repair_status_mask: 1 << 17,
            req_offset: 0x0,
            req_mask: 1 << 15,
            idle_mask: 1 << 15,
            ack_mask: 1 << 15,
        }),
        PD_VO1 => Some(PowerDomain {
            id,
            name: "vo1",
            pwr_offset: 0x4,
            pwr_mask: 1 << 3,
            mem_offset: 0x0,
            mem_status_mask: 1 << 27,
            repair_status_mask: 1 << 18,
            req_offset: 0x4,
            req_mask: 1 << 0,
            idle_mask: 1 << 16,
            ack_mask: 1 << 16,
        }),
        PD_USB => Some(PowerDomain {
            id,
            name: "usb",
            pwr_offset: 0x4,
            pwr_mask: 1 << 11,
            mem_offset: 0x4,
            mem_status_mask: 1 << 3,
            repair_status_mask: 1 << 25,
            req_offset: 0x4,
            req_mask: 1 << 4,
            idle_mask: 1 << 20,
            ack_mask: 1 << 20,
        }),
        _ => None,
    }
}

pub const VOP_FDT_CLOCKS: &[u32] = &[ACLK_VOP, HCLK_VOP, DCLK_VOP0, PCLK_VOP_ROOT];
pub const VOP_FDT_RESETS: &[u32] = &[SRST_A_VOP, SRST_H_VOP, SRST_D_VOP0];
pub const VOP_FDT_POWER_DOMAINS: &[u32] = &[PD_VOP];
pub const HDMI_FDT_CLOCKS: &[u32] =
    &[PCLK_HDMITX0, CLK_HDMITX0_EARC, CLK_HDMITX0_REF, CLK_HDMIHDP0, HCLK_VO1];
pub const HDMI_FDT_RESETS: &[u32] = &[SRST_HDMITX0_REF, SRST_HDMIHDP0];
pub const HDMI_FDT_POWER_DOMAINS: &[u32] = &[PD_VO1];
pub const DISPLAY_POWER_DOMAINS: &[u32] = &[PD_VOP, PD_VO0, PD_VO1];

/// All gates needed before touching VOP2/HDMI/HDPTX registers, roots first.
pub const DISPLAY_CLOCKS: &[u32] = &[
    ACLK_TOP_ROOT,
    PCLK_TOP_ROOT,
    ACLK_VOP_ROOT,
    ACLK_VOP_LOW_ROOT,
    HCLK_VOP_ROOT,
    PCLK_VOP_ROOT,
    ACLK_VOP,
    HCLK_VOP,
    DCLK_VOP0_SRC,
    DCLK_VOP0,
    ACLK_VO1USB_TOP_ROOT,
    HCLK_VO1USB_TOP_ROOT,
    ACLK_HDCP1_ROOT,
    ACLK_HDCP1_PRE,
    ACLK_HDCP1,
    HCLK_HDCP1,
    HCLK_VO1_ROOT,
    HCLK_VO1_S_ROOT,
    PCLK_VO1_ROOT,
    PCLK_VO1_S_ROOT,
    HCLK_VO1,
    PCLK_VO1GRF,
    PCLK_HDMITX0,
    CLK_HDMITX0_EARC,
    CLK_HDMITX0_REF,
    CLK_HDMIHDP0,
    PCLK_HDPTX0,
    CLK_USB2PHY_HDPTXRXPHY_REF,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PllParams {
    pub m: u16,
    pub p: u8,
    pub s: u8,
    pub k: i16,
}

/// Find exact integer RK3588 PLL parameters for `rate_hz` using the mainline
/// RK3588 formula: Fvco = m * Fin / p in [2250, 4500] MHz, Fout = Fvco >> s.
pub fn rk3588_pll_params(rate_hz: u32) -> Result<PllParams> {
    if rate_hz == 0 {
        return Err("rk3588-clk: zero PLL rate");
    }
    let rate = u64::from(rate_hz);
    for s in 0..=7u8 {
        let Some(vco) = rate.checked_shl(u32::from(s)) else { continue };
        if !(MIN_PLL_VCO_HZ..=MAX_PLL_VCO_HZ).contains(&vco) {
            continue;
        }
        for p in 1..=63u8 {
            let Some(numer) = vco.checked_mul(u64::from(p)) else { continue };
            if numer % u64::from(REF_CLK_HZ) != 0 {
                continue;
            }
            let m = numer / u64::from(REF_CLK_HZ);
            if (20..=1023).contains(&m) {
                return Ok(PllParams { m: m as u16, p, s, k: 0 });
            }
        }
    }
    Err("rk3588-clk: no exact RK3588 PLL setting for rate")
}

/// Reconstruct the PLL output rate from its register fields.
pub fn pll_rate_hz(params: PllParams) -> u64 {
    let fin = i64::from(REF_CLK_HZ);
    let frac = (i64::from(params.k) * fin) / 65536;
    let num = i64::from(params.m) * fin + frac;
    let vco = num / i64::from(params.p.max(1));
    if vco <= 0 { 0 } else { (vco as u64) >> params.s }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TmdsClock {
    pub pixel_clock_hz: u32,
    pub char_rate_hz: u64,
    pub bpc: u8,
    pub scrambler_required: bool,
}

/// Validate a TMDS-only mode (no FRL / 8K) and compute its TMDS character rate.
pub fn validate_tmds_mode(mode: &Mode, bpc: u8) -> Result<TmdsClock> {
    mode.validate()?;
    if mode.interlaced {
        return Err("rk3588-clk: interlaced TMDS mode unsupported");
    }
    if u32::from(mode.hactive) > 4096 || u32::from(mode.vactive) > 2304 {
        return Err("rk3588-clk: mode above 4K TMDS limit (8K/FRL unsupported)");
    }
    if !matches!(bpc, 8 | 10 | 12 | 16) {
        return Err("rk3588-clk: invalid bpc");
    }
    let pixel_clock_hz = mode
        .pixel_clock_khz
        .checked_mul(1000)
        .ok_or("rk3588-clk: pixel clock overflow")?;
    if pixel_clock_hz == 0 || pixel_clock_hz > TMDS_MAX_CHAR_RATE_HZ as u32 {
        return Err("rk3588-clk: pixel clock above 600 MHz TMDS limit (FRL/8K unsupported)");
    }
    let char_rate_hz = u64::from(pixel_clock_hz) * u64::from(bpc) / 8;
    if char_rate_hz == 0 || char_rate_hz > TMDS_MAX_CHAR_RATE_HZ {
        return Err("rk3588-clk: TMDS char rate above 600 MHz (FRL/8K unsupported)");
    }
    Ok(TmdsClock {
        pixel_clock_hz,
        char_rate_hz,
        bpc,
        scrambler_required: char_rate_hz > TMDS_SCRAMBLER_THRESHOLD_HZ,
    })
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

/// RK3588 HDMI TMDS clock plan: DCLK_VOP0 = pixel clock, DCLK core /4 and
/// HDMI IF PCLK /2 / DCLK /4 (rk3588_calc_cru_cfg in rockchip_vop2_reg.c).
pub fn plan_hdmi_tmds(mode: &Mode, bpc: u8) -> Result<DisplayClockPlan> {
    let tmds = validate_tmds_mode(mode, bpc)?;
    let pll = rk3588_pll_params(tmds.pixel_clock_hz)?;
    Ok(DisplayClockPlan {
        tmds,
        dclk_rate_hz: tmds.pixel_clock_hz,
        dclk_core_div_log2: 2, // /4
        dclk_out_div_log2: 0,  // /1
        if_pixclk_div_log2: 1, // /2
        if_dclk_div_log2: 2,   // /4
        pll,
    })
}

/// Driver-facing CRU/PMU controller with bounded polling.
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
        self.poll_limit = poll_limit.max(1);
        self.poll_delay_us = poll_delay_us;
        self
    }

    fn poll_cru(&self, reg: usize, mask: u32, expected: u32, err: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.cru.read32(reg) & mask == expected {
                return Ok(());
            }
            (self.delay)(self.poll_delay_us);
        }
        Err(err)
    }

    fn poll_pmu(&self, reg: usize, mask: u32, expected: u32, err: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.pmu.read32(reg) & mask == expected {
                return Ok(());
            }
            (self.delay)(self.poll_delay_us);
        }
        Err(err)
    }

    pub fn clock_is_enabled(&self, id: u32) -> Result<bool> {
        let gate = display_clock_gate(id)
            .ok_or("rk3588-clk: unsupported display clock id")?;
        Ok(self.cru.read32(gate.reg) & gate.mask() == 0)
    }

    pub fn clock_enable(&self, id: u32) -> Result<()> {
        let gate = display_clock_gate(id)
            .ok_or("rk3588-clk: unsupported display clock id")?;
        let mask = gate.mask();
        if self.cru.read32(gate.reg) & mask == 0 {
            return Ok(());
        }
        self.cru.write32(gate.reg, hiword_update(0, mask, 0));
        self.poll_cru(gate.reg, mask, 0, "rk3588-clk: clock gate enable timeout")
    }

    pub fn clock_disable(&self, id: u32) -> Result<()> {
        let gate = display_clock_gate(id)
            .ok_or("rk3588-clk: unsupported display clock id")?;
        let mask = gate.mask();
        if self.cru.read32(gate.reg) & mask == mask {
            return Ok(());
        }
        self.cru.write32(gate.reg, hiword_update(mask, mask, 0));
        self.poll_cru(gate.reg, mask, mask, "rk3588-clk: clock gate disable timeout")
    }

    /// Enable a group of clocks; on failure roll back only clocks enabled by
    /// this call and return the original error.
    pub fn enable_clocks(&self, ids: &[u32]) -> Result<()> {
        if ids.len() > 64 {
            return Err("rk3588-clk: too many clocks in group");
        }
        let mut newly_enabled = 0u64;
        for (index, &id) in ids.iter().enumerate() {
            match self.clock_is_enabled(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = self.clock_enable(id) {
                        self.rollback_clocks(&ids[..index], newly_enabled);
                        return Err(err);
                    }
                    newly_enabled |= 1u64 << index;
                }
                Err(err) => {
                    self.rollback_clocks(&ids[..index], newly_enabled);
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn rollback_clocks(&self, ids: &[u32], mask: u64) {
        for (index, &id) in ids.iter().enumerate() {
            if mask & (1u64 << index) != 0 {
                let _ = self.clock_disable(id);
            }
        }
    }

    pub fn disable_clocks(&self, ids: &[u32]) -> Result<()> {
        let mut first_err = None;
        for &id in ids.iter().rev() {
            if let Err(err) = self.clock_disable(id)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub fn enable_display_clocks(&self) -> Result<()> {
        self.enable_clocks(DISPLAY_CLOCKS)
    }

    pub fn disable_display_clocks(&self) -> Result<()> {
        self.disable_clocks(DISPLAY_CLOCKS)
    }

    pub fn reset_assert(&self, id: u32) -> Result<()> {
        let line = display_reset_line(id)
            .ok_or("rk3588-clk: unsupported display reset id")?;
        let mask = line.mask();
        self.cru.write32(line.reg, hiword_update(mask, mask, 0));
        self.poll_cru(line.reg, mask, mask, "rk3588-clk: reset assert timeout")
    }

    pub fn reset_deassert(&self, id: u32) -> Result<()> {
        let line = display_reset_line(id)
            .ok_or("rk3588-clk: unsupported display reset id")?;
        let mask = line.mask();
        self.cru.write32(line.reg, hiword_update(0, mask, 0));
        self.poll_cru(line.reg, mask, 0, "rk3588-clk: reset deassert timeout")
    }

    pub fn power_domain_is_on(&self, id: u32) -> Result<bool> {
        let pd = display_power_domain(id)
            .ok_or("rk3588-clk: unsupported display power domain")?;
        Ok(self.pmu.read32(PMU_REPAIR_STATUS_OFFSET) & pd.repair_status_mask != 0)
    }

    fn pmu_is_mem_on(&self, pd: &PowerDomain) -> bool {
        let val = self.pmu.read32(PMU_MEM_STATUS_OFFSET + pd.mem_offset);
        val & pd.mem_status_mask == 0
    }

    fn pmu_mem_reset(&self, pd: &PowerDomain) -> Result<()> {
        self.poll_pmu(
            PMU_CHAIN_STATUS_OFFSET + pd.mem_offset,
            pd.mem_status_mask,
            pd.mem_status_mask,
            "rk3588-clk: power-domain chain status timeout",
        )?;
        (self.delay)(20);
        let mem_pwr_reg = PMU_MEM_PWR_OFFSET + pd.pwr_offset;
        self.pmu
            .write32(mem_pwr_reg, pd.pwr_mask | (pd.pwr_mask << 16));
        self.poll_pmu(
            PMU_MEM_STATUS_OFFSET + pd.mem_offset,
            pd.mem_status_mask,
            pd.mem_status_mask,
            "rk3588-clk: power-domain mem power-off timeout",
        )?;
        self.pmu.write32(mem_pwr_reg, pd.pwr_mask << 16);
        self.poll_pmu(
            PMU_MEM_STATUS_OFFSET + pd.mem_offset,
            pd.mem_status_mask,
            0,
            "rk3588-clk: power-domain mem power-on timeout",
        )?;
        Ok(())
    }

    fn pmu_set_idle_request(&self, pd: &PowerDomain, idle: bool) -> Result<()> {
        let w_mask = pd.req_mask << 16;
        let value = if idle { pd.req_mask | w_mask } else { w_mask };
        self.pmu.write32(PMU_REQ_OFFSET + pd.req_offset, value);
        let ack_target = if idle { pd.ack_mask } else { 0 };
        self.poll_pmu(
            PMU_ACK_OFFSET,
            pd.ack_mask,
            ack_target,
            "rk3588-clk: power-domain idle ack timeout",
        )?;
        let idle_target = if idle { pd.idle_mask } else { 0 };
        self.poll_pmu(
            PMU_IDLE_OFFSET,
            pd.idle_mask,
            idle_target,
            "rk3588-clk: power-domain idle status timeout",
        )
    }

    pub fn power_domain_on(&self, id: u32) -> Result<()> {
        let pd = display_power_domain(id)
            .ok_or("rk3588-clk: unsupported display power domain")?;
        if self.power_domain_is_on(id)? {
            return Ok(());
        }
        if pd.mem_status_mask != 0 && self.pmu_is_mem_on(&pd) {
            self.pmu_mem_reset(&pd)?;
        }
        let pwr_reg = PMU_PWR_OFFSET + pd.pwr_offset;
        self.pmu.write32(pwr_reg, pd.pwr_mask << 16);
        self.poll_pmu(
            PMU_REPAIR_STATUS_OFFSET,
            pd.repair_status_mask,
            pd.repair_status_mask,
            "rk3588-clk: power-domain power-on timeout",
        )?;
        self.pmu_set_idle_request(&pd, false)
    }

    pub fn power_domain_off(&self, id: u32) -> Result<()> {
        let pd = display_power_domain(id)
            .ok_or("rk3588-clk: unsupported display power domain")?;
        if !self.power_domain_is_on(id)? {
            return Ok(());
        }
        self.pmu_set_idle_request(&pd, true)?;
        let pwr_reg = PMU_PWR_OFFSET + pd.pwr_offset;
        self.pmu.write32(pwr_reg, pd.pwr_mask | (pd.pwr_mask << 16));
        self.poll_pmu(
            PMU_REPAIR_STATUS_OFFSET,
            pd.repair_status_mask,
            0,
            "rk3588-clk: power-domain power-off timeout",
        )
    }

    pub fn enable_display_power(&self) -> Result<()> {
        let mut newly_on = 0u32;
        for (index, &id) in DISPLAY_POWER_DOMAINS.iter().enumerate() {
            match self.power_domain_is_on(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = self.power_domain_on(id) {
                        for (rollback_index, &prev) in
                            DISPLAY_POWER_DOMAINS[..index].iter().enumerate()
                        {
                            if newly_on & (1u32 << rollback_index) != 0 {
                                let _ = self.power_domain_off(prev);
                            }
                        }
                        return Err(err);
                    }
                    newly_on |= 1u32 << index;
                }
                Err(err) => {
                    for (rollback_index, &prev) in
                        DISPLAY_POWER_DOMAINS[..index].iter().enumerate()
                    {
                        if newly_on & (1u32 << rollback_index) != 0 {
                            let _ = self.power_domain_off(prev);
                        }
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    pub fn disable_display_power(&self) -> Result<()> {
        let mut first_err = None;
        for &id in DISPLAY_POWER_DOMAINS.iter().rev() {
            if let Err(err) = self.power_domain_off(id)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn program_v0pll(&self, params: PllParams) -> Result<()> {
        let con0 = cru_pll_con(88);
        let con1 = con0 + 4;
        let con2 = con0 + 8;
        let con6 = con0 + 24;
        // clk-pll.c rockchip_rk3588_pll_set_params: switch to slow mode,
        // power down, update m/p/s/k, power up, wait lock, restore NORM.
        self.cru
            .write32(MODE_CON0, hiword_update(PLL_MODE_SLOW, V0PLL_MODE_MASK, V0PLL_MODE_SHIFT));
        self.cru.write32(con1, hiword_update(PLL_PWRDOWN, PLL_PWRDOWN, 0));
        self.cru
            .write32(con0, hiword_update(u32::from(params.m), MASK_M, 0));
        let p_s = u32::from(params.p) | (u32::from(params.s) << 6);
        self.cru
            .write32(con1, hiword_update(p_s, MASK_P | (MASK_S << 6), 0));
        self.cru
            .write32(con2, hiword_update(u32::from(params.k as u16), MASK_K, 0));
        self.cru.write32(con1, hiword_update(0, PLL_PWRDOWN, 0));
        self.poll_cru(con6, PLL_LOCK, PLL_LOCK, "rk3588-clk: V0PLL lock timeout")?;
        self.cru
            .write32(MODE_CON0, hiword_update(PLL_MODE_NORM, V0PLL_MODE_MASK, V0PLL_MODE_SHIFT));
        Ok(())
    }

    /// Program DCLK_VOP0 from PLL_V0PLL for a TMDS pixel clock (kHz).
    pub fn set_dclk_khz(&self, khz: u32) -> Result<()> {
        if khz == 0 || khz > MAX_TMDS_PIXEL_CLOCK_KHZ {
            return Err("rk3588-clk: pixel clock out of TMDS range (FRL/8K unsupported)");
        }
        let rate_hz = khz.checked_mul(1000).ok_or("rk3588-clk: pixel clock overflow")?;
        // Validate/calculate before touching any clock/reset register.
        let params = rk3588_pll_params(rate_hz)?;

        self.clock_disable(DCLK_VOP0)?;
        self.clock_enable(DCLK_VOP0_SRC)?;
        // DCLK_VOP0_SRC: mux gpll_cpll_v0pll_aupll_p = 2 (v0pll), div /1.
        let clksel111 = cru_clksel_con(111);
        self.cru
            .write32(clksel111, hiword_update(V0PLL_MUX, 0x3, 7));
        self.cru
            .write32(clksel111, hiword_update(DCLK_VOP0_SRC_DIV, 0x7F, 0));
        // DCLK_VOP0: mux dclk_vop0_p = 0 (dclk_vop0_src).
        let clksel112 = cru_clksel_con(112);
        self.cru.write32(clksel112, hiword_update(0, 0x3, 7));
        self.program_v0pll(params)?;
        self.clock_enable(DCLK_VOP0)
    }

    /// Switch DCLK_VOP0 to the HDMI HDPTX PHY pixel clock
    /// (`clk_hdmiphy_pixel0`, mux index 1) so VOP2 and the HDMI PHY share
    /// one PLL, as Linux's `clk_set_parent(vp->dclk, pll_hdmiphy0)` does.
    pub fn set_dclk_from_hdmiphy(&self) -> Result<()> {
        self.clock_disable(DCLK_VOP0)?;
        let clksel112 = cru_clksel_con(112);
        self.cru.write32(clksel112, hiword_update(1, 0x3, 7));
        self.clock_enable(DCLK_VOP0)
    }
}

fn node_status_disabled(dt: &DeviceTree<'_>, node: &Node) -> bool {
    let Some(prop) = dt.property(node, "status") else {
        return false;
    };
    let Some(bytes) = dt.property_value_bytes(&prop) else {
        return false;
    };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end])
        .map(|status| status.eq_ignore_ascii_case("disabled"))
        .unwrap_or(false)
}

fn validate_fdt_accel_node(
    node: &AccelNode,
    kind: &'static str,
    required_clocks: &[u32],
    required_resets: &[u32],
    required_power_domains: &[u32],
) -> Result<()> {
    if node.is_disabled() {
        return Err(match kind {
            "vop2" => "rk3588-clk: vop2 FDT node disabled",
            _ => "rk3588-clk: hdmi FDT node disabled",
        });
    }
    let Some(reg) = node.regs.first() else {
        return Err(match kind {
            "vop2" => "rk3588-clk: vop2 FDT node has no reg",
            _ => "rk3588-clk: hdmi FDT node has no reg",
        });
    };
    if reg.addr == 0 || reg.len.unwrap_or(0) == 0 {
        return Err(match kind {
            "vop2" => "rk3588-clk: vop2 FDT reg malformed",
            _ => "rk3588-clk: hdmi FDT reg malformed",
        });
    }
    if node.clocks.is_empty() {
        return Err(match kind {
            "vop2" => "rk3588-clk: vop2 FDT has no clocks",
            _ => "rk3588-clk: hdmi FDT has no clocks",
        });
    }
    if node.clocks.iter().any(|r| r.controller_path.is_none()) {
        return Err("rk3588-clk: unresolved FDT clock reference");
    }
    for &id in required_clocks {
        if !node.clocks.iter().any(|r| {
            r.controller_path.is_some() && r.cells.len() == 1 && r.cells[0] == id
        }) {
            return Err(match kind {
                "vop2" => "rk3588-clk: vop2 FDT missing required clock",
                _ => "rk3588-clk: hdmi FDT missing required clock",
            });
        }
    }
    if node.resets.is_empty()
        || node
            .resets
            .iter()
            .any(|r| r.controller_path.is_none() || r.cells.len() != 1)
    {
        return Err("rk3588-clk: malformed FDT reset resources");
    }
    for &id in required_resets {
        if !node.resets.iter().any(|r| r.cells.len() == 1 && r.cells[0] == id) {
            return Err(match kind {
                "vop2" => "rk3588-clk: vop2 FDT missing required reset",
                _ => "rk3588-clk: hdmi FDT missing required reset",
            });
        }
    }
    if node.power_domains.is_empty()
        || node
            .power_domains
            .iter()
            .any(|r| r.controller_path.is_none() || r.cells.len() != 1)
    {
        return Err("rk3588-clk: malformed FDT power-domain resources");
    }
    for &pd in required_power_domains {
        if !node
            .power_domains
            .iter()
            .any(|r| r.cells.len() == 1 && r.cells[0] == pd)
        {
            return Err(match kind {
                "vop2" => "rk3588-clk: vop2 FDT missing required power domain",
                _ => "rk3588-clk: hdmi FDT missing required power domain",
            });
        }
    }
    Ok(())
}

/// Validate VOP2 and HDMI0 FDT resources before mapping MMIO or touching
/// clocks/power. Fails closed on disabled nodes or missing/malformed refs.
pub fn validate_display_fdt(vop: &AccelNode, hdmi: &AccelNode) -> Result<()> {
    validate_fdt_accel_node(vop, "vop2", VOP_FDT_CLOCKS, VOP_FDT_RESETS, VOP_FDT_POWER_DOMAINS)?;
    validate_fdt_accel_node(hdmi, "hdmi", HDMI_FDT_CLOCKS, HDMI_FDT_RESETS, HDMI_FDT_POWER_DOMAINS)
}

/// Validate the HDPTX PHY node's reg/clock/reset resources and status.
pub fn validate_hdptx_phy_node(dt: &DeviceTree<'_>, node: &Node) -> Result<()> {
    if node_status_disabled(dt, node) {
        return Err("rk3588-clk: hdptx phy FDT node disabled");
    }
    let Some(reg) = dt.property_reg_iter(*node).next() else {
        return Err("rk3588-clk: hdptx phy FDT node has no reg");
    };
    if reg.addr == 0 || reg.len.unwrap_or(0) == 0 {
        return Err("rk3588-clk: hdptx phy FDT reg malformed");
    }
    for prop_name in ["clocks", "resets"] {
        let Some(prop) = dt.property(node, prop_name) else {
            return Err("rk3588-clk: hdptx phy FDT missing clocks/resets");
        };
        let Some(bytes) = dt.property_value_bytes(&prop) else {
            return Err("rk3588-clk: hdptx phy FDT malformed clocks/resets");
        };
        if bytes.len() < 8 || bytes.len() % 4 != 0 {
            return Err("rk3588-clk: hdptx phy FDT malformed clocks/resets");
        }
    }
    Ok(())
}
