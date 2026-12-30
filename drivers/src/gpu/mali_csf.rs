//! Mali-G610 (Valhall v10) Panthor CSF command-stream core and `#G/mali` backend.
//!
//! Register and firmware-interface layouts follow mainline Linux
//! `drivers/gpu/drm/panthor/panthor_fw.h`, `panthor_fw.c`, `panthor_sched.c`
//! and `panthor_fw_regs.h`; the 64-bit job instructions in the ring buffer are
//! Valhall v10 CSF instructions (`MOVE48`, `MOVE32`, `WAIT`, `FLUSH_CACHE2`,
//! `CALL`, `SYNC_ADD64`, `ERROR_BARRIER`).  All hardware access is through
//! the safe [`MaliMmio`], [`MaliDma`] and [`MaliPlatform`] traits.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::devgpu::{MaliBackend, MaliInfo, MaliStats};
use port::Result;

use super::mali::{
    csf_iface_version, gpu_l2_power_on, gpu_set_coherency, gpu_soft_reset,
    validate_csf_firmware_with_digest, CsfFirmware, MaliDma, MaliGpuInfo, MaliMmio, MaliPageTables,
    MaliPlatform, DEFAULT_POLL_LIMIT, ERR_GPU_ARCH, GPU_COHERENCY_NONE, GPU_FAULT_ADDR,
    GPU_FAULT_STATUS, GPU_INT_CLEAR, GPU_INT_MASK, GPU_INT_RAWSTAT, GPU_IRQ_CLEAN_CACHES_COMPLETED,
    GPU_IRQ_FAULT, GPU_IRQ_PROTM_FAULT, GPU_IRQ_RESET_COMPLETED, GPU_STATUS, JOB_INT_CLEAR,
    JOB_INT_GLOBAL_IF, JOB_INT_MASK, JOB_INT_RAWSTAT, MCU_CONTROL, MCU_CONTROL_AUTO,
    MCU_CONTROL_DISABLE, MCU_STATUS, MCU_STATUS_ENABLED, MCU_STATUS_FATAL, MCU_STATUS_HALT,
    MMU_INT_CLEAR, MMU_INT_RAWSTAT, MMU_INT_STAT, CSF_GROUP_CONTROL_OFFSET,
    CSF_MCU_SHARED_REGION_START,
    CSF_STREAM_CONTROL_OFFSET, CSF_UNPRESERVED_REG_COUNT, MAX_CS_PER_CSG, MAX_CSGS,
    MIN_CS_PER_CSG, MIN_CSGS,
};
use super::mali_mmu::{
    AS_FAULTADDRESS, AS_FAULTSTATUS, AS_MEMATTR, AS_STATUS, AS_TRANSCFG, AS_TRANSTAB, MaliMmu,
    MaliVm, MmuConfig, MmuFault, MmuPerms, MALI_MMU_PAGE_SIZE, MALI_MMU_PAGE_SIZE_U64,
};

// ---------------------------------------------------------------------------
// CSF firmware interface layouts (panthor_fw.h).
// ---------------------------------------------------------------------------

pub const CSF_IFACE_VERSION_4_0_0: u32 = csf_iface_version(4, 0, 0);
pub const CSF_IFACE_VERSION_4_1_0: u32 = csf_iface_version(4, 1, 0);

pub const CSF_GLB_CONTROL_VERSION: u32 = 0x00;
pub const CSF_GLB_CONTROL_FEATURES: u32 = 0x04;
pub const CSF_GLB_CONTROL_INPUT_VA: u32 = 0x08;
pub const CSF_GLB_CONTROL_OUTPUT_VA: u32 = 0x0c;
pub const CSF_GLB_CONTROL_GROUP_NUM: u32 = 0x10;
pub const CSF_GLB_CONTROL_GROUP_STRIDE: u32 = 0x14;
pub const CSF_GLB_CONTROL_PERFCNT_SIZE: u32 = 0x18;
pub const CSF_GLB_CONTROL_INSTR_FEATURES: u32 = 0x1c;
pub const CSF_GLB_CONTROL_SIZE: u32 = 0x20;

pub const CSF_GLB_INPUT_REQ: u32 = 0x00;
pub const CSF_GLB_INPUT_ACK_IRQ_MASK: u32 = 0x04;
pub const CSF_GLB_INPUT_DOORBELL_REQ: u32 = 0x08;
pub const CSF_GLB_INPUT_PROGRESS_TIMER: u32 = 0x10;
pub const CSF_GLB_INPUT_POWEROFF_TIMER: u32 = 0x14;
pub const CSF_GLB_INPUT_CORE_EN_MASK: u32 = 0x18;
pub const CSF_GLB_INPUT_IDLE_TIMER: u32 = 0x80;
pub const CSF_GLB_INPUT_SIZE: u32 = 0x88;

pub const CSF_GLB_OUTPUT_ACK: u32 = 0x00;
pub const CSF_GLB_OUTPUT_DOORBELL_ACK: u32 = 0x08;
pub const CSF_GLB_OUTPUT_HALT_STATUS: u32 = 0x10;
pub const CSF_GLB_OUTPUT_PERFCNT_STATUS: u32 = 0x14;
pub const CSF_GLB_OUTPUT_PERFCNT_INSERT: u32 = 0x18;
pub const CSF_GLB_OUTPUT_SIZE: u32 = 0x1c;

pub const CSF_CSG_CONTROL_FEATURES: u32 = 0x00;
pub const CSF_CSG_CONTROL_INPUT_VA: u32 = 0x04;
pub const CSF_CSG_CONTROL_OUTPUT_VA: u32 = 0x08;
pub const CSF_CSG_CONTROL_SUSPEND_SIZE: u32 = 0x0c;
pub const CSF_CSG_CONTROL_PROTM_SUSPEND_SIZE: u32 = 0x10;
pub const CSF_CSG_CONTROL_STREAM_NUM: u32 = 0x14;
pub const CSF_CSG_CONTROL_STREAM_STRIDE: u32 = 0x18;
pub const CSF_CSG_CONTROL_SIZE: u32 = 0x1c;

pub const CSF_CSG_INPUT_REQ: u32 = 0x00;
pub const CSF_CSG_INPUT_ACK_IRQ_MASK: u32 = 0x04;
pub const CSF_CSG_INPUT_DOORBELL_REQ: u32 = 0x08;
pub const CSF_CSG_INPUT_CS_IRQ_ACK: u32 = 0x0c;
pub const CSF_CSG_INPUT_ALLOW_COMPUTE: u32 = 0x20;
pub const CSF_CSG_INPUT_ALLOW_FRAGMENT: u32 = 0x28;
pub const CSF_CSG_INPUT_ALLOW_OTHER: u32 = 0x30;
pub const CSF_CSG_INPUT_ENDPOINT_REQ: u32 = 0x34;
pub const CSF_CSG_INPUT_ENDPOINT_REQ2: u32 = 0x38;
pub const CSF_CSG_INPUT_SUSPEND_BUF: u32 = 0x40;
pub const CSF_CSG_INPUT_PROTM_SUSPEND_BUF: u32 = 0x48;
pub const CSF_CSG_INPUT_CONFIG: u32 = 0x50;
pub const CSF_CSG_INPUT_ITER_TRACE_CONFIG: u32 = 0x54;
pub const CSF_CSG_INPUT_SIZE: u32 = 0x58;

pub const CSF_CSG_OUTPUT_ACK: u32 = 0x00;
pub const CSF_CSG_OUTPUT_DOORBELL_ACK: u32 = 0x08;
pub const CSF_CSG_OUTPUT_CS_IRQ_REQ: u32 = 0x0c;
pub const CSF_CSG_OUTPUT_STATUS_ENDPOINT_CURRENT: u32 = 0x10;
pub const CSF_CSG_OUTPUT_STATUS_ENDPOINT_REQ: u32 = 0x14;
pub const CSF_CSG_OUTPUT_STATUS_STATE: u32 = 0x18;
pub const CSF_CSG_OUTPUT_RESOURCE_DEP: u32 = 0x1c;
pub const CSF_CSG_OUTPUT_SIZE: u32 = 0x20;

pub const CSF_CS_CONTROL_FEATURES: u32 = 0x00;
pub const CSF_CS_CONTROL_INPUT_VA: u32 = 0x04;
pub const CSF_CS_CONTROL_OUTPUT_VA: u32 = 0x08;
pub const CSF_CS_CONTROL_SIZE: u32 = 0x0c;

pub const CSF_CS_INPUT_REQ: u32 = 0x00;
pub const CSF_CS_INPUT_CONFIG: u32 = 0x04;
pub const CSF_CS_INPUT_ACK_IRQ_MASK: u32 = 0x0c;
pub const CSF_CS_INPUT_RINGBUF_BASE: u32 = 0x10;
pub const CSF_CS_INPUT_RINGBUF_SIZE: u32 = 0x18;
pub const CSF_CS_INPUT_HEAP_START: u32 = 0x20;
pub const CSF_CS_INPUT_HEAP_END: u32 = 0x28;
pub const CSF_CS_INPUT_RINGBUF_INPUT: u32 = 0x30;
pub const CSF_CS_INPUT_RINGBUF_OUTPUT: u32 = 0x38;
pub const CSF_CS_INPUT_INSTR_CONFIG: u32 = 0x40;
pub const CSF_CS_INPUT_INSTRBUF_SIZE: u32 = 0x44;
pub const CSF_CS_INPUT_INSTRBUF_BASE: u32 = 0x48;
pub const CSF_CS_INPUT_INSTRBUF_OFFSET_PTR: u32 = 0x50;
pub const CSF_CS_INPUT_SIZE: u32 = 0x58;

pub const CSF_CS_OUTPUT_ACK: u32 = 0x00;
pub const CSF_CS_OUTPUT_STATUS_CMD_PTR: u32 = 0x40;
pub const CSF_CS_OUTPUT_STATUS_WAIT: u32 = 0x48;
pub const CSF_CS_OUTPUT_STATUS_BLOCKED_REASON: u32 = 0x60;
pub const CSF_CS_OUTPUT_FAULT: u32 = 0x80;
pub const CSF_CS_OUTPUT_FATAL: u32 = 0x84;
pub const CSF_CS_OUTPUT_FAULT_INFO: u32 = 0x88;
pub const CSF_CS_OUTPUT_FATAL_INFO: u32 = 0x90;
pub const CSF_CS_OUTPUT_HEAP_VT_START: u32 = 0xc0;
pub const CSF_CS_OUTPUT_HEAP_VT_END: u32 = 0xc4;
pub const CSF_CS_OUTPUT_HEAP_FRAG_END: u32 = 0xcc;
pub const CSF_CS_OUTPUT_HEAP_ADDRESS: u32 = 0xd0;
pub const CSF_CS_OUTPUT_SIZE: u32 = 0xd8;

pub const CS_INPUT_REQ: u32 = CSF_CS_INPUT_REQ;
pub const CS_INPUT_RINGBUF_BASE: u32 = CSF_CS_INPUT_RINGBUF_BASE;
pub const CS_INPUT_RINGBUF_SIZE: u32 = CSF_CS_INPUT_RINGBUF_SIZE;
pub const CS_INPUT_RINGBUF_INPUT: u32 = CSF_CS_INPUT_RINGBUF_INPUT;
pub const CS_INPUT_RINGBUF_OUTPUT: u32 = CSF_CS_INPUT_RINGBUF_OUTPUT;
pub const CS_OUTPUT_ACK: u32 = CSF_CS_OUTPUT_ACK;
pub const RINGBUF_INPUT_INSERT: u32 = 0x0;
pub const RINGBUF_INPUT_EXTRACT: u32 = 0x8;
pub const RINGBUF_OUTPUT_EXTRACT: u32 = 0x0;
pub const RINGBUF_OUTPUT_ACTIVE: u32 = 0x8;

// CSF state/request bits (panthor_fw.h).
pub const CS_STATE_MASK: u32 = 0x7;
pub const CS_STATE_STOP: u32 = 0;
pub const CS_STATE_START: u32 = 1;
pub const CS_EXTRACT_EVENT: u32 = 1 << 4;
pub const CS_IDLE_SYNC_WAIT: u32 = 1 << 8;
pub const CS_IDLE_PROTM_PENDING: u32 = 1 << 9;
pub const CS_IDLE_EMPTY: u32 = 1 << 10;
pub const CS_IDLE_RESOURCE_REQ: u32 = 1 << 11;
pub const CS_TILER_OOM: u32 = 1 << 26;
pub const CS_PROTM_PENDING: u32 = 1 << 27;
pub const CS_FATAL: u32 = 1 << 30;
pub const CS_FAULT: u32 = 1 << 31;
pub const CS_REQ_MASK: u32 = CS_STATE_MASK
    | CS_EXTRACT_EVENT
    | CS_IDLE_SYNC_WAIT
    | CS_IDLE_PROTM_PENDING
    | CS_IDLE_EMPTY
    | CS_IDLE_RESOURCE_REQ;
pub const CS_EVT_MASK: u32 = CS_TILER_OOM | CS_PROTM_PENDING | CS_FATAL | CS_FAULT;

pub const CSG_STATE_MASK: u32 = 0x7;
pub const CSG_STATE_TERMINATE: u32 = 0;
pub const CSG_STATE_START: u32 = 1;
pub const CSG_STATE_SUSPEND: u32 = 2;
pub const CSG_STATE_RESUME: u32 = 3;
pub const CSG_ENDPOINT_CONFIG: u32 = 1 << 4;
pub const CSG_STATUS_UPDATE: u32 = 1 << 5;
pub const CSG_SYNC_UPDATE: u32 = 1 << 28;
pub const CSG_IDLE: u32 = 1 << 29;
pub const CSG_DOORBELL: u32 = 1 << 30;
pub const CSG_PROGRESS_TIMER_EVENT: u32 = 1 << 31;
pub const CSG_REQ_MASK: u32 = CSG_STATE_MASK | CSG_ENDPOINT_CONFIG | CSG_STATUS_UPDATE;
pub const CSG_EVT_MASK: u32 = CSG_SYNC_UPDATE | CSG_IDLE | CSG_PROGRESS_TIMER_EVENT;

pub const fn cs_config_priority(prio: u32) -> u32 {
    prio & 0xf
}

