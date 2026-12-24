//! Orange Pi 5 Pro Mali-G610 (RK3588S) platform glue for the portable Panthor
//! CSF core (`drivers::gpu::mali*`).
//!
//! Runs only with `drv-mali`.  The P0 FDT accelerator inventory locates the
//! enabled Mali GPU node; the portable RK3588 GPU power/clock/reset helper
//! (`drivers::rk3588_gpu_clk`) sequences PD_GPU, the CRU GPU clock gates and
//! optional reset lines; this module maps MMIO through the existing bounded
//! `Mmio` helper, provides bounded below-DMA-limit memory plus page-table
//! access, validates/boots the pinned CSF firmware and publishes the single
//! `MaliCsf` backend via `port::devgpu::publish_mali`.
//!
//! Fail-closed rules:
//! - Firmware is validated against the pinned size/SHA-256 before any MMIO
//!   mapping, clock/reset/power or hardware access.
//! - `init` without a provisioned firmware image logs the reason and returns
//!   without touching the FDT hardware or MMIO; SimpleFB/display state is
//!   never modified here.
//! - Every boot/probe failure drops the platform handle, which rolls back
//!   resets, GPU clocks and PD_GPU.
//! - Presentation fails closed: this platform publishes only the rendering
//!   core. No production `MaliDisplayBackend` with display release/vblank
//!   ownership is published, so `#G/mali/display` stays unbound and
//!   `init`/`init_with_firmware` never claim or publish presentation.
//!
//! Not wired here: GIC interrupt dispatch requires a `trap.rs` hook owned by
//! the integration lead; until that lands the core's polled
//! `handle_job_irq`/`handle_mmu_irq` paths are used and the FDT IRQ list is
//! validated and logged only (no GIC enable).

#![allow(dead_code)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use drivers::mali::{self, MaliDma, MaliMmio, MaliPageTables, MaliPlatform};
use drivers::mali_csf::MaliCsf;
use drivers::mali_mmu::MALI_MMU_PT_ENTRIES;
use drivers::soc::rk3588_accel::{AccelNode, inventory};
use drivers::soc::rk3588_gpu_clk as gpu_clk;
use port::Result;
use port::devgpu::publish_mali;
use port::fdt::DeviceTree;
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PhysAddr, VirtRange};
use port::smp::LockRank;

use super::drivers::{Mmio, cache_clean_invalidate_range, map_block};
use super::mem::DMA_LOW_LIMIT;
use crate::pagealloc::{allocate_contiguous_below, deallocate_contiguous};

const PAGE_SIZE: usize = 4096;
const MAX_DMA_ALLOC_PAGES: usize = 32 * 1024; // 128 MiB, matches MAX_MALI_BLOB_BYTES
const MAX_DMA_TOTAL_PAGES: usize = 128 * 1024; // 512 MiB live low-DMA ceiling
const MAX_DMA_ALLOCS: usize = 4096;
const MAX_GPU_MMIO_LEN: usize = 0x40_0000;
const POLL_LIMIT: usize = 1000;
const POLL_DELAY_US: u32 = 10;

static PROVISIONED_FIRMWARE: IrqSpinLock<Option<&'static [u8]>> =
    IrqSpinLock::new("orangepi5pro-mali-fw", LockRank::DevMid, None);
static PUBLISHED: AtomicBool = AtomicBool::new(false);

/// Explicit fail-closed reason for Mali display presentation on this platform.
pub const MALI_DISPLAY_FAIL_CLOSED_REASON: &str =
    "orangepi5pro: mali presentation disabled (fail-closed): production MaliDisplayBackend with display release ownership is not published";

/// Whether this platform publishes a production Mali display backend.
///
/// Always false: rendering-core publication never publishes a display backend,
/// so Mali presentation cannot be selected or claimed from this glue.
pub const fn mali_display_backend_published() -> bool {
    false
}

/// Fail-closed display status helper: Mali presentation is never available
/// until a production `MaliDisplayBackend` with display release ownership is
/// implemented and published.
pub fn mali_display_status() -> Result<()> {
    Err(MALI_DISPLAY_FAIL_CLOSED_REASON)
}

fn log_display_fail_closed() {
    port::println!("{MALI_DISPLAY_FAIL_CLOSED_REASON}");
}

fn opi_delay_us(us: u32) {
    crate::io::delay(us.saturating_mul(1500));
}

