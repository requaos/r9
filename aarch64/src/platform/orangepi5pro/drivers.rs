//! RK3588S MMIO, DMA and SDIO seams for the Orange Pi 5 Pro platform layer.
//!
//! `Mmio` owns a mapped `VirtRange` and implements the width-typed port
//! traits (8/16/32/64-bit volatile accesses stay here, the platform's one
//! MMIO-volatility floor).  `ContigDma` carves a physically contiguous 2 MiB
//! page-allocator block for descriptor/LPI tables; `OpiDma` is the general
//! single-page DMA allocator used by xHCI/SDHCI.

#![allow(dead_code)]

use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::ptr::{read_volatile, write_volatile};

use port::Result;
use port::mem::{PhysAddr, PhysRange, VirtRange};

use crate::deviceutil::map_device_register;
use crate::fault::map_kernel_alias;
use crate::pagealloc::{allocate_physblock, allocate_physpage, deallocate_physpage};
use crate::platform::mem::DMA_LOW_LIMIT;
use crate::vm::PageSize;

pub const PAGE_SIZE_4K: usize = 4096;
pub const BLOCK_2M: usize = 2 * 1024 * 1024;

/// A mapped MMIO register block with width-typed volatile accessors.
#[derive(Clone)]
pub struct Mmio {
    range: VirtRange,
}

impl Mmio {
    pub fn new(range: VirtRange) -> Self {
        Self { range }
    }

    pub fn range(&self) -> &VirtRange {
        &self.range
    }

    fn addr(&self, offset: usize, align: usize) -> usize {
        assert!(
            offset.is_multiple_of(align),
            "mmio access at misaligned offset {offset:#x} (align {align})"
        );
        self.range.offset_addr(offset).expect("mmio offset outside mapped block")
    }

    pub fn read8(&self, off: usize) -> u8 {
        let p = self.addr(off, 1);
        // SAFETY: p lies inside this mapped MMIO VirtRange (bounds-checked
        // by addr); the volatile read is the MMIO-volatility floor.
        unsafe { read_volatile(p as *const u8) }
    }

    pub fn read16(&self, off: usize) -> u16 {
        let p = self.addr(off, 2);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 2-byte
        // aligned; the volatile read is the MMIO-volatility floor.
        unsafe { read_volatile(p as *const u16) }
    }

    pub fn read32(&self, off: usize) -> u32 {
        let p = self.addr(off, 4);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 4-byte
        // aligned; the volatile read is the MMIO-volatility floor.
        unsafe { read_volatile(p as *const u32) }
    }

    pub fn read64(&self, off: usize) -> u64 {
        let p = self.addr(off, 8);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 8-byte
        // aligned; the volatile read is the MMIO-volatility floor.
        unsafe { read_volatile(p as *const u64) }
    }

    pub fn write8(&self, off: usize, val: u8) {
        let p = self.addr(off, 1);
        // SAFETY: p lies inside this mapped MMIO VirtRange (bounds-checked
        // by addr); the volatile write is the MMIO-volatility floor.
        unsafe { write_volatile(p as *mut u8, val) }
    }

    pub fn write16(&self, off: usize, val: u16) {
        let p = self.addr(off, 2);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 2-byte
        // aligned; the volatile write is the MMIO-volatility floor.
        unsafe { write_volatile(p as *mut u16, val) }
    }

    pub fn write32(&self, off: usize, val: u32) {
        let p = self.addr(off, 4);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 4-byte
        // aligned; the volatile write is the MMIO-volatility floor.
        unsafe { write_volatile(p as *mut u32, val) }
    }

    pub fn write64(&self, off: usize, val: u64) {
        let p = self.addr(off, 8);
        // SAFETY: p lies inside this mapped MMIO VirtRange and is 8-byte
        // aligned; the volatile write is the MMIO-volatility floor.
        unsafe { write_volatile(p as *mut u64, val) }
    }

