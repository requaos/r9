//! Broadcom V3D 4.2 platform glue for BCM2711 (Raspberry Pi 4B).
//!
//! Powers up the GPU through the VideoCore mailbox/PM/ASB blocks, wires the
//! 4 MiB MMU page table and DMA bounce helpers, and services the shared
//! V3D hub/core interrupt line (GIC SPI 74 -> INTID 106).

use core::cell::SyncUnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use alloc::boxed::Box;
use alloc::vec::Vec;

use drivers::v3d::{
    BclJob, CsdJob, RclJob, V3d, V3dBlock, V3dDma, V3dRegs, V3D_CTL_L2TCACTL,
    V3D_INT_FLDONE, V3D_INT_FRDONE, V3D_L2TCACTL_FLM_FLUSH, V3D_L2TCACTL_FLM_SHIFT,
    V3D_L2TCACTL_L2TFLS, V3D_MMU_PT_BYTES, V3D_MMU_PT_ENTRIES,
};
use port::attach::SharedId;
use port::devgpu::{
    NativeV3dBackend, NativeV3dBo, NativeV3dInfo, NativeV3dStats, NativeV3dSubmit,
};
use drivers::v3d_cl::{build_bcl, build_rcl_clear, BclConfig, RclClearConfig};
use port::mcslock::{Lock, LockNode};
use port::mem::PhysAddr;
use port::Result;

use crate::pagealloc::{allocate_contiguous, deallocate_contiguous};
use crate::regblock::RegBlock;
use super::drivers::map_block;

pub const V3D_IRQ: u32 = 32 + 0x4a;

const V3D_HUB_PHYS: u64 = 0xFEC0_0000;
const V3D_CORE0_PHYS: u64 = 0xFEC0_4000;
const PM_PHYS: u64 = 0xFE10_0000;
const ASB_PHYS: u64 = 0xFEC1_1000;

const PM_GRAFX: usize = 0x10c;
const PM_PASSWORD: u32 = 0x5a00_0000;
const PM_V3DRSTN: u32 = 1 << 6;

const ASB_V3D_S_CTRL: usize = 0x08;
const ASB_V3D_M_CTRL: usize = 0x0c;
const ASB_REQ_STOP: u32 = 1 << 0;
const ASB_ACK: u32 = 1 << 1;

const V3D_CLOCK_ID: u32 = 5;
const V3D_CLOCK_HZ: u32 = 500_000_000;

const OVERFLOW_SIZE: usize = 256 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct V3dFramebuffer {
    pub phys_addr: u64,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
}

struct V3dRegsMmio {
    hub: RegBlock,
    core: RegBlock,
}

impl V3dRegs for V3dRegsMmio {
    fn read32(&self, block: V3dBlock, off: usize) -> u32 {
        match block {
            V3dBlock::Hub => self.hub.read(off),
            V3dBlock::Core0 => self.core.read(off),
        }
    }

    fn write32(&self, block: V3dBlock, off: usize, val: u32) {
        match block {
            V3dBlock::Hub => self.hub.write(off, val),
            V3dBlock::Core0 => self.core.write(off, val),
        }
    }
}

#[derive(Clone, Copy)]
struct DmaAlloc {
    phys: u64,
    frames: usize,
    len: usize,
}

struct PlatformDma {
    pt_phys: u64,
    pt_frames: usize,
    scratch_phys: u64,
    scratch_frames: usize,
    allocs: Lock<Vec<DmaAlloc>>,
}

impl PlatformDma {
    fn new(pt_phys: u64, pt_frames: usize, scratch_phys: u64, scratch_frames: usize) -> Self {
        Self {
            pt_phys,
            pt_frames,
            scratch_phys,
            scratch_frames,
            allocs: Lock::new("v3d-dma", Vec::new()),
        }
    }

    fn find(&self, phys: u64, len: usize) -> Result<DmaAlloc> {
        let end = phys.checked_add(len as u64).ok_or("v3d: DMA range overflow")?;
        let node = LockNode::new();
        let allocs = self.allocs.lock(&node);
        allocs
            .iter()
            .copied()
            .find(|a| phys >= a.phys && end <= a.phys + a.len as u64)
            .ok_or("v3d: DMA buffer not allocated")
    }
}

impl V3dDma for PlatformDma {
    fn page_table_paddr(&self) -> u64 {
        self.pt_phys
    }

    fn write_pte(&self, pte_index: usize, pte: u32) -> Result<()> {
        if pte_index >= V3D_MMU_PT_ENTRIES {
            return Err("v3d: PTE index out of range");
        }
        let addr = crate::param::KZERO + self.pt_phys as usize + pte_index * 4;
        // SAFETY: the page table is a live 4 MiB kernel mapping; pte_index is
        // bounds-checked above and the write is volatile for the DMA master.
        unsafe { core::ptr::write_volatile(addr as *mut u32, pte) };
        Ok(())
    }

    fn read_pte(&self, pte_index: usize) -> Result<u32> {
        if pte_index >= V3D_MMU_PT_ENTRIES {
            return Err("v3d: PTE index out of range");
        }
        let addr = crate::param::KZERO + self.pt_phys as usize + pte_index * 4;
        // SAFETY: see write_pte; the PTE slot lies in the live page table.
        Ok(unsafe { core::ptr::read_volatile(addr as *const u32) })
    }