/// Provision the pinned CSF firmware bytes for [`init`].  Validates the
/// image (size, pinned SHA-256, header/interface structure) before storing
/// it; rejects a second provisioning call.
pub fn provision_firmware(bytes: &'static [u8]) -> Result<()> {
    mali_validate_firmware(bytes)?;
    let node = LockNode::new();
    let mut guard = PROVISIONED_FIRMWARE.lock(&node);
    if guard.is_some() {
        return Err("orangepi5pro: mali: CSF firmware already provisioned");
    }
    *guard = Some(bytes);
    Ok(())
}

/// Whether a pinned CSF firmware image has been provisioned for [`init`].
pub fn firmware_provisioned() -> bool {
    let node = LockNode::new();
    let guard = PROVISIONED_FIRMWARE.lock(&node);
    guard.is_some()
}

fn mali_validate_firmware(firmware: &[u8]) -> Result<()> {
    mali::validate_csf_firmware(firmware).map(|_| ())
}

/// Initialize and publish the Mali CSF rendering backend using an explicitly
/// supplied firmware image.  Firmware validation happens before any
/// FDT/MMIO/hardware access; failures leave SimpleFB untouched and roll back
/// GPU power/clocks.  This never publishes a display backend or claims
/// presentation; `#G/mali/display` remains fail-closed/unbound.
pub fn init_with_firmware(dt: &DeviceTree<'_>, firmware: &[u8]) -> Result<()> {
    // Validate firmware (size, pinned hash, format) before any MMIO or
    // hardware side effect.
    mali_validate_firmware(firmware)?;

    if PUBLISHED.load(Ordering::Acquire) {
        return Err("orangepi5pro: mali: already published");
    }

    let inventory = inventory(dt);
    let mut enabled_gpu = inventory.mali.iter().filter(|node| !node.is_disabled());
    let node = enabled_gpu.next().ok_or("orangepi5pro: mali: no enabled Mali GPU node in FDT")?;
    if enabled_gpu.next().is_some() {
        return Err("orangepi5pro: mali: multiple enabled Mali GPU nodes in FDT");
    }
    let resources = gpu_clk::validate_gpu_fdt(node)?;
    let irqs = validate_mali_irqs(node)?;
    let reg = *node.regs.first().ok_or("orangepi5pro: mali: GPU node has no reg")?;
    let mmio_len = usize::try_from(reg.len.unwrap_or(0))
        .map_err(|_| "orangepi5pro: mali: GPU reg length overflow")?;
    if !(PAGE_SIZE..=MAX_GPU_MMIO_LEN).contains(&mmio_len) {
        return Err("orangepi5pro: mali: GPU reg length out of range");
    }

    // Map everything before enabling clocks/power so a mapping failure cannot
    // leave the GPU partially enabled.
    let gpu_mmio = map_block("mali-gpu", reg.addr, mmio_len)?;
    let cru = map_block("cru-gpu", gpu_clk::CRU_BASE, gpu_clk::CRU_SIZE)?;
    let pmu = map_block("pmu-gpu", gpu_clk::PMU_BASE, gpu_clk::PMU_SIZE)?;
    let clocks = OpiMaliClocks { cru, pmu, resets: resources.resets };
    let platform = OpiMaliPlatform::new(clocks);
    let dma = OpiMaliDma::new();
    let mut csf = MaliCsf::new(gpu_mmio, dma, platform);

    // `boot` validates the pinned firmware again before touching the
    // platform; any later failure drops `csf`, whose platform Drop rolls back
    // resets/clocks/PD_GPU.
    csf.boot(firmware)?;
    let groups = csf.group_count();
    let streams = csf.streams_per_group();
    let iface = csf.interface_version();
    let node_path = node.path.clone();
    publish_mali(Box::new(csf))?;
    PUBLISHED.store(true, Ordering::Release);
    log_display_fail_closed();
    if let Some(rate) = resources.scmi_clock_rate_hz {
        port::println!(
            "orangepi5pro: mali: SCMI GPU clock rate {} Hz is firmware-managed (not programmed via CRU)",
            rate
        );
    }
    port::println!(
        "orangepi5pro: mali render core initialized: path={node_path} groups={groups} streams={streams} iface={iface:#x} irqs={irqs:?}"
    );
    port::println!("orangepi5pro: mali: note GPU IRQs are polled until trap.rs dispatch is wired");
    Ok(())
}

/// Attempt to bring up Mali using the provisioned firmware image.  With no
/// firmware provisioned this returns before any inventory/MMIO/hardware
/// access and preserves SimpleFB.  Presentation is always fail-closed here:
/// no display backend is published and no presentation success is claimed.
pub fn init(dt: &DeviceTree<'_>) {
    let firmware = {
        let node = LockNode::new();
        let guard = PROVISIONED_FIRMWARE.lock(&node);
        *guard
    };
    let Some(firmware) = firmware else {
        port::println!(
            "orangepi5pro: mali unavailable: {} (no firmware provisioned); preserving simplefb",
            mali::ERR_FW_MISSING
        );
        log_display_fail_closed();
        return;
    };
    if let Err(err) = init_with_firmware(dt, firmware) {
        port::println!("orangepi5pro: mali unavailable: {err}; preserving simplefb");
        log_display_fail_closed();
    }
}

