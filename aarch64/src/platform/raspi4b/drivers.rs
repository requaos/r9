#![allow(dead_code)]

use core::cell::{Cell, RefCell};

use alloc::vec::Vec;

use port::Result;
#[cfg(any(test, feature = "drv-bcm-genet"))]
use drivers::bcm_genet::{GenetRegs, UMAC_MDIO_CMD};
use port::mem::PhysAddr;
use port::mem::PhysRange;
#[cfg(any(test, all(feature = "drv-bcm-genet", feature = "drv-phy-bcm54213")))]
use drivers::phy_bcm54213::BcmMdio;
#[cfg(any(test, feature = "drv-sdhci"))]
use drivers::sdhci::{DmaDirection, SdhciDma, SdhciRegs};
#[cfg(any(test, feature = "drv-xhci"))]
use drivers::xhci::{DmaBuf, XhciDma, XhciRegs};

use crate::deviceutil::map_device_register;
use crate::fault::map_kernel_alias;
use crate::pagealloc::{allocate_physpage, deallocate_physpage};
use crate::platform::mem::DMA_LOW_LIMIT;
use crate::regblock::RegBlock;
use crate::vm::PageSize;

pub const PAGE_SIZE_4K: usize = 4096;

#[derive(Clone, Copy)]
pub struct RegBlockMmio<'a> {
    block: &'a RegBlock,
}

impl<'a> RegBlockMmio<'a> {
    pub const fn new(block: &'a RegBlock) -> Self {
        Self { block }
    }
}

impl RegBlockMmio<'_> {
    pub fn read64(&self, off: usize) -> u64 {
        self.block.read64(off)
    }

    pub fn write64(&self, off: usize, val: u64) {
        self.block.write64(off, val);
    }
}

#[cfg(any(test, feature = "drv-bcm2711-pcie"))]
impl drivers::bcm2711_pcie::Mmio32 for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
impl drivers::bcm2711_aux::Mmio32 for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-bcm2711-bus"))]
impl drivers::bcm2711_bus::Mmio32 for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-dwc2"))]
impl drivers::dwc2::Mmio32 for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-bcm2711-audio"))]
impl drivers::bcm2711_audio::Mmio32 for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-bcm-genet"))]
impl GenetRegs for RegBlockMmio<'_> {
    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

