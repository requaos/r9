//! RK3588 DisplayPort transmitter portable core.
//!
//! Derived from mainline Linux:
//! - `drivers/gpu/drm/bridge/synopsys/dw-dp.c` (DW DP register map, CCTL,
//!   soft reset, video timing/MSA/VSAMPLE programming, AUX command/status/data
//!   registers, HPD status/interrupts, 8b10b link training and link power).
//! - `drivers/gpu/drm/rockchip/dw_dp-rockchip.c` (RK3588 max link rate 8.1
//!   Gbps, quad pixel mode, bridge encoder selection).
//! - `drivers/phy/rockchip/phy-rockchip-usbdp.c` (USBDP combo PHY lane mux
//!   register encoding, DP link bandwidth codes, ROPLL lock status and
//!   per-rate voltage swing/pre-emphasis TX drive tables).
//! - `include/drm/display/drm_dp.h` / `drm_dp_helper.c` (DPCD addresses,
//!   link status decoding, training delays, retry rules).
//!
//! The board uses two of the USBDP PHY's four lanes (`rockchip,dp-lane-mux =
//! <0 1>`) to feed the LT8711UXD DP-to-HDMI bridge. This core is deliberately
//! limited to two lanes and TMDS-era modes (up to 4096x2304 / 600 MHz); 8K and
//! FRL are rejected rather than claimed. All hardware access is through safe
//! traits so the core is host-testable and `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use port::Result;

use super::edid::{self, Edid, Mode};

// ---------------------------------------------------------------------------
// DW DP register map and bitfields (dw-dp.c).
// ---------------------------------------------------------------------------

pub const DW_DP_VERSION_NUMBER: usize = 0x0000;
pub const DW_DP_VERSION_TYPE: usize = 0x0004;
pub const DW_DP_ID: usize = 0x0008;
pub const DW_DP_CONFIG_REG1: usize = 0x0100;
pub const DW_DP_CONFIG_REG2: usize = 0x0104;
pub const DW_DP_CONFIG_REG3: usize = 0x0108;
pub const DW_DP_CCTL: usize = 0x0200;
pub const DW_DP_SOFT_RESET_CTRL: usize = 0x0204;
pub const DW_DP_VSAMPLE_CTRL: usize = 0x0300;
pub const DW_DP_VSAMPLE_STUFF_CTRL1: usize = 0x0304;
pub const DW_DP_VSAMPLE_STUFF_CTRL2: usize = 0x0308;
pub const DW_DP_VINPUT_POLARITY_CTRL: usize = 0x030c;
pub const DW_DP_VIDEO_CONFIG1: usize = 0x0310;
pub const DW_DP_VIDEO_CONFIG2: usize = 0x0314;
pub const DW_DP_VIDEO_CONFIG3: usize = 0x0318;
pub const DW_DP_VIDEO_CONFIG4: usize = 0x031c;
pub const DW_DP_VIDEO_CONFIG5: usize = 0x0320;
pub const DW_DP_VIDEO_MSA1: usize = 0x0324;
pub const DW_DP_VIDEO_MSA2: usize = 0x0328;
pub const DW_DP_VIDEO_MSA3: usize = 0x032c;
pub const DW_DP_VIDEO_HBLANK_INTERVAL: usize = 0x0330;
pub const DW_DP_AUD_CONFIG1: usize = 0x0400;
pub const DW_DP_SDP_VERTICAL_CTRL: usize = 0x0500;
pub const DW_DP_SDP_HORIZONTAL_CTRL: usize = 0x0504;
pub const DW_DP_PHYIF_CTRL: usize = 0x0a00;
pub const DW_DP_PHY_TX_EQ: usize = 0x0a04;
pub const DW_DP_CUSTOMPAT0: usize = 0x0a08;
pub const DW_DP_CUSTOMPAT1: usize = 0x0a0c;
pub const DW_DP_CUSTOMPAT2: usize = 0x0a10;
pub const DW_DP_HBR2_COMPLIANCE_SCRAMBLER_RESET: usize = 0x0a14;
pub const DW_DP_PHYIF_PWRDOWN_CTRL: usize = 0x0a18;
pub const DW_DP_AUX_CMD: usize = 0x0b00;
pub const DW_DP_AUX_STATUS: usize = 0x0b04;
pub const DW_DP_AUX_DATA0: usize = 0x0b08;
pub const DW_DP_AUX_DATA1: usize = 0x0b0c;
pub const DW_DP_AUX_DATA2: usize = 0x0b10;
pub const DW_DP_AUX_DATA3: usize = 0x0b14;
pub const DW_DP_GENERAL_INTERRUPT: usize = 0x0d00;
pub const DW_DP_GENERAL_INTERRUPT_ENABLE: usize = 0x0d04;
pub const DW_DP_HPD_STATUS: usize = 0x0d08;
pub const DW_DP_HPD_INTERRUPT_ENABLE: usize = 0x0d0c;

pub const CCTL_FORCE_HPD: u32 = 1 << 4;
pub const CCTL_DEFAULT_FAST_LINK_TRAIN_EN: u32 = 1 << 2;
pub const CCTL_ENHANCE_FRAMING_EN: u32 = 1 << 1;
pub const CCTL_SCRAMBLE_DIS: u32 = 1 << 0;

pub const SOFT_RESET_VIDEO: u32 = 1 << 5;
pub const SOFT_RESET_AUX: u32 = 1 << 4;
pub const SOFT_RESET_AUDIO_SAMPLER: u32 = 1 << 3;
pub const SOFT_RESET_HDCP_MODULE: u32 = 1 << 2;
pub const SOFT_RESET_PHY: u32 = 1 << 1;
pub const SOFT_RESET_CONTROLLER: u32 = 1 << 0;

pub const VSAMPLE_PIXEL_MODE_SHIFT: u32 = 21;
pub const VSAMPLE_PIXEL_MODE_MASK: u32 = 0x3 << VSAMPLE_PIXEL_MODE_SHIFT;
pub const VSAMPLE_VIDEO_MAPPING_SHIFT: u32 = 16;
pub const VSAMPLE_VIDEO_MAPPING_MASK: u32 = 0x1F << VSAMPLE_VIDEO_MAPPING_SHIFT;
pub const VSAMPLE_VIDEO_STREAM_ENABLE: u32 = 1 << 5;

pub const VINPUT_DE_IN_POLARITY: u32 = 1 << 2;
pub const VINPUT_HSYNC_IN_POLARITY: u32 = 1 << 1;
pub const VINPUT_VSYNC_IN_POLARITY: u32 = 1 << 0;

pub const VIDEO_CONFIG1_HACTIVE_SHIFT: u32 = 16;
pub const VIDEO_CONFIG1_HACTIVE_MASK: u32 = 0xFFFF << 16;
pub const VIDEO_CONFIG1_HBLANK_SHIFT: u32 = 2;
pub const VIDEO_CONFIG1_HBLANK_MASK: u32 = 0x3FFF << 2;
pub const VIDEO_CONFIG1_I_P: u32 = 1 << 1;
pub const VIDEO_CONFIG1_R_V_BLANK_IN_OSC: u32 = 1 << 0;

pub const VIDEO_CONFIG5_INIT_THRESHOLD_HI_SHIFT: u32 = 21;
pub const VIDEO_CONFIG5_INIT_THRESHOLD_HI_MASK: u32 = 0x3 << 21;
pub const VIDEO_CONFIG5_AVERAGE_BYTES_PER_TU_FRAC_SHIFT: u32 = 16;
pub const VIDEO_CONFIG5_AVERAGE_BYTES_PER_TU_FRAC_MASK: u32 = 0xF << 16;
pub const VIDEO_CONFIG5_INIT_THRESHOLD_SHIFT: u32 = 7;
pub const VIDEO_CONFIG5_INIT_THRESHOLD_MASK: u32 = 0x7F << 7;
pub const VIDEO_CONFIG5_AVERAGE_BYTES_PER_TU_MASK: u32 = 0x7F;

pub const HBLANK_INTERVAL_EN: u32 = 1 << 16;
pub const HBLANK_INTERVAL_MASK: u32 = 0xFFFF;

pub const PHYIF_CTRL_PHY_WIDTH: u32 = 1 << 25;
pub const PHYIF_CTRL_PHY_POWERDOWN_SHIFT: u32 = 17;
pub const PHYIF_CTRL_PHY_POWERDOWN_MASK: u32 = 0xF << 17;
pub const PHYIF_CTRL_SSC_DIS: u32 = 1 << 16;
pub const PHYIF_CTRL_PHY_BUSY_SHIFT: u32 = 12;
pub const PHYIF_CTRL_PHY_BUSY_MASK: u32 = 0xF << 12;
pub const PHYIF_CTRL_XMIT_ENABLE_SHIFT: u32 = 8;
pub const PHYIF_CTRL_XMIT_ENABLE_MASK: u32 = 0xF << 8;
pub const PHYIF_CTRL_PHY_LANES_SHIFT: u32 = 6;
pub const PHYIF_CTRL_PHY_LANES_MASK: u32 = 0x3 << 6;
pub const PHYIF_CTRL_PHY_RATE_SHIFT: u32 = 4;
pub const PHYIF_CTRL_PHY_RATE_MASK: u32 = 0x3 << 4;
pub const PHYIF_CTRL_TPS_SEL_MASK: u32 = 0xF;

pub const AUX_CMD_TYPE_SHIFT: u32 = 28;
pub const AUX_CMD_TYPE_MASK: u32 = 0xF << 28;
pub const AUX_ADDR_SHIFT: u32 = 8;
pub const AUX_ADDR_MASK: u32 = 0xFFFFF << 8;
pub const AUX_CMD_I2C_ADDR_ONLY: u32 = 1 << 4;
pub const AUX_CMD_LEN_REQ_MASK: u32 = 0xF;

pub const AUX_TIMEOUT: u32 = 1 << 17;
pub const AUX_BYTES_READ_SHIFT: u32 = 19;
pub const AUX_BYTES_READ_MASK: u32 = 0x1F << 19;
pub const AUX_STATUS_SHIFT: u32 = 4;
pub const AUX_STATUS_MASK: u32 = 0xF << 4;

pub const GENERAL_INTERRUPT_VIDEO_FIFO_OVERFLOW: u32 = 1 << 6;
pub const GENERAL_INTERRUPT_AUDIO_FIFO_OVERFLOW: u32 = 1 << 5;
pub const GENERAL_INTERRUPT_SDP_EVENT: u32 = 1 << 4;
pub const GENERAL_INTERRUPT_AUX_CMD_INVALID: u32 = 1 << 3;
pub const GENERAL_INTERRUPT_HDCP_EVENT: u32 = 1 << 2;
pub const GENERAL_INTERRUPT_AUX_REPLY_EVENT: u32 = 1 << 1;
pub const GENERAL_INTERRUPT_HPD_EVENT: u32 = 1 << 0;
pub const GENERAL_INTERRUPT_ENABLE_HDCP: u32 = 1 << 2;
pub const GENERAL_INTERRUPT_ENABLE_AUX_REPLY: u32 = 1 << 1;
pub const GENERAL_INTERRUPT_ENABLE_HPD: u32 = 1 << 0;
pub const AUX_REPLY_EVENT: u32 = GENERAL_INTERRUPT_AUX_REPLY_EVENT;
pub const HPD_EVENT: u32 = GENERAL_INTERRUPT_HPD_EVENT;