    /// Copy a 4-byte-aligned byte slice into a mapped memory-like block.
    pub fn write_bytes(&self, off: usize, data: &[u8]) {
        let end = off.checked_add(data.len()).expect("mmio bulk write offset overflow");
        assert!(
            end <= self.range.size(),
            "mmio bulk write outside mapped block ({off:#x}..{end:#x}, size {:#x})",
            self.range.size()
        );
        let p = self.addr(off, 4);
        // SAFETY: p lies inside this mapped range, `data.len()` bytes fit by
        // the bounds check above, and `data` is a caller buffer distinct from
        // the mapped range.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len()) };
    }
}

pub fn map_block(id: &'static str, base: u64, len: usize) -> Result<Mmio> {
    let range = PhysRange::with_len(base, len);
    let virt = map_device_register(id, range, PageSize::Page4K)?;
    Ok(Mmio::new(virt))
}

/// Clean+invalidate the data-cache lines covering `[addr, addr + len)`.
/// Local because the shared aarch64 cache module is only compiled for
/// dev_exec/dev_gpu/raspi4b profiles; the OPi5Pro platform needs explicit
/// maintenance in every profile (non-coherent peripherals and ITS tables).
pub fn cache_clean_invalidate_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let ctr: u64;
    // SAFETY: EL1 can read CTR_EL0; DminLine [19:16] gives the line stride.
    unsafe {
        core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
    }
    let line = 4u64 << ((ctr >> 16) & 0x0f);
    let mut at = (addr as u64) & !(line - 1);
    let end = addr as u64 + len as u64;
    while at < end {
        // SAFETY: the caller keeps lines in [addr, addr+len) mapped; DC
        // CIVAC works by VA to the point of coherency.
        unsafe { core::arch::asm!("dc civac, {}", in(reg) at, options(nostack)) };
        at += line;
    }
    // SAFETY: DSB ISH orders the maintenance before the handoff.
    unsafe { core::arch::asm!("dsb ish", options(nostack)) };
}

// ---------------------------------------------------------------------------
// Contiguous DMA block (ITS tables / NVMe queues+data)
// ---------------------------------------------------------------------------

/// A contiguous, physically aligned DMA extent carved from one 2 MiB block
/// and mapped at a contiguous device VA range.
#[derive(Clone, Copy)]
pub struct ContigDma {
    pub base_pa: u64,
    pub base_va: usize,
    pub len: usize,
}

impl ContigDma {
    fn offset(&self, phys: u64, len: usize) -> Result<usize> {
        if phys < self.base_pa {
            return Err("contig-dma: address below block");
        }
        let off = (phys - self.base_pa) as usize;
        if off.checked_add(len).is_none_or(|end| end > self.len) {
            return Err("contig-dma: access outside mapped block");
        }
        Ok(off)
    }

    pub fn write_u64(&self, phys: u64, word: u64) -> Result<()> {
        if phys & 7 != 0 {
            return Err("contig-dma: misaligned u64 write");
        }
        let off = self.offset(phys, 8)?;
        // SAFETY: offset() checked [phys, phys+8) inside the mapped
        // contiguous DMA range; the base is 2 MiB aligned and the access is
        // 8-byte aligned, so the volatile u64 write is valid.
        unsafe { write_volatile((self.base_va + off) as *mut u64, word) };
        Ok(())
    }

