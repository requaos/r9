//! Host tests for the RK3588 VOP2 portable core.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use port::devdraw::{Framebuffer2D, Rect};
use port::Result;

use super::edid::Mode;
use super::vop2::*;

// RK3588 VOP2 register offsets (mainline rockchip_drm_vop2.h).
const REG_CFG_DONE: usize = 0x000;
const REG_VERSION_INFO: usize = 0x004;
const REG_SYS_PD_CTRL: usize = 0x034;
const REG_SYS0_INT_CLR: usize = 0x084;
const REG_SYS0_INT_EN: usize = 0x080;
const REG_DSP_IF_EN: usize = 0x028;
const REG_DSP_IF_CTRL: usize = 0x02c;
const REG_DSP_IF_POL: usize = 0x030;
const REG_OVL_LAYER_SEL: usize = 0x604;
const REG_OVL_PORT_SEL: usize = 0x608;
const REG_VP_INT_EN: usize = 0xA0;
const REG_VP_INT_CLR: usize = 0xA4;
const REG_VP_INT_STATUS: usize = 0xA8;
const REG_VP_CLK_CTRL: usize = 0xC0C;
const REG_VP_DSP_CTRL: usize = 0xC00;
const REG_VP_HTOTAL_HS_END: usize = 0xC48;
const REG_VP_HACT_ST_END: usize = 0xC4C;
const REG_VP_VTOTAL_VS_END: usize = 0xC50;
const REG_VP_VACT_ST_END: usize = 0xC54;
const CLUSTER0_BASE: usize = 0x1000;
const CLUSTER_CTRL: usize = 0x100;
const CLUSTER_CTRL_REG: usize = CLUSTER0_BASE + CLUSTER_CTRL;
const ESMART0_BASE: usize = 0x1800;
const SMART_CTRL0: usize = 0x00;
const SMART_CTRL1: usize = 0x04;
const ESMART_REGION0_CTRL: usize = 0x10;
const ESMART_REGION0_YRGB_MST: usize = 0x14;
const ESMART_REGION0_VIR: usize = 0x1C;
const ESMART_REGION0_ACT_INFO: usize = 0x20;
const ESMART_REGION0_DSP_INFO: usize = 0x24;
const ESMART_REGION0_DSP_ST: usize = 0x28;

const YRGB_MST: usize = ESMART0_BASE + ESMART_REGION0_YRGB_MST;
const YRGB_VIR: usize = ESMART0_BASE + ESMART_REGION0_VIR;
const ACT_INFO: usize = ESMART0_BASE + ESMART_REGION0_ACT_INFO;
const DSP_INFO: usize = ESMART0_BASE + ESMART_REGION0_DSP_INFO;
const DSP_ST: usize = ESMART0_BASE + ESMART_REGION0_DSP_ST;
const SMART_CTRL0_REG: usize = ESMART0_BASE + SMART_CTRL0;
const SMART_CTRL1_REG: usize = ESMART0_BASE + SMART_CTRL1;
const ESMART_REGION0_CTRL_REG: usize = ESMART0_BASE + ESMART_REGION0_CTRL;

const FRONT_PA: u64 = 0x1000_0000;
const BACK_PA: u64 = 0x2000_0000;

#[derive(Clone, Default)]
struct MmioShared {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<(bool, usize, u32)>>,
}

#[derive(Clone)]
struct MockMmio {
    shared: Rc<MmioShared>,
}

impl MockMmio {
    fn new() -> Self {
        let mmio = Self { shared: Rc::new(MmioShared::default()) };
        mmio.set(REG_VERSION_INFO, VOP_VERSION_RK3588);
        mmio
    }

    fn set(&self, off: usize, val: u32) {
        self.shared.regs.borrow_mut().insert(off, val);
    }

    fn reg(&self, off: usize) -> u32 {
        self.shared.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn writes(&self, off: usize) -> Vec<u32> {
        self.shared
            .log
            .borrow()
            .iter()
            .filter(|(w, o, _)| *w && *o == off)
            .map(|(_, _, v)| *v)
            .collect()
    }

    fn last_write(&self, off: usize) -> Option<u32> {
        self.writes(off).last().copied()
    }

    fn trigger_vblank(&self) {
        self.set(REG_VP_INT_STATUS, VOP_IRQ_FS_FIELD);
    }

    fn clear_vblank(&self) {
        self.set(REG_VP_INT_STATUS, 0);
    }

}

impl Vop2Mmio for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let val = self.reg(off);
        self.shared.log.borrow_mut().push((false, off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.shared.log.borrow_mut().push((true, off, val));
        self.shared.regs.borrow_mut().insert(off, val);
    }
}

#[derive(Clone)]
struct PlatformShared {
    events: RefCell<Vec<String>>,
    fail_dclk: bool,
    fail_clocks: bool,
}

struct MockPlatform {
    shared: Rc<PlatformShared>,
}

impl MockPlatform {
    fn new() -> (Self, Rc<PlatformShared>) {
        let shared = Rc::new(PlatformShared {
            events: RefCell::new(Vec::new()),
            fail_dclk: false,
            fail_clocks: false,
        });
        (Self { shared: shared.clone() }, shared)
    }

    fn with_failures(fail_clocks: bool, fail_dclk: bool) -> (Self, Rc<PlatformShared>) {
        let shared = Rc::new(PlatformShared {
            events: RefCell::new(Vec::new()),
            fail_dclk,
            fail_clocks,
        });
        (Self { shared: shared.clone() }, shared)
    }
}

impl PlatformShared {
    fn events(&self) -> Vec<String> {
        self.events.borrow().clone()
    }

    fn has(&self, event: &str) -> bool {
        self.events.borrow().iter().any(|e| e == event)
    }
}

impl Vop2Platform for MockPlatform {
    fn enable_power(&mut self) -> Result<()> {
        self.shared.events.borrow_mut().push("power".to_string());
        Ok(())
    }

    fn enable_clocks(&mut self) -> Result<()> {
        self.shared.events.borrow_mut().push("clocks".to_string());
        if self.shared.fail_clocks {
            return Err("mock: clocks failed");
        }
        Ok(())
    }

    fn set_dclk(&mut self, khz: u32) -> Result<()> {
        self.shared.events.borrow_mut().push(format!("dclk:{khz}"));
        if self.shared.fail_dclk {
            return Err("mock: dclk failed");
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.shared.events.borrow_mut().push("reset".to_string());
        Ok(())
    }

    fn set_hdmi0_sync_polarity(&mut self, hsync_pos: bool, vsync_pos: bool) -> Result<()> {
        self.shared.events.borrow_mut().push(format!("polarity:{hsync_pos},{vsync_pos}"));
        Ok(())
    }

    fn disable_clocks(&mut self) {
        self.shared.events.borrow_mut().push("clocks-off".to_string());
    }
}

struct MockMem {
    buffers: BTreeMap<u64, Vec<u8>>,
}

impl MockMem {
    fn new() -> Self {
        Self { buffers: BTreeMap::new() }
    }