    fn alloc_buffer(&self, len: usize, align: usize) -> Result<u64> {
        let (phys, frames) = allocate_contiguous(len, align)
            .ok_or("v3d: contiguous DMA allocation failed")?;
        let addr = crate::param::KZERO + phys.addr() as usize;
        crate::cache::clean_invalidate_range(addr, frames * 4096);
        let alloc = DmaAlloc { phys: phys.addr(), frames, len };
        let node = LockNode::new();
        self.allocs.lock(&node).push(alloc);
        Ok(phys.addr())
    }

    fn free_buffer(&self, phys: u64) {
        let node = LockNode::new();
        let removed = {
            let mut allocs = self.allocs.lock(&node);
            allocs.iter().position(|a| a.phys == phys).map(|i| allocs.remove(i))
        };
        if let Some(alloc) = removed {
            deallocate_contiguous(PhysAddr::new(alloc.phys), alloc.frames);
        }
    }

    fn write_buffer(&self, phys: u64, offset: usize, src: &[u8]) -> Result<()> {
        let alloc = self.find(phys, offset.saturating_add(src.len()))?;
        if offset + src.len() > alloc.len {
            return Err("v3d: DMA write out of range");
        }
        let addr = crate::param::KZERO + (phys as usize) + offset;
        // SAFETY: the checked range lies inside a live contiguous DMA buffer
        // mapped at KZERO+PA; the copy covers exactly src.len() bytes.
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), addr as *mut u8, src.len()) };
        Ok(())
    }

    fn read_buffer(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()> {
        let alloc = self.find(phys, offset.saturating_add(dst.len()))?;
        if offset + dst.len() > alloc.len {
            return Err("v3d: DMA read out of range");
        }
        let addr = crate::param::KZERO + (phys as usize) + offset;
        // SAFETY: the checked range lies inside a live contiguous DMA buffer
        // mapped at KZERO+PA; the copy covers exactly dst.len() bytes.
        unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, dst.as_mut_ptr(), dst.len()) };
        Ok(())
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        let addr = crate::param::KZERO + phys as usize;
        crate::cache::clean_invalidate_range(addr, len);
        let _ = self.pt_frames;
        let _ = self.scratch_frames;
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        let addr = crate::param::KZERO + phys as usize;
        crate::cache::invalidate_range(addr, len);
    }

    fn mmu_scratch_paddr(&self) -> Option<u64> {
        Some(self.scratch_phys)
    }
}

struct PlatformV3d {
    regs: V3dRegsMmio,
    dma: PlatformDma,
    pm: RegBlock,
    asb: RegBlock,
}

static DEVICE: SyncUnsafeCell<Option<&'static PlatformV3d>> = SyncUnsafeCell::new(None);
static VA_SPACE: Lock<drivers::v3d_mmu::MmuAddressSpace> =
    Lock::new("v3d-va", drivers::v3d_mmu::MmuAddressSpace::new());
static CORE_DONE: AtomicU32 = AtomicU32::new(0);
static HUB_DONE: AtomicU32 = AtomicU32::new(0);
static ACTIVE_FENCE: AtomicU64 = AtomicU64::new(0);
static FENCE_KIND: AtomicU32 = AtomicU32::new(0);
static FENCE_DONE: AtomicU64 = AtomicU64::new(0);
static FAULT_PENDING: AtomicBool = AtomicBool::new(false);
static LAST_FAULT_ADDR: AtomicU32 = AtomicU32::new(0);
static LAST_FAULT_ID: AtomicU32 = AtomicU32::new(0);
static RESET_COUNT: AtomicU32 = AtomicU32::new(0);
static JOBS_SUBMITTED: AtomicU64 = AtomicU64::new(0);
static BUSY_NS: AtomicU64 = AtomicU64::new(0);
static JOB_START_TICKS: AtomicU64 = AtomicU64::new(0);
static OVERFLOW_GPU_VA: AtomicU32 = AtomicU32::new(0);
static TILE_STATE_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_BACK_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_WIDTH: AtomicU32 = AtomicU32::new(0);
static FB_HEIGHT: AtomicU32 = AtomicU32::new(0);
static FB_STRIDE: AtomicU32 = AtomicU32::new(0);

fn delay_us(us: u64) {
    let freq = super::timer::raw_counter_freq();
    let start = super::timer::raw_counter();
    let delta = freq.saturating_mul(us) / 1_000_000;
    while super::timer::raw_counter().wrapping_sub(start) < delta {
        core::hint::spin_loop();
    }
}

fn asb_enable(asb: &RegBlock, reg: usize) -> Result<()> {
    let val = asb.read(reg) & !ASB_REQ_STOP;
    asb.write(reg, PM_PASSWORD | val);
    let start = super::timer::raw_counter();
    let timeout = super::timer::raw_counter_freq().max(1) / 1000;
    while (asb.read(reg) & ASB_ACK) != 0 {
        if super::timer::raw_counter().wrapping_sub(start) >= timeout {
            return Err("v3d: ASB enable timeout");
        }
        core::hint::spin_loop();
    }
    Ok(())
}