pub const fn cs_config_doorbell(doorbell: u32) -> u32 {
    (doorbell << 8) & 0xf00
}

pub const fn cs_config(prio: u32, doorbell: u32) -> u32 {
    cs_config_priority(prio) | cs_config_doorbell(doorbell)
}

pub const fn csg_ep_req_compute(cores: u32) -> u32 {
    cores & 0xff
}

pub const fn csg_ep_req_fragment(cores: u32) -> u32 {
    (cores << 8) & 0xff00
}

pub const fn csg_ep_req_tiler(cores: u32) -> u32 {
    (cores << 16) & 0xf_0000
}

pub const fn csg_ep_req_priority(prio: u32) -> u32 {
    (prio << 28) & 0xf000_0000
}

pub const fn cs_features_work_regs(features: u32) -> u32 {
    (features & 0xff) + 1
}

pub const fn cs_features_scoreboards(features: u32) -> u32 {
    (features >> 8) & 0xff
}

pub const CS_FEATURES_COMPUTE: u32 = 1 << 16;
pub const CS_FEATURES_FRAGMENT: u32 = 1 << 17;
pub const CS_FEATURES_TILER: u32 = 1 << 18;

// Global request bits (panthor_fw.h).
pub const GLB_HALT: u32 = 1 << 0;
pub const GLB_CFG_PROGRESS_TIMER: u32 = 1 << 1;
pub const GLB_CFG_ALLOC_EN: u32 = 1 << 2;
pub const GLB_CFG_POWEROFF_TIMER: u32 = 1 << 3;
pub const GLB_PROTM_ENTER: u32 = 1 << 4;
pub const GLB_PERFCNT_EN: u32 = 1 << 5;
pub const GLB_PERFCNT_SAMPLE: u32 = 1 << 6;
pub const GLB_COUNTER_EN: u32 = 1 << 7;
pub const GLB_PING: u32 = 1 << 8;
pub const GLB_FWCFG_UPDATE: u32 = 1 << 9;
pub const GLB_IDLE_EN: u32 = 1 << 10;
pub const GLB_STATE_MASK: u32 = 0x7000;
pub const GLB_STATE_ACTIVE: u32 = 0;
pub const GLB_STATE_HALT: u32 = 1;
pub const GLB_STATE_SLEEP: u32 = 2;
pub const GLB_STATE_SUSPEND: u32 = 3;
pub const GLB_IDLE: u32 = 1 << 26;
pub const GLB_REQ_MASK: u32 = 0x7ff;
pub const GLB_EVT_MASK: u32 = 0x07f0_0000;
pub const GLB_TIMER_SOURCE_GPU_COUNTER: u32 = 1 << 31;

pub const fn glb_state(state: u32) -> u32 {
    (state << 12) & GLB_STATE_MASK
}

// ---------------------------------------------------------------------------
// Limits and error strings.
// ---------------------------------------------------------------------------

pub const QUEUE_RING_SIZE: usize = 4096;
pub const QUEUE_RING_PAGES: usize = QUEUE_RING_SIZE / MALI_MMU_PAGE_SIZE;
pub const QUEUE_IFACE_PAGES: usize = 2; // input at +0, output at +4096
pub const QUEUE_SYNC_PAGES: usize = 1;
pub const MAX_PENDING_JOBS: usize = 64;
pub const MAX_MALI_COMMAND_BYTES: usize = 64 * 1024;
pub const MAX_BLOB_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_BLOBS_PER_CTX: usize = 128;
pub const WAIT_POLL_LIMIT: u32 = 256;
pub const PROGRESS_TIMEOUT_CYCLES: u64 = 5 * 500 * 1024 * 1024;
pub const PROGRESS_TIMEOUT_SCALE_SHIFT: u32 = 10;
pub const IDLE_HYSTERESIS_US: u32 = 800;
pub const PWROFF_HYSTERESIS_US: u32 = 10_000;

/// Convert a timeout in microseconds to the firmware's timer register units
/// (1024-cycle ticks of the 24 MHz arch timer).
pub const fn glb_timer_ticks(us: u32) -> u32 {
    let cycles = (us as u64) * 24_000_000;
    let unit = 1_000_000u64 << 10;
    ((cycles + unit - 1) / unit) as u32
}

pub const ERR_NOT_BOOTED: &str = "mali: device not booted";
pub const ERR_FW_BOOT_TIMEOUT: &str = "mali: firmware boot timeout";
pub const ERR_FW_BOOT_FAILED: &str = "mali: firmware boot failed";
pub const ERR_FW_IFACE: &str = "mali: firmware interface invalid";
pub const ERR_ALREADY_BOOTED: &str = "mali: device already booted";
pub const ERR_FW_CSG_ACK_TIMEOUT: &str = "mali: firmware CSG ack timeout";
pub const ERR_FW_GLB_ACK_TIMEOUT: &str = "mali: firmware global ack timeout";
pub const ERR_CTX_ID: &str = "mali: invalid context id";
pub const ERR_NO_CTX: &str = "mali: no such context";
pub const ERR_NO_FREE_CSG: &str = "mali: no free CSG slot";
pub const ERR_RING_FULL: &str = "mali: queue ring full";
pub const ERR_FENCE_INVALID: &str = "mali: invalid fence";
pub const ERR_FENCE_ORDER: &str = "mali: fence must increase";
pub const ERR_FENCE_LIMIT: &str = "mali: too many pending fences";
pub const ERR_FENCE_TIMEOUT: &str = "mali: fence timeout";
pub const ERR_FENCE_NOT_EMITTED: &str = "mali: fence has not been emitted";
pub const ERR_CTX_RECREATE: &str = "mali: context requires recreation";
pub const ERR_CTX_DRAINED: &str = "mali: context drained";
pub const ERR_CTX_FAULTED: &str = "mali: context faulted";
pub const ERR_BLOB_SLOT: &str = "mali: blob slot invalid or in use";
pub const ERR_BLOB_SIZE: &str = "mali: blob size out of range";
pub const ERR_NO_BLOB: &str = "mali: no such blob";
pub const ERR_CMD_SIZE: &str = "mali: bad command size";

// ---------------------------------------------------------------------------
// Valhall v10 CSF instruction encoding (v10.xml CS structs).
// ---------------------------------------------------------------------------

pub const CS_OPCODE_SHIFT: u32 = 56;
pub const CS_OP_NOP: u8 = 0;
pub const CS_OP_MOVE48: u8 = 1;
pub const CS_OP_MOVE32: u8 = 2;
pub const CS_OP_WAIT: u8 = 3;
pub const CS_OP_RUN_COMPUTE: u8 = 4;
pub const CS_OP_RUN_TILING: u8 = 5;
pub const CS_OP_RUN_IDVS: u8 = 6;
pub const CS_OP_RUN_FRAGMENT: u8 = 7;
pub const CS_OP_RUN_FULLSCREEN: u8 = 8;
pub const CS_OP_FINISH_TILING: u8 = 9;
pub const CS_OP_FINISH_FRAGMENT: u8 = 11;
pub const CS_OP_CALL: u8 = 32;
pub const CS_OP_FLUSH_CACHE2: u8 = 36;
pub const CS_OP_STORE_STATE: u8 = 40;
pub const CS_OP_ERROR_BARRIER: u8 = 47;
pub const CS_OP_SYNC_ADD64: u8 = 51;
pub const CS_OP_SYNC_SET64: u8 = 52;
pub const CS_OP_SYNC_WAIT64: u8 = 53;

pub const NUM_INSTRS_PER_CACHE_LINE: usize = 8;
pub const JOB_RING_INSTRS: usize = 16;
pub const JOB_RING_BYTES: usize = JOB_RING_INSTRS * 8;

pub const fn cs_nop() -> u64 {
    (CS_OP_NOP as u64) << CS_OPCODE_SHIFT
}

pub const fn cs_move48(dest: u8, imm: u64) -> u64 {
    (imm & 0x0000_ffff_ffff_ffff) | ((dest as u64) << 48) | ((CS_OP_MOVE48 as u64) << 56)
}

pub const fn cs_move32(dest: u8, imm: u32) -> u64 {
    (imm as u64) | ((dest as u64) << 48) | ((CS_OP_MOVE32 as u64) << 56)
}

pub const fn cs_wait(wait_mask: u16, progress_increment: bool) -> u64 {
    ((wait_mask as u64) << 16)
        | ((progress_increment as u64) << 32)
        | ((CS_OP_WAIT as u64) << 56)
}

pub const fn cs_call(addr_reg: u8, len_reg: u8) -> u64 {
    ((len_reg as u64) << 32)
        | ((addr_reg as u64) << 40)
        | ((CS_OP_CALL as u64) << 56)
}

pub const fn cs_flush_cache2(
    l2: u8,
    lsc: u8,
    other: u8,
    wait_mask: u16,
    latest_flush_reg: u8,
    signal_slot: u8,
) -> u64 {
    ((l2 as u64) & 0xf)
        | (((lsc as u64) & 0xf) << 4)
        | (((other as u64) & 0xf) << 8)
        | ((wait_mask as u64) << 16)
        | (((latest_flush_reg as u64) & 0xff) << 40)
        | (((signal_slot as u64) & 0xf) << 48)
        | ((CS_OP_FLUSH_CACHE2 as u64) << 56)
}

pub const fn cs_sync_add64(
    scope: u8,
    error_propagate: bool,
    wait_mask: u16,
    data_reg: u8,
    addr_reg: u8,
    signal_slot: u8,
) -> u64 {
    (error_propagate as u64)
        | (((scope as u64) & 0x3) << 1)
        | ((wait_mask as u64) << 16)
        | ((data_reg as u64) << 32)
        | ((addr_reg as u64) << 40)
        | (((signal_slot as u64) & 0xf) << 48)
        | ((CS_OP_SYNC_ADD64 as u64) << 56)
}

pub const fn cs_error_barrier() -> u64 {
    (CS_OP_ERROR_BARRIER as u64) << CS_OPCODE_SHIFT
}

pub const fn cs_run_fullscreen(
    dcd_select: u8,
    flags_override: u32,
    progress_increment: bool,
) -> u64 {
    ((flags_override as u64) & 0xffff_ffff)
        | ((progress_increment as u64) << 32)
        | ((dcd_select as u64) << 40)
        | ((CS_OP_RUN_FULLSCREEN as u64) << 56)
}

pub const fn cs_run_idvs(
    flags_override: u32,
    progress_increment: bool,
    malloc_enable: bool,
    draw_id: u8,
) -> u64 {
    ((flags_override as u64) & 0xffff_ffff)
        | ((progress_increment as u64) << 32)
        | ((malloc_enable as u64) << 33)
        | ((draw_id as u64) << 40)
        | ((CS_OP_RUN_IDVS as u64) << 56)
}

/// Encode the Panthor-style ring job that flushes caches and calls a CSF
/// command stream, then increments the 64-bit GPU timeline sync object.
pub fn encode_ring_job(
    addr_reg: u8,
    val_reg: u8,
    cs_va: u64,
    cs_size: u32,
    sync_va: u64,
    last_flush: u32,
    waitall_mask: u16,
) -> [u64; JOB_RING_INSTRS] {
    let mut words = [0u64; JOB_RING_INSTRS];
    words[0] = cs_move32(val_reg, last_flush);
    words[1] = cs_flush_cache2(3, 3, 2, 0, val_reg, 0);
    words[2] = cs_move48(addr_reg, cs_va);
    words[3] = cs_move32(val_reg, cs_size);
    words[4] = cs_wait(1, false);
    words[5] = cs_call(addr_reg, val_reg);
    words[6] = cs_move48(addr_reg, sync_va);
    words[7] = cs_move48(val_reg, 1);
    words[8] = cs_wait(waitall_mask, false);
    words[9] = cs_sync_add64(0, true, 0, val_reg, addr_reg, 0);
    words[10] = cs_error_barrier();
    words
}

fn scoreboard_mask(scoreboards: u32) -> u16 {
    if scoreboards == 0 {
        0
    } else if scoreboards >= 16 {
        u16::MAX
    } else {
        ((1u32 << scoreboards) - 1) as u16
    }
}

// ---------------------------------------------------------------------------
// Firmware layout / interface descriptors.
// ---------------------------------------------------------------------------

struct FwSectionOwned {
    flags: u32,
    va_start: u32,
    va_end: u32,
    data: Vec<u8>,
    shared: bool,
}

struct FwLayout {
    sections: Vec<FwSectionOwned>,
    shared_index: usize,
}

impl FwLayout {
    fn from_parsed(fw: &CsfFirmware<'_>) -> Self {
        let sections = fw
            .sections
            .iter()
            .map(|sec| FwSectionOwned {
                flags: sec.flags,
                va_start: sec.va_start,
                va_end: sec.va_end,
                data: sec.data.to_vec(),
                shared: sec.is_shared(),
            })
            .collect();
        Self { sections, shared_index: fw.shared_index }
    }
}

#[derive(Clone, Copy)]
struct McuSection {
    va_start: u32,
    va_end: u32,
    phys: u64,
    pages: usize,
}

impl McuSection {
    fn size(&self) -> u32 {
        self.va_end - self.va_start
    }
}

#[derive(Clone, Copy)]
struct GlbIface {
    input_phys: u64,
    output_phys: u64,
    version: u32,
    group_num: u32,
}

#[derive(Clone, Copy)]
struct CsgIface {
    input_phys: u64,
    output_phys: u64,
    stream_num: u32,
    suspend_size: u32,
    protm_suspend_size: u32,
    suspend_phys: u64,
    suspend_pages: usize,
    suspend_va: u64,
    protm_suspend_phys: u64,
    protm_suspend_pages: usize,
    protm_suspend_va: u64,
}

#[derive(Clone, Copy)]
struct CsIface {
    input_phys: u64,
    output_phys: u64,
    work_regs: u32,
    scoreboards: u32,
}

// ---------------------------------------------------------------------------
// Per-context state.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Blob {
    phys: u64,
    pages: usize,
    size: u64,
    gpu_va: Option<u64>,
}

#[derive(Clone, Copy)]
struct InFlightJob {
    fence: u64,
    cs_phys: u64,
    cs_pages: usize,
    cs_va: u64,
    cs_size: u64,
    sync_target: u64,
}