    fn register(&mut self, phys: u64, len: usize) {
        self.buffers.insert(phys, vec![0u8; len]);
    }

    fn raw_pixel(&self, phys: u64, stride: u32, x: u32, y: u32) -> u32 {
        let off = (y * stride + x * 4) as usize;
        let buf = self.buffers.get(&phys).expect("buffer");
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn byte(&self, phys: u64, off: usize) -> u8 {
        self.buffers.get(&phys).unwrap()[off]
    }
}

impl FrameMemory for MockMem {
    fn write_row(&mut self, phys: u64, offset: usize, bytes: &[u8]) -> Result<()> {
        let buf = self.buffers.get_mut(&phys).ok_or("mock mem: no buffer")?;
        let end = offset.checked_add(bytes.len()).ok_or("mock mem: overflow")?;
        if end > buf.len() {
            return Err("mock mem: out of range");
        }
        buf[offset..end].copy_from_slice(bytes);
        Ok(())
    }

    fn write32(&mut self, phys: u64, offset: usize, value: u32) -> Result<()> {
        self.write_row(phys, offset, &value.to_le_bytes())
    }

    fn read32(&mut self, phys: u64, offset: usize) -> Result<u32> {
        let buf = self.buffers.get(&phys).ok_or("mock mem: no buffer")?;
        let end = offset.checked_add(4).ok_or("mock mem: overflow")?;
        if end > buf.len() {
            return Err("mock mem: out of range");
        }
        Ok(u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap()))
    }
}

fn xrgb(rgba: u32) -> u32 {
    let r = (rgba >> 24) & 0xFF;
    let g = (rgba >> 16) & 0xFF;
    let b = (rgba >> 8) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn small_mode(width: u16, height: u16) -> Mode {
    Mode {
        pixel_clock_khz: 25_000,
        hactive: width,
        hfp: 8,
        hsync: 4,
        hbp: 8,
        vactive: height,
        vfp: 2,
        vsync: 2,
        vbp: 4,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 0,
    }
}

fn enable_small(
    width: u16,
    height: u16,
    stride: u32,
) -> (Vop2Display<MockMmio, MockPlatform>, MockMmio, Rc<PlatformShared>, MockMem, Mode) {
    let mode = small_mode(width, height);
    let (platform, shared) = MockPlatform::new();
    let mmio = MockMmio::new();
    let mut mem = MockMem::new();
    mem.register(FRONT_PA, (stride * u32::from(height)) as usize);
    mem.register(BACK_PA, (stride * u32::from(height)) as usize);
    let fb = Framebuffer2D::new(u32::from(width), u32::from(height), 0x102030FF);
    let mut disp = Vop2Display::new(mmio.clone(), platform);
    disp.enable(
        mode,
        BufferConfig::new(FRONT_PA, stride),
        BufferConfig::new(BACK_PA, stride),
        &fb,
        &mut mem,
        0,
    )
    .expect("enable");
    (disp, mmio, shared, mem, mode)
}

fn full_frame_mismatch(
    mem: &MockMem,
    phys: u64,
    stride: u32,
    fb: &Framebuffer2D,
) -> Option<String> {
    let mut total = 0usize;
    let mut first = None;
    for y in 0..fb.height() {
        for x in 0..fb.width() {
            let got = mem.raw_pixel(phys, stride, x, y);
            let expected = xrgb(fb.pixel(x as i32, y as i32).expect("oracle pixel"));
            if got != expected {
                total += 1;
                if first.is_none() {
                    first = Some(format!(
                        "first mismatch at ({x},{y}): got {got:#010x}, expected {expected:#010x}"
                    ));
                }
            }
        }
    }
    if total == 0 {
        None
    } else {
        Some(format!(
            "{total} of {} pixels differ at phys {phys:#x}; {}",
            fb.width() * fb.height(),
            first.unwrap_or_default()
        ))
    }
}

fn assert_full_frame(
    mem: &MockMem,
    phys: u64,
    stride: u32,
    fb: &Framebuffer2D,
    label: &str,
) {
    if let Some(mismatch) = full_frame_mismatch(mem, phys, stride, fb) {
        panic!("{label}: {mismatch}");
    }
}

#[test]
fn timing_registers_cover_1080p60_1440p60_and_4k_tmds() {
    let t = timing_registers(&Mode::MODE_1080P60).expect("1080p60 timing");
    assert_eq!(t.htotal_hs_end, (2200 << 16) | 44);
    assert_eq!(t.hact_st_end, (192 << 16) | 2112);
    assert_eq!(t.vtotal_vs_end, (1125 << 16) | 5);
    assert_eq!(t.vact_st_end, (41 << 16) | 1121);
    assert_eq!(t.vp_clk_ctrl, 0x0e);
    assert_eq!(t.dsp_if_ctrl, 0x0006_0000);
    assert_eq!(t.dsp_if_en_bits, 1 << 3);
    assert_eq!(t.dsp_if_pol_bit, 1 << 28);
    assert_eq!(t.vp_dsp_ctrl, VP_OUT_MODE_AAAA);
    assert_eq!(t.dclk_khz, 148_500);

    let t = timing_registers(&Mode::MODE_1440P60).expect("1440p60 timing");
    assert_eq!(t.htotal_hs_end, (2720 << 16) | 32);
    assert_eq!(t.hact_st_end, (112 << 16) | 2672);
    assert_eq!(t.vtotal_vs_end, (1481 << 16) | 5);
    assert_eq!(t.vact_st_end, (38 << 16) | 1478);
    assert_eq!(t.dclk_khz, 241_500);

    let t = timing_registers(&Mode::MODE_4K30).expect("4k30 timing");
    assert_eq!(t.htotal_hs_end, (4400 << 16) | 88);
    assert_eq!(t.hact_st_end, (384 << 16) | 4224);
    assert_eq!(t.vtotal_vs_end, (2250 << 16) | 10);
    assert_eq!(t.vact_st_end, (82 << 16) | 2242);
    assert_eq!(t.dclk_khz, 297_000);

    let t = timing_registers(&Mode::MODE_4K60).expect("4k60 timing");
    assert_eq!(t.htotal_hs_end, (4400 << 16) | 88);
    assert_eq!(t.vtotal_vs_end, (2250 << 16) | 10);
    assert_eq!(t.dclk_khz, 594_000);

    // Invalid/unsupported timings fail cleanly.
    let mut interlaced = Mode::MODE_1080P60;
    interlaced.interlaced = true;
    assert!(timing_registers(&interlaced).is_err());
    let mut zero_sync = Mode::MODE_1080P60;
    zero_sync.hsync = 0;
    assert!(timing_registers(&zero_sync).is_err());
    let eight_k = Mode {
        pixel_clock_khz: 1_188_000,
        hactive: 7680,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 4320,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 0,
    };
    assert!(timing_registers(&eight_k).is_err());
    let mut fast = Mode::MODE_4K60;
    fast.pixel_clock_khz = 601_000;
    assert!(timing_registers(&fast).is_err());
}

#[test]
fn enable_programs_vp0_1080p60_plane_timing_and_full_frame_copy() {
    let (platform, shared) = MockPlatform::new();
    let mmio = MockMmio::new();
    let mut mem = MockMem::new();
    let stride = 1920 * 4;
    mem.register(FRONT_PA, stride as usize * 1080);
    mem.register(BACK_PA, stride as usize * 1080);
    let fb = Framebuffer2D::new(1920, 1080, 0x112233FF);
    let mut disp = Vop2Display::new(mmio.clone(), platform);

    disp.enable(
        Mode::MODE_1080P60,
        BufferConfig::new(FRONT_PA, stride),
        BufferConfig::new(BACK_PA, stride),
        &fb,
        &mut mem,
        0,
    )
    .expect("enable 1080p60");
    assert!(disp.is_enabled());
    assert_eq!(disp.front_phys(), Some(FRONT_PA));
    assert_eq!(disp.pending_phys(), None);
    assert_eq!(disp.mode(), Some(&Mode::MODE_1080P60));

    let events = shared.events();
    assert_eq!(events, vec![
        "power".to_string(),
        "clocks".to_string(),
        "dclk:148500".to_string(),
        "reset".to_string(),
        "polarity:true,true".to_string(),
    ]);

    assert_eq!(mmio.reg(YRGB_MST), FRONT_PA as u32);
    assert_eq!(mmio.reg(YRGB_VIR), 1920);
    assert_eq!(mmio.reg(ACT_INFO), (1079 << 16) | 1919);
    assert_eq!(mmio.reg(DSP_INFO), (1079 << 16) | 1919);
    assert_eq!(mmio.reg(DSP_ST), 0);
    assert_eq!(mmio.reg(SMART_CTRL0_REG), 0, "linear ARGB8888, no RB swap");
    assert_eq!(mmio.reg(SMART_CTRL1_REG), (0x0a << 4) | (0x0b << 12));
    assert_eq!(mmio.reg(ESMART_REGION0_CTRL_REG), 1, "Esmart0 enabled");
    assert_eq!(mmio.reg(CLUSTER_CTRL_REG), 0, "Cluster0 disabled");
    assert_eq!(mmio.reg(REG_OVL_PORT_SEL), 0x0000_7880);
    assert_eq!(mmio.reg(REG_OVL_LAYER_SEL), 2);
    assert_eq!(mmio.reg(REG_VP_HTOTAL_HS_END), (2200 << 16) | 44);
    assert_eq!(mmio.reg(REG_VP_HACT_ST_END), (192 << 16) | 2112);
    assert_eq!(mmio.reg(REG_VP_VTOTAL_VS_END), (1125 << 16) | 5);
    assert_eq!(mmio.reg(REG_VP_VACT_ST_END), (41 << 16) | 1121);
    assert_eq!(mmio.reg(REG_VP_DSP_CTRL), VP_OUT_MODE_AAAA);
    assert_eq!(mmio.reg(REG_VP_CLK_CTRL), 0x0e);
    assert_eq!(mmio.reg(REG_DSP_IF_CTRL) & 0x0007_0000, 0x0006_0000);
    assert_eq!(mmio.reg(REG_DSP_IF_EN) & 0x0003_0008, 0x0000_0008);
    assert_eq!(mmio.reg(REG_DSP_IF_POL) & (1 << 28), 1 << 28);
    assert_ne!(mmio.reg(REG_CFG_DONE) & 0x0001_8001, 0);
    assert_eq!(mmio.reg(REG_VP_INT_EN), VOP_IRQ_FS_FIELD << 16 | VOP_IRQ_FS_FIELD);
    assert_eq!(mmio.reg(REG_VP_INT_CLR), VOP_IRQ_FS_FIELD << 16 | VOP_IRQ_FS_FIELD);
    assert_eq!(mmio.reg(REG_SYS0_INT_EN), 0x0002_0002);
    assert_eq!(mmio.reg(REG_SYS0_INT_CLR), 0x0002_0002);
    assert_eq!(mmio.reg(REG_SYS_PD_CTRL) & 0x8F, 0, "VOP2 power domains enabled");

    // Full-frame CPU copy: Plan 9 0xRRGGBBAA -> linear XRGB8888 LE.
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 0, 0), 0xFF11_2233);
    assert_eq!(mem.byte(FRONT_PA, 0), 0x33);
    assert_eq!(mem.byte(FRONT_PA, 1), 0x22);
    assert_eq!(mem.byte(FRONT_PA, 2), 0x11);
    assert_eq!(mem.byte(FRONT_PA, 3), 0xFF);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 1919, 1079), 0xFF11_2233);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 0, 0), 0);
}

