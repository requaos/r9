//! Portable RK3588/RK3588S Rocket NPU core.
//!
//! Register layout, bitfields, task/job descriptors and submission/completion
//! behavior are derived from mainline Linux
//! `drivers/accel/rocket/{rocket_registers.h,rocket_core.c,rocket_job.c,rocket_gem.c,rocket_drv.c}`
//! and the `rockchip,rk3588-rknn-core` binding: three cores at 0xfdab0000,
//! 0xfdac0000 and 0xfdad0000, each with PC/CNA/CORE blocks at
//! <base>+0x0/+0x1000/+0x3000.  The driver core is compute-only and owns no
//! graphics or display surface.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use port::Result;
use port::devnpu::{NpuBackend, NpuInfo, NpuJobRequest, NpuStats};

use crate::soc::rk3588_accel::{AccelNode, AcceleratorInventory, PhandleRef};

pub const RK3588_MAX_NPU_CORES: usize = 3;
pub const RK3588_NPU_CORE_BASES: [u64; RK3588_MAX_NPU_CORES] =
    [0xfdab_0000, 0xfdac_0000, 0xfdad_0000];
pub const RK3588_NPU_BLOCK_SIZE: usize = 0x1000;
pub const RK3588_NPU_CNA_OFFSET: u64 = 0x1000;
pub const RK3588_NPU_CORE_OFFSET: u64 = 0x3000;

// PC block register offsets (rocket_registers.h REG_PC_*).
pub const PC_VERSION: usize = 0x0000;
pub const PC_VERSION_NUM: usize = 0x0004;
pub const PC_OPERATION_ENABLE: usize = 0x0008;
pub const PC_BASE_ADDRESS: usize = 0x0010;
pub const PC_REGISTER_AMOUNTS: usize = 0x0014;
pub const PC_INTERRUPT_MASK: usize = 0x0020;
pub const PC_INTERRUPT_CLEAR: usize = 0x0024;
pub const PC_INTERRUPT_STATUS: usize = 0x0028;
pub const PC_INTERRUPT_RAW_STATUS: usize = 0x002c;
pub const PC_TASK_CON: usize = 0x0030;
pub const PC_TASK_DMA_BASE_ADDR: usize = 0x0034;
pub const PC_TASK_STATUS: usize = 0x003c;

// CNA/CORE block offsets relative to each mapped block base
// (rocket_core.h subtracts REG_CNA_S_STATUS / REG_CORE_S_STATUS).
pub const CNA_S_STATUS: usize = 0x0000;
pub const CNA_S_POINTER: usize = 0x0004;
pub const CNA_OPERATION_ENABLE: usize = 0x0008;
pub const CORE_S_STATUS: usize = 0x0000;
pub const CORE_S_POINTER: usize = 0x0004;
pub const CORE_OPERATION_ENABLE: usize = 0x0008;

pub const PC_OPERATION_ENABLE_OP_EN: u32 = 1 << 0;
pub const PC_BASE_ADDRESS_PC_SEL: u32 = 1 << 0;
pub const PC_REGISTER_AMOUNTS_PC_DATA_AMOUNT_MASK: u32 = 0x0000_ffff;
pub const PC_INTERRUPT_CNA_FEATURE_0: u32 = 1 << 0;
pub const PC_INTERRUPT_DPU_0: u32 = 1 << 8;
pub const PC_INTERRUPT_DPU_1: u32 = 1 << 9;
pub const PC_INTERRUPT_DMA_READ_ERROR: u32 = 1 << 12;
pub const PC_INTERRUPT_DMA_WRITE_ERROR: u32 = 1 << 13;
pub const PC_INTERRUPT_DPU: u32 = PC_INTERRUPT_DPU_0 | PC_INTERRUPT_DPU_1;
pub const ROCKET_PC_INTERRUPT_ALL: u32 = 0x0001_ffff;

pub const PC_TASK_CON_TASK_COUNT_CLEAR: u32 = 1 << 13;
pub const PC_TASK_CON_TASK_PP_EN: u32 = 1 << 12;
pub const PC_TASK_CON_TASK_NUMBER_1: u32 = 1 << 0;
pub const PC_TASK_CON_RESERVED_0_1: u32 = 1 << 14;
pub const PC_TASK_CON_JOB_START: u32 = PC_TASK_CON_RESERVED_0_1
    | PC_TASK_CON_TASK_COUNT_CLEAR
    | PC_TASK_CON_TASK_PP_EN
    | PC_TASK_CON_TASK_NUMBER_1;

pub const S_POINTER_POINTER: u32 = 1 << 0;
pub const S_POINTER_POINTER_PP_EN: u32 = 1 << 1;
pub const S_POINTER_EXECUTER_PP_EN: u32 = 1 << 2;
pub const S_POINTER_POINTER_PP_MODE: u32 = 1 << 3;
pub const S_POINTER_POINTER_PP_CLEAR: u32 = 1 << 4;
pub const S_POINTER_EXECUTER_PP_CLEAR: u32 = 1 << 5;
pub const S_POINTER_EXECUTER: u32 = 1 << 16;
pub const ROCKET_S_POINTER_JOB_START: u32 =
    S_POINTER_POINTER_PP_EN | S_POINTER_EXECUTER_PP_EN | S_POINTER_POINTER_PP_MODE;
// From rknpu; marked reserved in the TRM (rocket_job.c extra_bit).
pub const ROCKET_EXTRA_CORE_BIT: u32 = 0x1000_0000;

// Job descriptor limits from rocket_job.c.
pub const ROCKET_REGCMD_ALIGN: u64 = 16;
pub const ROCKET_MAX_REGCMDS: u32 = (PC_REGISTER_AMOUNTS_PC_DATA_AMOUNT_MASK + 1) * 2;
pub const ROCKET_JOB_TIMEOUT_MS: u64 = 500;
pub const ROCKET_RESET_DELAY_US: u32 = 10;
pub const ROCKET_PAGE_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RocketBlock {
    Pc,
    Cna,
    Core,
}

pub trait RocketRegs {
    fn core_count(&self) -> usize;
    fn read32(&self, core: usize, block: RocketBlock, off: usize) -> u32;
    fn write32(&self, core: usize, block: RocketBlock, off: usize, val: u32);
}

pub trait RocketPlatform {
    fn enable_power(&mut self, core: usize) -> Result<()>;
    fn disable_power(&mut self, core: usize) -> Result<()>;
    fn enable_clocks(&mut self, core: usize) -> Result<()>;
    fn disable_clocks(&mut self, core: usize) -> Result<()>;
    fn assert_reset(&mut self, core: usize) -> Result<()>;
    fn deassert_reset(&mut self, core: usize) -> Result<()>;
    fn delay_us(&mut self, us: u32);
    fn now_ms(&mut self) -> u64;
}

pub trait RocketDma {
    fn alloc(&mut self, len: usize, align: usize) -> Result<u64>;
    fn free(&mut self, addr: u64, len: usize);
    fn write(&mut self, addr: u64, offset: usize, data: &[u8]) -> Result<()>;
    fn read(&mut self, addr: u64, offset: usize, out: &mut [u8]) -> Result<()>;
    fn zero(&mut self, addr: u64, len: usize) -> Result<()>;
    fn sync_for_device(&mut self, addr: u64, len: usize);
    fn sync_for_cpu(&mut self, addr: u64, len: usize);
}

pub trait RocketIommu {
    fn create_domain(&mut self) -> Result<u32>;
    fn destroy_domain(&mut self, domain: u32) -> Result<()>;
    fn map(&mut self, domain: u32, pa: u64, len: usize, writable: bool) -> Result<u64>;
    fn unmap(&mut self, domain: u32, iova: u64, len: usize) -> Result<()>;
    fn attach(&mut self, core: usize, domain: u32) -> Result<()>;
    fn detach(&mut self, core: usize) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RocketTask {
    pub regcmd: u64,
    pub regcmd_count: u32,
}

impl RocketTask {
    pub const fn new(regcmd: u64, regcmd_count: u32) -> Self {
        Self { regcmd, regcmd_count }
    }