fn asb_disable(asb: &RegBlock, reg: usize) -> Result<()> {
    let val = asb.read(reg) | ASB_REQ_STOP;
    asb.write(reg, PM_PASSWORD | val);
    let start = super::timer::raw_counter();
    let timeout = super::timer::raw_counter_freq().max(1) / 1000;
    while (asb.read(reg) & ASB_ACK) == 0 {
        if super::timer::raw_counter().wrapping_sub(start) >= timeout {
            return Err("v3d: ASB disable timeout");
        }
        core::hint::spin_loop();
    }
    Ok(())
}

fn power_up(pm: &RegBlock, asb: &RegBlock) -> Result<()> {
    // Enable V3D clock via VideoCore property mailbox (SET_CLOCK_STATE = 0x0003_8001).
    let mut clk_on = [8u32 * 4, 0, 0x0003_8001, 8, 0, V3D_CLOCK_ID, 1, 0];
    let _ = super::mailbox::raw_property_call(&mut clk_on);
    super::mailbox::set_clock_rate(V3D_CLOCK_ID, V3D_CLOCK_HZ, 1);
    let _ = asb_disable(asb, ASB_V3D_S_CTRL);
    let _ = asb_disable(asb, ASB_V3D_M_CTRL);
    super::mailbox::set_clock_rate(V3D_CLOCK_ID, 0, 1);
    let grafx = pm.read(PM_GRAFX);
    pm.write(PM_GRAFX, PM_PASSWORD | (grafx & !PM_V3DRSTN));
    super::mailbox::set_clock_rate(V3D_CLOCK_ID, V3D_CLOCK_HZ, 1);
    delay_us(2);
    super::mailbox::set_clock_rate(V3D_CLOCK_ID, 0, 1);
    let grafx = pm.read(PM_GRAFX);
    pm.write(PM_GRAFX, PM_PASSWORD | (grafx | PM_V3DRSTN));
    super::mailbox::set_clock_rate(V3D_CLOCK_ID, V3D_CLOCK_HZ, 1);
    asb_enable(asb, ASB_V3D_M_CTRL)?;
    asb_enable(asb, ASB_V3D_S_CTRL)?;
    Ok(())
}

fn device() -> Option<&'static PlatformV3d> {
    // SAFETY: DEVICE is published once at boot before IRQ unmask and never
    // mutated again; reads are plain pointer loads.
    unsafe { *DEVICE.get() }
}

pub fn ready() -> bool {
    device().is_some()
}

pub fn irq() {
    let Some(dev) = device() else { return };
    service_irq(dev);
}

fn service_irq(dev: &'static PlatformV3d) {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    let core = v3d.handle_core_irq();
    let hub = v3d.handle_hub_irq();
    if core.raw != 0 {
        CORE_DONE.fetch_or(core.raw, Ordering::Release);
    }
    if hub.raw != 0 {
        HUB_DONE.fetch_or(hub.raw, Ordering::Release);
    }
    let kind = FENCE_KIND.load(Ordering::Acquire);
    if (core.rcl_done && kind == 1) || (core.csd_done && kind == 2) {
        let start = JOB_START_TICKS.swap(0, Ordering::AcqRel);
        if start != 0 {
            let delta = super::timer::raw_counter().wrapping_sub(start);
            let freq = super::timer::raw_counter_freq().max(1);
            let ns = (u128::from(delta).saturating_mul(1_000_000_000) / u128::from(freq)) as u64;
            BUSY_NS.fetch_add(ns, Ordering::Relaxed);
        }
        let fence = ACTIVE_FENCE.load(Ordering::Acquire);
        if fence != 0 && fence > FENCE_DONE.load(Ordering::Acquire) {
            FENCE_DONE.store(fence, Ordering::Release);
        }
    }
    if core.out_of_mem {
        let va = OVERFLOW_GPU_VA.load(Ordering::Relaxed);
        if va != 0 {
            let _ = v3d.supply_binner_overflow(va, OVERFLOW_SIZE as u32);
        }
    }
    if let Some(v) = hub.mmu_violation {
        LAST_FAULT_ADDR.store(v.addr, Ordering::Release);
        LAST_FAULT_ID.store(v.id, Ordering::Release);
        FAULT_PENDING.store(true, Ordering::Release);
    }
    if core.gmp_violation {
        FAULT_PENDING.store(true, Ordering::Release);
    }
}

struct Bo {
    phys: u64,
    gpu_va: u32,
    len: usize,
    page: u32,
    pages: u32,
}

fn alloc_bo(dev: &'static PlatformV3d, len: usize, align: usize) -> Result<Bo> {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    let pages = len.max(1).div_ceil(4096) as u32;
    let page = {
        let node = LockNode::new();
        let mut space = VA_SPACE.lock(&node);
        space.alloc(pages, 1)?
    };
    let gpu_va = page.checked_mul(4096).ok_or("v3d: GPU VA overflow")?;
    let rounded = pages as usize * 4096;
    let phys = dev.dma.alloc_buffer(rounded, align.max(4096))?;
    if let Err(e) = v3d.map_range(gpu_va, phys, rounded, true) {
        dev.dma.free_buffer(phys);
        let node = LockNode::new();
        VA_SPACE.lock(&node).free(page, pages);
        return Err(e);
    }
    Ok(Bo { phys, gpu_va, len: rounded, page, pages })
}

fn free_bo(dev: &'static PlatformV3d, bo: Bo) {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    let _ = v3d.unmap_range(bo.gpu_va, bo.len);
    dev.dma.free_buffer(bo.phys);
    let node = LockNode::new();
    VA_SPACE.lock(&node).free(bo.page, bo.pages);
}

