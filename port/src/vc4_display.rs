//! BCM2711 VC4 display pipeline driver: HVS, PixelValve, and dual HDMI.

use alloc::vec::Vec;

use crate::Result;

pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: Mmio32 + ?Sized> Mmio32 for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

// BCM2711 VC4 peripheral physical bases.
pub const HVS_BASE: usize = 0xFE40_0000;
pub const HVS_DLIST_BASE: usize = 0xFE40_4000;
pub const HVS_DLIST_OFFSET: usize = HVS_DLIST_BASE - HVS_BASE;
pub const HVS_DLIST_WORDS: usize = 4096;

pub const PV0_BASE: usize = 0xFE20_6000;
pub const PV1_BASE: usize = 0xFE20_7000;
pub const PV2_BASE: usize = 0xFE20_A000;
pub const PV3_BASE: usize = 0xFEC1_2000;
pub const PV4_BASE: usize = 0xFE21_6000;

pub const HDMI0_BASE: usize = 0xFEF0_0700;
pub const HDMI1_BASE: usize = 0xFEF0_5700;
pub const HDMI0_RAM_BASE: usize = 0xFEF0_1B00;
pub const HDMI1_RAM_BASE: usize = 0xFEF0_6B00;
pub const HDMI0_DDC_BASE: usize = 0xFEF0_4500;
pub const HDMI1_DDC_BASE: usize = 0xFEF0_9500;

// ---------------------------------------------------------------------------
// HVS (Hardware Video Scaler + Display List SRAM)
// ---------------------------------------------------------------------------

pub const HVS_NUM_CHANNELS: usize = 3;
pub const HVS_PLANE_WORDS: usize = 6;
pub const HVS_MAX_COORD: u16 = 0x0FFF;

pub const SCALER_DISPCTRL: usize = 0x00;
pub const SCALER_DISPSTAT: usize = 0x04;
pub const SCALER_DISPID: usize = 0x08;
pub const SCALER_DISPLIST0: usize = 0x20;
pub const SCALER_DISPLIST1: usize = 0x24;
pub const SCALER_DISPLIST2: usize = 0x28;
pub const SCALER_DISPLACT0: usize = 0x30;
pub const SCALER_DISPLACT1: usize = 0x34;
pub const SCALER_DISPLACT2: usize = 0x38;
pub const SCALER_DISPCTRL0: usize = 0x40;
pub const SCALER_DISPBKGND0: usize = 0x44;
pub const SCALER_DISPSTAT0: usize = 0x48;
pub const SCALER_DISPBASE0: usize = 0x4C;
pub const SCALER_DISPCTRL1: usize = 0x50;
pub const SCALER_DISPBKGND1: usize = 0x54;
pub const SCALER_DISPSTAT1: usize = 0x58;
pub const SCALER_DISPBASE1: usize = 0x5C;
pub const SCALER_DISPCTRL2: usize = 0x60;
pub const SCALER_DISPBKGND2: usize = 0x64;
pub const SCALER_DISPSTAT2: usize = 0x68;
pub const SCALER_DISPBASE2: usize = 0x6C;

pub const SCALER_DISPCTRL_ENABLE: u32 = 1 << 31;
pub const SCALER_DISPCTRL_DSPEIEOF_SHIFT: u32 = 8;
pub const SCALER_DISPSTAT_IRQDISP_SHIFT: u32 = 8;

pub const SCALER_DISPCTRLX_ENABLE: u32 = 1 << 31;
pub const SCALER_DISPCTRLX_RESET: u32 = 1 << 30;
pub const SCALER_DISPCTRLX_ONESHOT: u32 = 1 << 29;
pub const SCALER_DISPCTRLX_WIDTH_SHIFT: u32 = 16;
pub const SCALER_DISPCTRLX_DIM_MAX: u16 = 0x1FFF;

pub const SCALER_DISPBKGND_AUTOHS: u32 = 1 << 31;
pub const SCALER_DISPBKGND_INTERLACE: u32 = 1 << 30;
pub const SCALER_DISPBKGND_GAMMA: u32 = 1 << 29;
pub const SCALER_DISPBKGND_FILL: u32 = 1 << 24;
pub const SCALER_DISPBKGND_RGB_MASK: u32 = 0x00FF_FFFF;

pub const SCALER_DISPSTATX_MODE_SHIFT: u32 = 30;
pub const SCALER_DISPSTATX_FULL: u32 = 1 << 29;
pub const SCALER_DISPSTATX_EMPTY: u32 = 1 << 28;
pub const SCALER_DISPSTATX_FRAME_COUNT_SHIFT: u32 = 12;
pub const SCALER_DISPSTATX_FRAME_COUNT_MASK: u32 = 0x3F;
pub const SCALER_DISPSTATX_LINE_MASK: u32 = 0x0FFF;

// Display list control word bits.
pub const SCALER_CTL0_END: u32 = 1 << 31;
pub const SCALER_CTL0_VALID: u32 = 1 << 30;
pub const SCALER_CTL0_SIZE_SHIFT: u32 = 24;
pub const SCALER_CTL0_ALPHA_MODE_SHIFT: u32 = 18;
pub const SCALER_CTL0_ORDER_SHIFT: u32 = 13;
pub const SCALER_CTL0_HFLIP: u32 = 1 << 12;
pub const SCALER_CTL0_VFLIP: u32 = 1 << 11;
pub const SCALER_CTL0_UNITY: u32 = 1 << 4;