    pub fn validate(&self) -> Result<()> {
        if self.regcmd == 0 || self.regcmd & (ROCKET_REGCMD_ALIGN - 1) != 0 {
            return Err("rocket: task regcmd must be non-zero and 16-byte aligned");
        }
        if self.regcmd > u64::from(u32::MAX) {
            return Err("rocket: task regcmd exceeds 32-bit PC range");
        }
        if self.regcmd_count == 0 || self.regcmd_count > ROCKET_MAX_REGCMDS {
            return Err("rocket: task regcmd_count out of range");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketJobDesc {
    pub tasks: Vec<RocketTask>,
    pub tensors: Vec<u64>,
}

impl RocketJobDesc {
    pub fn validate(&self, max_tasks: usize, max_tensors: usize) -> Result<()> {
        if self.tasks.is_empty() || self.tasks.len() > max_tasks {
            return Err("rocket: invalid task count");
        }
        for task in &self.tasks {
            task.validate()?;
        }
        if self.tensors.len() > max_tensors {
            return Err("rocket: too many job tensors");
        }
        for &iova in &self.tensors {
            if iova == 0 || iova % ROCKET_PAGE_SIZE as u64 != 0 || iova > u64::from(u32::MAX) {
                return Err("rocket: tensor iova out of range");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketConfig {
    pub max_contexts: usize,
    pub max_models_per_context: usize,
    pub max_tensors_per_context: usize,
    pub max_jobs_per_context: usize,
    pub max_pending_jobs: usize,
    pub max_model_bytes: u64,
    pub max_tensor_bytes: u64,
    pub max_context_tensor_bytes: u64,
    pub max_device_model_bytes: u64,
    pub max_device_tensor_bytes: u64,
    pub max_tasks_per_job: usize,
    pub max_job_tensors: usize,
    pub max_fence_records: usize,
    pub job_timeout_ms: u64,
}

impl Default for RocketConfig {
    fn default() -> Self {
        Self {
            max_contexts: 64,
            max_models_per_context: 32,
            max_tensors_per_context: 128,
            max_jobs_per_context: 64,
            max_pending_jobs: 64,
            max_model_bytes: 64 * 1024 * 1024,
            max_tensor_bytes: 64 * 1024 * 1024,
            max_context_tensor_bytes: 256 * 1024 * 1024,
            max_device_model_bytes: 256 * 1024 * 1024,
            max_device_tensor_bytes: 256 * 1024 * 1024,
            max_tasks_per_job: 64,
            max_job_tensors: 32,
            max_fence_records: 4096,
            job_timeout_ms: ROCKET_JOB_TIMEOUT_MS,
        }
    }
}

/// Magic of a compiled Rocket register image (distinct from the high-level
/// `R9NPUOP1` operation descriptor).
pub const ROCKET_IMAGE_MAGIC: [u8; 8] = *b"R9RKTIMG";
/// The high-level userland operation-descriptor magic; never a register image.
pub const ROCKET_HIGH_LEVEL_OP_MAGIC: [u8; 8] = *b"R9NPUOP1";
/// Register image format version.
pub const ROCKET_IMAGE_VERSION: u32 = 1;
/// Fixed header length of a compiled register image.
pub const ROCKET_IMAGE_HEADER_BYTES: usize = 16;
/// One fixup record: `word_index u32 || tensor_id u32 || reserved [u8; 8]`.
pub const ROCKET_IMAGE_FIXUP_BYTES: usize = 16;
/// Register-command value field position (bits 47:16) and mask.
pub const ROCKET_REG_VALUE_SHIFT: u32 = 16;
pub const ROCKET_REG_VALUE_MASK: u64 = 0x0000_ffff_ffff_0000;
const ROCKET_REG_FIXED_MASK: u64 = !ROCKET_REG_VALUE_MASK;

/// One logical tensor fixup: patch the 32-bit value field of the command
/// word at `word_index` with the mapped IOVA of logical `tensor_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RocketTensorFixup {
    pub word_index: u32,
    pub tensor_id: u32,
}

/// A compiled Rocket register image: command words plus explicit logical
/// tensor fixups.  The high-level `R9NPUOP1` operation descriptor is not one
/// of these and is refused by [`RocketRegisterImage::decode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketRegisterImage {
    pub words: Vec<u64>,
    pub fixups: Vec<RocketTensorFixup>,
}

impl RocketRegisterImage {
    /// Validate the image's bounds and fixup table.
    pub fn validate(&self) -> Result<()> {
        if self.words.is_empty() {
            return Err("rocket: register image has no register commands");
        }
        let mut seen = BTreeSet::new();
        for fixup in &self.fixups {
            if fixup.tensor_id == 0 {
                return Err("rocket: register image fixup has a zero tensor id");
            }
            if fixup.word_index as usize >= self.words.len() {
                return Err("rocket: register image fixup word index out of range");
            }
            if !seen.insert(fixup.word_index) {
                return Err("rocket: register image has a duplicate fixup word");
            }
        }
        Ok(())
    }

    /// Encode the fixed-header image: magic, version, fixup count, fixup
    /// records (16 bytes each, reserved zero), then 64-bit command words.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let fixup_count = u32::try_from(self.fixups.len())
            .map_err(|_| "rocket: too many register image fixups")?;
        let fixups_len = self
            .fixups
            .len()
            .checked_mul(ROCKET_IMAGE_FIXUP_BYTES)
            .ok_or("rocket: register image size overflow")?;
        let words_len =
            self.words.len().checked_mul(8).ok_or("rocket: register image size overflow")?;
        let total = ROCKET_IMAGE_HEADER_BYTES
            .checked_add(fixups_len)
            .and_then(|len| len.checked_add(words_len))
            .ok_or("rocket: register image size overflow")?;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&ROCKET_IMAGE_MAGIC);
        out.extend_from_slice(&ROCKET_IMAGE_VERSION.to_le_bytes());
        out.extend_from_slice(&fixup_count.to_le_bytes());
        for fixup in &self.fixups {
            out.extend_from_slice(&fixup.word_index.to_le_bytes());
            out.extend_from_slice(&fixup.tensor_id.to_le_bytes());
            out.extend_from_slice(&[0u8; 8]);
        }
        for word in &self.words {
            out.extend_from_slice(&word.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode and validate a compiled register image, failing closed on the
    /// high-level operation magic and every malformed header or fixup.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() >= 8 && bytes[..8] == ROCKET_HIGH_LEVEL_OP_MAGIC {
            return Err("rocket: R9NPUOP1 operation descriptor is not a Rocket register image");
        }
        if bytes.len() < ROCKET_IMAGE_HEADER_BYTES {
            return Err("rocket: register image is truncated");
        }
        if bytes[..8] != ROCKET_IMAGE_MAGIC {
            return Err("rocket: model image is not a compiled Rocket register image");
        }
        let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if version != ROCKET_IMAGE_VERSION {
            return Err("rocket: unsupported register image version");
        }
        let fixup_count = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let fixups_len = fixup_count
            .checked_mul(ROCKET_IMAGE_FIXUP_BYTES)
            .ok_or("rocket: register image fixup table is too large")?;
        let cmd_start = ROCKET_IMAGE_HEADER_BYTES
            .checked_add(fixups_len)
            .ok_or("rocket: register image fixup table is too large")?;
        if cmd_start > bytes.len() {
            return Err("rocket: register image fixup table is truncated");
        }
        let words_bytes = bytes.len() - cmd_start;
        if words_bytes == 0 {
            return Err("rocket: register image has no register commands");
        }
        if words_bytes % 8 != 0 {
            return Err("rocket: register image commands are not 64-bit words");
        }
        let mut fixups = Vec::with_capacity(fixup_count);
        for index in 0..fixup_count {
            let at = ROCKET_IMAGE_HEADER_BYTES + index * ROCKET_IMAGE_FIXUP_BYTES;
            let word_index =
                u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
            let tensor_id =
                u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]);
            if bytes[at + 8..at + 16] != [0u8; 8] {
                return Err("rocket: register image fixup has reserved bits set");
            }
            fixups.push(RocketTensorFixup { word_index, tensor_id });
        }
        let mut words = Vec::with_capacity(words_bytes / 8);
        for chunk in bytes[cmd_start..].chunks_exact(8) {
            words.push(u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]));
        }
        let image = RocketRegisterImage { words, fixups };
        image.validate()?;
        Ok(image)
    }