fn wait_core(dev: &'static PlatformV3d, mask: u32, timeout_ms: u64, poll: bool) -> Result<()> {
    let freq = super::timer::raw_counter_freq().max(1);
    let start = super::timer::raw_counter();
    let timeout = freq.saturating_mul(timeout_ms) / 1000;
    loop {
        if poll {
            service_irq(dev);
        }
        if FAULT_PENDING.load(Ordering::Acquire) {
            let addr = LAST_FAULT_ADDR.load(Ordering::Acquire);
            let id = LAST_FAULT_ID.load(Ordering::Acquire);
            port::println!("raspi4b: v3d fault addr={addr:#x} id={id:#x}");
            return Err("v3d: GPU fault");
        }
        let bits = CORE_DONE.load(Ordering::Acquire);
        if bits & mask == mask {
            CORE_DONE.fetch_and(!mask, Ordering::AcqRel);
            return Ok(());
        }
        if super::timer::raw_counter().wrapping_sub(start) >= timeout {
            let ct0cs = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT0CS);
            let ct0ca = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT0CA);
            let ct0ea = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT0EA);
            let ct1cs = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1CS);
            let ct1ca = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1CA);
            let ct1ea = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1EA);
            let c_int = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CTL_INT_STS);
            let h_int = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_INT_STS);
            let vio = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_MMU_VIO_ADDR);
            port::println!(
                "raspi4b: v3d timeout want={mask:#x} done={bits:#x} ct0=[{ct0cs:#x},{ct0ca:#x},{ct0ea:#x}] ct1=[{ct1cs:#x},{ct1ca:#x},{ct1ea:#x}] int=[{c_int:#x},{h_int:#x}] vio={vio:#x}"
            );
            return Err("v3d: GPU job timeout");
        }
        core::hint::spin_loop();
    }
}

