//! Native HDMI / VOP2 platform glue for the Orange Pi 5 Pro (RK3588S).
//!
//! Gated on both `drv-vop2` and `drv-rockchip-hdmi`.  Every bring-up step is
//! fail-closed: FDT resources are validated first, then CRU/PMU/reset and
//! scanout allocation must succeed before any hardware enable; any error
//! rolls back owned clocks/power/buffers and leaves the SimpleFB `#i` hook
//! untouched.

#![allow(dead_code)]

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use port::devdraw::{Framebuffer2D, Rect};
use port::fdt::{DeviceTree, Node};
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PhysAddr, VirtRange};
use port::smp::LockRank;
use port::Result;

use drivers::edid::{self, Mode};
use drivers::rk3588_display_clk as dispclk;
use drivers::rockchip_hdmi::{
    HdmiLink, HdmiMmio, HdmiQp, HdptxPhy, HdptxPlatform, HdptxReset,
};
use drivers::soc::rk3588_accel::{AccelNode, inventory};
use drivers::soc::rk3588_soc::{GpioPin, GpioV2};
use drivers::vop2::{
    BufferConfig, FrameMemory, VOP_IRQ_FS_FIELD, Vop2Display, Vop2Mmio, Vop2Platform,
};

use super::drivers::{Mmio, map_block};
use super::mem::DMA_LOW_LIMIT;
use crate::pagealloc::{allocate_contiguous_below, deallocate_contiguous};

#[cfg(not(test))]
use port::println;

const SYS_GRF_BASE: u64 = 0xFD58_C000;
const SYS_GRF_SIZE: usize = 0x1000;
const VOP_GRF_BASE: u64 = 0xFD5A_4000;
const VOP_GRF_SIZE: usize = 0x2000;
const VO1_GRF_BASE: u64 = 0xFD5A_8000;
const VO1_GRF_SIZE: usize = 0x4000;
const HDPTXPHY0_GRF_BASE: u64 = 0xFD5E_0000;
const HDPTXPHY0_GRF_SIZE: usize = 0x100;
const HDPTXPHY0_BASE: u64 = 0xFED6_0000;
const IOC_BASE: u64 = 0xFD5F_0000;
const IOC_SIZE: usize = 0x10000;
const GPIO4_BASE: u64 = 0xFEC5_0000;
const GPIO4_SIZE: usize = 0x100;
const VOP_MMU_BASE: u64 = 0xFDD9_7E00;
const VOP_MMU_SIZE: usize = 0x200;

const REF_CLK_HZ: u32 = 1_188_000_000;
const MALI_RELEASED_MAX: usize = 64;
const IRQ_PRIO: u8 = 0xA0;
const POLL_LIMIT: usize = 1000;
const POLL_DELAY_US: u32 = 10;

static LIVE: IrqSpinLock<Option<LiveHdmi>> =
    IrqSpinLock::new("orangepi5pro-hdmi", LockRank::DevMid, None);
static VOP2_INTID: AtomicU32 = AtomicU32::new(0);
static HDMI_HPD_INTID: AtomicU32 = AtomicU32::new(0);
static OWNED_CLOCKS: AtomicU64 = AtomicU64::new(0);
static OWNED_POWER: AtomicU32 = AtomicU32::new(0);

fn opi_delay_us(us: u32) {
    crate::io::delay(us.saturating_mul(1500));
}

#[derive(Clone)]
struct OpiDisplayClocks {
    cru: Mmio,
    pmu: Mmio,
}

impl OpiDisplayClocks {
    fn new(cru: Mmio, pmu: Mmio) -> Self {
        Self { cru, pmu }
    }