struct QueueState {
    doorbell_id: u32,
    ring_phys: u64,
    ring_pages: usize,
    ring_size: usize,
    iface_phys: u64,
    iface_pages: usize,
    iface_va: u64,
    sync_phys: u64,
    sync_pages: usize,
    sync_va: u64,
    insert: u64,
    extract: u64,
    sync_target: u64,
    pending: VecDeque<InFlightJob>,
}

struct CtxRuntime {
    vm: MaliVm,
    as_id: u32,
    csg_id: u32,
    queue: QueueState,
}

struct Ctx {
    ctx_id: u32,
    runtime: Option<CtxRuntime>,
    blobs: BTreeMap<u32, Blob>,
    drained: bool,
    needs_recreate: bool,
    faulted: bool,
    last_fence: u64,
    retired_fence: u64,
}

impl Ctx {
    fn new(ctx_id: u32) -> Self {
        Self {
            ctx_id,
            runtime: None,
            blobs: BTreeMap::new(),
            drained: false,
            needs_recreate: false,
            faulted: false,
            last_fence: 0,
            retired_fence: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetReason {
    Manual,
    Timeout,
    Fault,
}

pub struct MaliCsf<M, D, P> {
    mmio: M,
    dma: D,
    platform: P,
    coherent: bool,
    info: Option<MaliGpuInfo>,
    mmu: Option<MaliMmu>,
    booted: bool,
    mcu_vm: Option<MaliVm>,
    mcu_sections: Vec<McuSection>,
    shared: Option<McuSection>,
    glb: Option<GlbIface>,
    csg_ifaces: Vec<CsgIface>,
    cs_ifaces: Vec<Vec<CsIface>>,
    csg_owner: Vec<Option<u32>>,
    contexts: BTreeMap<u32, Ctx>,
    stats: MaliStats,
    firmware: Vec<u8>,
    firmware_digest: [u8; 32],
    last_mmu_fault: Option<MmuFault>,
}

impl<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform> MaliCsf<M, D, P> {
    pub fn new(mmio: M, dma: D, platform: P) -> Self {
        Self {
            mmio,
            dma,
            platform,
            coherent: false,
            info: None,
            mmu: None,
            booted: false,
            mcu_vm: None,
            mcu_sections: Vec::new(),
            shared: None,
            glb: None,
            csg_ifaces: Vec::new(),
            cs_ifaces: Vec::new(),
            csg_owner: Vec::new(),
            contexts: BTreeMap::new(),
            stats: MaliStats::default(),
            firmware: Vec::new(),
            firmware_digest: [0u8; 32],
            last_mmu_fault: None,
        }
    }

    pub fn booted(&self) -> bool {
        self.booted
    }

    /// Flush the GPU's page-walk/TLB caches for `[va, va + size)` after a
    /// page-table update on an already-active address space.
    fn flush_as_region(&self, as_id: u32, va: u64, size: u64) -> Result<()> {
        let mmu = self.mmu.as_ref().ok_or(ERR_NOT_BOOTED)?;
        mmu.flush_region(&self.mmio, as_id, va, size)
    }

    pub fn group_count(&self) -> u32 {
        self.glb.map_or(0, |g| g.group_num)
    }

    pub fn streams_per_group(&self) -> u32 {
        self.csg_ifaces.first().map_or(0, |g| g.stream_num)
    }

    pub fn interface_version(&self) -> u32 {
        self.glb.map_or(0, |g| g.version)
    }

    pub fn stats_snapshot(&self) -> MaliStats {
        self.stats
    }

    pub fn last_mmu_fault(&self) -> Option<MmuFault> {
        self.last_mmu_fault
    }

    pub fn pending_jobs(&self, ctx_id: u32) -> usize {
        self.contexts
            .get(&ctx_id)
            .and_then(|c| c.runtime.as_ref())
            .map_or(0, |rt| rt.queue.pending.len())
    }

    /// Physical base address of a live context blob (for a display backend
    /// that scans out a GPU-rendered BO directly).
    pub fn blob_phys(&self, ctx_id: u32, slot: u32) -> Option<u64> {
        self.contexts.get(&ctx_id)?.blobs.get(&slot).map(|blob| blob.phys)
    }

    pub fn blob_va(&self, ctx_id: u32, slot: u32) -> Option<u64> {
        self.contexts.get(&ctx_id)?.blobs.get(&slot)?.gpu_va
    }

    /// Diagnostic snapshot of the first CS output: (blocked, wait, req_resource, fault, fatal).
    pub fn context_cs_status(&mut self, ctx_id: u32) -> Option<(u32, u32, u32, u32, u32)> {
        let csg_id = self
            .contexts
            .get(&ctx_id)?
            .runtime
            .as_ref()?
            .csg_id as usize;
        let output_phys = self.cs_ifaces.get(csg_id)?.first()?.output_phys;
        let blocked =
            mem_read_u32(&mut self.dma, output_phys, CSF_CS_OUTPUT_STATUS_BLOCKED_REASON).ok()?;
        let wait = mem_read_u32(&mut self.dma, output_phys, CSF_CS_OUTPUT_STATUS_WAIT).ok()?;
        let req_res = mem_read_u32(&mut self.dma, output_phys, 0x4c).ok()?;
        let fault = mem_read_u32(&mut self.dma, output_phys, CSF_CS_OUTPUT_FAULT).ok()?;
        let fatal = mem_read_u32(&mut self.dma, output_phys, CSF_CS_OUTPUT_FATAL).ok()?;
        Some((blocked, wait, req_res, fault, fatal))
    }

    pub fn context_needs_recreate(&self, ctx_id: u32) -> bool {
        self.contexts.get(&ctx_id).is_some_and(|c| c.needs_recreate)
    }

    pub fn active_contexts(&self) -> usize {
        self.contexts.values().filter(|c| c.runtime.is_some()).count()
    }

    /// Validate the firmware against the pinned size and SHA-256 before any
    /// platform or MMIO access.
    pub fn boot(&mut self, firmware: &[u8]) -> Result<()> {
        self.boot_with_digest(firmware, &super::mali::MALI_CSF_FIRMWARE_SHA256)
    }

    /// Boot with an explicit expected digest (host tests use synthetic
    /// firmware; production uses [`MaliCsf::boot`] with the pinned value).
    pub fn boot_with_digest(&mut self, firmware: &[u8], expected_digest: &[u8; 32]) -> Result<()> {
        if self.booted {
            return Err(ERR_ALREADY_BOOTED);
        }
        let layout = {
            let parsed = validate_csf_firmware_with_digest(firmware, expected_digest)?;
            FwLayout::from_parsed(&parsed)
        };
        self.firmware.clear();
        self.firmware.extend_from_slice(firmware);
        self.firmware_digest = *expected_digest;

        self.platform.enable_power()?;
        self.platform.enable_clocks()?;
        self.platform.deassert_resets()?;

        self.platform.debug_marker("mali: read gpu id\n");
        let info = MaliGpuInfo::read(&self.mmio)?;
        self.platform.debug_marker("mali: gpu id ok\n");
        if !info.gpu_id.is_g610() {
            return Err(ERR_GPU_ARCH);
        }
        gpu_set_coherency(&self.mmio, GPU_COHERENCY_NONE);
        self.platform.debug_marker("mali: l2 power\n");
        gpu_l2_power_on(&self.mmio, DEFAULT_POLL_LIMIT)?;
        self.platform.debug_marker("mali: l2 ok\n");
        let gpu_irq_mask = GPU_IRQ_FAULT
            | GPU_IRQ_PROTM_FAULT
            | GPU_IRQ_RESET_COMPLETED
            | GPU_IRQ_CLEAN_CACHES_COMPLETED;
        self.mmio.write32(GPU_INT_CLEAR, u32::MAX);
        self.mmio.write32(GPU_INT_MASK, gpu_irq_mask);
        self.info = Some(info);

        self.platform.debug_marker("mali: fw init\n");
        let fw_result = self.init_firmware(&layout);
        self.platform.debug_marker("mali: fw init returned\n");
        if let Err(err) = fw_result {
            self.teardown_mcu();
            return Err(err);
        }
        self.booted = true;
        Ok(())
    }

    fn teardown_mcu(&mut self) {
        if let Some(vm) = self.mcu_vm.take() {
            let mut vm = vm;
            let _ = vm.destroy(&mut self.dma);
        }
        for sec in self.mcu_sections.drain(..) {
            let _ = self.dma.free_pages(sec.phys, sec.pages);
        }
        for csg in self.csg_ifaces.drain(..) {
            if csg.suspend_pages > 0 {
                let _ = self.dma.free_pages(csg.suspend_phys, csg.suspend_pages);
            }
            if csg.protm_suspend_pages > 0 {
                let _ = self.dma.free_pages(csg.protm_suspend_phys, csg.protm_suspend_pages);
            }
        }
        self.shared = None;
        self.glb = None;
        self.cs_ifaces.clear();
        self.mmu = None;
    }

    fn init_firmware(&mut self, layout: &FwLayout) -> Result<()> {
        let info = self.info.ok_or(ERR_NOT_BOOTED)?;
        let config = MmuConfig::new(info.va_bits, info.pa_bits, self.coherent)?;
        self.platform.debug_u64("mali: va_bits ", u64::from(config.va_bits));
        self.platform.debug_u64("mali: pa_bits ", u64::from(config.pa_bits));
        self.platform.debug_u64("mali: memattr ", config.memattr());
        self.platform.debug_u64("mali: transcfg ", config.transcfg());
        self.platform.debug_marker("mali: fw mmu\n");
        let mmu = MaliMmu::new(config, info.as_present)?;
        self.platform.debug_marker("mali: fw vm\n");
        let mut mcu_vm = MaliVm::new_with_base(
            &mut self.dma,
            config,
            u64::from(CSF_MCU_SHARED_REGION_START),
        )?;
        self.platform.debug_marker("mali: fw sections\n");
        let mut sections: Vec<McuSection> = Vec::new();
        let mut shared_section: Option<McuSection> = None;
        for (idx, sec) in layout.sections.iter().enumerate() {
            let size = sec.va_end.checked_sub(sec.va_start).ok_or(ERR_FW_IFACE)?;
            if size == 0 || !size.is_multiple_of(MALI_MMU_PAGE_SIZE as u32) {
                return Err(ERR_FW_IFACE);
            }
            let pages = (size / MALI_MMU_PAGE_SIZE as u32) as usize;
            let phys = self.dma.alloc_pages(pages)?;
            if !sec.data.is_empty() {
                if sec.data.len() > size as usize {
                    let _ = self.dma.free_pages(phys, pages);
                    return Err(ERR_FW_IFACE);
                }
                self.dma.write(phys, 0, &sec.data)?;
                self.dma.sync_for_device(phys, sec.data.len());
            }
            let perms = MmuPerms::new(
                sec.flags & super::mali::CSF_FW_BINARY_IFACE_ENTRY_WR != 0,
                sec.flags & super::mali::CSF_FW_BINARY_IFACE_ENTRY_EX != 0,
                (sec.flags & super::mali::CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_MASK)
                    == super::mali::CSF_FW_BINARY_IFACE_ENTRY_CACHE_MODE_CACHED,
            );
            if let Err(err) =
                mcu_vm.map_pages(&mut self.dma, sec.va_start as u64, phys, size as u64, perms)
            {
                let _ = self.dma.free_pages(phys, pages);
                let _ = mcu_vm.destroy(&mut self.dma);
                for old in sections {
                    let _ = self.dma.free_pages(old.phys, old.pages);
                }
                return Err(err);
            }
            let mcu_sec = McuSection { va_start: sec.va_start, va_end: sec.va_end, phys, pages };
            if idx == layout.shared_index || sec.shared || sec.va_start == CSF_MCU_SHARED_REGION_START {
                shared_section = Some(mcu_sec);
            }
            sections.push(mcu_sec);
        }
        self.platform.debug_marker("mali: fw mapped\n");
        let shared = match shared_section {
            Some(s) => s,
            None => {
                let _ = mcu_vm.destroy(&mut self.dma);
                for old in sections {
                    let _ = self.dma.free_pages(old.phys, old.pages);
                }
                return Err(super::mali::ERR_FW_NO_SHARED);
            }
        };

        if let Err(err) = mmu.enable_as(&self.mmio, 0, mcu_vm.root()) {
            let _ = mcu_vm.destroy(&mut self.dma);
            for old in sections {
                let _ = self.dma.free_pages(old.phys, old.pages);
            }
            return Err(err);
        }

        self.platform.debug_marker("mali: fw mcu start\n");
        self.mmio.write32(JOB_INT_MASK, u32::MAX);
        self.mmio.write32(JOB_INT_CLEAR, u32::MAX);
        self.mmio.write32(MCU_CONTROL, MCU_CONTROL_AUTO);
        let mut booted_irq = false;
        for _ in 0..DEFAULT_POLL_LIMIT {
            if self.mmio.read32(JOB_INT_RAWSTAT) & JOB_INT_GLOBAL_IF != 0 {
                booted_irq = true;
                break;
            }
            self.platform.wait_us(1);
        }
        if !booted_irq {
            let status = self.mmio.read32(MCU_STATUS);
            let err = if status == MCU_STATUS_FATAL || status == MCU_STATUS_HALT {
                ERR_FW_BOOT_FAILED
            } else {
                ERR_FW_BOOT_TIMEOUT
            };
            let _ = mmu.disable_as(&self.mmio, 0);
            let _ = mcu_vm.destroy(&mut self.dma);
            for old in sections {
                let _ = self.dma.free_pages(old.phys, old.pages);
            }
            return Err(err);
        }
        self.platform.debug_marker("mali: fw mcu irq\n");
        let status = self.mmio.read32(MCU_STATUS);
        if status != MCU_STATUS_ENABLED {
            let _ = mmu.disable_as(&self.mmio, 0);
            let _ = mcu_vm.destroy(&mut self.dma);
            for old in sections {
                let _ = self.dma.free_pages(old.phys, old.pages);
            }
            return Err(ERR_FW_BOOT_FAILED);
        }
        self.mmio.write32(JOB_INT_CLEAR, JOB_INT_GLOBAL_IF);

        self.platform.debug_marker("mali: fw interfaces\n");
        let (glb, mut csg_ifaces, cs_ifaces) = match self.parse_interfaces(shared) {
            Ok(v) => v,
            Err(err) => {
                let _ = mcu_vm.destroy(&mut self.dma);
                for old in sections {
                    let _ = self.dma.free_pages(old.phys, old.pages);
                }
                return Err(err);
            }
        };
        if let Some(csg) = csg_ifaces.first() {
            self.platform.debug_u64("mali: suspend_size ", u64::from(csg.suspend_size));
            self.platform.debug_u64("mali: protm_size ", u64::from(csg.protm_suspend_size));
        }
        // The CSG start request names the per-group normal and protected-mode
        // suspend buffers in the firmware VM; firmware hangs without them.
        for csg in &mut csg_ifaces {
            let (suspend_phys, suspend_pages, suspend_va) =
                match alloc_mcu_buffer(&mut self.dma, &mut mcu_vm, csg.suspend_size) {
                    Ok(v) => v,
                    Err(err) => {
                        for done in csg_ifaces.iter() {
                            if done.suspend_pages > 0 {
                                let _ = self.dma.free_pages(done.suspend_phys, done.suspend_pages);
                            }
                            if done.protm_suspend_pages > 0 {
                                let _ = self
                                    .dma
                                    .free_pages(done.protm_suspend_phys, done.protm_suspend_pages);
                            }
                        }
                        let _ = mcu_vm.destroy(&mut self.dma);
                        for old in sections {
                            let _ = self.dma.free_pages(old.phys, old.pages);
                        }
                        return Err(err);
                    }
                };
            let (protm_suspend_phys, protm_suspend_pages, protm_suspend_va) =
                match alloc_mcu_buffer(&mut self.dma, &mut mcu_vm, csg.protm_suspend_size) {
                    Ok(v) => v,
                    Err(err) => {
                        if suspend_pages > 0 {
                            let _ = self.dma.free_pages(suspend_phys, suspend_pages);
                        }
                        for done in csg_ifaces.iter() {
                            if done.suspend_pages > 0 {
                                let _ = self.dma.free_pages(done.suspend_phys, done.suspend_pages);
                            }
                            if done.protm_suspend_pages > 0 {
                                let _ = self
                                    .dma
                                    .free_pages(done.protm_suspend_phys, done.protm_suspend_pages);
                            }
                        }
                        let _ = mcu_vm.destroy(&mut self.dma);
                        for old in sections {
                            let _ = self.dma.free_pages(old.phys, old.pages);
                        }
                        return Err(err);
                    }
                };
            csg.suspend_phys = suspend_phys;
            csg.suspend_pages = suspend_pages;
            csg.suspend_va = suspend_va;
            csg.protm_suspend_phys = protm_suspend_phys;
            csg.protm_suspend_pages = protm_suspend_pages;
            csg.protm_suspend_va = protm_suspend_va;
        }
        self.mcu_vm = Some(mcu_vm);
        self.mcu_sections = sections;
        self.shared = Some(shared);
        self.mmu = Some(mmu);
        self.glb = Some(glb);
        self.csg_ifaces = csg_ifaces;
        self.cs_ifaces = cs_ifaces;
        self.csg_owner = vec![None; glb.group_num as usize];
        // Suspend buffers were mapped into the live firmware VM after its AS
        // was first enabled; flush AS0 over their VA range so firmware sees them.
        let mut lo = u64::MAX;
        let mut hi = 0u64;
        for csg in &self.csg_ifaces {
            if csg.suspend_pages > 0 {
                lo = lo.min(csg.suspend_va);
                hi = hi.max(csg.suspend_va + (csg.suspend_pages * MALI_MMU_PAGE_SIZE) as u64);
            }
            if csg.protm_suspend_pages > 0 {
                lo = lo.min(csg.protm_suspend_va);
                hi = hi.max(
                    csg.protm_suspend_va + (csg.protm_suspend_pages * MALI_MMU_PAGE_SIZE) as u64,
                );
            }
        }
        if hi > lo {
            self.mmu
                .as_ref()
                .ok_or(ERR_NOT_BOOTED)?
                .flush_region(&self.mmio, 0, lo, hi - lo)?;
        }
        self.platform.debug_marker("mali: fw global iface\n");
        self.init_global_iface(glb, &info)?;
        self.platform.debug_marker("mali: fw done\n");
        Ok(())
    }

    fn parse_interfaces(&mut self, shared: McuSection) -> Result<(GlbIface, Vec<CsgIface>, Vec<Vec<CsIface>>)> {
        if shared.size() < CSF_GLB_CONTROL_SIZE {
            return Err(ERR_FW_IFACE);
        }
        let control_phys = shared.phys;
        let version = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_VERSION)?;
        if version == 0 {
            return Err(ERR_FW_IFACE);
        }
        let features = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_FEATURES)?;
        let input_va = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_INPUT_VA)?;
        let output_va = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_OUTPUT_VA)?;
        let group_num = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_GROUP_NUM)?;
        let group_stride = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_GROUP_STRIDE)?;
        let instr_features = sec_read_u32(&mut self.dma, shared, CSF_GLB_CONTROL_INSTR_FEATURES)?;
        if !(MIN_CSGS..=MAX_CSGS).contains(&group_num) || group_stride == 0 {
            return Err(ERR_FW_IFACE);
        }
        let input_phys = iface_phys(&shared, input_va, CSF_GLB_INPUT_SIZE)?;
        let output_phys = iface_phys(&shared, output_va, CSF_GLB_OUTPUT_SIZE)?;
        let _ = (control_phys, features, group_stride, instr_features);
        let glb = GlbIface { input_phys, output_phys, version, group_num };
        let mut csg_ifaces = Vec::new();
        let mut cs_ifaces: Vec<Vec<CsIface>> = Vec::new();
        let mut first_csg: Option<(u32, u32, u32, u32)> = None;
        let mut first_cs_features: Option<u32> = None;
        for csg_idx in 0..group_num {
            let csg_off = CSF_GROUP_CONTROL_OFFSET
                .checked_add(csg_idx.checked_mul(group_stride).ok_or(ERR_FW_IFACE)?)
                .ok_or(ERR_FW_IFACE)?;
            let csg_ctrl_phys = shared
                .phys
                .checked_add(csg_off as u64)
                .ok_or(ERR_FW_IFACE)?;
            if csg_off
                .checked_add(CSF_CSG_CONTROL_SIZE)
                .is_none_or(|end| end > shared.size())
            {
                return Err(ERR_FW_IFACE);
            }
            let csg_features = mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_FEATURES)?;
            let csg_input_va = mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_INPUT_VA)?;
            let csg_output_va =
                mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_OUTPUT_VA)?;
            let suspend_size =
                mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_SUSPEND_SIZE)?;
            let protm_suspend_size =
                mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_PROTM_SUSPEND_SIZE)?;
            let stream_num = mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_STREAM_NUM)?;
            let stream_stride =
                mem_read_u32(&mut self.dma, csg_ctrl_phys, CSF_CSG_CONTROL_STREAM_STRIDE)?;
            if !(MIN_CS_PER_CSG..=MAX_CS_PER_CSG).contains(&stream_num) || stream_stride == 0 {
                return Err(ERR_FW_IFACE);
            }
            let sig = (csg_features, suspend_size, protm_suspend_size, stream_num);
            if let Some(first) = first_csg {
                if first != sig {
                    return Err(ERR_FW_IFACE);
                }
            } else {
                first_csg = Some(sig);
            }
            let csg_in_phys = iface_phys(&shared, csg_input_va, CSF_CSG_INPUT_SIZE)?;
            let csg_out_phys = iface_phys(&shared, csg_output_va, CSF_CSG_OUTPUT_SIZE)?;
            let csg_iface = CsgIface {
                input_phys: csg_in_phys,
                output_phys: csg_out_phys,
                stream_num,
                suspend_size,
                protm_suspend_size,
                suspend_phys: 0,
                suspend_pages: 0,
                suspend_va: 0,
                protm_suspend_phys: 0,
                protm_suspend_pages: 0,
                protm_suspend_va: 0,
            };
            let mut streams = Vec::new();
            for cs_idx in 0..stream_num {
                let cs_off = csg_off
                    .checked_add(CSF_STREAM_CONTROL_OFFSET)
                    .and_then(|v| v.checked_add(cs_idx.checked_mul(stream_stride)?))
                    .ok_or(ERR_FW_IFACE)?;
                if cs_off
                    .checked_add(CSF_CS_CONTROL_SIZE)
                    .is_none_or(|end| end > shared.size())
                {
                    return Err(ERR_FW_IFACE);
                }
                let cs_ctrl_phys = shared
                    .phys
                    .checked_add(cs_off as u64)
                    .ok_or(ERR_FW_IFACE)?;
                let cs_features = mem_read_u32(&mut self.dma, cs_ctrl_phys, CSF_CS_CONTROL_FEATURES)?;
                let cs_input_va = mem_read_u32(&mut self.dma, cs_ctrl_phys, CSF_CS_CONTROL_INPUT_VA)?;
                let cs_output_va =
                    mem_read_u32(&mut self.dma, cs_ctrl_phys, CSF_CS_CONTROL_OUTPUT_VA)?;
                if let Some(first) = first_cs_features {
                    if first != cs_features {
                        return Err(ERR_FW_IFACE);
                    }
                } else {
                    first_cs_features = Some(cs_features);
                }
                let work_regs = cs_features_work_regs(cs_features);
                let scoreboards = cs_features_scoreboards(cs_features);
                if work_regs <= CSF_UNPRESERVED_REG_COUNT {
                    return Err(ERR_FW_IFACE);
                }
                let cs_in_phys = iface_phys(&shared, cs_input_va, CSF_CS_INPUT_SIZE)?;
                let cs_out_phys = iface_phys(&shared, cs_output_va, CSF_CS_OUTPUT_SIZE)?;
                streams.push(CsIface {
                    input_phys: cs_in_phys,
                    output_phys: cs_out_phys,
                    work_regs,
                    scoreboards,
                });
            }
            csg_ifaces.push(csg_iface);
            cs_ifaces.push(streams);
        }
        Ok((glb, csg_ifaces, cs_ifaces))
    }

    fn init_global_iface(&mut self, glb: GlbIface, info: &MaliGpuInfo) -> Result<()> {
        let Self { mmio, dma, platform, .. } = self;
        mem_write_u64(dma, glb.input_phys, CSF_GLB_INPUT_CORE_EN_MASK, info.shader_present)?;
        platform.debug_u64("mali: shader ", info.shader_present);
        platform.debug_u64("mali: tiler ", info.tiler_present);
        platform.debug_u64("mali: l2 ", info.l2_present);
        platform.debug_u64("mali: as_present ", u64::from(info.as_present));
        mem_write_u32(
            dma,
            glb.input_phys,
            CSF_GLB_INPUT_POWEROFF_TIMER,
            glb_timer_ticks(PWROFF_HYSTERESIS_US),
        )?;
        mem_write_u32(
            dma,
            glb.input_phys,
            CSF_GLB_INPUT_PROGRESS_TIMER,
            (PROGRESS_TIMEOUT_CYCLES >> PROGRESS_TIMEOUT_SCALE_SHIFT) as u32,
        )?;
        mem_write_u32(
            dma,
            glb.input_phys,
            CSF_GLB_INPUT_IDLE_TIMER,
            glb_timer_ticks(IDLE_HYSTERESIS_US),
        )?;
        platform.debug_u64("mali: glb ver ", u64::from(glb.version));
        let mut ack_irq_mask = GLB_CFG_ALLOC_EN
            | GLB_PING
            | GLB_CFG_PROGRESS_TIMER
            | GLB_CFG_POWEROFF_TIMER
            | GLB_IDLE_EN
            | GLB_IDLE
            | GLB_COUNTER_EN;
        if glb.version >= CSF_IFACE_VERSION_4_1_0 {
            ack_irq_mask |= GLB_STATE_MASK;
        }
        mem_write_u32(dma, glb.input_phys, CSF_GLB_INPUT_ACK_IRQ_MASK, ack_irq_mask)?;
        update_reqs(
            dma,
            glb.input_phys,
            CSF_GLB_INPUT_REQ,
            GLB_IDLE_EN | GLB_COUNTER_EN,
            GLB_IDLE_EN | GLB_COUNTER_EN,
        )?;
        let config_mask = GLB_CFG_ALLOC_EN | GLB_CFG_POWEROFF_TIMER | GLB_CFG_PROGRESS_TIMER;
        toggle_reqs(
            dma,
            glb.input_phys,
            CSF_GLB_INPUT_REQ,
            glb.output_phys,
            CSF_GLB_OUTPUT_ACK,
            config_mask,
        )?;
        dma.sync_for_device(glb.input_phys, CSF_GLB_INPUT_SIZE as usize);
        MaliDma::fence(dma, Ordering::Release);
        mmio.write32(super::mali::csf_doorbell(0), 1);
        let wait_mask = config_mask | GLB_IDLE_EN | GLB_COUNTER_EN;
        let mut acked = false;
        for _ in 0..DEFAULT_POLL_LIMIT {
            let req = mem_read_u32(dma, glb.input_phys, CSF_GLB_INPUT_REQ)?;
            let ack = mem_read_u32(dma, glb.output_phys, CSF_GLB_OUTPUT_ACK)?;
            if (req & wait_mask) == (ack & wait_mask) {
                acked = true;
                break;
            }
            platform.wait_us(1);
        }
        if acked {
            platform.debug_marker("mali: glb ack\n");
            platform.debug_u64("mali: mcu after glb ", u64::from(mmio.read32(MCU_STATUS)));
        } else {
            platform.debug_marker("mali: glb noack\n");
            let req = mem_read_u32(dma, glb.input_phys, CSF_GLB_INPUT_REQ)?;
            let ack = mem_read_u32(dma, glb.output_phys, CSF_GLB_OUTPUT_ACK)?;
            platform.debug_u64("mali: glb req ", u64::from(req));
            platform.debug_u64("mali: glb ack ", u64::from(ack));
        }
        Ok(())
    }

    pub fn reset_device(&mut self, _reason: ResetReason) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let layout = {
            let parsed =
                validate_csf_firmware_with_digest(&self.firmware, &self.firmware_digest)?;
            FwLayout::from_parsed(&parsed)
        };
        self.stats.resets = self.stats.resets.saturating_add(1);
        let ids: Vec<u32> = self.contexts.keys().copied().collect();
        for id in ids {
            self.teardown_context_runtime(id, false)?;
            if let Some(ctx) = self.contexts.get_mut(&id)
                && !ctx.drained
            {
                ctx.needs_recreate = true;
                ctx.faulted = false;
            }
        }
        self.mmio.write32(MCU_CONTROL, MCU_CONTROL_DISABLE);
        gpu_soft_reset(&self.mmio, DEFAULT_POLL_LIMIT)?;
        gpu_l2_power_on(&self.mmio, DEFAULT_POLL_LIMIT)?;
        self.teardown_mcu();
        self.init_firmware(&layout)?;
        self.booted = true;
        Ok(())
    }

    pub fn recreate_context(&mut self, ctx_id: u32) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err(ERR_NO_CTX);
        };
        if ctx.drained {
            return Err(ERR_CTX_DRAINED);
        }
        if ctx.runtime.is_some() && !ctx.faulted && !ctx.needs_recreate {
            return Ok(());
        }
        if ctx.runtime.is_some() {
            self.teardown_context_runtime(ctx_id, false)?;
        }
        self.create_context_runtime(ctx_id)?;
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.needs_recreate = false;
            ctx.faulted = false;
            ctx.retired_fence = 0;
        }
        Ok(())
    }

    fn ensure_context_runtime(&mut self, ctx_id: u32) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if ctx_id == 0 {
            return Err(ERR_CTX_ID);
        }
        if let Some(ctx) = self.contexts.get(&ctx_id) {
            if ctx.drained {
                return Err(ERR_CTX_DRAINED);
            }
            if ctx.needs_recreate {
                return Err(ERR_CTX_RECREATE);
            }
            if ctx.faulted {
                return Err(ERR_CTX_FAULTED);
            }
            if ctx.runtime.is_some() {
                return Ok(());
            }
        } else {
            self.contexts.insert(ctx_id, Ctx::new(ctx_id));
        }
        self.create_context_runtime(ctx_id)
    }

    fn create_context_runtime(&mut self, ctx_id: u32) -> Result<()> {
        self.contexts.entry(ctx_id).or_insert_with(|| Ctx::new(ctx_id));
        let info = self.info.ok_or(ERR_NOT_BOOTED)?;
        let config = MmuConfig::new(info.va_bits, info.pa_bits, self.coherent)?;
        let as_id = self.mmu.as_mut().ok_or(ERR_NOT_BOOTED)?.alloc_as()?;
        let mut vm = match MaliVm::new(&mut self.dma, config) {
            Ok(vm) => vm,
            Err(err) => {
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };
        // Keep VA 0 unmapped: the firmware rejects a null ring-buffer base.
        if let Err(err) = vm.reserve_va(0, 0x10000) {
            let _ = vm.destroy(&mut self.dma);
            if let Some(mmu) = self.mmu.as_mut() {
                mmu.free_as(as_id);
            }
            return Err(err);
        }
        let csg_id = match self.csg_owner.iter().position(|owner| owner.is_none()) {
            Some(id) => id as u32,
            None => {
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(ERR_NO_FREE_CSG);
            }
        };

        let ring_pages = QUEUE_RING_PAGES;
        let ring_phys = match self.dma.alloc_pages(ring_pages) {
            Ok(p) => p,
            Err(err) => {
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };
        let sync_pages = QUEUE_SYNC_PAGES;
        let sync_phys = match self.dma.alloc_pages(sync_pages) {
            Ok(p) => p,
            Err(err) => {
                let _ = self.dma.free_pages(ring_phys, ring_pages);
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };
        let iface_pages = QUEUE_IFACE_PAGES;
        let iface_phys = match self.dma.alloc_pages(iface_pages) {
            Ok(p) => p,
            Err(err) => {
                let _ = self.dma.free_pages(sync_phys, sync_pages);
                let _ = self.dma.free_pages(ring_phys, ring_pages);
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };

        let ring_va = match vm.map_auto(
            &mut self.dma,
            ring_phys,
            QUEUE_RING_SIZE as u64,
            MmuPerms::new(true, false, false),
        ) {
            Ok(va) => va,
            Err(err) => {
                let _ = self.dma.free_pages(iface_phys, iface_pages);
                let _ = self.dma.free_pages(sync_phys, sync_pages);
                let _ = self.dma.free_pages(ring_phys, ring_pages);
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };
        let sync_va = match vm.map_auto(
            &mut self.dma,
            sync_phys,
            (QUEUE_SYNC_PAGES * MALI_MMU_PAGE_SIZE) as u64,
            MmuPerms::new(true, false, false),
        ) {
            Ok(va) => va,
            Err(err) => {
                let _ = self.dma.free_pages(iface_phys, iface_pages);
                let _ = self.dma.free_pages(sync_phys, sync_pages);
                let _ = self.dma.free_pages(ring_phys, ring_pages);
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(err);
            }
        };
        let iface_va = {
            let Some(mcu_vm) = self.mcu_vm.as_mut() else {
                let _ = self.dma.free_pages(iface_phys, iface_pages);
                let _ = self.dma.free_pages(sync_phys, sync_pages);
                let _ = self.dma.free_pages(ring_phys, ring_pages);
                let _ = vm.destroy(&mut self.dma);
                if let Some(mmu) = self.mmu.as_mut() {
                    mmu.free_as(as_id);
                }
                return Err(ERR_NOT_BOOTED);
            };
            match mcu_vm.map_auto(
                &mut self.dma,
                iface_phys,
                (QUEUE_IFACE_PAGES * MALI_MMU_PAGE_SIZE) as u64,
                MmuPerms::new(true, false, false),
            ) {
                Ok(va) => va,
                Err(err) => {
                    let _ = self.dma.free_pages(iface_phys, iface_pages);
                    let _ = self.dma.free_pages(sync_phys, sync_pages);
                    let _ = self.dma.free_pages(ring_phys, ring_pages);
                    let _ = vm.destroy(&mut self.dma);
                    if let Some(mmu) = self.mmu.as_mut() {
                        mmu.free_as(as_id);
                    }
                    return Err(err);
                }
            }
        };
        // The queue interface was just mapped into the live firmware VM;
        // flush AS0 over its VA range so firmware sees its ring/output pointers.
        if let Err(err) = self.mmu.as_ref().ok_or(ERR_NOT_BOOTED)?.flush_region(
            &self.mmio,
            0,
            iface_va,
            (QUEUE_IFACE_PAGES * MALI_MMU_PAGE_SIZE) as u64,
        ) {
            self.abort_runtime(Some(vm), Some(as_id), Some(csg_id), ring_phys, ring_pages, sync_phys, sync_pages, iface_phys, iface_pages, Some(iface_va));
            return Err(err);
        }
        self.platform.debug_u64("mali: ring va ", ring_va);
        self.platform.debug_u64("mali: sync va ", sync_va);
        self.platform.debug_u64("mali: iface va ", iface_va);
        if let Err(err) = self
            .mmu
            .as_ref()
            .ok_or(ERR_NOT_BOOTED)?
            .enable_as(&self.mmio, as_id, vm.root())
        {
            self.abort_runtime(Some(vm), Some(as_id), Some(csg_id), ring_phys, ring_pages, sync_phys, sync_pages, iface_phys, iface_pages, Some(iface_va));
            return Err(err);
        }

        let csg_info = self.csg_ifaces[csg_id as usize];
        let cs_info = self.cs_ifaces[csg_id as usize][0];
        let doorbell_id = csg_id + 1;
        let max_cores = info.shader_present.count_ones().min(0xff);
        let max_tilers = info.tiler_present.count_ones().min(0xf);
        let endpoint_req = csg_ep_req_compute(max_cores)
            | csg_ep_req_fragment(max_cores)
            | csg_ep_req_tiler(max_tilers)
            | csg_ep_req_priority(0xf);
        let glb_version = self.glb.map_or(0, |g| g.version);
        self.platform
            .debug_u64("mali: mcu before csg ", u64::from(self.mmio.read32(MCU_STATUS)));
        let program = (|| -> Result<()> {
            let Self { dma, .. } = self;
            // CSG input first (Panthor/Tyr order), then the CS input.
            mem_write_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_ACK_IRQ_MASK, u32::MAX)?;
            mem_write_u64(dma, csg_info.input_phys, CSF_CSG_INPUT_ALLOW_COMPUTE, info.shader_present)?;
            mem_write_u64(dma, csg_info.input_phys, CSF_CSG_INPUT_ALLOW_FRAGMENT, info.shader_present)?;
            mem_write_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_ALLOW_OTHER, info.tiler_present as u32)?;
            // Firmware interface v4.0+ reads the 64-bit endpoint request at
            // CSG_INPUT_ENDPOINT_REQ2; older firmware reads the 32-bit field.
            if glb_version >= CSF_IFACE_VERSION_4_0_0 {
                mem_write_u64(
                    dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_ENDPOINT_REQ2,
                    u64::from(endpoint_req),
                )?;
            } else {
                mem_write_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_ENDPOINT_REQ, endpoint_req)?;
            }
            mem_write_u64(dma, csg_info.input_phys, CSF_CSG_INPUT_SUSPEND_BUF, csg_info.suspend_va)?;
            mem_write_u64(
                dma,
                csg_info.input_phys,
                CSF_CSG_INPUT_PROTM_SUSPEND_BUF,
                csg_info.protm_suspend_va,
            )?;
            mem_write_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_CONFIG, as_id)?;
            // CS input.
            mem_write_u32(dma, cs_info.input_phys, CSF_CS_INPUT_CONFIG, cs_config_priority(0) | cs_config_doorbell(doorbell_id))?;
            mem_write_u32(dma, cs_info.input_phys, CSF_CS_INPUT_ACK_IRQ_MASK, u32::MAX)?;
            mem_write_u64(dma, cs_info.input_phys, CSF_CS_INPUT_RINGBUF_BASE, ring_va)?;
            mem_write_u32(dma, cs_info.input_phys, CSF_CS_INPUT_RINGBUF_SIZE, QUEUE_RING_SIZE as u32)?;
            mem_write_u64(dma, cs_info.input_phys, CSF_CS_INPUT_RINGBUF_INPUT, iface_va)?;
            mem_write_u64(dma, cs_info.input_phys, CSF_CS_INPUT_RINGBUF_OUTPUT, iface_va + 4096)?;
            mem_write_u64(dma, cs_info.input_phys, CSF_CS_INPUT_HEAP_START, 0)?;
            mem_write_u64(dma, cs_info.input_phys, CSF_CS_INPUT_HEAP_END, 0)?;
            update_reqs(
                dma,
                cs_info.input_phys,
                CSF_CS_INPUT_REQ,
                CS_IDLE_SYNC_WAIT | CS_IDLE_EMPTY | CS_STATE_START,
                CS_IDLE_SYNC_WAIT | CS_IDLE_EMPTY | CS_STATE_MASK,
            )?;
            // Publish the CSG state transition and endpoint-config toggle in
            // one write, then toggle the per-CS doorbell request.
            let cur_req = mem_read_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_REQ)?;
            let ack = mem_read_u32(dma, csg_info.output_phys, CSF_CSG_OUTPUT_ACK)?;
            let new_req = (cur_req & !(CSG_STATE_MASK | CSG_ENDPOINT_CONFIG))
                | CSG_STATE_START
                | ((ack ^ CSG_ENDPOINT_CONFIG) & CSG_ENDPOINT_CONFIG);
            mem_write_u32(dma, csg_info.input_phys, CSF_CSG_INPUT_REQ, new_req)?;
            toggle_reqs(
                dma,
                csg_info.input_phys,
                CSF_CSG_INPUT_DOORBELL_REQ,
                csg_info.output_phys,
                CSF_CSG_OUTPUT_DOORBELL_ACK,
                1,
            )?;
            dma.sync_for_device(csg_info.input_phys, CSF_CSG_INPUT_SIZE as usize);
            dma.sync_for_device(cs_info.input_phys, CSF_CS_INPUT_SIZE as usize);
            MaliDma::fence(dma, Ordering::Release);
            // Ring the CSG doorbell through the global interface.
            let glb = self.glb.ok_or(ERR_NOT_BOOTED)?;
            let Self { dma, mmio, .. } = self;
            toggle_reqs(
                dma,
                glb.input_phys,
                CSF_GLB_INPUT_DOORBELL_REQ,
                glb.output_phys,
                CSF_GLB_OUTPUT_DOORBELL_ACK,
                1 << csg_id,
            )?;
            dma.sync_for_device(glb.input_phys, CSF_GLB_INPUT_SIZE as usize);
            MaliDma::fence(dma, Ordering::Release);
            mmio.write32(super::mali::csf_doorbell(0), 1);
            Ok(())
        })();
        if let Err(err) = program {
            self.abort_runtime(Some(vm), Some(as_id), Some(csg_id), ring_phys, ring_pages, sync_phys, sync_pages, iface_phys, iface_pages, Some(iface_va));
            return Err(err);
        }
        // Wait for the CSG state/endpoint request acknowledgement.
        self.platform.debug_marker("mali: csg wait\n");
        let wait_mask = CSG_STATE_MASK | CSG_ENDPOINT_CONFIG;
        let mut acked = false;
        let mut mcu_dead = false;
        let mut polls = 0u32;
        let mut last_req = 0u32;
        let mut last_ack = 0u32;
        for _ in 0..self.platform.wait_poll_limit() {
            polls = polls.saturating_add(1);
            let req = mem_read_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_REQ)?;
            let ack = mem_read_u32(&mut self.dma, csg_info.output_phys, CSF_CSG_OUTPUT_ACK)?;
            last_req = req;
            last_ack = ack;
            if (req & wait_mask) == (ack & wait_mask) {
                acked = true;
                break;
            }
            // Service the polled job-interrupt path while waiting: clear the
            // raw status and acknowledge any per-CS IRQ request, as Panthor's
            // IRQ handler does.
            let job_raw = self.mmio.read32(JOB_INT_RAWSTAT);
            if job_raw != 0 {
                self.mmio.write32(JOB_INT_CLEAR, job_raw);
            }
            let cs_irq_req = mem_read_u32(&mut self.dma, csg_info.output_phys, CSF_CSG_OUTPUT_CS_IRQ_REQ)?;
            let cs_irq_ack = mem_read_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_CS_IRQ_ACK)?;
            if cs_irq_req != cs_irq_ack {
                mem_write_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_CS_IRQ_ACK, cs_irq_req)?;
            }
            let status = self.mmio.read32(MCU_STATUS);
            if status == MCU_STATUS_FATAL || status == MCU_STATUS_HALT {
                mcu_dead = true;
                break;
            }
            self.platform.wait_us(1);
        }
        if !acked {
            self.platform.debug_u64("mali: csg polls ", u64::from(polls));
            self.platform.debug_u64("mali: csg mcu dead ", u64::from(mcu_dead));
            self.platform
                .debug_u64("mali: job int raw ", u64::from(self.mmio.read32(JOB_INT_RAWSTAT)));
            self.platform.debug_u64("mali: csg req ", u64::from(last_req));
            self.platform.debug_u64("mali: csg ack ", u64::from(last_ack));
            self.platform.debug_u64(
                "mali: csg susp ",
                mem_read_u64(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_SUSPEND_BUF)?,
            );
            self.platform.debug_u64(
                "mali: csg protm ",
                mem_read_u64(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_PROTM_SUSPEND_BUF)?,
            );
            self.platform.debug_u64(
                "mali: csg state ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.output_phys,
                    CSF_CSG_OUTPUT_STATUS_STATE,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg ep cur ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.output_phys,
                    CSF_CSG_OUTPUT_STATUS_ENDPOINT_CURRENT,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg ep want ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.output_phys,
                    CSF_CSG_OUTPUT_STATUS_ENDPOINT_REQ,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg res dep ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.output_phys,
                    CSF_CSG_OUTPUT_RESOURCE_DEP,
                )?),
            );
            self.platform.debug_u64(
                "mali: cs ack ",
                u64::from(mem_read_u32(&mut self.dma, cs_info.output_phys, CSF_CS_OUTPUT_ACK)?),
            );
            self.platform.debug_u64(
                "mali: cs fault ",
                u64::from(mem_read_u32(&mut self.dma, cs_info.output_phys, CSF_CS_OUTPUT_FAULT)?),
            );
            self.platform.debug_u64(
                "mali: cs fatal ",
                u64::from(mem_read_u32(&mut self.dma, cs_info.output_phys, CSF_CS_OUTPUT_FATAL)?),
            );
            self.platform.debug_u64(
                "mali: cs fault info ",
                mem_read_u64(&mut self.dma, cs_info.output_phys, CSF_CS_OUTPUT_FAULT_INFO)?,
            );
            self.platform.debug_u64(
                "mali: cs fatal info ",
                mem_read_u64(&mut self.dma, cs_info.output_phys, CSF_CS_OUTPUT_FATAL_INFO)?,
            );
            self.platform.debug_u64(
                "mali: cs blocked ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    cs_info.output_phys,
                    CSF_CS_OUTPUT_STATUS_BLOCKED_REASON,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg db ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_DOORBELL_REQ,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg db ack ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.output_phys,
                    CSF_CSG_OUTPUT_DOORBELL_ACK,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg cfg ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_CONFIG,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg ep req ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_ENDPOINT_REQ,
                )?),
            );
            self.platform.debug_u64(
                "mali: csg ep req2 ",
                mem_read_u64(
                    &mut self.dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_ENDPOINT_REQ2,
                )?,
            );
            self.platform.debug_u64(
                "mali: csg glb ver ",
                u64::from(self.glb.map_or(0, |g| g.version)),
            );
            self.platform.debug_u64(
                "mali: csg allow c ",
                mem_read_u64(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_ALLOW_COMPUTE)?,
            );
            self.platform.debug_u64(
                "mali: csg allow f ",
                mem_read_u64(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_ALLOW_FRAGMENT)?,
            );
            self.platform.debug_u64(
                "mali: csg allow o ",
                u64::from(mem_read_u32(
                    &mut self.dma,
                    csg_info.input_phys,
                    CSF_CSG_INPUT_ALLOW_OTHER,
                )?),
            );
            self.platform.debug_u64(
                "mali: cs cfg ",
                u64::from(mem_read_u32(&mut self.dma, cs_info.input_phys, CSF_CS_INPUT_CONFIG)?),
            );
            self.platform.debug_u64(
                "mali: cs req ",
                u64::from(mem_read_u32(&mut self.dma, cs_info.input_phys, CSF_CS_INPUT_REQ)?),
            );
            if let Some(shared) = self.shared {
                self.platform
                    .debug_u64("mali: csg in off ", csg_info.input_phys.wrapping_sub(shared.phys));
                self.platform.debug_u64(
                    "mali: csg out off ",
                    csg_info.output_phys.wrapping_sub(shared.phys),
                );
                self.platform.debug_u64(
                    "mali: cs in off ",
                    cs_info.input_phys.wrapping_sub(shared.phys),
                );
                self.platform.debug_u64(
                    "mali: cs out off ",
                    cs_info.output_phys.wrapping_sub(shared.phys),
                );
            }
            if let Some(glb) = self.glb {
                self.platform.debug_u64(
                    "mali: glb db ",
                    u64::from(mem_read_u32(
                        &mut self.dma,
                        glb.input_phys,
                        CSF_GLB_INPUT_DOORBELL_REQ,
                    )?),
                );
                self.platform.debug_u64(
                    "mali: glb db ack ",
                    u64::from(mem_read_u32(
                        &mut self.dma,
                        glb.output_phys,
                        CSF_GLB_OUTPUT_DOORBELL_ACK,
                    )?),
                );
                self.platform.debug_u64(
                    "mali: glb halt ",
                    u64::from(mem_read_u32(
                        &mut self.dma,
                        glb.output_phys,
                        CSF_GLB_OUTPUT_HALT_STATUS,
                    )?),
                );
            }
            self.platform
                .debug_u64("mali: mcu status ", u64::from(self.mmio.read32(MCU_STATUS)));
            self.platform
                .debug_u64("mali: gpu int raw ", u64::from(self.mmio.read32(GPU_INT_RAWSTAT)));
            self.platform
                .debug_u64("mali: gpu status ", u64::from(self.mmio.read32(GPU_STATUS)));
            self.platform
                .debug_u64("mali: gpu fault st ", u64::from(self.mmio.read32(GPU_FAULT_STATUS)));
            self.platform
                .debug_u64("mali: gpu fault addr ", u64::from(self.mmio.read32(GPU_FAULT_ADDR)));
            self.platform
                .debug_u64("mali: mmu int raw ", u64::from(self.mmio.read32(MMU_INT_RAWSTAT)));
            self.platform
                .debug_u64("mali: mmu int stat ", u64::from(self.mmio.read32(MMU_INT_STAT)));
            for as_id in 0..2usize {
                let base = super::mali::MMU_AS_CONTROL_BASE
                    + as_id * super::mali::MMU_AS_STRIDE;
                self.platform.debug_u64(
                    "mali: as transtab ",
                    self.mmio.read64(base + AS_TRANSTAB),
                );
                self.platform.debug_u64(
                    "mali: as transcfg ",
                    self.mmio.read64(base + AS_TRANSCFG),
                );
                self.platform.debug_u64(
                    "mali: as memattr ",
                    self.mmio.read64(base + AS_MEMATTR),
                );
                self.platform.debug_u64(
                    "mali: as status ",
                    u64::from(self.mmio.read32(base + AS_STATUS)),
                );
                self.platform.debug_u64(
                    "mali: as fault st ",
                    u64::from(self.mmio.read32(base + AS_FAULTSTATUS)),
                );
                self.platform.debug_u64(
                    "mali: as fault addr ",
                    self.mmio.read64(base + AS_FAULTADDRESS),
                );
            }
            self.platform.debug_marker("mali: csg timeout\n");
            self.abort_runtime(Some(vm), Some(as_id), Some(csg_id), ring_phys, ring_pages, sync_phys, sync_pages, iface_phys, iface_pages, Some(iface_va));
            return Err(ERR_FW_CSG_ACK_TIMEOUT);
        }
        self.platform.debug_marker("mali: csg ack\n");
        // Offsets used to ensure the firmware actually acknowledged the CS state.
        let queue = QueueState {
            doorbell_id,
            ring_phys,
            ring_pages,
            ring_size: QUEUE_RING_SIZE,
            iface_phys,
            iface_pages,
            iface_va,
            sync_phys,
            sync_pages,
            sync_va,
            insert: 0,
            extract: 0,
            sync_target: 0,
            pending: VecDeque::new(),
        };
        self.csg_owner[csg_id as usize] = Some(ctx_id);
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.runtime = Some(CtxRuntime { vm, as_id, csg_id, queue });
        }
        // Map any existing blobs (context recreation after reset).
        let blob_entries: Vec<(u32, u64, u64)> = self
            .contexts
            .get(&ctx_id)
            .map(|c| {
                c.blobs
                    .iter()
                    .map(|(&slot, b)| (slot, b.phys, b.size))
                    .collect()
            })
            .unwrap_or_default();
        for (slot, phys, size) in blob_entries {
            let va = {
                let Self { contexts, dma, .. } = self;
                let ctx = contexts.get_mut(&ctx_id).ok_or(ERR_NO_CTX)?;
                let rt = ctx.runtime.as_mut().ok_or(ERR_NO_CTX)?;
                rt.vm.map_auto(dma, phys, size, MmuPerms::new(true, false, true))?
            };
            self.flush_as_region(as_id, va, size)?;
            if let Some(ctx) = self.contexts.get_mut(&ctx_id)
                && let Some(blob) = ctx.blobs.get_mut(&slot)
            {
                blob.gpu_va = Some(va);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn abort_runtime(
        &mut self,
        vm: Option<MaliVm>,
        as_id: Option<u32>,
        csg_id: Option<u32>,
        ring_phys: u64,
        ring_pages: usize,
        sync_phys: u64,
        sync_pages: usize,
        iface_phys: u64,
        iface_pages: usize,
        iface_va: Option<u64>,
    ) {
        if let Some(va) = iface_va
            && let Some(mcu_vm) = self.mcu_vm.as_mut()
        {
            let _ = mcu_vm.unmap(&mut self.dma, va, (QUEUE_IFACE_PAGES * MALI_MMU_PAGE_SIZE) as u64);
        }
        if let Some(mut vm) = vm {
            let _ = vm.destroy(&mut self.dma);
        }
        let _ = self.dma.free_pages(ring_phys, ring_pages);
        let _ = self.dma.free_pages(sync_phys, sync_pages);
        let _ = self.dma.free_pages(iface_phys, iface_pages);
        if let Some(as_id) = as_id {
            if let Some(mmu) = self.mmu.as_ref() {
                let _ = mmu.disable_as(&self.mmio, as_id);
            }
            if let Some(mmu) = self.mmu.as_mut() {
                mmu.free_as(as_id);
            }
        }
        if let Some(csg_id) = csg_id
            && (csg_id as usize) < self.csg_owner.len()
        {
            self.csg_owner[csg_id as usize] = None;
        }
    }

    fn teardown_context_runtime(&mut self, ctx_id: u32, graceful: bool) -> Result<()> {
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Ok(());
        };
        let Some(runtime) = ctx.runtime.take() else {
            return Ok(());
        };
        let CtxRuntime { mut vm, as_id, csg_id, mut queue } = runtime;
        // Best-effort graceful CSG terminate and CSI stop.
        if graceful && (csg_id as usize) < self.csg_ifaces.len() {
            let csg_info = self.csg_ifaces[csg_id as usize];
            let _ = update_reqs(
                &mut self.dma,
                csg_info.input_phys,
                CSF_CSG_INPUT_REQ,
                CSG_STATE_TERMINATE,
                CSG_STATE_MASK,
            );
            if let Some(cs_info) = self.cs_ifaces.get(csg_id as usize).and_then(|s| s.first()) {
                let _ = update_reqs(
                    &mut self.dma,
                    cs_info.input_phys,
                    CSF_CS_INPUT_REQ,
                    CS_STATE_STOP,
                    CS_STATE_MASK,
                );
            }
            self.dma.sync_for_device(csg_info.input_phys, CSF_CSG_INPUT_SIZE as usize);
            self.mmio.write32(super::mali::csf_doorbell(0), 1);
        }
        let mut failed = 0u64;
        while let Some(job) = queue.pending.front().copied() {
            queue.pending.pop_front();
            let _ = vm.unmap(&mut self.dma, job.cs_va, job.cs_size);
            let _ = self.dma.free_pages(job.cs_phys, job.cs_pages);
            failed += 1;
        }
        self.stats.failed = self.stats.failed.saturating_add(failed);
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            for blob in ctx.blobs.values_mut() {
                blob.gpu_va = None;
            }
        }
        let _ = vm.destroy(&mut self.dma);
        let _ = self.dma.free_pages(queue.ring_phys, queue.ring_pages);
        let _ = self.dma.free_pages(queue.sync_phys, queue.sync_pages);
        if let Some(mcu_vm) = self.mcu_vm.as_mut() {
            let _ = mcu_vm.unmap(
                &mut self.dma,
                queue.iface_va,
                (QUEUE_IFACE_PAGES * MALI_MMU_PAGE_SIZE) as u64,
            );
        }
        let _ = self.dma.free_pages(queue.iface_phys, queue.iface_pages);
        if let Some(mmu) = self.mmu.as_ref() {
            let _ = mmu.disable_as(&self.mmio, as_id);
        }
        if let Some(mmu) = self.mmu.as_mut() {
            mmu.free_as(as_id);
        }
        if (csg_id as usize) < self.csg_owner.len() {
            self.csg_owner[csg_id as usize] = None;
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            if graceful {
                ctx.drained = true;
                self.stats.drains = self.stats.drains.saturating_add(1);
            } else {
                ctx.needs_recreate = true;
            }
        }
        Ok(())
    }

    fn fail_context_jobs(&mut self, ctx_id: u32) -> Result<()> {
        let Self { contexts, dma, stats, mmio, mmu, .. } = self;
        let Some(ctx) = contexts.get_mut(&ctx_id) else {
            return Ok(());
        };
        ctx.faulted = true;
        ctx.needs_recreate = true;
        if let Some(rt) = ctx.runtime.as_mut() {
            let as_id = rt.as_id;
            while let Some(job) = rt.queue.pending.pop_front() {
                let _ = rt.vm.unmap(dma, job.cs_va, job.cs_size);
                if let Some(mmu) = mmu.as_ref() {
                    let _ = mmu.flush_region(mmio, as_id, job.cs_va, job.cs_size);
                }
                let _ = dma.free_pages(job.cs_phys, job.cs_pages);
                stats.failed = stats.failed.saturating_add(1);
            }
        }
        Ok(())
    }

    fn retire_completed(&mut self, ctx_id: u32) -> Result<()> {
        let Self { contexts, dma, stats, mmio, mmu, .. } = self;
        let Some(ctx) = contexts.get_mut(&ctx_id) else {
            return Ok(());
        };
        let Some(rt) = ctx.runtime.as_mut() else {
            return Ok(());
        };
        let as_id = rt.as_id;
        let sync = mem_read_u64(dma, rt.queue.sync_phys, 0)?;
        let mut max_fence = ctx.retired_fence;
        while let Some(job) = rt.queue.pending.front().copied() {
            if sync < job.sync_target {
                break;
            }
            rt.queue.pending.pop_front();
            rt.vm.unmap(dma, job.cs_va, job.cs_size)?;
            if let Some(mmu) = mmu.as_ref() {
                let _ = mmu.flush_region(mmio, as_id, job.cs_va, job.cs_size);
            }
            dma.free_pages(job.cs_phys, job.cs_pages)?;
            stats.completed = stats.completed.saturating_add(1);
            max_fence = max_fence.max(job.fence);
        }
        ctx.retired_fence = max_fence;
        Ok(())
    }

    fn refresh_queue_extract(&mut self, ctx_id: u32) {
        let Self { contexts, dma, .. } = self;
        let Some(ctx) = contexts.get_mut(&ctx_id) else {
            return;
        };
        let Some(rt) = ctx.runtime.as_mut() else {
            return;
        };
        if let Ok(extract) = mem_read_u64(dma, rt.queue.iface_phys, 4096 + RINGBUF_OUTPUT_EXTRACT)
            && extract > rt.queue.extract
        {
            rt.queue.extract = extract;
        }
    }

    pub fn handle_job_irq(&mut self) -> Result<u32> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let raw = self.mmio.read32(JOB_INT_RAWSTAT);
        if raw == 0 {
            return Ok(0);
        }
        self.mmio.write32(JOB_INT_CLEAR, raw);
        if raw & JOB_INT_GLOBAL_IF != 0
            && let Some(glb) = self.glb
        {
            let req = mem_read_u32(&mut self.dma, glb.input_phys, CSF_GLB_INPUT_REQ)?;
            let ack = mem_read_u32(&mut self.dma, glb.output_phys, CSF_GLB_OUTPUT_ACK)?;
            if (req ^ ack) & GLB_IDLE != 0 {
                let new_req = (req & !GLB_IDLE) | (ack & GLB_IDLE);
                mem_write_u32(&mut self.dma, glb.input_phys, CSF_GLB_INPUT_REQ, new_req)?;
            }
        }
        let mut faulted = Vec::new();
        let mut bits = raw & !JOB_INT_GLOBAL_IF;
        while bits != 0 {
            let csg_id = bits.trailing_zeros();
            bits &= bits - 1;
            if csg_id as usize >= self.csg_ifaces.len() {
                continue;
            }
            let csg_info = self.csg_ifaces[csg_id as usize];
            let req = mem_read_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_REQ)?;
            let ack = mem_read_u32(&mut self.dma, csg_info.output_phys, CSF_CSG_OUTPUT_ACK)?;
            let events = (req ^ ack) & CSG_EVT_MASK;
            let cs_irq_req =
                mem_read_u32(&mut self.dma, csg_info.output_phys, CSF_CSG_OUTPUT_CS_IRQ_REQ)?;
            let mut fault = false;
            let mut cs_bits = cs_irq_req;
            while cs_bits != 0 {
                let cs_id = cs_bits.trailing_zeros();
                cs_bits &= cs_bits - 1;
                if let Some(cs) = self
                    .cs_ifaces
                    .get(csg_id as usize)
                    .and_then(|s| s.get(cs_id as usize))
                {
                    let fault_status = mem_read_u32(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_FAULT)?;
                    let fatal_status = mem_read_u32(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_FATAL)?;
                    if fault_status != 0 || fatal_status != 0 {
                        fault = true;
                        let fault_info =
                            mem_read_u64(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_FAULT_INFO)?;
                        let fatal_info =
                            mem_read_u64(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_FATAL_INFO)?;
                        let blocked = mem_read_u32(
                            &mut self.dma,
                            cs.output_phys,
                            CSF_CS_OUTPUT_STATUS_BLOCKED_REASON,
                        )?;
                        let wait =
                            mem_read_u32(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_STATUS_WAIT)?;
                        let cs_ack = mem_read_u32(&mut self.dma, cs.output_phys, CSF_CS_OUTPUT_ACK)?;
                        self.platform.debug_u64("mali: cs fault id ", u64::from(cs_id));
                        self.platform.debug_u64("mali: cs fault raw ", u64::from(fault_status));
                        self.platform.debug_u64("mali: cs fatal raw ", u64::from(fatal_status));
                        self.platform.debug_u64("mali: cs fault info ", fault_info);
                        self.platform.debug_u64("mali: cs fatal info ", fatal_info);
                        self.platform.debug_u64("mali: cs blocked ", u64::from(blocked));
                        self.platform.debug_u64("mali: cs wait ", u64::from(wait));
                        self.platform.debug_u64("mali: cs ack ", u64::from(cs_ack));
                    }
                }
            }
            if events & CSG_PROGRESS_TIMER_EVENT != 0 {
                fault = true;
            }
            if fault {
                self.platform.debug_u64("mali: csg fault id ", u64::from(csg_id));
                self.platform.debug_u64("mali: csg fault events ", u64::from(events));
                self.platform.debug_u64("mali: csg fault irq ", u64::from(cs_irq_req));
                self.platform.debug_u64("mali: csg fault req ", u64::from(req));
                self.platform.debug_u64("mali: csg fault ack ", u64::from(ack));
                self.platform
                    .debug_u64("mali: mcu status ", u64::from(self.mmio.read32(MCU_STATUS)));
                self.platform.debug_u64(
                    "mali: gpu int raw ",
                    u64::from(self.mmio.read32(GPU_INT_RAWSTAT)),
                );
                self.platform.debug_u64(
                    "mali: gpu fault st ",
                    u64::from(self.mmio.read32(GPU_FAULT_STATUS)),
                );
                self.platform
                    .debug_u64("mali: gpu fault addr ", self.mmio.read64(GPU_FAULT_ADDR));
                self.platform.debug_u64(
                    "mali: mmu int raw ",
                    u64::from(self.mmio.read32(MMU_INT_RAWSTAT)),
                );
                if let Some(owner) = self.csg_owner.get(csg_id as usize).copied().flatten()
                    && let Some(as_id) =
                        self.contexts.get(&owner).and_then(|c| c.runtime.as_ref()).map(|rt| rt.as_id)
                {
                    let base = super::mali::MMU_AS_CONTROL_BASE
                        + as_id as usize * super::mali::MMU_AS_STRIDE;
                    self.platform.debug_u64("mali: fault as ", u64::from(as_id));
                    self.platform.debug_u64(
                        "mali: fault as st ",
                        u64::from(self.mmio.read32(base + AS_FAULTSTATUS)),
                    );
                    self.platform
                        .debug_u64("mali: fault as addr ", self.mmio.read64(base + AS_FAULTADDRESS));
                    self.platform.debug_u64(
                        "mali: fault as status ",
                        u64::from(self.mmio.read32(base + AS_STATUS)),
                    );
                }
            }
            mem_write_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_CS_IRQ_ACK, cs_irq_req)?;
            let mask = CSG_SYNC_UPDATE | CSG_IDLE | CSG_PROGRESS_TIMER_EVENT;
            let new_req = (req & !mask) | (ack & mask);
            mem_write_u32(&mut self.dma, csg_info.input_phys, CSF_CSG_INPUT_REQ, new_req)?;
            let owner = self.csg_owner.get(csg_id as usize).copied().flatten();
            if let Some(ctx_id) = owner {
                if fault {
                    self.stats.faults = self.stats.faults.saturating_add(1);
                    faulted.push(ctx_id);
                } else {
                    self.refresh_queue_extract(ctx_id);
                    // Retire any jobs whose sync object has completed.
                    if self
                        .contexts
                        .get(&ctx_id)
                        .is_some_and(|c| c.faulted || c.needs_recreate)
                    {
                        // already faulted from an earlier event; nothing to retire
                    } else {
                        self.retire_completed(ctx_id)?;
                    }
                }
            }
        }
        for ctx_id in faulted {
            self.fail_context_jobs(ctx_id)?;
        }
        Ok(raw)
    }

    pub fn handle_mmu_irq(&mut self) -> Result<u32> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let raw = self.mmio.read32(MMU_INT_RAWSTAT);
        if raw == 0 {
            return Ok(0);
        }
        self.mmio.write32(MMU_INT_CLEAR, raw);
        let mut faulted = Vec::new();
        let mut bits = raw & 0xffff;
        while bits != 0 {
            let as_id = bits.trailing_zeros();
            bits &= bits - 1;
            let fault = self
                .mmu
                .as_ref()
                .ok_or(ERR_NOT_BOOTED)?
                .read_as_fault(&self.mmio, as_id)?;
            if let Some(fault) = fault {
                self.platform.debug_u64("mali: mmu fault as ", u64::from(fault.as_id));
                self.platform.debug_u64("mali: mmu fault raw ", u64::from(fault.raw_status));
                self.platform.debug_u64("mali: mmu fault addr ", fault.address);
                self.last_mmu_fault = Some(fault);
                self.stats.faults = self.stats.faults.saturating_add(1);
                if as_id != 0 {
                    let _ = self
                        .mmu
                        .as_ref()
                        .ok_or(ERR_NOT_BOOTED)?
                        .disable_as(&self.mmio, as_id);
                }
                if let Some(ctx_id) = self
                    .contexts
                    .values()
                    .find(|c| c.runtime.as_ref().is_some_and(|rt| rt.as_id == as_id))
                    .map(|c| c.ctx_id)
                {
                    faulted.push(ctx_id);
                }
            }
        }
        for ctx_id in faulted {
            self.fail_context_jobs(ctx_id)?;
        }
        Ok(raw)
    }

    fn ensure_blob_ctx(&mut self, ctx_id: u32) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if ctx_id == 0 {
            return Err(ERR_CTX_ID);
        }
        self.ensure_context_runtime(ctx_id)
    }
}