fn recover_after_fault(dev: &'static PlatformV3d) -> Result<()> {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    v3d.disable_irqs();
    power_up(&dev.pm, &dev.asb)?;
    v3d.init_core();
    v3d.configure_mmu()?;
    v3d.enable_irqs();
    CORE_DONE.store(0, Ordering::Release);
    HUB_DONE.store(0, Ordering::Release);
    FAULT_PENDING.store(false, Ordering::Release);
    RESET_COUNT.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

fn clear_rcl_selftest(dev: &'static PlatformV3d) -> Result<()> {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    let width = 256u16;
    let height = 128u16;
    let stride = u32::from(width) * 4;
    let pixel_bytes = stride as usize * height as usize;
    let clear_color = 0x4433_2211u32;
    let output = alloc_bo(dev, pixel_bytes, 4096)?;
    let bcl = alloc_bo(dev, 4096, 64)?;
    let rcl = alloc_bo(dev, 4096, 64)?;
    let tile_alloc = alloc_bo(dev, 65536, 64)?;
    let tile_state = alloc_bo(dev, 65536, 4096)?;
    let bcl_bytes = build_bcl(&BclConfig {
        width,
        height,
        vcm_batches: 2,
        draws: Vec::new(),
    })?;
    dev.dma.write_buffer(bcl.phys, 0, &bcl_bytes)?;
    let cfg = RclClearConfig {
        width,
        height,
        clear_color,
        output_gpu_va: output.gpu_va,
        output_stride: stride,
        tile_alloc_gpu_va: tile_alloc.gpu_va,
        rcl_gpu_va: rcl.gpu_va,
    };
    let program = build_rcl_clear(&cfg)?;
    dev.dma.write_buffer(rcl.phys, 0, &program.bytes)?;
    // Flush the texture/uniform caches before the CLE reads fresh commands.
    dev.regs.write32(
        V3dBlock::Core0,
        V3D_CTL_L2TCACTL,
        V3D_L2TCACTL_L2TFLS | (V3D_L2TCACTL_FLM_FLUSH << V3D_L2TCACTL_FLM_SHIFT),
    );
    let job = RclJob {
        qba: rcl.gpu_va,
        qea: rcl.gpu_va + program.rcl_end as u32,
        dma_phys: rcl.phys,
        dma_len: rcl.len,
    };
    let result = (|| -> Result<()> {
        v3d.submit_bcl(&BclJob {
            qba: bcl.gpu_va,
            qea: bcl.gpu_va + bcl_bytes.len() as u32,
            dma_phys: bcl.phys,
            dma_len: bcl.len,
            qma: Some(tile_alloc.gpu_va),
            qms: tile_alloc.len as u32,
            enable_qts: true,
            qts: tile_state.gpu_va,
        })?;
        wait_core(dev, V3D_INT_FLDONE, 500, true)?;
        v3d.submit_rcl(&job)?;
        wait_core(dev, V3D_INT_FRDONE, 500, true)?;
        v3d.sync_output_for_cpu(output.phys, output.len);
        let base = crate::param::KZERO + output.phys as usize;
        let expected = clear_color.to_le_bytes();
        for y in 0..height as usize {
            let row = base + y * stride as usize;
            for x in 0..width as usize {
                // SAFETY: output BO is a live kernel mapping of at least
                // pixel_bytes bytes and (x,y) lies inside the 256x128 image.
                let bytes = unsafe {
                    core::slice::from_raw_parts((row + x * 4) as *const u8, 4)
                };
                if bytes != expected {
                    port::println!(
                        "raspi4b: v3d selftest mismatch at ({x},{y}) got={:02x?}",
                        bytes
                    );
                    return Err("v3d: clear selftest pixel mismatch");
                }
            }
        }
        Ok(())
    })();
    free_bo(dev, output);
    free_bo(dev, bcl);
    free_bo(dev, rcl);
    free_bo(dev, tile_state);
    free_bo(dev, tile_alloc);
    result
}

fn map_framebuffer(dev: &'static PlatformV3d, fb: V3dFramebuffer) -> Result<()> {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    let size = fb.size as usize & !0xfff;
    let need = (fb.pitch as usize).checked_mul(fb.height as usize).ok_or("v3d: fb too large")?;
    if size == 0 || size < need || (fb.phys_addr & 0xfff) != 0 {
        return Err("v3d: invalid framebuffer mapping");
    }
    let pages = (size / 4096) as u32;
    let page = {
        let node = LockNode::new();
        let mut space = VA_SPACE.lock(&node);
        space.alloc(pages, 1)?
    };
    let gpu_va = page.checked_mul(4096).ok_or("v3d: fb GPU VA overflow")?;
    v3d.map_range(gpu_va, fb.phys_addr, pages as usize * 4096, true)?;
    FB_GPU_VA.store(gpu_va, Ordering::Release);
    let front_bytes = (fb.pitch as usize) * (fb.height as usize);
    if size >= front_bytes * 2 {
        FB_BACK_GPU_VA.store(gpu_va + front_bytes as u32, Ordering::Release);
    }
    FB_WIDTH.store(fb.width, Ordering::Release);
    FB_HEIGHT.store(fb.height, Ordering::Release);
    FB_STRIDE.store(fb.pitch, Ordering::Release);
    Ok(())
}

/// Probe, initialize, and smoke-test the V3D core. Tolerant on absence.
pub fn init(fb: Option<V3dFramebuffer>) {
    let Ok(hub) = map_block("v3d-hub", V3D_HUB_PHYS, 0x2000) else {
        port::println!("raspi4b: v3d hub map failed");
        return;
    };
    let Ok(core) = map_block("v3d-core0", V3D_CORE0_PHYS, 0x1000) else {
        port::println!("raspi4b: v3d core map failed");
        return;
    };
    let Ok(pm) = map_block("v3d-pm", PM_PHYS, 0x1000) else {
        port::println!("raspi4b: v3d pm map failed");
        return;
    };
    let Ok(asb) = map_block("v3d-asb", ASB_PHYS, 0x1000) else {
        port::println!("raspi4b: v3d asb map failed");
        return;
    };
    if let Err(e) = power_up(&pm, &asb) {
        port::println!("raspi4b: v3d power-up failed: {e}");
        return;
    }
    let regs = V3dRegsMmio { hub, core };
    let probe_dma_placeholder = PlatformDma::new(0, 0, 0, 0);
    let probe_v3d = V3d::new(&regs, &probe_dma_placeholder);
    let ident = match probe_v3d.probe() {
        Ok(ident) => ident,
        Err(e) => {
            let h0 = regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_IDENT0);
            let h1 = regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_IDENT1);
            let h2 = regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_IDENT2);
            let c0 = regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CORE_IDENT0);
            let c1 = regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CORE_IDENT1);
            port::println!(
                "raspi4b: v3d probe failed: {e} (hub=[{h0:#x},{h1:#x},{h2:#x}] core=[{c0:#x},{c1:#x}])"
            );
            return;
        }
    };

    let Some((pt_phys, pt_frames)) = allocate_contiguous(V3D_MMU_PT_BYTES, 4096) else {
        port::println!("raspi4b: v3d page table allocation failed");
        return;
    };
    let Some((scratch_phys, scratch_frames)) = allocate_contiguous(4096, 4096) else {
        port::println!("raspi4b: v3d scratch allocation failed");
        deallocate_contiguous(pt_phys, pt_frames);
        return;
    };
    let dma = PlatformDma::new(pt_phys.addr(), pt_frames, scratch_phys.addr(), scratch_frames);
    let dev: &'static PlatformV3d = Box::leak(Box::new(PlatformV3d { regs, dma, pm, asb }));
    // SAFETY: publish-once during single-CPU boot before IRQ unmask.
    unsafe {
        *DEVICE.get() = Some(dev);
    }
    let v3d = V3d::new(&dev.regs, &dev.dma);
    if let Err(e) = v3d.init() {
        port::println!("raspi4b: v3d init failed: {e}");
        unsafe { *DEVICE.get() = None };
        return;
    }

    if let Some(fb) = fb {
        match map_framebuffer(dev, fb) {
            Ok(()) => {}
            Err(e) => port::println!("raspi4b: v3d framebuffer map failed: {e}"),
        }
    }
    match alloc_bo(dev, OVERFLOW_SIZE, 64) {
        Ok(bo) => {
            OVERFLOW_GPU_VA.store(bo.gpu_va, Ordering::Release);
            // Keep the overflow BO resident for the lifetime of the kernel.
            core::mem::forget(bo);
        }
        Err(e) => port::println!("raspi4b: v3d overflow allocation failed: {e}"),
    }
    match alloc_bo(dev, 128 * 1024, 4096) {
        Ok(bo) => {
            TILE_STATE_GPU_VA.store(bo.gpu_va, Ordering::Release);
            core::mem::forget(bo);
        }
        Err(e) => port::println!("raspi4b: v3d tile state allocation failed: {e}"),
    }

    port::println!(
        "raspi4b: v3d {}.{} ready @ hub={:#x} core0={:#x} qpus={} mmu=ok",
        ident.version / 10,
        ident.version % 10,
        V3D_HUB_PHYS,
        V3D_CORE0_PHYS,
        ident.qpu_count
    );

    match clear_rcl_selftest(dev) {
        Ok(()) => port::println!("raspi4b: v3d selftest ok (rcl clear 256x128)"),
        Err(e) => {
            port::println!("raspi4b: v3d selftest failed: {e}");
            if let Err(re) = recover_after_fault(dev) {
                port::println!("raspi4b: v3d reset recovery failed: {re}");
            } else {
                port::println!("raspi4b: v3d reset recovery complete (resets={})", RESET_COUNT.load(Ordering::Acquire));
            }
        }
    }
    if let Err(e) = port::devgpu::publish_native_v3d(Box::new(PlatformNative::new(dev))) {
        port::println!("raspi4b: v3d native #G publish failed: {e}");
    }
}

