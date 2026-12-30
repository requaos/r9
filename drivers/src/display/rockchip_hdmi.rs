//! Rockchip RK3588 native HDMI: Synopsys DW HDMI QP transmitter + Samsung
//! HDPTX PHY portable core.
//!
//! Derived from mainline Linux:
//! - `drivers/gpu/drm/bridge/synopsys/dw-hdmi-qp.h` / `dw-hdmi-qp.c`
//!   (QP register map, I2CM DDC, AVI InfoFrame, LINK_CONFIG, scrambling)
//! - `drivers/gpu/drm/rockchip/dw_hdmi_qp-rockchip.c` (RK3588 GRF glue, HPD)
//! - `drivers/phy/rockchip/phy-rockchip-samsung-hdptx.c` (HDPTX PHY TMDS
//!   ROPLL tables, init sequences, reset and lock-polling timeouts)
//!
//! TMDS only: 8K/FRL is rejected, and rates above 340 MHz enable TMDS
//! scrambling as required by HDMI 2.0. All hardware access is through the
//! safe `HdmiMmio` / `HdptxPlatform` traits.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use port::Result;

use super::edid::{self, Edid, Mode};

pub const HOTPLUG_DEBOUNCE_MS: u32 = 150;
pub const HOTPLUG_DEBOUNCE_NS: u64 = 150_000_000;
pub const HDMI20_MAX_TMDS_CHAR_RATE: u64 = 600_000_000;
pub const HDMI14_MAX_TMDS_CHAR_RATE: u64 = 340_000_000;
pub const DDC_I2C_ADDR: u8 = 0x50;
pub const DDC_SEGMENT_ADDR: u8 = 0x30;
pub const DDC_MAX_BLOCKS: u8 = 4;
pub const I2C_POLL_LIMIT: usize = 50_000;
pub const PLL_POLL_LIMIT: usize = 20;
pub const LANE_POLL_LIMIT: usize = 50;

// DW HDMI QP register offsets (dw-hdmi-qp.h).
const TIMER_BASE_CONFIG0: usize = 0x80;
const I2CM_FM_SCL_CONFIG0: usize = 0xe4;
const I2CM_CONTROL0: usize = 0xec;
const I2CM_STATUS0: usize = 0xf0;
const I2CM_INTERFACE_CONTROL0: usize = 0xf4;
const I2CM_INTERFACE_CONTROL1: usize = 0xf8;
const I2CM_INTERFACE_RDDATA_0_3: usize = 0x10c;
const GLOBAL_SWDISABLE: usize = 0x44;
const AVP_DATAPATH_VIDEO_SWDISABLE: u32 = 1 << 6;
const HDCP2LOGIC_CONFIG0: usize = 0x8e0;
const SCRAMB_CONFIG0: usize = 0x960;
const LINK_CONFIG0: usize = 0x968;
const PKTSCHED_PKT_CONFIG1: usize = 0xa9c;
const PKTSCHED_PKT_EN: usize = 0xaa8;
const PKT_AVI_CONTENTS0: usize = 0xbe0;
const MAINUNIT_0_INT_MASK_N: usize = 0x3014;
const MAINUNIT_1_INT_STATUS: usize = 0x3020;
const MAINUNIT_1_INT_MASK_N: usize = 0x3024;
const MAINUNIT_1_INT_CLEAR: usize = 0x3028;

const I2CM_ADDR: u32 = 0xff000;
const I2CM_SLVADDR: u32 = 0xfe0;
const I2CM_WR_MASK: u32 = 0x1e;
const I2CM_EXT_READ: u32 = 1 << 4;
const I2CM_FM_READ: u32 = 1 << 2;
const I2CM_FM_EN: u32 = 1 << 0;
const I2CM_SEG_PTR: u32 = 0x7f80;
const I2CM_SEG_ADDR: u32 = 0x7f;

const I2CM_OP_DONE_IRQ: u32 = 1 << 0;
const I2CM_READ_REQUEST_IRQ: u32 = 1 << 1;
const I2CM_NACK_RCVD_IRQ: u32 = 1 << 2;
const I2CM_OP_DONE_MASK_N: u32 = 1 << 0;
const I2CM_NACK_RCVD_MASK_N: u32 = 1 << 2;
const I2CM_OP_DONE_CLEAR: u32 = 1 << 0;
const I2CM_NACK_RCVD_CLEAR: u32 = 1 << 2;

const HDCP2_BYPASS: u32 = 1 << 0;
const OPMODE_FRL: u32 = 1 << 0;
const OPMODE_DVI: u32 = 1 << 4;
const PKTSCHED_AVI_FIELDRATE: u32 = 1 << 12;
const PKTSCHED_AVI_TX_EN: u32 = 1 << 13;
const PKTSCHED_GCP_TX_EN: u32 = 1 << 3;

// RK3588 HDMI glue GRFs (dw_hdmi_qp-rockchip.c + rk3588-base.dtsi).
const SYS_GRF_SOC_CON2: usize = 0x0308;
const SYS_GRF_SOC_CON7: usize = 0x031c;
const SYS_GRF_SOC_STATUS1: usize = 0x0384;
const VO1_GRF_CON3: usize = 0x000c;
const VO1_GRF_CON4: usize = 0x0010;
const VO1_GRF_CON6: usize = 0x0018;
const VO1_GRF_CON7: usize = 0x001c;
const VO1_GRF_CON9: usize = 0x0024;
const VO1_SCLIN_MASK: u32 = 1 << 9;
const VO1_SDAIN_MASK: u32 = 1 << 10;
const VO1_MODE_MASK: u32 = 1 << 11;
const VO1_I2S_SEL_MASK: u32 = 1 << 13;
const SYS_HPD_HDMI0_IO_EN: u32 = 1 << 12;
const SYS_HPD_HDMI1_IO_EN: u32 = 1 << 13;
const SYS_HDMI0_HPD_INT_CLR: u32 = 1 << 12;
const SYS_HDMI0_HPD_INT_MSK: u32 = 1 << 13;
const SYS_HDMI1_HPD_INT_CLR: u32 = 1 << 14;
const SYS_HDMI1_HPD_INT_MSK: u32 = 1 << 15;
const SYS_HDMI0_LEVEL_INT: u32 = 1 << 16;
const SYS_HDMI0_OHPD_INT: u32 = 1 << 17;
const SYS_HDMI1_LEVEL_INT: u32 = 1 << 24;
const SYS_HDMI1_OHPD_INT: u32 = 1 << 25;
const VO1_HDMI0_GRANT_SEL: u32 = 1 << 10;
const VO1_HDMI1_GRANT_SEL: u32 = 1 << 12;