#[cfg(any(test, feature = "drv-xhci"))]
impl XhciRegs for RegBlockMmio<'_> {
    fn read8(&self, off: usize) -> u8 {
        self.block.read8(off)
    }

    fn read16(&self, off: usize) -> u16 {
        self.block.read16(off)
    }

    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn read64(&self, off: usize) -> u64 {
        RegBlockMmio::read64(self, off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }

    fn write64(&self, off: usize, val: u64) {
        RegBlockMmio::write64(self, off, val);
    }
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl SdhciRegs for RegBlockMmio<'_> {
    fn read8(&self, off: usize) -> u8 {
        self.block.read8(off)
    }

    fn write8(&self, off: usize, val: u8) {
        self.block.write8(off, val);
    }

    fn read16(&self, off: usize) -> u16 {
        self.block.read16(off)
    }

    fn write16(&self, off: usize, val: u16) {
        self.block.write16(off, val);
    }

    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

/// 32-bit-only SDHCI MMIO wrapper for BCM2835 legacy EMMC1 (`0xFE30_0000`).
/// Sub-32-bit stores corrupt adjacent halfwords on the legacy APB bus, and
/// `REG_TRANSFER_MODE` (0x0C) must be shadowed until `REG_COMMAND` (0x0E) fires.
#[cfg(any(test, feature = "drv-sdhci"))]
pub struct Emmc1Mmio32<'a> {
    block: &'a RegBlock,
    shadow_tm: core::sync::atomic::AtomicU16,
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl<'a> Emmc1Mmio32<'a> {
    pub const fn new(block: &'a RegBlock) -> Self {
        Self { block, shadow_tm: core::sync::atomic::AtomicU16::new(0) }
    }
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl SdhciRegs for Emmc1Mmio32<'_> {
    fn read8(&self, off: usize) -> u8 {
        let word = self.block.read(off & !3);
        ((word >> ((off & 3) * 8)) & 0xFF) as u8
    }

    fn write8(&self, off: usize, val: u8) {
        let aligned = off & !3;
        let shift = (off & 3) * 8;
        let cur = self.block.read(aligned);
        let next = (cur & !(0xFFu32 << shift)) | (u32::from(val) << shift);
        self.block.write(aligned, next);
    }

    fn read16(&self, off: usize) -> u16 {
        if off == drivers::sdhci::REG_TRANSFER_MODE {
            return self.shadow_tm.load(core::sync::atomic::Ordering::Relaxed);
        }
        let word = self.block.read(off & !3);
        ((word >> ((off & 3) * 8)) & 0xFFFF) as u16
    }

    fn write16(&self, off: usize, val: u16) {
        match off {
            drivers::sdhci::REG_TRANSFER_MODE => {
                self.shadow_tm.store(val, core::sync::atomic::Ordering::Relaxed);
            }
            drivers::sdhci::REG_COMMAND => {
                let tm = self.shadow_tm.swap(0, core::sync::atomic::Ordering::Relaxed);
                self.block.write(0x0C, (u32::from(val) << 16) | u32::from(tm));
            }
            drivers::sdhci::REG_NORMAL_INT_STAT => {
                self.block.write(0x30, u32::from(val));
            }
            drivers::sdhci::REG_ERROR_INT_STAT => {
                self.block.write(0x30, u32::from(val) << 16);
            }
            _ => {
                let aligned = off & !3;
                let shift = (off & 3) * 8;
                let cur = self.block.read(aligned);
                let next = (cur & !(0xFFFFu32 << shift)) | (u32::from(val) << shift);
                self.block.write(aligned, next);
            }
        }
    }

    fn read32(&self, off: usize) -> u32 {
        self.block.read(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.block.write(off, val);
    }
}

pub fn map_block(id: &'static str, base: u64, len: usize) -> Result<RegBlock> {
    let range = PhysRange::with_len(base, len);
    let virt = map_device_register(id, range, PageSize::Page4K)?;
    Ok(RegBlock::new(virt))
}

#[cfg(any(test, feature = "drv-bcm-genet"))]
pub struct GenetMdio<'a> {
    block: &'a RegBlock,
    poll_limit: usize,
    cycles_per_us: u32,
}

#[cfg(any(test, feature = "drv-bcm-genet"))]
impl<'a> GenetMdio<'a> {
    pub const fn new(block: &'a RegBlock) -> Self {
        Self { block, poll_limit: drivers::bcm_genet::POLL_LIMIT, cycles_per_us: 1500 }
    }

    pub const fn with_poll_limit(mut self, poll_limit: usize) -> Self {
        self.poll_limit = poll_limit;
        self
    }

    pub const fn with_cycles_per_us(mut self, cycles_per_us: u32) -> Self {
        self.cycles_per_us = cycles_per_us;
        self
    }

    fn wait_idle(&self) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.block.read(UMAC_MDIO_CMD) & drivers::bcm_genet::MDIO_START_BUSY == 0 {
                return Ok(());
            }
        }
        Err(drivers::bcm_genet::ERR_MDIO_TIMEOUT)
    }

    fn check(phy: u8, reg: u8) -> Result<()> {
        if phy > 0x1F || reg > 0x1F {
            return Err(drivers::bcm_genet::ERR_MDIO_RANGE);
        }
        Ok(())
    }
}

