//! Broadcom V3D 4.2 platform glue for BCM2711 (Raspberry Pi 4B).
//!
//! Powers up the GPU through the VideoCore mailbox/PM/ASB blocks, wires the
//! 4 MiB MMU page table and DMA bounce helpers, and services the shared
//! V3D hub/core interrupt line (GIC SPI 74 -> INTID 106).

use core::cell::SyncUnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use alloc::boxed::Box;
use alloc::vec::Vec;

use drivers::gpu::v3d_selftest;
use drivers::v3d::{
    BclJob, ControlListProgress, CsdJob, ProgressWatchdog, ProgressWatchdogAction, RclJob, V3d,
    V3dBlock, V3dDma, V3dRegs, V3D_CLE_CT0CA, V3D_CLE_CT0CS, V3D_CLE_CT0EA, V3D_CLE_CT0RA,
    V3D_CLE_CT1CA, V3D_CLE_CT1CS, V3D_CLE_CT1EA, V3D_CLE_CT1RA, V3D_CTL_L2TCACTL,
    V3D_INT_CSDDONE, V3D_INT_FLDONE, V3D_INT_FRDONE, V3D_L2TCACTL_FLM_CLEAN,
    V3D_L2TCACTL_FLM_FLUSH, V3D_L2TCACTL_FLM_SHIFT, V3D_L2TCACTL_L2TFLS, V3D_L2TCACTL_TMUWCF,
    V3D_MMU_PT_BYTES, V3D_MMU_PT_ENTRIES, PROGRESS_TIMEOUT_MAX_MULTIPLIER,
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
const OVERFLOW_POOL_BUFFERS: usize = 2;

const JOB_IDLE: u32 = 0;
const JOB_BIN: u32 = 1;
const JOB_RENDER: u32 = 2;
const JOB_CSD: u32 = 3;

const DIAG_RING_LEN: usize = 8;
const DIAG_FAULT: u8 = 1;
const DIAG_FAULT_GMP: u8 = 2;
const DIAG_TIMEOUT: u8 = 3;
const DIAG_RESET: u8 = 4;
const DIAG_RECOVER_FAIL: u8 = 5;
const DIAG_OVERFLOW: u8 = 6;
const DIAG_OVERFLOW_EXHAUSTED: u8 = 7;
const DIAG_OVERFLOW_SUPPLY_FAIL: u8 = 8;
const DIAG_OVERFLOW_ALLOC_FAIL: u8 = 9;
const DIAG_SELFTEST_FAIL: u8 = 10;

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
static WAIT_PID: AtomicU64 = AtomicU64::new(0);
static FENCE_KIND: AtomicU32 = AtomicU32::new(0);
static FENCE_DONE: AtomicU64 = AtomicU64::new(0);
static FAULT_PENDING: AtomicBool = AtomicBool::new(false);
static LAST_FAULT_ADDR: AtomicU32 = AtomicU32::new(0);
static LAST_FAULT_ID: AtomicU32 = AtomicU32::new(0);
static RESET_COUNT: AtomicU32 = AtomicU32::new(0);
static ATTEMPTED: AtomicU64 = AtomicU64::new(0);
static COMPLETED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static BUSY_NS: AtomicU64 = AtomicU64::new(0);
static BIN_NS: AtomicU64 = AtomicU64::new(0);
static RENDER_NS: AtomicU64 = AtomicU64::new(0);
static OVERFLOW_COUNT: AtomicU32 = AtomicU32::new(0);
static FAULT_COUNT: AtomicU32 = AtomicU32::new(0);
static TIMEOUT_COUNT: AtomicU32 = AtomicU32::new(0);
static RECOVERIES: AtomicU32 = AtomicU32::new(0);
static RECOVER_FAILED: AtomicU32 = AtomicU32::new(0);
static JOB_STATE: AtomicU32 = AtomicU32::new(JOB_IDLE);
static JOB_START_TICKS: AtomicU64 = AtomicU64::new(0);
static OVERFLOW_POOL_SIZE: AtomicU32 = AtomicU32::new(0);
static OVERFLOW_NEXT: AtomicU32 = AtomicU32::new(0);
static OVERFLOW_VAS: [AtomicU32; OVERFLOW_POOL_BUFFERS] =
    [AtomicU32::new(0), AtomicU32::new(0)];
static OVERFLOW_SIZES: [AtomicU32; OVERFLOW_POOL_BUFFERS] =
    [AtomicU32::new(0), AtomicU32::new(0)];
static OVERFLOW_ALLOC_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static DIAG_RING: [AtomicU64; DIAG_RING_LEN] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static DIAG_NEXT: AtomicU32 = AtomicU32::new(0);
static TILE_STATE_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_BACK_GPU_VA: AtomicU32 = AtomicU32::new(0);
static FB_WIDTH: AtomicU32 = AtomicU32::new(0);
static FB_HEIGHT: AtomicU32 = AtomicU32::new(0);
static FB_STRIDE: AtomicU32 = AtomicU32::new(0);

fn record_diag(kind: u8, aux: u8, detail: u32) {
    let packed = (u64::from(kind) << 56) | (u64::from(aux) << 48) | u64::from(detail);
    let seq = DIAG_NEXT.fetch_add(1, Ordering::Relaxed);
    let slot = (seq as usize) % DIAG_RING_LEN;
    DIAG_RING[slot].store(packed, Ordering::Release);
}

fn print_diag_ring() {
    let next = DIAG_NEXT.load(Ordering::Acquire);
    let start = next.saturating_sub(DIAG_RING_LEN as u32);
    for seq in start..next {
        let slot = (seq as usize) % DIAG_RING_LEN;
        let packed = DIAG_RING[slot].load(Ordering::Acquire);
        if packed == 0 {
            continue;
        }
        let kind = (packed >> 56) as u8;
        let aux = ((packed >> 48) & 0xff) as u8;
        let detail = packed as u32;
        port::println!("raspi4b: v3d diag seq={seq} kind={kind} aux={aux} detail={detail:#x}");
    }
}

fn ticks_to_ns(delta: u64) -> u64 {
    let freq = super::timer::raw_counter_freq().max(1);
    (u128::from(delta).saturating_mul(1_000_000_000) / u128::from(freq)) as u64
}

fn elapsed_ns_since(start: u64) -> u64 {
    ticks_to_ns(super::timer::raw_counter().wrapping_sub(start))
}

fn stop_phase_timing(state: u32) {
    let start = JOB_START_TICKS.swap(0, Ordering::AcqRel);
    if start == 0 {
        return;
    }
    let ns = elapsed_ns_since(start);
    if ns == 0 {
        return;
    }
    BUSY_NS.fetch_add(ns, Ordering::Relaxed);
    if state == JOB_BIN {
        BIN_NS.fetch_add(ns, Ordering::Relaxed);
    } else if state == JOB_RENDER {
        RENDER_NS.fetch_add(ns, Ordering::Relaxed);
    }
}

fn start_job_state(state: u32) {
    JOB_START_TICKS.store(super::timer::raw_counter().max(1), Ordering::Release);
    JOB_STATE.store(state, Ordering::Release);
}

fn finish_bin_phase_begin_render() {
    stop_phase_timing(JOB_BIN);
    JOB_START_TICKS.store(super::timer::raw_counter().max(1), Ordering::Release);
    JOB_STATE.store(JOB_RENDER, Ordering::Release);
}

fn fail_active_job() -> bool {
    let state = JOB_STATE.swap(JOB_IDLE, Ordering::AcqRel);
    stop_phase_timing(state);
    JOB_START_TICKS.store(0, Ordering::Release);
    ACTIVE_FENCE.store(0, Ordering::Release);
    FENCE_KIND.store(0, Ordering::Release);
    if state != JOB_IDLE {
        FAILED.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

fn complete_active_job(expected_state: u32) -> bool {
    if JOB_STATE
        .compare_exchange(expected_state, JOB_IDLE, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    stop_phase_timing(expected_state);
    JOB_START_TICKS.store(0, Ordering::Release);
    let fence = ACTIVE_FENCE.swap(0, Ordering::AcqRel);
    FENCE_KIND.store(0, Ordering::Release);
    if fence != 0 && fence > FENCE_DONE.load(Ordering::Acquire) {
        FENCE_DONE.store(fence, Ordering::Release);
    }
    COMPLETED.fetch_add(1, Ordering::Relaxed);
    true
}

fn clear_overflow_publish() {
    OVERFLOW_POOL_SIZE.store(0, Ordering::Release);
    OVERFLOW_NEXT.store(0, Ordering::Release);
    for i in 0..OVERFLOW_POOL_BUFFERS {
        OVERFLOW_VAS[i].store(0, Ordering::Release);
        OVERFLOW_SIZES[i].store(0, Ordering::Release);
    }
}

fn publish_overflow_pool(pool: &[Bo]) {
    for i in 0..OVERFLOW_POOL_BUFFERS {
        let va = pool.get(i).map_or(0, |bo| bo.gpu_va);
        let size = pool.get(i).map_or(0, |bo| bo.len as u32);
        OVERFLOW_VAS[i].store(va, Ordering::Release);
        OVERFLOW_SIZES[i].store(size, Ordering::Release);
    }
    OVERFLOW_NEXT.store(0, Ordering::Release);
    OVERFLOW_POOL_SIZE
        .store(pool.len().min(OVERFLOW_POOL_BUFFERS) as u32, Ordering::Release);
}

fn control_list_progress(dev: &'static PlatformV3d) -> ControlListProgress {
    ControlListProgress {
        ct0cs: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT0CS),
        ct0ca: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT0CA),
        ct0ra: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT0RA),
        ct0ea: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT0EA),
        ct1cs: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT1CS),
        ct1ca: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT1CA),
        ct1ra: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT1RA),
        ct1ea: dev.regs.read32(V3dBlock::Core0, V3D_CLE_CT1EA),
    }
}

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