    /// Resolve logical tensor ids to mapped IOVAs and patch each command
    /// word's value field while preserving its target/register bits.
    pub fn link(&self, tensor_iovas: &BTreeMap<u32, u64>) -> Result<Vec<u64>> {
        self.validate()?;
        let mut out = self.words.clone();
        for fixup in &self.fixups {
            let iova = *tensor_iovas
                .get(&fixup.tensor_id)
                .ok_or("rocket: register image references a tensor not in submit")?;
            if iova == 0 || iova > u64::from(u32::MAX) {
                return Err("rocket: linked tensor iova out of range");
            }
            let word = out
                .get_mut(fixup.word_index as usize)
                .ok_or("rocket: register image fixup word index out of range")?;
            *word =
                (*word & ROCKET_REG_FIXED_MASK) | ((iova & 0xffff_ffff) << ROCKET_REG_VALUE_SHIFT);
        }
        Ok(out)
    }
}

fn build_rocket_tasks(
    image: &RocketRegisterImage,
    model_iova: u64,
    max_tasks_per_job: usize,
) -> Result<(u64, Vec<RocketTask>)> {
    let fixups_len = image
        .fixups
        .len()
        .checked_mul(ROCKET_IMAGE_FIXUP_BYTES)
        .ok_or("rocket: model task overflow")?;
    let cmd_offset =
        ROCKET_IMAGE_HEADER_BYTES.checked_add(fixups_len).ok_or("rocket: model task overflow")?;
    let cmd_offset = u64::try_from(cmd_offset).map_err(|_| "rocket: model task overflow")?;
    let regcmd_base = model_iova.checked_add(cmd_offset).ok_or("rocket: model iova overflow")?;
    let total_words = image.words.len() as u64;
    let max_words = (max_tasks_per_job as u64)
        .checked_mul(u64::from(ROCKET_MAX_REGCMDS))
        .ok_or("rocket: model task overflow")?;
    if total_words > max_words {
        return Err("rocket: model has too many stages");
    }
    let mut tasks = Vec::new();
    let mut word_offset = 0u64;
    while word_offset < total_words {
        let chunk = core::cmp::min(total_words - word_offset, u64::from(ROCKET_MAX_REGCMDS));
        let byte_offset = word_offset.checked_mul(8).ok_or("rocket: model offset overflow")?;
        let regcmd = regcmd_base.checked_add(byte_offset).ok_or("rocket: model iova overflow")?;
        let task = RocketTask::new(regcmd, chunk as u32);
        task.validate()?;
        tasks.push(task);
        word_offset += chunk;
    }
    Ok((cmd_offset, tasks))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RocketIrqStatus {
    NotMine,
    Handled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RocketInventorySource {
    MainlineCores,
    VendorSingleNode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketCoreInventory {
    pub name: String,
    pub path: String,
    pub pc_base: u64,
    pub pc_len: usize,
    pub cna_base: u64,
    pub cna_len: usize,
    pub core_base: u64,
    pub core_len: usize,
    pub irq: Option<u32>,
    pub clocks: Vec<PhandleRef>,
    pub clock_names: Vec<String>,
    pub resets: Vec<PhandleRef>,
    pub reset_names: Vec<String>,
    pub power_domains: Vec<PhandleRef>,
    pub power_domain_names: Vec<String>,
    pub iommus: Vec<PhandleRef>,
    pub iommu_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketInventory {
    pub source: RocketInventorySource,
    pub cores: Vec<RocketCoreInventory>,
}

impl RocketInventory {
    pub fn from_accel(inventory: &AcceleratorInventory) -> Result<Self> {
        let mut mainline: Vec<&AccelNode> = Vec::new();
        let mut vendor: Vec<&AccelNode> = Vec::new();
        for node in inventory.rknn_cores() {
            if node.is_disabled() {
                continue;
            }
            let is_mainline = node.matched_compatible == "rockchip,rk3588-rknn-core"
                || node.compatible.iter().any(|c| c == "rockchip,rk3588-rknn-core");
            let is_vendor = node.matched_compatible == "rockchip,rk3588-rknpu"
                || node.compatible.iter().any(|c| c == "rockchip,rk3588-rknpu");
            if is_mainline {
                mainline.push(node);
            } else if is_vendor {
                vendor.push(node);
            }
        }
        if !mainline.is_empty() && !vendor.is_empty() {
            return Err("rocket: conflicting mainline rknn-core and vendor rknpu nodes");
        }
        let (source, cores) = if !mainline.is_empty() {
            if mainline.len() > RK3588_MAX_NPU_CORES {
                return Err("rocket: too many rknn-core nodes");
            }
            let mut cores = Vec::new();
            for node in mainline {
                cores.push(mainline_core(node)?);
            }
            (RocketInventorySource::MainlineCores, cores)
        } else if !vendor.is_empty() {
            if vendor.len() > 1 {
                return Err("rocket: multiple vendor rknpu nodes");
            }
            (RocketInventorySource::VendorSingleNode, vendor_cores(vendor[0])?)
        } else {
            return Err("rocket: no available NPU cores in FDT");
        };
        if cores.is_empty() {
            return Err("rocket: no available NPU cores in FDT");
        }
        Ok(Self { source, cores })
    }
}

fn mainline_core(node: &AccelNode) -> Result<RocketCoreInventory> {
    if node.regs.len() < 3 {
        return Err("rocket: rknn-core node missing pc/cna/core reg blocks");
    }
    let pc = node.regs[0];
    let cna = node.regs[1];
    let core = node.regs[2];
    let pc_len = pc.len.unwrap_or(0);
    let cna_len = cna.len.unwrap_or(0);
    let core_len = core.len.unwrap_or(0);
    if pc_len < 0x40 || cna_len < 0x0c || core_len < 0x0c {
        return Err("rocket: rknn-core node has short pc/cna/core reg blocks");
    }
    Ok(RocketCoreInventory {
        name: node.name.clone(),
        path: node.path.clone(),
        pc_base: pc.addr,
        pc_len: RK3588_NPU_BLOCK_SIZE,
        cna_base: cna.addr,
        cna_len: RK3588_NPU_BLOCK_SIZE,
        core_base: core.addr,
        core_len: RK3588_NPU_BLOCK_SIZE,
        irq: node.interrupts.first().and_then(|spec| spec.decoded.map(|d| d.irq)),
        clocks: node.clocks.clone(),
        clock_names: node.clock_names.clone(),
        resets: node.resets.clone(),
        reset_names: node.reset_names.clone(),
        power_domains: node.power_domains.clone(),
        power_domain_names: node.power_domain_names.clone(),
        iommus: node.iommus.clone(),
        iommu_names: node.iommu_names.clone(),
    })
}

fn vendor_cores(node: &AccelNode) -> Result<Vec<RocketCoreInventory>> {
    let mut windows: Vec<u64> = Vec::new();
    if node.regs.len() >= 3 && node.regs.iter().take(3).all(|r| r.len.unwrap_or(0) >= 0x4000) {
        for reg in node.regs.iter().take(RK3588_MAX_NPU_CORES) {
            windows.push(reg.addr);
        }
    } else if node.regs.len() == 1 && node.regs[0].len.unwrap_or(0) >= 0x3_0000 {
        for index in 0..RK3588_MAX_NPU_CORES {
            windows.push(node.regs[0].addr + index as u64 * 0x1_0000);
        }
    } else {
        return Err("rocket: vendor rknpu node missing pc/cna/core windows");
    }
    if windows.len() != RK3588_MAX_NPU_CORES {
        return Err("rocket: vendor rknpu node does not describe three cores");
    }
    let irqs: Vec<u32> =
        node.interrupts.iter().filter_map(|spec| spec.decoded.map(|d| d.irq)).collect();
    let mut cores = Vec::new();
    for (index, base) in windows.into_iter().enumerate() {
        let irq = if irqs.len() >= RK3588_MAX_NPU_CORES {
            Some(irqs[index])
        } else if irqs.len() == 1 {
            Some(irqs[0])
        } else {
            irqs.get(index).copied()
        };
        cores.push(RocketCoreInventory {
            name: node.name.clone(),
            path: node.path.clone(),
            pc_base: base,
            pc_len: RK3588_NPU_BLOCK_SIZE,
            cna_base: base + RK3588_NPU_CNA_OFFSET,
            cna_len: RK3588_NPU_BLOCK_SIZE,
            core_base: base + RK3588_NPU_CORE_OFFSET,
            core_len: RK3588_NPU_BLOCK_SIZE,
            irq,
            clocks: node.clocks.clone(),
            clock_names: node.clock_names.clone(),
            resets: node.resets.clone(),
            reset_names: node.reset_names.clone(),
            power_domains: node.power_domains.clone(),
            power_domain_names: node.power_domain_names.clone(),
            iommus: node.iommus.clone(),
            iommu_names: node.iommu_names.clone(),
        });
    }
    Ok(cores)
}

/// Bounded per-domain page-granular IOVA allocator for page-table style
/// mappings (a compact stand-in for the per-file rocket_vm drm_mm in
/// `rocket_drv.c`; page 0 is never handed out).
#[derive(Clone, Debug)]
pub struct IovaSpace {
    total_pages: u64,
    next_page: u64,
    free: Vec<(u64, u64)>,
}

impl IovaSpace {
    pub fn new(total_pages: u64) -> Self {
        Self { total_pages: total_pages.max(1), next_page: 1, free: Vec::new() }
    }

    pub fn alloc(&mut self, pages: u64) -> Result<u64> {
        if pages == 0 {
            return Err("rocket: zero IOVA allocation");
        }
        for index in 0..self.free.len() {
            let (start, count) = self.free[index];
            if count < pages {
                continue;
            }
            if count == pages {
                self.free.remove(index);
            } else {
                self.free[index] = (start + pages, count - pages);
            }
            return Ok(start * ROCKET_PAGE_SIZE as u64);
        }
        let end = self.next_page.checked_add(pages).ok_or("rocket: IOVA overflow")?;
        if end > self.total_pages {
            return Err("rocket: IOVA space exhausted");
        }
        let start = self.next_page;
        self.next_page = end;
        Ok(start * ROCKET_PAGE_SIZE as u64)
    }

    pub fn free(&mut self, iova: u64, pages: u64) {
        if iova == 0 || pages == 0 || iova % ROCKET_PAGE_SIZE as u64 != 0 {
            return;
        }
        let start = iova / ROCKET_PAGE_SIZE as u64;
        let Some(end) = start.checked_add(pages) else {
            return;
        };
        if end > self.total_pages {
            return;
        }
        self.free.push((start, pages));
        self.free.sort_by_key(|entry| entry.0);
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.free.len());
        for next in self.free.drain(..) {
            if let Some(last) = merged.last_mut()
                && next.0 <= last.0 + last.1
            {
                let last_end = last.0 + last.1;
                last.1 = last_end.max(next.0 + next.1) - last.0;
                continue;
            }
            merged.push(next);
        }
        self.free = merged;
        while let Some(&(start, count)) = self.free.last() {
            if start + count == self.next_page {
                self.free.pop();
                self.next_page = start;
            } else {
                break;
            }
        }
    }
}

struct ModelSlot {
    size: u64,
    dma_len: usize,
    pa: u64,
    iova: u64,
    loaded_len: u64,
    image_bytes: Vec<u8>,
    image: Option<RocketRegisterImage>,
    cmd_offset: u64,
    tasks: Vec<RocketTask>,
}

struct TensorSlot {
    size: u64,
    dma_len: usize,
    pa: u64,
    iova: Option<u64>,
}

struct ContextState {
    domain: u32,
    models: BTreeMap<u32, ModelSlot>,
    tensors: BTreeMap<u32, TensorSlot>,
    tensor_bytes: u64,
    draining: bool,
}

struct PendingJob {
    ctx_id: u32,
    fence: u64,
    model_id: Option<u32>,
    tensors: Vec<u32>,
    desc: RocketJobDesc,
    linked_words: Vec<u64>,
}

struct InFlightJob {
    job: PendingJob,
    task_idx: usize,
    started_ms: u64,
}

struct CoreState {
    live: bool,
    broken: bool,
    version: u32,
    in_flight: Option<InFlightJob>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FenceState {
    Pending,
    Completed,
    Failed(&'static str),
}

struct FenceRecord {
    ctx_id: u32,
    state: FenceState,
}

pub struct RocketNpu<R, D, I, P> {
    regs: R,
    dma: D,
    iommu: I,
    platform: P,
    config: RocketConfig,
    cores: Vec<CoreState>,
    queue: VecDeque<PendingJob>,
    fences: BTreeMap<u64, FenceRecord>,
    contexts: BTreeMap<u32, ContextState>,
    next_fence: u64,
    stats: NpuStats,
    total_model_bytes: u64,
    total_tensor_bytes: u64,
}

fn align_up_size(size: u64, align: usize) -> Result<usize> {
    let align = align as u64;
    let rounded = size
        .checked_add(align - 1)
        .map(|value| value & !(align - 1))
        .ok_or("rocket: size overflow")?;
    usize::try_from(rounded).map_err(|_| "rocket: size overflow")
}

fn init_core<R: RocketRegs, P: RocketPlatform>(
    regs: &R,
    platform: &mut P,
    core: usize,
) -> Result<u32> {
    platform.enable_power(core)?;
    if let Err(err) = platform.enable_clocks(core) {
        let _ = platform.disable_power(core);
        return Err(err);
    }
    if let Err(err) = platform.assert_reset(core) {
        let _ = platform.disable_clocks(core);
        let _ = platform.disable_power(core);
        return Err(err);
    }
    platform.delay_us(ROCKET_RESET_DELAY_US);
    if let Err(err) = platform.deassert_reset(core) {
        let _ = platform.disable_clocks(core);
        let _ = platform.disable_power(core);
        return Err(err);
    }
    let version = regs
        .read32(core, RocketBlock::Pc, PC_VERSION)
        .wrapping_add(regs.read32(core, RocketBlock::Pc, PC_VERSION_NUM) & 0xffff);
    if version == 0 || version == u32::MAX {
        let _ = platform.disable_clocks(core);
        let _ = platform.disable_power(core);
        return Err("rocket: NPU core probe returned invalid version");
    }
    Ok(version)
}

impl<R: RocketRegs, D: RocketDma, I: RocketIommu, P: RocketPlatform> RocketNpu<R, D, I, P> {
    pub fn new(regs: R, dma: D, iommu: I, platform: P, config: RocketConfig) -> Result<Self> {
        let core_count = regs.core_count();
        if core_count == 0 || core_count > RK3588_MAX_NPU_CORES {
            return Err("rocket: unsupported NPU core count");
        }
        let mut platform = platform;
        let mut cores = Vec::with_capacity(core_count);
        for core in 0..core_count {
            match init_core(&regs, &mut platform, core) {
                Ok(version) => {
                    cores.push(CoreState { live: true, broken: false, version, in_flight: None })
                }
                Err(_) => cores.push(CoreState {
                    live: false,
                    broken: false,
                    version: 0,
                    in_flight: None,
                }),
            }
        }
        if cores.iter().all(|core| !core.live) {
            return Err("rocket: no NPU core initialized");
        }
        Ok(Self {
            regs,
            dma,
            iommu,
            platform,
            config,
            cores,
            queue: VecDeque::new(),
            fences: BTreeMap::new(),
            contexts: BTreeMap::new(),
            next_fence: 1,
            stats: NpuStats::default(),
            total_model_bytes: 0,
            total_tensor_bytes: 0,
        })
    }

    pub fn live_core_count(&self) -> usize {
        self.cores.iter().filter(|core| core.live && !core.broken).count()
    }

    pub fn core_version(&self, core: usize) -> Option<u32> {
        self.cores.get(core).filter(|state| state.live).map(|state| state.version)
    }

    pub fn submit_job_desc(&mut self, ctx_id: u32, desc: RocketJobDesc) -> Result<u64> {
        desc.validate(self.config.max_tasks_per_job, self.config.max_job_tensors)?;
        self.ensure_context(ctx_id)?;
        if self.contexts.get(&ctx_id).is_some_and(|ctx| ctx.draining) {
            return Err("rocket: context is draining");
        }
        self.enqueue(ctx_id, desc, None, Vec::new(), Vec::new())
    }

    pub fn handle_irq(&mut self, core: usize) -> RocketIrqStatus {
        let Some(state) = self.cores.get(core) else {
            return RocketIrqStatus::NotMine;
        };
        if !state.live {
            return RocketIrqStatus::NotMine;
        }
        let raw = self.regs.read32(core, RocketBlock::Pc, PC_INTERRUPT_RAW_STATUS);
        let dma_error = raw & (PC_INTERRUPT_DMA_READ_ERROR | PC_INTERRUPT_DMA_WRITE_ERROR);
        let done = raw & PC_INTERRUPT_DPU;
        if dma_error == 0 && done == 0 {
            return RocketIrqStatus::NotMine;
        }
        self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_MASK, 0);
        if dma_error != 0 {
            let message = if raw & PC_INTERRUPT_DMA_READ_ERROR != 0 {
                "rocket: job failed: DMA read error"
            } else {
                "rocket: job failed: DMA write error"
            };
            self.regs.write32(core, RocketBlock::Pc, PC_OPERATION_ENABLE, 0);
            self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_CLEAR, ROCKET_PC_INTERRUPT_ALL);
            let job = self.cores[core].in_flight.take();
            if let Some(in_flight) = job {
                self.fail_job(in_flight.job, message);
            }
            let _ = self.iommu.detach(core);
            if self.reset_core(core).is_err() {
                self.cores[core].broken = true;
            }
            self.dispatch();
            return RocketIrqStatus::Handled;
        }

        self.regs.write32(core, RocketBlock::Pc, PC_OPERATION_ENABLE, 0);
        self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_CLEAR, ROCKET_PC_INTERRUPT_ALL);
        let Some(in_flight) = self.cores[core].in_flight.as_ref() else {
            return RocketIrqStatus::Handled;
        };
        let next_index = in_flight.task_idx + 1;
        if next_index < in_flight.job.desc.tasks.len() {
            if let Some(in_flight) = self.cores[core].in_flight.as_mut() {
                in_flight.task_idx = next_index;
            }
            self.program_task(core, next_index);
            return RocketIrqStatus::Handled;
        }
        let Some(in_flight) = self.cores[core].in_flight.take() else {
            return RocketIrqStatus::Handled;
        };
        let _ = self.iommu.detach(core);
        self.complete_job(in_flight.job);
        self.dispatch();
        RocketIrqStatus::Handled
    }

    pub fn poll(&mut self) -> Result<()> {
        for core in 0..self.cores.len() {
            if !self.cores[core].live || self.cores[core].broken {
                continue;
            }
            let raw = self.regs.read32(core, RocketBlock::Pc, PC_INTERRUPT_RAW_STATUS);
            if raw & (PC_INTERRUPT_DPU | PC_INTERRUPT_DMA_READ_ERROR | PC_INTERRUPT_DMA_WRITE_ERROR)
                != 0
            {
                let _ = self.handle_irq(core);
            }
        }
        let now = self.platform.now_ms();
        let mut reset_error = None;
        for core in 0..self.cores.len() {
            if !self.cores[core].live || self.cores[core].broken {
                continue;
            }
            let timed_out = self.cores[core].in_flight.as_ref().is_some_and(|in_flight| {
                now.saturating_sub(in_flight.started_ms) >= self.config.job_timeout_ms
            });
            if !timed_out {
                continue;
            }
            let Some(in_flight) = self.cores[core].in_flight.take() else {
                continue;
            };
            self.fail_job(in_flight.job, "rocket: job timed out");
            self.regs.write32(core, RocketBlock::Pc, PC_OPERATION_ENABLE, 0);
            self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_MASK, 0);
            self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_CLEAR, ROCKET_PC_INTERRUPT_ALL);
            let _ = self.iommu.detach(core);
            if let Err(err) = self.reset_core(core) {
                self.cores[core].broken = true;
                if reset_error.is_none() {
                    reset_error = Some(err);
                }
            }
            self.dispatch();
        }
        match reset_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn reset_core(&mut self, core: usize) -> Result<()> {
        self.platform.assert_reset(core)?;
        self.platform.delay_us(ROCKET_RESET_DELAY_US);
        self.platform.deassert_reset(core)
    }

    fn program_task(&mut self, core: usize, task_idx: usize) {
        let Some(task) = self.cores[core]
            .in_flight
            .as_ref()
            .and_then(|in_flight| in_flight_task(in_flight, task_idx))
        else {
            return;
        };
        let pointer = ROCKET_S_POINTER_JOB_START | ROCKET_EXTRA_CORE_BIT.wrapping_mul(core as u32);
        self.regs.write32(core, RocketBlock::Pc, PC_BASE_ADDRESS, PC_BASE_ADDRESS_PC_SEL);
        self.regs.write32(core, RocketBlock::Cna, CNA_S_POINTER, pointer);
        self.regs.write32(core, RocketBlock::Core, CORE_S_POINTER, pointer);
        self.regs.write32(core, RocketBlock::Pc, PC_BASE_ADDRESS, task.regcmd as u32);
        let amount = ((u64::from(task.regcmd_count) + 1) / 2 - 1) as u32
            & PC_REGISTER_AMOUNTS_PC_DATA_AMOUNT_MASK;
        self.regs.write32(core, RocketBlock::Pc, PC_REGISTER_AMOUNTS, amount);
        self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_MASK, PC_INTERRUPT_DPU);
        self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_CLEAR, PC_INTERRUPT_DPU);
        self.regs.write32(core, RocketBlock::Pc, PC_TASK_CON, PC_TASK_CON_JOB_START);
        self.regs.write32(core, RocketBlock::Pc, PC_TASK_DMA_BASE_ADDR, 0);
        self.regs.write32(core, RocketBlock::Pc, PC_OPERATION_ENABLE, PC_OPERATION_ENABLE_OP_EN);
    }