#[test]
fn enable_programs_1440p_and_4k_modes() {
    for (mode, dclk, width, height) in [
        (Mode::MODE_1440P60, 241_500u32, 2560u32, 1440u32),
        (Mode::MODE_4K30, 297_000, 3840, 2160),
        (Mode::MODE_4K60, 594_000, 3840, 2160),
    ] {
        let (platform, shared) = MockPlatform::new();
        let mmio = MockMmio::new();
        let stride = width * 4;
        let mut mem = MockMem::new();
        mem.register(FRONT_PA, stride as usize * 16);
        mem.register(BACK_PA, stride as usize * 16);
        let fb = Framebuffer2D::new(16, 16, 0xABCDEFFF);
        let mut disp = Vop2Display::new(mmio.clone(), platform);
        disp.enable(
            mode,
            BufferConfig::new(FRONT_PA, stride),
            BufferConfig::new(BACK_PA, stride),
            &fb,
            &mut mem,
            0,
        )
        .unwrap_or_else(|e| panic!("enable {width}x{height}: {e}"));
        assert!(shared.has(&format!("dclk:{dclk}")));
        assert!(shared.has(&format!("polarity:{},{}", mode.hsync_pos, mode.vsync_pos)));
        assert_eq!(mmio.reg(YRGB_VIR), width);
        assert_eq!(mmio.reg(ACT_INFO), (((height - 1) << 16) | (width - 1)));
        assert_eq!(mmio.reg(DSP_INFO), (((height - 1) << 16) | (width - 1)));
        let t = timing_registers(&mode).unwrap();
        assert_eq!(mmio.reg(REG_VP_HTOTAL_HS_END), t.htotal_hs_end);
        assert_eq!(mmio.reg(REG_VP_HACT_ST_END), t.hact_st_end);
        assert_eq!(mmio.reg(REG_VP_VTOTAL_VS_END), t.vtotal_vs_end);
        assert_eq!(mmio.reg(REG_VP_VACT_ST_END), t.vact_st_end);
        assert_eq!(mmio.reg(REG_VP_DSP_CTRL), VP_OUT_MODE_AAAA);
        assert_eq!(mem.raw_pixel(FRONT_PA, stride, 0, 0), 0xFFAB_CDEF);
    }
}