    fn controller(&self) -> dispclk::Rk3588DisplayClk<'_, Mmio, Mmio> {
        dispclk::Rk3588DisplayClk::new(&self.cru, &self.pmu)
            .with_delay(opi_delay_us, POLL_LIMIT, POLL_DELAY_US)
    }

    fn rollback_clocks(&self, controller: &dispclk::Rk3588DisplayClk<'_, Mmio, Mmio>, mask: u64) {
        for (index, &id) in dispclk::DISPLAY_CLOCKS.iter().enumerate().rev() {
            if mask & (1u64 << index) != 0 {
                let _ = controller.clock_disable(id);
            }
        }
    }

    fn rollback_power(&self, controller: &dispclk::Rk3588DisplayClk<'_, Mmio, Mmio>, mask: u32) {
        for (index, &id) in dispclk::DISPLAY_POWER_DOMAINS.iter().enumerate().rev() {
            if mask & (1u32 << index) != 0 {
                let _ = controller.power_domain_off(id);
            }
        }
    }

    fn display_power_on(&self) -> Result<()> {
        if dispclk::DISPLAY_POWER_DOMAINS.len() > 32 {
            return Err("orangepi5pro: too many display power domains");
        }
        let controller = self.controller();
        let mut newly_on = 0u32;
        for (index, &id) in dispclk::DISPLAY_POWER_DOMAINS.iter().enumerate() {
            match controller.power_domain_is_on(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = controller.power_domain_on(id) {
                        self.rollback_power(&controller, newly_on);
                        return Err(err);
                    }
                    newly_on |= 1u32 << index;
                }
                Err(err) => {
                    self.rollback_power(&controller, newly_on);
                    return Err(err);
                }
            }
        }
        OWNED_POWER.fetch_or(newly_on, Ordering::Relaxed);
        Ok(())
    }

    fn display_power_off(&self) -> Result<()> {
        let mask = OWNED_POWER.swap(0, Ordering::Relaxed);
        if mask == 0 {
            return Ok(());
        }
        let controller = self.controller();
        let mut first_err = None;
        for (index, &id) in dispclk::DISPLAY_POWER_DOMAINS.iter().enumerate().rev() {
            if mask & (1u32 << index) != 0
                && let Err(err) = controller.power_domain_off(id)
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

    fn display_clocks_on(&self) -> Result<()> {
        if dispclk::DISPLAY_CLOCKS.len() > 64 {
            return Err("orangepi5pro: too many display clocks");
        }
        let controller = self.controller();
        let mut newly_enabled = 0u64;
        for (index, &id) in dispclk::DISPLAY_CLOCKS.iter().enumerate() {
            match controller.clock_is_enabled(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = controller.clock_enable(id) {
                        self.rollback_clocks(&controller, newly_enabled);
                        return Err(err);
                    }
                    newly_enabled |= 1u64 << index;
                }
                Err(err) => {
                    self.rollback_clocks(&controller, newly_enabled);
                    return Err(err);
                }
            }
        }
        OWNED_CLOCKS.fetch_or(newly_enabled, Ordering::Relaxed);
        Ok(())
    }

    fn display_clocks_off(&self) -> Result<()> {
        let mask = OWNED_CLOCKS.swap(0, Ordering::Relaxed);
        if mask == 0 {
            return Ok(());
        }
        let controller = self.controller();
        let mut first_err = None;
        for (index, &id) in dispclk::DISPLAY_CLOCKS.iter().enumerate().rev() {
            if mask & (1u64 << index) != 0
                && let Err(err) = controller.clock_disable(id)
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

    fn reset_hdmi0(&self) -> Result<()> {
        let controller = self.controller();
        let resets = [dispclk::SRST_HDMITX0_REF, dispclk::SRST_HDMIHDP0];
        for &id in &resets {
            controller.reset_assert(id)?;
        }
        opi_delay_us(10);
        for &id in &resets {
            controller.reset_deassert(id)?;
        }
        Ok(())
    }

    fn reset_assert(&self, id: u32) -> Result<()> {
        self.controller().reset_assert(id)
    }

    fn reset_deassert(&self, id: u32) -> Result<()> {
        self.controller().reset_deassert(id)
    }

    fn set_dclk_khz(&self, khz: u32) -> Result<()> {
        self.controller().set_dclk_khz(khz)
    }

    fn set_dclk_from_hdmiphy(&self) -> Result<()> {
        self.controller().set_dclk_from_hdmiphy()
    }

    /// Force the HDPTX PHY reference clock (`clk_usb2phy_hdptxrxphy_ref`) to
    /// its 24 MHz crystal parent with divider 1.  The ROPLL table assumes a
    /// 24 MHz reference.
    fn set_hdptx_phy_ref_24m(&self) -> Result<()> {
        let reg = dispclk::PMU1_CRU_OFFSET + 0x300 + 14 * 4;
        // PMU_CLKSEL_CON(14): mux at bit 14 (0=xin24m, 1=ppll),
        // divider at bits 9..13 (div-1).
        self.cru
            .write32(reg, dispclk::hiword_update(0, 0x1, 14));
        self.cru
            .write32(reg, dispclk::hiword_update(0, 0x1f, 9));
        Ok(())
    }

    /// Program ACLK_VOP_ROOT from CPLL/3 = 500 MHz (Linux's working RK3588
    /// state: CLKSEL_CON(110) = 0x22), with both ACLK gates off during the
    /// mux change.
    fn configure_vop_aclk_500m(&self) -> Result<()> {
        let ctrl = self.controller();
        ctrl.clock_disable(dispclk::ACLK_VOP_ROOT)?;
        ctrl.clock_disable(dispclk::ACLK_VOP)?;
        let sel110 = dispclk::cru_clksel_con(110);
        self.cru.write32(sel110, dispclk::hiword_update(1, 0x7, 5));
        self.cru.write32(sel110, dispclk::hiword_update(2, 0x1f, 0));
        let sel115 = dispclk::cru_clksel_con(115);
        self.cru.write32(sel115, dispclk::hiword_update(0, 0x1, 9));
        Ok(())
    }

    /// Compute the current rate of `clk_hdmitx0_ref` (gate over
    /// `aclk_hdcp1_root`) from the CRU state.  Linux passes this exact
    /// value to `HdmiQp::new` and writes it to TIMER_BASE_CONFIG0.
    fn hdmi_ref_clk_hz(&self) -> u32 {
        fn pll_rate(cru: &Mmio, con0: usize) -> u64 {
            let c0 = cru.read32(con0);
            let c1 = cru.read32(con0 + 4);
            let c2 = cru.read32(con0 + 8);
            let m = (c0 & 0x3ff) as u64;
            let p = (c1 & 0x3f) as u64;
            let s = ((c1 >> 6) & 0x7) as u32;
            let k = (c2 & 0xffff) as u16 as i16 as i64;
            let fin = 24_000_000i64;
            let frac = (k * fin) / 65536;
            let vco = ((m as i64 * fin) + frac) / p as i64;
            if vco <= 0 {
                0
            } else {
                (vco as u64) >> s
            }
        }
        let gpll = pll_rate(&self.cru, dispclk::cru_pll_con(112));
        let cpll = pll_rate(&self.cru, dispclk::cru_pll_con(104));
        let sel157 = self.cru.read32(dispclk::cru_clksel_con(157));
        let ref_parent = if (sel157 >> 7) & 1 == 0 { gpll } else { cpll };
        let halfdiv = ((sel157 >> 2) & 0x1f) as u64;
        let divisor = halfdiv * 2 + 3;
        let refsrc = (ref_parent * 2).div_ceil(divisor);
        let sel128 = self.cru.read32(dispclk::cru_clksel_con(128));
        let parent = match (sel128 >> 5) & 0x3 {
            0 => gpll,
            1 => cpll,
            2 => refsrc,
            _ => 0,
        };
        let div = ((sel128 & 0x1f) + 1) as u64;
        (parent / div) as u32
    }
}

fn wm16(mask: u32, val: u32) -> u32 {
    (val & mask & 0xffff) | ((mask & 0xffff) << 16)
}

/// Apply the HDMI0 `pinctrl-0` groups from the board DTB:
/// hdmim0-tx0-hpd (GPIO1_A5, mux 5), hdmim0-tx0-cec (GPIO4_C1, mux 5),
/// hdmim0-tx0-scl (GPIO4_B7, mux 5), hdmim0-tx0-sda (GPIO4_C0, mux 5) and
/// hdmi0-tx-on-h (GPIO4_B6, mux 0).  Linux programs these through
/// pinctrl-rockchip and requests GPIO4_B6 as the active-low `frl-enable`
/// output (physical high); without them the HPD level and DDC lines never
/// reach the HDMI controller.
fn apply_hdmi_pinctrl(ioc: &Mmio, gpio4: &Mmio) -> Result<()> {
    // (register offset, bit offset, field width, value)
    let writes: [(usize, u32, u32, u32); 5] = [
        // hdmim0-tx0-hpd: bank 1 pin 5, mux 5.
        (0x8024, 4, 0xf, 5),
        // hdmim0-tx0-cec: bank 4 pin 17, mux 5.
        (0x8090, 4, 0xf, 5),
        // hdmim0-tx0-scl: bank 4 pin 15, mux 5.
        (0x808c, 12, 0xf, 5),
        // hdmim0-tx0-sda: bank 4 pin 16, mux 5.
        (0x8090, 0, 0xf, 5),
        // hdmi0-tx-on-h: bank 4 pin 14, mux 0 (GPIO).
        (0x808c, 8, 0xf, 0),
    ];
    for (off, bit, width, val) in writes {
        let mask = width << bit;
        ioc.write32(off, wm16(mask, val << bit));
    }
    // Disable pulls on the HPD and DDC pins (pcfg-pull-none*).
    for (off, bit) in [(0x9110, 10), (0xc144, 12), (0xc144, 14), (0xc148, 0), (0xc148, 2)] {
        ioc.write32(off, wm16(3 << bit, 0));
    }
    // DDC SCL/SDA input schmitt enable and drive levels from pinctrl-0.
    for (off, bit, enable) in [(0xc244, 7, 1), (0xc248, 0, 1)] {
        ioc.write32(off, wm16(1 << bit, enable << bit));
    }
    for (off, bit, strength) in [(0xc08c, 12, 5), (0xc090, 0, 1)] {
        ioc.write32(off, wm16(0xf << bit, strength << bit));
    }
    // Drive hdmi0-tx-on-h (GPIO4_B6) high: Linux requests the same pin as
    // active-low frl-enable with GPIOD_OUT_LOW, i.e. physical high.
    GpioV2::new(gpio4).drive(GpioPin::new(4, 1, 6, true), true)
}

fn now_ns() -> u64 {
    let freq = super::timer::raw_counter_freq();
    if freq == 0 {
        return 0;
    }
    let counter = super::timer::raw_counter();
    counter.saturating_mul(1_000_000_000) / freq
}

impl Vop2Mmio for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

impl HdmiMmio for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

struct OpiFrameMemory {
    front: Mmio,
    back: Mmio,
    front_phys: u64,
    back_phys: u64,
    front_pa: PhysAddr,
    back_pa: PhysAddr,
    front_frames: usize,
    back_frames: usize,
    len: usize,
    live: bool,
}

impl OpiFrameMemory {
    fn resolve(&self, phys: u64, offset: usize, len: usize) -> Result<&Mmio> {
        let range = if phys == self.front_phys {
            &self.front
        } else if phys == self.back_phys {
            &self.back
        } else {
            return Err("orangepi5pro-hdmi: unknown scanout buffer");
        };
        let end = offset.checked_add(len).ok_or("orangepi5pro-hdmi: offset overflow")?;
        if end > self.len || !offset.is_multiple_of(4) || !len.is_multiple_of(4) {
            return Err("orangepi5pro-hdmi: frame memory access out of range/unaligned");
        }
        Ok(range)
    }

    fn base_va(&self, phys: u64) -> Result<usize> {
        if phys == self.front_phys {
            Ok(self.front.range().start())
        } else if phys == self.back_phys {
            Ok(self.back.range().start())
        } else {
            Err("orangepi5pro-hdmi: unknown scanout buffer")
        }
    }

    fn release(&mut self) {
        if self.live {
            deallocate_contiguous(self.back_pa, self.back_frames);
            deallocate_contiguous(self.front_pa, self.front_frames);
            self.live = false;
        }
    }
}

impl Drop for OpiFrameMemory {
    fn drop(&mut self) {
        self.release();
    }
}

impl FrameMemory for OpiFrameMemory {
    fn write_row(&mut self, phys: u64, offset: usize, bytes: &[u8]) -> Result<()> {
        let target = self.resolve(phys, offset, bytes.len())?;
        target.write_bytes(offset, bytes);
        Ok(())
    }

    fn write32(&mut self, phys: u64, offset: usize, value: u32) -> Result<()> {
        let target = self.resolve(phys, offset, 4)?;
        target.write32(offset, value);
        Ok(())
    }

    fn read32(&mut self, phys: u64, offset: usize) -> Result<u32> {
        let target = self.resolve(phys, offset, 4)?;
        Ok(target.read32(offset))
    }

    fn sync_for_device(&mut self, phys: u64) -> Result<()> {
        let va = self.base_va(phys)?;
        crate::cache::clean_invalidate_range(va, self.len);
        Ok(())
    }

    fn sync_range(&mut self, phys: u64, offset: usize, len: usize) -> Result<()> {
        let va = self.base_va(phys)?;
        let end = offset.checked_add(len).ok_or("orangepi5pro-hdmi: sync range overflow")?;
        if end > self.len {
            return Err("orangepi5pro-hdmi: sync range out of bounds");
        }
        crate::cache::clean_invalidate_range(va + offset, len);
        Ok(())
    }
}

struct OpiVop2Platform {
    clocks: OpiDisplayClocks,
    vop_grf: Mmio,
    vo1_grf: Mmio,
}

impl Vop2Platform for OpiVop2Platform {
    fn enable_power(&mut self) -> Result<()> {
        self.clocks.display_power_on()
    }

    fn enable_clocks(&mut self) -> Result<()> {
        self.clocks.display_clocks_on()
    }

    fn set_dclk(&mut self, _khz: u32) -> Result<()> {
        // RK3588 HDMI TMDS modes up to 4K@60 run DCLK_VOP0 from the HDMI
        // HDPTX PHY pixel clock (clk_hdmiphy_pixel0), so VOP and the PHY
        // share one PLL.  The PHY PLL must already be configured and
        // locked before this switch; otherwise VOP's DCLK domain has no
        // clock and its registers read back at reset defaults.
        self.clocks.set_dclk_from_hdmiphy()
    }

    fn reset(&mut self) -> Result<()> {
        let controller = self.clocks.controller();
        let resets = [dispclk::SRST_A_VOP, dispclk::SRST_H_VOP, dispclk::SRST_D_VOP0];
        for &id in &resets {
            controller.reset_assert(id)?;
        }
        opi_delay_us(10);
        for &id in &resets {
            controller.reset_deassert(id)?;
        }
        Ok(())
    }

    fn set_dclk_hdmiphy(&mut self) -> Result<()> {
        self.clocks.set_dclk_from_hdmiphy()
    }

    fn delay_us(&mut self, us: u32) {
        opi_delay_us(us);
    }

    fn reset_dclk(&mut self) -> Result<()> {
        let controller = self.clocks.controller();
        controller.reset_assert(dispclk::SRST_D_VOP0)?;
        opi_delay_us(10);
        controller.reset_deassert(dispclk::SRST_D_VOP0)
    }

    fn set_hdmi0_sync_polarity(&mut self, _hsync_pos: bool, vsync_pos: bool) -> Result<()> {
        // Linux's working RK3588 1080p60 dump has VO1_GRF_CON0 = 0x20
        // (bits 6:5 = 1).  Reproduce mainline rk3588_get_hdmi_pol's
        // effective field: bit5 follows the mode's +VSYNC flag.
        let val = u32::from(vsync_pos);
        self.vop_grf.write32(0x08, wm16(1 << 1, 1 << 1));
        self.vo1_grf.write32(0x0000, wm16(0x60, val << 5));
        Ok(())
    }

    fn disable_clocks(&mut self) {
        let _ = self.clocks.display_clocks_off();
    }
}

struct OpiHdptxPlatform {
    clocks: OpiDisplayClocks,
}

impl HdptxPlatform for OpiHdptxPlatform {
    fn reset_assert(&mut self, reset: HdptxReset) -> Result<()> {
        self.clocks.reset_assert(hdptx_reset_id(reset))
    }

    fn reset_deassert(&mut self, reset: HdptxReset) -> Result<()> {
        self.clocks.reset_deassert(hdptx_reset_id(reset))
    }

    fn delay_us(&mut self, us: u32) {
        opi_delay_us(us);
    }
}

fn hdptx_reset_id(reset: HdptxReset) -> u32 {
    match reset {
        HdptxReset::Apb => dispclk::SRST_P_HDPTX0,
        HdptxReset::Init => dispclk::SRST_HDPTX0_INIT,
        HdptxReset::Cmn => dispclk::SRST_HDPTX0_CMN,
        HdptxReset::Lane => dispclk::SRST_HDPTX0_LANE,
    }
}

struct OpiHdmiLink<'a> {
    vop: &'a mut Vop2Display<Mmio, OpiVop2Platform>,
}

impl HdmiLink for OpiHdmiLink<'_> {
    fn configure_link(&mut self, mode: &Mode, _tmds_char_rate_hz: u64, _bpc: u8) -> Result<()> {
        self.vop.link_hdmi0(mode)
    }

    fn disable_link(&mut self) -> Result<()> {
        Ok(())
    }

    fn use_hdmi_phy_clock(&mut self) -> Result<()> {
        self.vop.use_hdmi_phy_dclk()
    }
}