fn validate_mali_irqs(node: &AccelNode) -> Result<Vec<u32>> {
    if node.raw_interrupts.is_empty() {
        return Err("orangepi5pro: mali: GPU node has no interrupts");
    }
    let Some(cells) = node.interrupt_cells else {
        return Err("orangepi5pro: mali: malformed FDT GPU interrupts");
    };
    let stride = usize::from(cells);
    if stride == 0
        || !node.raw_interrupts.len().is_multiple_of(stride)
        || node.interrupts.len().saturating_mul(stride) != node.raw_interrupts.len()
    {
        return Err("orangepi5pro: mali: malformed FDT GPU interrupts");
    }
    let mut irqs = Vec::with_capacity(node.interrupts.len());
    for spec in &node.interrupts {
        let Some(decoded) = spec.decoded else {
            return Err("orangepi5pro: mali: undecoded GPU interrupt in FDT");
        };
        irqs.push(decoded.irq);
    }
    if irqs.is_empty() {
        return Err("orangepi5pro: mali: GPU node has no interrupts");
    }
    Ok(irqs)
}

// ---------------------------------------------------------------------------
// CRU/PMU platform adapter
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct OpiMaliClocks {
    cru: Mmio,
    pmu: Mmio,
    resets: Vec<u32>,
}

impl OpiMaliClocks {
    fn controller(&self) -> gpu_clk::Rk3588GpuClk<'_, Mmio, Mmio> {
        gpu_clk::Rk3588GpuClk::new(&self.cru, &self.pmu).with_delay(
            opi_delay_us,
            POLL_LIMIT,
            POLL_DELAY_US,
        )
    }
}

struct OpiMaliPlatform {
    clocks: OpiMaliClocks,
    power_on: bool,
    clocks_on: bool,
    resets_deasserted: bool,
}

impl OpiMaliPlatform {
    fn new(clocks: OpiMaliClocks) -> Self {
        Self { clocks, power_on: false, clocks_on: false, resets_deasserted: false }
    }
}

impl MaliPlatform for OpiMaliPlatform {
    fn enable_power(&mut self) -> Result<()> {
        if self.power_on {
            return Ok(());
        }
        self.clocks.controller().power_domain_on(gpu_clk::PD_GPU)?;
        self.power_on = true;
        Ok(())
    }

    fn enable_clocks(&mut self) -> Result<()> {
        if self.clocks_on {
            return Ok(());
        }
        if !self.power_on {
            return Err("orangepi5pro: mali: clocks before power");
        }
        self.clocks.controller().enable_gpu_clocks()?;
        self.clocks_on = true;
        Ok(())
    }

    fn deassert_resets(&mut self) -> Result<()> {
        if self.resets_deasserted || self.clocks.resets.is_empty() {
            return Ok(());
        }
        if !self.clocks_on {
            return Err("orangepi5pro: mali: reset before clocks");
        }
        let controller = self.clocks.controller();
        let resets = &self.clocks.resets;
        for (index, &id) in resets.iter().enumerate() {
            if let Err(err) = controller.reset_deassert(id) {
                for &prev in &resets[..index] {
                    let _ = controller.reset_assert(prev);
                }
                return Err(err);
            }
        }
        self.resets_deasserted = true;
        Ok(())
    }