#[test]
fn enable_rejects_invalid_timing_buffers_and_platform_failures() {
    let (platform, shared) = MockPlatform::new();
    let mmio = MockMmio::new();
    let mut mem = MockMem::new();
    let valid_stride = 1920 * 4;
    mem.register(FRONT_PA, valid_stride as usize * 16);
    mem.register(BACK_PA, valid_stride as usize * 16);
    let fb = Framebuffer2D::new(16, 16, 0);
    let mut disp = Vop2Display::new(mmio.clone(), platform);

    let mut bad_mode = Mode::MODE_1080P60;
    bad_mode.hsync = 0;
    assert!(disp
        .enable(
            bad_mode,
            BufferConfig::new(FRONT_PA, 1920 * 4),
            BufferConfig::new(BACK_PA, 1920 * 4),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(shared.events().is_empty(), "invalid timing must not touch platform");

    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(FRONT_PA, 16 * 4 - 4),
            BufferConfig::new(BACK_PA, 16 * 4),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(FRONT_PA, 16 * 4),
            BufferConfig::new(FRONT_PA, 16 * 4),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(0x1_0000_0000, valid_stride),
            BufferConfig::new(BACK_PA, valid_stride),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(shared.events().is_empty());

    // Hardware version mismatch fails closed and disables clocks.
    let bad_version_mmio = MockMmio::new();
    bad_version_mmio.set(REG_VERSION_INFO, 0x4015_8023);
    let (platform, shared) = MockPlatform::new();
    let mut disp = Vop2Display::new(bad_version_mmio, platform);
    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(FRONT_PA, valid_stride),
            BufferConfig::new(BACK_PA, valid_stride),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(shared.has("clocks-off"));

    // dclk programming failure disables clocks.
    let (platform, shared) = MockPlatform::with_failures(false, true);
    let mmio = MockMmio::new();
    let mut disp = Vop2Display::new(mmio, platform);
    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(FRONT_PA, valid_stride),
            BufferConfig::new(BACK_PA, valid_stride),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(shared.has("clocks-off"));

    // Clock enable failure reports cleanly.
    let (platform, shared) = MockPlatform::with_failures(true, false);
    let mmio = MockMmio::new();
    let mut disp = Vop2Display::new(mmio, platform);
    assert!(disp
        .enable(
            Mode::MODE_1080P60,
            BufferConfig::new(FRONT_PA, valid_stride),
            BufferConfig::new(BACK_PA, valid_stride),
            &fb,
            &mut mem,
            0,
        )
        .is_err());
    assert!(!shared.has("reset"));

    // queue_flip/vblank before enable fail cleanly.
    let (platform, _) = MockPlatform::new();
    let mmio = MockMmio::new();
    let mut disp = Vop2Display::new(mmio, platform);
    assert!(disp.queue_flip(FRONT_PA, &fb, &mut mem, Some(1), 0).is_err());
    assert!(disp.handle_vblank(1_000_000).is_err());
    assert!(disp.disable().is_err());
}

#[test]
fn repeated_1080p60_flips_no_tearing_monotonic_and_no_reuse_before_release() {
    let (platform, _shared) = MockPlatform::new();
    let mmio = MockMmio::new();
    let stride = 1920 * 4;
    let mut mem = MockMem::new();
    mem.register(FRONT_PA, stride as usize * 1080);
    mem.register(BACK_PA, stride as usize * 1080);
    let base = xrgb(0x102030FF);
    let mut fb = Framebuffer2D::new(1920, 1080, 0x102030FF);
    let mut disp = Vop2Display::new(mmio.clone(), platform);
    disp.enable(
        Mode::MODE_1080P60,
        BufferConfig::new(FRONT_PA, stride),
        BufferConfig::new(BACK_PA, stride),
        &fb,
        &mut mem,
        0,
    )
    .unwrap();
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 0, 0), base);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 1919, 1079), base);

    let mut last_seq = 0u32;
    let mut last_ts = 0u64;
    let mut front = FRONT_PA;
    let mut back = BACK_PA;
    let rect = Rect::from_coords(100, 50, 116, 66);
    for i in 0..8u32 {
        let rgba = 0xFF000000 | (i << 16) | (i << 8) | 0xFF;
        fb.fill_rect(rect, rgba);
        let fence = 100 + i;
        let ts = 16_666_667u64 * u64::from(i + 1);
        disp.queue_flip(back, &fb, &mut mem, Some(fence), ts)
            .expect("queue flip");
        // Tearing check: logical front must not switch until vblank.
        assert_eq!(disp.front_phys(), Some(front), "front switched before vblank");
        assert_eq!(disp.pending_phys(), Some(back));
        assert!(disp.is_pending());
        assert!(disp.is_buffer_busy(back));
        assert!(disp.is_buffer_busy(front));
        assert_ne!(disp.last_signaled_fence(), Some(fence), "out fence before vblank");
        // Pending target coalesces the latest complete frame; active front is
        // still rejected while scanned out.
        disp.queue_flip(back, &fb, &mut mem, Some(fence), ts)
            .expect("pending target coalesces latest complete frame");
        assert!(disp.queue_flip(front, &fb, &mut mem, Some(999), ts).is_err());
        assert_eq!(disp.pending_phys(), Some(back));
        assert_eq!(
            mem.raw_pixel(back, stride, 100, 50),
            xrgb(rgba),
            "updated rect copied into back buffer"
        );
        // Dirty hint is ignored: every pixel outside the rect is copied too.
        assert_eq!(mem.raw_pixel(back, stride, 0, 0), base);
        assert_full_frame(&mem, back, stride, &fb, "complete frame in pending back buffer");

        mmio.trigger_vblank();
        let event = disp.handle_vblank(ts).expect("vblank").expect("vblank event");
        assert_eq!(event.sequence, last_seq + 1);
        assert_eq!(event.timestamp_ns, ts);
        assert!(event.timestamp_ns > last_ts);
        assert_eq!(event.displayed_phys, back);
        assert_eq!(event.released_phys, Some(front));
        assert_eq!(event.out_fence, Some(fence));
        assert_eq!(disp.last_signaled_fence(), Some(fence));
        assert!(disp.is_enabled());
        assert_eq!(disp.front_phys(), Some(back), "front switches at vblank");
        assert_eq!(disp.pending_phys(), None);
        assert!(!disp.is_pending());
        assert!(!disp.is_buffer_busy(front), "old front released at vblank");
        assert!(disp.is_buffer_busy(back), "new front is busy");
        // Old front is now reusable.
        front = back;
        back = if back == FRONT_PA { BACK_PA } else { FRONT_PA };
        assert_eq_free(&disp, back);
        last_seq = event.sequence;
        last_ts = event.timestamp_ns;
    }

    // Vblank without a pending flip still advances sequence/timestamp.
    mmio.trigger_vblank();
    let ts = last_ts + 16_666_667;
    let event = disp.handle_vblank(ts).unwrap().unwrap();
    assert_eq!(event.sequence, last_seq + 1);
    assert_eq!(event.timestamp_ns, ts);
    assert_eq!(event.displayed_phys, front);
    assert_eq!(event.released_phys, None);
    assert_eq!(event.out_fence, None);
    assert_eq!(disp.vblank_count(), last_seq + 1);
    assert_eq!(disp.last_vblank_timestamp_ns(), ts);

    // Stale/zero status returns no event; non-monotonic timestamp errors.
    mmio.clear_vblank();
    assert_eq!(disp.handle_vblank(ts + 1).unwrap(), None);
    mmio.trigger_vblank();
    assert!(disp.handle_vblank(ts - 1).is_err());
    assert_eq!(disp.vblank_count(), last_seq + 1);
}