fn arm_waiter() -> Option<u64> {
    let pid = port::kproc::current_pid().ok()?;
    if pid == 0 {
        return None;
    }
    // Clear any stale wake flag BEFORE publishing the waiter so a completion
    // IRQ that fires after publication is observed by block().
    port::smp::prepare_block();
    WAIT_PID.store(pid, Ordering::Release);
    Some(pid)
}

fn clear_waiter(waiter: &mut Option<u64>) {
    if let Some(pid) = waiter.take() {
        let _ = WAIT_PID.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

fn wake_waiter() {
    let pid = WAIT_PID.swap(0, Ordering::AcqRel);
    if pid != 0 {
        // IRQ-context wake through the same IRQ-safe PROC_TABLE path used by
        // other Raspi device IRQs.
        crate::proc::pipe_wake(&[pid]);
    }
}

fn park_waiter(waiter: &mut Option<u64>) {
    if let Some(pid) = *waiter {
        port::smp::prepare_block();
        WAIT_PID.store(pid, Ordering::Release);
        // Interrupt-backed wait: the V3D IRQ wakes this process as soon as
        // the fence/status changes. The 1 ms timer bound also keeps the
        // progress watchdog and lost-wakeup race fallback bounded.
        let _ = port::kproc::sleep_ms(1);
    } else {
        core::hint::spin_loop();
    }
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
    if core.rcl_done && kind == 1 && complete_active_job(JOB_RENDER) {
        CORE_DONE.fetch_and(!V3D_INT_FRDONE, Ordering::AcqRel);
    }
    if core.csd_done && kind == 2 && complete_active_job(JOB_CSD) {
        CORE_DONE.fetch_and(!V3D_INT_CSDDONE, Ordering::AcqRel);
    }
    if core.out_of_mem {
        OVERFLOW_COUNT.fetch_add(1, Ordering::Relaxed);
        let pool_size = OVERFLOW_POOL_SIZE.load(Ordering::Acquire);
        let idx = OVERFLOW_NEXT.fetch_add(1, Ordering::AcqRel);
        if pool_size == 0 || idx >= pool_size {
            record_diag(
                DIAG_OVERFLOW_EXHAUSTED,
                pool_size.min(255) as u8,
                idx,
            );
        } else {
            let slot = idx as usize;
            let va = OVERFLOW_VAS[slot].load(Ordering::Acquire);
            let size = OVERFLOW_SIZES[slot].load(Ordering::Acquire);
            if va == 0 || size == 0 {
                record_diag(DIAG_OVERFLOW_EXHAUSTED, idx as u8, 0);
            } else if v3d.supply_binner_overflow(va, size).is_err() {
                record_diag(DIAG_OVERFLOW_SUPPLY_FAIL, idx as u8, va);
            } else {
                record_diag(DIAG_OVERFLOW, idx as u8, va);
            }
        }
    }
    let mut fault_seen = false;
    if let Some(v) = hub.mmu_violation {
        LAST_FAULT_ADDR.store(v.addr, Ordering::Release);
        LAST_FAULT_ID.store(v.id, Ordering::Release);
        FAULT_PENDING.store(true, Ordering::Release);
        record_diag(DIAG_FAULT, v.id as u8, v.addr);
        fault_seen = true;
    }
    if core.gmp_violation {
        LAST_FAULT_ADDR.store(0, Ordering::Release);
        LAST_FAULT_ID.store(u32::MAX, Ordering::Release);
        FAULT_PENDING.store(true, Ordering::Release);
        record_diag(DIAG_FAULT_GMP, 0, 0);
        fault_seen = true;
    }
    if fault_seen {
        FAULT_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    if core.raw != 0 || hub.raw != 0 || fault_seen {
        wake_waiter();
    }
}

#[derive(Clone, Copy)]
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

/// Clean the V3D TMU write combiner and L2 cache after a job so the
/// scanout engine sees the rendered pixels (Linux's
/// DRM_V3D_SUBMIT_CL_FLUSH_CACHE equivalent).
fn clean_caches(dev: &'static PlatformV3d) -> Result<()> {
    let freq = super::timer::raw_counter_freq().max(1);
    let timeout = (freq / 10).max(1);
    dev.regs.write32(V3dBlock::Core0, V3D_CTL_L2TCACTL, V3D_L2TCACTL_TMUWCF);
    let start = super::timer::raw_counter();
    loop {
        if dev.regs.read32(V3dBlock::Core0, V3D_CTL_L2TCACTL) & V3D_L2TCACTL_TMUWCF == 0 {
            break;
        }
        if super::timer::raw_counter().wrapping_sub(start) >= timeout {
            return Err("v3d: TMU write combiner flush timeout");
        }
        core::hint::spin_loop();
    }
    dev.regs.write32(
        V3dBlock::Core0,
        V3D_CTL_L2TCACTL,
        V3D_L2TCACTL_L2TFLS | (V3D_L2TCACTL_FLM_CLEAN << V3D_L2TCACTL_FLM_SHIFT),
    );
    let start = super::timer::raw_counter();
    loop {
        if dev.regs.read32(V3dBlock::Core0, V3D_CTL_L2TCACTL) & V3D_L2TCACTL_L2TFLS == 0 {
            break;
        }
        if super::timer::raw_counter().wrapping_sub(start) >= timeout {
            return Err("v3d: L2 cache clean timeout");
        }
        core::hint::spin_loop();
    }
    Ok(())
}

fn wait_core(dev: &'static PlatformV3d, mask: u32, timeout_ms: u64, poll: bool) -> Result<()> {
    let freq = super::timer::raw_counter_freq().max(1);
    let start = super::timer::raw_counter();
    let base_timeout = (freq.saturating_mul(timeout_ms) / 1000).max(1);
    let mut watchdog = ProgressWatchdog::new(
        base_timeout,
        PROGRESS_TIMEOUT_MAX_MULTIPLIER,
        control_list_progress(dev),
    );
    loop {
        if poll {
            service_irq(dev);
        }
        if FAULT_PENDING.load(Ordering::Acquire) {
            let addr = LAST_FAULT_ADDR.load(Ordering::Acquire);
            let id = LAST_FAULT_ID.load(Ordering::Acquire);
            port::println!("raspi4b: v3d fault addr={addr:#x} id={id:#x}");
            fail_active_job();
            return Err("v3d: GPU fault");
        }
        let bits = CORE_DONE.load(Ordering::Acquire);
        if bits & mask == mask {
            CORE_DONE.fetch_and(!mask, Ordering::AcqRel);
            return Ok(());
        }
        let elapsed = super::timer::raw_counter().wrapping_sub(start);
        if elapsed >= watchdog.deadline() {
            let snap = control_list_progress(dev);
            if watchdog.check(elapsed, snap) == ProgressWatchdogAction::Continue {
                core::hint::spin_loop();
                continue;
            }
            let c_int = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CTL_INT_STS);
            let h_int = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_INT_STS);
            let vio = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_MMU_VIO_ADDR);
            port::println!(
                "raspi4b: v3d timeout want={mask:#x} done={bits:#x} ct0=[{:#x},{:#x},{:#x},{:#x}] ct1=[{:#x},{:#x},{:#x},{:#x}] int=[{c_int:#x},{h_int:#x}] vio={vio:#x}",
                snap.ct0cs,
                snap.ct0ca,
                snap.ct0ra,
                snap.ct0ea,
                snap.ct1cs,
                snap.ct1ca,
                snap.ct1ra,
                snap.ct1ea
            );
            TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed);
            record_diag(DIAG_TIMEOUT, JOB_STATE.load(Ordering::Acquire) as u8, mask);
            fail_active_job();
            return Err("v3d: GPU job timeout");
        }
        core::hint::spin_loop();
    }
}