pub const HPD_STATUS_BIT: u32 = 1 << 8;
pub const HPD_STATUS: u32 = HPD_STATUS_BIT;
pub const HPD_HOT_UNPLUG: u32 = 1 << 2;
pub const HPD_HOT_PLUG: u32 = 1 << 1;
pub const HPD_IRQ: u32 = 1 << 0;
pub const HPD_STATE_SHIFT: u32 = 9;
pub const HPD_STATE_MASK: u32 = 0x7 << HPD_STATE_SHIFT;
pub const HPD_STATE_IDLE: u32 = 0;
pub const HPD_STATE_UNPLUG: u32 = 1;
pub const HPD_STATE_TIMEOUT: u32 = 4;
pub const HPD_STATE_PLUG: u32 = 7;
pub const HPD_INTERRUPT_UNPLUG_ERR: u32 = 1 << 3;
pub const HPD_INTERRUPT_UNPLUG: u32 = 1 << 2;
pub const HPD_INTERRUPT_PLUG: u32 = 1 << 1;
pub const HPD_INTERRUPT_IRQ: u32 = 1 << 0;

// ---------------------------------------------------------------------------
// DPCD addresses, replies and training constants (drm_dp.h).
// ---------------------------------------------------------------------------

pub const DP_AUX_I2C_WRITE: u8 = 0x0;
pub const DP_AUX_I2C_READ: u8 = 0x1;
pub const DP_AUX_I2C_WRITE_STATUS_UPDATE: u8 = 0x2;
pub const DP_AUX_I2C_MOT: u8 = 0x4;
pub const DP_AUX_NATIVE_WRITE: u8 = 0x8;
pub const DP_AUX_NATIVE_READ: u8 = 0x9;

pub const AUX_REPLY_ACK: u8 = 0x0;
pub const AUX_REPLY_NACK: u8 = 0x1;
pub const AUX_REPLY_DEFER: u8 = 0x2;
pub const AUX_NATIVE_REPLY_MASK: u8 = 0x3;
pub const AUX_I2C_REPLY_ACK: u8 = 0x0;
pub const AUX_I2C_REPLY_NACK: u8 = 0x4;
pub const AUX_I2C_REPLY_DEFER: u8 = 0x8;
pub const AUX_I2C_REPLY_MASK: u8 = 0xC;

pub const AUX_MAX_PAYLOAD: usize = 16;
pub const AUX_POLL_LIMIT: usize = 256;
pub const AUX_MAX_RETRIES: usize = 7;
pub const AUX_RETRY_INTERVAL_US: u32 = 500;

pub const DPCD_DPCD_REV: u32 = 0x000;
pub const DPCD_MAX_LINK_RATE: u32 = 0x001;
pub const DPCD_MAX_LANE_COUNT: u32 = 0x002;
pub const DPCD_MAX_DOWNSPREAD: u32 = 0x003;
pub const DPCD_DOWNSTREAMPORT_PRESENT: u32 = 0x005;
pub const DPCD_MAIN_LINK_CHANNEL_CODING: u32 = 0x006;
pub const DPCD_LINK_BW_SET: u32 = 0x100;
pub const DPCD_LANE_COUNT_SET: u32 = 0x101;
pub const DPCD_TRAINING_PATTERN_SET: u32 = 0x102;
pub const DPCD_TRAINING_LANE0_SET: u32 = 0x103;
pub const DPCD_TRAINING_LANE1_SET: u32 = 0x104;
pub const DPCD_DOWNSPREAD_CTRL: u32 = 0x107;
pub const DPCD_MAIN_LINK_CHANNEL_CODING_SET: u32 = 0x108;
pub const DPCD_LANE0_1_STATUS: u32 = 0x202;
pub const DPCD_LANE2_3_STATUS: u32 = 0x203;
pub const DPCD_LANE_ALIGN_STATUS_UPDATED: u32 = 0x204;
pub const DPCD_SINK_STATUS: u32 = 0x205;
pub const DPCD_ADJUST_REQUEST_LANE0_1: u32 = 0x206;
pub const DPCD_ADJUST_REQUEST_LANE2_3: u32 = 0x207;
pub const DPCD_SET_POWER: u32 = 0x600;
pub const DPCD_TRAINING_AUX_RD_INTERVAL: u32 = 0x00e;
pub const DPCD_RECEIVER_CAP_SIZE: usize = 16;
pub const DPCD_LINK_STATUS_SIZE: usize = 6;

pub const DPCD_REV_10: u8 = 0x10;
pub const DPCD_REV_11: u8 = 0x11;
pub const DPCD_REV_12: u8 = 0x12;
pub const DPCD_REV_13: u8 = 0x13;
pub const DPCD_REV_14: u8 = 0x14;

pub const DPCD_SET_POWER_D0: u8 = 0x1;
pub const DPCD_SET_POWER_D3: u8 = 0x2;
pub const DPCD_SET_POWER_MASK: u8 = 0x3;

pub const DP_LINK_BW_1_62: u8 = 0x06;
pub const DP_LINK_BW_2_7: u8 = 0x0a;
pub const DP_LINK_BW_5_4: u8 = 0x14;
pub const DP_LINK_BW_8_1: u8 = 0x1e;

pub const DP_LANE_COUNT_MASK: u8 = 0x0F;
pub const DP_LANE_COUNT_ENHANCED_FRAME_EN: u8 = 0x80;
pub const DP_MAX_LANE_COUNT_MASK: u8 = 0x1F;
pub const DP_MAX_LANE_COUNT_TPS3_SUPPORTED: u8 = 0x40;
pub const DP_MAX_LANE_COUNT_ENHANCED_FRAME_CAP: u8 = 0x80;
pub const DP_MAX_DOWNSPREAD_0_5: u8 = 0x01;
pub const DP_MAX_DOWNSPREAD_NO_AUX_HANDSHAKE: u8 = 0x40;
pub const DP_MAX_DOWNSPREAD_TPS4_SUPPORTED: u8 = 0x80;
pub const DP_CAP_ANSI_8B10B: u8 = 0x01;

pub const DP_TRAINING_PATTERN_DISABLE: u8 = 0;
pub const DP_TRAINING_PATTERN_1: u8 = 1;
pub const DP_TRAINING_PATTERN_2: u8 = 2;
pub const DP_TRAINING_PATTERN_3: u8 = 3;
pub const DP_TRAINING_PATTERN_4: u8 = 7;
pub const DP_LINK_SCRAMBLING_DISABLE: u8 = 1 << 5;
pub const DP_SPREAD_AMP_0_5: u8 = 1 << 4;
pub const DP_SET_ANSI_8B10B: u8 = 1 << 0;
pub const DP_TRAIN_VOLTAGE_SWING_MASK: u8 = 0x03;
pub const DP_TRAIN_VOLTAGE_SWING_SHIFT: u8 = 0;
pub const DP_TRAIN_PRE_EMPHASIS_MASK: u8 = 0x18;
pub const DP_TRAIN_PRE_EMPHASIS_SHIFT: u8 = 3;
pub const DP_TRAIN_MAX_SWING_REACHED: u8 = 1 << 2;
pub const DP_TRAIN_MAX_PRE_EMPHASIS_REACHED: u8 = 1 << 5;

pub const DP_LANE_CR_DONE: u8 = 1 << 0;
pub const DP_LANE_CHANNEL_EQ_DONE: u8 = 1 << 1;
pub const DP_LANE_SYMBOL_LOCKED: u8 = 1 << 2;
pub const DP_CHANNEL_EQ_BITS: u8 =
    DP_LANE_CR_DONE | DP_LANE_CHANNEL_EQ_DONE | DP_LANE_SYMBOL_LOCKED;
pub const DP_INTERLANE_ALIGN_DONE: u8 = 1 << 0;
pub const DP_ADJUST_VOLTAGE_SWING_LANE0_SHIFT: u8 = 0;
pub const DP_ADJUST_PRE_EMPHASIS_LANE0_SHIFT: u8 = 2;
pub const DP_ADJUST_VOLTAGE_SWING_LANE1_SHIFT: u8 = 4;
pub const DP_ADJUST_PRE_EMPHASIS_LANE1_SHIFT: u8 = 6;

pub const DP_MSA_MISC_COLOR_RGB: u16 = 0;
pub const DP_MSA_MISC_6_BPC: u16 = 0 << 5;
pub const DP_MSA_MISC_8_BPC: u16 = 1 << 5;
pub const DP_MSA_MISC_10_BPC: u16 = 2 << 5;
pub const DP_MSA_MISC_12_BPC: u16 = 3 << 5;
pub const DP_MSA_MISC_16_BPC: u16 = 4 << 5;

pub const LINK_RATE_RBR_KHZ: u32 = 162_000;
pub const LINK_RATE_HBR_KHZ: u32 = 270_000;
pub const LINK_RATE_HBR2_KHZ: u32 = 540_000;
pub const LINK_RATE_HBR3_KHZ: u32 = 810_000;
pub const DP_LINK_RATES: [u32; 4] = [
    LINK_RATE_HBR3_KHZ,
    LINK_RATE_HBR2_KHZ,
    LINK_RATE_HBR_KHZ,
    LINK_RATE_RBR_KHZ,
];

pub const DDC_I2C_ADDR: u8 = 0x50;
pub const DDC_SEGMENT_ADDR: u8 = 0x30;
pub const DDC_MAX_BLOCKS: u8 = 4;

pub const HPD_DEBOUNCE_NS: u64 = 100_000_000;
pub const PHY_LOCK_POLL_LIMIT: usize = 32;
pub const PHY_LOCK_DELAY_US: u32 = 200;
pub const LINK_TRAIN_RETRY_LIMIT: usize = 5;
pub const LINK_TRAIN_MAX_ITERS: usize = 64;
pub const MAX_OUTPUT_WIDTH: u32 = 4096;
pub const MAX_OUTPUT_HEIGHT: u32 = 2304;
pub const MAX_PIXEL_CLOCK_KHZ: u32 = 600_000;
pub const RGB888_BPP: u8 = 24;
pub const DP_PIXEL_MODE_QUAD: u8 = 2;

// USBDP combo PHY constants/helpers (phy-rockchip-usbdp.c).
pub const USBDP_PCS_OFFSET: usize = 0x4000;
pub const USBDP_PMA_OFFSET: usize = 0x8000;
pub const USBDP_DP_LANE_MUX_AND_EN_OFFSET: usize = 0x0288;
pub const USBDP_CMN_DP_LINK_OFFSET: usize = 0x028c;
pub const USBDP_CMN_SSC_EN_OFFSET: usize = 0x02d0;
pub const USBDP_CMN_ANA_LCPLL_DONE_OFFSET: usize = 0x0350;
pub const USBDP_CMN_ANA_ROPLL_DONE_OFFSET: usize = 0x0354;
pub const USBDP_CMN_DP_RSTN_OFFSET: usize = 0x038c;

pub const USBDP_CMN_DP_LANE_MUX_ALL: u32 = 0xF0;
pub const USBDP_CMN_DP_LANE_EN_ALL: u32 = 0x0F;
pub const USBDP_CMN_DP_TX_LINK_BW_SHIFT: u32 = 5;
pub const USBDP_CMN_DP_TX_LINK_BW_MASK: u32 = 0x3 << 5;
pub const USBDP_CMN_DP_TX_LANE_SWAP_EN: u32 = 1 << 2;
pub const USBDP_CMN_ROPLL_SSC_EN: u32 = 1 << 1;
pub const USBDP_CMN_LCPLL_SSC_EN: u32 = 1 << 0;
pub const USBDP_CMN_ANA_ROPLL_LOCK_DONE: u32 = 1 << 1;
pub const USBDP_CMN_ANA_ROPLL_AFC_DONE: u32 = 1 << 0;
pub const USBDP_CMN_DP_INIT_RSTN: u32 = 1 << 3;
pub const USBDP_CMN_DP_CMN_RSTN: u32 = 1 << 2;