fn assert_eq_free(disp: &Vop2Display<MockMmio, MockPlatform>, phys: u64) {
    assert!(!disp.is_buffer_busy(phys));
}

#[test]
fn full_frame_clipping_stride_and_pixel_format() {
    // Destination 64x32 with 16-pixel stride padding; source 80x60.
    let stride = (64 + 16) * 4;
    let (mut disp, _mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    // Front buffer was fully copied on enable; check padded stride write.
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 0, 0), 0xFF10_2030);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 63, 31), 0xFF10_2030);

    // Back buffer is still zero. Queue a smaller source framebuffer; every
    // flip copies the complete frame clipped to the active mode.
    let base = xrgb(0x102030FF);
    let mut fb = Framebuffer2D::new(80, 60, 0x102030FF);
    let inside = Rect::from_coords(10, 5, 70, 40); // clipped to x<64, y<32
    fb.fill_rect(inside, 0xA1B2C3FF);
    // A pixel outside the clipped destination (x=66) is written to the source
    // but must not reach the 64-wide scanout buffer.
    fb.fill_rect(Rect::from_coords(66, 5, 80, 40), 0xDEADBEFF);
    disp.queue_flip(BACK_PA, &fb, &mut mem, Some(7), 0)
        .unwrap();
    // The complete clipped 64x32 source frame is copied, not just one region.
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 0, 0), base);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 9, 4), base);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 10, 5), xrgb(0xA1B2C3FF));
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 63, 31), xrgb(0xA1B2C3FF));
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 63, 0), base);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 0, 31), base);
    // Stride padding and clipped-off source columns remain untouched.
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 64, 5), 0);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 79, 31), 0);
    // Raw byte order for 0xA1B2C3FF -> ARGB 0xFFA1B2C3 LE [C3,B2,A1,FF].
    let off = (5 * stride + 10 * 4) as usize;
    assert_eq!(mem.byte(BACK_PA, off), 0xC3);
    assert_eq!(mem.byte(BACK_PA, off + 1), 0xB2);
    assert_eq!(mem.byte(BACK_PA, off + 2), 0xA1);
    assert_eq!(mem.byte(BACK_PA, off + 3), 0xFF);

    // Complete the flip, then flip again with the same full-frame copy.
    _mmio.trigger_vblank();
    disp.handle_vblank(10).unwrap().unwrap();
    let next = FRONT_PA;
    disp.queue_flip(next, &fb, &mut mem, Some(8), 20).unwrap();
    assert_eq!(mem.raw_pixel(next, stride, 0, 0), base);
    assert_eq!(mem.raw_pixel(next, stride, 64 - 1, 31), xrgb(0xA1B2C3FF));
    assert_eq!(mem.raw_pixel(next, stride, 63, 0), base);
    assert_eq!(mem.raw_pixel(next, stride, 64, 5), 0);
    // Outside source fb dimensions (source is 80x60 > dest 64x32 clipped); all
    // destination pixels are within 64x32.
    _mmio.trigger_vblank();
    disp.handle_vblank(30).unwrap().unwrap();
}

fn blend_expected(dst_rgb: u32, src_rgba: u32) -> u32 {
    let a = src_rgba & 0xFF;
    let sr = (src_rgba >> 24) & 0xFF;
    let sg = (src_rgba >> 16) & 0xFF;
    let sb = (src_rgba >> 8) & 0xFF;
    let dr = (dst_rgb >> 16) & 0xFF;
    let dg = (dst_rgb >> 8) & 0xFF;
    let db = dst_rgb & 0xFF;
    let blend = |s: u32, d: u32| ((s * a + d * (255 - a) + 127) / 255) & 0xFF;
    0xFF00_0000 | (blend(sr, dr) << 16) | (blend(sg, dg) << 8) | blend(sb, db)
}

#[test]
fn software_cursor_compositing_move_blend_and_hide() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let base = xrgb(0x102030FF);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 0, 0), base);

    // 3x2 cursor: opaque red, transparent, opaque green / opaque blue,
    // semi-transparent white, opaque yellow.
    let image = CursorImage {
        width: 3,
        height: 2,
        pixels: vec![
            0xFF0000FF,
            0x00FF0000, // alpha 0 -> transparent
            0x00FF00FF,
            0x0000FFFF,
            0xFFFFFF80,
            0xFFFF00FF,
        ],
    };
    // Cursor images are composited on the CPU on the next flip.
    disp.set_cursor(image.clone(), 10, 5, true).expect("cursor");
    // Cursor compositing must cover the complete frame on every flip.
    let fb = Framebuffer2D::new(64, 32, 0x102030FF);
    // Current front doesn't yet have cursor; flip into back with cursor set.
    disp.queue_flip(BACK_PA, &fb, &mut mem, Some(1), 100)
        .unwrap();
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 10, 5), 0xFFFF_0000);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 11, 5), base);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 12, 5), 0xFF00_FF00);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 10, 6), 0xFF00_00FF);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 11, 6), blend_expected(base, 0xFFFFFF80));
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 12, 6), 0xFFFF_FF00);
    mmio.trigger_vblank();
    disp.handle_vblank(110).unwrap().unwrap();

    // Move the cursor: the old buffer's cursor pixels are restored from fb and
    // the new cursor position is composited into the new back buffer.
    disp.set_cursor(image.clone(), 20, 10, true).unwrap();
    disp.queue_flip(FRONT_PA, &fb, &mut mem, Some(2), 200)
        .unwrap();
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 10, 5), base, "old cursor restored");
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 11, 6), base, "old blended pixel restored");
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 20, 10), 0xFFFF_0000);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 22, 11), 0xFFFF_FF00);
    mmio.trigger_vblank();
    disp.handle_vblank(210).unwrap().unwrap();

    // Hide: full-frame copy restores every pixel previously covered by a cursor.
    disp.hide_cursor();
    disp.queue_flip(BACK_PA, &fb, &mut mem, Some(3), 300)
        .unwrap();
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 10, 5), base);
    assert_eq!(mem.raw_pixel(BACK_PA, stride, 20, 10), base);
    assert_full_frame(&mem, BACK_PA, stride, &fb, "hidden cursor leaves complete frame");
    mmio.trigger_vblank();
    disp.handle_vblank(310).unwrap().unwrap();

    // Cursor clipped at the right/bottom edge only touches in-bounds pixels.
    disp.set_cursor(image, 63, 31, true).unwrap();
    disp.queue_flip(FRONT_PA, &fb, &mut mem, Some(4), 400)
        .unwrap();
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 63, 31), 0xFFFF_0000);
    assert_eq!(mem.raw_pixel(FRONT_PA, stride, 62, 30), base);

    // Invalid cursor image rejected.
    let bad = CursorImage { width: 2, height: 2, pixels: vec![0] };
    assert!(disp.set_cursor(bad, 0, 0, true).is_err());
}