struct LiveHdmi {
    vop: Vop2Display<Mmio, OpiVop2Platform>,
    hdmi: HdmiQp<Mmio, Mmio, Mmio>,
    phy: HdptxPhy<Mmio, Mmio, OpiHdptxPlatform>,
    mem: OpiFrameMemory,
    front: BufferConfig,
    back: BufferConfig,
    edid: Vec<u8>,
    /// Mali display-release protocol: the fence on the current front, the
    /// fence queued for the next flip, and the bounded released set.
    mali_front_fence: u64,
    mali_pending_fence: u64,
    mali_released: Vec<u64>,
    next_fence: u32,
    vop_irq: u32,
    hpd_irq: u32,
}

fn mark_mali_released(live: &mut LiveHdmi, fence: u64) {
    if fence == 0 || live.mali_released.contains(&fence) {
        return;
    }
    if live.mali_released.len() >= MALI_RELEASED_MAX {
        live.mali_released.remove(0);
    }
    live.mali_released.push(fence);
}

fn release_mali_fences(live: &mut LiveHdmi, event: &drivers::vop2::VblankEvent) {
    if event.released_phys.is_some() {
        // A flip completed: the old front is released, and the queued Mali
        // fence (if this was a Mali direct flip) becomes the new front fence.
        let old_front = live.mali_front_fence;
        live.mali_front_fence = live.mali_pending_fence;
        live.mali_pending_fence = 0;
        mark_mali_released(live, old_front);
    } else if live.mali_front_fence != 0 {
        // No flip was pending: the displayed frame completed its scanout.
        // Releasing it lets a single-buffer client progress on the next frame.
        let front = live.mali_front_fence;
        live.mali_front_fence = 0;
        mark_mali_released(live, front);
    }
}

