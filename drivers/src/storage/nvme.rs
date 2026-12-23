//! Architecture-neutral NVMe 1.4+ driver core over MMIO and DMA seams.
//!
//! Both target boards are DMA non-coherent: every queue/buffer hand-off
//! syncs for the device before a doorbell and syncs for the CPU before
//! reading CQEs or device-written data.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;

pub const REG_CAP: usize = 0x00;
pub const REG_VS: usize = 0x08;
pub const REG_CC: usize = 0x14;
pub const REG_CSTS: usize = 0x1c;
pub const REG_AQA: usize = 0x24;
pub const REG_ASQ: usize = 0x28;
pub const REG_ACQ: usize = 0x30;
pub const REG_DOORBELL_BASE: usize = 0x1000;

pub const CAP_DSTRD_SHIFT: u32 = 32;
pub const CAP_CSS_NVM_BIT: u64 = 1 << 37;
pub const CAP_MPSMIN_SHIFT: u32 = 48;
pub const CAP_MPSMAX_SHIFT: u32 = 52;

pub const CC_EN: u32 = 1 << 0;
pub const CC_MPS_SHIFT: u32 = 7;
pub const CC_IOSQES: u32 = 6 << 16;
pub const CC_IOCQES: u32 = 4 << 20;
pub const CSTS_RDY: u32 = 1 << 0;
pub const CSTS_CFS: u32 = 1 << 1;

pub const PAGE_SIZE: usize = 4096;
pub const SQE_SIZE: usize = 64;
pub const CQE_SIZE: usize = 16;
pub const IDENTIFY_BYTES: usize = 4096;
pub const PRP_LIST_ENTRIES: usize = 512;
pub const PRP_LIST_BYTES: usize = PRP_LIST_ENTRIES * 8;
pub const MAX_PRP_PAGES: usize = 1 + PRP_LIST_ENTRIES;

pub const ADMIN_QUEUE_ID: u16 = 0;
pub const IO_QUEUE_ID: u16 = 1;
pub const ADMIN_QUEUE_DEPTH: u16 = 64;
pub const IO_QUEUE_DEPTH: u16 = 64;
pub const ADMIN_SQ_BYTES: usize = ADMIN_QUEUE_DEPTH as usize * SQE_SIZE;
pub const ADMIN_CQ_BYTES: usize = ADMIN_QUEUE_DEPTH as usize * CQE_SIZE;
pub const IO_SQ_BYTES: usize = IO_QUEUE_DEPTH as usize * SQE_SIZE;
pub const IO_CQ_BYTES: usize = IO_QUEUE_DEPTH as usize * CQE_SIZE;
pub const DATA_BUFFER_SIZE: usize = 16 * PAGE_SIZE;

pub const MAX_READY_POLLS: usize = 100_000;
pub const MAX_COMPLETION_POLLS: usize = 100_000;

pub const ADMIN_OP_CREATE_SQ: u8 = 0x01;
pub const ADMIN_OP_CREATE_CQ: u8 = 0x05;
pub const ADMIN_OP_IDENTIFY: u8 = 0x06;
pub const ADMIN_OP_SET_FEATURES: u8 = 0x09;
pub const NVM_OP_FLUSH: u8 = 0x00;
pub const NVM_OP_WRITE: u8 = 0x01;
pub const NVM_OP_READ: u8 = 0x02;
pub const NVM_OP_DSM: u8 = 0x09;

pub const FEATURE_NUM_QUEUES: u8 = 0x07;
pub const CNS_NAMESPACE: u32 = 0x00;
pub const CNS_CONTROLLER: u32 = 0x01;
pub const ONCS_DSM: u16 = 1 << 2;

pub const DSM_ATTR_IDR: u32 = 1 << 0;
pub const DSM_ATTR_IDW: u32 = 1 << 1;
pub const DSM_ATTR_DEALLOCATE: u32 = 1 << 2;
pub const MAX_DSM_RANGES: usize = 256;
pub const DSM_RANGE_BYTES: usize = 16;

pub const RW_FUA: u16 = 1 << 14;
pub const RW_LR: u16 = 1 << 15;

pub const MAX_NLB: u32 = 65_536;

pub const CQE_PHASE: u16 = 1;

pub trait NvmeRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
    fn read64(&self, off: usize) -> u64;
    fn write64(&self, off: usize, val: u64);
}