#[cfg(any(test, all(feature = "drv-bcm-genet", feature = "drv-phy-bcm54213")))]
impl BcmMdio for GenetMdio<'_> {
    fn read(&mut self, phy: u8, reg: u8) -> Result<u16> {
        Self::check(phy, reg)?;
        self.wait_idle()?;
        let cmd = drivers::bcm_genet::MDIO_READ
            | (u32::from(phy) << drivers::bcm_genet::MDIO_PMD_SHIFT)
            | (u32::from(reg) << drivers::bcm_genet::MDIO_REG_SHIFT)
            | drivers::bcm_genet::MDIO_START_BUSY;
        self.block.write(UMAC_MDIO_CMD, cmd);
        self.wait_idle()?;
        let val = self.block.read(UMAC_MDIO_CMD);
        if val & drivers::bcm_genet::MDIO_READ_FAIL != 0 {
            return Err(drivers::bcm_genet::ERR_MDIO_READ_FAIL);
        }
        Ok((val & drivers::bcm_genet::MDIO_DATA_MASK) as u16)
    }

    fn write(&mut self, phy: u8, reg: u8, val: u16) -> Result<()> {
        Self::check(phy, reg)?;
        self.wait_idle()?;
        let cmd = drivers::bcm_genet::MDIO_WRITE
            | (u32::from(phy) << drivers::bcm_genet::MDIO_PMD_SHIFT)
            | (u32::from(reg) << drivers::bcm_genet::MDIO_REG_SHIFT)
            | u32::from(val)
            | drivers::bcm_genet::MDIO_START_BUSY;
        self.block.write(UMAC_MDIO_CMD, cmd);
        self.wait_idle()
    }

    fn delay_us(&mut self, us: u32) {
        crate::io::delay(us.saturating_mul(self.cycles_per_us));
    }
}

#[cfg(any(test, all(feature = "drv-bcm-genet", feature = "drv-phy-bcm54213")))]
pub fn init_phy(regs: &RegBlock) -> Result<u32> {
    let mut mdio = GenetMdio::new(regs);
    drivers::phy_bcm54213::init_bcm54213(&mut mdio, drivers::phy_bcm54213::PHY_ADDR_BCM54213)
}

#[derive(Clone, Copy)]
struct DmaAlloc {
    id: usize,
    phys: u64,
    va: usize,
    len: usize,
}

pub struct PiDma {
    allocs: RefCell<Vec<DmaAlloc>>,
    next_id: Cell<usize>,
    max_attempts: usize,
}

impl Default for PiDma {
    fn default() -> Self {
        Self::new()
    }
}

impl PiDma {
    pub fn new() -> Self {
        Self { allocs: RefCell::new(Vec::new()), next_id: Cell::new(1), max_attempts: 64 }
    }

    pub const fn with_max_attempts(mut self, max_attempts: usize) -> Self {
        self.max_attempts = max_attempts;
        self
    }

    fn alloc_page(&self, size: usize, align: usize) -> Result<DmaAlloc> {
        if size == 0 || size > PAGE_SIZE_4K {
            return Err("pi-dma: allocation size out of range");
        }
        if align == 0 || !align.is_power_of_two() || align > PAGE_SIZE_4K {
            return Err("pi-dma: alignment out of range");
        }
        for _ in 0..self.max_attempts {
            let pa = allocate_physpage().map_err(|_| "pi-dma: out of DMA frames")?;
            let phys = pa.addr();
            let end = phys.checked_add(size as u64).ok_or("pi-dma: address overflow")?;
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
            // Flush zero_frame()'s dirty cache lines to PoC before any non-coherent
            // DMA master (VL805 PCIe xHCI, GENET) touches this page.
            crate::cache::clean_invalidate_range(va, PAGE_SIZE_4K);
            let id = self.next_id.get();
            self.next_id.set(id + 1);
            return Ok(DmaAlloc { id, phys, va, len: size });
        }
        Err("pi-dma: no low DMA frame available")
    }

    fn alloc_store(&self, size: usize, align: usize) -> Result<DmaAlloc> {
        let alloc = self.alloc_page(size, align)?;
        self.allocs.borrow_mut().push(alloc);
        Ok(alloc)
    }

    fn find_id(&self, id: usize) -> Result<DmaAlloc> {
        self.allocs.borrow().iter().find(|a| a.id == id).copied().ok_or("pi-dma: unknown buffer id")
    }

    fn find_range(&self, phys: u64, len: usize) -> Result<DmaAlloc> {
        let end = phys.checked_add(len as u64).ok_or("pi-dma: range overflow")?;
        self.allocs
            .borrow()
            .iter()
            .find(|a| phys >= a.phys && end <= a.phys + PAGE_SIZE_4K as u64)
            .copied()
            .ok_or("pi-dma: physical range not allocated")
    }

    fn with_va(&self, phys: u64, len: usize) -> Result<(usize, usize)> {
        let alloc = self.find_range(phys, len)?;
        let offset = (phys - alloc.phys) as usize;
        if offset + len > PAGE_SIZE_4K {
            return Err("pi-dma: range exceeds page");
        }
        Ok((alloc.va + offset, offset))
    }