    pub fn write_bytes(&self, phys: u64, data: &[u8]) -> Result<()> {
        let off = self.offset(phys, data.len())?;
        // SAFETY: offset() checked the destination range inside the mapped
        // contiguous DMA range; source and destination do not overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), (self.base_va + off) as *mut u8, data.len());
        }
        Ok(())
    }

    pub fn read_bytes(&self, phys: u64, out: &mut [u8]) -> Result<()> {
        let off = self.offset(phys, out.len())?;
        // SAFETY: offset() checked the source range inside the mapped
        // contiguous DMA range; source and destination do not overlap.
        unsafe {
            core::ptr::copy_nonoverlapping((self.base_va + off) as *const u8, out.as_mut_ptr(), out.len());
        }
        Ok(())
    }

    pub fn write_u8(&self, phys: u64, val: u8) {
        if let Ok(off) = self.offset(phys, 1) {
            // SAFETY: offset() checked the byte lies inside the mapped DMA
            // range; volatile byte write.
            unsafe { write_volatile((self.base_va + off) as *mut u8, val) };
        }
    }

    pub fn read_u8(&self, phys: u64) -> u8 {
        match self.offset(phys, 1) {
            // SAFETY: offset() checked the byte lies inside the mapped DMA
            // range; volatile byte read.
            Ok(off) => unsafe { read_volatile((self.base_va + off) as *const u8) },
            Err(_) => 0,
        }
    }

    pub fn sync_for_device(&self, phys: u64, len: usize) {
        if let Ok(off) = self.offset(phys, len) {
            cache_clean_invalidate_range(self.base_va + off, len);
        }
    }

    pub fn sync_for_cpu(&self, phys: u64, len: usize) {
        if let Ok(off) = self.offset(phys, len) {
            cache_clean_invalidate_range(self.base_va + off, len);
        }
    }
}

pub fn alloc_contig_dma(id: &'static str, len: usize) -> Result<ContigDma> {
    if len == 0 || len > BLOCK_2M || !len.is_multiple_of(PAGE_SIZE_4K) {
        return Err("contig-dma: invalid length");
    }
    let pa = allocate_physblock().map_err(|_| "contig-dma: no 2 MiB block")?;
    let physrange = PhysRange::with_pa_len(pa, len);
    let mut physalloc = crate::vm::PhysPageAllocator {};
    let mut vmt = crate::vm::VmTraitImpl {};
    crate::vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            id,
            &physrange,
            crate::vm::VaMapping::Offset(crate::param::KZERO),
            crate::vm::Entry::rw_kernel_data(),
            PageSize::Page4K,
            crate::vm::RootPageTableType::Kernel,
        )
        .map_err(|_| "contig-dma: map failed")?;
    let base_va = crate::param::KZERO + pa.addr() as usize;
    Ok(ContigDma { base_pa: pa.addr(), base_va, len })
}

// ---------------------------------------------------------------------------
// General single-page DMA allocator (xHCI / SDHCI / NVMe helper)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DmaAlloc {
    id: usize,
    phys: u64,
    va: usize,
    len: usize,
}

pub struct OpiDma {
    allocs: RefCell<Vec<DmaAlloc>>,
    next_id: Cell<usize>,
    max_attempts: usize,
}

impl Default for OpiDma {
    fn default() -> Self {
        Self::new()
    }
}

impl OpiDma {
    pub fn new() -> Self {
        Self { allocs: RefCell::new(Vec::new()), next_id: Cell::new(1), max_attempts: 64 }
    }

    fn alloc_page(&self, size: usize) -> Result<DmaAlloc> {
        if size == 0 || size > PAGE_SIZE_4K {
            return Err("opi-dma: allocation size out of range");
        }
        for _ in 0..self.max_attempts {
            let pa = allocate_physpage().map_err(|_| "opi-dma: out of DMA frames")?;
            let phys = pa.addr();
            let end = phys.checked_add(size as u64).ok_or("opi-dma: address overflow")?;
            if end > DMA_LOW_LIMIT {
                let _ = deallocate_physpage(pa);
                continue;
            }
            let va = match map_kernel_alias(pa) {
                Ok(ptr) => ptr as usize,
                Err(e) => {
                    let _ = deallocate_physpage(pa);
                    return Err(e);
                }
            };
            let id = self.next_id.get();
            self.next_id.set(id + 1);
            return Ok(DmaAlloc { id, phys, va, len: size });
        }
        Err("opi-dma: no low DMA frame available")
    }

