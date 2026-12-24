//! Orange Pi 5 Pro compute-only NPU platform glue (Rocket, RK3588S).
//!
//! Runs only with the `drv-rknn` feature: uses the P0 FDT accelerator
//! inventory to find the three `rockchip,rk3588-rknn-core` nodes (or the
//! vendor single-node fallback inventory), maps PC/CNA/CORE MMIO through the
//! existing `Mmio` helper, allocates bounded contiguous DMA, constructs the
//! portable `drivers::npu::rocket::RocketNpu`, publishes it once through
//! `port::devnpu::publish_npu` and arms the per-core GIC SPIs.  It never
//! touches display, Mali or SimpleFB state; any failure logs and leaves no
//! NPU bound.

#![allow(dead_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use drivers::npu::rocket::{
    RK3588_MAX_NPU_CORES, ROCKET_PAGE_SIZE, RocketBlock, RocketConfig, RocketDma, RocketInventory,
    RocketIommu, RocketNpu, RocketPlatform, RocketRegs,
};
use port::Result;
use port::devnpu::{NpuBackend, NpuInfo, NpuJobRequest, NpuStats};
use port::fdt::DeviceTree;
use port::mcslock::{Lock, LockNode, OnceStatic};

use super::drivers::{ContigDma, Mmio, alloc_contig_dma, map_block};
use super::gic;
use super::timer;

const BLOCK_IDS: [[&str; 3]; RK3588_MAX_NPU_CORES] = [
    ["rknn0-pc", "rknn0-cna", "rknn0-core"],
    ["rknn1-pc", "rknn1-cna", "rknn1-core"],
    ["rknn2-pc", "rknn2-cna", "rknn2-core"],
];

const ROCKET_DMA_BLOCK_LEN: usize = 2 * 1024 * 1024;
const ROCKET_DMA_MAX_BLOCKS: usize = 8;
const ROCKET_IOMMU_MAX_DOMAINS: u32 = 64;

struct OpiCoreMmio {
    pc: Mmio,
    cna: Mmio,
    core: Mmio,
}

struct OpiRocketRegs {
    cores: Vec<OpiCoreMmio>,
}

impl OpiRocketRegs {
    fn map(inventory: &RocketInventory) -> Result<Self> {
        let mut cores = Vec::with_capacity(inventory.cores.len());
        for (index, core) in inventory.cores.iter().enumerate() {
            let ids = BLOCK_IDS
                .get(index)
                .ok_or("orangepi5pro: npu: too many cores to map")?;
            let pc = map_block(ids[0], core.pc_base, core.pc_len)?;
            let cna = map_block(ids[1], core.cna_base, core.cna_len)?;
            let mmio_core = map_block(ids[2], core.core_base, core.core_len)?;
            cores.push(OpiCoreMmio { pc, cna, core: mmio_core });
        }
        Ok(Self { cores })
    }
}

impl RocketRegs for OpiRocketRegs {
    fn core_count(&self) -> usize {
        self.cores.len()
    }

    fn read32(&self, core: usize, block: RocketBlock, off: usize) -> u32 {
        let Some(mapped) = self.cores.get(core) else {
            return 0;
        };
        match block {
            RocketBlock::Pc => mapped.pc.read32(off),
            RocketBlock::Cna => mapped.cna.read32(off),
            RocketBlock::Core => mapped.core.read32(off),
        }
    }

    fn write32(&self, core: usize, block: RocketBlock, off: usize, val: u32) {
        let Some(mapped) = self.cores.get(core) else {
            return;
        };
        match block {
            RocketBlock::Pc => mapped.pc.write32(off, val),
            RocketBlock::Cna => mapped.cna.write32(off, val),
            RocketBlock::Core => mapped.core.write32(off, val),
        }
    }
}

struct CorePowerState {
    power_on: bool,
    clocks_on: bool,
    reset_asserted: bool,
    clock_refs: usize,
    reset_refs: usize,
    power_refs: usize,
    iommu_refs: usize,
}