    fn assert_resets(&mut self) -> Result<()> {
        if self.clocks.resets.is_empty() {
            return Ok(());
        }
        let controller = self.clocks.controller();
        let mut first_err = None;
        for &id in &self.clocks.resets {
            if let Err(err) = controller.reset_assert(id)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        self.resets_deasserted = false;
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn disable_clocks(&mut self) -> Result<()> {
        if !self.clocks_on {
            return Ok(());
        }
        let result = self.clocks.controller().disable_gpu_clocks();
        if result.is_ok() {
            self.clocks_on = false;
        }
        result
    }

    fn disable_power(&mut self) -> Result<()> {
        if !self.power_on {
            return Ok(());
        }
        let result = self.clocks.controller().power_domain_off(gpu_clk::PD_GPU);
        if result.is_ok() {
            self.power_on = false;
        }
        result
    }

    fn wait_us(&mut self, us: u32) {
        opi_delay_us(us);
    }
}

impl Drop for OpiMaliPlatform {
    fn drop(&mut self) {
        if self.resets_deasserted {
            let _ = self.assert_resets();
        }
        if self.clocks_on {
            let _ = self.disable_clocks();
        }
        if self.power_on {
            let _ = self.disable_power();
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded DMA + page tables
// ---------------------------------------------------------------------------

struct DmaAlloc {
    phys: u64,
    pages: usize,
    mem: Mmio,
}

struct OpiMaliDma {
    allocs: Vec<DmaAlloc>,
    total_pages: usize,
}

impl OpiMaliDma {
    fn new() -> Self {
        Self { allocs: Vec::new(), total_pages: 0 }
    }

    fn locate(&self, phys: u64, len: usize) -> Result<(&DmaAlloc, usize)> {
        let len_u64 = u64::try_from(len).map_err(|_| "orangepi5pro: mali dma: length overflow")?;
        let end = phys.checked_add(len_u64).ok_or("orangepi5pro: mali dma: range overflow")?;
        for alloc in &self.allocs {
            let alloc_len = (alloc.pages as u64)
                .checked_mul(PAGE_SIZE as u64)
                .ok_or("orangepi5pro: mali dma: allocation overflow")?;
            let alloc_end = alloc
                .phys
                .checked_add(alloc_len)
                .ok_or("orangepi5pro: mali dma: allocation end overflow")?;
            if phys >= alloc.phys && end <= alloc_end {
                return Ok((alloc, (phys - alloc.phys) as usize));
            }
        }
        Err("orangepi5pro: mali dma: physical range not allocated")
    }

    fn sync_range(&self, phys: u64, len: usize) {
        if len == 0 {
            return;
        }
        let Ok((alloc, offset)) = self.locate(phys, len) else {
            return;
        };
        let va = alloc.mem.range().start() + offset;
        cache_clean_invalidate_range(va, len);
    }

    fn write_at(&mut self, phys: u64, offset: usize, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let start = phys
            .checked_add(offset as u64)
            .ok_or("orangepi5pro: mali dma: write address overflow")?;
        let (alloc, off) = self.locate(start, data.len())?;
        write_mem_bytes(&alloc.mem, off, data);
        Ok(())
    }

    fn read_at(&self, phys: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        let start = phys
            .checked_add(offset as u64)
            .ok_or("orangepi5pro: mali dma: read address overflow")?;
        let (alloc, off) = self.locate(start, out.len())?;
        read_mem_bytes(&alloc.mem, off, out);
        Ok(())
    }

    fn table_alloc(&self, table: u64, index: usize) -> Result<(&DmaAlloc, usize)> {
        if index >= MALI_MMU_PT_ENTRIES {
            return Err("orangepi5pro: mali: page-table index out of range");
        }
        if !table.is_multiple_of(PAGE_SIZE as u64) {
            return Err("orangepi5pro: mali: page table not page aligned");
        }
        let (alloc, base) = self.locate(table, PAGE_SIZE)?;
        if base != 0 {
            return Err("orangepi5pro: mali: page table not allocation base");
        }
        let offset =
            index.checked_mul(8).ok_or("orangepi5pro: mali: page-table offset overflow")?;
        Ok((alloc, offset))
    }
}

impl MaliDma for OpiMaliDma {
    fn alloc_pages(&mut self, pages: usize) -> Result<u64> {
        if pages == 0 || pages > MAX_DMA_ALLOC_PAGES {
            return Err("orangepi5pro: mali dma: allocation pages out of range");
        }
        if self.allocs.len() >= MAX_DMA_ALLOCS {
            return Err("orangepi5pro: mali dma: allocation table full");
        }
        let new_total = self
            .total_pages
            .checked_add(pages)
            .ok_or("orangepi5pro: mali dma: total page overflow")?;
        if new_total > MAX_DMA_TOTAL_PAGES {
            return Err("orangepi5pro: mali dma: live allocation ceiling exceeded");
        }
        let len = pages
            .checked_mul(PAGE_SIZE)
            .ok_or("orangepi5pro: mali dma: allocation length overflow")?;
        let (pa, frames) = allocate_contiguous_below(len, PAGE_SIZE, DMA_LOW_LIMIT)
            .ok_or("orangepi5pro: mali dma: no contiguous memory below DMA limit")?;
        let phys = pa.addr();
        let end_ok = phys.checked_add(len as u64).is_some_and(|end| end <= DMA_LOW_LIMIT);
        if frames != pages || !end_ok {
            deallocate_contiguous(pa, frames);
            return Err("orangepi5pro: mali dma: allocation outside bounded DMA window");
        }
        let va = crate::param::KZERO
            .checked_add(phys as usize)
            .ok_or("orangepi5pro: mali dma: kernel alias overflow")?;
        // allocate_contiguous_below maps every zeroed 4 KiB page at
        // KZERO+PA; Mmio then provides bounds-checked accesses to that live
        // alias without new unsafe code here.
        let mem = Mmio::new(VirtRange::with_len(va, len));
        self.allocs.push(DmaAlloc { phys, pages, mem });
        self.total_pages = new_total;
        Ok(phys)
    }

    fn free_pages(&mut self, phys: u64, pages: usize) -> Result<()> {
        if pages == 0 {
            return Err("orangepi5pro: mali dma: free with zero pages");
        }
        let Some(index) = self.allocs.iter().position(|alloc| alloc.phys == phys) else {
            return Err("orangepi5pro: mali dma: free unknown allocation");
        };
        if self.allocs[index].pages != pages {
            return Err("orangepi5pro: mali dma: free page count mismatch");
        }
        let alloc = self.allocs.remove(index);
        self.total_pages = self.total_pages.saturating_sub(alloc.pages);
        deallocate_contiguous(PhysAddr::new(alloc.phys), alloc.pages);
        Ok(())
    }

    fn write(&mut self, phys: u64, offset: usize, data: &[u8]) -> Result<()> {
        self.write_at(phys, offset, data)
    }

    fn read(&mut self, phys: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        self.read_at(phys, offset, out)
    }

    fn sync_for_device(&mut self, phys: u64, len: usize) {
        self.sync_range(phys, len);
    }

    fn sync_for_cpu(&mut self, phys: u64, len: usize) {
        self.sync_range(phys, len);
    }

    fn fence(&mut self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

impl MaliPageTables for OpiMaliDma {
    fn alloc_table(&mut self) -> Result<u64> {
        self.alloc_pages(1)
    }

    fn free_table(&mut self, phys: u64) -> Result<()> {
        self.free_pages(phys, 1)
    }

    fn read_pte(&self, table: u64, index: usize) -> Result<u64> {
        let (alloc, offset) = self.table_alloc(table, index)?;
        let mut bytes = [0u8; 8];
        read_mem_bytes(&alloc.mem, offset, &mut bytes);
        Ok(u64::from_le_bytes(bytes))
    }

    fn write_pte(&mut self, table: u64, index: usize, pte: u64) -> Result<()> {
        let (alloc, offset) = self.table_alloc(table, index)?;
        write_mem_bytes(&alloc.mem, offset, &pte.to_le_bytes());
        Ok(())
    }

    fn sync_table(&mut self, table: u64, first: usize, count: usize) {
        if count == 0 || first >= MALI_MMU_PT_ENTRIES {
            return;
        }
        let count = count.min(MALI_MMU_PT_ENTRIES - first);
        let Ok((alloc, base)) = self.locate(table, PAGE_SIZE) else {
            return;
        };
        if base != 0 {
            return;
        }
        let Some(offset) = first.checked_mul(8) else {
            return;
        };
        let Some(len) = count.checked_mul(8) else {
            return;
        };
        let va = alloc.mem.range().start().saturating_add(offset);
        cache_clean_invalidate_range(va, len);
    }

    fn fence(&mut self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

fn write_mem_bytes(mem: &Mmio, mut offset: usize, mut data: &[u8]) {
    while !data.is_empty() && !offset.is_multiple_of(4) {
        mem.write8(offset, data[0]);
        offset += 1;
        data = &data[1..];
    }
    while data.len() >= 4 {
        let word = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        mem.write32(offset, word);
        offset += 4;
        data = &data[4..];
    }
    for &byte in data {
        mem.write8(offset, byte);
        offset += 1;
    }
}

fn read_mem_bytes(mem: &Mmio, mut offset: usize, out: &mut [u8]) {
    let mut index = 0usize;
    while index < out.len() && !offset.is_multiple_of(4) {
        out[index] = mem.read8(offset);
        offset += 1;
        index += 1;
    }
    while out.len() - index >= 4 {
        let word = mem.read32(offset);
        out[index..index + 4].copy_from_slice(&word.to_le_bytes());
        offset += 4;
        index += 4;
    }
    while index < out.len() {
        out[index] = mem.read8(offset);
        offset += 1;
        index += 1;
    }
}

impl MaliMmio for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }

    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }

    fn read64(&self, off: usize) -> u64 {
        Mmio::read64(self, off)
    }

    fn write64(&self, off: usize, val: u64) {
        Mmio::write64(self, off, val)
    }
}