pub trait NvmeDma {
    fn admin_sq_phys(&self) -> u64;
    fn admin_cq_phys(&self) -> u64;
    fn io_sq_phys(&self) -> u64;
    fn io_cq_phys(&self) -> u64;
    fn identify_phys(&self) -> u64;
    fn prp_list_phys(&self) -> u64;
    fn data_phys(&self) -> u64;

    fn read_u8(&self, phys: u64, off: usize) -> u8;
    fn write_u8(&self, phys: u64, off: usize, val: u8);

    fn read_u16(&self, phys: u64, off: usize) -> u16 {
        let mut b = [0u8; 2];
        for (i, slot) in b.iter_mut().enumerate() {
            *slot = self.read_u8(phys, off + i);
        }
        u16::from_le_bytes(b)
    }

    fn write_u16(&self, phys: u64, off: usize, val: u16) {
        for (i, byte) in val.to_le_bytes().into_iter().enumerate() {
            self.write_u8(phys, off + i, byte);
        }
    }

    fn read_u32(&self, phys: u64, off: usize) -> u32 {
        let mut b = [0u8; 4];
        for (i, slot) in b.iter_mut().enumerate() {
            *slot = self.read_u8(phys, off + i);
        }
        u32::from_le_bytes(b)
    }

    fn write_u32(&self, phys: u64, off: usize, val: u32) {
        for (i, byte) in val.to_le_bytes().into_iter().enumerate() {
            self.write_u8(phys, off + i, byte);
        }
    }

    fn read_u64(&self, phys: u64, off: usize) -> u64 {
        let mut b = [0u8; 8];
        for (i, slot) in b.iter_mut().enumerate() {
            *slot = self.read_u8(phys, off + i);
        }
        u64::from_le_bytes(b)
    }

    fn write_u64(&self, phys: u64, off: usize, val: u64) {
        for (i, byte) in val.to_le_bytes().into_iter().enumerate() {
            self.write_u8(phys, off + i, byte);
        }
    }