    fn alloc_store(&self, size: usize) -> Result<DmaAlloc> {
        let alloc = self.alloc_page(size)?;
        self.allocs.borrow_mut().push(alloc);
        Ok(alloc)
    }

    fn find_id(&self, id: usize) -> Result<DmaAlloc> {
        self.allocs.borrow().iter().find(|a| a.id == id).copied().ok_or("opi-dma: unknown buffer id")
    }

    fn find_range(&self, phys: u64, len: usize) -> Result<DmaAlloc> {
        let end = phys.checked_add(len as u64).ok_or("opi-dma: range overflow")?;
        self.allocs
            .borrow()
            .iter()
            .find(|a| phys >= a.phys && end <= a.phys + PAGE_SIZE_4K as u64)
            .copied()
            .ok_or("opi-dma: physical range not allocated")
    }

    fn with_va(&self, phys: u64, len: usize) -> Result<(usize, usize)> {
        let alloc = self.find_range(phys, len)?;
        let offset = (phys - alloc.phys) as usize;
        if offset + len > PAGE_SIZE_4K {
            return Err("opi-dma: range exceeds page");
        }
        Ok((alloc.va + offset, offset))
    }

    fn copy_in(&self, va: usize, data: &[u8]) {
        // SAFETY: va names the live KZERO alias of an allocated DMA page,
        // with data.len() checked to fit by the caller.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), va as *mut u8, data.len()) };
    }

    fn copy_out(&self, va: usize, out: &mut [u8]) {
        // SAFETY: va names the live KZERO alias of an allocated DMA page.
        unsafe { core::ptr::copy_nonoverlapping(va as *const u8, out.as_mut_ptr(), out.len()) };
    }

    fn sync_phys(&self, phys: u64, len: usize) {
        if let Ok((va, _)) = self.with_va(phys, len) {
            cache_clean_invalidate_range(va, len);
        }
    }

    fn free_phys(&self, phys: u64) {
        let mut allocs = self.allocs.borrow_mut();
        if let Some(pos) = allocs.iter().position(|a| a.phys == phys) {
            allocs.remove(pos);
            let _ = deallocate_physpage(PhysAddr::new(phys));
        }
    }

    fn write_bytes_at(&self, id: usize, offset: usize, data: &[u8]) -> Result<()> {
        let alloc = self.find_id(id)?;
        if offset + data.len() > PAGE_SIZE_4K {
            return Err("opi-dma: write out of range");
        }
        self.copy_in(alloc.va + offset, data);
        Ok(())
    }

    fn read_bytes_at(&self, id: usize, offset: usize, out: &mut [u8]) -> Result<()> {
        let alloc = self.find_id(id)?;
        if offset + out.len() > PAGE_SIZE_4K {
            return Err("opi-dma: read out of range");
        }
        self.copy_out(alloc.va + offset, out);
        Ok(())
    }
}

#[cfg(any(test, feature = "drv-xhci"))]
impl drivers::xhci::XhciDma for OpiDma {
    fn alloc(&mut self, size: usize, _align: usize) -> Result<drivers::xhci::DmaBuf> {
        let alloc = self.alloc_store(size.max(1))?;
        Ok(drivers::xhci::DmaBuf { phys: alloc.phys, id: alloc.id, len: size })
    }

    fn write32(&mut self, id: usize, offset: usize, val: u32) {
        let _ = self.write_bytes_at(id, offset, &val.to_le_bytes());
    }