#[test]
fn flip_timeout_cancels_pending_preserves_front_and_allows_reuse() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let fb = Framebuffer2D::new(64, 32, 0x010203FF);
    let ts0 = 1_000u64;
    disp.queue_flip(BACK_PA, &fb, &mut mem, Some(42), ts0).unwrap();
    assert!(disp.is_pending());
    assert_eq!(mmio.reg(YRGB_MST), BACK_PA as u32);
    disp.poll_flip_timeout(ts0 + FLIP_TIMEOUT_NS - 1).expect("not yet timed out");
    assert!(disp.is_pending());
    let err = disp.poll_flip_timeout(ts0 + FLIP_TIMEOUT_NS).unwrap_err();
    assert!(err.contains("timeout"));
    assert!(!disp.is_pending());
    assert_eq!(disp.front_phys(), Some(FRONT_PA), "front preserved on timeout");
    assert_eq!(disp.last_signaled_fence(), None, "out fence not signaled");
    assert_eq!(mmio.reg(YRGB_MST), FRONT_PA as u32, "plane restored to front buffer");
    assert!(!disp.is_buffer_busy(BACK_PA));
    // Target buffer can be queued again after a timeout.
    disp.queue_flip(BACK_PA, &fb, &mut mem, Some(43), ts0 + FLIP_TIMEOUT_NS).unwrap();
    assert!(disp.is_pending());
    mmio.trigger_vblank();
    let event = disp.handle_vblank(ts0 + FLIP_TIMEOUT_NS + 10).unwrap().unwrap();
    assert_eq!(event.released_phys, Some(FRONT_PA));
    assert_eq!(event.out_fence, Some(43));
    assert_eq!(disp.front_phys(), Some(BACK_PA));

    // disable clears the vblank IRQ enable and marks disabled.
    disp.disable().expect("disable");
    assert!(!disp.is_enabled());
    assert_eq!(mmio.last_write(REG_VP_INT_EN), Some(VOP_IRQ_FS_FIELD << 16));
    assert!(disp.queue_flip(FRONT_PA, &fb, &mut mem, Some(44), 0).is_err());
    assert!(disp.handle_vblank(9_999_999).is_err());
}