fn native_scanout(fb: &Framebuffer2D, _dirty: Option<Rect>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("orangepi5pro-hdmi: not initialized");
    };
    let now = now_ns();
    if live.vop.is_pending()
        && let Err(err) = live.vop.poll_flip_timeout(now)
    {
        // Timeout recovery restored the front plane; queue the latest frame below.
        println!("orangepi5pro: hdmi flip timeout recovered: {err}");
    }
    let front_phys = live.vop.front_phys().ok_or("orangepi5pro-hdmi: inactive")?;
    let target_phys = if live.front.phys == front_phys {
        live.back.phys
    } else {
        live.front.phys
    };
    let LiveHdmi { vop, mem, next_fence, .. } = live;
    let fence = *next_fence;
    // VOP2 copies the changed region (plus the previous frame's, for the
    // double buffer) into the back buffer and coalesces a pending flip.
    vop.queue_flip_region(target_phys, fb, mem, _dirty, Some(fence), now)?;
    *next_fence = fence.wrapping_add(1);
    Ok(())
}

/// Present a GPU-rendered buffer directly on VOP2 VP0 (zero-copy).  The
/// buffer's physical address comes from the Mali blob registry; VOP2 takes
/// the new base at the next vblank.  No CPU composition or cursor is done.
pub fn present_direct(phys: u64, fence: u64) -> Result<()> {
    if fence == 0 {
        return Err("orangepi5pro-hdmi: bad Mali present fence");
    }
    let node = LockNode::new();
    let mut guard = LIVE.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("orangepi5pro-hdmi: not initialized");
    };
    // Re-presenting the buffer already being scanned out (or already queued)
    // needs no new flip: VOP2 continuously scans the same base address.  The
    // fence is still display-owned and is released at the next vblank.
    if live.vop.front_phys() == Some(phys) {
        let old = live.mali_front_fence;
        live.mali_front_fence = fence;
        mark_mali_released(live, old);
        return Ok(());
    }
    if live.vop.pending_phys() == Some(phys) {
        let old = live.mali_pending_fence;
        live.mali_pending_fence = fence;
        mark_mali_released(live, old);
        return Ok(());
    }
    let now = now_ns();
    if live.vop.is_pending() {
        live.vop.poll_flip_timeout(now)?;
    }
    live.vop.queue_flip_direct(phys, None, now)?;
    let old = live.mali_pending_fence;
    live.mali_pending_fence = fence;
    mark_mali_released(live, old);
    Ok(())
}