// ---------------------------------------------------------------------------
// Native `#G/v3d` backend
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct NativeBo {
    slot: u32,
    gpu_va: u32,
    phys: u64,
    len: u32,
    frames: usize,
    segment: Option<SharedId>,
    page: u32,
    pages: u32,
}

struct PlatformNative {
    dev: &'static PlatformV3d,
    bos: Vec<NativeBo>,
    next_slot: u32,
    next_fence: u64,
}

fn make_bo_segment(phys: u64, frames: usize) -> Option<SharedId> {
    #[cfg(dev_exec)]
    {
        let mut pages = Vec::with_capacity(frames);
        for i in 0..frames {
            pages.push(phys + (i as u64) * 4096);
        }
        crate::sharedseg::gpu_bo_attach(&pages).ok()
    }
    #[cfg(not(dev_exec))]
    {
        let _ = (phys, frames);
        None
    }
}

fn free_bo_frames(phys: u64, frames: usize, segment: Option<SharedId>) {
    #[cfg(dev_exec)]
    if let Some(id) = segment {
        crate::sharedseg::release_gpu_bo(id);
        return;
    }
    let _ = segment;
    deallocate_contiguous(PhysAddr::new(phys), frames);
}

impl PlatformNative {
    fn new(dev: &'static PlatformV3d) -> Self {
        Self { dev, bos: Vec::new(), next_slot: 1, next_fence: 1 }
    }

    fn find(&self, slot: u32) -> Result<NativeBo> {
        self.bos
            .iter()
            .copied()
            .find(|bo| bo.slot == slot)
            .ok_or("v3d: no such BO")
    }

    fn sync_all(&self) {
        for bo in &self.bos {
            crate::cache::clean_invalidate_range(
                crate::param::KZERO + bo.phys as usize,
                bo.len as usize,
            );
        }
    }

    fn invalidate_all(&self) {
        for bo in &self.bos {
            crate::cache::invalidate_range(
                crate::param::KZERO + bo.phys as usize,
                bo.len as usize,
            );
        }
    }

    fn recover(&mut self) -> Result<()> {
        ACTIVE_FENCE.store(0, Ordering::Release);
        FENCE_KIND.store(0, Ordering::Release);
        JOB_START_TICKS.store(0, Ordering::Release);
        let _ = super::mailbox::set_virtual_offset(0, 0);
        recover_after_fault(self.dev)
    }

    fn launch_fence(&mut self, kind: u32) -> u64 {
        let fence = self.next_fence;
        self.next_fence = self.next_fence.wrapping_add(1).max(1);
        ACTIVE_FENCE.store(fence, Ordering::Release);
        FENCE_KIND.store(kind, Ordering::Release);
        fence
    }
}

impl NativeV3dBackend for PlatformNative {
    fn info(&mut self) -> Result<NativeV3dInfo> {
        let width = FB_WIDTH.load(Ordering::Acquire);
        let height = FB_HEIGHT.load(Ordering::Acquire);
        let pitch = FB_STRIDE.load(Ordering::Acquire);
        let front = FB_GPU_VA.load(Ordering::Acquire);
        if width == 0 || height == 0 || pitch == 0 || front == 0 {
            return Err("v3d: no HDMI framebuffer");
        }
        let back = FB_BACK_GPU_VA.load(Ordering::Acquire);
        Ok(NativeV3dInfo {
            width,
            height,
            pitch,
            front_gpu_va: front,
            back_gpu_va: (back != 0).then_some(back),
        })
    }

    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<NativeV3dBo> {
        if size == 0 || size > 64 * 1024 * 1024 {
            return Err("v3d: BO size out of range");
        }
        let len = (size.div_ceil(4096)) * 4096;
        let align = align.max(4096).min(1 << 20);
        let (phys, frames) = allocate_contiguous(len as usize, align as usize)
            .ok_or("v3d: contiguous BO allocation failed")?;
        let pages = len / 4096;
        let page = {
            let node = port::mcslock::LockNode::new();
            let mut space = VA_SPACE.lock(&node);
            match space.alloc(pages, 1) {
                Ok(page) => page,
                Err(e) => {
                    deallocate_contiguous(phys, frames);
                    return Err(e);
                }
            }
        };
        let Some(gpu_va) = page.checked_mul(4096) else {
            deallocate_contiguous(phys, frames);
            return Err("v3d: GPU VA overflow");
        };
        let segment = make_bo_segment(phys.addr(), frames);
        let v3d = V3d::new(&self.dev.regs, &self.dev.dma);
        if let Err(e) = v3d.map_range(gpu_va, phys.addr(), len as usize, true) {
            let node = port::mcslock::LockNode::new();
            VA_SPACE.lock(&node).free(page, pages);
            free_bo_frames(phys.addr(), frames, segment);
            return Err(e);
        }
        let slot = self.next_slot;
        self.next_slot = self.next_slot.wrapping_add(1).max(1);
        let bo = NativeBo {
            slot,
            gpu_va,
            phys: phys.addr(),
            len,
            frames,
            segment,
            page,
            pages,
        };
        self.bos.push(bo);
        Ok(NativeV3dBo { slot, gpu_va, size: len })
    }