// P0 RED contract test.
// Classification: HOST MOCK (in-memory MockMmio/MockPlatform/MockMem scanout
// double plus a full-frame pixel oracle). Not a device-packet oracle.
// PHYSICAL HARDWARE GATE PENDING: Orange Pi 5 Pro VOP2/HDMI scanout.
//
// P1 contract: every queued flip copies the complete source framebuffer into
// the selected back buffer, regardless of any scheduling dirty hint.
// Alternating disjoint damage must never resurrect stale pixels or revert
// earlier content. The dirty rectangles here are deliberately alternating
// disjoint halves; the source framebuffer oracle keeps both updates present.
#[test]
fn p0_red_vop2_alternating_disjoint_damage_requires_full_frame_copy() {
    let stride = (64 + 16) * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let left = Rect::from_coords(0, 0, 32, 32);
    let right = Rect::from_coords(32, 0, 64, 32);
    let mut oracle = Framebuffer2D::new(64, 32, 0x102030FF);
    assert_full_frame(&mem, FRONT_PA, stride, &oracle, "enable initial full frame");

    let mut violations: Vec<String> = Vec::new();
    let mut front = FRONT_PA;
    let mut back = BACK_PA;
    let mut seq = 0u32;
    for (frame, rect, color) in [
        (1u32, left, 0xFF0000FFu32),
        (2, right, 0x0000FFFF),
        (3, left, 0xC00040FF),
        (4, right, 0x0080FFFF),
    ] {
        oracle.fill_rect(rect, color);
        let fence = 100 + frame;
        let ts = 16_666_667u64 * u64::from(frame);
        if let Err(e) = disp.queue_flip(back, &oracle, &mut mem, Some(fence), ts) {
            violations.push(format!("frame {frame}: queue_flip({back:#x}) failed: {e}"));
            break;
        }
        if let Some(mismatch) = full_frame_mismatch(&mem, back, stride, &oracle) {
            violations.push(format!(
                "frame {frame}: back buffer after queue_flip: {mismatch}"
            ));
        }
        let expected_front = front;
        front = back;
        back = if back == FRONT_PA { BACK_PA } else { FRONT_PA };
        mmio.trigger_vblank();
        let event = disp.handle_vblank(ts).expect("vblank").expect("vblank event");
        seq = event.sequence;
        if event.displayed_phys != front || event.released_phys != Some(expected_front) {
            violations.push(format!("frame {frame}: unexpected vblank event {event:?}"));
        }
        if disp.front_phys() != Some(front) {
            violations.push(format!(
                "frame {frame}: front_phys {:?} != expected {front:#x}",
                disp.front_phys()
            ));
        }
        if let Some(mismatch) = full_frame_mismatch(&mem, front, stride, &oracle) {
            violations.push(format!(
                "frame {frame}: displayed front after vblank: {mismatch}"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "VOP2 full-frame copy contract violations:\n{}",
        violations.join("\n")
    );
    assert_eq!(seq, 4, "all four alternating flips should complete");
}

#[test]
fn pending_flip_coalesce_updates_deadline_fence_and_leaves_front_untouched() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let initial = Framebuffer2D::new(64, 32, 0x102030FF);
    let mut first = Framebuffer2D::new(64, 32, 0x111111FF);
    first.fill_rect(Rect::from_coords(0, 0, 16, 16), 0x0000FFFF);
    let mut latest = first.clone();
    latest.fill_rect(Rect::from_coords(24, 8, 56, 28), 0x00FF00FF);
    // Both the initial queue and the coalesce copy complete frames.
    let ts0 = 1_000u64;
    disp.queue_flip(BACK_PA, &first, &mut mem, Some(1), ts0)
        .unwrap();
    let ts1 = ts0 + FLIP_TIMEOUT_NS / 2;
    disp.queue_flip(BACK_PA, &latest, &mut mem, Some(2), ts1)
        .expect("coalesce latest complete frame into pending target");
    assert_eq!(disp.front_phys(), Some(FRONT_PA));
    assert_eq!(disp.pending_phys(), Some(BACK_PA));
    assert_eq!(disp.last_signaled_fence(), None);
    assert_full_frame(&mem, BACK_PA, stride, &latest, "coalesced latest frame");
    assert_full_frame(&mem, FRONT_PA, stride, &initial, "active front untouched");

    // Coalescing refreshed the flip deadline from ts0 to ts1.
    disp.poll_flip_timeout(ts0 + FLIP_TIMEOUT_NS).expect("coalesced deadline not due");
    assert!(disp.is_pending());
    assert!(disp.poll_flip_timeout(ts1 + FLIP_TIMEOUT_NS).unwrap_err().contains("timeout"));
    assert!(!disp.is_pending());
    assert_eq!(disp.last_signaled_fence(), None);
    assert_eq!(mmio.reg(YRGB_MST), FRONT_PA as u32, "timeout restores front plane");
}

// P0 RED contract test.
// Classification: HOST MOCK (in-memory MockMmio/MockPlatform/MockMem scanout
// double). Not a device-packet oracle.
// PHYSICAL HARDWARE GATE PENDING: Orange Pi 5 Pro VOP2/HDMI vblank/release.
//
// P1 contract: calling queue_flip while a flip is pending must return Ok and
// queue/await the latest complete frame instead of failing with "vop2: flip
// already pending" (which production callers surface as "flip still pending").
// Coalescing the latest complete frame into the pending presentation is
// permitted; deferring it to the next released buffer is also permitted. In
// either case the active front is never overwritten while scanned out, out
// fences are signaled only at vblank and in order, and the latest complete
// frame is displayed within at most two vblanks.
#[test]
fn p0_red_vop2_queue_flip_while_pending_coalesces_or_awaits_latest_frame() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let initial = Framebuffer2D::new(64, 32, 0x102030FF);
    let mut frame_a = Framebuffer2D::new(64, 32, 0x112233FF);
    frame_a.fill_rect(Rect::from_coords(8, 8, 24, 24), 0xAA0000FF);
    let mut frame_b = frame_a.clone();
    frame_b.fill_rect(Rect::from_coords(32, 4, 60, 28), 0x0000CCFF);
    frame_b.fill_rect(Rect::from_coords(8, 8, 24, 24), 0x00AA00FF);

    let ts1 = 16_666_667u64;
    disp.queue_flip(BACK_PA, &frame_a, &mut mem, Some(1), ts1)
        .expect("first complete frame queues");
    assert_eq!(disp.front_phys(), Some(FRONT_PA), "front not switched before vblank");
    assert_eq!(disp.pending_phys(), Some(BACK_PA), "first frame pending on back");
    assert_ne!(disp.pending_phys(), disp.front_phys(), "pending target is not front");
    assert!(disp.is_buffer_busy(FRONT_PA), "active front remains busy");
    assert_eq!(disp.last_signaled_fence(), None, "out fence not signaled before vblank");
    assert_full_frame(&mem, BACK_PA, stride, &frame_a, "first queued full frame");
    assert_full_frame(&mem, FRONT_PA, stride, &initial, "active front untouched before vblank");

    // Second complete frame arrives before the first vblank.
    let ts2 = 33_333_333u64;
    let second = disp.queue_flip(BACK_PA, &frame_b, &mut mem, Some(2), ts2);
    assert!(
        second.is_ok(),
        "queue_flip while pending must queue/await the latest complete frame, got: {second:?}"
    );
    assert_eq!(disp.front_phys(), Some(FRONT_PA), "front not switched before vblank");
    assert_ne!(disp.pending_phys(), disp.front_phys(), "pending target is not front");
    assert!(disp.is_buffer_busy(FRONT_PA), "active front remains busy");
    assert_eq!(disp.last_signaled_fence(), None, "out fence not signaled before vblank");
    assert_full_frame(
        &mem,
        FRONT_PA,
        stride,
        &initial,
        "active front not overwritten while active",
    );

    let mut shown_latest = false;
    let mut released_old_front = false;
    let mut observed_fences: Vec<u32> = Vec::new();
    let mut ts = ts2;
    for round in 0..2u32 {
        mmio.trigger_vblank();
        let event = disp.handle_vblank(ts).expect("vblank").expect("vblank event");
        let front = disp.front_phys().expect("front after vblank");
        assert_eq!(event.displayed_phys, front, "event displayed matches front");
        if let Some(fence) = event.out_fence {
            assert!(fence == 1 || fence == 2, "unexpected out fence {fence}");
            if let Some(prev) = observed_fences.last().copied() {
                assert!(
                    fence > prev,
                    "out fences must be signaled in order: {observed_fences:?} then {fence}"
                );
            }
            observed_fences.push(fence);
            assert_eq!(disp.last_signaled_fence(), Some(fence), "fence signaled at vblank");
        }
        let expected_released = if round == 0 { Some(FRONT_PA) } else { Some(BACK_PA) };
        assert_eq!(
            event.released_phys, expected_released,
            "round {round}: released buffer after vblank"
        );
        if event.released_phys == Some(FRONT_PA) {
            released_old_front = true;
        }
        if full_frame_mismatch(&mem, front, stride, &frame_b).is_none() {
            shown_latest = true;
        } else if let Some(mismatch) = full_frame_mismatch(&mem, front, stride, &frame_a) {
            panic!(
                "round {round}: displayed front {front:#x} is neither complete frame A nor latest B: {mismatch}"
            );
        }
        if shown_latest {
            break;
        }
        ts += 16_666_667;
    }
    assert!(released_old_front, "old front released at first vblank");
    assert!(shown_latest, "latest complete frame displayed within two vblanks");
    assert_eq!(
        observed_fences.last().copied(),
        Some(2),
        "latest frame's out fence signaled in order"
    );
}

// P0 baseline ownership test (currently GREEN; not RED).
// Classification: HOST MOCK (in-memory MockMmio/MockPlatform/MockMem scanout
// double). Not a device-packet oracle.
// PHYSICAL HARDWARE GATE PENDING: Orange Pi 5 Pro VOP2/HDMI vblank/release.
//
// Baseline oracle evidence for display-release ownership: the active front
// cannot be targeted/overwritten before vblank release, the pending target is
// never the front, out_fence is signaled only at vblank, and a released buffer
// only becomes free/reusable after the vblank release.
#[test]
fn baseline_vop2_display_release_ownership_and_fence_timing() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let initial = Framebuffer2D::new(64, 32, 0x102030FF);
    let mut next = initial.clone();
    next.fill_rect(Rect::from_coords(4, 4, 60, 28), 0x336699FF);

    // No pending flip: targeting the active front buffer is rejected without
    // touching its pixels.
    let active_front = disp.queue_flip(FRONT_PA, &next, &mut mem, Some(99), 0);
    assert!(active_front.is_err(), "active front must not be targeted before release");
    assert_eq!(disp.front_phys(), Some(FRONT_PA));
    assert_eq!(disp.pending_phys(), None);
    assert_full_frame(
        &mem,
        FRONT_PA,
        stride,
        &initial,
        "rejected active-front target leaves front untouched",
    );

    disp.queue_flip(BACK_PA, &next, &mut mem, Some(7), 1_000)
        .expect("queue complete frame");
    assert_eq!(disp.front_phys(), Some(FRONT_PA), "front switches only at vblank");
    assert_eq!(disp.pending_phys(), Some(BACK_PA), "pending target is back");
    assert_ne!(disp.pending_phys(), disp.front_phys(), "pending target is not front");
    assert!(disp.is_buffer_busy(FRONT_PA), "active front is busy before release");
    assert!(disp.is_buffer_busy(BACK_PA), "pending target is busy before vblank");
    assert_eq!(disp.last_signaled_fence(), None, "out_fence not signaled before vblank");
    assert_full_frame(&mem, FRONT_PA, stride, &initial, "active front not overwritten");
    assert_full_frame(&mem, BACK_PA, stride, &next, "pending target holds complete frame");

    mmio.trigger_vblank();
    let event = disp.handle_vblank(16_666_667).expect("vblank").expect("vblank event");
    assert_eq!(event.displayed_phys, BACK_PA);
    assert_eq!(event.released_phys, Some(FRONT_PA));
    assert_eq!(event.out_fence, Some(7));
    assert_eq!(disp.last_signaled_fence(), Some(7), "out_fence signaled at vblank");
    assert_eq!(disp.front_phys(), Some(BACK_PA), "front switches at vblank");
    assert_eq!(disp.pending_phys(), None);
    assert!(!disp.is_buffer_busy(FRONT_PA), "released buffer free only after vblank");
    assert!(disp.is_buffer_busy(BACK_PA), "displayed front remains busy");
    assert_full_frame(&mem, BACK_PA, stride, &next, "displayed front matches full frame");

    // The released buffer can now be reused as the next pending target.
    let mut third = next.clone();
    third.fill_rect(Rect::from_coords(0, 0, 8, 8), 0xABCDEFFF);
    disp.queue_flip(FRONT_PA, &third, &mut mem, Some(8), 20_000_000)
        .expect("reuse released front");
    assert_eq!(disp.pending_phys(), Some(FRONT_PA));
    assert_ne!(disp.pending_phys(), disp.front_phys(), "pending target is not front");
    assert_full_frame(&mem, FRONT_PA, stride, &third, "released buffer reused after release");
    mmio.trigger_vblank();
    let event = disp.handle_vblank(33_333_333).expect("vblank").expect("vblank event");
    assert_eq!(event.displayed_phys, FRONT_PA);
    assert_eq!(event.released_phys, Some(BACK_PA));
    assert_eq!(event.out_fence, Some(8));
}