/// RK3588S NPU power/clock/reset sequencing adapter.
///
/// The P5 kernel/driver workstream owns this sequencing abstraction, not the
/// board CRU/PMU/SCMI clock controller driver.  It validates that the FDT
/// inventory resolved the aclk/hclk/npu/pclk clocks, srst_a/srst_h resets,
/// power domain and IOMMU for every core, and tracks the power -> clocks ->
/// reset ordering used by the Rocket core.  Register programming for the CRU
/// gates/resets and PMU power domains remains hardware-bring-up work.
struct OpiRocketPlatform {
    cores: Vec<CorePowerState>,
}

impl OpiRocketPlatform {
    fn from_inventory(inventory: &RocketInventory) -> Result<Self> {
        let mut cores = Vec::with_capacity(inventory.cores.len());
        for core in &inventory.cores {
            if core.irq.is_none() {
                return Err("orangepi5pro: npu: core missing IRQ");
            }
            if core.clocks.is_empty() || core.clock_names.len() < core.clocks.len() {
                return Err("orangepi5pro: npu: core missing clock references");
            }
            if core.resets.is_empty() {
                return Err("orangepi5pro: npu: core missing reset references");
            }
            if core.power_domains.is_empty() {
                return Err("orangepi5pro: npu: core missing power domain");
            }
            if core.iommus.is_empty() {
                return Err("orangepi5pro: npu: core missing IOMMU");
            }
            cores.push(CorePowerState {
                power_on: false,
                clocks_on: false,
                reset_asserted: false,
                clock_refs: core.clocks.len(),
                reset_refs: core.resets.len(),
                power_refs: core.power_domains.len(),
                iommu_refs: core.iommus.len(),
            });
        }
        Ok(Self { cores })
    }

    fn core_mut(&mut self, core: usize) -> Result<&mut CorePowerState> {
        self.cores.get_mut(core).ok_or("orangepi5pro: npu: bad core index")
    }
}

impl RocketPlatform for OpiRocketPlatform {
    fn enable_power(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        if state.power_on {
            return Err("orangepi5pro: npu: power already enabled");
        }
        if state.power_refs == 0 {
            return Err("orangepi5pro: npu: no power domain");
        }
        state.power_on = true;
        Ok(())
    }

    fn disable_power(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        state.power_on = false;
        Ok(())
    }

    fn enable_clocks(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        if !state.power_on {
            return Err("orangepi5pro: npu: clocks before power");
        }
        if state.clock_refs == 0 {
            return Err("orangepi5pro: npu: no clocks");
        }
        state.clocks_on = true;
        Ok(())
    }

    fn disable_clocks(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        state.clocks_on = false;
        Ok(())
    }

    fn assert_reset(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        if !state.clocks_on {
            return Err("orangepi5pro: npu: reset before clocks");
        }
        if state.reset_refs == 0 {
            return Err("orangepi5pro: npu: no resets");
        }
        state.reset_asserted = true;
        Ok(())
    }

    fn deassert_reset(&mut self, core: usize) -> Result<()> {
        let state = self.core_mut(core)?;
        if !state.reset_asserted {
            return Err("orangepi5pro: npu: deassert without assert");
        }
        state.reset_asserted = false;
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        if us == 0 {
            return;
        }
        let hz = timer::raw_counter_freq();
        if hz == 0 {
            crate::io::delay(us);
            return;
        }
        let delta = (u128::from(hz) * u128::from(us) / 1_000_000) as u64;
        let start = timer::raw_counter();
        while timer::raw_counter().wrapping_sub(start) < delta {
            core::hint::spin_loop();
        }
    }

    fn now_ms(&mut self) -> u64 {
        let hz = timer::raw_counter_freq();
        if hz == 0 {
            timer::ticks()
        } else {
            (u128::from(timer::raw_counter()) * 1000 / u128::from(hz)) as u64
        }
    }
}

struct DmaBlock {
    dma: ContigDma,
    regions: Vec<DmaRegion>,
}