pub const SCALER_CTL0_ORDER_RGBA: u32 = 0;
pub const SCALER_CTL0_ORDER_BGRA: u32 = 1;
pub const SCALER_CTL0_ORDER_ARGB: u32 = 2;
pub const SCALER_CTL0_ORDER_ABGR: u32 = 3;

pub const SCALER_CTL0_FORMAT_RGB565: u32 = 4;
pub const SCALER_CTL0_FORMAT_RGBA8888: u32 = 7;

pub const SCALER_POS0_FIXED_ALPHA_SHIFT: u32 = 24;
pub const SCALER_POS0_START_Y_SHIFT: u32 = 12;

pub const SCALER_POS2_ALPHA_MODE_SHIFT: u32 = 30;
pub const SCALER_POS2_ALPHA_PREMULT: u32 = 1 << 29;
pub const SCALER_POS2_ALPHA_MIX: u32 = 1 << 28;
pub const SCALER_POS2_HEIGHT_SHIFT: u32 = 16;

pub const fn scaler_displist(ch: usize) -> usize {
    SCALER_DISPLIST0 + ch * 4
}

pub const fn scaler_dispctrl(ch: usize) -> usize {
    SCALER_DISPCTRL0 + ch * 0x10
}

pub const fn scaler_dispbkgnd(ch: usize) -> usize {
    SCALER_DISPBKGND0 + ch * 0x10
}

pub const fn scaler_dispstat(ch: usize) -> usize {
    SCALER_DISPSTAT0 + ch * 0x10
}