// P4 contract: sustained input-rate complete-frame submissions while a flip is
// pending always coalesce into the non-front back buffer (never surfacing
// "flip already pending"), protect the active front, and signal the latest
// out fence and release strictly at vblank in order.
#[test]
fn sustained_pending_flip_coalescing_preserves_front_and_release_ordering() {
    let stride = 64 * 4;
    let (mut disp, mmio, _shared, mut mem, _mode) = enable_small(64, 32, stride);
    let initial = Framebuffer2D::new(64, 32, 0x102030FF);
    assert_full_frame(&mem, FRONT_PA, stride, &initial, "initial front");
    let mut oracle = initial.clone();
    let mut shown = initial.clone();
    let mut front = FRONT_PA;
    let mut back = BACK_PA;
    let mut last_seq = 0u32;
    let mut last_signaled: Option<u32> = None;
    let mut ts = 0u64;

    for frame in 1..=24u32 {
        let mut frame_fence = 0u32;
        for sub in 0..4u32 {
            let r = ((frame * 11 + sub * 7) % 56) as u32;
            let g = ((frame * 5 + sub * 3) % 48) as u32;
            let b = ((frame * 3 + sub * 13) % 64) as u32;
            let color = (r << 24) | (g << 16) | (b << 8) | 0xFF;
            let rect = Rect::from_coords(
                (frame as i32 * 7 + sub as i32 * 5) % 56,
                (frame as i32 * 5 + sub as i32 * 3) % 28,
                64,
                32,
            );
            oracle.fill_rect(rect, color);
            let fence = frame * 10 + sub;
            frame_fence = fence;
            ts += 1_000_000;
            disp.queue_flip(back, &oracle, &mut mem, Some(fence), ts)
                .unwrap_or_else(|e| panic!("frame {frame}/{sub}: pending flip error: {e}"));
            assert_eq!(disp.front_phys(), Some(front), "front must not switch before vblank");
            assert_eq!(disp.pending_phys(), Some(back));
            assert_ne!(disp.front_phys(), disp.pending_phys());
            assert!(disp.is_buffer_busy(front));
            assert!(disp.is_buffer_busy(back));
            assert_eq!(disp.last_signaled_fence(), last_signaled);
            assert_full_frame(&mem, front, stride, &shown, "active front protected while pending");
            assert_full_frame(&mem, back, stride, &oracle, "pending back holds latest complete frame");
            let rejected = disp.queue_flip(front, &oracle, &mut mem, Some(999_999), ts).unwrap_err();
            assert!(rejected.contains("front"), "active front rejection reason: {rejected}");
        }
        mmio.trigger_vblank();
        let event = disp.handle_vblank(ts + 500_000).expect("vblank").expect("vblank event");
        assert_eq!(event.sequence, last_seq + 1);
        last_seq = event.sequence;
        assert_eq!(event.displayed_phys, back);
        assert_eq!(event.released_phys, Some(front));
        assert_eq!(event.out_fence, Some(frame_fence));
        assert!(frame_fence > last_signaled.unwrap_or(0), "out fences signal in order");
        last_signaled = event.out_fence;
        assert_eq!(disp.last_signaled_fence(), last_signaled);
        assert_eq!(disp.front_phys(), Some(back));
        assert_eq!(disp.pending_phys(), None);
        assert!(!disp.is_pending());
        let old_front = front;
        front = back;
        back = if back == FRONT_PA { BACK_PA } else { FRONT_PA };
        assert!(!disp.is_buffer_busy(old_front), "released buffer free after vblank");
        assert!(disp.is_buffer_busy(front), "displayed front busy");
        assert_full_frame(&mem, front, stride, &oracle, "latest complete frame displayed");
        shown = oracle.clone();
    }
    assert_eq!(disp.vblank_count(), last_seq);
}