pub const USBDP_DP_LANE_SEL_ALL: u32 = 0xFF;
pub const USBDP_DP_AUX_DIN_SEL: u32 = 1 << 9;
pub const USBDP_DP_AUX_DOUT_SEL: u32 = 1 << 8;
pub const USBDP_DP_SINK_HPD_CFG: u32 = 1 << 11;
pub const USBDP_DP_SINK_HPD_SEL: u32 = 1 << 10;
pub const USBDP_VO0_DP_LANE_SEL0: usize = 0x0000;
pub const USBDP_VO0_DP_LANE_SEL1: usize = 0x0008;

pub trait DpMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: DpMmio + ?Sized> DpMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

/// Platform clocks/resets/delays (implemented by platform glue or a mock).
pub trait DpPlatform {
    fn enable_clocks(&mut self) -> Result<()>;
    fn disable_clocks(&mut self) {}
    fn reset(&mut self) -> Result<()>;
    fn delay_us(&mut self, us: u32);
}

/// USBDP combo PHY interface for the DP controller.
pub trait DpPhy {
    fn max_link_rate_khz(&self) -> u32;
    fn max_lanes(&self) -> u8;
    fn power_on(&mut self) -> Result<()>;
    fn power_off(&mut self) -> Result<()>;
    fn configure(&mut self, rate_khz: u32, lanes: u8, ssc: bool) -> Result<()>;
    fn set_voltages(
        &mut self,
        lanes: u8,
        voltage_swing: &[u8; 4],
        pre_emphasis: &[u8; 4],
    ) -> Result<()>;
    fn locked(&self) -> bool;
}

/// Companion display hooks (VOP2/HDMI glue or a mock).
pub trait DpDisplayHook {
    fn mode_committed(&mut self, mode: &Mode) -> Result<()>;
    fn mode_cleared(&mut self) {}
    fn dpms_changed(&mut self, _on: bool) {}
    fn safe_mode_entered(&mut self) {}
}

pub struct NullDisplayHook;

