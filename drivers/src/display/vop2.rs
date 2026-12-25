//! RK3588 VOP2 portable core: VP0 primary Cluster0 plane, timings, vblank and
//! double-buffered atomic page flips.
//!
//! Register offsets and bit fields are derived from mainline Linux
//! `drivers/gpu/drm/rockchip/rockchip_drm_vop2.h` (register map / masks) and
//! `drivers/gpu/drm/rockchip/rockchip_drm_vop2.c` + `rockchip_vop2_reg.c`
//! (version `VOP_VERSION_RK3588 = 0x40_17_6786`, enable/plane/flip sequences).
//! All hardware access is through the safe `Vop2Mmio` and `Vop2Platform`
//! traits so the core is host-testable and `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use port::devdraw::{Framebuffer2D, Rect};
use port::Result;

use super::edid::Mode;

// ---------------------------------------------------------------------------
// RK3588 VOP2 register map (rockchip_drm_vop2.h).
// ---------------------------------------------------------------------------

pub const REG_CFG_DONE: usize = 0x000;
pub const REG_VERSION_INFO: usize = 0x004;
pub const REG_SYS_AUTO_GATING_CTRL: usize = 0x008;
pub const REG_DSP_IF_EN: usize = 0x028;
pub const REG_DSP_IF_CTRL: usize = 0x02c;
pub const REG_DSP_IF_POL: usize = 0x030;
pub const REG_SYS_PD_CTRL: usize = 0x034;
pub const REG_VP_LINE_FLAG0: usize = 0x070;
pub const REG_SYS0_INT_EN: usize = 0x080;
pub const REG_SYS0_INT_CLR: usize = 0x084;
pub const REG_SYS0_INT_STATUS: usize = 0x088;
pub const REG_SYS1_INT_EN: usize = 0x090;
pub const REG_SYS1_INT_CLR: usize = 0x094;
pub const REG_SYS1_INT_STATUS: usize = 0x098;
pub const REG_VP_INT_EN0: usize = 0x0A0;
pub const REG_VP_INT_CLR0: usize = 0x0A4;
pub const REG_VP_INT_STATUS0: usize = 0x0A8;
pub const REG_VP_INT_RAW_STATUS0: usize = 0x0AC;

pub const OVL_CTRL: usize = 0x600;
pub const OVL_LAYER_SEL: usize = 0x604;
pub const OVL_PORT_SEL: usize = 0x608;

pub const VP0_BASE: usize = 0x0C00;
pub const VP_DSP_CTRL: usize = 0x00;
pub const VP_MIPI_CTRL: usize = 0x04;
pub const VP_CLK_CTRL: usize = 0x0C;
pub const VP_DSP_BG: usize = 0x2C;
pub const VP_POST_DSP_HACT_INFO: usize = 0x34;
pub const VP_POST_DSP_VACT_INFO: usize = 0x38;
pub const VP_POST_SCL_FACTOR_YRGB: usize = 0x3C;
pub const VP_POST_SCL_CTRL: usize = 0x40;
pub const VP_DSP_HTOTAL_HS_END: usize = 0x48;
pub const VP_DSP_HACT_ST_END: usize = 0x4C;
pub const VP_DSP_VTOTAL_VS_END: usize = 0x50;
pub const VP_DSP_VACT_ST_END: usize = 0x54;

pub const CLUSTER0_BASE: usize = 0x1000;
pub const CLUSTER_WIN_CTRL0: usize = 0x00;
pub const CLUSTER_WIN_CTRL1: usize = 0x04;
pub const CLUSTER_WIN_CTRL2: usize = 0x08;
pub const CLUSTER_WIN_YRGB_MST: usize = 0x10;
pub const CLUSTER_WIN_YRGB_VIR: usize = 0x18;
pub const CLUSTER_WIN_ACT_INFO: usize = 0x20;
pub const CLUSTER_WIN_DSP_INFO: usize = 0x24;
pub const CLUSTER_WIN_DSP_ST: usize = 0x28;
pub const CLUSTER_WIN_SCL_FACTOR_YRGB: usize = 0x30;
pub const CLUSTER_WIN_TRANSFORM_OFFSET: usize = 0x3C;
pub const CLUSTER_CTRL: usize = 0x100;