struct DmaRegion {
    start: usize,
    len: usize,
    free: bool,
}

struct OpiRocketDma {
    blocks: Vec<DmaBlock>,
}

impl OpiRocketDma {
    fn new() -> Self {
        Self { blocks: Vec::new() }
    }

    fn locate(&mut self, addr: u64, len: usize) -> Result<(&mut DmaBlock, usize)> {
        let end = addr.checked_add(len as u64).ok_or("orangepi5pro: npu dma: range overflow")?;
        for block in self.blocks.iter_mut() {
            let base = block.dma.base_pa;
            let block_end = base + block.dma.len as u64;
            if addr >= base && end <= block_end {
                return Ok((block, (addr - base) as usize));
            }
        }
        Err("orangepi5pro: npu dma: address outside blocks")
    }
}

impl RocketDma for OpiRocketDma {
    fn alloc(&mut self, len: usize, align: usize) -> Result<u64> {
        if len == 0 || len % ROCKET_PAGE_SIZE != 0 {
            return Err("orangepi5pro: npu dma: allocation not page aligned");
        }
        if align > ROCKET_PAGE_SIZE {
            return Err("orangepi5pro: npu dma: alignment above page unsupported");
        }
        if len > ROCKET_DMA_BLOCK_LEN {
            return Err("orangepi5pro: npu dma: allocation exceeds 2 MiB block");
        }
        for block in self.blocks.iter_mut() {
            for index in 0..block.regions.len() {
                let region = &block.regions[index];
                if !region.free || region.len < len {
                    continue;
                }
                let start = region.start;
                if region.len == len {
                    block.regions[index].free = false;
                } else {
                    block.regions[index].start = start + len;
                    block.regions[index].len -= len;
                    block.regions.push(DmaRegion { start, len, free: false });
                }
                return Ok(block.dma.base_pa + start as u64);
            }
        }
        if self.blocks.len() >= ROCKET_DMA_MAX_BLOCKS {
            return Err("orangepi5pro: npu dma: block pool exhausted");
        }
        let dma = alloc_contig_dma("rknn-dma", ROCKET_DMA_BLOCK_LEN)?;
        if dma.base_pa.checked_add(dma.len as u64).is_none_or(|end| end > 0x1_0000_0000) {
            return Err("orangepi5pro: npu dma: block outside 32-bit Rocket range");
        }
        let base = dma.base_pa;
        self.blocks.push(DmaBlock {
            dma,
            regions: alloc::vec![
                DmaRegion { start: 0, len, free: false },
                DmaRegion { start: len, len: ROCKET_DMA_BLOCK_LEN - len, free: true },
            ],
        });
        Ok(base)
    }

    fn free(&mut self, addr: u64, len: usize) {
        let Ok((block, offset)) = self.locate(addr, len) else {
            return;
        };
        for region in block.regions.iter_mut() {
            if region.start == offset && region.len == len && !region.free {
                region.free = true;
                break;
            }
        }
        block.regions.sort_by_key(|region| region.start);
        let mut merged: Vec<DmaRegion> = Vec::with_capacity(block.regions.len());
        for region in block.regions.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.free
                && region.free
                && last.start + last.len == region.start
            {
                last.len += region.len;
                continue;
            }
            merged.push(region);
        }
        block.regions = merged;
    }

    fn write(&mut self, addr: u64, offset: usize, data: &[u8]) -> Result<()> {
        let start = addr.checked_add(offset as u64).ok_or("orangepi5pro: npu dma: overflow")?;
        if data.is_empty() {
            return Ok(());
        }
        let (block, _) = self.locate(start, data.len())?;
        block.dma.write_bytes(start, data)
    }

    fn read(&mut self, addr: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        let start = addr.checked_add(offset as u64).ok_or("orangepi5pro: npu dma: overflow")?;
        if out.is_empty() {
            return Ok(());
        }
        let (block, _) = self.locate(start, out.len())?;
        block.dma.read_bytes(start, out)
    }

    fn zero(&mut self, addr: u64, len: usize) -> Result<()> {
        let (block, _) = self.locate(addr, len)?;
        let zeros = [0u8; 256];
        let mut done = 0usize;
        while done < len {
            let chunk = (len - done).min(zeros.len());
            block.dma.write_bytes(addr + done as u64, &zeros[..chunk])?;
            done += chunk;
        }
        Ok(())
    }

    fn sync_for_device(&mut self, addr: u64, len: usize) {
        if let Ok((block, _)) = self.locate(addr, len) {
            block.dma.sync_for_device(addr, len);
        }
    }

    fn sync_for_cpu(&mut self, addr: u64, len: usize) {
        if let Ok((block, _)) = self.locate(addr, len) {
            block.dma.sync_for_cpu(addr, len);
        }
    }
}