    fn dispatch(&mut self) {
        loop {
            let Some(core) = self
                .cores
                .iter()
                .position(|state| state.live && !state.broken && state.in_flight.is_none())
            else {
                break;
            };
            let Some(index) = self.queue.iter().position(|job| !self.context_in_flight(job.ctx_id))
            else {
                break;
            };
            let Some(job) = self.queue.remove(index) else {
                break;
            };
            if !self.start_job(core, job) {
                continue;
            }
        }
    }

    fn start_job(&mut self, core: usize, job: PendingJob) -> bool {
        if let Some(model_id) = job.model_id {
            let target = self.contexts.get(&job.ctx_id).and_then(|ctx| {
                ctx.models.get(&model_id).map(|model| {
                    (
                        model.pa,
                        model.cmd_offset,
                        model.image.as_ref().map_or(0, |image| image.words.len()),
                    )
                })
            });
            let Some((pa, cmd_offset, word_count)) = target else {
                self.fail_job(job, "rocket: job model missing");
                return false;
            };
            if word_count != job.linked_words.len() {
                self.fail_job(job, "rocket: linked register image is inconsistent");
                return false;
            }
            if !job.linked_words.is_empty() {
                let offset = match usize::try_from(cmd_offset) {
                    Ok(offset) => offset,
                    Err(_) => {
                        self.fail_job(job, "rocket: linked register image is inconsistent");
                        return false;
                    }
                };
                let mut bytes = Vec::with_capacity(job.linked_words.len() * 8);
                for word in &job.linked_words {
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
                if self.dma.write(pa, offset, &bytes).is_err() {
                    self.fail_job(job, "rocket: linked register image write failed");
                    return false;
                }
                self.dma.sync_for_device(pa + cmd_offset, bytes.len());
            }
        }
        let Some(domain) = self.contexts.get(&job.ctx_id).map(|ctx| ctx.domain) else {
            self.fail_job(job, "rocket: job context missing");
            return false;
        };
        if self.iommu.attach(core, domain).is_err() {
            self.fail_job(job, "rocket: IOMMU attach failed");
            return false;
        }
        let started_ms = self.platform.now_ms();
        self.cores[core].in_flight = Some(InFlightJob { job, task_idx: 0, started_ms });
        self.program_task(core, 0);
        true
    }

    fn context_in_flight(&self, ctx_id: u32) -> bool {
        self.cores.iter().any(|core| {
            core.in_flight.as_ref().is_some_and(|in_flight| in_flight.job.ctx_id == ctx_id)
        })
    }

    fn complete_job(&mut self, job: PendingJob) {
        if let Some(record) = self.fences.get_mut(&job.fence)
            && record.state == FenceState::Pending
        {
            record.state = FenceState::Completed;
        }
        self.stats.jobs_completed += 1;
    }

    fn fail_job(&mut self, job: PendingJob, message: &'static str) {
        if let Some(record) = self.fences.get_mut(&job.fence)
            && record.state == FenceState::Pending
        {
            record.state = FenceState::Failed(message);
        }
        self.stats.jobs_failed += 1;
    }

    fn enqueue(
        &mut self,
        ctx_id: u32,
        desc: RocketJobDesc,
        model_id: Option<u32>,
        tensors: Vec<u32>,
        linked_words: Vec<u64>,
    ) -> Result<u64> {
        if !self.cores.iter().any(|state| state.live && !state.broken) {
            return Err("rocket: no usable NPU core");
        }
        let ctx_jobs = self.queue.iter().filter(|job| job.ctx_id == ctx_id).count()
            + self
                .cores
                .iter()
                .filter(|core| {
                    core.in_flight.as_ref().is_some_and(|in_flight| in_flight.job.ctx_id == ctx_id)
                })
                .count();
        if ctx_jobs >= self.config.max_jobs_per_context {
            return Err("rocket: too many jobs for context");
        }
        if self.queue.len() >= self.config.max_pending_jobs {
            return Err("rocket: job queue full");
        }
        if self.fences.len() >= self.config.max_fence_records {
            return Err("rocket: fence table full");
        }
        let fence = self.next_fence;
        self.next_fence = fence.checked_add(1).ok_or("rocket: fence id space exhausted")?;
        self.fences.insert(fence, FenceRecord { ctx_id, state: FenceState::Pending });
        self.queue.push_back(PendingJob { ctx_id, fence, model_id, tensors, desc, linked_words });
        self.stats.jobs_submitted += 1;
        self.dispatch();
        Ok(fence)
    }

    fn ensure_context(&mut self, ctx_id: u32) -> Result<()> {
        if self.contexts.contains_key(&ctx_id) {
            return Ok(());
        }
        if self.contexts.len() >= self.config.max_contexts {
            return Err("rocket: too many contexts");
        }
        let domain = self.iommu.create_domain()?;
        self.contexts.insert(
            ctx_id,
            ContextState {
                domain,
                models: BTreeMap::new(),
                tensors: BTreeMap::new(),
                tensor_bytes: 0,
                draining: false,
            },
        );
        Ok(())
    }

    fn tensor_in_use(&self, ctx_id: u32, tensor_id: u32) -> bool {
        self.queue.iter().any(|job| job.ctx_id == ctx_id && job.tensors.contains(&tensor_id))
            || self.cores.iter().any(|core| {
                core.in_flight.as_ref().is_some_and(|in_flight| {
                    in_flight.job.ctx_id == ctx_id && in_flight.job.tensors.contains(&tensor_id)
                })
            })
    }

    fn model_in_use(&self, ctx_id: u32, model_id: u32) -> bool {
        self.queue.iter().any(|job| job.ctx_id == ctx_id && job.model_id == Some(model_id))
            || self.cores.iter().any(|core| {
                core.in_flight.as_ref().is_some_and(|in_flight| {
                    in_flight.job.ctx_id == ctx_id && in_flight.job.model_id == Some(model_id)
                })
            })
    }

    fn maybe_retire_context(&mut self, ctx_id: u32) {
        let retire = self
            .contexts
            .get(&ctx_id)
            .is_some_and(|ctx| ctx.draining && ctx.models.is_empty() && ctx.tensors.is_empty());
        if !retire {
            return;
        }
        if let Some(ctx) = self.contexts.remove(&ctx_id) {
            let _ = self.iommu.destroy_domain(ctx.domain);
            self.fences.retain(|_, record| record.ctx_id != ctx_id);
        }
    }

    fn fence_owned(&self, ctx_id: u32, fence: u64) -> Result<()> {
        let record = self.fences.get(&fence).ok_or("rocket: fence has not been emitted")?;
        if record.ctx_id != ctx_id {
            return Err("rocket: fence is not owned by context");
        }
        Ok(())
    }

    fn create_model_inner(&mut self, ctx_id: u32, model_id: u32, size: u64) -> Result<()> {
        if size == 0 || size > self.config.max_model_bytes {
            return Err("rocket: model size out of range");
        }
        let dma_len = align_up_size(size, ROCKET_PAGE_SIZE)?;
        self.ensure_context(ctx_id)?;
        let domain = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: no such context")?;
            if ctx.draining {
                return Err("rocket: context is draining");
            }
            if ctx.models.len() >= self.config.max_models_per_context {
                return Err("rocket: too many models");
            }
            if ctx.models.contains_key(&model_id) {
                return Err("rocket: model already exists");
            }
            ctx.domain
        };
        if self
            .total_model_bytes
            .checked_add(size)
            .is_none_or(|total| total > self.config.max_device_model_bytes)
        {
            return Err("rocket: model memory limit exceeded");
        }
        let pa = self.dma.alloc(dma_len, ROCKET_PAGE_SIZE)?;
        if let Err(err) = self.dma.zero(pa, dma_len) {
            self.dma.free(pa, dma_len);
            return Err(err);
        }
        let iova = match self.iommu.map(domain, pa, dma_len, true) {
            Ok(iova) => iova,
            Err(err) => {
                self.dma.free(pa, dma_len);
                return Err(err);
            }
        };
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        ctx.models.insert(
            model_id,
            ModelSlot {
                size,
                dma_len,
                pa,
                iova,
                loaded_len: 0,
                image_bytes: Vec::new(),
                image: None,
                cmd_offset: 0,
                tasks: Vec::new(),
            },
        );
        self.total_model_bytes += size;
        Ok(())
    }

