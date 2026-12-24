//! Native HDMI / VOP2 platform glue for the Orange Pi 5 Pro (RK3588S).
//!
//! Gated on both `drv-vop2` and `drv-rockchip-hdmi`.  Probe is fail-closed:
//! the portable VOP2/HDMI cores are host-tested, but the RK3588 CRU/PLL,
//! reset, PMU power-domain and HDPTX PHY reset sequencing is not implemented
//! yet, so `enable_platform_power_clocks` returns an explicit error before
//! touching any display MMIO or replacing the SimpleFB `#i` hook.

#![allow(dead_code)]

use core::sync::atomic::{AtomicU32, Ordering};

use port::devdraw::{Framebuffer2D, Rect};
use port::fdt::{DeviceTree, Node};
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PhysAddr, VirtRange};
use port::smp::LockRank;
use port::Result;

use drivers::edid::{self, Mode};
use drivers::rockchip_hdmi::{
    HdmiLink, HdmiMmio, HdmiQp, HdptxPhy, HdptxPlatform, HdptxReset,
};
use drivers::soc::rk3588_accel::{AccelNode, inventory};
use drivers::vop2::{
    BufferConfig, FrameMemory, Vop2Display, Vop2Mmio, Vop2Platform,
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

const REF_CLK_HZ: u32 = 24_000_000;
const IRQ_PRIO: u8 = 0xA0;

static LIVE: IrqSpinLock<Option<LiveHdmi>> =
    IrqSpinLock::new("orangepi5pro-hdmi", LockRank::DevMid, None);
static VOP2_INTID: AtomicU32 = AtomicU32::new(0);
static HDMI_HPD_INTID: AtomicU32 = AtomicU32::new(0);

fn wm16(mask: u32, val: u32) -> u32 {
    (val & mask & 0xffff) | ((mask & 0xffff) << 16)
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
        for (index, chunk) in bytes.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            target.write32(offset + index * 4, word);
        }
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
}

struct OpiVop2Platform {
    vop_grf: Mmio,
    vo1_grf: Mmio,
}

impl Vop2Platform for OpiVop2Platform {
    fn enable_power(&mut self) -> Result<()> {
        Err("orangepi5pro: RK3588 PMU display power-domain enable not implemented")
    }

    fn enable_clocks(&mut self) -> Result<()> {
        Err("orangepi5pro: RK3588 VOP2/HDMI CRU clock enable not implemented")
    }

    fn set_dclk(&mut self, _khz: u32) -> Result<()> {
        Err("orangepi5pro: RK3588 DCLK_VOP0/PLL_HDMIPHY0 programming not implemented")
    }

    fn reset(&mut self) -> Result<()> {
        Err("orangepi5pro: RK3588 VOP2 reset sequencing not implemented")
    }

    fn set_hdmi0_sync_polarity(&mut self, hsync_pos: bool, vsync_pos: bool) -> Result<()> {
        let val = u32::from(hsync_pos) | (u32::from(vsync_pos) << 1);
        // rk3588_set_intf_mux HDMI0 branch: vop_grf VOP_CON2 bit1 and
        // vo1_grf VO1_CON0 bits 6:5 carry the sync polarity.
        self.vop_grf.write32(0x08, wm16(1 << 1, 1 << 1));
        self.vo1_grf.write32(0x0000, wm16(0x60, val << 5));
        Ok(())
    }

    fn disable_clocks(&mut self) {}
}

struct OpiHdptxPlatform;

impl HdptxPlatform for OpiHdptxPlatform {
    fn reset_assert(&mut self, _reset: HdptxReset) -> Result<()> {
        Err("orangepi5pro: RK3588 HDPTX reset control not implemented")
    }

    fn reset_deassert(&mut self, _reset: HdptxReset) -> Result<()> {
        Err("orangepi5pro: RK3588 HDPTX reset control not implemented")
    }