struct IommuDomain {
    mappings: Vec<(u64, usize)>,
}

/// Per-context IOMMU ownership table.
///
/// The portable Rocket core only sees opaque per-domain IOVAs (never raw GPU
/// addresses through `#G/npu`).  RK3588 DTE/PTE page-table programming and
/// the Rockchip IOMMU clock/reset path are hardware bring-up work; until they
/// land this adapter maps identity IOVAs below the 32-bit PC fetch limit and
/// still enforces domain isolation, attachment and bounded mapping counts.
struct OpiRocketIommu {
    domains: BTreeMap<u32, IommuDomain>,
    next_domain: u32,
    attached: Vec<Option<u32>>,
}

impl OpiRocketIommu {
    fn new(cores: usize) -> Self {
        Self { domains: BTreeMap::new(), next_domain: 1, attached: alloc::vec![None; cores] }
    }
}

impl RocketIommu for OpiRocketIommu {
    fn create_domain(&mut self) -> Result<u32> {
        if self.domains.len() >= ROCKET_IOMMU_MAX_DOMAINS as usize {
            return Err("orangepi5pro: npu: too many IOMMU domains");
        }
        let domain = self.next_domain;
        self.next_domain = self
            .next_domain
            .checked_add(1)
            .ok_or("orangepi5pro: npu: IOMMU domain id exhausted")?;
        self.domains.insert(domain, IommuDomain { mappings: Vec::new() });
        Ok(domain)
    }

    fn destroy_domain(&mut self, domain: u32) -> Result<()> {
        let entry = self.domains.get(&domain).ok_or("orangepi5pro: npu: unknown IOMMU domain")?;
        if !entry.mappings.is_empty() {
            return Err("orangepi5pro: npu: IOMMU domain still mapped");
        }
        self.domains.remove(&domain);
        Ok(())
    }

    fn map(&mut self, domain: u32, pa: u64, len: usize, _writable: bool) -> Result<u64> {
        if len == 0 || len % ROCKET_PAGE_SIZE != 0 || pa % ROCKET_PAGE_SIZE as u64 != 0 {
            return Err("orangepi5pro: npu: unaligned IOMMU mapping");
        }
        let end = pa.checked_add(len as u64).ok_or("orangepi5pro: npu: IOMMU overflow")?;
        if end > 0x1_0000_0000 {
            return Err("orangepi5pro: npu: mapping outside 32-bit Rocket range");
        }
        let entry =
            self.domains.get_mut(&domain).ok_or("orangepi5pro: npu: unknown IOMMU domain")?;
        if entry.mappings.iter().any(|&(start, size)| pa < start + size as u64 && start < end) {
            return Err("orangepi5pro: npu: overlapping IOMMU mapping");
        }
        if entry.mappings.len() >= 128 {
            return Err("orangepi5pro: npu: too many IOMMU mappings");
        }
        entry.mappings.push((pa, len));
        Ok(pa)
    }

    fn unmap(&mut self, domain: u32, iova: u64, len: usize) -> Result<()> {
        let entry =
            self.domains.get_mut(&domain).ok_or("orangepi5pro: npu: unknown IOMMU domain")?;
        let Some(index) = entry.mappings.iter().position(|&(start, size)| start == iova && size == len)
        else {
            return Err("orangepi5pro: npu: unmap unknown mapping");
        };
        entry.mappings.remove(index);
        Ok(())
    }

