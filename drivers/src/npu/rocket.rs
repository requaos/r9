//! Portable RK3588/RK3588S Rocket NPU core.
//!
//! Register layout and job submission derived from mainline Linux
//! `drivers/accel/rocket/{rocket_registers.h,rocket_core.c,rocket_job.c,rocket_gem.c,rocket_drv.c}`
//! and the `rockchip,rk3588-rknn-core` device-tree binding (PC/CNA/CORE blocks
//! at <base>+0x0/+0x1000/+0x3000 for the three cores at 0xfdab0000, 0xfdac0000
//! and 0xfdad0000).

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use port::Result;
use port::devnpu::{NpuBackend, NpuInfo, NpuJobRequest, NpuStats};
use port::fdt::RegBlock;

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

// CNA/CORE block offsets relative to their mapped block base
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
pub const ROCKET_EXTRA_CORE_BIT: u32 = 0x1000_0000;

// Job descriptor limits from rocket_job.c.
pub const ROCKET_REGCMD_ALIGN: u64 = 16;
pub const ROCKET_MAX_REGCMDS: u32 =
    (PC_REGISTER_AMOUNTS_PC_DATA_AMOUNT_MASK + 1) * 2;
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
        Err("rocket: not implemented")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RocketJobDesc {
    pub tasks: Vec<RocketTask>,
    pub tensors: Vec<u64>,
}

impl RocketJobDesc {
    pub fn validate(&self, _max_tasks: usize, _max_tensors: usize) -> Result<()> {
        Err("rocket: not implemented")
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
    pub fn from_accel(_inventory: &AcceleratorInventory) -> Result<Self> {
        Err("rocket: not implemented")
    }
}

#[derive(Clone, Debug)]
pub struct IovaSpace {
    total_pages: u64,
    next_page: u64,
    free: Vec<(u64, u64)>,
}

impl IovaSpace {
    pub fn new(total_pages: u64) -> Self {
        Self { total_pages, next_page: 1, free: Vec::new() }
    }

    pub fn alloc(&mut self, _pages: u64) -> Result<u64> {
        Err("rocket: not implemented")
    }

    pub fn free(&mut self, _iova: u64, _pages: u64) {
    }
}

pub struct RocketNpu<R, D, I, P> {
    _marker: core::marker::PhantomData<(R, D, I, P)>,
}

impl<R: RocketRegs, D: RocketDma, I: RocketIommu, P: RocketPlatform> RocketNpu<R, D, I, P> {
    pub fn new(_regs: R, _dma: D, _iommu: I, _platform: P, _config: RocketConfig) -> Result<Self> {
        Err("rocket: not implemented")
    }

    pub fn live_core_count(&self) -> usize {
        0
    }

    pub fn core_version(&self, _core: usize) -> Option<u32> {
        None
    }

    pub fn submit_job_desc(&mut self, _ctx_id: u32, _desc: RocketJobDesc) -> Result<u64> {
        Err("rocket: not implemented")
    }

    pub fn handle_irq(&mut self, _core: usize) -> RocketIrqStatus {
        RocketIrqStatus::NotMine
    }

    pub fn poll(&mut self) -> Result<()> {
        Err("rocket: not implemented")
    }
}

impl<R: RocketRegs, D: RocketDma, I: RocketIommu, P: RocketPlatform> NpuBackend
    for RocketNpu<R, D, I, P>
{
    fn info(&mut self) -> Result<NpuInfo> {
        Err("rocket: not implemented")
    }

    fn stats(&mut self) -> NpuStats {
        NpuStats::default()
    }

    fn create_model(&mut self, _ctx_id: u32, _model_id: u32, _size: u64) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn load_model(&mut self, _ctx_id: u32, _model_id: u32, _data: &[u8]) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn unload_model(&mut self, _ctx_id: u32, _model_id: u32) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn alloc_tensor(&mut self, _ctx_id: u32, _tensor_id: u32, _bytes: u64) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn free_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn write_tensor(
        &mut self,
        _ctx_id: u32,
        _tensor_id: u32,
        _offset: u64,
        _data: &[u8],
    ) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn read_tensor(
        &mut self,
        _ctx_id: u32,
        _tensor_id: u32,
        _offset: u64,
        _out: &mut [u8],
    ) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn map_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn unmap_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn submit(&mut self, _ctx_id: u32, _job: &NpuJobRequest) -> Result<u64> {
        Err("rocket: not implemented")
    }

    fn fence_completed(&mut self, _ctx_id: u32, _fence: u64) -> Result<bool> {
        Err("rocket: not implemented")
    }

    fn wait_fence(&mut self, _ctx_id: u32, _fence: u64) -> Result<()> {
        Err("rocket: not implemented")
    }

    fn drain_context(&mut self, _ctx_id: u32) -> Result<()> {
        Err("rocket: not implemented")
    }
}