// ---------------------------------------------------------------------------
// Interface memory helpers.
// ---------------------------------------------------------------------------

fn select_sec(shared: McuSection, off: u32, len: u32) -> Result<u64> {
    let end = off.checked_add(len).ok_or(ERR_FW_IFACE)?;
    if end > shared.size() {
        return Err(ERR_FW_IFACE);
    }
    shared.phys.checked_add(off as u64).ok_or(ERR_FW_IFACE)
}

fn sec_read_u32(dma: &mut impl MaliDma, shared: McuSection, off: u32) -> Result<u32> {
    let phys = select_sec(shared, off, 4)?;
    mem_read_u32(dma, phys, 0)
}

fn iface_phys(shared: &McuSection, va: u32, len: u32) -> Result<u64> {
    let end = va.checked_add(len).ok_or(ERR_FW_IFACE)?;
    if va < shared.va_start || end > shared.va_end {
        return Err(ERR_FW_IFACE);
    }
    shared.phys.checked_add((va - shared.va_start) as u64).ok_or(ERR_FW_IFACE)
}

fn mem_read_u32(dma: &mut impl MaliDma, phys: u64, off: u32) -> Result<u32> {
    let mut b = [0u8; 4];
    dma.sync_for_cpu(phys + u64::from(off), b.len());
    dma.read(phys, off as usize, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn mem_read_u64(dma: &mut impl MaliDma, phys: u64, off: u32) -> Result<u64> {
    let mut b = [0u8; 8];
    dma.sync_for_cpu(phys + u64::from(off), b.len());
    dma.read(phys, off as usize, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn mem_write_u32(dma: &mut impl MaliDma, phys: u64, off: u32, val: u32) -> Result<()> {
    dma.write(phys, off as usize, &val.to_le_bytes())?;
    dma.sync_for_device(phys + off as u64, 4);
    Ok(())
}

fn mem_write_u64(dma: &mut impl MaliDma, phys: u64, off: u32, val: u64) -> Result<()> {
    dma.write(phys, off as usize, &val.to_le_bytes())?;
    dma.sync_for_device(phys + off as u64, 8);
    Ok(())
}

fn alloc_mcu_buffer(
    dma: &mut (impl MaliDma + MaliPageTables),
    mcu_vm: &mut MaliVm,
    size: u32,
) -> Result<(u64, usize, u64)> {
    if size == 0 {
        return Ok((0, 0, 0));
    }
    let size_u64 = u64::from(size);
    let rounded = size_u64
        .checked_add(MALI_MMU_PAGE_SIZE_U64 - 1)
        .ok_or(ERR_FW_IFACE)?
        & !(MALI_MMU_PAGE_SIZE_U64 - 1);
    let pages = (rounded / MALI_MMU_PAGE_SIZE_U64) as usize;
    let phys = dma.alloc_pages(pages)?;
    let va = match mcu_vm.map_auto(dma, phys, rounded, MmuPerms::new(true, false, true)) {
        Ok(va) => va,
        Err(err) => {
            let _ = dma.free_pages(phys, pages);
            return Err(err);
        }
    };
    Ok((phys, pages, va))
}

fn update_reqs(
    dma: &mut impl MaliDma,
    in_phys: u64,
    req_off: u32,
    val: u32,
    mask: u32,
) -> Result<()> {
    let cur = mem_read_u32(dma, in_phys, req_off)?;
    let new = (cur & !mask) | (val & mask);
    mem_write_u32(dma, in_phys, req_off, new)
}

fn toggle_reqs(
    dma: &mut impl MaliDma,
    in_phys: u64,
    req_off: u32,
    out_phys: u64,
    ack_off: u32,
    mask: u32,
) -> Result<()> {
    let cur = mem_read_u32(dma, in_phys, req_off)?;
    let out = mem_read_u32(dma, out_phys, ack_off)?;
    let new = ((out ^ mask) & mask) | (cur & !mask);
    mem_write_u32(dma, in_phys, req_off, new)
}

// ---------------------------------------------------------------------------
// `#G/mali` backend implementation.
// ---------------------------------------------------------------------------

impl<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform> MaliBackend for MaliCsf<M, D, P> {
    fn info(&mut self) -> Result<MaliInfo> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let info = self.info.ok_or(ERR_NOT_BOOTED)?;
        Ok(MaliInfo {
            gpu_id: info.gpu_id.product_id(),
            cores: info.shader_cores,
            csf_version: info.csf_id,
        })
    }

    fn stats(&mut self) -> MaliStats {
        self.stats
    }

    fn alloc_blob(&mut self, ctx_id: u32, slot: u32, size: u64) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if ctx_id == 0 {
            return Err(ERR_CTX_ID);
        }
        if slot == 0 {
            return Err(ERR_BLOB_SLOT);
        }
        if size == 0 || !size.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) || size > MAX_BLOB_BYTES {
            return Err(ERR_BLOB_SIZE);
        }
        self.ensure_blob_ctx(ctx_id)?;
        {
            let ctx = self.contexts.get(&ctx_id).ok_or(ERR_NO_CTX)?;
            if ctx.blobs.contains_key(&slot) {
                return Err(ERR_BLOB_SLOT);
            }
            if ctx.blobs.len() >= MAX_BLOBS_PER_CTX {
                return Err(ERR_BLOB_SLOT);
            }
        }
        let pages = (size / MALI_MMU_PAGE_SIZE_U64) as usize;
        let phys = self.dma.alloc_pages(pages)?;
        let map_res = {
            let Self { contexts, dma, .. } = self;
            let ctx = contexts.get_mut(&ctx_id).ok_or(ERR_NO_CTX)?;
            let rt = ctx.runtime.as_mut().ok_or(ERR_NO_CTX)?;
            rt.vm.map_auto(dma, phys, size, MmuPerms::new(true, true, true))
        };
        let gpu_va = match map_res {
            Ok(va) => va,
            Err(err) => {
                let _ = self.dma.free_pages(phys, pages);
                return Err(err);
            }
        };
        let as_id = self
            .contexts
            .get(&ctx_id)
            .and_then(|c| c.runtime.as_ref())
            .map(|rt| rt.as_id);
        if let Some(as_id) = as_id
            && let Err(err) = self.flush_as_region(as_id, gpu_va, size)
        {
            {
                let Self { contexts, dma, .. } = self;
                if let Some(ctx) = contexts.get_mut(&ctx_id)
                    && let Some(rt) = ctx.runtime.as_mut()
                {
                    let _ = rt.vm.unmap(dma, gpu_va, size);
                }
            }
            let _ = self.dma.free_pages(phys, pages);
            return Err(err);
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.blobs.insert(slot, Blob { phys, pages, size, gpu_va: Some(gpu_va) });
        }
        Ok(())
    }

    fn free_blob(&mut self, ctx_id: u32, slot: u32) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let blob = {
            let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                return Err(ERR_NO_BLOB);
            };
            ctx.blobs.remove(&slot).ok_or(ERR_NO_BLOB)?
        };
        if let Some(va) = blob.gpu_va {
            let unmap_res = {
                let Self { contexts, dma, .. } = self;
                if let Some(ctx) = contexts.get_mut(&ctx_id)
                    && let Some(rt) = ctx.runtime.as_mut()
                {
                    rt.vm.unmap(dma, va, blob.size)
                } else {
                    Ok(())
                }
            };
            unmap_res?;
            let as_id = self
                .contexts
                .get(&ctx_id)
                .and_then(|c| c.runtime.as_ref())
                .map(|rt| rt.as_id);
            if let Some(as_id) = as_id {
                let _ = self.flush_as_region(as_id, va, blob.size);
            }
        }
        let _ = self.dma.free_pages(blob.phys, blob.pages);
        if let Some(ctx) = self.contexts.get(&ctx_id)
            && ctx.runtime.is_none()
            && ctx.drained
            && ctx.blobs.is_empty()
        {
            self.contexts.remove(&ctx_id);
        }
        Ok(())
    }

    fn write_blob(&mut self, ctx_id: u32, slot: u32, offset: u64, data: &[u8]) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let blob = {
            let Some(ctx) = self.contexts.get(&ctx_id) else {
                return Err(ERR_NO_BLOB);
            };
            *ctx.blobs.get(&slot).ok_or(ERR_NO_BLOB)?
        };
        let len = data.len() as u64;
        if offset > blob.size || len > blob.size - offset {
            return Err(ERR_BLOB_SIZE);
        }
        self.dma.write(blob.phys, offset as usize, data)?;
        self.dma.sync_for_device(blob.phys + offset, data.len());
        Ok(())
    }

    fn read_blob(&mut self, ctx_id: u32, slot: u32, offset: u64, out: &mut [u8]) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let blob = {
            let Some(ctx) = self.contexts.get(&ctx_id) else {
                return Err(ERR_NO_BLOB);
            };
            *ctx.blobs.get(&slot).ok_or(ERR_NO_BLOB)?
        };
        let len = out.len() as u64;
        if offset > blob.size || len > blob.size - offset {
            return Err(ERR_BLOB_SIZE);
        }
        self.dma.sync_for_cpu(blob.phys + offset, out.len());
        self.dma.read(blob.phys, offset as usize, out)?;
        Ok(())
    }

    fn submit(&mut self, ctx_id: u32, fence: u64, cmd: &[u8]) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if ctx_id == 0 {
            return Err(ERR_CTX_ID);
        }
        if fence == 0 {
            return Err(ERR_FENCE_INVALID);
        }
        if cmd.is_empty() || cmd.len() > MAX_MALI_COMMAND_BYTES || !cmd.len().is_multiple_of(4) {
            return Err(ERR_CMD_SIZE);
        }
        self.ensure_context_runtime(ctx_id)?;
        self.refresh_queue_extract(ctx_id);
        {
            let ctx = self.contexts.get(&ctx_id).ok_or(ERR_NO_CTX)?;
            if ctx.drained {
                return Err(ERR_CTX_DRAINED);
            }
            if ctx.needs_recreate {
                return Err(ERR_CTX_RECREATE);
            }
            if ctx.faulted {
                return Err(ERR_CTX_FAULTED);
            }
            if fence <= ctx.last_fence {
                return Err(ERR_FENCE_ORDER);
            }
            let rt = ctx.runtime.as_ref().ok_or(ERR_NO_CTX)?;
            if rt.queue.pending.len() >= MAX_PENDING_JOBS {
                return Err(ERR_FENCE_LIMIT);
            }
            let used = rt.queue.insert - rt.queue.extract;
            if used.saturating_add(JOB_RING_BYTES as u64) > rt.queue.ring_size as u64 {
                return Err(ERR_RING_FULL);
            }
        }
        let padded_len = cmd.len().div_ceil(8) * 8;
        let cs_pages = padded_len.div_ceil(MALI_MMU_PAGE_SIZE);
        let cs_size = (cs_pages * MALI_MMU_PAGE_SIZE) as u64;
        let cs_phys = self.dma.alloc_pages(cs_pages)?;
        self.dma.write(cs_phys, 0, cmd)?;
        self.dma.sync_for_device(cs_phys, padded_len);
        let cs_va = {
            let Self { contexts, dma, .. } = self;
            let ctx = contexts.get_mut(&ctx_id).ok_or(ERR_NO_CTX)?;
            let rt = ctx.runtime.as_mut().ok_or(ERR_NO_CTX)?;
            match rt.vm.map_auto(dma, cs_phys, cs_size, MmuPerms::new(true, false, false)) {
                Ok(va) => va,
                Err(err) => {
                    let _ = dma.free_pages(cs_phys, cs_pages);
                    return Err(err);
                }
            }
        };
        let as_id = self
            .contexts
            .get(&ctx_id)
            .and_then(|c| c.runtime.as_ref())
            .map(|rt| rt.as_id)
            .ok_or(ERR_NO_CTX)?;
        if let Err(err) = self.flush_as_region(as_id, cs_va, cs_size) {
            {
                let Self { contexts, dma, .. } = self;
                if let Some(ctx) = contexts.get_mut(&ctx_id)
                    && let Some(rt) = ctx.runtime.as_mut()
                {
                    let _ = rt.vm.unmap(dma, cs_va, cs_size);
                }
            }
            let _ = self.dma.free_pages(cs_phys, cs_pages);
            return Err(err);
        }
        let csg_id = self
            .contexts
            .get(&ctx_id)
            .and_then(|c| c.runtime.as_ref())
            .map(|rt| rt.csg_id)
            .ok_or(ERR_NO_CTX)?;
        let cs_info = self.cs_ifaces[csg_id as usize][0];
        let addr_reg = (cs_info.work_regs - CSF_UNPRESERVED_REG_COUNT) as u8;
        let val_reg = addr_reg + 2;
        let waitall_mask = scoreboard_mask(cs_info.scoreboards);
        let job_words = {
            let rt = self
                .contexts
                .get(&ctx_id)
                .and_then(|c| c.runtime.as_ref())
                .ok_or(ERR_NO_CTX)?;
            encode_ring_job(
                addr_reg,
                val_reg,
                cs_va,
                padded_len as u32,
                rt.queue.sync_va,
                0,
                waitall_mask,
            )
        };
        let (ring_phys, ring_size, ring_start, iface_phys, doorbell_id) = {
            let rt = self
                .contexts
                .get(&ctx_id)
                .and_then(|c| c.runtime.as_ref())
                .ok_or(ERR_NO_CTX)?;
            (
                rt.queue.ring_phys,
                rt.queue.ring_size,
                rt.queue.insert,
                rt.queue.iface_phys,
                rt.queue.doorbell_id,
            )
        };
        for (i, word) in job_words.iter().enumerate() {
            let off = ((ring_start + (i as u64) * 8) % ring_size as u64) as usize;
            self.dma.write(ring_phys, off, &word.to_le_bytes())?;
        }
        self.dma.sync_for_device(ring_phys, ring_size);
        let out_extract = mem_read_u64(&mut self.dma, iface_phys, 4096 + RINGBUF_OUTPUT_EXTRACT)?;
        mem_write_u64(&mut self.dma, iface_phys, RINGBUF_INPUT_EXTRACT, out_extract)?;
        let new_insert = ring_start + JOB_RING_BYTES as u64;
        mem_write_u64(&mut self.dma, iface_phys, RINGBUF_INPUT_INSERT, new_insert)?;
        self.dma.sync_for_device(iface_phys, QUEUE_IFACE_PAGES * MALI_MMU_PAGE_SIZE);
        MaliDma::fence(&mut self.dma, Ordering::Release);
        {
            let ctx = self.contexts.get_mut(&ctx_id).ok_or(ERR_NO_CTX)?;
            let rt = ctx.runtime.as_mut().ok_or(ERR_NO_CTX)?;
            rt.queue.insert = new_insert;
            if out_extract > rt.queue.extract {
                rt.queue.extract = out_extract;
            }
            rt.queue.sync_target = rt.queue.sync_target.saturating_add(1);
            let target = rt.queue.sync_target;
            rt.queue.pending.push_back(InFlightJob {
                fence,
                cs_phys,
                cs_pages,
                cs_va,
                cs_size,
                sync_target: target,
            });
            let _ = target;
            ctx.last_fence = fence;
            let _ = target;
        }
        self.stats.submitted = self.stats.submitted.saturating_add(1);
        self.mmio.write32(super::mali::csf_doorbell(doorbell_id), 1);
        Ok(())
    }

    fn fence_completed(&mut self, ctx_id: u32, fence: u64) -> Result<bool> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if fence == 0 {
            return Err(ERR_FENCE_INVALID);
        }
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err(ERR_NO_CTX);
        };
        if ctx.drained {
            return Err(ERR_CTX_DRAINED);
        }
        if ctx.faulted {
            return Err(ERR_CTX_FAULTED);
        }
        if ctx.needs_recreate {
            return Err(ERR_CTX_RECREATE);
        }
        self.retire_completed(ctx_id)?;
        Ok(self.contexts.get(&ctx_id).is_some_and(|c| c.retired_fence >= fence))
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        if fence == 0 {
            return Err(ERR_FENCE_INVALID);
        }
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err(ERR_NO_CTX);
        };
        if ctx.drained {
            return Err(ERR_CTX_DRAINED);
        }
        if ctx.faulted {
            return Err(ERR_CTX_FAULTED);
        }
        if ctx.needs_recreate {
            return Err(ERR_CTX_RECREATE);
        }
        if fence > ctx.last_fence {
            return Err(ERR_FENCE_NOT_EMITTED);
        }
        for _ in 0..self.platform.wait_poll_limit() {
            let _ = self.handle_job_irq()?;
            let _ = self.handle_mmu_irq()?;
            if self.contexts.get(&ctx_id).is_some_and(|c| c.faulted) {
                return Err(ERR_CTX_FAULTED);
            }
            if self.contexts.get(&ctx_id).is_some_and(|c| c.needs_recreate) {
                return Err(ERR_CTX_RECREATE);
            }
            self.retire_completed(ctx_id)?;
            if self.contexts.get(&ctx_id).is_some_and(|c| c.retired_fence >= fence) {
                return Ok(());
            }
            self.platform.wait_us(1);
        }
        Err(ERR_FENCE_TIMEOUT)
    }

    fn drain_context(&mut self, ctx_id: u32) -> Result<()> {
        if !self.booted {
            return Err(ERR_NOT_BOOTED);
        }
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Ok(());
        };
        if ctx.runtime.is_none() {
            if ctx.drained && ctx.blobs.is_empty() {
                self.contexts.remove(&ctx_id);
            }
            return Ok(());
        }
        self.teardown_context_runtime(ctx_id, true)
    }
}