    fn read_bytes(&self, phys: u64, off: usize, out: &mut [u8]) {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.read_u8(phys, off + i);
        }
    }

    fn write_bytes(&self, phys: u64, off: usize, data: &[u8]) {
        for (i, byte) in data.iter().copied().enumerate() {
            self.write_u8(phys, off + i, byte);
        }
    }

    fn sync_for_device(&self, phys: u64, len: usize);
    fn sync_for_cpu(&self, phys: u64, len: usize);

    /// Barriers lower through here so host mocks can log fence order;
    /// production implementations keep the default `core` fence.
    fn fence(&self, ordering: Ordering) {
        core::sync::atomic::fence(ordering);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrpPair {
    pub prp1: u64,
    pub prp2: u64,
}

pub fn build_prp<D: NvmeDma + ?Sized>(
    dma: &D,
    phys: u64,
    len: usize,
    page_size: usize,
) -> Result<PrpPair> {
    if len == 0 {
        return Err("nvme: zero-length transfer");
    }
    if page_size < 512 || !page_size.is_power_of_two() {
        return Err("nvme: invalid page size");
    }
    if !phys.is_multiple_of(page_size as u64) {
        return Err("nvme: unaligned transfer address");
    }
    let pages = len.div_ceil(page_size);
    if pages > MAX_PRP_PAGES {
        return Err("nvme: transfer exceeds PRP list capacity");
    }
    if pages == 1 {
        return Ok(PrpPair { prp1: phys, prp2: 0 });
    }
    if pages == 2 {
        return Ok(PrpPair { prp1: phys, prp2: phys + page_size as u64 });
    }
    let list = dma.prp_list_phys();
    for i in 1..pages {
        let entry = phys + (i as u64) * page_size as u64;
        dma.write_u64(list, (i - 1) * 8, entry);
    }
    dma.sync_for_device(list, PRP_LIST_BYTES);
    Ok(PrpPair { prp1: phys, prp2: list })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sqe {
    pub cdw0: u32,
    pub nsid: u32,
    pub prp1: u64,
    pub prp2: u64,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
    pub cdw13: u32,
    pub cdw14: u32,
    pub cdw15: u32,
}

impl Sqe {
    pub fn new(opcode: u8, cid: u16) -> Sqe {
        Sqe { cdw0: u32::from(opcode) | (u32::from(cid) << 16), ..Default::default() }
    }

    pub fn opcode(&self) -> u8 {
        (self.cdw0 & 0xff) as u8
    }

    pub fn flags(&self) -> u8 {
        ((self.cdw0 >> 8) & 0xff) as u8
    }

    pub fn cid(&self) -> u16 {
        ((self.cdw0 >> 16) & 0xffff) as u16
    }

    pub fn set_cid(&mut self, cid: u16) {
        self.cdw0 = (self.cdw0 & 0x0000_ffff) | (u32::from(cid) << 16);
    }

    pub fn with_flags(mut self, flags: u8) -> Sqe {
        self.cdw0 = (self.cdw0 & !0x0000_ff00) | (u32::from(flags) << 8);
        self
    }

    pub fn to_bytes(&self) -> [u8; SQE_SIZE] {
        let mut out = [0u8; SQE_SIZE];
        out[0..4].copy_from_slice(&self.cdw0.to_le_bytes());
        out[4..8].copy_from_slice(&self.nsid.to_le_bytes());
        out[24..32].copy_from_slice(&self.prp1.to_le_bytes());
        out[32..40].copy_from_slice(&self.prp2.to_le_bytes());
        out[40..44].copy_from_slice(&self.cdw10.to_le_bytes());
        out[44..48].copy_from_slice(&self.cdw11.to_le_bytes());
        out[48..52].copy_from_slice(&self.cdw12.to_le_bytes());
        out[52..56].copy_from_slice(&self.cdw13.to_le_bytes());
        out[56..60].copy_from_slice(&self.cdw14.to_le_bytes());
        out[60..64].copy_from_slice(&self.cdw15.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; SQE_SIZE]) -> Sqe {
        Sqe {
            cdw0: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            nsid: u32::from_le_bytes(bytes[4..8].try_into().expect("4")),
            prp1: u64::from_le_bytes(bytes[24..32].try_into().expect("8")),
            prp2: u64::from_le_bytes(bytes[32..40].try_into().expect("8")),
            cdw10: u32::from_le_bytes(bytes[40..44].try_into().expect("4")),
            cdw11: u32::from_le_bytes(bytes[44..48].try_into().expect("4")),
            cdw12: u32::from_le_bytes(bytes[48..52].try_into().expect("4")),
            cdw13: u32::from_le_bytes(bytes[52..56].try_into().expect("4")),
            cdw14: u32::from_le_bytes(bytes[56..60].try_into().expect("4")),
            cdw15: u32::from_le_bytes(bytes[60..64].try_into().expect("4")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cqe {
    pub result: u32,
    pub sq_head: u16,
    pub sq_id: u16,
    pub cid: u16,
    pub status: u16,
}

impl Cqe {
    pub fn phase(&self) -> bool {
        self.status & CQE_PHASE != 0
    }

    pub fn status_code(&self) -> u16 {
        self.status >> 1
    }

    pub fn status_ok(&self) -> bool {
        self.status_code() == 0
    }

    pub fn to_bytes(&self) -> [u8; CQE_SIZE] {
        let mut out = [0u8; CQE_SIZE];
        out[0..4].copy_from_slice(&self.result.to_le_bytes());
        out[8..10].copy_from_slice(&self.sq_head.to_le_bytes());
        out[10..12].copy_from_slice(&self.sq_id.to_le_bytes());
        out[12..14].copy_from_slice(&self.cid.to_le_bytes());
        out[14..16].copy_from_slice(&self.status.to_le_bytes());
        out
    }
}

pub fn status_error(status: u16) -> &'static str {
    match status {
        0x00 => "nvme: command completed successfully",
        0x01 => "nvme: invalid opcode",
        0x02 => "nvme: invalid field",
        0x03 => "nvme: command id conflict",
        0x04 => "nvme: data transfer error",
        0x05 => "nvme: command aborted due to power loss",
        0x06 => "nvme: internal error",
        0x07 => "nvme: command abort requested",
        0x08 => "nvme: command aborted due to SQ deletion",
        0x09 => "nvme: command aborted due to failed fused command",
        0x0a => "nvme: command aborted due to missing fused command",
        0x0b => "nvme: invalid namespace or format",
        0x0c => "nvme: command sequence error",
        0x0d => "nvme: invalid SGL segment descriptor",
        0x0e => "nvme: invalid number of SGL descriptors",
        0x0f => "nvme: data SGL length invalid",
        0x10 => "nvme: metadata SGL length invalid",
        0x11 => "nvme: SGL descriptor type invalid",
        0x12 => "nvme: controller list invalid",
        _ => "nvme: command failed",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RwOptions {
    pub control: u16,
    pub dsmgmt: u32,
}

pub fn build_rw_sqe(
    opcode: u8,
    cid: u16,
    nsid: u32,
    slba: u64,
    nlb: u32,
    prp: PrpPair,
    opts: RwOptions,
) -> Result<Sqe> {
    if opcode != NVM_OP_READ && opcode != NVM_OP_WRITE {
        return Err("nvme: not a read/write opcode");
    }
    if !(1..=MAX_NLB).contains(&nlb) {
        return Err("nvme: invalid NLB");
    }
    let mut sqe = Sqe::new(opcode, cid);
    sqe.nsid = nsid;
    sqe.prp1 = prp.prp1;
    sqe.prp2 = prp.prp2;
    sqe.cdw10 = slba as u32;
    sqe.cdw11 = (slba >> 32) as u32;
    sqe.cdw12 = (nlb - 1) | (u32::from(opts.control) << 16);
    sqe.cdw13 = opts.dsmgmt;
    Ok(sqe)
}

pub fn flush_sqe(cid: u16, nsid: u32) -> Sqe {
    let mut sqe = Sqe::new(NVM_OP_FLUSH, cid);
    sqe.nsid = nsid;
    sqe
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DsmRange {
    pub cattr: u32,
    pub nlb: u32,
    pub slba: u64,
}

impl DsmRange {
    pub fn to_bytes(&self) -> [u8; DSM_RANGE_BYTES] {
        let mut out = [0u8; DSM_RANGE_BYTES];
        out[0..4].copy_from_slice(&self.cattr.to_le_bytes());
        out[4..8].copy_from_slice(&self.nlb.to_le_bytes());
        out[8..16].copy_from_slice(&self.slba.to_le_bytes());
        out
    }
}

pub fn dsm_sqe(
    cid: u16,
    nsid: u32,
    nr: u16,
    attributes: u32,
    prp1: u64,
) -> Result<Sqe> {
    if nr == 0 || usize::from(nr) > MAX_DSM_RANGES {
        return Err("nvme: invalid DSM range count");
    }
    let mut sqe = Sqe::new(NVM_OP_DSM, cid);
    sqe.nsid = nsid;
    sqe.prp1 = prp1;
    sqe.cdw10 = u32::from(nr - 1);
    sqe.cdw11 = attributes;
    Ok(sqe)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifyController {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub mdts: u8,
    pub oncs: u16,
    pub dsm: bool,
}

impl IdentifyController {
    pub fn max_transfer_bytes(&self, page_size: usize) -> Option<usize> {
        if self.mdts == 0 || self.mdts >= 32 {
            return None;
        }
        Some((1usize << self.mdts).saturating_mul(page_size))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentifyNamespace {
    pub nsze: u64,
    pub flbas: u8,
    pub lbaf_index: u8,
    pub lbads: u8,
    pub block_size: u32,
    pub sectors_512: u64,
}

fn parse_ascii(bytes: &[u8]) -> String {
    let start = bytes.iter().position(|&b| b != 0 && b != b' ').unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&b| b != 0 && b != b' ')
        .map_or(start, |i| i + 1);
    let trimmed = if start < end { &bytes[start..end] } else { &[] };
    String::from_utf8_lossy(trimmed).into_owned()
}

pub struct NvmeController<R: NvmeRegs, D: NvmeDma> {
    regs: R,
    dma: D,
    doorbell_stride: usize,
    page_size: usize,
    mps: u8,
    version: u32,
    admin_sq_tail: u16,
    admin_cq_head: u16,
    admin_cq_phase: bool,
    io_sq_tail: u16,
    io_cq_head: u16,
    io_cq_phase: bool,
    next_cid: u16,
    block_size: u32,
    mdts: Option<u8>,
    controller_info: Option<IdentifyController>,
    namespace_info: Option<IdentifyNamespace>,
}

impl<R: NvmeRegs, D: NvmeDma> NvmeController<R, D> {
    pub fn new(regs: R, dma: D) -> Result<NvmeController<R, D>> {
        let cap = regs.read64(REG_CAP);
        let vs = regs.read32(REG_VS);
        let major = (vs >> 16) & 0xffff;
        let minor = (vs >> 8) & 0xff;
        if major == 0 || (major == 1 && minor < 4) {
            return Err("nvme: version below 1.4");
        }
        if cap & CAP_CSS_NVM_BIT == 0 {
            return Err("nvme: NVM command set not supported");
        }
        let mqes = u32::from((cap & 0xffff) as u16);
        if mqes + 1 < u32::from(ADMIN_QUEUE_DEPTH) || mqes + 1 < u32::from(IO_QUEUE_DEPTH) {
            return Err("nvme: queue depth exceeds CAP.MQES");
        }
        let dstrd = ((cap >> CAP_DSTRD_SHIFT) & 0xf) as usize;
        let doorbell_stride = 4usize << dstrd;
        let mpsmin = ((cap >> CAP_MPSMIN_SHIFT) & 0xf) as u8;
        let mpsmax = ((cap >> CAP_MPSMAX_SHIFT) & 0xf) as u8;
        if mpsmin > mpsmax {
            return Err("nvme: invalid MPS range");
        }
        let mps = mpsmin;
        let page_size = PAGE_SIZE << mps;
        Ok(NvmeController {
            regs,
            dma,
            doorbell_stride,
            page_size,
            mps,
            version: vs,
            admin_sq_tail: 0,
            admin_cq_head: 0,
            admin_cq_phase: true,
            io_sq_tail: 0,
            io_cq_head: 0,
            io_cq_phase: true,
            next_cid: 1,
            block_size: 512,
            mdts: None,
            controller_info: None,
            namespace_info: None,
        })
    }

    pub fn regs(&self) -> &R {
        &self.regs
    }

    pub fn dma(&self) -> &D {
        &self.dma
    }

    pub fn doorbell_stride(&self) -> usize {
        self.doorbell_stride
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    pub fn controller_info(&self) -> Option<&IdentifyController> {
        self.controller_info.as_ref()
    }

    pub fn namespace_info(&self) -> Option<&IdentifyNamespace> {
        self.namespace_info.as_ref()
    }

    fn doorbell(&self, qid: u16, is_cq: bool) -> usize {
        REG_DOORBELL_BASE
            + self.doorbell_stride * (usize::from(qid) * 2 + usize::from(is_cq))
    }

    fn alloc_cid(&mut self) -> u16 {
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(1);
        if self.next_cid == 0 {
            self.next_cid = 1;
        }
        cid
    }

    fn wait_ready(&self, ready: bool) -> Result<()> {
        for _ in 0..MAX_READY_POLLS {
            let csts = self.regs.read32(REG_CSTS);
            if ready && csts & CSTS_CFS != 0 {
                return Err("nvme: controller fatal status");
            }
            if ((csts & CSTS_RDY) != 0) == ready {
                return Ok(());
            }
        }
        Err(if ready {
            "nvme: controller did not become ready"
        } else {
            "nvme: controller did not disable"
        })
    }

    pub fn reset_and_enable(&mut self) -> Result<()> {
        let cc = self.regs.read32(REG_CC);
        self.regs.write32(REG_CC, cc & !CC_EN);
        self.wait_ready(false)?;

        let admin_sq = self.dma.admin_sq_phys();
        let admin_cq = self.dma.admin_cq_phys();
        let zeros = alloc::vec![0u8; ADMIN_SQ_BYTES];
        self.dma.write_bytes(admin_sq, 0, &zeros);
        let zeros = alloc::vec![0u8; ADMIN_CQ_BYTES];
        self.dma.write_bytes(admin_cq, 0, &zeros);
        self.dma.sync_for_device(admin_sq, ADMIN_SQ_BYTES);
        self.dma.sync_for_device(admin_cq, ADMIN_CQ_BYTES);

        let aqa = (u32::from(ADMIN_QUEUE_DEPTH - 1) << 16)
            | u32::from(ADMIN_QUEUE_DEPTH - 1);
        self.regs.write32(REG_AQA, aqa);
        self.regs.write64(REG_ASQ, admin_sq);
        self.regs.write64(REG_ACQ, admin_cq);

        let cc = CC_EN | CC_IOSQES | CC_IOCQES | (u32::from(self.mps) << CC_MPS_SHIFT);
        self.regs.write32(REG_CC, cc);
        self.wait_ready(true)?;

        self.admin_sq_tail = 0;
        self.admin_cq_head = 0;
        self.admin_cq_phase = true;
        self.io_sq_tail = 0;
        self.io_cq_head = 0;
        self.io_cq_phase = true;
        self.next_cid = 1;
        Ok(())
    }

    fn submit_admin(&mut self, mut sqe: Sqe) -> Result<Cqe> {
        let cid = self.alloc_cid();
        sqe.set_cid(cid);
        let tail = self.admin_sq_tail as usize;
        let sq_phys = self.dma.admin_sq_phys();
        let entry_phys = sq_phys + (tail * SQE_SIZE) as u64;
        self.dma.write_bytes(entry_phys, 0, &sqe.to_bytes());
        self.dma.sync_for_device(entry_phys, SQE_SIZE);
        self.dma.fence(Ordering::Release);
        let new_tail = ((tail + 1) % usize::from(ADMIN_QUEUE_DEPTH)) as u16;
        let doorbell = self.doorbell(ADMIN_QUEUE_ID, false);
        self.regs.write32(doorbell, u32::from(new_tail));
        self.admin_sq_tail = new_tail;
        self.poll_completion(true, cid)
    }

    fn submit_io(&mut self, mut sqe: Sqe) -> Result<Cqe> {
        let cid = self.alloc_cid();
        sqe.set_cid(cid);
        let tail = self.io_sq_tail as usize;
        let sq_phys = self.dma.io_sq_phys();
        let entry_phys = sq_phys + (tail * SQE_SIZE) as u64;
        self.dma.write_bytes(entry_phys, 0, &sqe.to_bytes());
        self.dma.sync_for_device(entry_phys, SQE_SIZE);
        self.dma.fence(Ordering::Release);
        let new_tail = ((tail + 1) % usize::from(IO_QUEUE_DEPTH)) as u16;
        let doorbell = self.doorbell(IO_QUEUE_ID, false);
        self.regs.write32(doorbell, u32::from(new_tail));
        self.io_sq_tail = new_tail;
        self.poll_completion(false, cid)
    }

    fn poll_completion(&mut self, admin: bool, cid: u16) -> Result<Cqe> {
        let cq_phys = if admin {
            self.dma.admin_cq_phys()
        } else {
            self.dma.io_cq_phys()
        };
        let depth = if admin { ADMIN_QUEUE_DEPTH } else { IO_QUEUE_DEPTH };
        let qid = if admin { ADMIN_QUEUE_ID } else { IO_QUEUE_ID };
        let mut head = if admin { self.admin_cq_head } else { self.io_cq_head };
        let mut phase = if admin { self.admin_cq_phase } else { self.io_cq_phase };
        for _ in 0..MAX_COMPLETION_POLLS {
            let cqe_phys = cq_phys + (head as usize * CQE_SIZE) as u64;
            self.dma.sync_for_cpu(cqe_phys, CQE_SIZE);
            let status = self.dma.read_u16(cqe_phys, 14);
            if ((status & CQE_PHASE) != 0) == phase {
                self.dma.fence(Ordering::Acquire);
                let result = self.dma.read_u32(cqe_phys, 0);
                let sq_head = self.dma.read_u16(cqe_phys, 8);
                let sq_id = self.dma.read_u16(cqe_phys, 10);
                let completed_cid = self.dma.read_u16(cqe_phys, 12);
                let cqe = Cqe { result, sq_head, sq_id, cid: completed_cid, status };
                head += 1;
                if head == depth {
                    head = 0;
                    phase = !phase;
                }
                if admin {
                    self.admin_cq_head = head;
                    self.admin_cq_phase = phase;
                } else {
                    self.io_cq_head = head;
                    self.io_cq_phase = phase;
                }
                let doorbell = self.doorbell(qid, true);
                self.regs.write32(doorbell, u32::from(head));
                let code = cqe.status_code();
                if code != 0 {
                    return Err(status_error(code));
                }
                if completed_cid != cid {
                    return Err("nvme: completion id mismatch");
                }
                return Ok(cqe);
            }
        }
        Err("nvme: completion timeout")
    }

    pub fn identify_controller(&mut self) -> Result<IdentifyController> {
        let identify = self.dma.identify_phys();
        let mut sqe = Sqe::new(ADMIN_OP_IDENTIFY, 0);
        sqe.nsid = 0;
        sqe.prp1 = identify;
        sqe.cdw10 = CNS_CONTROLLER;
        self.submit_admin(sqe)?;
        self.dma.sync_for_cpu(identify, IDENTIFY_BYTES);
        let mut buf = alloc::vec![0u8; IDENTIFY_BYTES];
        self.dma.read_bytes(identify, 0, &mut buf);
        let mdts = buf[77];
        let oncs = u16::from_le_bytes(buf[520..522].try_into().expect("2"));
        let info = IdentifyController {
            serial: parse_ascii(&buf[4..24]),
            model: parse_ascii(&buf[24..64]),
            firmware: parse_ascii(&buf[64..72]),
            mdts,
            oncs,
            dsm: oncs & ONCS_DSM != 0,
        };
        self.mdts = Some(mdts);
        self.controller_info = Some(info.clone());
        Ok(info)
    }

    pub fn identify_namespace(&mut self, nsid: u32) -> Result<IdentifyNamespace> {
        let identify = self.dma.identify_phys();
        let mut sqe = Sqe::new(ADMIN_OP_IDENTIFY, 0);
        sqe.nsid = nsid;
        sqe.prp1 = identify;
        sqe.cdw10 = CNS_NAMESPACE;
        self.submit_admin(sqe)?;
        self.dma.sync_for_cpu(identify, IDENTIFY_BYTES);
        let mut buf = alloc::vec![0u8; IDENTIFY_BYTES];
        self.dma.read_bytes(identify, 0, &mut buf);
        let nsze = u64::from_le_bytes(buf[0..8].try_into().expect("8"));
        let flbas = buf[26];
        let lbaf_index = flbas & 0x0f;
        let lbaf_off = 128 + usize::from(lbaf_index) * 4;
        let lbads = buf[lbaf_off + 2];
        if !(9..=31).contains(&lbads) {
            return Err("nvme: invalid LBA format");
        }
        let block_size = 1u32 << lbads;
        let sectors_512 = nsze.saturating_mul(u64::from(block_size / 512));
        let info = IdentifyNamespace {
            nsze,
            flbas,
            lbaf_index,
            lbads,
            block_size,
            sectors_512,
        };
        self.block_size = block_size;
        self.namespace_info = Some(info);
        Ok(info)
    }

    pub fn set_num_queues(&mut self, nsqs: u16, ncqs: u16) -> Result<u32> {
        if nsqs == 0 || ncqs == 0 {
            return Err("nvme: queue count must be at least one");
        }
        let mut sqe = Sqe::new(ADMIN_OP_SET_FEATURES, 0);
        sqe.cdw10 = u32::from(FEATURE_NUM_QUEUES);
        sqe.cdw11 = (u32::from(ncqs - 1) << 16) | u32::from(nsqs - 1);
        let cqe = self.submit_admin(sqe)?;
        Ok(cqe.result)
    }

    pub fn create_io_cq(&mut self) -> Result<()> {
        let io_cq = self.dma.io_cq_phys();
        let zeros = alloc::vec![0u8; IO_CQ_BYTES];
        self.dma.write_bytes(io_cq, 0, &zeros);
        self.dma.sync_for_device(io_cq, IO_CQ_BYTES);
        let mut sqe = Sqe::new(ADMIN_OP_CREATE_CQ, 0);
        sqe.prp1 = io_cq;
        sqe.cdw10 = (u32::from(IO_QUEUE_ID) << 16) | u32::from(IO_QUEUE_DEPTH - 1);
        sqe.cdw11 = 1;
        self.submit_admin(sqe)?;
        Ok(())
    }

    pub fn create_io_sq(&mut self) -> Result<()> {
        let io_sq = self.dma.io_sq_phys();
        let zeros = alloc::vec![0u8; IO_SQ_BYTES];
        self.dma.write_bytes(io_sq, 0, &zeros);
        self.dma.sync_for_device(io_sq, IO_SQ_BYTES);
        let mut sqe = Sqe::new(ADMIN_OP_CREATE_SQ, 0);
        sqe.prp1 = io_sq;
        sqe.cdw10 = (u32::from(IO_QUEUE_ID) << 16) | u32::from(IO_QUEUE_DEPTH - 1);
        sqe.cdw11 = 1 | (u32::from(IO_QUEUE_ID) << 16);
        self.submit_admin(sqe)?;
        Ok(())
    }

    pub fn init(&mut self) -> Result<()> {
        self.reset_and_enable()?;
        self.identify_controller()?;
        self.identify_namespace(1)?;
        self.set_num_queues(1, 1)?;
        self.create_io_cq()?;
        self.create_io_sq()?;
        Ok(())
    }

    fn transfer_bytes(&self, nlb: u32) -> Result<usize> {
        if !(1..=MAX_NLB).contains(&nlb) {
            return Err("nvme: invalid NLB");
        }
        let bytes = (nlb as usize)
            .checked_mul(self.block_size as usize)
            .ok_or("nvme: transfer length overflow")?;
        if bytes > DATA_BUFFER_SIZE {
            return Err("nvme: transfer exceeds data buffer");
        }
        if let Some(mdts) = self.mdts
            && mdts != 0
            && mdts < 32
        {
            let max = (1usize << mdts).saturating_mul(self.page_size);
            if bytes > max {
                return Err("nvme: transfer exceeds MDTS");
            }
        }
        Ok(bytes)
    }

    pub fn read(&mut self, nsid: u32, slba: u64, nlb: u32) -> Result<()> {
        let bytes = self.transfer_bytes(nlb)?;
        let data_phys = self.dma.data_phys();
        let prp = build_prp(&self.dma, data_phys, bytes, self.page_size)?;
        self.dma.sync_for_device(data_phys, bytes);
        let sqe =
            build_rw_sqe(NVM_OP_READ, 0, nsid, slba, nlb, prp, RwOptions::default())?;
        self.submit_io(sqe)?;
        self.dma.sync_for_cpu(data_phys, bytes);
        Ok(())
    }

    /// Read-only media probe: read LBA 0 of `nsid` into the DMA data buffer.
    /// This never submits WRITE, FLUSH, or DSM; bring-up probes use it so an
    /// attached disk is never modified before the installer owns it.
    pub fn probe_read_lba0(&mut self, nsid: u32) -> Result<()> {
        let bytes = self.transfer_bytes(1)?;
        let data_phys = self.dma.data_phys();
        let zeros = alloc::vec![0u8; bytes];
        self.dma.write_bytes(data_phys, 0, &zeros);
        self.read(nsid, 0, 1)
    }

    pub fn write(&mut self, nsid: u32, slba: u64, nlb: u32, data: &[u8]) -> Result<()> {
        self.write_with_control(nsid, slba, nlb, data, 0)
    }

    /// Write with explicit FUA semantics: completion means the controller
    /// persisted the data (no separate FLUSH command required).
    pub fn write_fua(&mut self, nsid: u32, slba: u64, nlb: u32, data: &[u8]) -> Result<()> {
        self.write_with_control(nsid, slba, nlb, data, RW_FUA)
    }

    fn write_with_control(
        &mut self,
        nsid: u32,
        slba: u64,
        nlb: u32,
        data: &[u8],
        control: u16,
    ) -> Result<()> {
        let bytes = self.transfer_bytes(nlb)?;
        if data.len() != bytes {
            return Err("nvme: write length does not match NLB");
        }
        let data_phys = self.dma.data_phys();
        self.dma.write_bytes(data_phys, 0, data);
        let prp = build_prp(&self.dma, data_phys, bytes, self.page_size)?;
        self.dma.sync_for_device(data_phys, bytes);
        let sqe = build_rw_sqe(
            NVM_OP_WRITE,
            0,
            nsid,
            slba,
            nlb,
            prp,
            RwOptions { control, ..RwOptions::default() },
        )?;
        self.submit_io(sqe)?;
        Ok(())
    }

    pub fn flush(&mut self, nsid: u32) -> Result<()> {
        let sqe = flush_sqe(0, nsid);
        self.submit_io(sqe)?;
        Ok(())
    }

    pub fn trim(&mut self, nsid: u32, ranges: &[DsmRange]) -> Result<()> {
        self.trim_with_attributes(nsid, ranges, DSM_ATTR_DEALLOCATE)
    }

    pub fn trim_with_attributes(
        &mut self,
        nsid: u32,
        ranges: &[DsmRange],
        attributes: u32,
    ) -> Result<()> {
        if ranges.is_empty() || ranges.len() > MAX_DSM_RANGES {
            return Err("nvme: invalid DSM range count");
        }
        let mut buf = Vec::with_capacity(ranges.len() * DSM_RANGE_BYTES);
        for range in ranges {
            buf.extend_from_slice(&range.to_bytes());
        }
        let data_phys = self.dma.data_phys();
        self.dma.write_bytes(data_phys, 0, &buf);
        let prp = build_prp(&self.dma, data_phys, buf.len(), self.page_size)?;
        self.dma.sync_for_device(data_phys, buf.len());
        let sqe = dsm_sqe(0, nsid, ranges.len() as u16, attributes, prp.prp1)?;
        self.submit_io(sqe)?;
        Ok(())
    }
}