// HDPTX PHY GRF (hdptxphy0_grf) and PHY register space.
const GRF_HDPTX_CON0: usize = 0x00;
const GRF_HDPTX_STATUS: usize = 0x80;
const LC_REF_CLK_SEL_MASK: u32 = 1 << 11;
const HDPTX_MODE_SEL_MASK: u32 = 1 << 0;
const HDPTX_I_PLL_EN_MASK: u32 = 1 << 7;
const HDPTX_I_BIAS_EN_MASK: u32 = 1 << 6;
const HDPTX_I_BGR_EN_MASK: u32 = 1 << 5;
const HDPTX_O_PLL_LOCK_DONE: u32 = 1 << 3;
const HDPTX_O_PHY_CLK_RDY: u32 = 1 << 2;
const HDPTX_O_PHY_RDY: u32 = 1 << 1;

pub const fn hdptx_reg(reg: usize) -> usize {
    reg * 4
}

pub trait HdmiMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: HdmiMmio + ?Sized> HdmiMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

/// Rockchip GRF write-mask-16 encoding: lower 16 bits data, upper 16 enable.
fn wm16(mask: u32, val: u32) -> u32 {
    (val & mask & 0xffff) | ((mask & 0xffff) << 16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdptxReset {
    Apb,
    Init,
    Cmn,
    Lane,
}

pub trait HdptxPlatform {
    fn reset_assert(&mut self, reset: HdptxReset) -> Result<()>;
    fn reset_deassert(&mut self, reset: HdptxReset) -> Result<()>;
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoplConfig {
    pub pms_mdiv: u8,
    pub pms_mdiv_afc: u8,
    pub pms_pdiv: u8,
    pub pms_refdiv: u8,
    pub pms_sdiv: u8,
    pub sdm_en: u8,
    pub sdm_deno: u8,
    pub sdm_num_sign: u8,
    pub sdm_num: u8,
    pub sdc_n: u8,
    pub sdc_num: u8,
    pub sdc_deno: u8,
}

const ROPLL_TABLE: &[(u64, RoplConfig)] = &[
    (
        594_000_000,
        RoplConfig {
            pms_mdiv: 124,
            pms_mdiv_afc: 124,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 0,
            sdm_en: 1,
            sdm_deno: 62,
            sdm_num_sign: 1,
            sdm_num: 16,
            sdc_n: 5,
            sdc_num: 0,
            sdc_deno: 1,
        },
    ),
    (
        297_000_000,
        RoplConfig {
            pms_mdiv: 124,
            pms_mdiv_afc: 124,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 1,
            sdm_en: 1,
            sdm_deno: 62,
            sdm_num_sign: 1,
            sdm_num: 16,
            sdc_n: 5,
            sdc_num: 0,
            sdc_deno: 1,
        },
    ),
    (
        148_500_000,
        RoplConfig {
            pms_mdiv: 123,
            pms_mdiv_afc: 123,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 3,
            sdm_en: 1,
            sdm_deno: 4,
            sdm_num_sign: 0,
            sdm_num: 3,
            sdc_n: 5,
            sdc_num: 5,
            sdc_deno: 16,
        },
    ),
    (
        74_250_000,
        RoplConfig {
            pms_mdiv: 124,
            pms_mdiv_afc: 124,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 7,
            sdm_en: 1,
            sdm_deno: 62,
            sdm_num_sign: 1,
            sdm_num: 16,
            sdc_n: 5,
            sdc_num: 0,
            sdc_deno: 1,
        },
    ),
];

fn rational_best_approximation(
    given_numerator: u64,
    given_denominator: u64,
    max_numerator: u64,
    max_denominator: u64,
) -> (u64, u64) {
    let (mut n, mut d) = (given_numerator, given_denominator);
    let (mut n0, mut d0, mut n1, mut d1) = (0u64, 1u64, 1u64, 0u64);
    loop {
        if d == 0 {
            break;
        }
        let dp = d;
        let a = n / d;
        d = n % d;
        n = dp;
        let n2 = n0.saturating_add(a.saturating_mul(n1));
        let d2 = d0.saturating_add(a.saturating_mul(d1));
        if n2 > max_numerator || d2 > max_denominator {
            let mut t = u64::MAX;
            if let Some(limit) = max_denominator.saturating_sub(d0).checked_div(d1) {
                t = limit;
            }
            if let Some(limit) = max_numerator.saturating_sub(n0).checked_div(n1) {
                t = t.min(limit);
            }
            if d1 == 0
                || t.saturating_mul(2) > a
                || (t.saturating_mul(2) == a && d0.saturating_mul(dp) > d1.saturating_mul(d))
            {
                n1 = n0.saturating_add(t.saturating_mul(n1));
                d1 = d0.saturating_add(t.saturating_mul(d1));
            }
            break;
        }
        n0 = n1;
        n1 = n2;
        d0 = d1;
        d1 = d2;
    }
    (n1, d1)
}

fn ropll_calc(rate_hz: u64) -> Option<RoplConfig> {
    let fout = rate_hz / 200;
    if fout > 0x0fff_ffff {
        return None;
    }
    let fref = 24_000u64;
    let n = 8u64;
    for sdiv in (1..=16u64).rev() {
        if sdiv % 2 != 0 && sdiv != 1 {
            continue;
        }
        let fvco = fout.checked_mul(sdiv)?;
        if !(2_000_000..=4_000_000).contains(&fvco) {
            continue;
        }
        let mdiv = fvco.div_ceil(fref);
        if !(20..=255).contains(&mdiv) {
            continue;
        }
        let mut k = 0u64;
        let mut lc = 0u64;
        let mut k_sub = 0u64;
        let mut lc_sub = 0u64;
        if fref * mdiv != fvco {
            let mut sdc = 264_000u64;
            while sdc <= 750_000 {
                if sdc * n > fref * mdiv {
                    break;
                }
                sdc += fref;
            }
            if sdc > 750_000 {
                continue;
            }
            let (kk, ll) =
                rational_best_approximation(fref * mdiv - fvco, sdc / 16, 127, 255);
            let (ks, ls) =
                rational_best_approximation(sdc * n - fref * mdiv, sdc, 127, 255);
            k = kk;
            lc = ll;
            k_sub = ks;
            lc_sub = ls;
        }
        let sdm_en = u8::from(k > 0);
        return Some(RoplConfig {
            pms_mdiv: mdiv as u8,
            pms_mdiv_afc: mdiv as u8,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: (sdiv - 1) as u8,
            sdm_en,
            sdm_deno: if sdm_en != 0 { lc as u8 } else { 0 },
            sdm_num_sign: if sdm_en != 0 { 1 } else { 0 },
            sdm_num: k as u8,
            sdc_n: if sdm_en != 0 { (n - 3) as u8 } else { 0 },
            sdc_num: k_sub as u8,
            sdc_deno: lc_sub as u8,
        });
    }
    None
}

pub fn tmds_ropll_config(rate_hz: u64) -> Result<RoplConfig> {
    if rate_hz == 0 || rate_hz > HDMI20_MAX_TMDS_CHAR_RATE {
        return Err("hdptx: TMDS rate above 600 MHz (FRL/8K unsupported)");
    }
    if let Some((_, cfg)) = ROPLL_TABLE.iter().find(|(rate, _)| *rate == rate_hz) {
        return Ok(*cfg);
    }
    ropll_calc(rate_hz).ok_or("hdptx: no ROPLL configuration for rate")
}

// Mainline rk_hdptx_common_cmn_init_seq.
const COMMON_CMN_INIT: &[(usize, u32)] = &[
    (0x0009, 0x0c), (0x000a, 0x83), (0x000b, 0x06), (0x000c, 0x20),
    (0x000d, 0xb8), (0x000e, 0x0f), (0x000f, 0x0f), (0x0010, 0x04),
    (0x0012, 0x26), (0x0013, 0x22), (0x0014, 0x24), (0x0015, 0x77),
    (0x0016, 0x08), (0x0018, 0x04), (0x0019, 0x48), (0x001a, 0x01),
    (0x001b, 0x00), (0x001c, 0x01), (0x001d, 0x64), (0x001f, 0x00),
    (0x0029, 0x01), (0x0035, 0x00), (0x0038, 0x00), (0x0039, 0x00),
    (0x003a, 0x00), (0x003b, 0x00), (0x003c, 0x80), (0x003e, 0x0c),
    (0x003f, 0x83), (0x0040, 0x06), (0x0041, 0x20), (0x0043, 0x00),
    (0x0044, 0x46), (0x0045, 0x24), (0x0047, 0x00), (0x0049, 0xfa),
    (0x004a, 0x08), (0x004b, 0x00), (0x004c, 0x01), (0x004d, 0x64),
    (0x004f, 0x00), (0x0050, 0x00), (0x005f, 0x01), (0x0075, 0x20),
    (0x0076, 0x30), (0x0077, 0x08), (0x0078, 0x0c), (0x0079, 0x00),
    (0x007b, 0x00), (0x007c, 0x00), (0x007d, 0x00), (0x007e, 0x00),
    (0x007f, 0x00), (0x0080, 0x00), (0x0082, 0x04), (0x0083, 0x24),
    (0x0084, 0x20), (0x0085, 0x03), (0x008a, 0x55), (0x008b, 0x25),
    (0x008c, 0x2c), (0x008d, 0x22), (0x008e, 0x14), (0x008f, 0x20),
    (0x0090, 0x00), (0x0091, 0x00), (0x0092, 0x00), (0x0093, 0x00),
    (0x009a, 0x11),
];

// Mainline rk_hdptx_tmds_cmn_init_seq.
const TMDS_CMN_INIT: &[(usize, u32)] = &[
    (0x0008, 0x00), (0x0011, 0x01), (0x0017, 0x20), (0x001e, 0x14),
    (0x0020, 0x00), (0x0021, 0x00), (0x0022, 0x11), (0x0023, 0x00),
    (0x0024, 0x00), (0x0025, 0x53), (0x0026, 0x00), (0x0027, 0x00),
    (0x0028, 0x01), (0x002a, 0x00), (0x002b, 0x00), (0x002c, 0x00),
    (0x002d, 0x00), (0x002e, 0x04), (0x002f, 0x00), (0x0030, 0x20),
    (0x0031, 0x30), (0x0032, 0x0b), (0x0033, 0x23), (0x0034, 0x00),
    (0x003d, 0x40), (0x0042, 0x78), (0x0046, 0xdd), (0x0048, 0x11),
    (0x004e, 0x34), (0x005c, 0x25), (0x005d, 0x0c), (0x005e, 0x4f),
    (0x006b, 0x04), (0x0073, 0x30), (0x0074, 0x04), (0x0081, 0x01),
    (0x0086, 0x01), (0x0087, 0x04), (0x0089, 0x00), (0x0095, 0x00),
    (0x0097, 0x02), (0x0099, 0x04), (0x009b, 0x00),
];

const COMMON_SB_INIT: &[(usize, u32)] = &[
    (0x0114, 0x00),
    (0x0115, 0x00),
    (0x0116, 0x00),
    (0x0117, 0x00),
];

const TMDS_LNTOP_HIGHBR: &[(usize, u32)] = &[
    (0x0201, 0x00),
    (0x0202, 0x00),
    (0x0203, 0x0f),
    (0x0204, 0xff),
    (0x0205, 0xff),
];

const TMDS_LNTOP_LOWBR: &[(usize, u32)] = &[
    (0x0201, 0x07),
    (0x0202, 0xc1),
    (0x0203, 0xf0),
    (0x0204, 0x7c),
    (0x0205, 0x1f),
];

const COMMON_LANE_INIT: &[(usize, u32)] = &[
    (0x0003, 0x0c), (0x0007, 0x20), (0x000a, 0x17), (0x000b, 0x77),
    (0x000c, 0x77), (0x000d, 0x77), (0x000e, 0x38), (0x0010, 0x03),
    (0x0011, 0x0f), (0x0016, 0x02), (0x001b, 0x01), (0x001f, 0x15),
    (0x0020, 0xa0),
];

const TMDS_LANE_INIT: &[(usize, u32)] = &[
    (0x0012, 0x00),
    (0x0003, 0x2f),
    (0x0005, 0x03),
    (0x0006, 0x1c),
];

pub struct HdptxPhy<M: HdmiMmio, G: HdmiMmio, R: HdptxPlatform> {
    mmio: M,
    grf: G,
    platform: R,
}

impl<M: HdmiMmio, G: HdmiMmio, R: HdptxPlatform> HdptxPhy<M, G, R> {
    pub fn new(mmio: M, grf: G, platform: R) -> Self {
        Self { mmio, grf, platform }
    }

    pub fn status(&self) -> u32 {
        self.grf.read32(GRF_HDPTX_STATUS)
    }

    pub fn clock_ready(&self) -> bool {
        self.status() & HDPTX_O_PHY_CLK_RDY != 0
    }

    pub fn link_locked(&self) -> bool {
        let required = HDPTX_O_PHY_RDY | HDPTX_O_PLL_LOCK_DONE;
        self.status() & required == required
    }

    /// ROPLL CMN registers for bring-up diagnostics.
    pub fn debug_pll(&self) -> [u32; 12] {
        let regs = [
            0x0051usize, 0x0055, 0x0059, 0x005a, 0x005e, 0x0060, 0x0064, 0x0065,
            0x0069, 0x006c, 0x0070, 0x0086,
        ];
        let mut out = [0u32; 12];
        for (slot, &reg) in out.iter_mut().zip(regs.iter()) {
            *slot = self.mmio.read32(hdptx_reg(reg));
        }
        out
    }

    /// GRF CON0/STATUS and key PHY registers for bring-up diagnostics.
    pub fn debug_regs(&self) -> [u32; 8] {
        [
            self.grf.read32(GRF_HDPTX_CON0),
            self.grf.read32(GRF_HDPTX_STATUS),
            self.mmio.read32(hdptx_reg(0x0200)),
            self.mmio.read32(hdptx_reg(0x0206)),
            self.mmio.read32(hdptx_reg(0x0207)),
            self.mmio.read32(hdptx_reg(0x0300)),
            self.mmio.read32(hdptx_reg(0x0303)),
            self.mmio.read32(hdptx_reg(0x031e)),
        ]
    }

    fn write_reg(&self, reg: usize, val: u32) {
        self.mmio.write32(hdptx_reg(reg), val);
    }

    fn mod_reg(&self, reg: usize, mask: u32, val: u32) {
        let off = hdptx_reg(reg);
        let cur = self.mmio.read32(off);
        self.mmio.write32(off, (cur & !mask) | (val & mask));
    }

    fn write_seq(&self, seq: &[(usize, u32)]) {
        for &(reg, val) in seq {
            self.write_reg(reg, val);
        }
    }

    fn write_grf(&self, mask: u32, val: u32) {
        self.grf.write32(GRF_HDPTX_CON0, wm16(mask, val));
    }

    fn poll_grf(&mut self, mask: u32, polls: usize, delay_us: u32, err: &'static str) -> Result<()> {
        for _ in 0..polls {
            if self.grf.read32(GRF_HDPTX_STATUS) & mask == mask {
                return Ok(());
            }
            self.platform.delay_us(delay_us);
        }
        Err(err)
    }

    fn pre_power_up(&mut self) -> Result<()> {
        self.platform.reset_assert(HdptxReset::Apb)?;
        self.platform.delay_us(20);
        self.platform.reset_deassert(HdptxReset::Apb)?;
        self.platform.reset_assert(HdptxReset::Lane)?;
        self.platform.reset_assert(HdptxReset::Cmn)?;
        self.platform.reset_assert(HdptxReset::Init)?;
        self.write_grf(
            HDPTX_I_PLL_EN_MASK | HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK,
            0,
        );
        Ok(())
    }

    fn post_enable_pll(&mut self) -> Result<()> {
        self.write_grf(HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK,
                       HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK);
        self.platform.delay_us(10);
        self.platform.reset_deassert(HdptxReset::Init)?;
        self.platform.delay_us(10);
        self.write_grf(HDPTX_I_PLL_EN_MASK, HDPTX_I_PLL_EN_MASK);
        self.platform.delay_us(10);
        self.platform.reset_deassert(HdptxReset::Cmn)?;
        self.poll_grf(
            HDPTX_O_PHY_CLK_RDY,
            PLL_POLL_LIMIT,
            20,
            "hdptx: PHY clock ready timeout",
        )
    }

    fn post_enable_lane(&mut self) -> Result<()> {
        self.platform.reset_deassert(HdptxReset::Lane)?;
        self.write_grf(HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK,
                       HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK);
        self.write_reg(0x0207, 0x0f);
        self.poll_grf(
            HDPTX_O_PHY_RDY | HDPTX_O_PLL_LOCK_DONE,
            LANE_POLL_LIMIT,
            100,
            "hdptx: PHY lane lock timeout",
        )
    }

    fn tmds_mode_config(&mut self, rate_hz: u64) -> Result<()> {
        // HDMI (TMDS) mode: HDPTX_MODE_SEL = 0.
        self.write_grf(HDPTX_MODE_SEL_MASK, 0);
        self.write_seq(COMMON_SB_INIT);
        self.write_reg(0x0200, 0x06);
        if rate_hz > HDMI14_MAX_TMDS_CHAR_RATE {
            self.write_seq(TMDS_LNTOP_HIGHBR);
        } else {
            self.write_seq(TMDS_LNTOP_LOWBR);
        }
        self.write_reg(0x0206, 0x07);
        for lane_base in [0x0300usize, 0x0400, 0x0500, 0x0600] {
            for &(off, val) in COMMON_LANE_INIT {
                self.write_reg(lane_base + off, val);
            }
        }
        for lane_base in [0x0300usize, 0x0400, 0x0500, 0x0600] {
            for &(off, val) in TMDS_LANE_INIT {
                self.write_reg(lane_base + off, val);
            }
            let skew = if lane_base == 0x0600 { 0x0a } else { 0x02 };
            self.write_reg(lane_base + 0x001e, skew);
        }
        self.post_enable_lane()
    }

    fn ropll_cmn_config(&mut self, cfg: &RoplConfig, bpc: u8, rate_hz: u64) -> Result<()> {
        self.pre_power_up()?;
        self.grf.write32(GRF_HDPTX_CON0, wm16(LC_REF_CLK_SEL_MASK, 0));
        self.write_seq(COMMON_CMN_INIT);
        self.write_seq(TMDS_CMN_INIT);

        self.write_reg(0x0051, u32::from(cfg.pms_mdiv));
        self.write_reg(0x0055, u32::from(cfg.pms_mdiv_afc));
        self.write_reg(
            0x0059,
            (u32::from(cfg.pms_pdiv & 0x07) << 4) | u32::from(cfg.pms_refdiv & 0x0f),
        );
        self.write_reg(0x005a, u32::from(cfg.pms_sdiv & 0x0f) << 4);
        self.mod_reg(0x005e, 1 << 6, if cfg.sdm_en != 0 { 1 << 6 } else { 0 });
        if cfg.sdm_en == 0 {
            self.mod_reg(0x005e, 0x0f, 0);
        }
        self.mod_reg(0x0064, 1 << 3, if cfg.sdm_num_sign != 0 { 1 << 3 } else { 0 });
        self.write_reg(0x0060, u32::from(cfg.sdm_deno));
        self.write_reg(0x0065, u32::from(cfg.sdm_num));
        self.mod_reg(0x0069, 0x07, u32::from(cfg.sdc_n & 0x07));
        self.write_reg(0x006c, u32::from(cfg.sdc_num & 0x3f));
        self.write_reg(0x0070, u32::from(cfg.sdc_deno & 0x3f));
        self.mod_reg(0x0086, 0xf0, u32::from(cfg.pms_sdiv & 0x0f) << 4);
        self.mod_reg(0x0086, 0x0e, (u32::from(bpc.saturating_sub(8)) >> 1) << 1);
        self.mod_reg(0x0086, 0x01, 0x01);

        self.post_enable_pll()?;
        self.tmds_mode_config(rate_hz)
    }

    pub fn enable_tmds(&mut self, tmds_char_rate_hz: u64, bpc: u8) -> Result<()> {
        if !matches!(bpc, 8 | 10 | 12 | 16) {
            return Err("hdptx: invalid bpc");
        }
        let cfg = tmds_ropll_config(tmds_char_rate_hz)?;
        if let Err(e) = self.ropll_cmn_config(&cfg, bpc, tmds_char_rate_hz) {
            let _ = self.disable();
            return Err(e);
        }
        Ok(())
    }

    pub fn disable(&mut self) -> Result<()> {
        self.platform.reset_assert(HdptxReset::Apb)?;
        self.platform.delay_us(20);
        self.platform.reset_deassert(HdptxReset::Apb)?;
        self.write_reg(0x0207, 0x00);
        self.write_reg(0x0300, 0x82);
        self.write_reg(0x010f, 0xc1);
        self.write_reg(0x0110, 0x01);
        for reg in [0x0301usize, 0x0401, 0x0501, 0x0601] {
            self.write_reg(reg, 0x80);
        }
        self.platform.reset_assert(HdptxReset::Lane)?;
        self.platform.reset_assert(HdptxReset::Cmn)?;
        self.platform.reset_assert(HdptxReset::Init)?;
        self.write_grf(
            HDPTX_I_PLL_EN_MASK | HDPTX_I_BIAS_EN_MASK | HDPTX_I_BGR_EN_MASK,
            0,
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpdDebouncer {
    debounce_ns: u64,
    stable: bool,
    candidate: bool,
    candidate_since_ns: u64,
}

impl HpdDebouncer {
    pub const fn new(debounce_ns: u64) -> Self {
        Self {
            debounce_ns,
            stable: false,
            candidate: false,
            candidate_since_ns: 0,
        }
    }

    pub fn reset(&mut self, state: bool, now_ns: u64) {
        self.stable = state;
        self.candidate = state;
        self.candidate_since_ns = now_ns;
    }

    pub fn update(&mut self, raw: bool, now_ns: u64) -> Option<bool> {
        if raw != self.candidate {
            self.candidate = raw;
            self.candidate_since_ns = now_ns;
        }
        if self.candidate != self.stable
            && now_ns.saturating_sub(self.candidate_since_ns) >= self.debounce_ns
        {
            self.stable = self.candidate;
            return Some(self.stable);
        }
        None
    }

    pub const fn stable(&self) -> bool {
        self.stable
    }

    pub const fn candidate(&self) -> bool {
        self.candidate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdmiState {
    Disconnected,
    Connected,
    EdidReady,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkValidation {
    pub tmds_char_rate_hz: u64,
    pub bpc: u8,
    pub scrambler_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AviInfoFrame {
    pub color_space: u8,
    pub scan_info: u8,
    pub colorimetry: u8,
    pub picture_aspect: u8,
    pub active_aspect: u8,
    pub rgb_quant_range: u8,
    pub vic: u8,
    pub pixel_repeat: u8,
}

const fn cta_vic(mode: &Mode) -> u8 {
    // The base EDID block has no CTA extension, so the DTD carries no VIC.
    // Supply the standard CTA-861 VIC for the common modes we support.
    match (
        mode.hactive,
        mode.vactive,
        mode.pixel_clock_khz,
        mode.hsync_pos,
        mode.vsync_pos,
    ) {
        (1920, 1080, 148_500, true, true) => 16,
        (1280, 720, 74_250, true, true) => 4,
        (3840, 2160, 297_000, true, true) => 95,
        _ => 0,
    }
}

impl AviInfoFrame {
    pub const fn for_mode(mode: &Mode) -> Self {
        Self {
            color_space: 0,       // RGB
            scan_info: 0,         // no overscan
            colorimetry: 2,       // ITU-R BT.709
            picture_aspect: 2,    // 16:9
            active_aspect: 8,     // same as picture aspect
            rgb_quant_range: 2,   // full range
            vic: if mode.vic != 0 { mode.vic } else { cta_vic(mode) },
            pixel_repeat: 0,
        }
    }

    pub fn encode(&self) -> [u8; 17] {
        let mut pkt = [0u8; 17];
        pkt[0] = 0x82;
        pkt[1] = 0x02;
        pkt[2] = 13;
        let active_flag = if self.active_aspect != 0 { 0x10 } else { 0 };
        pkt[4] = ((self.color_space & 0x03) << 5) | active_flag | (self.scan_info & 0x03);
        pkt[5] = ((self.colorimetry & 0x03) << 6)
            | ((self.picture_aspect & 0x03) << 4)
            | (self.active_aspect & 0x0f);
        pkt[6] = (self.rgb_quant_range & 0x03) << 2;
        pkt[7] = self.vic & 0x7f;
        pkt[8] = self.pixel_repeat & 0x0f;
        let sum = pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        pkt[3] = 0u8.wrapping_sub(sum);
        pkt
    }
}

pub fn avi_checksum_valid(pkt: &[u8; 17]) -> bool {
    pkt[0] == 0x82
        && pkt[1] == 0x02
        && pkt[2] == 13
        && pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

pub fn compute_tmds_rate(mode: &Mode, bpc: u8) -> Result<u64> {
    if !matches!(bpc, 8 | 10 | 12 | 16) {
        return Err("hdmi: invalid bpc");
    }
    if mode.pixel_clock_khz == 0 {
        return Err("hdmi: zero pixel clock");
    }
    let rate =
        u64::from(mode.pixel_clock_khz) * 1000 * u64::from(bpc) / 8;
    if rate == 0 || rate > HDMI20_MAX_TMDS_CHAR_RATE {
        return Err("hdmi: TMDS char rate exceeds 600 MHz (FRL/8K unsupported)");
    }
    Ok(rate)
}

fn validate_preflight(
    mode: &Mode,
    edid: &Edid,
    hpd_stable: bool,
    bpc: u8,
) -> Result<LinkValidation> {
    if !hpd_stable {
        return Err("hdmi: no hotplug");
    }
    if mode.interlaced {
        return Err("hdmi: interlaced mode unsupported");
    }
    if u32::from(mode.hactive) > 4096 || u32::from(mode.vactive) > 2304 {
        return Err("hdmi: mode above 4K TMDS limit (8K/FRL unsupported)");
    }
    if edid.modes.is_empty() {
        return Err("hdmi: edid has no modes");
    }
    if !edid.supports_mode(mode) {
        return Err("hdmi: mode not supported by edid");
    }
    let tmds_char_rate_hz = compute_tmds_rate(mode, bpc)?;
    if let Some(max_mhz) = edid.max_tmds_clock_mhz
        && tmds_char_rate_hz > u64::from(max_mhz) * 1_000_000
    {
        return Err("hdmi: TMDS rate exceeds sink max TMDS clock");
    }
    Ok(LinkValidation {
        tmds_char_rate_hz,
        bpc,
        scrambler_required: tmds_char_rate_hz > HDMI14_MAX_TMDS_CHAR_RATE,
    })
}

/// Validate HPD, EDID mode support and TMDS clock before touching hardware;
/// PHY lock is checked separately once the HDPTX PHY is running.
pub fn validate_link_preflight(
    mode: &Mode,
    edid: &Edid,
    hpd_stable: bool,
    bpc: u8,
) -> Result<LinkValidation> {
    validate_preflight(mode, edid, hpd_stable, bpc)
}

pub fn validate_link(
    mode: &Mode,
    edid: &Edid,
    hpd_stable: bool,
    phy_locked: bool,
    bpc: u8,
) -> Result<LinkValidation> {
    let validation = validate_preflight(mode, edid, hpd_stable, bpc)?;
    if !phy_locked {
        return Err("hdmi: PHY not locked");
    }
    Ok(validation)
}

pub trait HdmiLink {
    fn configure_link(&mut self, mode: &Mode, tmds_char_rate_hz: u64, bpc: u8) -> Result<()>;
    fn disable_link(&mut self) -> Result<()> {
        Ok(())
    }
    /// Switch VOP DCLK to the HDMI PHY PLL once the PHY has locked.
    fn use_hdmi_phy_clock(&mut self) -> Result<()> {
        Ok(())
    }
}

pub struct HdmiQp<M: HdmiMmio, S: HdmiMmio, V: HdmiMmio> {
    mmio: M,
    sys_grf: S,
    vo_grf: V,
    port_id: u8,
    ref_clk_hz: u32,
    debounce: HpdDebouncer,
    state: HdmiState,
    last_i2c_status: u32,
    last_edid_head: [u8; 8],
    last_edid_ext: u8,
}

impl<M: HdmiMmio, S: HdmiMmio, V: HdmiMmio> HdmiQp<M, S, V> {
    pub fn new(
        mmio: M,
        sys_grf: S,
        vo_grf: V,
        port_id: u8,
        ref_clk_hz: u32,
    ) -> Result<Self> {
        if port_id > 1 {
            return Err("hdmi: invalid RK3588 HDMI port id");
        }
        Ok(Self {
            mmio,
            sys_grf,
            vo_grf,
            port_id,
            ref_clk_hz,
            debounce: HpdDebouncer::new(HOTPLUG_DEBOUNCE_NS),
            state: HdmiState::Disconnected,
            last_i2c_status: 0,
            last_edid_head: [0; 8],
            last_edid_ext: 0,
        })
    }

    fn read_reg(&self, off: usize) -> u32 {
        self.mmio.read32(off)
    }

    fn write_reg(&self, off: usize, val: u32) {
        self.mmio.write32(off, val);
    }

    fn mod_reg(&self, off: usize, mask: u32, val: u32) {
        let cur = self.read_reg(off);
        self.write_reg(off, (cur & !mask) | (val & mask));
    }

    fn sys_con2(&self) -> usize {
        SYS_GRF_SOC_CON2
    }

    fn vo_color_con(&self) -> usize {
        if self.port_id == 0 { VO1_GRF_CON3 } else { VO1_GRF_CON6 }
    }

    /// VO1_GRF_CON3/6 bits 0..7: color format (0=RGB) and depth (0=8bpc);
    /// bit 12 is compress mode (0=off).  VO1_GRF_CON4/7 bit 0 is HDMI21
    /// (FRL/DSC) link mode, cleared for TMDS.
    fn set_rgb888_color_format(&self) {
        self.vo_grf.write32(self.vo_color_con(), wm16(0x10ff, 0));
        let con4 = if self.port_id == 0 { VO1_GRF_CON4 } else { VO1_GRF_CON7 };
        self.vo_grf.write32(con4, wm16(0x0001, 0));
    }

    /// Clear TMDS/FRL mode and RGB888 color-format GRF bits before the PHY
    /// and VOP are enabled.
    pub fn prepare_tmds_video(&self) {
        self.set_rgb888_color_format();
    }

    pub fn init(&mut self) -> Result<()> {
        self.write_reg(MAINUNIT_0_INT_MASK_N, 0);
        self.write_reg(MAINUNIT_1_INT_MASK_N, 0);
        self.write_reg(TIMER_BASE_CONFIG0, self.ref_clk_hz);
        // Match the Linux 1080p dump's CMU configuration (clock monitors).
        self.write_reg(0xa0, 0x0000_0001);
        self.write_reg(0xa4, 0x0001_0001);
        self.write_reg(0xa8, 0x0001_0001);
        self.write_reg(0xac, 0x0000_0001);
        self.write_reg(I2CM_CONTROL0, 0x01);
        self.write_reg(I2CM_FM_SCL_CONFIG0, 0x085c_085c);
        self.mod_reg(I2CM_INTERFACE_CONTROL0, I2CM_FM_EN, 0);
        self.write_reg(
            MAINUNIT_1_INT_CLEAR,
            I2CM_OP_DONE_CLEAR | I2CM_NACK_RCVD_CLEAR,
        );
        Ok(())
    }

    pub fn io_init(&mut self) -> Result<()> {
        let color_mask =
            VO1_SCLIN_MASK | VO1_SDAIN_MASK | VO1_MODE_MASK | VO1_I2S_SEL_MASK;
        self.vo_grf
            .write32(self.vo_color_con(), wm16(color_mask, color_mask));
        self.sys_grf.write32(
            SYS_GRF_SOC_CON7,
            wm16(SYS_HPD_HDMI0_IO_EN | SYS_HPD_HDMI1_IO_EN,
                 SYS_HPD_HDMI0_IO_EN | SYS_HPD_HDMI1_IO_EN),
        );
        let grant = if self.port_id == 0 { VO1_HDMI0_GRANT_SEL } else { VO1_HDMI1_GRANT_SEL };
        self.vo_grf.write32(VO1_GRF_CON9, wm16(grant, grant));
        self.mask_hpd()
    }

    pub fn mask_hpd(&mut self) -> Result<()> {
        let bit = if self.port_id == 0 { SYS_HDMI0_HPD_INT_MSK } else { SYS_HDMI1_HPD_INT_MSK };
        self.sys_grf.write32(self.sys_con2(), wm16(bit, bit));
        Ok(())
    }

    pub fn unmask_hpd(&mut self) -> Result<()> {
        let (clr, msk) = if self.port_id == 0 {
            (SYS_HDMI0_HPD_INT_CLR, SYS_HDMI0_HPD_INT_MSK)
        } else {
            (SYS_HDMI1_HPD_INT_CLR, SYS_HDMI1_HPD_INT_MSK)
        };
        self.sys_grf
            .write32(self.sys_con2(), wm16(clr | msk, clr));
        Ok(())
    }

    pub fn read_hpd(&self) -> bool {
        let bit = if self.port_id == 0 { SYS_HDMI0_LEVEL_INT } else { SYS_HDMI1_LEVEL_INT };
        self.sys_grf.read32(SYS_GRF_SOC_STATUS1) & bit != 0
    }

    pub fn hpd_irq_pending(&self) -> bool {
        let bit = if self.port_id == 0 { SYS_HDMI0_OHPD_INT } else { SYS_HDMI1_OHPD_INT };
        self.sys_grf.read32(SYS_GRF_SOC_STATUS1) & bit != 0
    }

    pub fn update_hotplug(&mut self, raw: bool, now_ns: u64) -> Option<bool> {
        let new_state = self.debounce.update(raw, now_ns)?;
        if new_state {
            if self.state == HdmiState::Disconnected {
                self.state = HdmiState::Connected;
            }
        } else {
            self.state = HdmiState::Disconnected;
        }
        Some(new_state)
    }

    pub fn stable_hpd(&self) -> bool {
        self.debounce.stable()
    }

    pub fn state(&self) -> HdmiState {
        self.state
    }

    fn poll_i2c(&mut self) -> Result<()> {
        for _ in 0..I2C_POLL_LIMIT {
            let status = self.read_reg(MAINUNIT_1_INT_STATUS);
            self.last_i2c_status = status;
            core::hint::spin_loop();
            if status & I2CM_NACK_RCVD_IRQ != 0 {
                self.write_reg(I2CM_CONTROL0, 0x01);
                return Err("hdmi: DDC NACK");
            }
            if status & I2CM_OP_DONE_IRQ != 0 {
                self.write_reg(
                    MAINUNIT_1_INT_CLEAR,
                    status
                        & (I2CM_OP_DONE_IRQ | I2CM_READ_REQUEST_IRQ | I2CM_NACK_RCVD_IRQ),
                );
                return Ok(());
            }
        }
        self.write_reg(I2CM_CONTROL0, 0x01);
        Err("hdmi: DDC timeout")
    }

    pub fn last_i2c_status(&self) -> u32 {
        self.last_i2c_status
    }

    /// DDC controller state for bring-up diagnostics:
    /// (I2CM_STATUS0, I2CM_INTERFACE_CONTROL0, I2CM_INTERFACE_CONTROL1,
    /// MAINUNIT_1_INT_STATUS).
    /// I2CM_CONTROL0 (0xec) is write-only; reading it raises an external
    /// abort on this controller.
    pub fn ddc_debug(&self) -> (u32, u32, u32, u32) {
        (
            self.read_reg(I2CM_STATUS0),
            self.read_reg(I2CM_INTERFACE_CONTROL0),
            self.read_reg(I2CM_INTERFACE_CONTROL1),
            self.read_reg(MAINUNIT_1_INT_STATUS),
        )
    }

    /// CMU status and measured clock frequencies for bring-up diagnostics.
    pub fn cmu_debug(&self) -> [u32; 9] {
        [
            self.read_reg(0xb0),
            self.read_reg(0xb4),
            self.read_reg(0xb8),
            self.read_reg(0xbc),
            self.read_reg(0xc0),
            self.read_reg(0xa0),
            self.read_reg(0xa4),
            self.read_reg(0xa8),
            self.read_reg(0xac),
        ]
    }

    /// Link-path registers for bring-up diagnostics:
    /// (GLOBAL_SWDISABLE, LINK_CONFIG0, PKTSCHED_PKT_EN).
    pub fn link_debug(&self) -> (u32, u32, u32) {
        (
            self.read_reg(GLOBAL_SWDISABLE),
            self.read_reg(LINK_CONFIG0),
            self.read_reg(PKTSCHED_PKT_EN),
        )
    }

    /// Readable video/reset status registers for bring-up diagnostics:
    /// (VIDEO_INTERFACE_STATUS0, VIDEO_INTERFACE_CONFIG0,
    /// VIDEO_MONITOR_STATUS0, VIDEO_MONITOR_STATUS1,
    /// RESET_MANAGER_STATUS0, RESET_MANAGER_STATUS1,
    /// RESET_MANAGER_STATUS2).
    /// Control registers 0x40, 0x80c, 0x880 and 0xaac are write-only or
    /// abort on read on this controller.
    pub fn video_debug(&self) -> [u32; 7] {
        [
            self.read_reg(0x814),
            self.read_reg(0x800),
            self.read_reg(0x884),
            self.read_reg(0x888),
            self.read_reg(0x50),
            self.read_reg(0x54),
            self.read_reg(0x58),
        ]
    }

    /// First 8 bytes and extension count of the last base EDID block read.
    pub fn edid_debug(&self) -> ([u8; 8], u8) {
        (self.last_edid_head, self.last_edid_ext)
    }

    pub fn read_edid_block(&mut self, block: u8) -> Result<[u8; 128]> {
        self.mod_reg(
            I2CM_INTERFACE_CONTROL0,
            I2CM_SLVADDR,
            u32::from(DDC_I2C_ADDR) << 5,
        );
        if block > 0 {
            self.mod_reg(
                I2CM_INTERFACE_CONTROL1,
                I2CM_SEG_ADDR,
                u32::from(DDC_SEGMENT_ADDR),
            );
            self.mod_reg(
                I2CM_INTERFACE_CONTROL1,
                I2CM_SEG_PTR,
                u32::from(block) << 7,
            );
        }
        let irq_mask = I2CM_NACK_RCVD_MASK_N | I2CM_OP_DONE_MASK_N;
        self.mod_reg(MAINUNIT_1_INT_MASK_N, irq_mask, irq_mask);
        let op = if block > 0 { I2CM_EXT_READ } else { I2CM_FM_READ };
        let mut out = [0u8; 128];
        let result = (|| -> Result<()> {
            for (index, slot) in out.iter_mut().enumerate() {
                self.mod_reg(
                    I2CM_INTERFACE_CONTROL0,
                    I2CM_ADDR,
                    (index as u32) << 12,
                );
                self.mod_reg(I2CM_INTERFACE_CONTROL0, I2CM_WR_MASK, op);
                self.poll_i2c()?;
                *slot = (self.read_reg(I2CM_INTERFACE_RDDATA_0_3) & 0xff) as u8;
                self.mod_reg(I2CM_INTERFACE_CONTROL0, I2CM_WR_MASK, 0);
            }
            Ok(())
        })();
        self.mod_reg(MAINUNIT_1_INT_MASK_N, irq_mask, 0);
        result?;
        Ok(out)
    }

    /// Read only the 128-byte base EDID block and return a self-consistent
    /// base-only image (extension count zeroed, checksum repaired).  Used when
    /// the sink's extended block cannot be read but the base block is valid.
    pub fn read_edid_base_only(&mut self) -> Result<Vec<u8>> {
        if !self.stable_hpd() {
            return Err("hdmi: no hotplug");
        }
        let mut base = self.read_edid_block(0)?;
        self.last_edid_head.copy_from_slice(&base[..8]);
        self.last_edid_ext = base[126];
        base[126] = 0;
        let sum = base[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        base[127] = 0u8.wrapping_sub(sum);
        self.state = HdmiState::EdidReady;
        Ok(base.to_vec())
    }

    pub fn read_edid_raw(&mut self) -> Result<Vec<u8>> {
        if !self.stable_hpd() {
            return Err("hdmi: no hotplug");
        }
        let base = self.read_edid_block(0)?;
        self.last_edid_head.copy_from_slice(&base[..8]);
        self.last_edid_ext = base[126];
        let extensions = base[126];
        if extensions > DDC_MAX_BLOCKS {
            return Err("edid: too many extension blocks");
        }
        let total = 1 + usize::from(extensions);
        let mut bytes = Vec::with_capacity(total * 128);
        bytes.extend_from_slice(&base);
        for block in 1..total {
            let data = self.read_edid_block(block as u8)?;
            bytes.extend_from_slice(&data);
        }
        self.state = HdmiState::EdidReady;
        Ok(bytes)
    }

    pub fn read_edid(&mut self) -> Result<Edid> {
        let bytes = self.read_edid_raw()?;
        edid::parse(&bytes)
    }

    fn write_avi_infoframe(&self, mode: &Mode) {
        let avi = AviInfoFrame::for_mode(mode);
        let pkt = avi.encode();
        // Clear AVI and GCP packet enables before rewriting.
        self.mod_reg(
            PKTSCHED_PKT_EN,
            PKTSCHED_AVI_TX_EN | PKTSCHED_GCP_TX_EN,
            0,
        );
        // Header: HB1 version and HB2 length go in bytes 1 and 2.
        let header = (u32::from(pkt[1]) << 8) | (u32::from(pkt[2]) << 16);
        self.write_reg(PKT_AVI_CONTENTS0, header);
        let body = &pkt[3..];
        let mut offset = 0usize;
        while offset < body.len() {
            let n = (body.len() - offset).min(4);
            let mut word = [0u8; 4];
            word[..n].copy_from_slice(&body[offset..offset + n]);
            self.write_reg(
                PKT_AVI_CONTENTS0 + 4 + offset,
                u32::from_le_bytes(word),
            );
            offset += 4;
        }
        self.mod_reg(PKTSCHED_PKT_CONFIG1, PKTSCHED_AVI_FIELDRATE, 0);
        self.mod_reg(
            PKTSCHED_PKT_EN,
            PKTSCHED_AVI_TX_EN | PKTSCHED_GCP_TX_EN,
            PKTSCHED_AVI_TX_EN | PKTSCHED_GCP_TX_EN,
        );
    }

    pub fn bring_up<PM: HdmiMmio, PG: HdmiMmio, PR: HdptxPlatform, L: HdmiLink>(
        &mut self,
        mode: &Mode,
        edid: &Edid,
        bpc: u8,
        phy: &mut HdptxPhy<PM, PG, PR>,
        link: &mut L,
    ) -> Result<LinkValidation> {
        self.bring_up_with_phy_ready(mode, edid, bpc, phy, link, false)
    }

    /// Bring the link up; when `phy_ready` is true the PHY PLL has already
    /// been configured (so VOP DCLK could be sourced from it before timing).
    pub fn bring_up_with_phy_ready<PM: HdmiMmio, PG: HdmiMmio, PR: HdptxPlatform, L: HdmiLink>(
        &mut self,
        mode: &Mode,
        edid: &Edid,
        bpc: u8,
        phy: &mut HdptxPhy<PM, PG, PR>,
        link: &mut L,
        phy_ready: bool,
    ) -> Result<LinkValidation> {
        let preflight = validate_preflight(mode, edid, self.stable_hpd(), bpc)?;
        if let Err(e) = link.configure_link(mode, preflight.tmds_char_rate_hz, bpc) {
            let _ = link.disable_link();
            return Err(e);
        }
        if !phy_ready {
            if let Err(e) = phy.enable_tmds(preflight.tmds_char_rate_hz, bpc) {
                let _ = link.disable_link();
                return Err(e);
            }
        }
        let validated = match validate_link(
            mode,
            edid,
            self.stable_hpd(),
            phy.link_locked(),
            bpc,
        ) {
            Ok(v) => v,
            Err(e) => {
                let _ = phy.disable();
                let _ = link.disable_link();
                return Err(e);
            }
        };
        // Make sure the AVP video datapath is not software-disabled (a
        // bootloader may have left GLOBAL_SWDISABLE.BIT(6) set).
        self.mod_reg(GLOBAL_SWDISABLE, AVP_DATAPATH_VIDEO_SWDISABLE, 0);
        self.set_rgb888_color_format();
        self.mod_reg(HDCP2LOGIC_CONFIG0, HDCP2_BYPASS, HDCP2_BYPASS);
        self.mod_reg(LINK_CONFIG0, OPMODE_DVI | OPMODE_FRL, 0);
        self.write_avi_infoframe(mode);
        let scramble = if validated.scrambler_required { 1 } else { 0 };
        self.write_reg(SCRAMB_CONFIG0, scramble);
        self.state = HdmiState::Active;
        Ok(validated)
    }

    pub fn disable<PM: HdmiMmio, PG: HdmiMmio, PR: HdptxPlatform, L: HdmiLink>(
        &mut self,
        phy: &mut HdptxPhy<PM, PG, PR>,
        link: &mut L,
    ) -> Result<()> {
        self.write_reg(SCRAMB_CONFIG0, 0);
        self.mod_reg(
            PKTSCHED_PKT_EN,
            PKTSCHED_AVI_TX_EN | PKTSCHED_GCP_TX_EN,
            0,
        );
        let phy_res = phy.disable();
        let link_res = link.disable_link();
        self.state = if self.stable_hpd() {
            HdmiState::Connected
        } else {
            HdmiState::Disconnected
        };
        phy_res?;
        link_res?;
        Ok(())
    }
}