    fn copy_in(&self, va: usize, data: &[u8]) {
        // SAFETY: va names the live kernel alias of an allocated DMA page.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), va as *mut u8, data.len()) };
    }

    fn copy_out(&self, va: usize, out: &mut [u8]) {
        // SAFETY: va names the live kernel alias of an allocated DMA page.
        unsafe { core::ptr::copy_nonoverlapping(va as *const u8, out.as_mut_ptr(), out.len()) };
    }

    fn sync_for_dev_phys(&self, phys: u64, len: usize) {
        if let Ok((va, _)) = self.with_va(phys, len) {
            crate::cache::clean_invalidate_range(va, len);
        }
    }

    fn sync_for_cpu_phys(&self, phys: u64, len: usize) {
        if let Ok((va, _)) = self.with_va(phys, len) {
            crate::cache::invalidate_range(va, len);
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
            return Err("pi-dma: write out of range");
        }
        self.copy_in(alloc.va + offset, data);
        Ok(())
    }

    fn read_bytes_at(&self, id: usize, offset: usize, out: &mut [u8]) -> Result<()> {
        let alloc = self.find_id(id)?;
        if offset + out.len() > PAGE_SIZE_4K {
            return Err("pi-dma: read out of range");
        }
        self.copy_out(alloc.va + offset, out);
        Ok(())
    }
}

#[cfg(any(test, feature = "drv-bcm-genet"))]
impl drivers::bcm_genet::GenetDma for PiDma {
    fn alloc_frame(&self, len: usize) -> Result<u64> {
        Ok(self.alloc_store(len.max(1), 4)?.phys)
    }

    fn free_frame(&self, phys: u64) {
        self.free_phys(phys);
    }

    fn read_frame(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()> {
        let (va, _) = self.with_va(phys, offset.saturating_add(dst.len()))?;
        self.copy_out(va + offset, dst);
        Ok(())
    }

    fn write_frame(&self, phys: u64, src: &[u8]) -> Result<()> {
        let (va, _) = self.with_va(phys, src.len())?;
        self.copy_in(va, src);
        Ok(())
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        self.sync_for_dev_phys(phys, len);
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.sync_for_cpu_phys(phys, len);
    }
}

#[cfg(any(test, feature = "drv-xhci"))]
impl XhciDma for PiDma {
    fn alloc(&mut self, size: usize, align: usize) -> Result<DmaBuf> {
        let alloc = self.alloc_store(size.max(1), align)?;
        Ok(DmaBuf { phys: alloc.phys, id: alloc.id, len: size })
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
        self.sync_for_dev_phys(phys, len);
    }

    fn sync_for_cpu(&mut self, phys: u64, len: usize) {
        self.sync_for_cpu_phys(phys, len);
    }
}

#[cfg(any(test, feature = "drv-sdhci"))]
impl SdhciDma for PiDma {
    fn prepare_dma(&self, buf: &[u8], _dir: DmaDirection) -> Result<u64> {
        let alloc = self.alloc_store(buf.len().max(1), 4)?;
        Ok(alloc.phys)
    }

    fn sync_for_device(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection) {
        let Ok(alloc) = self.find_range(dma_addr, buf.len()) else {
            return;
        };
        if matches!(dir, DmaDirection::ToCard) {
            self.copy_in(alloc.va, buf);
        }
        crate::cache::clean_invalidate_range(alloc.va, buf.len());
    }

    fn sync_for_cpu(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection) {
        let Ok(alloc) = self.find_range(dma_addr, buf.len()) else {
            return;
        };
        crate::cache::invalidate_range(alloc.va, buf.len());
        if matches!(dir, DmaDirection::FromCard) {
            self.copy_out(alloc.va, buf);
        }
    }
}

#[cfg(any(test, feature = "drv-bcm-genet"))]
pub fn genet<'a>(
    regs: &'a RegBlockMmio<'a>,
    dma: &'a PiDma,
) -> drivers::bcm_genet::Genet<'a, RegBlockMmio<'a>, PiDma> {
    drivers::bcm_genet::Genet::new(regs, dma)
}