pub const VOP_VERSION_RK3588_LEGACY: u32 = 0x4015_8023; // rockchip_drm_vop2.h RK3568 (documentation)
pub const VOP_VERSION_RK3588: u32 = 0x4017_6786;

pub const CFG_DONE_GLB_EN: u32 = 1 << 15;
pub const CFG_DONE_CFG_DONE_IMD: u32 = 1 << 28;
pub const AUTO_GATING_EN: u32 = 1 << 31;
pub const VOP2_INT_BUS_ERRPR: u32 = 1 << 1;
pub const VOP2_PD_MASK: u32 = 0x8F; // Cluster0..3 | Esmart

pub const HDMI0_IF_EN: u32 = 1 << 3;
pub const HDMI0_IF_MUX_MASK: u32 = 0x3 << 16;
pub const HDMI0_PCLK_DIV: u32 = 1 << 18;
pub const HDMI0_DCLK_DIV_MASK: u32 = 0x3 << 16;
pub const HDMI0_PCLK_DIV_MASK: u32 = 1 << 18;

pub const VP_DSP_CTRL_STANDBY: u32 = 1 << 31;
pub const VP_OUT_MODE_AAAA: u32 = 0x0F; // ROCKCHIP_OUT_MODE_AAAA

pub const VOP_IRQ_FS_FIELD: u32 = 1 << 5; // VP_INT_FS_FIELD: vblank/frame start
pub const OVL_PORT_SEL_VP0_CLUSTER0: u32 = 0x0000_7880;

pub const MAX_OUTPUT_WIDTH: u32 = 4096;
pub const MAX_OUTPUT_HEIGHT: u32 = 2304;
pub const MAX_TMDS_PIXEL_CLOCK_KHZ: u32 = 600_000;
pub const FLIP_TIMEOUT_NS: u64 = 100_000_000;

pub trait Vop2Mmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: Vop2Mmio + ?Sized> Vop2Mmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

/// Clock/reset/power/GRF glue implemented by the platform (or a host mock).
pub trait Vop2Platform {
    fn enable_power(&mut self) -> Result<()>;
    fn enable_clocks(&mut self) -> Result<()>;
    fn set_dclk(&mut self, khz: u32) -> Result<()>;
    fn reset(&mut self) -> Result<()>;
    /// Write HDMI0 sync polarity into the RK3588 VO1_GRF (bits 6:5).
    fn set_hdmi0_sync_polarity(&mut self, hsync_pos: bool, vsync_pos: bool) -> Result<()>;
    fn disable_clocks(&mut self) {}
}