    fn free_bo(&mut self, slot: u32) -> Result<()> {
        let pos = self
            .bos
            .iter()
            .position(|bo| bo.slot == slot)
            .ok_or("v3d: no such BO")?;
        let bo = self.bos.remove(pos);
        let v3d = V3d::new(&self.dev.regs, &self.dev.dma);
        let _ = v3d.unmap_range(bo.gpu_va, bo.len as usize);
        let node = port::mcslock::LockNode::new();
        VA_SPACE.lock(&node).free(bo.page, bo.pages);
        free_bo_frames(bo.phys, bo.frames, bo.segment);
        Ok(())
    }

    fn write_bo(&mut self, slot: u32, offset: u32, data: &[u8]) -> Result<()> {
        let bo = self.find(slot)?;
        let end = (offset as usize)
            .checked_add(data.len())
            .ok_or("v3d: BO write overflow")?;
        if end > bo.len as usize {
            return Err("v3d: BO write out of range");
        }
        let addr = crate::param::KZERO + bo.phys as usize + offset as usize;
        // SAFETY: the checked range lies inside a live contiguous BO mapped
        // at KZERO+PA; the copy covers exactly data.len() bytes.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len()) };
        Ok(())
    }

    fn read_bo(&mut self, slot: u32, offset: u32, out: &mut [u8]) -> Result<()> {
        let bo = self.find(slot)?;
        let end = (offset as usize)
            .checked_add(out.len())
            .ok_or("v3d: BO read overflow")?;
        if end > bo.len as usize {
            return Err("v3d: BO read out of range");
        }
        let addr = crate::param::KZERO + bo.phys as usize + offset as usize;
        crate::cache::invalidate_range(addr, out.len());
        // SAFETY: see write_bo; the copy covers exactly out.len() bytes.
        unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) };
        Ok(())
    }

    fn sync_bo(&mut self, slot: u32) -> Result<()> {
        let bo = self.find(slot)?;
        crate::cache::clean_invalidate_range(
            crate::param::KZERO + bo.phys as usize,
            bo.len as usize,
        );
        Ok(())
    }

    fn submit(&mut self, submit: &NativeV3dSubmit) -> Result<u64> {
        let rcl = self.find(submit.rcl.0)?;
        if submit.rcl.1 == 0 || submit.rcl.1 as usize > rcl.len as usize {
            return Err("v3d: invalid RCL range");
        }
        self.sync_all();
        self.dev.regs.write32(
            V3dBlock::Core0,
            V3D_CTL_L2TCACTL,
            V3D_L2TCACTL_L2TFLS | (V3D_L2TCACTL_FLM_FLUSH << V3D_L2TCACTL_FLM_SHIFT),
        );
        JOB_START_TICKS.store(super::timer::raw_counter().max(1), Ordering::Release);
        JOBS_SUBMITTED.fetch_add(1, Ordering::Relaxed);
        let v3d = V3d::new(&self.dev.regs, &self.dev.dma);
        if let Some((bcl_slot, bcl_end)) = submit.bcl {
            let bcl = self.find(bcl_slot)?;
            if bcl_end == 0 || bcl_end as usize > bcl.len as usize {
                return Err("v3d: invalid BCL range");
            }
            let Some(tile_alloc) = self
                .bos
                .iter()
                .find(|bo| bo.gpu_va == submit.tile_alloc_gpu_va)
                .copied()
            else {
                return Err("v3d: unknown tile allocation pool");
            };
            if submit.tile_alloc_size == 0
                || submit.tile_alloc_size > tile_alloc.len
            {
                return Err("v3d: invalid tile allocation size");
            }
            let qba = bcl.gpu_va;
            let qea = qba.checked_add(bcl_end).ok_or("v3d: BCL address overflow")?;
            let qts = TILE_STATE_GPU_VA.load(Ordering::Acquire);
            v3d.submit_bcl(&BclJob {
                qba,
                qea,
                dma_phys: bcl.phys,
                dma_len: bcl.len as usize,
                qma: Some(submit.tile_alloc_gpu_va),
                qms: submit.tile_alloc_size,
                enable_qts: qts != 0,
                qts,
            })?;
            if let Err(e) = wait_core(self.dev, V3D_INT_FLDONE, 2000, true) {
                let _ = self.recover();
                return Err(e);
            }
        }
        let rcl_qea = rcl
            .gpu_va
            .checked_add(submit.rcl.1)
            .ok_or("v3d: RCL address overflow")?;
        let fence = self.launch_fence(1);
        let res = v3d.submit_rcl(&RclJob {
            qba: rcl.gpu_va,
            qea: rcl_qea,
            dma_phys: rcl.phys,
            dma_len: rcl.len as usize,
        });
        if let Err(e) = res {
            ACTIVE_FENCE.store(0, Ordering::Release);
            FENCE_KIND.store(0, Ordering::Release);
            return Err(e);
        }
        Ok(fence)
    }

    fn submit_csd(&mut self, cfgs: [u32; 7]) -> Result<u64> {
        self.sync_all();
        let job = CsdJob {
            wg_x: (cfgs[0] >> 16) as u16,
            wg_y: (cfgs[1] >> 16) as u16,
            wg_z: (cfgs[2] >> 16) as u16,
            wg_x_offset: (cfgs[0] & 0xffff) as u16,
            wg_y_offset: (cfgs[1] & 0xffff) as u16,
            wg_z_offset: (cfgs[2] & 0xffff) as u16,
            cfg3: cfgs[3],
            cfg4: cfgs[4],
            shader_addr: cfgs[5] & !0x7,
            shader_flags: (cfgs[5] & 0x7) as u8,
            uniform_addr: cfgs[6],
            shader_dma: None,
            uniform_dma: None,
        };
        let v3d = V3d::new(&self.dev.regs, &self.dev.dma);
        JOB_START_TICKS.store(super::timer::raw_counter().max(1), Ordering::Release);
        JOBS_SUBMITTED.fetch_add(1, Ordering::Relaxed);
        let fence = self.launch_fence(2);
        if let Err(e) = v3d.submit_csd(&job) {
            ACTIVE_FENCE.store(0, Ordering::Release);
            FENCE_KIND.store(0, Ordering::Release);
            JOB_START_TICKS.store(0, Ordering::Release);
            return Err(e);
        }
        Ok(fence)
    }

    fn fence_completed(&mut self, fence: u64) -> Result<bool> {
        Ok(FENCE_DONE.load(Ordering::Acquire) >= fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<()> {
        if fence == 0 {
            return Ok(());
        }
        let freq = super::timer::raw_counter_freq().max(1);
        let start = super::timer::raw_counter();
        let timeout = freq.saturating_mul(2);
        loop {
            service_irq(self.dev);
            if FENCE_DONE.load(Ordering::Acquire) >= fence {
                ACTIVE_FENCE.store(0, Ordering::Release);
                FENCE_KIND.store(0, Ordering::Release);
                self.invalidate_all();
                return Ok(());
            }
            if FAULT_PENDING.load(Ordering::Acquire) {
                let addr = LAST_FAULT_ADDR.load(Ordering::Acquire);
                let id = LAST_FAULT_ID.load(Ordering::Acquire);
                port::println!("raspi4b: v3d fence fault addr={addr:#x} id={id:#x}");
                let _ = self.recover();
                return Err("v3d: GPU fault");
            }
            if super::timer::raw_counter().wrapping_sub(start) >= timeout {
                let ct0cs = self.dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT0CS);
                let ct1cs = self.dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1CS);
                let ct1ca = self.dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1CA);
                let ct1ea = self.dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CLE_CT1EA);
                let c_int = self.dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CTL_INT_STS);
                let h_int = self.dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_INT_STS);
                let vio = self.dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_MMU_VIO_ADDR);
                port::println!(
                    "raspi4b: v3d fence timeout fence={fence} ct0cs={ct0cs:#x} ct1=[{ct1cs:#x},{ct1ca:#x},{ct1ea:#x}] int=[{c_int:#x},{h_int:#x}] vio={vio:#x}"
                );
                let _ = self.recover();
                return Err("v3d: GPU job timeout");
            }
            core::hint::spin_loop();
        }
    }

    fn flip(&mut self, back: bool) -> Result<()> {
        let h = FB_HEIGHT.load(Ordering::Acquire);
        if h == 0 {
            return Err("v3d: no framebuffer");
        }
        super::mailbox::set_virtual_offset(0, if back { h } else { 0 })
    }

    fn bo_segment(&mut self, slot: u32) -> Option<SharedId> {
        self.find(slot).ok()?.segment
    }

    fn reset(&mut self) -> Result<()> {
        self.recover()
    }

    fn stats(&mut self) -> NativeV3dStats {
        let mut busy_ns = BUSY_NS.load(Ordering::Relaxed);
        let inflight = JOB_START_TICKS.load(Ordering::Acquire);
        if inflight != 0 {
            let delta = super::timer::raw_counter().wrapping_sub(inflight);
            let freq = super::timer::raw_counter_freq().max(1);
            let live = (u128::from(delta).saturating_mul(1_000_000_000) / u128::from(freq)) as u64;
            busy_ns = busy_ns.saturating_add(live);
        }
        NativeV3dStats {
            jobs: JOBS_SUBMITTED.load(Ordering::Relaxed),
            busy_ns,
            resets: RESET_COUNT.load(Ordering::Acquire),
        }
    }
}
