//! QEMU virt NVMe glue: MMIO registers, low-2 GiB/LowDMA pool DMA seams
//! with Zicbom sync, and a full drivers::nvme bind + read-only LBA-0 probe.

use port::Result;
use port::fdt::DeviceTree;
use drivers::nvme::{
    ADMIN_OP_CREATE_CQ, ADMIN_OP_CREATE_SQ, ADMIN_SQ_BYTES, NvmeController, NvmeDma, NvmeRegs,
    PAGE_SIZE, SQE_SIZE,
};

use crate::cache;
use crate::dma::{self, DmaPool};
use crate::platform::virt::pci;

pub const DMA_TOTAL_PAGES: usize = 22;

pub struct VirtNvmeRegs {
    base: usize,
}

impl VirtNvmeRegs {
    pub fn new(base: usize) -> VirtNvmeRegs {
        VirtNvmeRegs { base }
    }
}

impl NvmeRegs for VirtNvmeRegs {
    fn read32(&self, off: usize) -> u32 {
        // SAFETY: base is the identity-mapped NVMe BAR0; off is a 32-bit
        // controller register offset.
        unsafe { ((self.base + off) as *const u32).read_volatile() }
    }

    fn write32(&self, off: usize, val: u32) {
        // SAFETY: as read32; volatile store to a controller register.
        unsafe { ((self.base + off) as *mut u32).write_volatile(val) }
    }

    fn read64(&self, off: usize) -> u64 {
        // SAFETY: ASQ/ACQ and CAP are 8-byte-aligned 64-bit MMIO registers
        // in the identity-mapped BAR.
        unsafe { ((self.base + off) as *const u64).read_volatile() }
    }

    fn write64(&self, off: usize, val: u64) {
        // SAFETY: as read64; volatile store to an 8-byte-aligned register.
        unsafe { ((self.base + off) as *mut u64).write_volatile(val) }
    }
}

#[derive(Clone, Copy)]
pub struct VirtDma {
    base: u64,
}

impl VirtDma {
    pub fn new(base: u64) -> VirtDma {
        VirtDma { base }
    }
}

impl NvmeDma for VirtDma {
    fn admin_sq_phys(&self) -> u64 {
        self.base
    }

    fn admin_cq_phys(&self) -> u64 {
        self.base + PAGE_SIZE as u64
    }

    fn io_sq_phys(&self) -> u64 {
        self.base + 2 * PAGE_SIZE as u64
    }

    fn io_cq_phys(&self) -> u64 {
        self.base + 3 * PAGE_SIZE as u64
    }

    fn identify_phys(&self) -> u64 {
        self.base + 4 * PAGE_SIZE as u64
    }

    fn prp_list_phys(&self) -> u64 {
        self.base + 5 * PAGE_SIZE as u64
    }

    fn data_phys(&self) -> u64 {
        self.base + 6 * PAGE_SIZE as u64
    }

    fn read_u8(&self, phys: u64, off: usize) -> u8 {
        dma::read_u8(phys + off as u64)
    }

    fn write_u8(&self, phys: u64, off: usize, val: u8) {
        dma::write_u8(phys + off as u64, val);
    }

    /// drivers::nvme writes Create CQ/SQ CDW10 as (QID<<16)|QSIZE, while
    /// NVMe 1.4/QEMU expect QID in bits 15:0 and QSIZE in bits 31:16.
    /// Swap the two half-words on those two admin SQEs so the shared
    /// controller core can bring the queues up unchanged on QEMU virt
    /// (follow-up: fix the layout in port/src/nvme.rs + its test).
    fn write_bytes(&self, phys: u64, off: usize, data: &[u8]) {
        let sq = self.admin_sq_phys();
        if off == 0
            && phys >= sq
            && phys < sq + ADMIN_SQ_BYTES as u64
            && data.len() == SQE_SIZE
        {
            let mut bytes = [0u8; SQE_SIZE];
            bytes.copy_from_slice(data);
            if bytes[0] == ADMIN_OP_CREATE_CQ || bytes[0] == ADMIN_OP_CREATE_SQ {
                bytes.swap(40, 42);
                bytes.swap(41, 43);
            }
            dma::write_bytes(phys, 0, &bytes);
            return;
        }
        dma::write_bytes(phys, off, data);
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        cache::flush_range(phys as usize, len);
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        cache::invalidate_range(phys as usize, len);
    }
}

#[derive(Clone, Debug)]
pub struct NvmeReport {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub bar_addr: u64,
    pub bar_size: u64,
    pub model: alloc::string::String,
    pub serial: alloc::string::String,
    pub firmware: alloc::string::String,
    pub nsze: u64,
    pub block_size: u32,
    pub namespace_present: bool,
    pub read_ok: bool,
    pub dma_base: u64,
    pub low_2g: bool,
}

/// Probe ECAM for an NVMe endpoint, allocate its DMA buffers from the
/// pool, bring the controller up and perform a read-only LBA-0 probe when a
/// namespace is attached. This never writes or flushes the medium.
pub fn probe_and_bind(
    dt: &DeviceTree,
    pool: &mut DmaPool,
) -> Result<Option<NvmeReport>> {
    let Some((probe, _caps)) = pci::probe_nvme(dt)? else {
        return Ok(None);
    };
    let base = pool
        .alloc_pages(DMA_TOTAL_PAGES)
        .ok_or("nvme: DMA pool has no contiguous 22-page region")?;
    let dma = VirtDma::new(base);
    let regs = VirtNvmeRegs::new(probe.bar_addr as usize);
    let mut ctrl = NvmeController::new(regs, dma)?;
    ctrl.reset_and_enable()?;
    let ci = ctrl.identify_controller()?;
    let ns = match ctrl.identify_namespace(1) {
        Ok(ns) => Some(ns),
        Err(e) if e.contains("namespace") || e.contains("LBA format") => None,
        Err(e) => return Err(e),
    };
    ctrl.set_num_queues(1, 1)?;
    ctrl.create_io_cq()?;
    ctrl.create_io_sq()?;

    let namespace_present = ns.as_ref().is_some_and(|ns| ns.nsze > 0);
    let mut read_ok = false;
    if let Some(ns) = &ns {
        let bs = ns.block_size as usize;
        if bs == 0 || bs > drivers::nvme::DATA_BUFFER_SIZE {
            return Err("nvme: unsupported block size");
        }
        if namespace_present {
            ctrl.probe_read_lba0(1)?;
            read_ok = true;
        }
    }

    Ok(Some(NvmeReport {
        bus: probe.bus,
        dev: probe.dev,
        func: probe.func,
        vendor_id: probe.vendor_id,
        device_id: probe.device_id,
        bar_addr: probe.bar_addr,
        bar_size: probe.bar_size,
        model: ci.model,
        serial: ci.serial,
        firmware: ci.firmware,
        nsze: ns.as_ref().map_or(0, |n| n.nsze),
        block_size: ns.as_ref().map_or(0, |n| n.block_size),
        namespace_present,
        read_ok,
        dma_base: base,
        low_2g: pool.low_2g(),
    }))
}