/// CPU access to framebuffer memory (mapped in the kernel, emulated in tests).
pub trait FrameMemory {
    fn write_row(&mut self, phys: u64, offset: usize, bytes: &[u8]) -> Result<()>;
    fn write32(&mut self, phys: u64, offset: usize, value: u32) -> Result<()>;
    fn read32(&mut self, phys: u64, offset: usize) -> Result<u32>;
    /// Flush CPU writes to a scanout buffer before the display engine reads it.
    fn sync_for_device(&mut self, _phys: u64) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferConfig {
    pub phys: u64,
    pub stride: u32,
}

impl BufferConfig {
    pub const fn new(phys: u64, stride: u32) -> Self {
        Self { phys, stride }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vop2Timing {
    pub htotal_hs_end: u32,
    pub hact_st_end: u32,
    pub vtotal_vs_end: u32,
    pub vact_st_end: u32,
    pub vp_clk_ctrl: u32,
    pub dsp_if_ctrl: u32,
    pub dsp_if_en_bits: u32,
    pub dsp_if_pol_bit: u32,
    pub vp_dsp_ctrl: u32,
    pub dclk_khz: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    /// Plan 9 `0xRRGGBBAA` pixels; alpha 0 is transparent.
    pub pixels: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VblankEvent {
    pub sequence: u32,
    pub timestamp_ns: u64,
    pub displayed_phys: u64,
    pub released_phys: Option<u64>,
    pub out_fence: Option<u32>,
}

#[derive(Clone, Debug)]
struct Cursor {
    image: CursorImage,
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Debug)]
struct PendingFlip {
    /// CPU double-buffer slot when this flip came from `queue_flip`; `None`
    /// for a direct GPU-BO scanout flip.
    slot: Option<usize>,
    phys: u64,
    out_fence: Option<u32>,
    deadline_ns: u64,
}

/// Compute the RK3588 VOP2 VP0 timing programming values for `mode`.
pub fn timing_registers(mode: &Mode) -> Result<Vop2Timing> {
    mode.validate()?;
    if mode.interlaced {
        return Err("vop2: interlaced timing unsupported");
    }
    if u32::from(mode.hactive) > MAX_OUTPUT_WIDTH || u32::from(mode.vactive) > MAX_OUTPUT_HEIGHT {
        return Err("vop2: mode exceeds VP0 4096x2304 output");
    }
    if mode.pixel_clock_khz == 0 || mode.pixel_clock_khz > MAX_TMDS_PIXEL_CLOCK_KHZ {
        return Err("vop2: pixel clock above 600 MHz TMDS limit (FRL/8K unsupported)");
    }
    let htotal = mode.htotal();
    let vtotal = mode.vtotal();
    if htotal > 0xFFFF || vtotal > 0xFFFF {
        return Err("vop2: timing total exceeds register width");
    }
    let hact_st = u32::from(mode.hsync) + u32::from(mode.hbp);
    let hact_end = hact_st + u32::from(mode.hactive);
    let vact_st = u32::from(mode.vsync) + u32::from(mode.vbp);
    let vact_end = vact_st + u32::from(mode.vactive);
    if hact_end > 0xFFFF || vact_end > 0xFFFF {
        return Err("vop2: active timing exceeds register width");
    }
    Ok(Vop2Timing {
        htotal_hs_end: (htotal << 16) | u32::from(mode.hsync),
        hact_st_end: (hact_st << 16) | hact_end,
        vtotal_vs_end: (vtotal << 16) | u32::from(mode.vsync),
        vact_st_end: (vact_st << 16) | vact_end,
        // rk3588_calc_cru_cfg HDMI path: dclk_rate = pixel clock,
        // dclk_core_rate = pixel clock / 4 -> DCLK_CORE_DIV = 2, OUT_DIV = 0;
        // if_pixclk_div = 2 (ilog2=1 at bit 18), if_dclk_div = 4 (ilog2=2 at 17:16).
        vp_clk_ctrl: 0x2,
        dsp_if_ctrl: HDMI0_PCLK_DIV | (2 << 16),
        dsp_if_en_bits: HDMI0_IF_EN,
        dsp_if_pol_bit: CFG_DONE_CFG_DONE_IMD,
        vp_dsp_ctrl: VP_OUT_MODE_AAAA,
        dclk_khz: mode.pixel_clock_khz,
    })
}

fn pack_xrgb(rgba: u32) -> u32 {
    let r = (rgba >> 24) & 0xFF;
    let g = (rgba >> 16) & 0xFF;
    let b = (rgba >> 8) & 0xFF;
    (r << 16) | (g << 8) | b
}

fn clipped_dimensions(mode: &Mode, fb: &Framebuffer2D) -> (i32, i32) {
    let width = u32::from(mode.hactive).min(fb.width()).min(i32::MAX as u32) as i32;
    let height = u32::from(mode.vactive).min(fb.height()).min(i32::MAX as u32) as i32;
    (width, height)
}

fn full_clip(mode: &Mode, fb: &Framebuffer2D) -> Option<Rect> {
    let (width, height) = clipped_dimensions(mode, fb);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(Rect::from_coords(0, 0, width, height))
}

fn copy_rect<M: FrameMemory>(
    mem: &mut M,
    buffer: BufferConfig,
    fb: &Framebuffer2D,
    area: Rect,
) -> Result<()> {
    let width = area.dx();
    if width <= 0 || area.dy() <= 0 {
        return Ok(());
    }
    let mut row = Vec::with_capacity(width as usize * 4);
    let src_stride = fb.width() as usize;
    let dst_stride = buffer.stride as usize;
    for y in area.min.y..area.max.y {
        row.clear();
        let src_row = y as usize * src_stride;
        for x in area.min.x..area.max.x {
            let rgba = fb.pixels().get(src_row + x as usize).copied().unwrap_or(0);
            row.extend_from_slice(&pack_xrgb(rgba).to_le_bytes());
        }
        let offset = y as usize * dst_stride + area.min.x as usize * 4;
        mem.write_row(buffer.phys, offset, &row)?;
    }
    Ok(())
}

fn cursor_rect(cursor: &Cursor, mode: &Mode) -> Option<Rect> {
    let x1 = cursor.x.saturating_add(cursor.image.width.min(i32::MAX as u32) as i32);
    let y1 = cursor.y.saturating_add(cursor.image.height.min(i32::MAX as u32) as i32);
    Rect::from_coords(cursor.x, cursor.y, x1, y1)
        .intersect(Rect::from_coords(0, 0, mode.hactive as i32, mode.vactive as i32))
}

fn blend_xrgb(dst: u32, src_rgba: u32) -> u32 {
    let a = src_rgba & 0xFF;
    let sr = (src_rgba >> 24) & 0xFF;
    let sg = (src_rgba >> 16) & 0xFF;
    let sb = (src_rgba >> 8) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let blend = |s: u32, d: u32| ((s * a + d * (255 - a) + 127) / 255) & 0xFF;
    (blend(sr, dr) << 16) | (blend(sg, dg) << 8) | blend(sb, db)
}

fn draw_cursor<M: FrameMemory>(
    mem: &mut M,
    buffer: BufferConfig,
    mode: &Mode,
    cursor: &Cursor,
) -> Result<()> {
    let Some(rect) = cursor_rect(cursor, mode) else { return Ok(()) };
    let stride = buffer.stride as usize;
    for y in rect.min.y..rect.max.y {
        let cy = (y - cursor.y) as u32;
        for x in rect.min.x..rect.max.x {
            let cx = (x - cursor.x) as u32;
            let Some(&rgba) =
                cursor.image.pixels.get((cy * cursor.image.width + cx) as usize)
            else {
                continue;
            };
            let alpha = rgba & 0xFF;
            if alpha == 0 {
                continue;
            }
            let offset = y as usize * stride + x as usize * 4;
            let out = if alpha == 255 {
                pack_xrgb(rgba)
            } else {
                let dst = mem.read32(buffer.phys, offset)?;
                blend_xrgb(dst, rgba)
            };
            mem.write32(buffer.phys, offset, out)?;
        }
    }
    Ok(())
}

/// Copy the complete source framebuffer into `buffer`, clipped to the source
/// framebuffer and active mode, then draw the software cursor on top. Previous
/// cursor pixels are naturally restored by the complete copy.
fn compose<M: FrameMemory>(
    mode: &Mode,
    buffer: BufferConfig,
    fb: &Framebuffer2D,
    cursor: Option<&Cursor>,
    mem: &mut M,
) -> Result<()> {
    if let Some(area) = full_clip(mode, fb) {
        copy_rect(mem, buffer, fb, area)?;
    }
    if let Some(c) = cursor {
        draw_cursor(mem, buffer, mode, c)?;
    }
    Ok(())
}

fn validate_buffer(buffer: BufferConfig, mode: &Mode) -> Result<()> {
    if buffer.phys == 0 {
        return Err("vop2: buffer phys address is zero");
    }
    if buffer.phys & 3 != 0 {
        return Err("vop2: buffer phys address not 4-byte aligned");
    }
    if buffer.phys > u64::from(u32::MAX) {
        return Err("vop2: buffer phys address exceeds 32-bit VOP2 master");
    }
    let row = u32::from(mode.hactive)
        .checked_mul(4)
        .ok_or("vop2: row bytes overflow")?;
    if buffer.stride < row {
        return Err("vop2: stride smaller than active row");
    }
    if !buffer.stride.is_multiple_of(4) {
        return Err("vop2: stride not 4-byte aligned");
    }
    if buffer.stride / 4 > 0xFFFF {
        return Err("vop2: stride exceeds YRGB_VIR field");
    }
    let size = u64::from(buffer.stride)
        .checked_mul(u64::from(mode.vactive))
        .ok_or("vop2: buffer size overflow")?;
    let end = buffer.phys.checked_add(size).ok_or("vop2: buffer address overflow")?;
    if end > 1u64 << 32 {
        return Err("vop2: buffer exceeds 32-bit VOP2 master window");
    }
    Ok(())
}

pub struct Vop2Display<M: Vop2Mmio, P: Vop2Platform> {
    mmio: M,
    platform: P,
    mode: Option<Mode>,
    enabled: bool,
    buffers: [BufferConfig; 2],
    front: usize,
    front_phys: u64,
    pending: Option<PendingFlip>,
    vblank_seq: u32,
    last_vblank_ns: u64,
    last_signaled_fence: Option<u32>,
    cursor: Option<Cursor>,
}

impl<M: Vop2Mmio, P: Vop2Platform> Vop2Display<M, P> {
    pub fn new(mmio: M, platform: P) -> Self {
        Self {
            mmio,
            platform,
            mode: None,
            enabled: false,
            buffers: [BufferConfig::new(0, 0); 2],
            front: 0,
            front_phys: 0,
            pending: None,
            vblank_seq: 0,
            last_vblank_ns: 0,
            last_signaled_fence: None,
            cursor: None,
        }
    }

    fn cfg_done(&self) {
        let val = self.mmio.read32(REG_CFG_DONE)
            | CFG_DONE_GLB_EN
            | 1
            | (1 << 16);
        self.mmio.write32(REG_CFG_DONE, val);
    }

    fn core_init(&self) {
        // rk3588_vop2_power_domain_enable_all: enable cluster/esmart PDs.
        let pd = self.mmio.read32(REG_SYS_PD_CTRL);
        self.mmio.write32(REG_SYS_PD_CTRL, pd & !VOP2_PD_MASK);
        // vop2_enable: enable global cfg done, disable auto gating, arm bus
        // error interrupts.
        self.mmio.write32(REG_CFG_DONE, CFG_DONE_GLB_EN);
        let ag = self.mmio.read32(REG_SYS_AUTO_GATING_CTRL);
        self.mmio.write32(REG_SYS_AUTO_GATING_CTRL, ag & !AUTO_GATING_EN);
        let bus_err = (VOP2_INT_BUS_ERRPR << 16) | VOP2_INT_BUS_ERRPR;
        self.mmio.write32(REG_SYS0_INT_CLR, bus_err);
        self.mmio.write32(REG_SYS0_INT_EN, bus_err);
        self.mmio.write32(REG_SYS1_INT_CLR, bus_err);
        self.mmio.write32(REG_SYS1_INT_EN, bus_err);
    }

    fn enable_vblank_irq(&self) {
        let irq = VOP_IRQ_FS_FIELD;
        let val = (irq << 16) | irq;
        self.mmio.write32(REG_VP_INT_CLR0, val);
        self.mmio.write32(REG_VP_INT_EN0, val);
    }

    fn program_plane(&self, mode: &Mode, buffer: BufferConfig) {
        let base = CLUSTER0_BASE;
        let act = ((u32::from(mode.vactive) - 1) << 16) | (u32::from(mode.hactive) - 1);
        // Cluster0-win0: VOP2_FMT_ARGB8888 (0), linear, RB_SWAP=0.
        self.mmio.write32(base + CLUSTER_WIN_CTRL0, 0);
        self.mmio.write32(base + CLUSTER_WIN_CTRL1, 0);
        // RK3588 Cluster0 AXI read ids: bus 0, yrgb 2, uv 3.
        self.mmio.write32(base + CLUSTER_WIN_CTRL2, 2 | (3 << 5));
        self.mmio.write32(base + CLUSTER_WIN_YRGB_MST, buffer.phys as u32);
        self.mmio.write32(base + CLUSTER_WIN_YRGB_VIR, buffer.stride / 4);
        self.mmio.write32(base + CLUSTER_WIN_ACT_INFO, act);
        self.mmio.write32(base + CLUSTER_WIN_DSP_INFO, act);
        self.mmio.write32(base + CLUSTER_WIN_DSP_ST, 0);
        self.mmio.write32(base + CLUSTER_WIN_SCL_FACTOR_YRGB, 0);
        self.mmio.write32(base + CLUSTER_WIN_TRANSFORM_OFFSET, 0);
        // Linear XRGB8888 + window enable.
        self.mmio.write32(base + CLUSTER_WIN_CTRL0, 1);
        self.mmio.write32(base + CLUSTER_CTRL, 1);
    }

    fn program_timing(&self, mode: &Mode, timing: &Vop2Timing) {
        let vp = VP0_BASE;
        self.mmio.write32(vp + VP_MIPI_CTRL, 0);
        self.mmio.write32(vp + VP_DSP_HTOTAL_HS_END, timing.htotal_hs_end);
        self.mmio.write32(vp + VP_DSP_HACT_ST_END, timing.hact_st_end);
        self.mmio.write32(vp + VP_DSP_VACT_ST_END, timing.vact_st_end);
        self.mmio.write32(vp + VP_DSP_VTOTAL_VS_END, timing.vtotal_vs_end);
        self.mmio.write32(vp + VP_DSP_BG, 0);
        // vop2_post_config: full-frame, no post scaling.
        self.mmio.write32(vp + VP_POST_DSP_HACT_INFO, timing.hact_st_end);
        self.mmio.write32(vp + VP_POST_DSP_VACT_INFO, timing.vact_st_end);
        self.mmio.write32(vp + VP_POST_SCL_FACTOR_YRGB, 0x1000_1000);
        self.mmio.write32(vp + VP_POST_SCL_CTRL, 0);
        let act_end = timing.vact_st_end & 0xFFFF;
        self.mmio.write32(REG_VP_LINE_FLAG0, (act_end << 16) | act_end);
        let _ = mode;
    }

    pub fn enable(
        &mut self,
        mode: Mode,
        front: BufferConfig,
        back: BufferConfig,
        fb: &Framebuffer2D,
        mem: &mut impl FrameMemory,
        now_ns: u64,
    ) -> Result<()> {
        let timing = timing_registers(&mode)?;
        validate_buffer(front, &mode)?;
        validate_buffer(back, &mode)?;
        if front.phys == back.phys {
            return Err("vop2: front and back buffers must be distinct");
        }
        // Prepare the initial scanout buffer before enabling the controller;
        // memory failure leaves all hardware untouched.
        compose(&mode, front, fb, self.cursor.as_ref(), mem)?;
        mem.sync_for_device(front.phys)?;

        self.platform.enable_power()?;
        self.platform.enable_clocks()?;
        let version = self.mmio.read32(REG_VERSION_INFO);
        if version != VOP_VERSION_RK3588 {
            self.platform.disable_clocks();
            return Err("vop2: hardware version mismatch");
        }
        if let Err(e) = self.platform.set_dclk(timing.dclk_khz) {
            self.platform.disable_clocks();
            return Err(e);
        }
        if let Err(e) = self.platform.reset() {
            self.platform.disable_clocks();
            return Err(e);
        }
        self.core_init();
        if let Err(e) = self.link_hdmi0(&mode) {
            self.platform.disable_clocks();
            return Err(e);
        }
        // Overlay layer/port selection for Cluster0 -> VP0, one layer.
        self.mmio.write32(OVL_CTRL, 0);
        self.mmio.write32(OVL_PORT_SEL, OVL_PORT_SEL_VP0_CLUSTER0);
        self.mmio.write32(OVL_LAYER_SEL, 0);
        self.program_timing(&mode, &timing);
        self.program_plane(&mode, front);
        self.cfg_done();
        self.mmio.write32(VP0_BASE + VP_DSP_CTRL, timing.vp_dsp_ctrl);
        self.enable_vblank_irq();

        self.mode = Some(mode);
        self.enabled = true;
        self.buffers = [front, back];
        self.front = 0;
        self.front_phys = front.phys;
        self.pending = None;
        self.vblank_seq = 0;
        self.last_vblank_ns = now_ns;
        self.last_signaled_fence = None;
        Ok(())
    }

    pub fn set_cursor(
        &mut self,
        image: CursorImage,
        x: i32,
        y: i32,
        visible: bool,
    ) -> Result<()> {
        if !visible {
            self.cursor = None;
            return Ok(());
        }
        if image.width == 0 || image.height == 0 || image.width > 256 || image.height > 256 {
            return Err("vop2: cursor dimensions out of range");
        }
        let expected = (image.width as usize)
            .checked_mul(image.height as usize)
            .ok_or("vop2: cursor size overflow")?;
        if image.pixels.len() != expected {
            return Err("vop2: cursor pixel count mismatch");
        }
        self.cursor = Some(Cursor { image, x, y });
        Ok(())
    }

    pub fn hide_cursor(&mut self) {
        self.cursor = None;
    }

    /// Queue a complete-frame flip into the non-front buffer, or coalesce the
    /// latest complete frame into an already pending non-front flip.
    ///
    /// The whole source framebuffer is copied (clipped to the active mode),
    /// then the back-buffer address is programmed and `cfg_done` issued so the
    /// atomic switch happens at the next vblank. The active front buffer is
    /// rejected while still being scanned out; the pending flip's out fence
    /// and timeout deadline are replaced by the latest complete frame.
    pub fn queue_flip(
        &mut self,
        target_phys: u64,
        fb: &Framebuffer2D,
        mem: &mut impl FrameMemory,
        out_fence: Option<u32>,
        now_ns: u64,
    ) -> Result<()> {
        if !self.enabled {
            return Err("vop2: display not enabled");
        }
        let mode = self.mode.ok_or("vop2: no active mode")?;
        let target_slot = if self.buffers[0].phys == target_phys {
            0
        } else if self.buffers[1].phys == target_phys {
            1
        } else {
            return Err("vop2: unknown scanout buffer");
        };
        if target_slot == self.front {
            return Err("vop2: scanout buffer still front (not released)");
        }
        // A pending flip targets this same non-front buffer, so coalesce the
        // latest complete frame into it and replace the pending fence/deadline.
        let buffer = self.buffers[target_slot];
        compose(&mode, buffer, fb, self.cursor.as_ref(), mem)?;
        mem.sync_for_device(target_phys)?;
        self.mmio
            .write32(CLUSTER0_BASE + CLUSTER_WIN_YRGB_MST, target_phys as u32);
        self.cfg_done();
        self.pending = Some(PendingFlip {
            slot: Some(target_slot),
            phys: target_phys,
            out_fence,
            deadline_ns: now_ns.saturating_add(FLIP_TIMEOUT_NS),
        });
        Ok(())
    }

    /// Queue a scanout flip to an arbitrary DMA address, for a GPU-rendered
    /// buffer that is not one of the two CPU double-buffer slots.  No CPU
    /// composition or cursor is performed; the GPU owns the pixels.
    pub fn queue_flip_direct(
        &mut self,
        target_phys: u64,
        out_fence: Option<u32>,
        now_ns: u64,
    ) -> Result<()> {
        if !self.enabled {
            return Err("vop2: display not enabled");
        }
        if self.pending.is_some() {
            return Err("vop2: flip already pending");
        }
        if target_phys == 0 || !target_phys.is_multiple_of(4) {
            return Err("vop2: bad direct scanout address");
        }
        self.mmio
            .write32(CLUSTER0_BASE + CLUSTER_WIN_YRGB_MST, target_phys as u32);
        self.cfg_done();
        self.pending = Some(PendingFlip {
            slot: None,
            phys: target_phys,
            out_fence,
            deadline_ns: now_ns.saturating_add(FLIP_TIMEOUT_NS),
        });
        Ok(())
    }

    pub fn handle_vblank(&mut self, timestamp_ns: u64) -> Result<Option<VblankEvent>> {
        if !self.enabled {
            return Err("vop2: vblank while disabled");
        }
        let status = self.mmio.read32(REG_VP_INT_STATUS0);
        if status != 0 {
            let clear = (status << 16) | status;
            self.mmio.write32(REG_VP_INT_CLR0, clear);
        }
        if status & VOP_IRQ_FS_FIELD == 0 {
            return Ok(None);
        }
        if timestamp_ns < self.last_vblank_ns {
            return Err("vop2: non-monotonic vblank timestamp");
        }
        self.vblank_seq = self.vblank_seq.wrapping_add(1);
        self.last_vblank_ns = timestamp_ns;
        let displayed_before = self.front_phys;
        if let Some(pending) = self.pending.take() {
            if let Some(slot) = pending.slot {
                self.front = slot;
            }
            self.front_phys = pending.phys;
            self.last_signaled_fence = pending.out_fence;
            Ok(Some(VblankEvent {
                sequence: self.vblank_seq,
                timestamp_ns,
                displayed_phys: self.front_phys,
                released_phys: Some(displayed_before),
                out_fence: pending.out_fence,
            }))
        } else {
            Ok(Some(VblankEvent {
                sequence: self.vblank_seq,
                timestamp_ns,
                displayed_phys: displayed_before,
                released_phys: None,
                out_fence: None,
            }))
        }
    }

    pub fn poll_flip_timeout(&mut self, now_ns: u64) -> Result<()> {
        let Some(pending) = self.pending else { return Ok(()) };
        if now_ns < pending.deadline_ns {
            return Ok(());
        }
        self.pending = None;
        let front_phys = self.front_phys;
        self.mmio
            .write32(CLUSTER0_BASE + CLUSTER_WIN_YRGB_MST, front_phys as u32);
        self.cfg_done();
        Err("vop2: flip timeout")
    }

    pub fn front_phys(&self) -> Option<u64> {
        self.enabled.then_some(self.front_phys)
    }

    pub fn pending_phys(&self) -> Option<u64> {
        self.pending.map(|p| p.phys)
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn is_buffer_busy(&self, phys: u64) -> bool {
        if !self.enabled {
            return false;
        }
        self.front_phys == phys || self.pending.is_some_and(|p| p.phys == phys)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn vblank_count(&self) -> u32 {
        self.vblank_seq
    }

    pub fn last_vblank_timestamp_ns(&self) -> u64 {
        self.last_vblank_ns
    }

    pub fn last_signaled_fence(&self) -> Option<u32> {
        self.last_signaled_fence
    }

    pub fn mode(&self) -> Option<&Mode> {
        self.mode.as_ref()
    }

    /// RK3588 `rk3588_set_intf_mux` HDMI0 link for VP0 (kept separate so the
    /// HDMI core can re-assert it in its link setup sequence).
    pub fn link_hdmi0(&mut self, mode: &Mode) -> Result<()> {
        let timing = timing_registers(mode)?;
        let die = self.mmio.read32(REG_DSP_IF_EN);
        let die = (die & !(HDMI0_IF_EN | HDMI0_IF_MUX_MASK)) | timing.dsp_if_en_bits;
        self.mmio.write32(REG_DSP_IF_EN, die);
        let div = self.mmio.read32(REG_DSP_IF_CTRL);
        let div =
            (div & !(HDMI0_PCLK_DIV_MASK | HDMI0_DCLK_DIV_MASK)) | timing.dsp_if_ctrl;
        self.mmio.write32(REG_DSP_IF_CTRL, div);
        let pol = self.mmio.read32(REG_DSP_IF_POL) | timing.dsp_if_pol_bit;
        self.mmio.write32(REG_DSP_IF_POL, pol);
        self.mmio.write32(VP0_BASE + VP_CLK_CTRL, timing.vp_clk_ctrl);
        self.platform
            .set_hdmi0_sync_polarity(mode.hsync_pos, mode.vsync_pos)?;
        Ok(())
    }

    pub fn disable(&mut self) -> Result<()> {
        if !self.enabled {
            return Err("vop2: display not enabled");
        }
        self.mmio.write32(REG_VP_INT_EN0, VOP_IRQ_FS_FIELD << 16);
        self.mmio.write32(
            VP0_BASE + VP_DSP_CTRL,
            self.mmio.read32(VP0_BASE + VP_DSP_CTRL) | VP_DSP_CTRL_STANDBY,
        );
        self.platform.disable_clocks();
        self.pending = None;
        self.enabled = false;
        Ok(())
    }
}