/// Wait until the display has scanned out the presented buffer carrying
/// `fence` and released it at a vblank.  Called with `#G/mali`'s device lock
/// held; vblank IRQ delivery updates `LIVE` without taking that lock.
pub fn wait_release(fence: u64) -> Result<()> {
    if fence == 0 {
        return Ok(());
    }
    for _ in 0..200_000 {
        {
            let node = LockNode::new();
            let guard = LIVE.lock(&node);
            let Some(live) = guard.as_ref() else {
                return Err("orangepi5pro-hdmi: not initialized");
            };
            if live.mali_released.contains(&fence) {
                return Ok(());
            }
            if live.mali_front_fence != fence && live.mali_pending_fence != fence {
                return Err("orangepi5pro-hdmi: unknown mali display fence");
            }
        }
        opi_delay_us(10);
    }
    Err("orangepi5pro-hdmi: display release timeout")
}

/// Current native HDMI mode as `(width, height, refresh_hz)`, if the link is
/// active.  Used by the Mali display backend's `#G/mali/display/mode`.
pub fn current_mode() -> Option<(u32, u32, u32)> {
    let node = LockNode::new();
    let guard = LIVE.lock(&node);
    let live = guard.as_ref()?;
    let mode = live.vop.mode()?;
    Some((u32::from(mode.hactive), u32::from(mode.vactive), mode.refresh_hz()))
}