impl DpDisplayHook for NullDisplayHook {
    fn mode_committed(&mut self, _mode: &Mode) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelMode {
    Single = 0,
    Dual = 1,
    Quad = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpConfig {
    pub max_link_rate_khz: u32,
    pub lanes: u8,
    pub pixel_mode: PixelMode,
    pub hpd_debounce_ns: u64,
}

impl DpConfig {
    /// RK3588 `dw_dp_plat_data`: max_link_rate 810000 (HBR3), quad pixel,
    /// board strapped to two USBDP lanes.
    pub const RK3588: Self = Self {
        max_link_rate_khz: LINK_RATE_HBR3_KHZ,
        lanes: 2,
        pixel_mode: PixelMode::Quad,
        hpd_debounce_ns: HPD_DEBOUNCE_NS,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuxReply(pub u8);

impl AuxReply {
    pub const fn raw(self) -> u8 {
        self.0
    }

    pub const fn native_bits(self) -> u8 {
        self.0 & AUX_NATIVE_REPLY_MASK
    }

    pub const fn i2c_bits(self) -> u8 {
        self.0 & AUX_I2C_REPLY_MASK
    }

    pub const fn is_native_ack(self) -> bool {
        self.native_bits() == AUX_REPLY_ACK
    }

    pub const fn is_i2c_ack(self) -> bool {
        self.i2c_bits() == AUX_I2C_REPLY_ACK
    }
}

/// Low-level DW DP register file with AUX command execution.
pub struct DpTx<M: DpMmio> {
    mmio: M,
}

impl<M: DpMmio> DpTx<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn mmio(&self) -> &M {
        &self.mmio
    }

    /// `dw_dp_init_hw`: disable default fast training, enable HPD/AUX IRQs.
    pub fn init_hw(&self) {
        let cctl = self.mmio.read32(DW_DP_CCTL);
        self.mmio
            .write32(DW_DP_CCTL, cctl & !CCTL_DEFAULT_FAST_LINK_TRAIN_EN);
        let hpd_en = self.mmio.read32(DW_DP_HPD_INTERRUPT_ENABLE);
        self.mmio.write32(
            DW_DP_HPD_INTERRUPT_ENABLE,
            hpd_en | HPD_INTERRUPT_UNPLUG | HPD_INTERRUPT_PLUG | HPD_INTERRUPT_IRQ,
        );
        let gen_en = self.mmio.read32(DW_DP_GENERAL_INTERRUPT_ENABLE);
        self.mmio.write32(
            DW_DP_GENERAL_INTERRUPT_ENABLE,
            gen_en | GENERAL_INTERRUPT_ENABLE_HPD | GENERAL_INTERRUPT_ENABLE_AUX_REPLY,
        );
    }

    pub fn hpd_status(&self) -> u32 {
        self.mmio.read32(DW_DP_HPD_STATUS)
    }

    /// `dw_dp_hpd_detect`: HPD_STATE == PLUG (7).
    pub fn raw_hpd(&self) -> bool {
        ((self.hpd_status() & HPD_STATE_MASK) >> HPD_STATE_SHIFT) == HPD_STATE_PLUG
    }

    pub fn clear_hpd_bits(&self, bits: u32) {
        self.mmio.write32(DW_DP_HPD_STATUS, bits);
    }

    fn write_aux_data(&self, buffer: &[u8]) {
        for (i, chunk) in buffer.chunks(4).enumerate() {
            let mut word = 0u32;
            for (j, &b) in chunk.iter().enumerate() {
                word |= u32::from(b) << (j * 8);
            }
            self.mmio.write32(DW_DP_AUX_DATA0 + i * 4, word);
        }
    }

    fn read_aux_data(&self, buffer: &mut [u8]) {
        for (i, chunk) in buffer.chunks_mut(4).enumerate() {
            let word = self.mmio.read32(DW_DP_AUX_DATA0 + i * 4);
            for (j, slot) in chunk.iter_mut().enumerate() {
                *slot = ((word >> (j * 8)) & 0xFF) as u8;
            }
        }
    }

    /// One hardware AUX command, matching `dw_dp_aux_transfer`. Retries and
    /// policy live in the higher-level `DpDisplay::aux_transfer`.
    pub fn aux_raw(&self, request: u8, address: u32, buffer: &mut [u8]) -> Result<AuxReply> {
        let size = buffer.len();
        if size > AUX_MAX_PAYLOAD {
            return Err("dp: aux payload too large");
        }
        if address > 0xFFFFF {
            return Err("dp: aux address out of range");
        }
        let base_request = request & !DP_AUX_I2C_MOT;
        let is_write = match base_request {
            DP_AUX_NATIVE_WRITE
            | DP_AUX_I2C_WRITE
            | DP_AUX_I2C_WRITE_STATUS_UPDATE => true,
            DP_AUX_NATIVE_READ | DP_AUX_I2C_READ => false,
            _ => return Err("dp: invalid aux request"),
        };
        if is_write && size > 0 {
            self.write_aux_data(buffer);
        }

        let len_field = if size == 0 {
            AUX_CMD_I2C_ADDR_ONLY
        } else {
            (size - 1) as u32
        };
        let cmd = (u32::from(request & 0xF) << AUX_CMD_TYPE_SHIFT)
            | ((address & 0xFFFFF) << AUX_ADDR_SHIFT)
            | len_field;
        self.mmio.write32(DW_DP_AUX_CMD, cmd);

        for _ in 0..AUX_POLL_LIMIT {
            let irq = self.mmio.read32(DW_DP_GENERAL_INTERRUPT);
            if irq & GENERAL_INTERRUPT_AUX_REPLY_EVENT != 0 {
                self.mmio
                    .write32(DW_DP_GENERAL_INTERRUPT, GENERAL_INTERRUPT_AUX_REPLY_EVENT);
                let status = self.mmio.read32(DW_DP_AUX_STATUS);
                if status & AUX_TIMEOUT != 0 {
                    return Err("dp: aux timeout");
                }
                let reply = AuxReply(((status & AUX_STATUS_MASK) >> AUX_STATUS_SHIFT) as u8);
                if reply.is_native_ack() && size > 0 && (request & 1) != 0 {
                    let raw_count = (status & AUX_BYTES_READ_MASK) >> AUX_BYTES_READ_SHIFT;
                    let count = raw_count.saturating_sub(1) as usize;
                    if count != size {
                        return Err("dp: aux short read");
                    }
                    self.read_aux_data(buffer);
                }
                return Ok(reply);
            }
        }
        Err("dp: aux timeout")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkCaps {
    pub revision: u8,
    pub max_rate_khz: u32,
    pub max_lanes: u8,
    pub enhanced_framing: bool,
    pub tps3_supported: bool,
    pub tps4_supported: bool,
    pub fast_training: bool,
    pub channel_coding: bool,
    pub ssc: bool,
}

impl LinkCaps {
    pub fn parse(dpcd: &[u8; DPCD_RECEIVER_CAP_SIZE]) -> Result<Self> {
        let revision = dpcd[0];
        if !(DPCD_REV_10..=DPCD_REV_14).contains(&revision) {
            return Err("dp: invalid dpcd revision");
        }
        let max_rate_khz = dp_bw_code_link_rate(dpcd[1])?;
        let lane_raw = dpcd[2] & DP_MAX_LANE_COUNT_MASK;
        if !matches!(lane_raw, 1 | 2 | 4) {
            return Err("dp: invalid dpcd lane count");
        }
        let enhanced_framing =
            revision >= DPCD_REV_11 && (dpcd[2] & DP_MAX_LANE_COUNT_ENHANCED_FRAME_CAP) != 0;
        let tps3_supported =
            revision >= DPCD_REV_12 && (dpcd[2] & DP_MAX_LANE_COUNT_TPS3_SUPPORTED) != 0;
        let tps4_supported =
            revision >= DPCD_REV_14 && (dpcd[3] & DP_MAX_DOWNSPREAD_TPS4_SUPPORTED) != 0;
        let fast_training = revision >= DPCD_REV_11
            && (dpcd[3] & DP_MAX_DOWNSPREAD_NO_AUX_HANDSHAKE) != 0;
        let channel_coding = (dpcd[6] & DP_CAP_ANSI_8B10B) != 0;
        let ssc = (dpcd[3] & DP_MAX_DOWNSPREAD_0_5) != 0;
        Ok(Self {
            revision,
            max_rate_khz,
            max_lanes: lane_raw,
            enhanced_framing,
            tps3_supported,
            tps4_supported,
            fast_training,
            channel_coding,
            ssc,
        })
    }
}

pub fn dp_bw_code_link_rate(code: u8) -> Result<u32> {
    match code {
        DP_LINK_BW_1_62 => Ok(LINK_RATE_RBR_KHZ),
        DP_LINK_BW_2_7 => Ok(LINK_RATE_HBR_KHZ),
        DP_LINK_BW_5_4 => Ok(LINK_RATE_HBR2_KHZ),
        DP_LINK_BW_8_1 => Ok(LINK_RATE_HBR3_KHZ),
        _ => Err("dp: unsupported dpcd link rate"),
    }
}

pub fn dp_link_rate_bw_code(rate_khz: u32) -> Result<u8> {
    match rate_khz {
        LINK_RATE_RBR_KHZ => Ok(DP_LINK_BW_1_62),
        LINK_RATE_HBR_KHZ => Ok(DP_LINK_BW_2_7),
        LINK_RATE_HBR2_KHZ => Ok(DP_LINK_BW_5_4),
        LINK_RATE_HBR3_KHZ => Ok(DP_LINK_BW_8_1),
        _ => Err("dp: unsupported link rate"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkConfig {
    pub rate_khz: u32,
    pub lanes: u8,
    pub enhanced_framing: bool,
    pub ssc: bool,
}

pub fn negotiate_link(
    caps: &LinkCaps,
    platform_max_rate_khz: u32,
    phy_max_rate_khz: u32,
    phy_max_lanes: u8,
    config_lanes: u8,
) -> Result<LinkConfig> {
    let limit = caps
        .max_rate_khz
        .min(platform_max_rate_khz)
        .min(phy_max_rate_khz);
    let rate_khz = DP_LINK_RATES
        .iter()
        .copied()
        .find(|&r| r <= limit)
        .ok_or("dp: no supported link rate")?;
    let lanes = caps.max_lanes.min(phy_max_lanes).min(config_lanes);
    if !matches!(lanes, 1 | 2) {
        return Err("dp: unsupported lane count");
    }
    Ok(LinkConfig {
        rate_khz,
        lanes,
        enhanced_framing: caps.enhanced_framing,
        ssc: caps.ssc,
    })
}

pub fn bandwidth_ok(mode: &Mode, bpp: u8, lanes: u8, rate_khz: u32) -> bool {
    if lanes == 0 || bpp == 0 || mode.pixel_clock_khz == 0 {
        return false;
    }
    let required = u64::from(mode.pixel_clock_khz) * u64::from(bpp);
    // DP link rates are quoted in 10 kHz units; after 8b10b the payload is
    // rate_khz * 8 kbit/s per lane.
    let available = u64::from(lanes) * u64::from(rate_khz) * 8;
    required <= available
}

fn rv_blank_in_osc_needed(vic: u8) -> bool {
    matches!(
        vic,
        5 | 6
            | 7
            | 10
            | 11
            | 20
            | 21
            | 22
            | 25
            | 26
            | 39
            | 40
            | 44
            | 45
            | 46
            | 50
            | 51
            | 54
            | 55
            | 58
            | 59
    )
}

fn validate_timing_limits(mode: &Mode) -> Result<()> {
    mode.validate()?;
    if mode.interlaced {
        return Err("dp: interlaced mode unsupported");
    }
    if u32::from(mode.hactive) > MAX_OUTPUT_WIDTH
        || u32::from(mode.vactive) > MAX_OUTPUT_HEIGHT
        || mode.pixel_clock_khz > MAX_PIXEL_CLOCK_KHZ
    {
        return Err("dp: mode exceeds TMDS/DP limit (8K/FRL unsupported)");
    }
    if mode.hfp % 2 != 0 {
        return Err("dp: hfp must be 2-pixel aligned");
    }
    if mode.hsync < 9 {
        return Err("dp: hsync below minimum 9 pixels");
    }
    if mode.hbp < 16 {
        return Err("dp: hbp below minimum 16 pixels");
    }
    Ok(())
}

/// Validate a mode against bridge/sink limits and the sink EDID.
pub fn validate_mode(mode: &Mode, edid: &Edid) -> Result<()> {
    validate_timing_limits(mode)?;
    if !edid.supports_mode(mode) {
        return Err("dp: mode not supported by edid");
    }
    if let Some(max_mhz) = edid.max_tmds_clock_mhz
        && mode.pixel_clock_khz > u32::from(max_mhz) * 1000
    {
        return Err("dp: mode exceeds sink TMDS clock");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpTiming {
    pub video_config1: u32,
    pub video_config2: u32,
    pub video_config3: u32,
    pub video_config4: u32,
    pub video_config5: u32,
    pub video_msa1: u32,
    pub video_msa2: u32,
    pub video_msa3: u32,
    pub video_msa_misc: u16,
    pub vinput_polarity: u32,
    pub hblank_interval: u32,
    pub video_mapping: u32,
    pub pixel_mode_select: u32,
    pub hblank: u32,
    pub init_threshold: u32,
    pub average_bytes_per_tu: u32,
    pub average_bytes_per_tu_frac: u32,
}

/// Compute DW DP video timing/MSA/VSAMPLE registers for a mode and link.
pub fn timing_registers(
    mode: &Mode,
    rate_khz: u32,
    lanes: u8,
    pixel_mode: PixelMode,
    bpp: u8,
) -> Result<DpTiming> {
    validate_timing_limits(mode)?;
    let _ = dp_link_rate_bw_code(rate_khz)?;
    if !matches!(lanes, 1 | 2) {
        return Err("dp: unsupported lane count");
    }
    let (bpc, bpc_misc) = match bpp {
        18 => (6u32, DP_MSA_MISC_6_BPC),
        24 => (8u32, DP_MSA_MISC_8_BPC),
        30 => (10u32, DP_MSA_MISC_10_BPC),
        36 => (12u32, DP_MSA_MISC_12_BPC),
        48 => (16u32, DP_MSA_MISC_16_BPC),
        _ => return Err("dp: unsupported bpp"),
    };
    let video_mapping = match bpp {
        18 => 0u32, // DW_DP_RGB_6BIT
        24 => 1,    // DW_DP_RGB_8BIT
        30 => 2,    // DW_DP_RGB_10BIT
        36 => 3,    // DW_DP_RGB_12BIT
        48 => 4,    // DW_DP_RGB_16BIT
        _ => unreachable!(),
    };

    let hactive = u32::from(mode.hactive);
    let vactive = u32::from(mode.vactive);
    let hblank = mode.htotal() - hactive;
    let vblank = mode.vtotal() - vactive;
    let hsync = u32::from(mode.hsync);
    let hfp = u32::from(mode.hfp);
    let hbp = u32::from(mode.hbp);
    let vsync = u32::from(mode.vsync);
    let vfp = u32::from(mode.vfp);
    let vbp = u32::from(mode.vbp);

    let mut video_config1 = (hactive << VIDEO_CONFIG1_HACTIVE_SHIFT) | (hblank << 2);
    if mode.interlaced {
        video_config1 |= VIDEO_CONFIG1_I_P;
    }
    if rv_blank_in_osc_needed(mode.vic) {
        video_config1 |= VIDEO_CONFIG1_R_V_BLANK_IN_OSC;
    }
    let video_config2 = (vblank << 16) | vactive;
    let video_config3 = (hsync << 16) | hfp;
    let video_config4 = (vsync << 16) | vfp;

    let hstart = hsync + hbp;
    let vstart = vsync + vbp;
    let video_msa1 = (vstart << 16) | hstart;
    let video_msa_misc = DP_MSA_MISC_COLOR_RGB | bpc_misc;
    let video_msa2 = u32::from(video_msa_misc) << 24;
    let video_msa3 = u32::from(video_msa_misc >> 8) << 24;

    let mut vinput_polarity = 0u32;
    if mode.hsync_pos {
        vinput_polarity |= VINPUT_HSYNC_IN_POLARITY;
    }
    if mode.vsync_pos {
        vinput_polarity |= VINPUT_VSYNC_IN_POLARITY;
    }

    let quarter_rate = rate_khz / 4;
    let hblank_interval_raw =
        (u64::from(hblank) * u64::from(quarter_rate)) / u64::from(mode.pixel_clock_khz);
    if hblank_interval_raw > u64::from(HBLANK_INTERVAL_MASK) {
        return Err("dp: hblank interval overflow");
    }
    let hblank_interval = HBLANK_INTERVAL_EN | hblank_interval_raw as u32;

    let peak_stream_bandwidth = u64::from(mode.pixel_clock_khz) * u64::from(bpp) / 8;
    let link_bandwidth = u64::from(rate_khz / 1000) * u64::from(lanes);
    if link_bandwidth == 0 {
        return Err("dp: zero link bandwidth");
    }
    let ts = peak_stream_bandwidth * 64 / link_bandwidth;
    let average_bytes_per_tu = (ts / 1000) as u32;
    let average_bytes_per_tu_frac = (ts / 100 - u64::from(average_bytes_per_tu) * 10) as u32;

    let init_threshold = if pixel_mode == PixelMode::Single {
        if average_bytes_per_tu < 6 {
            32u32
        } else if hblank <= 80 {
            12
        } else {
            16
        }
    } else {
        let l = u64::from(lanes);
        let t1 = match (bpc, pixel_mode) {
            (6, PixelMode::Quad) => (4 * 1000 / 9) * l,
            (6, _) => (4 * 1000 / 9) * l,
            (8, PixelMode::Quad) => (3000 / 16) * l,
            (8, _) => (1000 / 3) * l,
            (10, _) => (4000 / 15) * l,
            (12, PixelMode::Quad) => (2000 / 9) * l,
            (12, PixelMode::Dual) => (1000 / 6) * l,
            (12, _) => (1000 / 3) * l,
            (16, PixelMode::Dual) => (1000 / 6) * l,
            (16, _) => (1000 / 4) * l,
            _ => return Err("dp: unsupported bpc"),
        };
        let t2 = (u64::from(rate_khz / 4) * 1000) / u64::from(mode.pixel_clock_khz);
        let t3 = if average_bytes_per_tu_frac != 0 {
            u64::from(average_bytes_per_tu) + 1
        } else {
            u64::from(average_bytes_per_tu)
        };
        let mut init = t1 * t2 * t3 / (1000 * 1000);
        if init <= 16 || average_bytes_per_tu < 10 {
            init = 40;
        }
        init as u32
    };

    let video_config5 = ((init_threshold >> 6) & 0x3) << VIDEO_CONFIG5_INIT_THRESHOLD_HI_SHIFT
        | (average_bytes_per_tu_frac & 0xF) << VIDEO_CONFIG5_AVERAGE_BYTES_PER_TU_FRAC_SHIFT
        | (init_threshold & 0x7F) << VIDEO_CONFIG5_INIT_THRESHOLD_SHIFT
        | (average_bytes_per_tu & 0x7F);

    Ok(DpTiming {
        video_config1,
        video_config2,
        video_config3,
        video_config4,
        video_config5,
        video_msa1,
        video_msa2,
        video_msa3,
        video_msa_misc,
        vinput_polarity,
        hblank_interval,
        video_mapping,
        pixel_mode_select: pixel_mode as u32,
        hblank,
        init_threshold,
        average_bytes_per_tu,
        average_bytes_per_tu_frac,
    })
}

/// HPD debounce shared shape with the native HDMI core.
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

pub fn clock_recovery_ok(status: &[u8], lanes: u8) -> bool {
    if status.len() < DPCD_LINK_STATUS_SIZE {
        return false;
    }
    for lane in 0..lanes {
        let idx = usize::from(lane >> 1);
        let shift = u8::from(lane & 1) * 4;
        let lane_status = (status[idx] >> shift) & 0xF;
        if lane_status & DP_LANE_CR_DONE == 0 {
            return false;
        }
    }
    true
}

pub fn channel_eq_ok(status: &[u8], lanes: u8) -> bool {
    if status.len() < DPCD_LINK_STATUS_SIZE {
        return false;
    }
    if status[DPCD_LANE_ALIGN_STATUS_UPDATED as usize - DPCD_LANE0_1_STATUS as usize]
        & DP_INTERLANE_ALIGN_DONE
        == 0
    {
        return false;
    }
    for lane in 0..lanes {
        let idx = usize::from(lane >> 1);
        let shift = u8::from(lane & 1) * 4;
        let lane_status = (status[idx] >> shift) & 0xF;
        if lane_status & DP_CHANNEL_EQ_BITS != DP_CHANNEL_EQ_BITS {
            return false;
        }
    }
    true
}

pub fn adjust_request_voltage(status: &[u8], lane: u8) -> u8 {
    if status.len() < DPCD_LINK_STATUS_SIZE {
        return 0;
    }
    let idx = (DPCD_ADJUST_REQUEST_LANE0_1 as usize - DPCD_LANE0_1_STATUS as usize)
        + usize::from(lane >> 1);
    let shift = if lane & 1 != 0 {
        DP_ADJUST_VOLTAGE_SWING_LANE1_SHIFT
    } else {
        DP_ADJUST_VOLTAGE_SWING_LANE0_SHIFT
    };
    (status[idx] >> shift) & 0x3
}

pub fn adjust_request_pre_emphasis(status: &[u8], lane: u8) -> u8 {
    if status.len() < DPCD_LINK_STATUS_SIZE {
        return 0;
    }
    let idx = (DPCD_ADJUST_REQUEST_LANE0_1 as usize - DPCD_LANE0_1_STATUS as usize)
        + usize::from(lane >> 1);
    let shift = if lane & 1 != 0 {
        DP_ADJUST_PRE_EMPHASIS_LANE1_SHIFT
    } else {
        DP_ADJUST_PRE_EMPHASIS_LANE0_SHIFT
    };
    (status[idx] >> shift) & 0x3
}

fn voltage_max_for_pre(pre_level: u8) -> u8 {
    match pre_level {
        0 => 3,
        1 => 2,
        2 => 1,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTrainResult {
    pub rate_khz: u32,
    pub lanes: u8,
    pub enhanced_framing: bool,
    pub ssc: bool,
    pub clock_recovered: bool,
    pub channel_equalized: bool,
    pub voltage_swing: [u8; 4],
    pub pre_emphasis: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpState {
    Disconnected,
    Connected,
    EdidReady,
    Active,
    DpmsOff,
    SafeMode,
    Suspended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpHpdEvent {
    Connected,
    Disconnected,
    EdidChanged,
    Retrained,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReprobeOutcome {
    pub edid_changed: bool,
    pub was_active: bool,
    pub connected: bool,
}

fn update_bits<M: DpMmio>(mmio: &M, off: usize, mask: u32, val: u32) {
    let cur = mmio.read32(off);
    mmio.write32(off, (cur & !mask) | (val & mask));
}

pub struct DpDisplay<M: DpMmio, P: DpPlatform, Y: DpPhy, H: DpDisplayHook> {
    tx: DpTx<M>,
    platform: P,
    phy: Y,
    hook: H,
    config: DpConfig,
    state: DpState,
    debounce: HpdDebouncer,
    dpcd: Option<[u8; DPCD_RECEIVER_CAP_SIZE]>,
    caps: Option<LinkCaps>,
    edid_raw: Option<Vec<u8>>,
    edid: Option<Edid>,
    edid_generation: u32,
    train: Option<LinkTrainResult>,
    link_cfg: Option<(u32, u8)>,
    mode: Option<Mode>,
    desired_mode: Option<Mode>,
    dpms_on: bool,
    clocks_enabled: bool,
    last_error: Option<&'static str>,
    resume_mode: Option<Mode>,
    resume_was_active: bool,
    resume_was_dpms_off: bool,
    train_vs: [u8; 4],
    train_pre: [u8; 4],
    voltage_max_reached: [bool; 4],
    pre_max_reached: [bool; 4],
    clock_recovered: bool,
    channel_equalized: bool,
}

impl<M: DpMmio, P: DpPlatform, Y: DpPhy, H: DpDisplayHook> DpDisplay<M, P, Y, H> {
    pub fn new(mmio: M, platform: P, phy: Y, hook: H, config: DpConfig) -> Result<Self> {
        if config.lanes == 0 || config.lanes > 2 {
            return Err("dp: RK3588 DP is limited to two lanes");
        }
        let _ = dp_link_rate_bw_code(config.max_link_rate_khz)
            .map_err(|_| "dp: invalid config link rate")?;
        let tx = DpTx::new(mmio);
        tx.init_hw();
        Ok(Self {
            tx,
            platform,
            phy,
            hook,
            config,
            state: DpState::Disconnected,
            debounce: HpdDebouncer::new(config.hpd_debounce_ns),
            dpcd: None,
            caps: None,
            edid_raw: None,
            edid: None,
            edid_generation: 0,
            train: None,
            link_cfg: None,
            mode: None,
            desired_mode: None,
            dpms_on: false,
            clocks_enabled: false,
            last_error: None,
            resume_mode: None,
            resume_was_active: false,
            resume_was_dpms_off: false,
            train_vs: [0; 4],
            train_pre: [0; 4],
            voltage_max_reached: [false; 4],
            pre_max_reached: [false; 4],
            clock_recovered: false,
            channel_equalized: false,
        })
    }

    pub fn config(&self) -> DpConfig {
        self.config
    }

    pub fn state(&self) -> DpState {
        self.state
    }

    pub fn last_error(&self) -> Option<&'static str> {
        self.last_error
    }

    pub fn dpcd(&self) -> Option<&[u8; DPCD_RECEIVER_CAP_SIZE]> {
        self.dpcd.as_ref()
    }

    pub fn caps(&self) -> Option<&LinkCaps> {
        self.caps.as_ref()
    }

    pub fn edid(&self) -> Option<&Edid> {
        self.edid.as_ref()
    }

    pub fn edid_raw(&self) -> Option<&[u8]> {
        self.edid_raw.as_deref()
    }

    pub fn edid_generation(&self) -> u32 {
        self.edid_generation
    }

    pub fn active_mode(&self) -> Option<&Mode> {
        self.mode.as_ref()
    }

    pub fn link_train_result(&self) -> Option<&LinkTrainResult> {
        self.train.as_ref()
    }

    pub fn link_config(&self) -> Option<(u32, u8)> {
        self.link_cfg
    }

    pub fn dpms_on(&self) -> bool {
        self.dpms_on
    }

    pub fn is_active(&self) -> bool {
        self.state == DpState::Active
    }

    pub fn is_safe_mode(&self) -> bool {
        self.state == DpState::SafeMode
    }

    pub fn raw_hpd(&self) -> bool {
        self.tx.raw_hpd()
    }

    fn reset_controller(&mut self) {
        let cur = self.tx.mmio.read32(DW_DP_SOFT_RESET_CTRL);
        self.tx
            .mmio
            .write32(DW_DP_SOFT_RESET_CTRL, cur | SOFT_RESET_CONTROLLER);
        self.platform.delay_us(10);
        self.tx
            .mmio
            .write32(DW_DP_SOFT_RESET_CTRL, cur & !SOFT_RESET_CONTROLLER);
        self.platform.delay_us(10);
        self.tx.init_hw();
    }

    fn enable_hw_path(&mut self) -> Result<()> {
        if !self.clocks_enabled {
            self.platform.enable_clocks()?;
            self.clocks_enabled = true;
            self.platform.reset()?;
            self.reset_controller();
        }
        Ok(())
    }

    fn update_cctl(&self, mask: u32, val: u32) {
        update_bits(&self.tx.mmio, DW_DP_CCTL, mask, val);
    }

    fn update_phyif(&self, mask: u32, val: u32) {
        update_bits(&self.tx.mmio, DW_DP_PHYIF_CTRL, mask, val);
    }

    fn phy_xmit_enable(&self, lanes: u8) {
        let enable = match lanes {
            1 => 0b0001u32,
            2 => 0b0011,
            4 => 0b1111,
            _ => 0,
        };
        self.update_phyif(
            PHYIF_CTRL_XMIT_ENABLE_MASK,
            enable << PHYIF_CTRL_XMIT_ENABLE_SHIFT,
        );
    }

    /// High-level AUX transfer with defer/timeout retries.
    pub fn aux_transfer(
        &mut self,
        request: u8,
        address: u32,
        buffer: &mut [u8],
    ) -> Result<AuxReply> {
        let is_i2c = request & DP_AUX_NATIVE_WRITE == 0;
        let mut last_err: &'static str = "dp: aux retries exhausted";
        for attempt in 0..=AUX_MAX_RETRIES {
            match self.tx.aux_raw(request, address, buffer) {
                Ok(reply) => {
                    if reply.native_bits() == AUX_REPLY_NACK {
                        return Err("dp: aux nack");
                    }
                    if reply.native_bits() == AUX_REPLY_DEFER {
                        last_err = "dp: aux defer";
                    } else if reply.native_bits() != AUX_REPLY_ACK {
                        return Err("dp: aux invalid reply");
                    } else if is_i2c {
                        match reply.i2c_bits() {
                            AUX_I2C_REPLY_ACK => return Ok(reply),
                            AUX_I2C_REPLY_NACK => return Err("dp: i2c nack"),
                            AUX_I2C_REPLY_DEFER => last_err = "dp: i2c defer",
                            _ => return Err("dp: i2c invalid reply"),
                        }
                    } else {
                        return Ok(reply);
                    }
                }
                Err(e) => {
                    if e == "dp: aux timeout" {
                        last_err = e;
                    } else {
                        return Err(e);
                    }
                }
            }
            if attempt < AUX_MAX_RETRIES {
                self.platform.delay_us(AUX_RETRY_INTERVAL_US);
            }
        }
        Err(last_err)
    }

    pub fn aux_native_read(&mut self, address: u32, buf: &mut [u8]) -> Result<()> {
        if u64::from(address) + buf.len() as u64 > 0x10_0000 {
            return Err("dp: aux address out of range");
        }
        let mut offset = 0usize;
        while offset < buf.len() {
            let n = (buf.len() - offset).min(AUX_MAX_PAYLOAD);
            self.aux_transfer(
                DP_AUX_NATIVE_READ,
                address + offset as u32,
                &mut buf[offset..offset + n],
            )?;
            offset += n;
        }
        Ok(())
    }

    pub fn aux_native_write(&mut self, address: u32, buf: &[u8]) -> Result<()> {
        if u64::from(address) + buf.len() as u64 > 0x10_0000 {
            return Err("dp: aux address out of range");
        }
        let mut offset = 0usize;
        while offset < buf.len() {
            let n = (buf.len() - offset).min(AUX_MAX_PAYLOAD);
            let mut tmp = [0u8; AUX_MAX_PAYLOAD];
            tmp[..n].copy_from_slice(&buf[offset..offset + n]);
            self.aux_transfer(
                DP_AUX_NATIVE_WRITE,
                address + offset as u32,
                &mut tmp[..n],
            )?;
            offset += n;
        }
        Ok(())
    }

    pub fn dpcd_read(&mut self, address: u32, buf: &mut [u8]) -> Result<()> {
        self.aux_native_read(address, buf)
    }

    pub fn dpcd_write(&mut self, address: u32, buf: &[u8]) -> Result<()> {
        self.aux_native_write(address, buf)
    }

    fn i2c_write(&mut self, addr: u8, data: &[u8]) -> Result<()> {
        if data.len() > AUX_MAX_PAYLOAD {
            return Err("dp: i2c write too long");
        }
        let mut tmp = [0u8; AUX_MAX_PAYLOAD];
        tmp[..data.len()].copy_from_slice(data);
        self.aux_transfer(
            DP_AUX_I2C_WRITE | DP_AUX_I2C_MOT,
            u32::from(addr),
            &mut tmp[..data.len()],
        )?;
        Ok(())
    }

    fn i2c_read(&mut self, addr: u8, buf: &mut [u8]) -> Result<()> {
        self.aux_transfer(
            DP_AUX_I2C_READ | DP_AUX_I2C_MOT,
            u32::from(addr),
            buf,
        )?;
        Ok(())
    }

    fn read_edid_block_raw(&mut self, block: u8) -> Result<[u8; 128]> {
        if block > 0 {
            self.i2c_write(DDC_SEGMENT_ADDR, &[block])?;
        }
        self.i2c_write(DDC_I2C_ADDR, &[0])?;
        let mut out = [0u8; 128];
        for chunk in out.chunks_mut(AUX_MAX_PAYLOAD) {
            self.i2c_read(DDC_I2C_ADDR, chunk)?;
        }
        Ok(out)
    }

    fn read_edid_blocks_only(&mut self) -> Result<Vec<u8>> {
        let base = self.read_edid_block_raw(0)?;
        let extensions = base[126];
        if extensions > DDC_MAX_BLOCKS {
            return Err("edid: too many extension blocks");
        }
        let total = 1usize + usize::from(extensions);
        let mut out = Vec::with_capacity(total * 128);
        out.extend_from_slice(&base);
        for block in 1..total {
            let data = self.read_edid_block_raw(block as u8)?;
            out.extend_from_slice(&data);
        }
        Ok(out)
    }

    /// Read raw EDID bytes over I2C-over-AUX (no HPD debounce requirement;
    /// callers decide when a probe is valid).
    pub fn read_edid_raw(&mut self) -> Result<Vec<u8>> {
        self.phy.power_on()?;
        let res = self.read_edid_blocks_only();
        let _ = self.phy.power_off();
        res
    }

    pub fn probe_sink(&mut self) -> Result<()> {
        if !self.tx.raw_hpd() {
            return Err("dp: no hotplug");
        }
        self.phy.power_on()?;
        let res = (|| -> Result<([u8; DPCD_RECEIVER_CAP_SIZE], LinkCaps, Vec<u8>, Edid)> {
            let mut dpcd = [0u8; DPCD_RECEIVER_CAP_SIZE];
            self.dpcd_read(0, &mut dpcd)?;
            let caps = LinkCaps::parse(&dpcd)?;
            let raw = self.read_edid_blocks_only()?;
            let edid = edid::parse(&raw)?;
            Ok((dpcd, caps, raw, edid))
        })();
        let _ = self.phy.power_off();
        let (dpcd, caps, raw, edid) = res?;
        let changed = self.edid_raw.as_deref() != Some(raw.as_slice());
        if changed {
            self.edid_generation = self.edid_generation.wrapping_add(1);
        }
        self.dpcd = Some(dpcd);
        self.caps = Some(caps);
        self.edid_raw = Some(raw);
        self.edid = Some(edid);
        if !matches!(self.state, DpState::Active | DpState::DpmsOff) {
            self.state = DpState::EdidReady;
        }
        self.last_error = None;
        Ok(())
    }

    fn link_power_up(&mut self, caps: &LinkCaps) -> Result<()> {
        if caps.revision < DPCD_REV_11 {
            return Ok(());
        }
        let mut value = [0u8; 1];
        self.dpcd_read(DPCD_SET_POWER, &mut value)?;
        value[0] = (value[0] & !DPCD_SET_POWER_MASK) | DPCD_SET_POWER_D0;
        self.dpcd_write(DPCD_SET_POWER, &value)?;
        self.platform.delay_us(1000);
        Ok(())
    }

    fn link_power_down(&mut self, caps: &LinkCaps) -> Result<()> {
        if caps.revision < DPCD_REV_11 {
            return Ok(());
        }
        let mut value = [0u8; 1];
        self.dpcd_read(DPCD_SET_POWER, &mut value)?;
        value[0] = (value[0] & !DPCD_SET_POWER_MASK) | DPCD_SET_POWER_D3;
        self.dpcd_write(DPCD_SET_POWER, &value)?;
        Ok(())
    }

    fn link_disable(&mut self) -> Result<()> {
        let mut result: Result<()> = Ok(());
        if let Some(caps) = self.caps
            && self.tx.raw_hpd()
        {
            if let Err(e) = self.link_power_down(&caps) {
                result = Err(e);
            }
        }
        self.phy_xmit_enable(0);
        if let Err(e) = self.phy.power_off()
            && result.is_ok()
        {
            result = Err(e);
        }
        self.train = None;
        self.link_cfg = None;
        result
    }

    fn video_disable(&self) {
        let cur = self.tx.mmio.read32(DW_DP_VSAMPLE_CTRL);
        self.tx
            .mmio
            .write32(DW_DP_VSAMPLE_CTRL, cur & !VSAMPLE_VIDEO_STREAM_ENABLE);
    }

    fn video_enable(&mut self, mode: &Mode, train: &LinkTrainResult) -> Result<()> {
        let timing = timing_registers(
            mode,
            train.rate_khz,
            train.lanes,
            self.config.pixel_mode,
            RGB888_BPP,
        )?;
        let vsample = (timing.pixel_mode_select << VSAMPLE_PIXEL_MODE_SHIFT)
            | (timing.video_mapping << VSAMPLE_VIDEO_MAPPING_SHIFT);
        self.tx.mmio.write32(DW_DP_VSAMPLE_CTRL, vsample);
        self.tx.mmio.write32(DW_DP_VIDEO_MSA1, timing.video_msa1);
        self.tx.mmio.write32(DW_DP_VIDEO_MSA2, timing.video_msa2);
        self.tx.mmio.write32(DW_DP_VIDEO_MSA3, timing.video_msa3);
        self.tx
            .mmio
            .write32(DW_DP_VINPUT_POLARITY_CTRL, timing.vinput_polarity);
        self.tx.mmio.write32(DW_DP_VIDEO_CONFIG1, timing.video_config1);
        self.tx.mmio.write32(DW_DP_VIDEO_CONFIG2, timing.video_config2);
        self.tx.mmio.write32(DW_DP_VIDEO_CONFIG3, timing.video_config3);
        self.tx.mmio.write32(DW_DP_VIDEO_CONFIG4, timing.video_config4);
        self.tx.mmio.write32(DW_DP_VIDEO_CONFIG5, timing.video_config5);
        self.tx
            .mmio
            .write32(DW_DP_VIDEO_HBLANK_INTERVAL, timing.hblank_interval);
        self.tx
            .mmio
            .write32(DW_DP_VSAMPLE_CTRL, vsample | VSAMPLE_VIDEO_STREAM_ENABLE);
        Ok(())
    }

    fn set_training_pattern(&mut self, pattern: u8) -> Result<()> {
        let scramble_disable = pattern != DP_TRAINING_PATTERN_DISABLE
            && pattern != DP_TRAINING_PATTERN_4;
        self.update_cctl(
            CCTL_SCRAMBLE_DIS,
            if scramble_disable { CCTL_SCRAMBLE_DIS } else { 0 },
        );
        let phy_pattern = match pattern {
            DP_TRAINING_PATTERN_DISABLE => 0u32,
            DP_TRAINING_PATTERN_1 => 1,
            DP_TRAINING_PATTERN_2 => 2,
            DP_TRAINING_PATTERN_3 => 3,
            DP_TRAINING_PATTERN_4 => 4,
            _ => return Err("dp: invalid training pattern"),
        };
        self.update_phyif(PHYIF_CTRL_TPS_SEL_MASK, phy_pattern);
        let mut value = pattern;
        if scramble_disable {
            value |= DP_LINK_SCRAMBLING_DISABLE;
        }
        self.dpcd_write(DPCD_TRAINING_PATTERN_SET, &[value])
    }

    fn reset_train_state(&mut self) {
        self.train_vs = [0; 4];
        self.train_pre = [0; 4];
        self.voltage_max_reached = [false; 4];
        self.pre_max_reached = [false; 4];
        self.clock_recovered = false;
        self.channel_equalized = false;
    }

    fn update_vs_emph(&mut self, lanes: u8) -> Result<()> {
        let lanes = lanes.min(4);
        self.phy
            .set_voltages(lanes, &self.train_vs, &self.train_pre)?;
        let mut buf = [0u8; 4];
        for i in 0..usize::from(lanes) {
            let mut b = (self.train_vs[i] & 0x3) | ((self.train_pre[i] & 0x3) << 3);
            if self.voltage_max_reached[i] {
                b |= DP_TRAIN_MAX_SWING_REACHED;
            }
            if self.pre_max_reached[i] {
                b |= DP_TRAIN_MAX_PRE_EMPHASIS_REACHED;
            }
            buf[i] = b;
        }
        self.dpcd_write(
            DPCD_TRAINING_LANE0_SET,
            &buf[..usize::from(lanes)],
        )
    }

    fn training_clock_recovery_delay_us(&self) -> u32 {
        let rev = self.dpcd.map(|d| d[DPCD_DPCD_REV as usize]).unwrap_or(0);
        if rev >= DPCD_REV_14 {
            return 100;
        }
        let interval = self
            .dpcd
            .map(|d| d[DPCD_TRAINING_AUX_RD_INTERVAL as usize] & 0x7F)
            .unwrap_or(0);
        if interval == 0 {
            100
        } else {
            u32::from(interval) * 4000
        }
    }

    fn training_channel_eq_delay_us(&self) -> u32 {
        let interval = self
            .dpcd
            .map(|d| d[DPCD_TRAINING_AUX_RD_INTERVAL as usize] & 0x7F)
            .unwrap_or(0);
        if interval == 0 {
            400
        } else {
            u32::from(interval) * 4000
        }
    }

    fn apply_adjustments(&mut self, status: &[u8], lanes: u8) -> bool {
        let lanes = lanes.min(4);
        let mut changed = false;
        for lane in 0..lanes {
            let mut v = adjust_request_voltage(status, lane);
            let mut p = adjust_request_pre_emphasis(status, lane);
            if v != self.train_vs[usize::from(lane)] || p != self.train_pre[usize::from(lane)] {
                changed = true;
            }
            if p >= 3 {
                p = 3;
                self.pre_max_reached[usize::from(lane)] = true;
            } else {
                self.pre_max_reached[usize::from(lane)] = false;
            }
            self.train_pre[usize::from(lane)] = p;
            v = v.min(voltage_max_for_pre(p));
            if v >= 3 {
                v = 3;
                self.voltage_max_reached[usize::from(lane)] = true;
            } else {
                self.voltage_max_reached[usize::from(lane)] = false;
            }
            self.train_vs[usize::from(lane)] = v;
        }
        changed
    }

    fn train_clock_recovery(&mut self, lanes: u8) -> Result<()> {
        self.set_training_pattern(DP_TRAINING_PATTERN_1)?;
        let mut same_adjust_tries = 0usize;
        for _ in 0..LINK_TRAIN_MAX_ITERS {
            self.update_vs_emph(lanes)?;
            let delay = self.training_clock_recovery_delay_us();
            self.platform.delay_us(delay);
            let mut status = [0u8; DPCD_LINK_STATUS_SIZE];
            self.dpcd_read(DPCD_LANE0_1_STATUS, &mut status)?;
            if clock_recovery_ok(&status, lanes) {
                self.clock_recovered = true;
                return Ok(());
            }
            let changed = self.apply_adjustments(&status, lanes);
            if !changed {
                same_adjust_tries += 1;
            } else {
                same_adjust_tries = 0;
            }
            if same_adjust_tries == LINK_TRAIN_RETRY_LIMIT {
                break;
            }
        }
        Ok(())
    }

    fn train_channel_equalization(&mut self, lanes: u8, caps: &LinkCaps) -> Result<()> {
        let pattern = if caps.tps4_supported {
            DP_TRAINING_PATTERN_4
        } else if caps.tps3_supported {
            DP_TRAINING_PATTERN_3
        } else {
            DP_TRAINING_PATTERN_2
        };
        self.set_training_pattern(pattern)?;
        for _ in 1..LINK_TRAIN_RETRY_LIMIT {
            self.update_vs_emph(lanes)?;
            let delay = self.training_channel_eq_delay_us();
            self.platform.delay_us(delay);
            let mut status = [0u8; DPCD_LINK_STATUS_SIZE];
            self.dpcd_read(DPCD_LANE0_1_STATUS, &mut status)?;
            if !clock_recovery_ok(&status, lanes) {
                self.clock_recovered = false;
                break;
            }
            if channel_eq_ok(&status, lanes) {
                self.channel_equalized = true;
                break;
            }
            self.apply_adjustments(&status, lanes);
        }
        Ok(())
    }

    fn wait_phy_ready(&mut self) -> Result<()> {
        for _ in 0..PHY_LOCK_POLL_LIMIT {
            let phyif = self.tx.mmio.read32(DW_DP_PHYIF_CTRL);
            let busy = (phyif & PHYIF_CTRL_PHY_BUSY_MASK) != 0;
            if !busy && self.phy.locked() {
                return Ok(());
            }
            self.platform.delay_us(PHY_LOCK_DELAY_US);
        }
        Err("dp: PHY lock timeout")
    }

    fn link_configure(&mut self, rate_khz: u32, lanes: u8, caps: &LinkCaps) -> Result<()> {
        let bw_code = dp_link_rate_bw_code(rate_khz)?;
        self.update_phyif(PHYIF_CTRL_PHY_POWERDOWN_MASK, 3 << 17);
        self.phy.configure(rate_khz, lanes, caps.ssc)?;
        self.update_phyif(PHYIF_CTRL_PHY_LANES_MASK, u32::from(lanes / 2) << 6);
        self.update_phyif(PHYIF_CTRL_PHY_POWERDOWN_MASK, 0);
        self.phy_xmit_enable(lanes);
        self.wait_phy_ready()?;

        let mut link_set = [0u8; 2];
        link_set[0] = bw_code;
        link_set[1] = lanes;
        if caps.enhanced_framing {
            link_set[1] |= DP_LANE_COUNT_ENHANCED_FRAME_EN;
            self.update_cctl(CCTL_ENHANCE_FRAMING_EN, CCTL_ENHANCE_FRAMING_EN);
        } else {
            self.update_cctl(CCTL_ENHANCE_FRAMING_EN, 0);
        }
        self.dpcd_write(DPCD_LINK_BW_SET, &link_set)?;

        let downspread_coding = [
            if caps.ssc { DP_SPREAD_AMP_0_5 } else { 0 },
            if caps.channel_coding {
                DP_SET_ANSI_8B10B
            } else {
                0
            },
        ];
        self.dpcd_write(DPCD_DOWNSPREAD_CTRL, &downspread_coding)?;
        Ok(())
    }

    fn train_link_full(
        &mut self,
        mode: &Mode,
        caps: &LinkCaps,
        initial: &LinkConfig,
    ) -> Result<LinkTrainResult> {
        let mut rate_khz = initial.rate_khz;
        let lanes = initial.lanes;
        loop {
            self.link_configure(rate_khz, lanes, caps)?;
            self.reset_train_state();
            self.train_clock_recovery(lanes)?;
            if self.clock_recovered {
                self.train_channel_equalization(lanes, caps)?;
            }
            if self.clock_recovered && self.channel_equalized {
                let _ = self.set_training_pattern(DP_TRAINING_PATTERN_DISABLE);
                return Ok(LinkTrainResult {
                    rate_khz,
                    lanes,
                    enhanced_framing: caps.enhanced_framing,
                    ssc: caps.ssc,
                    clock_recovered: true,
                    channel_equalized: true,
                    voltage_swing: self.train_vs,
                    pre_emphasis: self.train_pre,
                });
            }
            let _ = self.set_training_pattern(DP_TRAINING_PATTERN_DISABLE);
            let next = DP_LINK_RATES
                .iter()
                .copied()
                .find(|&r| r < rate_khz)
                .ok_or("dp: link training failed")?;
            if !bandwidth_ok(mode, RGB888_BPP, lanes, next) {
                return Err("dp: link training failed, no bandwidth for downgrade");
            }
            rate_khz = next;
        }
    }

    fn enter_safe_mode_with(&mut self, err: &'static str) {
        self.video_disable();
        let _ = self.link_disable();
        if self.clocks_enabled {
            self.platform.disable_clocks();
            self.clocks_enabled = false;
        }
        self.mode = None;
        self.dpms_on = false;
        self.state = DpState::SafeMode;
        self.last_error = Some(err);
        self.hook.safe_mode_entered();
    }

    pub fn enter_safe_mode(&mut self) {
        self.enter_safe_mode_with("dp: safe mode");
    }

    pub fn validate_mode(&self, mode: &Mode) -> Result<()> {
        let edid = self.edid.as_ref().ok_or("dp: no sink edid")?;
        validate_mode(mode, edid)
    }

    pub fn modeset(&mut self, mode: &Mode) -> Result<LinkTrainResult> {
        if self.state == DpState::Suspended {
            return Err("dp: suspended");
        }
        {
            let edid = self.edid.as_ref().ok_or("dp: sink not probed")?;
            validate_mode(mode, edid)?;
        }
        let caps = self.caps.ok_or("dp: sink not probed")?;
        let link = negotiate_link(
            &caps,
            self.config.max_link_rate_khz,
            self.phy.max_link_rate_khz(),
            self.phy.max_lanes(),
            self.config.lanes,
        )?;
        if !bandwidth_ok(mode, RGB888_BPP, link.lanes, link.rate_khz) {
            return Err("dp: mode exceeds DP link bandwidth");
        }
        self.desired_mode = Some(*mode);
        let result = (|| -> Result<LinkTrainResult> {
            self.enable_hw_path()?;
            self.phy.power_on()?;
            self.link_power_up(&caps)?;
            let train = self.train_link_full(mode, &caps, &link)?;
            self.video_enable(mode, &train)?;
            Ok(train)
        })();
        match result {
            Ok(train) => {
                self.train = Some(train);
                self.link_cfg = Some((train.rate_khz, train.lanes));
                self.mode = Some(*mode);
                self.dpms_on = true;
                self.state = DpState::Active;
                if let Err(e) = self.hook.mode_committed(mode) {
                    self.enter_safe_mode_with(e);
                    return Err(e);
                }
                self.last_error = None;
                Ok(train)
            }
            Err(e) => {
                self.enter_safe_mode_with(e);
                Err(e)
            }
        }
    }

    fn disconnect_cleanup(&mut self) {
        if matches!(self.state, DpState::Active | DpState::DpmsOff) {
            self.video_disable();
            let _ = self.link_disable();
            self.hook.mode_cleared();
        }
        if self.clocks_enabled {
            self.platform.disable_clocks();
            self.clocks_enabled = false;
        }
        self.dpcd = None;
        self.caps = None;
        self.edid = None;
        self.edid_raw = None;
        self.mode = None;
        self.desired_mode = None;
        self.train = None;
        self.link_cfg = None;
        self.dpms_on = false;
        self.resume_mode = None;
        self.resume_was_active = false;
        self.resume_was_dpms_off = false;
        self.state = DpState::Disconnected;
    }

    pub fn clear_output(&mut self) -> Result<()> {
        if matches!(self.state, DpState::Active | DpState::DpmsOff) {
            self.video_disable();
            let _ = self.link_disable();
            self.hook.mode_cleared();
        }
        if self.clocks_enabled {
            self.platform.disable_clocks();
            self.clocks_enabled = false;
        }
        self.mode = None;
        self.dpms_on = false;
        if !self.tx.raw_hpd() {
            self.dpcd = None;
            self.caps = None;
            self.edid = None;
            self.edid_raw = None;
            self.desired_mode = None;
            self.state = DpState::Disconnected;
        } else if self.edid.is_some() {
            self.state = DpState::EdidReady;
        } else {
            self.state = DpState::Connected;
        }
        Ok(())
    }

    pub fn poll_hotplug(&mut self, now_ns: u64) -> Result<Option<DpHpdEvent>> {
        if self.state == DpState::Suspended {
            return Ok(None);
        }
        let raw = self.tx.raw_hpd();
        let Some(stable) = self.debounce.update(raw, now_ns) else {
            return Ok(None);
        };
        if stable {
            match self.probe_sink() {
                Ok(()) => Ok(Some(DpHpdEvent::Connected)),
                Err(e) => {
                    self.enter_safe_mode_with(e);
                    Err(e)
                }
            }
        } else {
            self.disconnect_cleanup();
            Ok(Some(DpHpdEvent::Disconnected))
        }
    }

    pub fn reprobe(&mut self) -> Result<ReprobeOutcome> {
        if self.state == DpState::Suspended {
            return Err("dp: suspended");
        }
        if !self.tx.raw_hpd() {
            let was_active = matches!(self.state, DpState::Active | DpState::DpmsOff);
            self.disconnect_cleanup();
            return Ok(ReprobeOutcome {
                edid_changed: false,
                was_active,
                connected: false,
            });
        }
        let old = self.edid_raw.clone();
        let was_active = matches!(self.state, DpState::Active | DpState::DpmsOff);
        if let Err(e) = self.probe_sink() {
            self.enter_safe_mode_with(e);
            return Err(e);
        }
        let changed = old.as_deref() != self.edid_raw.as_deref();
        if changed && was_active {
            self.video_disable();
            let _ = self.link_disable();
            if self.clocks_enabled {
                self.platform.disable_clocks();
                self.clocks_enabled = false;
            }
            self.mode = None;
            self.dpms_on = false;
            self.state = DpState::EdidReady;
            self.hook.mode_cleared();
        } else if !was_active {
            self.state = DpState::EdidReady;
        }
        Ok(ReprobeOutcome {
            edid_changed: changed,
            was_active,
            connected: true,
        })
    }

    pub fn handle_hpd_interrupt(&mut self, now_ns: u64) -> Result<Option<DpHpdEvent>> {
        if self.state == DpState::Suspended {
            return Ok(None);
        }
        let status = self.tx.hpd_status();
        let pending = status & (HPD_IRQ | HPD_HOT_PLUG | HPD_HOT_UNPLUG);
        if pending == 0 {
            return Ok(None);
        }
        self.tx.clear_hpd_bits(pending);
        if pending & (HPD_HOT_PLUG | HPD_HOT_UNPLUG) != 0 {
            return self.poll_hotplug(now_ns);
        }
        if pending & HPD_IRQ != 0 {
            if self.state == DpState::Active {
                let lanes = self
                    .link_cfg
                    .map(|(_, lanes)| lanes)
                    .unwrap_or(self.config.lanes);
                let mut status = [0u8; DPCD_LINK_STATUS_SIZE];
                if let Err(e) = self.dpcd_read(DPCD_LANE0_1_STATUS, &mut status) {
                    self.enter_safe_mode_with(e);
                    return Err(e);
                }
                if !channel_eq_ok(&status, lanes) {
                    let mode = self.mode.ok_or("dp: no active mode")?;
                    self.modeset(&mode)?;
                    return Ok(Some(DpHpdEvent::Retrained));
                }
                let outcome = self.reprobe()?;
                if outcome.edid_changed {
                    return Ok(Some(DpHpdEvent::EdidChanged));
                }
            } else if self.tx.raw_hpd() {
                let outcome = self.reprobe()?;
                if outcome.edid_changed {
                    return Ok(Some(DpHpdEvent::EdidChanged));
                }
            }
        }
        Ok(None)
    }

    pub fn recover(&mut self, mode: Option<&Mode>) -> Result<()> {
        if self.state == DpState::Suspended {
            return Err("dp: suspended");
        }
        if !self.tx.raw_hpd() {
            self.disconnect_cleanup();
            return Err("dp: no hotplug");
        }
        if let Err(e) = self.probe_sink() {
            self.enter_safe_mode_with(e);
            return Err(e);
        }
        let target = match mode {
            Some(mode) => *mode,
            None => {
                let picked = self
                    .desired_mode
                    .or_else(|| self.edid.as_ref().and_then(edid::select_initial_mode));
                match picked {
                    Some(mode) => mode,
                    None => {
                        let err = "dp: no recovery mode";
                        self.enter_safe_mode_with(err);
                        return Err(err);
                    }
                }
            }
        };
        self.modeset(&target)?;
        Ok(())
    }

    pub fn set_dpms(&mut self, on: bool) -> Result<()> {
        if self.state == DpState::Suspended {
            return Err("dp: suspended");
        }
        if on {
            if self.state == DpState::Active && self.dpms_on {
                return Ok(());
            }
            if self.state == DpState::DpmsOff {
                let mode = self.mode.ok_or("dp: no mode for dpms on")?;
                self.modeset(&mode)?;
                return Ok(());
            }
            if self.state == DpState::SafeMode {
                return Err("dp: safe mode");
            }
            self.dpms_on = true;
            Ok(())
        } else {
            if self.state == DpState::Active {
                self.video_disable();
                if let Err(e) = self.link_disable() {
                    self.enter_safe_mode_with(e);
                    return Err(e);
                }
                self.state = DpState::DpmsOff;
                self.dpms_on = false;
                self.hook.dpms_changed(false);
            } else if self.state != DpState::DpmsOff {
                self.dpms_on = false;
            }
            Ok(())
        }
    }

    pub fn suspend(&mut self) -> Result<()> {
        if self.state == DpState::Suspended {
            return Ok(());
        }
        self.resume_mode = self.mode;
        self.resume_was_active = self.state == DpState::Active;
        self.resume_was_dpms_off = self.state == DpState::DpmsOff;
        if matches!(self.state, DpState::Active | DpState::DpmsOff) {
            self.video_disable();
            let _ = self.link_disable();
            self.hook.mode_cleared();
        }
        if self.clocks_enabled {
            self.platform.disable_clocks();
            self.clocks_enabled = false;
        }
        self.mode = None;
        self.dpms_on = false;
        self.state = DpState::Suspended;
        self.hook.dpms_changed(false);
        Ok(())
    }

    pub fn resume(&mut self, now_ns: u64) -> Result<()> {
        if self.state != DpState::Suspended {
            return Err("dp: not suspended");
        }
        if let Err(e) = self.enable_hw_path() {
            self.enter_safe_mode_with(e);
            return Err(e);
        }
        let raw = self.tx.raw_hpd();
        self.debounce.reset(raw, now_ns);
        let resume_mode = self.resume_mode.take();
        let was_active = self.resume_was_active;
        let was_dpms_off = self.resume_was_dpms_off;
        self.resume_was_active = false;
        self.resume_was_dpms_off = false;
        if !raw {
            self.disconnect_cleanup();
            return Ok(());
        }
        if let Err(e) = self.probe_sink() {
            self.enter_safe_mode_with(e);
            return Err(e);
        }
        match (resume_mode, was_active, was_dpms_off) {
            (Some(mode), true, _)
                if self.edid.as_ref().is_some_and(|edid| edid.supports_mode(&mode)) =>
            {
                self.modeset(&mode)?;
                Ok(())
            }
            (Some(mode), _, true)
                if self.edid.as_ref().is_some_and(|edid| edid.supports_mode(&mode)) =>
            {
                self.mode = Some(mode);
                self.state = DpState::DpmsOff;
                self.dpms_on = false;
                Ok(())
            }
            _ => {
                self.mode = None;
                self.state = DpState::EdidReady;
                self.dpms_on = true;
                Ok(())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dual-output coordination (companion VOP2/HDMI path + secondary DP).
// ---------------------------------------------------------------------------

pub trait DpOutputControl {
    fn apply_mode(&mut self, mode: &Mode) -> Result<()>;
    fn set_output_dpms(&mut self, on: bool) -> Result<()>;
    fn active_mode(&self) -> Option<Mode>;
    fn is_output_active(&self) -> bool;
    fn recover_output(&mut self, mode: Option<&Mode>) -> Result<()>;
}

impl<M: DpMmio, P: DpPlatform, Y: DpPhy, H: DpDisplayHook> DpOutputControl
    for DpDisplay<M, P, Y, H>
{
    fn apply_mode(&mut self, mode: &Mode) -> Result<()> {
        self.modeset(mode).map(|_| ())
    }

    fn set_output_dpms(&mut self, on: bool) -> Result<()> {
        self.set_dpms(on)
    }

    fn active_mode(&self) -> Option<Mode> {
        DpDisplay::active_mode(self).copied()
    }

    fn is_output_active(&self) -> bool {
        DpDisplay::is_active(self)
    }

    fn recover_output(&mut self, mode: Option<&Mode>) -> Result<()> {
        self.recover(mode)
    }
}

pub trait CompanionDisplay {
    fn configure_vop2_hdmi(&mut self, mode: &Mode) -> Result<()>;
    fn set_hdmi_dpms(&mut self, on: bool) -> Result<()>;
    fn companion_mode(&self) -> Option<Mode>;
    fn companion_active(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DualOutputModes {
    pub primary: Option<Mode>,
    pub secondary: Option<Mode>,
    pub primary_on: bool,
    pub secondary_on: bool,
}

pub struct DualOutputCoordinator<C: CompanionDisplay> {
    companion: C,
    primary: Option<Mode>,
    secondary: Option<Mode>,
    primary_on: bool,
    secondary_on: bool,
}

impl<C: CompanionDisplay> DualOutputCoordinator<C> {
    pub const fn new(companion: C) -> Self {
        Self {
            companion,
            primary: None,
            secondary: None,
            primary_on: false,
            secondary_on: false,
        }
    }

    pub fn companion(&self) -> &C {
        &self.companion
    }

    pub fn companion_mut(&mut self) -> &mut C {
        &mut self.companion
    }

    pub fn modes(&self) -> DualOutputModes {
        DualOutputModes {
            primary: self.primary,
            secondary: self.secondary,
            primary_on: self.primary_on,
            secondary_on: self.secondary_on,
        }
    }

    pub fn set_primary_mode(&mut self, mode: Mode) -> Result<()> {
        self.companion.configure_vop2_hdmi(&mode)?;
        self.primary = Some(mode);
        self.primary_on = true;
        Ok(())
    }

    pub fn set_secondary_mode<D: DpOutputControl>(
        &mut self,
        mode: Mode,
        dp: &mut D,
    ) -> Result<()> {
        dp.apply_mode(&mode)?;
        self.secondary = Some(mode);
        self.secondary_on = true;
        Ok(())
    }

    pub fn set_primary_dpms(&mut self, on: bool) -> Result<()> {
        self.companion.set_hdmi_dpms(on)?;
        self.primary_on = on;
        Ok(())
    }

    pub fn set_secondary_dpms<D: DpOutputControl>(&mut self, on: bool, dp: &mut D) -> Result<()> {
        dp.set_output_dpms(on)?;
        self.secondary_on = on;
        Ok(())
    }

    pub fn recover_secondary<D: DpOutputControl>(
        &mut self,
        mode: Option<&Mode>,
        dp: &mut D,
    ) -> Result<()> {
        dp.recover_output(mode)?;
        self.secondary = dp.active_mode();
        self.secondary_on = dp.is_output_active();
        Ok(())
    }

    pub fn secondary_disconnected(&mut self) {
        self.secondary = None;
        self.secondary_on = false;
    }
}

// ---------------------------------------------------------------------------
// USBDP combo PHY helpers (phy-rockchip-usbdp.c).
// ---------------------------------------------------------------------------

pub fn usbdp_link_bw_code(rate_khz: u32) -> Result<u32> {
    match rate_khz {
        LINK_RATE_RBR_KHZ => Ok(0),
        LINK_RATE_HBR_KHZ => Ok(1),
        LINK_RATE_HBR2_KHZ => Ok(2),
        LINK_RATE_HBR3_KHZ => Ok(3),
        _ => Err("dp: unsupported usbdp link rate"),
    }
}

pub fn usbdp_lane_mux_value(lane_sel: &[u8], aux_invert: bool) -> Result<u32> {
    if !matches!(lane_sel.len(), 1 | 2 | 4) {
        return Err("dp: invalid usbdp lane mux count");
    }
    let mut seen = 0u8;
    let mut lower = 0u32;
    for (i, &lane) in lane_sel.iter().enumerate() {
        if lane > 3 {
            return Err("dp: usbdp lane out of range");
        }
        if seen & (1 << lane) != 0 {
            return Err("dp: duplicate usbdp lane");
        }
        seen |= 1 << lane;
        lower |= u32::from(lane) << (2 * i);
    }
    let mut value = (USBDP_DP_LANE_SEL_ALL << 16) | lower;
    let aux = u32::from(aux_invert);
    value |= (USBDP_DP_AUX_DIN_SEL << 16) | ((aux << 9) & USBDP_DP_AUX_DIN_SEL);
    value |= (USBDP_DP_AUX_DOUT_SEL << 16) | ((aux << 8) & USBDP_DP_AUX_DOUT_SEL);
    Ok(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbdpTxDrive {
    pub reg0204: u8,
    pub reg0205: u8,
    pub reg0206: u8,
    pub reg0207: u8,
}

const USBDP_DRIVE_ZERO: UsbdpTxDrive = UsbdpTxDrive {
    reg0204: 0,
    reg0205: 0,
    reg0206: 0,
    reg0207: 0,
};

const USBDP_DRIVE_RBR_HBR: [[UsbdpTxDrive; 4]; 4] = [
    [
        UsbdpTxDrive { reg0204: 0x20, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x26, reg0205: 0x14, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x29, reg0205: 0x18, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x1c, reg0206: 0x43, reg0207: 0xe7 },
    ],
    [
        UsbdpTxDrive { reg0204: 0x23, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2a, reg0205: 0x17, reg0206: 0x43, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x1a, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x27, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x17, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x29, reg0205: 0x10, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
];

const USBDP_DRIVE_HBR2: [[UsbdpTxDrive; 4]; 4] = [
    [
        UsbdpTxDrive { reg0204: 0x21, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x26, reg0205: 0x14, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x26, reg0205: 0x16, reg0206: 0x43, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x2a, reg0205: 0x19, reg0206: 0x43, reg0207: 0xe7 },
    ],
    [
        UsbdpTxDrive { reg0204: 0x24, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2a, reg0205: 0x17, reg0206: 0x43, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x1a, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x28, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x17, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x28, reg0205: 0x10, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
];

const USBDP_DRIVE_HBR3: [[UsbdpTxDrive; 4]; 4] = [
    [
        UsbdpTxDrive { reg0204: 0x21, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x26, reg0205: 0x14, reg0206: 0x42, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x26, reg0205: 0x16, reg0206: 0x43, reg0207: 0xe5 },
        UsbdpTxDrive { reg0204: 0x29, reg0205: 0x18, reg0206: 0x43, reg0207: 0xe7 },
    ],
    [
        UsbdpTxDrive { reg0204: 0x24, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2a, reg0205: 0x18, reg0206: 0x43, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x1b, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x27, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe7 },
        UsbdpTxDrive { reg0204: 0x2b, reg0205: 0x18, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
    [
        UsbdpTxDrive { reg0204: 0x28, reg0205: 0x10, reg0206: 0x43, reg0207: 0xe7 },
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
        USBDP_DRIVE_ZERO,
    ],
];

pub fn usbdp_dp_tx_drive(rate_khz: u32, voltage: u8, pre_emphasis: u8) -> Result<UsbdpTxDrive> {
    let table = match rate_khz {
        LINK_RATE_RBR_KHZ | LINK_RATE_HBR_KHZ => &USBDP_DRIVE_RBR_HBR,
        LINK_RATE_HBR2_KHZ => &USBDP_DRIVE_HBR2,
        LINK_RATE_HBR3_KHZ => &USBDP_DRIVE_HBR3,
        _ => return Err("dp: unsupported link rate"),
    };
    if voltage > 3 || pre_emphasis > 3 || voltage + pre_emphasis > 3 {
        return Err("dp: invalid swing/pre-emphasis combination");
    }
    Ok(table[usize::from(voltage)][usize::from(pre_emphasis)])
}