pub const fn scaler_eof_irq_bit(ch: usize) -> u32 {
    1u32 << (SCALER_DISPSTAT_IRQDISP_SHIFT + ch as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Xrgb8888,
    Argb8888,
    Rgb565,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> u16 {
        match self {
            Self::Xrgb8888 | Self::Argb8888 => 4,
            Self::Rgb565 => 2,
        }
    }

    pub const fn hvs_format(self) -> u32 {
        match self {
            Self::Xrgb8888 | Self::Argb8888 => SCALER_CTL0_FORMAT_RGBA8888,
            Self::Rgb565 => SCALER_CTL0_FORMAT_RGB565,
        }
    }

    pub const fn hvs_order(self) -> u32 {
        match self {
            Self::Xrgb8888 | Self::Argb8888 => SCALER_CTL0_ORDER_ABGR,
            Self::Rgb565 => SCALER_CTL0_ORDER_RGBA,
        }
    }

    pub const fn default_alpha_mode(self) -> AlphaMode {
        match self {
            Self::Argb8888 => AlphaMode::Pipeline,
            Self::Xrgb8888 | Self::Rgb565 => AlphaMode::Fixed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AlphaMode {
    Pipeline = 0,
    Fixed = 1,
    FixedNonZero = 2,
    FixedOver0x07 = 3,
}

impl AlphaMode {
    pub const fn bits(self) -> u32 {
        self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvsPlane {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub format: PixelFormat,
    pub alpha_mode: AlphaMode,
    pub fixed_alpha: u8,
    pub premult: bool,
    pub fb_addr: u32,
    pub pitch: u32,
}

impl HvsPlane {
    pub const fn new(
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        format: PixelFormat,
        fb_addr: u32,
        pitch: u32,
    ) -> Self {
        Self {
            x,
            y,
            width,
            height,
            format,
            alpha_mode: format.default_alpha_mode(),
            fixed_alpha: 0xFF,
            premult: false,
            fb_addr,
            pitch,
        }
    }

    pub fn encode(&self) -> Result<[u32; HVS_PLANE_WORDS]> {
        if self.width == 0 || self.height == 0 {
            return Err("vc4 hvs: zero plane dimension");
        }
        if self.x > HVS_MAX_COORD
            || self.y > HVS_MAX_COORD
            || self.width > HVS_MAX_COORD
            || self.height > HVS_MAX_COORD
        {
            return Err("vc4 hvs: plane coordinate or size out of range");
        }
        let min_pitch = u32::from(self.width) * u32::from(self.format.bytes_per_pixel());
        if self.pitch < min_pitch || self.pitch > 0xFFFF {
            return Err("vc4 hvs: invalid plane pitch");
        }

        let ctl0 = SCALER_CTL0_VALID
            | ((HVS_PLANE_WORDS as u32) << SCALER_CTL0_SIZE_SHIFT)
            | (self.alpha_mode.bits() << SCALER_CTL0_ALPHA_MODE_SHIFT)
            | (self.format.hvs_order() << SCALER_CTL0_ORDER_SHIFT)
            | SCALER_CTL0_UNITY
            | self.format.hvs_format();
        let pos0 = (u32::from(self.fixed_alpha) << SCALER_POS0_FIXED_ALPHA_SHIFT)
            | (u32::from(self.y) << SCALER_POS0_START_Y_SHIFT)
            | u32::from(self.x);
        let pos2 = (self.alpha_mode.bits() << SCALER_POS2_ALPHA_MODE_SHIFT)
            | if self.premult { SCALER_POS2_ALPHA_PREMULT } else { 0 }
            | (u32::from(self.height) << SCALER_POS2_HEIGHT_SHIFT)
            | u32::from(self.width);
        let pos3 = 0u32;
        let ptr0 = self.fb_addr;
        let pitch0 = self.pitch & 0xFFFF;

        Ok([ctl0, pos0, pos2, pos3, ptr0, pitch0])
    }
}

#[derive(Debug, Default, Clone)]
pub struct DlistBuilder {
    words: Vec<u32>,
    planes: usize,
}

impl DlistBuilder {
    pub const fn new() -> Self {
        Self { words: Vec::new(), planes: 0 }
    }

    pub fn push_plane(&mut self, plane: &HvsPlane) -> Result<&mut Self> {
        let encoded = plane.encode()?;
        if self.words.len() + HVS_PLANE_WORDS + 1 > HVS_DLIST_WORDS {
            return Err("vc4 hvs: display list exceeds SRAM capacity");
        }
        self.words.extend_from_slice(&encoded);
        self.planes += 1;
        Ok(self)
    }

    pub fn plane_count(&self) -> usize {
        self.planes
    }

    pub fn finish(mut self) -> Vec<u32> {
        self.words.push(SCALER_CTL0_END);
        self.words
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvsChannelStatus {
    pub mode: u8,
    pub full: bool,
    pub empty: bool,
    pub frame_count: u8,
    pub line: u16,
}

pub struct Hvs<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> Hvs<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    fn validate_channel(ch: usize) -> Result<()> {
        if ch >= HVS_NUM_CHANNELS {
            return Err("vc4 hvs: channel out of range");
        }
        Ok(())
    }

    pub fn enable(&self) {
        let ctrl = self.mmio.read32(SCALER_DISPCTRL);
        self.mmio.write32(SCALER_DISPCTRL, ctrl | SCALER_DISPCTRL_ENABLE);
    }

    pub fn configure_channel(
        &self,
        ch: usize,
        width: u16,
        height: u16,
        bkgnd_rgb: u32,
        fill_bkgnd: bool,
    ) -> Result<()> {
        Self::validate_channel(ch)?;
        if width == 0
            || height == 0
            || width > SCALER_DISPCTRLX_DIM_MAX
            || height > SCALER_DISPCTRLX_DIM_MAX
        {
            return Err("vc4 hvs: channel dimensions out of range");
        }
        let bkgnd = (bkgnd_rgb & SCALER_DISPBKGND_RGB_MASK)
            | if fill_bkgnd { SCALER_DISPBKGND_FILL } else { 0 };
        self.mmio.write32(scaler_dispbkgnd(ch), bkgnd);
        let ctrl = SCALER_DISPCTRLX_ENABLE
            | (u32::from(width) << SCALER_DISPCTRLX_WIDTH_SHIFT)
            | u32::from(height);
        self.mmio.write32(scaler_dispctrl(ch), ctrl);
        Ok(())
    }

    pub fn disable_channel(&self, ch: usize) -> Result<()> {
        Self::validate_channel(ch)?;
        self.mmio.write32(scaler_dispctrl(ch), SCALER_DISPCTRLX_RESET);
        Ok(())
    }

    pub fn write_dlist(&self, word_offset: u32, words: &[u32]) -> Result<()> {
        let start = word_offset as usize;
        let end = start.checked_add(words.len()).ok_or("vc4 hvs: dlist offset overflow")?;
        if end > HVS_DLIST_WORDS {
            return Err("vc4 hvs: dlist out of SRAM bounds");
        }
        for (i, &word) in words.iter().enumerate() {
            self.mmio.write32(HVS_DLIST_OFFSET + (start + i) * 4, word);
        }
        Ok(())
    }

    pub fn set_channel_dlist(&self, ch: usize, word_offset: u32) -> Result<()> {
        Self::validate_channel(ch)?;
        if (word_offset as usize) >= HVS_DLIST_WORDS {
            return Err("vc4 hvs: dlist head pointer out of bounds");
        }
        self.mmio.write32(scaler_displist(ch), word_offset);
        Ok(())
    }

    pub fn commit_dlist(&self, ch: usize, word_offset: u32, words: &[u32]) -> Result<()> {
        Self::validate_channel(ch)?;
        if words.last() != Some(&SCALER_CTL0_END) {
            return Err("vc4 hvs: dlist missing END sentinel");
        }
        self.write_dlist(word_offset, words)?;
        self.set_channel_dlist(ch, word_offset)
    }

    pub fn channel_status(&self, ch: usize) -> Result<HvsChannelStatus> {
        Self::validate_channel(ch)?;
        let raw = self.mmio.read32(scaler_dispstat(ch));
        Ok(HvsChannelStatus {
            mode: ((raw >> SCALER_DISPSTATX_MODE_SHIFT) & 0x3) as u8,
            full: raw & SCALER_DISPSTATX_FULL != 0,
            empty: raw & SCALER_DISPSTATX_EMPTY != 0,
            frame_count: ((raw >> SCALER_DISPSTATX_FRAME_COUNT_SHIFT)
                & SCALER_DISPSTATX_FRAME_COUNT_MASK) as u8,
            line: (raw & SCALER_DISPSTATX_LINE_MASK) as u16,
        })
    }

    pub fn enable_eof_irq(&self, ch: usize, enable: bool) -> Result<()> {
        Self::validate_channel(ch)?;
        let bit = 1u32 << (SCALER_DISPCTRL_DSPEIEOF_SHIFT + ch as u32);
        let old = self.mmio.read32(SCALER_DISPCTRL);
        let next = if enable { old | bit } else { old & !bit };
        self.mmio.write32(SCALER_DISPCTRL, next);
        Ok(())
    }

    pub fn eof_irq_pending(&self, ch: usize) -> Result<bool> {
        Self::validate_channel(ch)?;
        Ok(self.mmio.read32(SCALER_DISPSTAT) & scaler_eof_irq_bit(ch) != 0)
    }

    pub fn ack_eof_irq(&self, ch: usize) -> Result<()> {
        Self::validate_channel(ch)?;
        self.mmio.write32(SCALER_DISPSTAT, scaler_eof_irq_bit(ch));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// PixelValve (PV0..4) + CEA Video Modes
// ---------------------------------------------------------------------------

pub const PV_CONTROL: usize = 0x00;
pub const PV_V_CONTROL: usize = 0x04;
pub const PV_VSYNCD_EVEN: usize = 0x08;
pub const PV_HORZA: usize = 0x0C;
pub const PV_HORZB: usize = 0x10;
pub const PV_VERTA: usize = 0x14;
pub const PV_VERTB: usize = 0x18;
pub const PV_VERTA_EVEN: usize = 0x1C;
pub const PV_VERTB_EVEN: usize = 0x20;
pub const PV_INTEN: usize = 0x24;
pub const PV_INTSTAT: usize = 0x28;
pub const PV_STAT: usize = 0x2C;
pub const PV_HACT_ACT: usize = 0x30;

pub const PV_CONTROL_EN: u32 = 1 << 0;
pub const PV_CONTROL_FIFO_CLR: u32 = 1 << 1;
pub const PV_CONTROL_CLK_SELECT_SHIFT: u32 = 2;
pub const PV_CONTROL_CLK_MUX_EN: u32 = 1 << 6;
pub const PV_CONTROL_WAIT_HSTART: u32 = 1 << 13;

pub const PV_VCONTROL_VIDEN: u32 = 1 << 0;
pub const PV_VCONTROL_CONTINUOUS: u32 = 1 << 1;
pub const PV_VCONTROL_INTERLACE: u32 = 1 << 4;

pub const PV_INT_HSYNC_START: u32 = 1 << 0;
pub const PV_INT_HBP_START: u32 = 1 << 1;
pub const PV_INT_HACT_START: u32 = 1 << 2;
pub const PV_INT_HFP_START: u32 = 1 << 3;
pub const PV_INT_VSYNC_START: u32 = 1 << 4;
pub const PV_INT_VBP_START: u32 = 1 << 5;
pub const PV_INT_VACT_START: u32 = 1 << 6;
pub const PV_INT_VFP_START: u32 = 1 << 7;
pub const PV_INT_VFP_END: u32 = 1 << 8;
pub const PV_INT_IDLE: u32 = 1 << 9;
pub const PV_INT_VSYNC_MASK: u32 = PV_INT_VFP_START | PV_INT_VSYNC_START;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoMode {
    pub pixel_clock_khz: u32,
    pub hactive: u16,
    pub hfp: u16,
    pub hsync: u16,
    pub hbp: u16,
    pub vactive: u16,
    pub vfp: u16,
    pub vsync: u16,
    pub vbp: u16,
    pub hsync_pos: bool,
    pub vsync_pos: bool,
    pub vic: u8,
}

impl VideoMode {
    pub const MODE_1080P60: Self = Self {
        pixel_clock_khz: 148_500,
        hactive: 1920,
        hfp: 88,
        hsync: 44,
        hbp: 148,
        vactive: 1080,
        vfp: 4,
        vsync: 5,
        vbp: 36,
        hsync_pos: true,
        vsync_pos: true,
        vic: 16,
    };

    pub const MODE_720P60: Self = Self {
        pixel_clock_khz: 74_250,
        hactive: 1280,
        hfp: 110,
        hsync: 40,
        hbp: 220,
        vactive: 720,
        vfp: 5,
        vsync: 5,
        vbp: 20,
        hsync_pos: true,
        vsync_pos: true,
        vic: 4,
    };

    pub const MODE_4K30: Self = Self {
        pixel_clock_khz: 297_000,
        hactive: 3840,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 2160,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        vic: 95,
    };

    pub const fn htotal(&self) -> u32 {
        self.hactive as u32 + self.hfp as u32 + self.hsync as u32 + self.hbp as u32
    }

    pub const fn vtotal(&self) -> u32 {
        self.vactive as u32 + self.vfp as u32 + self.vsync as u32 + self.vbp as u32
    }

    pub const fn refresh_hz(&self) -> u32 {
        let pixels = self.htotal() * self.vtotal();
        if pixels == 0 {
            return 0;
        }
        ((self.pixel_clock_khz as u64 * 1000) / pixels as u64) as u32
    }

    pub fn pv_timings(&self) -> Result<PvTimings> {
        if self.hactive == 0 || self.vactive == 0 || self.hsync == 0 || self.vsync == 0 {
            return Err("vc4 pv: zero active or sync timing");
        }
        Ok(PvTimings {
            horza: (u32::from(self.hbp) << 16) | u32::from(self.hsync),
            horzb: (u32::from(self.hfp) << 16) | u32::from(self.hactive),
            verta: (u32::from(self.vbp) << 16) | u32::from(self.vsync),
            vertb: (u32::from(self.vfp) << 16) | u32::from(self.vactive),
            hact_act: u32::from(self.hactive),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PvTimings {
    pub horza: u32,
    pub horzb: u32,
    pub verta: u32,
    pub vertb: u32,
    pub hact_act: u32,
}

pub struct PixelValve<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> PixelValve<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn configure(&self, mode: &VideoMode, clk_select: u8) -> Result<PvTimings> {
        if clk_select > 3 {
            return Err("vc4 pv: clock select out of range");
        }
        let timings = mode.pv_timings()?;
        self.mmio.write32(PV_V_CONTROL, 0);
        self.mmio.write32(PV_CONTROL, PV_CONTROL_FIFO_CLR);
        self.mmio.write32(PV_HORZA, timings.horza);
        self.mmio.write32(PV_HORZB, timings.horzb);
        self.mmio.write32(PV_VERTA, timings.verta);
        self.mmio.write32(PV_VERTB, timings.vertb);
        self.mmio.write32(PV_HACT_ACT, timings.hact_act);
        let ctrl = PV_CONTROL_EN
            | PV_CONTROL_CLK_MUX_EN
            | PV_CONTROL_WAIT_HSTART
            | (u32::from(clk_select) << PV_CONTROL_CLK_SELECT_SHIFT);
        self.mmio.write32(PV_CONTROL, ctrl);
        self.mmio.write32(PV_V_CONTROL, PV_VCONTROL_VIDEN | PV_VCONTROL_CONTINUOUS);
        Ok(timings)
    }

    pub fn disable(&self) {
        self.mmio.write32(PV_V_CONTROL, 0);
        let ctrl = self.mmio.read32(PV_CONTROL);
        self.mmio.write32(PV_CONTROL, ctrl & !PV_CONTROL_EN);
    }

    pub fn enable_vsync_irq(&self, enable: bool) {
        let old = self.mmio.read32(PV_INTEN);
        let next = if enable { old | PV_INT_VFP_START } else { old & !PV_INT_VFP_START };
        self.mmio.write32(PV_INTEN, next);
    }

    pub fn vsync_irq_pending(&self) -> bool {
        self.mmio.read32(PV_INTSTAT) & PV_INT_VSYNC_MASK != 0
    }

    pub fn ack_vsync_irq(&self) -> u32 {
        let pending = self.mmio.read32(PV_INTSTAT) & PV_INT_VSYNC_MASK;
        if pending != 0 {
            self.mmio.write32(PV_INTSTAT, pending);
        }
        pending
    }
}

// ---------------------------------------------------------------------------
// HDMI0 / HDMI1 + DDC I2C + EDID + AVI InfoFrame
// ---------------------------------------------------------------------------

pub const HDMI_CORE_REV: usize = 0x00;
pub const HDMI_SW_RESET_CONTROL: usize = 0x04;
pub const HDMI_HOTPLUG_INT: usize = 0x08;
pub const HDMI_HOTPLUG: usize = 0x0C;
pub const HDMI_FIFO_CTL: usize = 0x5C;
pub const HDMI_RAM_PACKET_CONFIG: usize = 0xA0;
pub const HDMI_RAM_PACKET_STATUS: usize = 0xA4;
pub const HDMI_SCHEDULER_CONTROL: usize = 0xC0;
pub const HDMI_HORZA: usize = 0xC4;
pub const HDMI_HORZB: usize = 0xC8;
pub const HDMI_VERTA0: usize = 0xCC;
pub const HDMI_VERTB0: usize = 0xD0;

pub const HDMI_SW_RESET_HDMI: u32 = 1 << 0;
pub const HDMI_SW_RESET_FORMAT_DETECT: u32 = 1 << 1;
pub const HDMI_HOTPLUG_CONNECTED: u32 = 1 << 0;
pub const HDMI_FIFO_CTL_MASTER_SLAVE_N: u32 = 1 << 0;

pub const HDMI_RAM_PACKET_ENABLE: u32 = 1 << 16;
pub const HDMI_PACKET_SLOT_AVI: usize = 2;
pub const HDMI_PACKET_SLOT_STRIDE: usize = 0x24;
pub const HDMI_RAM_PACKET_AVI_BIT: u32 = 1 << HDMI_PACKET_SLOT_AVI;

pub const HDMI_SCHEDULER_CONTROL_MODE_HDMI: u32 = 1 << 0;
pub const HDMI_SCHEDULER_CONTROL_HDMI_ACTIVE: u32 = 1 << 1;
pub const HDMI_SCHEDULER_CONTROL_IGNORE_VSYNC_PREDICTS: u32 = 1 << 5;
pub const HDMI_SCHEDULER_CONTROL_MANUAL_FORMAT: u32 = 1 << 15;

pub const HDMI_HORZA_VPOS: u32 = 1 << 14;
pub const HDMI_HORZA_HPOS: u32 = 1 << 13;

// BCM2711 BSC I2C master registers for HDMI DDC.
pub const BSC_C: usize = 0x00;
pub const BSC_S: usize = 0x04;
pub const BSC_DLEN: usize = 0x08;
pub const BSC_A: usize = 0x0C;
pub const BSC_FIFO: usize = 0x10;
pub const BSC_DIV: usize = 0x14;

pub const BSC_C_I2CEN: u32 = 1 << 15;
pub const BSC_C_ST: u32 = 1 << 7;
pub const BSC_C_CLEAR: u32 = 0x3 << 4;
pub const BSC_C_READ: u32 = 1 << 0;

pub const BSC_S_CLKT: u32 = 1 << 9;
pub const BSC_S_ERR: u32 = 1 << 8;
pub const BSC_S_RXD: u32 = 1 << 5;
pub const BSC_S_DONE: u32 = 1 << 1;
pub const BSC_S_CLEAR_MASK: u32 = BSC_S_CLKT | BSC_S_ERR | BSC_S_DONE;

pub const EDID_I2C_ADDR: u8 = 0x50;
pub const DDC_MAX_POLLS: usize = 10_000;

pub const EDID_BLOCK_LEN: usize = 128;
pub const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
pub const EDID_DTD_OFFSETS: [usize; 4] = [54, 72, 90, 108];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdidInfo {
    pub manufacturer: [u8; 3],
    pub product_code: u16,
    pub version: u8,
    pub revision: u8,
    pub extensions: u8,
    pub preferred_mode: Option<VideoMode>,
}

pub fn edid_checksum_valid(block: &[u8; EDID_BLOCK_LEN]) -> bool {
    block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

pub fn parse_edid_dtd(dtd: &[u8; 18]) -> Option<VideoMode> {
    let pixel_clock_10khz = u16::from_le_bytes([dtd[0], dtd[1]]);
    if pixel_clock_10khz == 0 {
        return None;
    }
    let hactive = u16::from(dtd[2]) | (u16::from(dtd[4] & 0xF0) << 4);
    let hblank = u16::from(dtd[3]) | (u16::from(dtd[4] & 0x0F) << 8);
    let vactive = u16::from(dtd[5]) | (u16::from(dtd[7] & 0xF0) << 4);
    let vblank = u16::from(dtd[6]) | (u16::from(dtd[7] & 0x0F) << 8);

    let hfp = u16::from(dtd[8]) | (u16::from((dtd[11] >> 6) & 0x03) << 8);
    let hsync = u16::from(dtd[9]) | (u16::from((dtd[11] >> 4) & 0x03) << 8);
    let vfp = u16::from((dtd[10] >> 4) & 0x0F) | (u16::from((dtd[11] >> 2) & 0x03) << 4);
    let vsync = u16::from(dtd[10] & 0x0F) | (u16::from(dtd[11] & 0x03) << 4);

    let hbp = hblank.checked_sub(hfp.checked_add(hsync)?)?;
    let vbp = vblank.checked_sub(vfp.checked_add(vsync)?)?;

    if hactive == 0 || vactive == 0 || hsync == 0 || vsync == 0 {
        return None;
    }

    let flags = dtd[17];
    let digital_separate = (flags & 0x18) == 0x18;
    let vsync_pos = digital_separate && (flags & 0x04) != 0;
    let hsync_pos = digital_separate && (flags & 0x02) != 0;

    Some(VideoMode {
        pixel_clock_khz: u32::from(pixel_clock_10khz) * 10,
        hactive,
        hfp,
        hsync,
        hbp,
        vactive,
        vfp,
        vsync,
        vbp,
        hsync_pos,
        vsync_pos,
        vic: 0,
    })
}

pub fn parse_edid_base(block: &[u8; EDID_BLOCK_LEN]) -> Result<EdidInfo> {
    if block[..8] != EDID_HEADER {
        return Err("vc4 edid: invalid header");
    }
    if !edid_checksum_valid(block) {
        return Err("vc4 edid: bad checksum");
    }
    let mfg_raw = u16::from_be_bytes([block[8], block[9]]);
    let decode_char = |v: u16| -> u8 {
        if (1..=26).contains(&v) { b'@' + v as u8 } else { b'?' }
    };
    let manufacturer = [
        decode_char((mfg_raw >> 10) & 0x1F),
        decode_char((mfg_raw >> 5) & 0x1F),
        decode_char(mfg_raw & 0x1F),
    ];
    let product_code = u16::from_le_bytes([block[10], block[11]]);
    let dtd0: [u8; 18] = block[EDID_DTD_OFFSETS[0]..EDID_DTD_OFFSETS[0] + 18]
        .try_into()
        .map_err(|_| "vc4 edid: dtd slice")?;
    let preferred_mode = parse_edid_dtd(&dtd0);

    Ok(EdidInfo {
        manufacturer,
        product_code,
        version: block[18],
        revision: block[19],
        extensions: block[126],
        preferred_mode,
    })
}

pub struct DdcI2c<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> DdcI2c<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    fn wait_done(&self) -> Result<()> {
        for _ in 0..DDC_MAX_POLLS {
            let st = self.mmio.read32(BSC_S);
            if st & (BSC_S_ERR | BSC_S_CLKT) != 0 {
                return Err("vc4 ddc: i2c nack or clock timeout");
            }
            if st & BSC_S_DONE != 0 {
                self.mmio.write32(BSC_S, BSC_S_DONE);
                return Ok(());
            }
        }
        Err("vc4 ddc: transfer timeout")
    }

    pub fn read_edid_block0(&self) -> Result<[u8; EDID_BLOCK_LEN]> {
        self.mmio.write32(BSC_S, BSC_S_CLEAR_MASK);
        self.mmio.write32(BSC_C, BSC_C_I2CEN | BSC_C_CLEAR);
        self.mmio.write32(BSC_A, u32::from(EDID_I2C_ADDR));

        // Write starting byte offset 0x00 to the EDID EEPROM.
        self.mmio.write32(BSC_DLEN, 1);
        self.mmio.write32(BSC_FIFO, 0);
        self.mmio.write32(BSC_C, BSC_C_I2CEN | BSC_C_ST);
        self.wait_done()?;

        // Read 128-byte base EDID block.
        self.mmio.write32(BSC_DLEN, EDID_BLOCK_LEN as u32);
        self.mmio.write32(BSC_C, BSC_C_I2CEN | BSC_C_ST | BSC_C_READ);

        let mut buf = [0u8; EDID_BLOCK_LEN];
        for slot in &mut buf {
            let mut got = false;
            for _ in 0..DDC_MAX_POLLS {
                let st = self.mmio.read32(BSC_S);
                if st & (BSC_S_ERR | BSC_S_CLKT) != 0 {
                    return Err("vc4 ddc: read nack or clock timeout");
                }
                if st & BSC_S_RXD != 0 {
                    *slot = (self.mmio.read32(BSC_FIFO) & 0xFF) as u8;
                    got = true;
                    break;
                }
            }
            if !got {
                return Err("vc4 ddc: rx fifo timeout");
            }
        }
        self.wait_done()?;
        Ok(buf)
    }
}

// AVI InfoFrame (CTA-861).
pub const AVI_INFOFRAME_TYPE: u8 = 0x82;
pub const AVI_INFOFRAME_VERSION: u8 = 0x02;
pub const AVI_INFOFRAME_LENGTH: u8 = 13;
pub const AVI_INFOFRAME_SIZE: usize = 17;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AviColorSpace {
    Rgb = 0,
    YCbCr422 = 1,
    YCbCr444 = 2,
    YCbCr420 = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AviColorimetry {
    None = 0,
    Smpte170M = 1,
    Itu709 = 2,
    Extended = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AviPictureAspect {
    None = 0,
    Ratio4x3 = 1,
    Ratio16x9 = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AviRgbQuantRange {
    Default = 0,
    Limited = 1,
    Full = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AviInfoFrame {
    pub color_space: AviColorSpace,
    pub scan_info: u8,
    pub colorimetry: AviColorimetry,
    pub picture_aspect: AviPictureAspect,
    pub active_aspect: u8,
    pub rgb_quant_range: AviRgbQuantRange,
    pub vic: u8,
    pub pixel_repeat: u8,
}

impl AviInfoFrame {
    pub const fn for_cea_mode(mode: &VideoMode) -> Self {
        Self {
            color_space: AviColorSpace::Rgb,
            scan_info: 0,
            colorimetry: AviColorimetry::Itu709,
            picture_aspect: AviPictureAspect::Ratio16x9,
            active_aspect: 0x08,
            rgb_quant_range: AviRgbQuantRange::Full,
            vic: mode.vic,
            pixel_repeat: 0,
        }
    }

    pub fn encode(&self) -> [u8; AVI_INFOFRAME_SIZE] {
        let mut pkt = [0u8; AVI_INFOFRAME_SIZE];
        pkt[0] = AVI_INFOFRAME_TYPE;
        pkt[1] = AVI_INFOFRAME_VERSION;
        pkt[2] = AVI_INFOFRAME_LENGTH;

        let active_flag = if self.active_aspect != 0 { 0x10 } else { 0 };
        pkt[4] = (((self.color_space as u8) & 0x03) << 5) | active_flag | (self.scan_info & 0x03);
        pkt[5] = (((self.colorimetry as u8) & 0x03) << 6)
            | (((self.picture_aspect as u8) & 0x03) << 4)
            | (self.active_aspect & 0x0F);
        pkt[6] = ((self.rgb_quant_range as u8) & 0x03) << 2;
        pkt[7] = self.vic & 0x7F;
        pkt[8] = self.pixel_repeat & 0x0F;

        let sum = pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        pkt[3] = 0u8.wrapping_sub(sum);
        pkt
    }

    /// Pack into VC4 HDMI Packet RAM words: header word + two 7-byte subpackets.
    pub fn to_vc4_ram_words(&self) -> [u32; 5] {
        let pkt = self.encode();
        let header = u32::from(pkt[0]) | (u32::from(pkt[1]) << 8) | (u32::from(pkt[2]) << 16);
        let sp0_lo = u32::from_le_bytes([pkt[3], pkt[4], pkt[5], pkt[6]]);
        let sp0_hi = u32::from(pkt[7]) | (u32::from(pkt[8]) << 8) | (u32::from(pkt[9]) << 16);
        let sp1_lo = u32::from_le_bytes([pkt[10], pkt[11], pkt[12], pkt[13]]);
        let sp1_hi = u32::from(pkt[14]) | (u32::from(pkt[15]) << 8) | (u32::from(pkt[16]) << 16);
        [header, sp0_lo, sp0_hi, sp1_lo, sp1_hi]
    }
}

pub fn avi_checksum_valid(pkt: &[u8; AVI_INFOFRAME_SIZE]) -> bool {
    pkt[0] == AVI_INFOFRAME_TYPE
        && pkt[1] == AVI_INFOFRAME_VERSION
        && pkt[2] == AVI_INFOFRAME_LENGTH
        && pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

pub struct Hdmi<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> Hdmi<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn core_rev(&self) -> u32 {
        self.mmio.read32(HDMI_CORE_REV)
    }

    pub fn reset(&self) {
        self.mmio.write32(
            HDMI_SW_RESET_CONTROL,
            HDMI_SW_RESET_HDMI | HDMI_SW_RESET_FORMAT_DETECT,
        );
        self.mmio.write32(HDMI_SW_RESET_CONTROL, 0);
        self.mmio.write32(HDMI_FIFO_CTL, HDMI_FIFO_CTL_MASTER_SLAVE_N);
    }

    pub fn is_connected(&self) -> bool {
        self.mmio.read32(HDMI_HOTPLUG) & HDMI_HOTPLUG_CONNECTED != 0
    }

    pub fn set_hdmi_mode(&self, hdmi: bool) {
        let mut val = HDMI_SCHEDULER_CONTROL_MANUAL_FORMAT
            | HDMI_SCHEDULER_CONTROL_IGNORE_VSYNC_PREDICTS;
        if hdmi {
            val |= HDMI_SCHEDULER_CONTROL_MODE_HDMI;
        }
        self.mmio.write32(HDMI_SCHEDULER_CONTROL, val);
    }

    pub fn is_hdmi_active(&self) -> bool {
        self.mmio.read32(HDMI_SCHEDULER_CONTROL) & HDMI_SCHEDULER_CONTROL_HDMI_ACTIVE != 0
    }

    pub fn configure_timings(&self, mode: &VideoMode) -> Result<()> {
        if mode.hactive == 0 || mode.vactive == 0 || mode.hsync == 0 || mode.vsync == 0 {
            return Err("vc4 hdmi: zero active or sync timing");
        }
        if mode.hactive > 0x1FFF
            || mode.vactive > 0x1FFF
            || mode.hbp > 0x3FF
            || mode.hsync > 0x3FF
            || mode.hfp > 0x3FF
            || mode.vsync > 0x1F
            || mode.vfp > 0x7F
            || mode.vbp > 0x1FF
        {
            return Err("vc4 hdmi: timing field exceeds register width");
        }
        let horza = u32::from(mode.hactive)
            | if mode.vsync_pos { HDMI_HORZA_VPOS } else { 0 }
            | if mode.hsync_pos { HDMI_HORZA_HPOS } else { 0 };
        let horzb = (u32::from(mode.hbp) << 20)
            | (u32::from(mode.hsync) << 10)
            | u32::from(mode.hfp);
        let verta0 = (u32::from(mode.vsync) << 20)
            | (u32::from(mode.vfp) << 13)
            | u32::from(mode.vactive);
        let vertb0 = u32::from(mode.vbp);

        self.mmio.write32(HDMI_HORZA, horza);
        self.mmio.write32(HDMI_HORZB, horzb);
        self.mmio.write32(HDMI_VERTA0, verta0);
        self.mmio.write32(HDMI_VERTB0, vertb0);
        Ok(())
    }

    pub fn write_avi_infoframe<R: Mmio32>(&self, ram: &R, avi: &AviInfoFrame) {
        let cfg = self.mmio.read32(HDMI_RAM_PACKET_CONFIG);
        self.mmio.write32(HDMI_RAM_PACKET_CONFIG, cfg & !HDMI_RAM_PACKET_AVI_BIT);

        let base = HDMI_PACKET_SLOT_AVI * HDMI_PACKET_SLOT_STRIDE;
        let words = avi.to_vc4_ram_words();
        for (i, &w) in words.iter().enumerate() {
            ram.write32(base + i * 4, w);
        }

        let next = (cfg & !HDMI_RAM_PACKET_AVI_BIT)
            | HDMI_RAM_PACKET_ENABLE
            | HDMI_RAM_PACKET_AVI_BIT;
        self.mmio.write32(HDMI_RAM_PACKET_CONFIG, next);
    }
}