    fn load_model_inner(&mut self, ctx_id: u32, model_id: u32, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() % 8 != 0 {
            return Err("rocket: model image must be non-empty 64-bit words");
        }
        let (pa, size, iova, loaded_len, old_len) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: model is not owned by context")?;
            if ctx.draining {
                return Err("rocket: context is draining");
            }
            let model = ctx.models.get(&model_id).ok_or("rocket: model is not owned by context")?;
            if model.loaded_len.checked_add(data.len() as u64).is_none_or(|end| end > model.size) {
                return Err("rocket: model load exceeds model size");
            }
            (model.pa, model.size, model.iova, model.loaded_len, model.image_bytes.len())
        };
        if loaded_len == 0 {
            if data[..8] == ROCKET_HIGH_LEVEL_OP_MAGIC {
                return Err("rocket: R9NPUOP1 operation descriptor is not a Rocket register image");
            }
            if data[..8] != ROCKET_IMAGE_MAGIC {
                return Err("rocket: model image is not a compiled Rocket register image");
            }
        }
        let offset = usize::try_from(loaded_len).map_err(|_| "rocket: model size overflow")?;
        self.dma.write(pa, offset, data)?;
        self.dma.sync_for_device(pa + offset as u64, data.len());
        let new_len = loaded_len + data.len() as u64;
        let max_tasks = self.config.max_tasks_per_job;
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        let model = ctx.models.get_mut(&model_id).ok_or("rocket: model is not owned by context")?;
        model.image_bytes.extend_from_slice(data);
        model.loaded_len = new_len;
        if new_len == size {
            let built = RocketRegisterImage::decode(&model.image_bytes).and_then(|image| {
                let (cmd_offset, tasks) = build_rocket_tasks(&image, iova, max_tasks)?;
                Ok((image, cmd_offset, tasks))
            });
            match built {
                Ok((image, cmd_offset, tasks)) => {
                    model.image = Some(image);
                    model.cmd_offset = cmd_offset;
                    model.tasks = tasks;
                }
                Err(err) => {
                    model.image_bytes.truncate(old_len);
                    model.loaded_len = loaded_len;
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn unload_model_inner(&mut self, ctx_id: u32, model_id: u32) -> Result<()> {
        {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: model is not owned by context")?;
            if !ctx.models.contains_key(&model_id) {
                return Err("rocket: model is not owned by context");
            }
            if self.model_in_use(ctx_id, model_id) {
                return Err("rocket: model is in use by a job");
            }
        }
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        let model = ctx.models.remove(&model_id).ok_or("rocket: model is not owned by context")?;
        let domain = ctx.domain;
        self.iommu.unmap(domain, model.iova, model.dma_len)?;
        self.dma.free(model.pa, model.dma_len);
        self.total_model_bytes = self.total_model_bytes.saturating_sub(model.size);
        self.maybe_retire_context(ctx_id);
        Ok(())
    }

    fn alloc_tensor_inner(&mut self, ctx_id: u32, tensor_id: u32, bytes: u64) -> Result<()> {
        if bytes == 0 || bytes > self.config.max_tensor_bytes {
            return Err("rocket: tensor size out of range");
        }
        let dma_len = align_up_size(bytes, ROCKET_PAGE_SIZE)?;
        self.ensure_context(ctx_id)?;
        {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: no such context")?;
            if ctx.draining {
                return Err("rocket: context is draining");
            }
            if ctx.tensors.len() >= self.config.max_tensors_per_context {
                return Err("rocket: too many tensors");
            }
            if ctx.tensors.contains_key(&tensor_id) {
                return Err("rocket: tensor already exists");
            }
            if ctx
                .tensor_bytes
                .checked_add(bytes)
                .is_none_or(|total| total > self.config.max_context_tensor_bytes)
            {
                return Err("rocket: NPU tensor memory limit exceeded");
            }
        }
        if self
            .total_tensor_bytes
            .checked_add(bytes)
            .is_none_or(|total| total > self.config.max_device_tensor_bytes)
        {
            return Err("rocket: device tensor memory limit exceeded");
        }
        let pa = self.dma.alloc(dma_len, ROCKET_PAGE_SIZE)?;
        if let Err(err) = self.dma.zero(pa, dma_len) {
            self.dma.free(pa, dma_len);
            return Err(err);
        }
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        ctx.tensors.insert(tensor_id, TensorSlot { size: bytes, dma_len, pa, iova: None });
        ctx.tensor_bytes += bytes;
        self.total_tensor_bytes += bytes;
        Ok(())
    }

    fn free_tensor_inner(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: tensor is not owned by context")?;
            let Some(tensor) = ctx.tensors.get(&tensor_id) else {
                return Err("rocket: tensor is not owned by context");
            };
            if tensor.iova.is_some() {
                return Err("rocket: tensor is mapped");
            }
            if self.tensor_in_use(ctx_id, tensor_id) {
                return Err("rocket: tensor is in use by a job");
            }
        }
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        let tensor =
            ctx.tensors.remove(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
        ctx.tensor_bytes = ctx.tensor_bytes.saturating_sub(tensor.size);
        self.dma.free(tensor.pa, tensor.dma_len);
        self.total_tensor_bytes = self.total_tensor_bytes.saturating_sub(tensor.size);
        self.maybe_retire_context(ctx_id);
        Ok(())
    }

    fn write_tensor_inner(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        let (pa, size) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: tensor is not owned by context")?;
            let tensor =
                ctx.tensors.get(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
            if self.tensor_in_use(ctx_id, tensor_id) {
                return Err("rocket: tensor is in use by a job");
            }
            (tensor.pa, tensor.size)
        };
        let end =
            offset.checked_add(data.len() as u64).ok_or("rocket: tensor write outside tensor")?;
        if end > size {
            return Err("rocket: tensor write outside tensor");
        }
        let offset = usize::try_from(offset).map_err(|_| "rocket: tensor write outside tensor")?;
        if !data.is_empty() {
            self.dma.write(pa, offset, data)?;
            self.dma.sync_for_device(pa + offset as u64, data.len());
        }
        Ok(())
    }

    fn read_tensor_inner(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        let (pa, size) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: tensor is not owned by context")?;
            let tensor =
                ctx.tensors.get(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
            if self.tensor_in_use(ctx_id, tensor_id) {
                return Err("rocket: tensor is in use by a job");
            }
            (tensor.pa, tensor.size)
        };
        let end =
            offset.checked_add(out.len() as u64).ok_or("rocket: tensor read outside tensor")?;
        if end > size {
            return Err("rocket: tensor read outside tensor");
        }
        let offset = usize::try_from(offset).map_err(|_| "rocket: tensor read outside tensor")?;
        if !out.is_empty() {
            self.dma.sync_for_cpu(pa + offset as u64, out.len());
            self.dma.read(pa, offset, out)?;
        }
        Ok(())
    }

    fn map_tensor_inner(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        let (domain, pa, dma_len) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: tensor is not owned by context")?;
            if ctx.draining {
                return Err("rocket: context is draining");
            }
            let tensor =
                ctx.tensors.get(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
            if tensor.iova.is_some() {
                return Err("rocket: tensor is mapped");
            }
            (ctx.domain, tensor.pa, tensor.dma_len)
        };
        let iova = self.iommu.map(domain, pa, dma_len, true)?;
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        let tensor =
            ctx.tensors.get_mut(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
        if tensor.iova.is_some() {
            let _ = self.iommu.unmap(domain, iova, dma_len);
            return Err("rocket: tensor is mapped");
        }
        tensor.iova = Some(iova);
        Ok(())
    }

    fn unmap_tensor_inner(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        let (domain, iova, dma_len) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: tensor is not owned by context")?;
            let tensor =
                ctx.tensors.get(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
            let Some(iova) = tensor.iova else {
                return Err("rocket: tensor is not mapped");
            };
            if self.tensor_in_use(ctx_id, tensor_id) {
                return Err("rocket: tensor is in use by a job");
            }
            (ctx.domain, iova, tensor.dma_len)
        };
        self.iommu.unmap(domain, iova, dma_len)?;
        let ctx = self.contexts.get_mut(&ctx_id).ok_or("rocket: no such context")?;
        if let Some(tensor) = ctx.tensors.get_mut(&tensor_id) {
            tensor.iova = None;
        }
        Ok(())
    }

    fn submit_inner(&mut self, ctx_id: u32, job: &NpuJobRequest) -> Result<u64> {
        let (desc, model_pa, model_len, tensor_syncs, linked_words) = {
            let ctx = self.contexts.get(&ctx_id).ok_or("rocket: no such context")?;
            if ctx.draining {
                return Err("rocket: context is draining");
            }
            if job.tensors.len() > self.config.max_job_tensors {
                return Err("rocket: too many job tensors");
            }
            let model =
                ctx.models.get(&job.model_id).ok_or("rocket: model is not owned by context")?;
            let Some(image) = model.image.as_ref() else {
                return Err("rocket: model is not loaded");
            };
            if model.loaded_len != model.size || model.tasks.is_empty() {
                return Err("rocket: model is not loaded");
            }
            let mut desc_tensors = Vec::with_capacity(job.tensors.len());
            let mut tensor_iovas = BTreeMap::new();
            let mut syncs = Vec::with_capacity(job.tensors.len());
            for &tensor_id in &job.tensors {
                let tensor =
                    ctx.tensors.get(&tensor_id).ok_or("rocket: tensor is not owned by context")?;
                let Some(iova) = tensor.iova else {
                    return Err("rocket: tensor is not mapped");
                };
                desc_tensors.push(iova);
                tensor_iovas.insert(tensor_id, iova);
                syncs.push((tensor.pa, tensor.dma_len));
            }
            let linked_words = image.link(&tensor_iovas)?;
            let desc = RocketJobDesc { tasks: model.tasks.clone(), tensors: desc_tensors };
            desc.validate(self.config.max_tasks_per_job, self.config.max_job_tensors)?;
            (desc, model.pa, model.loaded_len as usize, syncs, linked_words)
        };
        for (pa, len) in tensor_syncs {
            self.dma.sync_for_device(pa, len);
        }
        self.dma.sync_for_device(model_pa, model_len);
        self.enqueue(ctx_id, desc, Some(job.model_id), job.tensors.clone(), linked_words)
    }

    fn fence_completed_inner(&mut self, ctx_id: u32, fence: u64) -> Result<bool> {
        self.fence_owned(ctx_id, fence)?;
        self.poll()?;
        let record = self.fences.get(&fence).ok_or("rocket: fence has not been emitted")?;
        match record.state {
            FenceState::Pending => Ok(false),
            FenceState::Completed => Ok(true),
            FenceState::Failed(message) => Err(message),
        }
    }

    fn wait_fence_inner(&mut self, ctx_id: u32, fence: u64) -> Result<()> {
        self.fence_owned(ctx_id, fence)?;
        for _ in 0..2_000_000usize {
            match self.fence_completed_inner(ctx_id, fence)? {
                true => return Ok(()),
                false => self.platform.delay_us(10),
            }
        }
        Err("rocket: fence wait timed out")
    }

    fn drain_context_inner(&mut self, ctx_id: u32) -> Result<()> {
        if !self.contexts.contains_key(&ctx_id) {
            self.stats.contexts_drained += 1;
            return Ok(());
        }
        let mut cancelled = 0usize;
        let mut remaining = VecDeque::new();
        while let Some(job) = self.queue.pop_front() {
            if job.ctx_id == ctx_id {
                self.fail_job(job, "rocket: job cancelled");
                cancelled += 1;
            } else {
                remaining.push_back(job);
            }
        }
        self.queue = remaining;
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.draining = true;
        }
        let mut reset_error = None;
        for core in 0..self.cores.len() {
            if self.cores[core]
                .in_flight
                .as_ref()
                .is_none_or(|in_flight| in_flight.job.ctx_id != ctx_id)
            {
                continue;
            }
            self.regs.write32(core, RocketBlock::Pc, PC_OPERATION_ENABLE, 0);
            self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_MASK, 0);
            self.regs.write32(core, RocketBlock::Pc, PC_INTERRUPT_CLEAR, ROCKET_PC_INTERRUPT_ALL);
            let _ = self.iommu.detach(core);
            if let Some(in_flight) = self.cores[core].in_flight.take() {
                self.fail_job(in_flight.job, "rocket: job cancelled");
                cancelled += 1;
            }
            if let Err(err) = self.reset_core(core) {
                self.cores[core].broken = true;
                if reset_error.is_none() {
                    reset_error = Some(err);
                }
            }
        }
        self.dispatch();
        self.stats.contexts_drained += 1;
        if cancelled > 0 {
            self.stats.contexts_cancelled += 1;
        }
        self.maybe_retire_context(ctx_id);
        match reset_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

fn in_flight_task(in_flight: &InFlightJob, task_idx: usize) -> Option<RocketTask> {
    in_flight.job.desc.tasks.get(task_idx).copied()
}

impl<R: RocketRegs, D: RocketDma, I: RocketIommu, P: RocketPlatform> NpuBackend
    for RocketNpu<R, D, I, P>
{
    fn info(&mut self) -> Result<NpuInfo> {
        Ok(NpuInfo {
            cores: self.live_core_count() as u32,
            max_model_bytes: self.config.max_model_bytes,
            max_tensor_bytes: self.config.max_tensor_bytes,
        })
    }

    fn stats(&mut self) -> NpuStats {
        self.stats
    }

    fn create_model(&mut self, ctx_id: u32, model_id: u32, size: u64) -> Result<()> {
        self.create_model_inner(ctx_id, model_id, size)
    }

    fn load_model(&mut self, ctx_id: u32, model_id: u32, data: &[u8]) -> Result<()> {
        self.load_model_inner(ctx_id, model_id, data)
    }

    fn unload_model(&mut self, ctx_id: u32, model_id: u32) -> Result<()> {
        self.unload_model_inner(ctx_id, model_id)
    }

    fn alloc_tensor(&mut self, ctx_id: u32, tensor_id: u32, bytes: u64) -> Result<()> {
        self.alloc_tensor_inner(ctx_id, tensor_id, bytes)
    }

    fn free_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.free_tensor_inner(ctx_id, tensor_id)
    }

    fn write_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        self.write_tensor_inner(ctx_id, tensor_id, offset, data)
    }

    fn read_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        self.read_tensor_inner(ctx_id, tensor_id, offset, out)
    }

    fn map_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.map_tensor_inner(ctx_id, tensor_id)
    }

    fn unmap_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> Result<()> {
        self.unmap_tensor_inner(ctx_id, tensor_id)
    }

    fn submit(&mut self, ctx_id: u32, job: &NpuJobRequest) -> Result<u64> {
        self.submit_inner(ctx_id, job)
    }

    fn fence_completed(&mut self, ctx_id: u32, fence: u64) -> Result<bool> {
        self.fence_completed_inner(ctx_id, fence)
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> Result<()> {
        self.wait_fence_inner(ctx_id, fence)
    }

    fn drain_context(&mut self, ctx_id: u32) -> Result<()> {
        self.drain_context_inner(ctx_id)
    }
}
