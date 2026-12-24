//! RK3588 VOP2 portable core: VP0 primary plane, timings, vblank and flips.
//!
//! RED stub: API surface only; implementation lands in the following commit.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use port::devdraw::{Framebuffer2D, Rect};
use port::Result;

use super::edid::Mode;

pub const VOP_VERSION_RK3588: u32 = 0x4017_6786;
pub const VOP_IRQ_FS_FIELD: u32 = 1 << 5;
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

pub trait Vop2Platform {
    fn enable_power(&mut self) -> Result<()>;
    fn enable_clocks(&mut self) -> Result<()>;
    fn set_dclk(&mut self, khz: u32) -> Result<()>;
    fn reset(&mut self) -> Result<()>;
    fn set_hdmi0_sync_polarity(&mut self, hsync_pos: bool, vsync_pos: bool) -> Result<()>;
    fn disable_clocks(&mut self) {}
}

pub trait FrameMemory {
    fn write_row(&mut self, phys: u64, offset: usize, bytes: &[u8]) -> Result<()>;
    fn write32(&mut self, phys: u64, offset: usize, value: u32) -> Result<()>;
    fn read32(&mut self, phys: u64, offset: usize) -> Result<u32>;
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

pub fn timing_registers(_mode: &Mode) -> Result<Vop2Timing> {
    Err("vop2: not implemented")
}

pub struct Vop2Display<M: Vop2Mmio, P: Vop2Platform> {
    _mmio: M,
    _platform: P,
}

impl<M: Vop2Mmio, P: Vop2Platform> Vop2Display<M, P> {
    pub fn new(mmio: M, platform: P) -> Self {
        Self { _mmio: mmio, _platform: platform }
    }

    pub fn enable(
        &mut self,
        _mode: Mode,
        _front: BufferConfig,
        _back: BufferConfig,
        _fb: &Framebuffer2D,
        _mem: &mut impl FrameMemory,
        _now_ns: u64,
    ) -> Result<()> {
        Err("vop2: not implemented")
    }

    pub fn set_cursor(&mut self, _image: CursorImage, _x: i32, _y: i32, _visible: bool) -> Result<()> {
        Err("vop2: not implemented")
    }

    pub fn hide_cursor(&mut self) {}

    pub fn queue_flip(
        &mut self,
        _target_phys: u64,
        _fb: &Framebuffer2D,
        _dirty: Option<Rect>,
        _mem: &mut impl FrameMemory,
        _out_fence: Option<u32>,
        _now_ns: u64,
    ) -> Result<()> {
        Err("vop2: not implemented")
    }

    pub fn handle_vblank(&mut self, _timestamp_ns: u64) -> Result<Option<VblankEvent>> {
        Err("vop2: not implemented")
    }

    pub fn poll_flip_timeout(&mut self, _now_ns: u64) -> Result<()> {
        Ok(())
    }

    pub fn front_phys(&self) -> Option<u64> {
        None
    }

    pub fn pending_phys(&self) -> Option<u64> {
        None
    }

    pub fn is_pending(&self) -> bool {
        false
    }

    pub fn is_buffer_busy(&self, _phys: u64) -> bool {
        false
    }

    pub fn is_enabled(&self) -> bool {
        false
    }

    pub fn vblank_count(&self) -> u32 {
        0
    }

    pub fn last_vblank_timestamp_ns(&self) -> u64 {
        0
    }

    pub fn last_signaled_fence(&self) -> Option<u32> {
        None
    }

    pub fn mode(&self) -> Option<&Mode> {
        None
    }

    pub fn link_hdmi0(&mut self, _mode: &Mode) -> Result<()> {
        Err("vop2: not implemented")
    }

    pub fn disable(&mut self) -> Result<()> {
        Err("vop2: not implemented")
    }
}