#[cfg(any(test, feature = "drv-bcm2711-pcie"))]
pub fn pcie<'a>(
    regs: &'a RegBlockMmio<'a>,
) -> drivers::bcm2711_pcie::Bcm2711Pcie<'a, RegBlockMmio<'a>> {
    drivers::bcm2711_pcie::Bcm2711Pcie::new(regs)
}

#[cfg(any(test, feature = "drv-xhci"))]
pub fn xhci_caps(regs: &RegBlockMmio<'_>) -> drivers::xhci::Caps {
    drivers::xhci::Caps::probe(regs)
}

#[cfg(any(test, feature = "drv-sdhci"))]
pub fn sdhci_caps(regs: &RegBlockMmio<'_>) -> drivers::sdhci::SdhciCaps {
    drivers::sdhci::Sdhci::new(regs).capabilities()
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub fn gpio<'a>(regs: &'a RegBlockMmio<'a>) -> drivers::bcm2711_aux::Gpio<RegBlockMmio<'a>> {
    drivers::bcm2711_aux::Gpio::new(*regs)
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub fn rng200<'a>(regs: &'a RegBlockMmio<'a>) -> drivers::bcm2711_aux::Rng200<RegBlockMmio<'a>> {
    drivers::bcm2711_aux::Rng200::new(*regs)
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub fn pm_watchdog<'a>(
    regs: &'a RegBlockMmio<'a>,
) -> drivers::bcm2711_aux::PmWatchdog<RegBlockMmio<'a>> {
    drivers::bcm2711_aux::PmWatchdog::new(*regs)
}

#[cfg(any(test, feature = "drv-bcm2711-bus"))]
pub fn bsc<'a>(regs: &'a RegBlockMmio<'a>) -> drivers::bcm2711_bus::Bsc<RegBlockMmio<'a>> {
    drivers::bcm2711_bus::Bsc::new(*regs)
}

#[cfg(any(test, feature = "drv-bcm2711-bus"))]
pub fn spi<'a>(regs: &'a RegBlockMmio<'a>) -> drivers::bcm2711_bus::Spi<RegBlockMmio<'a>> {
    drivers::bcm2711_bus::Spi::new(*regs)
}

#[cfg(any(test, feature = "drv-dwc2"))]
pub fn dwc2<'a>(regs: &'a RegBlockMmio<'a>) -> drivers::dwc2::Dwc2<'a, RegBlockMmio<'a>> {
    drivers::dwc2::Dwc2::new(regs)
}

#[cfg(any(test, feature = "drv-bcm2711-audio"))]
pub fn pwm_audio<'a>(
    regs: &'a RegBlockMmio<'a>,
) -> drivers::bcm2711_audio::PwmAudio<RegBlockMmio<'a>> {
    drivers::bcm2711_audio::PwmAudio::new(*regs)
}

#[cfg(any(test, all(feature = "drv-bcm-genet", feature = "drv-phy-bcm54213")))]
pub fn disable_eee(regs: &RegBlock) -> Result<()> {
    let mut mdio = GenetMdio::new(regs);
    drivers::phy_bcm54213::disable_eee(&mut mdio, drivers::phy_bcm54213::PHY_ADDR_BCM54213)
}

/// SDIO bus adapter over the SDHCI controller (PIO path): EMMC1's
/// BCM43455 WiFi uses byte/block CMD52/CMD53 transfers.
#[cfg(any(test, all(feature = "drv-sdhci", feature = "drv-brcmfmac")))]
pub struct WifiSdioBus<'a> {
    regs: &'a Emmc1Mmio32<'a>,
    host: drivers::sdhci::Sdhci<'a, Emmc1Mmio32<'a>, drivers::sdhci::NoDma>,
}

#[cfg(any(test, all(feature = "drv-sdhci", feature = "drv-brcmfmac")))]
impl<'a> WifiSdioBus<'a> {
    pub fn new(regs: &'a Emmc1Mmio32<'a>) -> Self {
        let mut host = drivers::sdhci::Sdhci::new(regs);
        host.set_poll_limit(500_000);
        Self { regs, host }
    }

    pub fn host(&self) -> &drivers::sdhci::Sdhci<'a, Emmc1Mmio32<'a>, drivers::sdhci::NoDma> {
        &self.host
    }
}