    fn delay_us(&mut self, us: u32) {
        crate::io::delay(us.saturating_mul(1500));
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
}

struct LiveHdmi {
    vop: Vop2Display<Mmio, OpiVop2Platform>,
    hdmi: HdmiQp<Mmio, Mmio, Mmio>,
    phy: HdptxPhy<Mmio, Mmio, OpiHdptxPlatform>,
    mem: OpiFrameMemory,
    front: BufferConfig,
    back: BufferConfig,
    next_fence: u32,
    vop_irq: u32,
    hpd_irq: u32,
}

fn native_scanout(fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("orangepi5pro-hdmi: not initialized");
    };
    let front_phys = live.vop.front_phys().ok_or("orangepi5pro-hdmi: inactive")?;
    let target_phys = if live.front.phys == front_phys {
        live.back.phys
    } else {
        live.front.phys
    };
    let now = now_ns();
    if live.vop.is_pending() {
        live.vop.poll_flip_timeout(now)?;
        if live.vop.is_pending() {
            return Err("orangepi5pro-hdmi: flip still pending");
        }
    }
    let LiveHdmi { vop, mem, next_fence, .. } = live;
    let fence = *next_fence;
    vop.queue_flip(target_phys, fb, dirty, mem, Some(fence), now)?;
    *next_fence = fence.wrapping_add(1);
    Ok(())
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
            Ok(_) => {}
            Err(e) => println!("orangepi5pro: hdmi vblank error: {e}"),
        }
    } else if intid == live.hpd_irq {
        let _ = live.hdmi.unmask_hpd();
        let raw = live.hdmi.read_hpd();
        if let Some(connected) = live.hdmi.update_hotplug(raw, now) {
            println!(
                "orangepi5pro: hdmi hotplug {}",
                if connected { "connected" } else { "disconnected" }
            );
        }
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

/// Explicit fail-closed gate: the RK3588 CRU/PLL, reset and PMU sequencing
/// needed before any display register may be touched is not implemented yet.
fn ensure_platform_power_clocks() -> Result<()> {
    Err("orangepi5pro: RK3588 CRU/PLL, reset and PMU display power sequencing not implemented; preserving simplefb")
}

fn probe(dt: &DeviceTree<'_>) -> Result<()> {
    let inv = inventory(dt);
    let vop_node = inv
        .vop2()
        .filter(|node| !node.is_disabled())
        .ok_or("orangepi5pro-hdmi: no enabled rockchip,rk3588-vop node")?;
    let hdmi_node = inv
        .hdmi()
        .filter(|node| !node.is_disabled())
        .ok_or("orangepi5pro-hdmi: no enabled rockchip,rk3588-dw-hdmi-qp node")?;
    if vop_node.clocks.is_empty()
        || vop_node.resets.is_empty()
        || vop_node.power_domains.is_empty()
        || hdmi_node.clocks.is_empty()
        || hdmi_node.resets.is_empty()
        || hdmi_node.power_domains.is_empty()
    {
        return Err("orangepi5pro-hdmi: vop2/hdmi FDT clock/reset/power resources incomplete");
    }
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
    let phy_reg = dt
        .property_reg_iter(phy_node)
        .next()
        .ok_or("orangepi5pro-hdmi: hdptx phy node has no reg")?;

    println!(
        "orangepi5pro: native hdmi fdt vop2={} hdmi={} phy={:#x} irq vop={} hpd={}",
        vop_node.path, hdmi_node.path, phy_reg.addr, vop_irq, hpd_irq
    );

    ensure_platform_power_clocks()?;

    // The following path is the intended bring-up once CRU/PMU/reset and a
    // contiguous scanout allocator exist.  It is compiled and type-checked.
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
    let vop_grf = map_block("vop-grf", VOP_GRF_BASE, VOP_GRF_SIZE)?;
    let vo1_grf = map_block("vo1-grf", VO1_GRF_BASE, VO1_GRF_SIZE)?;
    let phy_mmio = map_block(
        "hdptxphy0",
        phy_reg.addr,
        phy_reg.len.unwrap_or(0x2000) as usize,
    )?;
    let phy_grf = map_block("hdptxphy0-grf", HDPTXPHY0_GRF_BASE, HDPTXPHY0_GRF_SIZE)?;

    let mut hdmi = HdmiQp::new(hdmi_mmio, sys_grf, vo1_grf.clone(), 0, REF_CLK_HZ)?;
    hdmi.init()?;
    hdmi.io_init()?;

    let mut t = now_ns();
    let mut raw = hdmi.read_hpd();
    hdmi.update_hotplug(raw, t);
    for _ in 0..20 {
        if hdmi.stable_hpd() {
            break;
        }
        crate::io::delay(1500 * 10_000);
        t = t.saturating_add(10_000_000);
        raw = hdmi.read_hpd();
        hdmi.update_hotplug(raw, t);
    }
    if !hdmi.stable_hpd() {
        return Err("orangepi5pro-hdmi: no stable HPD sink present");
    }
    let edid = hdmi.read_edid()?;
    let mode = edid::select_initial_mode(&edid)
        .ok_or("orangepi5pro-hdmi: EDID has no supported initial mode")?;
    let _preflight = drivers::rockchip_hdmi::validate_link_preflight(
        &mode,
        &edid,
        hdmi.stable_hpd(),
        8,
    )?;
    let (front, back, mut mem) = allocate_scanout_buffers(&mode)?;
    let platform = OpiVop2Platform { vop_grf, vo1_grf };
    let mut vop = Vop2Display::new(vop_mmio, platform);
    let blank = Framebuffer2D::new(mode.hactive as u32, mode.vactive as u32, 0x0000_00FF);
    vop.enable(mode, front, back, &blank, &mut mem, now_ns())?;
    let mut phy = HdptxPhy::new(phy_mmio, phy_grf, OpiHdptxPlatform);
    let bring_up = {
        let mut link = OpiHdmiLink { vop: &mut vop };
        hdmi.bring_up(&mode, &edid, 8, &mut phy, &mut link)
    };
    let validated = match bring_up {
        Ok(v) => v,
        Err(e) => {
            let _ = vop.disable();
            return Err(e);
        }
    };
    println!(
        "orangepi5pro: native hdmi link active {}x{}@{} tmds={} scrambler={}",
        mode.hactive,
        mode.vactive,
        mode.refresh_hz(),
        validated.tmds_char_rate_hz,
        validated.scrambler_required
    );

    VOP2_INTID.store(vop_irq, Ordering::Relaxed);
    HDMI_HPD_INTID.store(hpd_irq, Ordering::Relaxed);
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
            next_fence: 1,
            vop_irq,
            hpd_irq,
        });
    }
    super::gic::enable(vop_irq, IRQ_PRIO);
    super::gic::enable(hpd_irq, IRQ_PRIO);
    // Only after the complete native stack is active do we replace SimpleFB.
    port::devdraw::set_scanout_hook(native_scanout);
    port::devdraw::publish_screen(mode.hactive as u32, mode.vactive as u32, None);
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