/// EDID captured when the native HDMI link came up.
pub fn current_edid() -> Option<Vec<u8>> {
    let node = LockNode::new();
    let guard = LIVE.lock(&node);
    guard.as_ref().map(|live| live.edid.clone())
}

pub fn is_irq(intid: u32) -> bool {
    if intid == 0 {
        return false;
    }
    intid == VOP2_INTID.load(Ordering::Relaxed)
        || intid == HDMI_HPD_INTID.load(Ordering::Relaxed)
}

pub fn handle_irq(intid: u32) {
    if !is_irq(intid) {
        return;
    }
    let node = LockNode::new();
    let mut guard = LIVE.lock(&node);
    let Some(live) = guard.as_mut() else {
        return;
    };
    let now = now_ns();
    if intid == live.vop_irq {
        match live.vop.handle_vblank(now) {
            Ok(Some(event)) => release_mali_fences(live, &event),
            Ok(None) => {}
            Err(e) => println!("orangepi5pro: hdmi vblank error: {e}"),
        }
    } else if intid == live.hpd_irq {
        // Mirror dw_hdmi_qp-rockchip hardirq/thread: mask while reading the
        // HPD level, update debounce state, then re-arm/clear the GRF IRQ.
        let _ = live.hdmi.mask_hpd();
        let raw = live.hdmi.read_hpd();
        if let Some(connected) = live.hdmi.update_hotplug(raw, now) {
            println!(
                "orangepi5pro: hdmi hotplug {}",
                if connected { "connected" } else { "disconnected" }
            );
        }
        let _ = live.hdmi.unmask_hpd();
    }
}

fn interrupt_intid(node: &AccelNode, name: Option<&str>) -> Result<u32> {
    let found = match name {
        Some(name) => node
            .interrupts
            .iter()
            .find(|spec| spec.name.as_deref() == Some(name)),
        None => node.interrupts.first(),
    };
    found
        .and_then(|spec| spec.decoded)
        .map(|decoded| decoded.irq)
        .ok_or("orangepi5pro-hdmi: unresolved GIC interrupt in FDT")
}

fn find_hdptx_phy(dt: &DeviceTree<'_>) -> Option<Node> {
    for node in dt.find_compatible("rockchip,rk3588-hdptx-phy") {
        if let Some(reg) = dt.property_reg_iter(node).next()
            && reg.addr == HDPTXPHY0_BASE
        {
            return Some(node);
        }
    }
    None
}

fn allocate_scanout_buffers(
    mode: &Mode,
) -> Result<(BufferConfig, BufferConfig, OpiFrameMemory)> {
    let _ = drivers::vop2::timing_registers(mode)?;
    let stride = u32::from(mode.hactive)
        .checked_mul(4)
        .ok_or("orangepi5pro-hdmi: stride overflow")?;
    let size = (stride as usize)
        .checked_mul(mode.vactive as usize)
        .ok_or("orangepi5pro-hdmi: frame size overflow")?;
    let len = size
        .checked_add(4095)
        .map(|v| v & !4095)
        .ok_or("orangepi5pro-hdmi: frame size overflow")?;
    if len == 0 || u64::try_from(len).map_or(true, |len| len > DMA_LOW_LIMIT) {
        return Err("orangepi5pro-hdmi: scanout frame exceeds the below-DMA-limit window");
    }
    let (front_pa, front_frames) = allocate_contiguous_below(len, 4096, DMA_LOW_LIMIT)
        .ok_or("orangepi5pro-hdmi: cannot allocate contiguous front scanout buffer below the DMA limit")?;
    let (back_pa, back_frames) = match allocate_contiguous_below(len, 4096, DMA_LOW_LIMIT) {
        Some(alloc) => alloc,
        None => {
            deallocate_contiguous(front_pa, front_frames);
            return Err("orangepi5pro-hdmi: cannot allocate contiguous back scanout buffer below the DMA limit");
        }
    };
    let front_va = crate::param::KZERO + front_pa.addr() as usize;
    let back_va = crate::param::KZERO + back_pa.addr() as usize;
    let mem = OpiFrameMemory {
        front: Mmio::new(VirtRange::with_len(front_va, len)),
        back: Mmio::new(VirtRange::with_len(back_va, len)),
        front_phys: front_pa.addr(),
        back_phys: back_pa.addr(),
        front_pa,
        back_pa,
        front_frames,
        back_frames,
        len,
        live: true,
    };
    Ok((
        BufferConfig::new(front_pa.addr(), stride),
        BufferConfig::new(back_pa.addr(), stride),
        mem,
    ))
}