    fn attach(&mut self, core: usize, domain: u32) -> Result<()> {
        if !self.domains.contains_key(&domain) {
            return Err("orangepi5pro: npu: attach unknown IOMMU domain");
        }
        let slot = self.attached.get_mut(core).ok_or("orangepi5pro: npu: bad core")?;
        if slot.is_some() {
            return Err("orangepi5pro: npu: core already attached");
        }
        *slot = Some(domain);
        Ok(())
    }

    fn detach(&mut self, core: usize) -> Result<()> {
        let slot = self.attached.get_mut(core).ok_or("orangepi5pro: npu: bad core")?;
        if slot.take().is_none() {
            return Err("orangepi5pro: npu: core not attached");
        }
        Ok(())
    }
}

type OpiRocketNpu = RocketNpu<OpiRocketRegs, OpiRocketDma, OpiRocketIommu, OpiRocketPlatform>;

struct SharedNpu {
    device: Lock<OpiRocketNpu>,
    pending_irqs: AtomicU32,
    irqs: [(u32, u8); RK3588_MAX_NPU_CORES],
    irq_count: usize,
}

impl SharedNpu {
    fn matches(&self, intid: u32) -> bool {
        self.irqs[..self.irq_count].iter().any(|&(entry, _)| entry == intid)
    }

    fn note_irq(&self, intid: u32) {
        for &(entry, core) in &self.irqs[..self.irq_count] {
            if entry == intid {
                self.pending_irqs.fetch_or(1u32 << core, Ordering::AcqRel);
            }
        }
    }

    fn service(&self, device: &mut OpiRocketNpu) {
        let pending = self.pending_irqs.swap(0, Ordering::AcqRel);
        for core in 0..RK3588_MAX_NPU_CORES {
            if pending & (1u32 << core) != 0 {
                let _ = device.handle_irq(core);
            }
        }
        let _ = device.poll();
    }
}

static NPU: OnceStatic<SharedNpu> = OnceStatic::new();

struct PublishedNpu {
    shared: &'static SharedNpu,
}

impl PublishedNpu {
    fn with<R>(&mut self, f: impl FnOnce(&mut OpiRocketNpu) -> Result<R>) -> Result<R> {
        let node = LockNode::new();
        let mut guard = self.shared.device.lock(&node);
        let result = f(&mut guard);
        self.shared.service(&mut guard);
        result
    }
}

impl NpuBackend for PublishedNpu {
    fn info(&mut self) -> Result<NpuInfo> {
        self.with(|device| device.info())
    }

    fn stats(&mut self) -> NpuStats {
        let node = LockNode::new();
        let mut guard = self.shared.device.lock(&node);
        let stats = guard.stats();
        self.shared.service(&mut guard);
        stats
    }

    fn create_model(&mut self, ctx_id: u32, model_id: u32, size: u64) -> Result<()> {
        self.with(|device| device.create_model(ctx_id, model_id, size))
    }

    fn load_model(&mut self, ctx_id: u32, model_id: u32, data: &[u8]) -> Result<()> {
        self.with(|device| device.load_model(ctx_id, model_id, data))
    }

    fn unload_model(&mut self, ctx_id: u32, model_id: u32) -> Result<()> {
        self.with(|device| device.unload_model(ctx_id, model_id))
    }

    fn alloc_tensor(&mut self, ctx_id: u32, tensor_id: u32, bytes: u64) -> Result<()> {
        self.with(|device| device.alloc_tensor(ctx_id, tensor_id, bytes))
    }