    fn read32(&self, id: usize, offset: usize) -> u32 {
        let mut bytes = [0u8; 4];
        let _ = self.read_bytes_at(id, offset, &mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn write64(&mut self, id: usize, offset: usize, val: u64) {
        let _ = self.write_bytes_at(id, offset, &val.to_le_bytes());
    }

    fn read64(&self, id: usize, offset: usize) -> u64 {
        let mut bytes = [0u8; 8];
        let _ = self.read_bytes_at(id, offset, &mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn write_bytes(&mut self, id: usize, offset: usize, data: &[u8]) {
        let _ = self.write_bytes_at(id, offset, data);
    }

    fn read_bytes(&self, id: usize, offset: usize, out: &mut [u8]) {
        let _ = self.read_bytes_at(id, offset, out);
    }

    fn phys(&self, id: usize) -> u64 {
        self.find_id(id).map_or(0, |a| a.phys)
    }

    fn sync_for_device(&mut self, phys: u64, len: usize) {
        self.sync_phys(phys, len);
    }

    fn sync_for_cpu(&mut self, phys: u64, len: usize) {
        self.sync_phys(phys, len);
    }
}

#[cfg(any(test, feature = "drv-usb-hid"))]
impl drivers::ohci::OhciDma for OpiDma {
    fn alloc(&mut self, size: usize) -> Result<usize> {
        Ok(self.alloc_store(size.max(1))?.id)
    }
    fn phys(&self, buf: usize) -> u64 {
        self.find_id(buf).map_or(0, |a| a.phys)
    }
    fn write32(&mut self, buf: usize, off: usize, val: u32) {
        let _ = self.write_bytes_at(buf, off, &val.to_le_bytes());
    }
    fn read32(&self, buf: usize, off: usize) -> u32 {
        let mut bytes = [0u8; 4];
        let _ = self.read_bytes_at(buf, off, &mut bytes);
        u32::from_le_bytes(bytes)
    }
    fn write_bytes(&mut self, buf: usize, off: usize, data: &[u8]) {
        let _ = self.write_bytes_at(buf, off, data);
    }
    fn read_bytes(&self, buf: usize, off: usize, out: &mut [u8]) {
        let _ = self.read_bytes_at(buf, off, out);
    }
    fn sync_for_device(&mut self, buf: usize, off: usize, len: usize) {
        if let Ok(alloc) = self.find_id(buf) {
            self.sync_phys(alloc.phys + off as u64, len);
        }
    }
    fn sync_for_cpu(&mut self, buf: usize, off: usize, len: usize) {
        if let Ok(alloc) = self.find_id(buf) {
            self.sync_phys(alloc.phys + off as u64, len);
        }
    }
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl drivers::sdhci::SdhciDma for OpiDma {
    fn prepare_dma(&self, buf: &[u8], _dir: drivers::sdhci::DmaDirection) -> Result<u64> {
        let alloc = self.alloc_store(buf.len().max(1))?;
        Ok(alloc.phys)
    }

    fn sync_for_device(
        &self,
        buf: &mut [u8],
        dma_addr: u64,
        dir: drivers::sdhci::DmaDirection,
    ) {
        let Ok(alloc) = self.find_range(dma_addr, buf.len()) else {
            return;
        };
        if matches!(dir, drivers::sdhci::DmaDirection::ToCard) {
            self.copy_in(alloc.va, buf);
        }
        cache_clean_invalidate_range(alloc.va, buf.len());
    }

    fn sync_for_cpu(
        &self,
        buf: &mut [u8],
        dma_addr: u64,
        dir: drivers::sdhci::DmaDirection,
    ) {
        let Ok(alloc) = self.find_range(dma_addr, buf.len()) else {
            return;
        };
        cache_clean_invalidate_range(alloc.va, buf.len());
        if matches!(dir, drivers::sdhci::DmaDirection::FromCard) {
            self.copy_out(alloc.va, buf);
        }
    }
}

// ---------------------------------------------------------------------------
// Port trait implementations over Mmio
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-rk3588-soc"))]
impl drivers::rk3588_soc::Mmio32 for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
impl drivers::rk3588_display_clk::RegMmio for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(feature = "drv-mali")]
impl drivers::rk3588_gpu_clk::RegMmio for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
impl drivers::rk3588_aux::Mmio32 for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-dwmac4"))]
impl drivers::dwmac4::DwmacRegs for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-uart16550"))]
impl drivers::uart16550::UartIo for Mmio {
    fn read_reg(&self, reg_index: usize) -> u32 {
        Mmio::read32(self, reg_index << 2)
    }
    fn write_reg(&self, reg_index: usize, val: u32) {
        Mmio::write32(self, reg_index << 2, val)
    }
}

#[cfg(any(test, feature = "drv-dwc-pcie"))]
impl drivers::dwc_pcie::DwcDbi for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-dwc-pcie"))]
impl drivers::dwc_pcie::DwcAtu for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-dwc-pcie"))]
impl drivers::dwc_pcie::DwcCfgWindow for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-nvme"))]
impl drivers::nvme::NvmeRegs for Mmio {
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

#[cfg(any(test, feature = "drv-gicv3-its"))]
impl drivers::gicv3_its::ItsRegs for Mmio {
    fn read32(&self, offset: usize) -> u32 {
        Mmio::read32(self, offset)
    }
    fn write32(&self, offset: usize, value: u32) {
        Mmio::write32(self, offset, value)
    }
    fn read64(&self, offset: usize) -> u64 {
        Mmio::read64(self, offset)
    }
    fn write64(&self, offset: usize, value: u64) {
        Mmio::write64(self, offset, value)
    }
}

#[cfg(any(test, feature = "drv-dw-mshc"))]
impl drivers::dw_mshc::DwMshcRegs for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl drivers::sdhci::SdhciRegs for Mmio {
    fn read8(&self, off: usize) -> u8 {
        Mmio::read8(self, off)
    }
    fn write8(&self, off: usize, val: u8) {
        Mmio::write8(self, off, val)
    }
    fn read16(&self, off: usize) -> u16 {
        Mmio::read16(self, off)
    }
    fn write16(&self, off: usize, val: u16) {
        Mmio::write16(self, off, val)
    }
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-usb-hid"))]
impl drivers::ohci::OhciRegs for Mmio {
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
}

#[cfg(any(test, feature = "drv-xhci"))]
impl drivers::xhci::XhciRegs for Mmio {
    fn read8(&self, off: usize) -> u8 {
        Mmio::read8(self, off)
    }
    fn read16(&self, off: usize) -> u16 {
        Mmio::read16(self, off)
    }
    fn read32(&self, off: usize) -> u32 {
        Mmio::read32(self, off)
    }
    fn read64(&self, off: usize) -> u64 {
        Mmio::read64(self, off)
    }
    fn write32(&self, off: usize, val: u32) {
        Mmio::write32(self, off, val)
    }
    fn write64(&self, off: usize, val: u64) {
        Mmio::write64(self, off, val)
    }
}

// ---------------------------------------------------------------------------
// DW-MSHC SDIO bus adapter for the AP6256 (brcmfmac)
// ---------------------------------------------------------------------------

/// Dummy IDMAC seam for the PIO SDIO path (never used by cmd52/cmd53 PIO).
#[cfg(any(test, feature = "drv-dw-mshc"))]
pub struct NoDwDma;

#[cfg(any(test, feature = "drv-dw-mshc"))]
impl drivers::dw_mshc::DwMshcDma for NoDwDma {
    fn read_desc(&self, _phys: u64) -> drivers::dw_mshc::IdmacDesc {
        drivers::dw_mshc::IdmacDesc::default()
    }
    fn write_desc(&mut self, _phys: u64, _desc: drivers::dw_mshc::IdmacDesc) {}
    fn sync_for_device(&self, _phys: u64, _len: usize) {}
    fn sync_for_cpu(&self, _phys: u64, _len: usize) {}
}

/// SDIO bus adapter over the RK3588 `dw-mshc` SDIO controller (PIO path).
#[cfg(any(test, feature = "drv-dw-mshc"))]
pub struct WifiSdioBus {
    host: drivers::dw_mshc::DwMshc<Mmio, NoDwDma>,
}

#[cfg(any(test, feature = "drv-dw-mshc"))]
impl WifiSdioBus {
    pub fn new(regs: Mmio) -> Self {
        Self { host: drivers::dw_mshc::DwMshc::new(regs, NoDwDma) }
    }

    pub fn host(&self) -> &drivers::dw_mshc::DwMshc<Mmio, NoDwDma> {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut drivers::dw_mshc::DwMshc<Mmio, NoDwDma> {
        &mut self.host
    }
}

#[cfg(any(test, all(feature = "drv-dw-mshc", feature = "drv-brcmfmac")))]
impl drivers::brcmfmac::SdioBus for WifiSdioBus {
    fn cmd52_read(&mut self, func: u8, addr: u32) -> Result<u8> {
        let resp = self.host.sdio_cmd52(false, func, false, addr, 0)?;
        Ok(drivers::dw_mshc::sdio_r5_data(resp))
    }

    fn cmd52_write(&mut self, func: u8, addr: u32, val: u8) -> Result<()> {
        let _ = self.host.sdio_cmd52(true, func, false, addr, val)?;
        if func == drivers::brcmfmac::SDIO_FUNC0
            && addr == drivers::brcmfmac::CCCR_BUS_IF_CTRL
            && val & drivers::brcmfmac::BUS_IF_CTRL_4BIT != 0
        {
            self.host.set_bus_width(drivers::dw_mshc::BusWidth::Bit4);
        }
        Ok(())
    }

    fn cmd53_read(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        buf: &mut [u8],
    ) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        if block_mode {
            if !buf.len().is_multiple_of(512) {
                return Err("wifi-sdio: block read length not 512-aligned");
            }
            let mut done = 0usize;
            while done < buf.len() {
                let req = drivers::dw_mshc::SdioCmd53 {
                    write: false,
                    func,
                    block_mode: true,
                    incr_addr: incr,
                    addr: addr + (done / 512) as u32,
                    count: 1,
                    block_size: 512,
                };
                self.host.sdio_cmd53_pio(req, &mut buf[done..done + 512])?;
                done += 512;
            }
            return Ok(());
        }
        let mut done = 0usize;
        while done < buf.len() {
            let n = (buf.len() - done).min(512);
            let chunk_addr = if incr { addr.wrapping_add(done as u32) } else { addr };
            let req = drivers::dw_mshc::SdioCmd53 {
                write: false,
                func,
                block_mode: false,
                incr_addr: false,
                addr: chunk_addr,
                count: n as u16,
                block_size: n as u32,
            };
            self.host.sdio_cmd53_pio(req, &mut buf[done..done + n])?;
            done += n;
        }
        Ok(())
    }

    fn cmd53_write(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        data: &[u8],
    ) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let mut scratch = [0u8; 512];
        if block_mode {
            if !data.len().is_multiple_of(512) {
                return Err("wifi-sdio: block write length not 512-aligned");
            }
            let mut done = 0usize;
            while done < data.len() {
                scratch.copy_from_slice(&data[done..done + 512]);
                let req = drivers::dw_mshc::SdioCmd53 {
                    write: true,
                    func,
                    block_mode: true,
                    incr_addr: incr,
                    addr: addr + (done / 512) as u32,
                    count: 1,
                    block_size: 512,
                };
                self.host.sdio_cmd53_pio(req, &mut scratch)?;
                done += 512;
            }
            return Ok(());
        }
        let mut done = 0usize;
        while done < data.len() {
            let n = (data.len() - done).min(512);
            scratch[..n].copy_from_slice(&data[done..done + n]);
            let chunk_addr = if incr { addr.wrapping_add(done as u32) } else { addr };
            let req = drivers::dw_mshc::SdioCmd53 {
                write: true,
                func,
                block_mode: false,
                incr_addr: false,
                addr: chunk_addr,
                count: n as u16,
                block_size: n as u32,
            };
            self.host.sdio_cmd53_pio(req, &mut scratch[..n])?;
            done += n;
        }
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        crate::io::delay(us.saturating_mul(1500));
    }
}