fn probe(dt: &DeviceTree<'_>) -> Result<()> {
    let inv = inventory(dt);
    let vop_node = inv
        .vop2()
        .ok_or("orangepi5pro-hdmi: no rockchip,rk3588-vop node")?;
    let hdmi_node = inv
        .hdmi()
        .ok_or("orangepi5pro-hdmi: no rockchip,rk3588-dw-hdmi-qp node")?;
    dispclk::validate_display_fdt(vop_node, hdmi_node)?;
    let vop_reg = *vop_node
        .regs
        .first()
        .ok_or("orangepi5pro-hdmi: vop2 node has no reg")?;
    let hdmi_reg = *hdmi_node
        .regs
        .first()
        .ok_or("orangepi5pro-hdmi: hdmi node has no reg")?;
    let vop_irq = interrupt_intid(vop_node, None)?;
    let hpd_irq = interrupt_intid(hdmi_node, Some("hpd"))?;
    let phy_node = find_hdptx_phy(dt)
        .ok_or("orangepi5pro-hdmi: no rockchip,rk3588-hdptx-phy node")?;
    dispclk::validate_hdptx_phy_node(dt, &phy_node)?;
    let phy_reg = dt
        .property_reg_iter(phy_node)
        .next()
        .ok_or("orangepi5pro-hdmi: hdptx phy node has no reg")?;

    println!(
        "orangepi5pro: native hdmi fdt vop2={} hdmi={} phy={:#x} irq vop={} hpd={}",
        vop_node.path, hdmi_node.path, phy_reg.addr, vop_irq, hpd_irq
    );

    // Map everything before powering/clocking so a mapping failure cannot
    // leave the display hardware partially enabled.
    let cru = map_block("cru", dispclk::CRU_BASE, dispclk::CRU_SIZE)?;
    let pmu = map_block("pmu-display", dispclk::PMU_BASE, dispclk::PMU_SIZE)?;
    let vop_mmio = map_block(
        "vop2",
        vop_reg.addr,
        vop_reg.len.unwrap_or(0x4200) as usize,
    )?;
    let hdmi_mmio = map_block(
        "hdmi-qp",
        hdmi_reg.addr,
        hdmi_reg.len.unwrap_or(0x20000) as usize,
    )?;
    let sys_grf = map_block("sys-grf", SYS_GRF_BASE, SYS_GRF_SIZE)?;
    let ioc = map_block("ioc", IOC_BASE, IOC_SIZE)?;
    let gpio4 = map_block("gpio4", GPIO4_BASE, GPIO4_SIZE)?;
    let vop_mmu = map_block("vop-mmu", VOP_MMU_BASE, VOP_MMU_SIZE)?;
    let vop_grf = map_block("vop-grf", VOP_GRF_BASE, VOP_GRF_SIZE)?;
    let vo1_grf = map_block("vo1-grf", VO1_GRF_BASE, VO1_GRF_SIZE)?;
    let phy_mmio = map_block(
        "hdptxphy0",
        phy_reg.addr,
        phy_reg.len.unwrap_or(0x2000) as usize,
    )?;
    let phy_grf = map_block("hdptxphy0-grf", HDPTXPHY0_GRF_BASE, HDPTXPHY0_GRF_SIZE)?;
    let clocks = OpiDisplayClocks::new(cru, pmu);

    clocks.display_power_on()?;
    if let Err(e) = clocks.configure_vop_aclk_500m() {
        let _ = clocks.display_power_off();
        return Err(e);
    }
    if let Err(e) = clocks.display_clocks_on() {
        let _ = clocks.display_power_off();
        return Err(e);
    }
    // U-Boot may leave the VOP IOMMU translating; this driver scans out
    // physical addresses, so make sure both MMU instances have paging off.
    for base in [0usize, 0x100] {
        if vop_mmu.read32(base + 0x04) & 1 != 0 {
            vop_mmu.write32(base + 0x08, 1);
            for _ in 0..1000 {
                if vop_mmu.read32(base + 0x04) & 1 == 0 {
                    break;
                }
                opi_delay_us(1);
            }
            vop_mmu.write32(base + 0x00, 0);
            vop_mmu.write32(base + 0x08, 3);
        }
    }

    if let Err(e) = clocks.reset_hdmi0() {
        let _ = clocks.display_clocks_off();
        let _ = clocks.display_power_off();
        return Err(e);
    }
    if let Err(e) = clocks.set_hdptx_phy_ref_24m() {
        let _ = clocks.display_clocks_off();
        let _ = clocks.display_power_off();
        return Err(e);
    }
    let mut published_mode: Option<(u32, u32)> = None;
    let bring_up = (|| -> Result<()> {
        apply_hdmi_pinctrl(&ioc, &gpio4)?;
        let ref_clk_hz = clocks.hdmi_ref_clk_hz();
        let mut hdmi = HdmiQp::new(hdmi_mmio, sys_grf, vo1_grf.clone(), 0, ref_clk_hz)?;
        hdmi.io_init()?;
        hdmi.init()?;
        hdmi.prepare_tmds_video();

        let mut t = now_ns();
        let mut raw = hdmi.read_hpd();
        hdmi.update_hotplug(raw, t);
        for _ in 0..20 {
            if hdmi.stable_hpd() {
                break;
            }
            opi_delay_us(10_000);
            t = t.saturating_add(10_000_000);
            raw = hdmi.read_hpd();
            hdmi.update_hotplug(raw, t);
        }
        if !hdmi.stable_hpd() {
            return Err("orangepi5pro-hdmi: no stable HPD sink present");
        }
        // Let the sink settle after HPD before its DDC slave answers.
        opi_delay_us(100_000);
        let gpio = GpioV2::new(&gpio4);
        let _ = gpio.drive(GpioPin::new(4, 1, 6, true), true);
        // The base block is valid; the monitor's extended block currently
        // NACKs, so bring the link up from the base block alone.
        let edid_raw = match hdmi.read_edid_base_only() {
            Ok(raw) => raw,
            Err(e) => {
                let (status, iface, iface1, int_status) = hdmi.ddc_debug();
                let (head, ext) = hdmi.edid_debug();
                println!(
                    "orangepi5pro: hdmi ddc base err={e} status={:#x} iface={:#x} iface1={:#x} int={:#x} head={:02x?} ext={}",
                    status, iface, iface1, int_status, head, ext
                );
                return Err(e);
            }
        };
        let (_head, ext) = hdmi.edid_debug();
        if ext != 0 {
            println!("orangepi5pro: hdmi edid base block only (sink reports {ext} extension block(s))");
        }
        let edid = edid::parse(&edid_raw)?;
        let mode = edid::select_initial_mode(&edid)
            .ok_or("orangepi5pro-hdmi: EDID has no supported initial mode")?;
        let _preflight = drivers::rockchip_hdmi::validate_link_preflight(
            &mode,
            &edid,
            hdmi.stable_hpd(),
            8,
        )?;
        let (front, back, mut mem) = allocate_scanout_buffers(&mode)?;
        let mut phy = HdptxPhy::new(
            phy_mmio,
            phy_grf,
            OpiHdptxPlatform { clocks: clocks.clone() },
        );
        // Configure and lock the HDMI PHY PLL before touching VOP: DCLK_VOP0
        // is switched to clk_hdmiphy_pixel0, so the PHY pixel clock must be
        // live before VOP comes out of reset.
        let tmds_rate = drivers::rockchip_hdmi::compute_tmds_rate(&mode, 8)?;
        if let Err(e) = phy.enable_tmds(tmds_rate, 8) {
            return Err(e);
        }
        let platform = OpiVop2Platform {
            clocks: clocks.clone(),
            vop_grf,
            vo1_grf: vo1_grf.clone(),
        };
        let mut vop = Vop2Display::new(vop_mmio, platform);
        let blank = Framebuffer2D::new(mode.hactive as u32, mode.vactive as u32, 0x0000_FFFF);
        vop.enable(mode, front, back, &blank, &mut mem, now_ns())?;
        let brought_up = {
            let mut link = OpiHdmiLink { vop: &mut vop };
            hdmi.bring_up_with_phy_ready(&mode, &edid, 8, &mut phy, &mut link, true)
        };
        let validated = match brought_up {
            Ok(v) => v,
            Err(e) => {
                let _ = vop.disable();
                return Err(e);
            }
        };
        if let Err(e) = hdmi.unmask_hpd() {
            let _ = vop.disable();
            return Err(e);
        }
        println!(
            "orangepi5pro: native hdmi link active {}x{}@{} tmds={} scrambler={}",
            mode.hactive,
            mode.vactive,
            mode.refresh_hz(),
            validated.tmds_char_rate_hz,
            validated.scrambler_required
        );
        {
            let node = LockNode::new();
            let mut guard = LIVE.lock(&node);
            *guard = Some(LiveHdmi {
                vop,
                hdmi,
                phy,
                mem,
                front,
                back,
                edid: edid_raw,
                mali_front_fence: 0,
                mali_pending_fence: 0,
                mali_released: Vec::with_capacity(MALI_RELEASED_MAX),
                next_fence: 1,
                vop_irq,
                hpd_irq,
            });
        }
        VOP2_INTID.store(vop_irq, Ordering::Relaxed);
        HDMI_HPD_INTID.store(hpd_irq, Ordering::Relaxed);
        published_mode = Some((u32::from(mode.hactive), u32::from(mode.vactive)));
        Ok(())
    })();

    if let Err(e) = bring_up {
        let _ = clocks.display_clocks_off();
        let _ = clocks.display_power_off();
        return Err(e);
    }

    super::gic::enable(vop_irq, IRQ_PRIO);
    super::gic::enable(hpd_irq, IRQ_PRIO);
    // Only after the complete native stack is active do we replace SimpleFB.
    port::devdraw::set_scanout_hook(native_scanout);
    if let Some((width, height)) = published_mode {
        port::devdraw::publish_screen(width, height, None);
    }
    Ok(())
}

/// Attempt native HDMI 1080p60 CPU scanout.  Any failure logs and leaves the
/// existing SimpleFB `#i` hook untouched.
pub fn init(dt: &DeviceTree<'_>) {
    match probe(dt) {
        Ok(()) => println!("orangepi5pro: native hdmi initialized (VOP2 + HDMI QP/HDPTX)"),
        Err(e) => println!("orangepi5pro: native hdmi unavailable: {e}; preserving simplefb"),
    }
}