    fn free_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.with(|device| device.free_tensor(ctx_id, tensor_id))
    }

    fn write_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        self.with(|device| device.write_tensor(ctx_id, tensor_id, offset, data))
    }

    fn read_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        self.with(|device| device.read_tensor(ctx_id, tensor_id, offset, out))
    }

    fn map_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.with(|device| device.map_tensor(ctx_id, tensor_id))
    }

    fn unmap_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.with(|device| device.unmap_tensor(ctx_id, tensor_id))
    }

    fn submit(&mut self, ctx_id: u32, job: &NpuJobRequest) -> Result<u64> {
        self.with(|device| device.submit(ctx_id, job))
    }

    fn fence_completed(&mut self, ctx_id: u32, fence: u64) -> Result<bool> {
        self.with(|device| device.fence_completed(ctx_id, fence))
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> Result<()> {
        self.with(|device| device.wait_fence(ctx_id, fence))
    }

    fn drain_context(&mut self, ctx_id: u32) -> Result<()> {
        self.with(|device| device.drain_context(ctx_id))
    }
}

pub fn is_irq(intid: u32) -> bool {
    NPU.get().is_some_and(|shared| shared.matches(intid))
}

pub fn irq(intid: u32) {
    let Some(shared) = NPU.get() else {
        return;
    };
    if !shared.matches(intid) {
        return;
    }
    shared.note_irq(intid);
    let node = LockNode::new();
    if let Some(mut guard) = shared.device.try_lock(&node) {
        shared.service(&mut guard);
    }
}

pub fn tick() {
    let Some(shared) = NPU.get() else {
        return;
    };
    let node = LockNode::new();
    if let Some(mut guard) = shared.device.try_lock(&node) {
        shared.service(&mut guard);
    }
}

pub fn init(dt: &DeviceTree) {
    if NPU.get().is_some() {
        port::println!("orangepi5pro: npu: already initialized");
        return;
    }
    let accel = drivers::soc::rk3588_accel::inventory(dt);
    let inventory = match RocketInventory::from_accel(&accel) {
        Ok(inventory) => inventory,
        Err(err) => {
            port::println!("orangepi5pro: npu: {err}");
            return;
        }
    };
    let regs = match OpiRocketRegs::map(&inventory) {
        Ok(regs) => regs,
        Err(err) => {
            port::println!("orangepi5pro: npu: MMIO map failed: {err}");
            return;
        }
    };
    let platform = match OpiRocketPlatform::from_inventory(&inventory) {
        Ok(platform) => platform,
        Err(err) => {
            port::println!("orangepi5pro: npu: {err}");
            return;
        }
    };
    let iommu = OpiRocketIommu::new(inventory.cores.len());
    let dma = OpiRocketDma::new();
    let device = match RocketNpu::new(regs, dma, iommu, platform, RocketConfig::default()) {
        Ok(device) => device,
        Err(err) => {
            port::println!("orangepi5pro: npu: Rocket init failed: {err}");
            return;
        }
    };
    let live = device.live_core_count();
    let version = device.core_version(0).unwrap_or(0);
    let mut irqs = [(0u32, 0u8); RK3588_MAX_NPU_CORES];
    let mut irq_count = 0usize;
    for (core, desc) in inventory.cores.iter().enumerate() {
        if let Some(intid) = desc.irq {
            if irq_count < RK3588_MAX_NPU_CORES {
                irqs[irq_count] = (intid, core as u8);
                irq_count += 1;
            }
        }
    }
    if irq_count == 0 {
        port::println!("orangepi5pro: npu: no usable IRQ in inventory");
        return;
    }
    let shared: &'static SharedNpu = Box::leak(Box::new(SharedNpu {
        device: Lock::new("orangepi5pro-npu", device),
        pending_irqs: AtomicU32::new(0),
        irqs,
        irq_count,
    }));
    if let Err(err) = port::devnpu::publish_npu(Box::new(PublishedNpu { shared })) {
        port::println!("orangepi5pro: npu: publish failed: {err}");
        return;
    }
    NPU.publish(shared);
    for index in 0..irq_count {
        gic::enable(shared.irqs[index].0, 0xA0);
    }
    port::println!(
        "orangepi5pro: npu: rocket compute-only cores={live}/{} version={version:#x} source={:?} irqs={irq_count}",
        inventory.cores.len(),
        inventory.source
    );
}