#[cfg(any(test, all(feature = "drv-sdhci", feature = "drv-brcmfmac")))]
impl drivers::brcmfmac::SdioBus for WifiSdioBus<'_> {
    fn cmd52_read(&mut self, func: u8, addr: u32) -> Result<u8> {
        self.host.sdio_read_byte(func, addr)
    }

    fn cmd52_write(&mut self, func: u8, addr: u32, val: u8) -> Result<()> {
        // Keep BCM43455 in Default Speed (25 MHz) to match BCM2835 EMMC1's NO_HISPD_BIT bus.
        if func == drivers::brcmfmac::SDIO_FUNC0 && addr == drivers::brcmfmac::CCCR_HIGH_SPEED {
            return Ok(());
        }
        let _ = self.host.sdio_write_byte(func, addr, val)?;
        if func == drivers::brcmfmac::SDIO_FUNC0
            && addr == drivers::brcmfmac::CCCR_BUS_IF_CTRL
            && val & drivers::brcmfmac::BUS_IF_CTRL_4BIT != 0
        {
            self.host.set_bus_width(drivers::sdhci::BusWidth::Bits4)?;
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
        let fblk = if func == drivers::brcmfmac::SDIO_FUNC1 {
            usize::from(drivers::brcmfmac::SDIO_F1_BLOCK_SIZE)
        } else {
            usize::from(drivers::brcmfmac::SDIO_F2_BLOCK_SIZE)
        };
        if block_mode {
            let req = drivers::sdhci::SdioRwExtended {
                write: false,
                func,
                addr,
                block_mode: true,
                increment: incr,
                block_len: fblk,
            };
            return self.host.sdio_rw_extended(req, buf);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let rem = buf.len() - done;
            let chunk_addr = if incr { addr.wrapping_add(done as u32) } else { addr };
            if rem >= fblk {
                let blocks = (rem / fblk).min(512);
                let n = blocks * fblk;
                let req = drivers::sdhci::SdioRwExtended {
                    write: false,
                    func,
                    addr: chunk_addr,
                    block_mode: true,
                    increment: incr,
                    block_len: fblk,
                };
                self.host.sdio_rw_extended(req, &mut buf[done..done + n])?;
                done += n;
            } else {
                let req = drivers::sdhci::SdioRwExtended {
                    write: false,
                    func,
                    addr: chunk_addr,
                    block_mode: false,
                    increment: incr,
                    block_len: rem,
                };
                self.host.sdio_rw_extended(req, &mut buf[done..done + rem])?;
                done += rem;
            }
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
        let fblk = if func == drivers::brcmfmac::SDIO_FUNC1 {
            usize::from(drivers::brcmfmac::SDIO_F1_BLOCK_SIZE)
        } else {
            usize::from(drivers::brcmfmac::SDIO_F2_BLOCK_SIZE)
        };
        let mut scratch = [0u8; 4096];
        let mut done = 0usize;
        while done < data.len() {
            let rem = data.len() - done;
            let chunk_addr = if incr { addr.wrapping_add(done as u32) } else { addr };
            if block_mode || rem >= fblk {
                let max_blocks = (scratch.len() / fblk).min(512);
                let blocks = (rem / fblk).min(max_blocks);
                if blocks > 0 {
                    let n = blocks * fblk;
                    scratch[..n].copy_from_slice(&data[done..done + n]);
                    let req = drivers::sdhci::SdioRwExtended {
                        write: true,
                        func,
                        addr: chunk_addr,
                        block_mode: true,
                        increment: incr,
                        block_len: fblk,
                    };
                    self.host.sdio_rw_extended(req, &mut scratch[..n])?;
                    done += n;
                    continue;
                }
            }
            let n = rem.min(fblk);
            scratch[..n].copy_from_slice(&data[done..done + n]);
            let req = drivers::sdhci::SdioRwExtended {
                write: true,
                func,
                addr: chunk_addr,
                block_mode: false,
                increment: incr,
                block_len: n,
            };
            self.host.sdio_rw_extended(req, &mut scratch[..n])?;
            done += n;
        }
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        crate::io::delay(us.saturating_mul(1500));
    }
}