fn recover_after_fault(dev: &'static PlatformV3d) -> Result<()> {
    let v3d = V3d::new(&dev.regs, &dev.dma);
    v3d.disable_irqs();
    let result = (|| -> Result<()> {
        power_up(&dev.pm, &dev.asb)?;
        v3d.init_core();
        v3d.configure_mmu()?;
        v3d.enable_irqs();
        Ok(())
    })();
    match result {
        Ok(()) => {
            CORE_DONE.store(0, Ordering::Release);
            HUB_DONE.store(0, Ordering::Release);
            FAULT_PENDING.store(false, Ordering::Release);
            ACTIVE_FENCE.store(0, Ordering::Release);
            FENCE_KIND.store(0, Ordering::Release);
            JOB_STATE.store(JOB_IDLE, Ordering::Release);
            JOB_START_TICKS.store(0, Ordering::Release);
            clear_overflow_publish();
            let resets = RESET_COUNT.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            record_diag(DIAG_RESET, 0, resets);
            Ok(())
        }
        Err(e) => {
            FAULT_PENDING.store(true, Ordering::Release);
            WAIT_PID.store(0, Ordering::Release);
            record_diag(DIAG_RECOVER_FAIL, 0, 0);
            Err(e)
        }
    }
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

fn alloc_tracked(
    dev: &'static PlatformV3d,
    list: &mut Vec<Bo>,
    len: usize,
    align: usize,
) -> Result<Bo> {
    let bo = alloc_bo(dev, len, align)?;
    list.push(bo);
    Ok(bo)
}

fn textured_selftest(dev: &'static PlatformV3d) -> Result<()> {
    CORE_DONE.store(0, Ordering::Release);
    HUB_DONE.store(0, Ordering::Release);
    let mut allocated: Vec<Bo> = Vec::new();
    let result = (|| -> Result<()> {
        let pixel_bytes = v3d_selftest::STRIDE as usize * v3d_selftest::HEIGHT as usize;
        let output = alloc_tracked(dev, &mut allocated, pixel_bytes, 4096)?;
        let bcl = alloc_tracked(dev, &mut allocated, 4096, 64)?;
        let rcl = alloc_tracked(dev, &mut allocated, 4096, 64)?;
        let code = alloc_tracked(dev, &mut allocated, 4096, 64)?;
        let data = alloc_tracked(dev, &mut allocated, 4096, 64)?;
        let texture = alloc_tracked(dev, &mut allocated, 4096, 64)?;
        let tile_alloc = alloc_tracked(dev, &mut allocated, 256 * 1024, 64)?;
        let tile_state = alloc_tracked(dev, &mut allocated, 128 * 1024, 4096)?;
        let program = v3d_selftest::build_program(
            code.gpu_va,
            data.gpu_va,
            texture.gpu_va,
            output.gpu_va,
            v3d_selftest::STRIDE,
            tile_alloc.gpu_va,
            rcl.gpu_va,
        )?;
        if program.bcl.len() > bcl.len || program.rcl.bytes.len() > rcl.len {
            return Err("v3d: selftest program exceeds control-list BO");
        }
        dev.dma.write_buffer(code.phys, 0, &program.code)?;
        dev.dma.write_buffer(data.phys, 0, &program.data)?;
        dev.dma.write_buffer(texture.phys, 0, &program.texture)?;
        dev.dma.write_buffer(bcl.phys, 0, &program.bcl)?;
        dev.dma.write_buffer(rcl.phys, 0, &program.rcl.bytes)?;
        for bo in [code, data, texture, output, bcl, rcl, tile_alloc, tile_state] {
            dev.dma.sync_for_device(bo.phys, bo.len);
        }
        let v3d = V3d::new(&dev.regs, &dev.dma);
        let bcl_job = BclJob {
            qba: bcl.gpu_va,
            qea: bcl.gpu_va + program.bcl.len() as u32,
            dma_phys: bcl.phys,
            dma_len: bcl.len,
            qma: Some(tile_alloc.gpu_va),
            qms: tile_alloc.len as u32,
            enable_qts: true,
            qts: tile_state.gpu_va,
        };
        v3d.submit_bcl(&bcl_job)?;
        wait_core(dev, V3D_INT_FLDONE, 1000, true)?;
        let rcl_job = RclJob {
            qba: rcl.gpu_va,
            qea: rcl.gpu_va + program.rcl.rcl_end as u32,
            dma_phys: rcl.phys,
            dma_len: rcl.len,
        };
        v3d.submit_rcl(&rcl_job)?;
        wait_core(dev, V3D_INT_FRDONE, 1000, true)?;
        v3d.sync_output_for_cpu(output.phys, output.len);
        let base = crate::param::KZERO + output.phys as usize;
        // SAFETY: output is a live kernel mapping of exactly pixel_bytes bytes.
        let pixels = unsafe { core::slice::from_raw_parts(base as *const u8, pixel_bytes) };
        v3d_selftest::verify_output(pixels, v3d_selftest::STRIDE)?;
        Ok(())
    })();
    for bo in allocated {
        free_bo(dev, bo);
    }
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
        // SAFETY: single-CPU boot before IRQ unmask; clear the probe publication.
        unsafe { *DEVICE.get() = None };
        return;
    }

    if let Some(fb) = fb {
        match map_framebuffer(dev, fb) {
            Ok(()) => {}
            Err(e) => port::println!("raspi4b: v3d framebuffer map failed: {e}"),
        }
    }
    match alloc_bo(dev, 128 * 1024, 4096) {
        Ok(bo) => {
            TILE_STATE_GPU_VA.store(bo.gpu_va, Ordering::Release);
            let _ = bo;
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

    let mut selftest = clear_rcl_selftest(dev);
    if let Err(e) = selftest {
        port::println!("raspi4b: v3d selftest failed: {e}");
        record_diag(DIAG_SELFTEST_FAIL, 0, 0);
        match recover_after_fault(dev) {
            Ok(()) => {
                RECOVERIES.fetch_add(1, Ordering::Relaxed);
                port::println!(
                    "raspi4b: v3d reset recovery complete (resets={})",
                    RESET_COUNT.load(Ordering::Acquire)
                );
                selftest = clear_rcl_selftest(dev);
                if let Err(e2) = selftest {
                    port::println!("raspi4b: v3d selftest failed after recovery: {e2}");
                    record_diag(DIAG_SELFTEST_FAIL, 1, 0);
                }
            }
            Err(re) => {
                RECOVER_FAILED.fetch_add(1, Ordering::Relaxed);
                port::println!("raspi4b: v3d reset recovery failed: {re}");
                print_diag_ring();
                // SAFETY: single-CPU boot before IRQ unmask; clear the probe
                // publication so ready() is false and the native backend stays absent.
                unsafe { *DEVICE.get() = None };
                return;
            }
        }
    }
    if let Err(e) = selftest {
        // SAFETY: see above; do not publish V3D after an unrecovered selftest failure.
        unsafe { *DEVICE.get() = None };
        port::println!("raspi4b: v3d selftest unrecovered ({e}); native backend disabled");
        return;
    }
    if RESET_COUNT.load(Ordering::Acquire) != 0 {
        port::println!("raspi4b: v3d selftest ok after reset (rcl clear 256x128)");
    } else {
        port::println!("raspi4b: v3d selftest ok (rcl clear 256x128)");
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
    overflow: Vec<Bo>,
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
        Self {
            dev,
            bos: Vec::new(),
            next_slot: 1,
            next_fence: 1,
            overflow: Vec::new(),
        }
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

    fn sync_for_submit(&self, submit: &NativeV3dSubmit) -> Result<()> {
        if submit.write_list {
            for &slot in &submit.write_bos {
                let bo = self.find(slot)?;
                crate::cache::clean_invalidate_range(
                    crate::param::KZERO + bo.phys as usize,
                    bo.len as usize,
                );
            }
        } else {
            self.sync_all();
        }
        Ok(())
    }

    fn release_overflow(&mut self) {
        clear_overflow_publish();
        for bo in self.overflow.drain(..) {
            free_bo(self.dev, bo);
        }
    }

    /// Allocate the binner-overflow pool once and reuse it for every job.
    /// Allocating and mapping two 256 KiB BOs per frame was a large per-frame
    /// cost (and flushed the V3D MMU TLB twice per frame).
    fn ensure_overflow_pool(&mut self) -> Result<()> {
        if !self.overflow.is_empty() {
            return Ok(());
        }
        let first = alloc_bo(self.dev, OVERFLOW_SIZE, 64)?;
        self.dev.dma.sync_for_device(first.phys, first.len);
        let mut pool = Vec::with_capacity(OVERFLOW_POOL_BUFFERS);
        pool.push(first);
        if OVERFLOW_POOL_BUFFERS > 1 {
            match alloc_bo(self.dev, OVERFLOW_SIZE, 64) {
                Ok(second) => {
                    self.dev.dma.sync_for_device(second.phys, second.len);
                    pool.push(second);
                }
                Err(_) => {
                    record_diag(DIAG_OVERFLOW_ALLOC_FAIL, 1, OVERFLOW_SIZE as u32);
                }
            }
        }
        self.overflow = pool;
        Ok(())
    }

    fn ensure_idle_for_new_job(&mut self) -> Result<()> {
        if JOB_STATE.load(Ordering::Acquire) != JOB_IDLE
            || ACTIVE_FENCE.load(Ordering::Acquire) != 0
        {
            return Err("v3d: GPU job already active");
        }
        if FAULT_PENDING.load(Ordering::Acquire) {
            return Err("v3d: GPU fault pending");
        }
        // Keep the overflow pool allocated across jobs; only the published
        // window needs clearing while the GPU is idle.
        clear_overflow_publish();
        Ok(())
    }

    fn recover(&mut self) -> Result<()> {
        fail_active_job();
        ACTIVE_FENCE.store(0, Ordering::Release);
        FENCE_KIND.store(0, Ordering::Release);
        JOB_START_TICKS.store(0, Ordering::Release);
        clear_overflow_publish();
        let _ = super::mailbox::set_virtual_offset(0, 0);
        match recover_after_fault(self.dev) {
            Ok(()) => {
                self.release_overflow();
                RECOVERIES.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                RECOVER_FAILED.fetch_add(1, Ordering::Relaxed);
                port::println!("raspi4b: v3d reset recovery failed: {e}");
                print_diag_ring();
                Err(e)
            }
        }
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
        ATTEMPTED.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = self.ensure_idle_for_new_job() {
            FAILED.fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }
        let rcl = match self.find(submit.rcl.0) {
            Ok(bo) => bo,
            Err(e) => {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(e);
            }
        };
        if submit.rcl.1 == 0 || submit.rcl.1 as usize > rcl.len as usize {
            FAILED.fetch_add(1, Ordering::Relaxed);
            return Err("v3d: invalid RCL range");
        }
        let rcl_qea = match rcl.gpu_va.checked_add(submit.rcl.1) {
            Some(v) => v,
            None => {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err("v3d: RCL address overflow");
            }
        };
        let bcl_data = match submit.bcl {
            Some((bcl_slot, bcl_end)) => {
                let bcl = match self.find(bcl_slot) {
                    Ok(bo) => bo,
                    Err(e) => {
                        FAILED.fetch_add(1, Ordering::Relaxed);
                        return Err(e);
                    }
                };
                if bcl_end == 0 || bcl_end as usize > bcl.len as usize {
                    FAILED.fetch_add(1, Ordering::Relaxed);
                    return Err("v3d: invalid BCL range");
                }
                let tile_alloc = match self
                    .bos
                    .iter()
                    .find(|bo| bo.gpu_va == submit.tile_alloc_gpu_va)
                    .copied()
                {
                    Some(bo) => bo,
                    None => {
                        FAILED.fetch_add(1, Ordering::Relaxed);
                        return Err("v3d: unknown tile allocation pool");
                    }
                };
                if submit.tile_alloc_size == 0 || submit.tile_alloc_size > tile_alloc.len {
                    FAILED.fetch_add(1, Ordering::Relaxed);
                    return Err("v3d: invalid tile allocation size");
                }
                let qba = bcl.gpu_va;
                let qea = match qba.checked_add(bcl_end) {
                    Some(v) => v,
                    None => {
                        FAILED.fetch_add(1, Ordering::Relaxed);
                        return Err("v3d: BCL address overflow");
                    }
                };
                Some((bcl, qba, qea))
            }
            None => None,
        };
        if let Err(e) = self.sync_for_submit(submit) {
            FAILED.fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }
        if bcl_data.is_some() {
            if let Err(e) = self.ensure_overflow_pool() {
                record_diag(DIAG_OVERFLOW_ALLOC_FAIL, 0, OVERFLOW_SIZE as u32);
                if !OVERFLOW_ALLOC_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
                    port::println!("raspi4b: v3d overflow pool allocation failed: {e}");
                }
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(e);
            }
            publish_overflow_pool(&self.overflow);
        }
        let dev = self.dev;
        let v3d = V3d::new(&dev.regs, &dev.dma);
        dev.regs.write32(
            V3dBlock::Core0,
            V3D_CTL_L2TCACTL,
            V3D_L2TCACTL_L2TFLS | (V3D_L2TCACTL_FLM_FLUSH << V3D_L2TCACTL_FLM_SHIFT),
        );
        if let Some((bcl, qba, qea)) = bcl_data {
            start_job_state(JOB_BIN);
            let qts = TILE_STATE_GPU_VA.load(Ordering::Acquire);
            let job = BclJob {
                qba,
                qea,
                dma_phys: bcl.phys,
                dma_len: bcl.len as usize,
                qma: Some(submit.tile_alloc_gpu_va),
                qms: submit.tile_alloc_size,
                enable_qts: qts != 0,
                qts,
            };
            if let Err(e) = v3d.submit_bcl(&job) {
                fail_active_job();
                clear_overflow_publish();
                return Err(e);
            }
            if let Err(e) = wait_core(dev, V3D_INT_FLDONE, 2000, true) {
                fail_active_job();
                self.recover()?;
                return Err(e);
            }
            clear_overflow_publish();
            finish_bin_phase_begin_render();
        } else {
            start_job_state(JOB_RENDER);
        }
        let fence = self.launch_fence(1);
        let res = v3d.submit_rcl(&RclJob {
            qba: rcl.gpu_va,
            qea: rcl_qea,
            dma_phys: rcl.phys,
            dma_len: rcl.len as usize,
        });
        if let Err(e) = res {
            fail_active_job();
            clear_overflow_publish();
            return Err(e);
        }
        Ok(fence)
    }

    fn submit_csd(&mut self, cfgs: [u32; 7]) -> Result<u64> {
        ATTEMPTED.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = self.ensure_idle_for_new_job() {
            FAILED.fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }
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
        let dev = self.dev;
        let v3d = V3d::new(&dev.regs, &dev.dma);
        start_job_state(JOB_CSD);
        let fence = self.launch_fence(2);
        if let Err(e) = v3d.submit_csd(&job) {
            fail_active_job();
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
        let dev = self.dev;
        let freq = super::timer::raw_counter_freq().max(1);
        let start = super::timer::raw_counter();
        let base_timeout = freq.saturating_mul(2).max(1);
        let mut watchdog = ProgressWatchdog::new(
            base_timeout,
            PROGRESS_TIMEOUT_MAX_MULTIPLIER,
            control_list_progress(dev),
        );
        let mut waiter = arm_waiter();
        loop {
            service_irq(dev);
            if FENCE_DONE.load(Ordering::Acquire) >= fence {
                clear_waiter(&mut waiter);
                let cleaned = clean_caches(dev);
                ACTIVE_FENCE.store(0, Ordering::Release);
                FENCE_KIND.store(0, Ordering::Release);
                clear_overflow_publish();
                cleaned?;
                // No blanket BO invalidation: submit cleaned only the BOs the
                // CPU wrote (write_bos), and the GPU writes the scanout/tile
                // storage that the CPU does not read. CPU reads of a BO go
                // through read_bo(), which invalidates exactly the requested
                // range; explicit `sync` still cleans/invalidates a single BO.
                return Ok(());
            }
            if FAULT_PENDING.load(Ordering::Acquire) {
                clear_waiter(&mut waiter);
                let addr = LAST_FAULT_ADDR.load(Ordering::Acquire);
                let id = LAST_FAULT_ID.load(Ordering::Acquire);
                port::println!("raspi4b: v3d fence fault addr={addr:#x} id={id:#x}");
                return match self.recover() {
                    Ok(()) => Err("v3d: GPU fault"),
                    Err(e) => Err(e),
                };
            }
            let elapsed = super::timer::raw_counter().wrapping_sub(start);
            if elapsed >= watchdog.deadline() {
                let snap = control_list_progress(dev);
                if watchdog.check(elapsed, snap) == ProgressWatchdogAction::Continue {
                    park_waiter(&mut waiter);
                    continue;
                }
                clear_waiter(&mut waiter);
                let c_int = dev.regs.read32(V3dBlock::Core0, drivers::v3d::V3D_CTL_INT_STS);
                let h_int = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_HUB_INT_STS);
                let vio = dev.regs.read32(V3dBlock::Hub, drivers::v3d::V3D_MMU_VIO_ADDR);
                port::println!(
                    "raspi4b: v3d fence timeout fence={fence} ct0=[{:#x},{:#x},{:#x},{:#x}] ct1=[{:#x},{:#x},{:#x},{:#x}] int=[{c_int:#x},{h_int:#x}] vio={vio:#x}",
                    snap.ct0cs,
                    snap.ct0ca,
                    snap.ct0ra,
                    snap.ct0ea,
                    snap.ct1cs,
                    snap.ct1ca,
                    snap.ct1ra,
                    snap.ct1ea
                );
                TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed);
                record_diag(DIAG_TIMEOUT, JOB_STATE.load(Ordering::Acquire) as u8, fence as u32);
                return match self.recover() {
                    Ok(()) => Err("v3d: GPU job timeout"),
                    Err(e) => Err(e),
                };
            }
            park_waiter(&mut waiter);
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

    fn selftest(&mut self) -> Result<()> {
        if JOB_STATE.load(Ordering::Acquire) != JOB_IDLE || ACTIVE_FENCE.load(Ordering::Acquire) != 0
        {
            return Err("v3d: device busy");
        }
        if FAULT_PENDING.load(Ordering::Acquire) {
            return Err("v3d: GPU fault pending");
        }
        if !self.overflow.is_empty() {
            self.release_overflow();
        }
        if let Err(e) = textured_selftest(self.dev) {
            record_diag(DIAG_SELFTEST_FAIL, 2, 0);
            port::println!("raspi4b: v3d textured selftest failed: {e}");
            return match self.recover() {
                Ok(()) => Err(e),
                Err(re) => Err(re),
            };
        }
        Ok(())
    }

    fn stats(&mut self) -> NativeV3dStats {
        let state = JOB_STATE.load(Ordering::Acquire);
        let inflight = JOB_START_TICKS.load(Ordering::Acquire);
        let live = if state != JOB_IDLE && inflight != 0 {
            elapsed_ns_since(inflight)
        } else {
            0
        };
        let busy_ns = BUSY_NS.load(Ordering::Relaxed).saturating_add(live);
        let bin_ns = BIN_NS
            .load(Ordering::Relaxed)
            .saturating_add(if state == JOB_BIN { live } else { 0 });
        let render_ns = RENDER_NS
            .load(Ordering::Relaxed)
            .saturating_add(if state == JOB_RENDER { live } else { 0 });
        NativeV3dStats {
            attempted: ATTEMPTED.load(Ordering::Relaxed),
            completed: COMPLETED.load(Ordering::Relaxed),
            failed: FAILED.load(Ordering::Relaxed),
            busy_ns,
            bin_ns,
            render_ns,
            resets: RESET_COUNT.load(Ordering::Acquire),
            overflows: OVERFLOW_COUNT.load(Ordering::Relaxed),
            faults: FAULT_COUNT.load(Ordering::Relaxed),
            timeouts: TIMEOUT_COUNT.load(Ordering::Relaxed),
            recoveries: RECOVERIES.load(Ordering::Relaxed),
            recover_failed: RECOVER_FAILED.load(Ordering::Relaxed),
        }
    }
}
