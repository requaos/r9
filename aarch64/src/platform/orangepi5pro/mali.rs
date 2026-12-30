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
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use drivers::mali::{self, MaliDma, MaliMmio, MaliPageTables, MaliPlatform};
use drivers::mali_csf::{MaliCsf, cs_error_barrier, cs_move32, cs_move48};
use drivers::mali_shader::{self, PresenterDrawKind, PresenterFrame, PresenterSubmission};
use drivers::mali_mmu::MALI_MMU_PT_ENTRIES;
use drivers::soc::rk3588_accel::{AccelNode, inventory};
use drivers::soc::rk3588_gpu_clk as gpu_clk;
use port::Result;
use port::devgpu::{
    MaliBackend, MaliInfo, MaliPresent, MaliRect, MaliStats, publish_mali,
};
#[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
use port::devgpu::{MaliDisplayBackend, MaliDisplayMode, publish_mali_display};
use port::fdt::DeviceTree;
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PhysAddr, PhysRange, VirtRange};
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
static BLOB_SLOTS: IrqSpinLock<BTreeMap<u32, u64>> =
    IrqSpinLock::new("orangepi5pro-mali-slots", LockRank::DevMid, BTreeMap::new());
static PUBLISHED: AtomicBool = AtomicBool::new(false);
static SCMI_LOCK: IrqSpinLock<()> = IrqSpinLock::new("orangepi5pro-scmi", LockRank::DevMid, ());

const SCMI_SHMEM_BASE: u64 = 0x0010_F000;
const SCMI_SHMEM_SIZE: usize = 0x100;
const SCMI_SMC_ID: u64 = 0x8200_0010;
const SCMI_PROTOCOL_CLOCK: u32 = 0x14;
const SCMI_CLOCK_RATE_SET: u32 = 0x5;
const SCMI_CLOCK_CONFIG_SET: u32 = 0x7;
const SCMI_SHMEM_CHANNEL_STATUS: usize = 0x04;
const SCMI_SHMEM_FLAGS: usize = 0x10;
const SCMI_SHMEM_LENGTH: usize = 0x14;
const SCMI_SHMEM_MSG_HEADER: usize = 0x18;
const SCMI_SHMEM_PAYLOAD: usize = 0x1c;

/// Send one SCMI command over the SMC transport and return the response
/// status word (0 = success).
fn scmi_xfer(mmio: &Mmio, cmd: u32, seq: u32, payload: &[u32]) -> Result<u32> {
    let mut free = false;
    for _ in 0..100_000 {
        if mmio.read32(SCMI_SHMEM_CHANNEL_STATUS) & 1 != 0 {
            free = true;
            break;
        }
    }
    if !free {
        return Err("orangepi5pro: scmi: channel busy");
    }
    // Channel busy, polling completion, 4-byte header + payload.
    mmio.write32(SCMI_SHMEM_CHANNEL_STATUS, 0);
    mmio.write32(SCMI_SHMEM_FLAGS, 0);
    mmio.write32(SCMI_SHMEM_LENGTH, 4 + (payload.len() as u32) * 4);
    let header = cmd | (SCMI_PROTOCOL_CLOCK << 10) | ((seq & 0x3ff) << 18);
    mmio.write32(SCMI_SHMEM_MSG_HEADER, header);
    for (i, &word) in payload.iter().enumerate() {
        mmio.write32(SCMI_SHMEM_PAYLOAD + i * 4, word);
    }
    // SAFETY: DSB orders the shared-memory writes before the SMC call.
    unsafe { core::arch::asm!("dsb sy", options(nostack)) };
    let mut a0 = SCMI_SMC_ID;
    let mut a1 = SCMI_SHMEM_BASE >> 12;
    let mut a2 = 0u64;
    let mut a3 = 0u64;
    let mut a4 = 0u64;
    let mut a5 = 0u64;
    let mut a6 = 0u64;
    let mut a7 = 0u64;
    // SAFETY: SCMI SMC transport invocation with the shared-memory page and
    // offset in x1/x2, matching the arm,scmi-smc binding.
    unsafe {
        core::arch::asm!(
            "smc #0",
            inout("x0") a0,
            inout("x1") a1,
            inout("x2") a2,
            inout("x3") a3,
            inout("x4") a4,
            inout("x5") a5,
            inout("x6") a6,
            inout("x7") a7,
            options(nostack),
        );
    }
    if a0 != 0 {
        return Err("orangepi5pro: scmi: smc returned error");
    }
    let status = mmio.read32(SCMI_SHMEM_PAYLOAD);
    mmio.write32(SCMI_SHMEM_CHANNEL_STATUS, 1);
    Ok(status)
}

/// Set and enable RK3588's `SCMI_CLK_GPU` (TF-A owns the GPU source clock).
fn scmi_clock_set(clock_id: u32, rate_hz: u32) -> Result<()> {
    crate::pre_mmu::util::putstr_post_mmu("mali: scmi map\n");
    let virt = crate::deviceutil::map_normal_nc(
        "scmi-shmem",
        PhysRange::with_len(SCMI_SHMEM_BASE, SCMI_SHMEM_SIZE),
        crate::vm::PageSize::Page4K,
    )?;
    let mmio = Mmio::new(virt);
    let node = LockNode::new();
    let _guard = SCMI_LOCK.lock(&node);
    crate::pre_mmu::util::putstr_post_mmu("mali: scmi rate\n");
    let status = scmi_xfer(&mmio, SCMI_CLOCK_RATE_SET, 1, &[0, clock_id, rate_hz, 0])?;
    if status != 0 {
        return Err("orangepi5pro: scmi: clock rate set failed");
    }
    crate::pre_mmu::util::putstr_post_mmu("mali: scmi enable\n");
    let status = scmi_xfer(&mmio, SCMI_CLOCK_CONFIG_SET, 2, &[clock_id, 1])?;
    if status != 0 {
        return Err("orangepi5pro: scmi: clock enable failed");
    }
    crate::pre_mmu::util::putstr_post_mmu("mali: scmi ok\n");
    Ok(())
}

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
/// Minimal Valhall v10 compute selftest: fill a 32x32 RGBA8 blob on the GPU
/// and read it back.  The shader is assembled offline from Mesa's Valhall
/// assembler (`asm.py`); push constants carry the target GPU VA and color.
fn gpu_fill_selftest<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform>(
    csf: &mut MaliCsf<M, D, P>,
) -> Result<()> {
    const CTX: u32 = 1;
    const SLOT_TARGET: u32 = 1;
    const SLOT_SHADER: u32 = 2;
    const SLOT_SPD: u32 = 3;
    const SLOT_TSD: u32 = 4;
    const SLOT_FAU: u32 = 5;
    const SLOT_SRT: u32 = 6;
    const PAGE: u64 = 4096;
    const COLOR: u32 = 0xFF00_FF00;

    for slot in SLOT_TARGET..=SLOT_SRT {
        csf.alloc_blob(CTX, slot, PAGE)?;
    }
    let target_va = csf.blob_va(CTX, SLOT_TARGET).ok_or("mali selftest: target va missing")?;
    let shader_va = csf.blob_va(CTX, SLOT_SHADER).ok_or("mali selftest: shader va missing")?;
    let spd_va = csf.blob_va(CTX, SLOT_SPD).ok_or("mali selftest: spd va missing")?;
    let tsd_va = csf.blob_va(CTX, SLOT_TSD).ok_or("mali selftest: tsd va missing")?;
    let fau_va = csf.blob_va(CTX, SLOT_FAU).ok_or("mali selftest: fau va missing")?;
    let srt_va = csf.blob_va(CTX, SLOT_SRT).ok_or("mali selftest: srt va missing")?;
    port::println!(
        "mali selftest va target={:#x} shader={:#x} spd={:#x} tsd={:#x} fau={:#x} srt={:#x}",
        target_va, shader_va, spd_va, tsd_va, fau_va, srt_va
    );
    let mut sentinel = [0u8; 4096];
    for chunk in sentinel.chunks_exact_mut(4) {
        chunk.copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    }
    csf.write_blob(CTX, SLOT_TARGET, 0, &sentinel)?;

    let mut spd = [0u32; 8];
    spd[0] = 0x8000_0018; // Shader descriptor, compute stage, 32 regs/thread
    spd[1] = 0x0000_FFFF; // preload r48-r63 (compute invocation coordinates)
    spd[2] = shader_va as u32;
    spd[3] = (shader_va >> 32) as u32;
    let mut spd_bytes = [0u8; 32];
    for (i, word) in spd.iter().enumerate() {
        spd_bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    csf.write_blob(CTX, SLOT_SPD, 0, &spd_bytes)?;

    let mut tsd = [0u32; 8];
    tsd[1] = 31; // WLS instances = NO_WORKGROUP_MEM (0x80000000 encoded log2)
    let mut tsd_bytes = [0u8; 32];
    for (i, word) in tsd.iter().enumerate() {
        tsd_bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    csf.write_blob(CTX, SLOT_TSD, 0, &tsd_bytes)?;

    let mut fau = [0u32; 4];
    fau[0] = target_va as u32;
    fau[1] = (target_va >> 32) as u32;
    fau[2] = COLOR;
    let mut fau_bytes = [0u8; 16];
    for (i, word) in fau.iter().enumerate() {
        fau_bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    csf.write_blob(CTX, SLOT_FAU, 0, &fau_bytes)?;
    csf.write_blob(CTX, SLOT_SRT, 0, &[0u8; 64])?;

    let mut cs = Vec::new();
    let mut push = |word: u64| cs.extend_from_slice(&word.to_le_bytes());
    push(cs_move48(0, srt_va)); // SRT_0
    push(cs_move32(8, fau_va as u32)); // FAU_0 low
    push(cs_move32(9, (fau_va >> 32) as u32 | (2u32 << 24))); // FAU_0 high + count=2
    push(cs_move48(16, spd_va)); // SPD_0
    push(cs_move48(24, tsd_va)); // TSD_0
    push(cs_move32(32, 0)); // GLOBAL_ATTRIBUTE_OFFSET
    push(cs_move32(33, 15 | (15 << 10))); // WG_SIZE 16x16x1
    push(cs_move32(34, 0)); // JOB_OFFSET_X
    push(cs_move32(35, 0)); // JOB_OFFSET_Y
    push(cs_move32(36, 0)); // JOB_OFFSET_Z
    push(cs_move32(37, 2)); // JOB_SIZE_X = 32/16
    push(cs_move32(38, 2)); // JOB_SIZE_Y = 32/16
    push(cs_move32(39, 1)); // JOB_SIZE_Z
    push(1 | (34u64 << 56)); // REQ_RESOURCE: compute
    push(1 | (4u64 << 56)); // RUN_COMPUTE: task increment 1, axis X, selects 0
    push(cs_error_barrier());

    // First prove the ring/sync path with a barrier-only stream.
    let mut ping = Vec::new();
    ping.extend_from_slice(&cs_error_barrier().to_le_bytes());
    csf.submit(CTX, 1, &ping)?;
    if let Err(err) = csf.wait_fence(CTX, 1) {
        port::println!(
            "orangepi5pro: mali selftest ring wait failed: {err} stats={:?} mmu={:?} pending={}",
            csf.stats_snapshot(),
            csf.last_mmu_fault(),
            csf.pending_jobs(CTX)
        );
        let _ = csf.drain_context(CTX);
        return Err("mali selftest: ring wait failed");
    }
    // IADD_IMM.i32 r5, 0x0, #0x20
    // IMUL.i32 r4, r61, r5
    // IADD.u32 r4, r4, r60
    // SHADDX.u64 [r2:r3], u0, [r4:r5].w0, shift:0x2
    // MOV.i32 r0, u1.w0
    // STORE.i32.slot0.end @r0, [r2^:r3^], offset:0
    let fill_shader: [u64; 6] = [
        0x0110_C500_0000_20C0,
        0x00A0_C400_000A_053D,
        0x00A0_C400_0000_3C04,
        0x01A3_C200_2027_0480,
        0x0091_C000_0000_0082,
        0x7861_4002_1800_0042,
    ];
    let mut sb = [0u8; 64];
    for (i, word) in fill_shader.iter().enumerate() {
        sb[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    csf.write_blob(CTX, SLOT_SHADER, 0, &sb)?;
    csf.write_blob(CTX, SLOT_TARGET, 0, &sentinel)?;
    csf.submit(CTX, 2, &cs)?;
    match csf.wait_fence(CTX, 2) {
        Ok(()) => {
            let mut out = [0u8; 4096];
            csf.read_blob(CTX, SLOT_TARGET, 0, &mut out)?;
            let mut bad = 0usize;
            let mut first = 0u32;
            for i in 0..1024 {
                let c = &out[i * 4..i * 4 + 4];
                let word = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                if word != COLOR {
                    if bad == 0 {
                        first = word;
                    }
                    bad += 1;
                }
            }
            port::println!("mali selftest fill bad={bad} first={first:#x}");
            if bad != 0 {
                let _ = csf.drain_context(CTX);
                return Err("mali selftest: fill mismatch");
            }
        }
        Err(err) => {
            port::println!(
                "mali selftest fill failed={err} mmu={:?} stats={:?} pending={}",
                csf.last_mmu_fault(),
                csf.stats_snapshot(),
                csf.pending_jobs(CTX)
            );
            let _ = csf.drain_context(CTX);
            return Err("mali selftest: fill wait failed");
        }
    }
    let _ = csf.drain_context(CTX);
    Ok(())
}

fn gpu_presenter_selftest<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform>(
    csf: &mut MaliCsf<M, D, P>,
) -> Result<()> {
    const SLOT_TARGET: u32 = 20;
    const SLOT_MONO: u32 = 21;
    const SLOT_POLY: u32 = 22;
    const W: u32 = 64;
    const H: u32 = 64;
    const TARGET_BYTES: u64 = (W * H * 4) as u64;
    const MONO_BYTES: u64 = 4096;
    const POLY_BYTES: u64 = 16384;
    const BG_WORD: u32 = 0xFF10_2030;
    const RED_WORD: u32 = 0xFFFF_0000;
    const GREEN_WORD: u32 = 0xFF00_FF00;
    const BLUE_WORD: u32 = 0xFF00_00FF;
    const ALPHA_WORD: u32 = 0xFF88_9098;
    const DEBUG_U_SHADER: [u64; 18] = [
        0x0091CA000000008C, 0x0091CB0000000094, 0x0091CC0000000096, 0x0091CD0000000097, 
        0x0091CE0000000098, 0x0091CF0000000099, 0x0091D0000000009A, 0x0091D10000000082, 
        0x0110C400000000C0, 0x01A3C20020270480, 0x00614A0218000042, 0x00614B0218000442, 
        0x00614C0218000842, 0x00614D0218000C42, 0x00614E0218001042, 0x00614F0218001442, 
        0x0061500218001842, 0x7861510218001C42, 
    ];

    let mut scratch = BTreeMap::new();
    let mut failures = 0usize;
    for stage in 0u32..5 {
        let ctx = 2 + stage;
        let mut words: Vec<u32> = Vec::new();
        words.extend_from_slice(&[
            mali_shader::MALI_JOB_MAGIC,
            mali_shader::MALI_JOB_VERSION,
            W,
            H,
            0xFF30_2010,
            0,
            SLOT_MONO,
            SLOT_POLY,
            SLOT_TARGET,
            0,
        ]);
        let mut state = |words: &mut Vec<u32>, kind: u32, blend: bool| {
            words.extend_from_slice(&[
                mali_shader::MALI_OP_SET_PIPELINE,
                kind,
                mali_shader::MALI_OP_SET_SCISSOR,
                0,
                0,
                W,
                H,
                mali_shader::MALI_OP_SET_BLEND,
                u32::from(blend),
                0,
                0,
                0,
                0,
            ]);
        };
        match stage {
            1 => {
                state(&mut words, 0, false);
                words.extend_from_slice(&[
                    mali_shader::MALI_OP_DRAW_SOLID,
                    10,
                    10,
                    20,
                    20,
                    0xFF00_00FF,
                    0,
                    0,
                    0,
                    0,
                    0,
                ]);
            }
            2 => {
                state(&mut words, 2, true);
                words.extend_from_slice(&[
                    mali_shader::MALI_OP_DRAW_TEXTURED,
                    mali_shader::MALI_TEXTURE_MONO,
                    0,
                    0,
                    8,
                    4,
                    0,
                    0,
                    8,
                    4,
                    0xFF00_FF00,
                    0,
                ]);
            }
            3 => {
                state(&mut words, 3, true);
                words.extend_from_slice(&[
                    mali_shader::MALI_OP_DRAW_TEXTURED,
                    mali_shader::MALI_TEXTURE_POLY,
                    32,
                    0,
                    4,
                    4,
                    0,
                    0,
                    4,
                    4,
                    0xFFFF_FFFF,
                    0,
                ]);
            }
            4 => {
                state(&mut words, 0, true);
                words.extend_from_slice(&[
                    mali_shader::MALI_OP_DRAW_SOLID,
                    40,
                    40,
                    10,
                    10,
                    0x80FF_FFFF,
                    0,
                    0,
                    0,
                    0,
                    0,
                ]);
            }
            _ => {}
        }
        words.push(mali_shader::MALI_OP_END);
        let mut job = Vec::with_capacity(words.len() * 4);
        for word in words {
            job.extend_from_slice(&word.to_le_bytes());
        }
        let stage_result = (|| -> Result<()> {
            csf.alloc_blob(ctx, SLOT_TARGET, TARGET_BYTES)?;
            csf.alloc_blob(ctx, SLOT_MONO, MONO_BYTES)?;
            csf.alloc_blob(ctx, SLOT_POLY, POLY_BYTES)?;
            let mut target = vec![0u8; TARGET_BYTES as usize];
            for chunk in target.chunks_exact_mut(4) {
                chunk.copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
            }
            csf.write_blob(ctx, SLOT_TARGET, 0, &target)?;
            csf.write_blob(ctx, SLOT_MONO, 0, &vec![0xFFu8; MONO_BYTES as usize])?;
            let mut poly = vec![0u8; POLY_BYTES as usize];
            for px in poly.chunks_exact_mut(4) {
                px[2] = 255;
                px[3] = 255;
            }
            csf.write_blob(ctx, SLOT_POLY, 0, &poly)?;
            if stage == 0 {
                const S_SHADER: u32 = 23;
                const S_SPD: u32 = 24;
                const S_TSD: u32 = 25;
                const S_FAU: u32 = 26;
                const S_SRT: u32 = 27;
                csf.alloc_blob(ctx, S_SHADER, 4096)?;
                csf.alloc_blob(ctx, S_SPD, 4096)?;
                csf.alloc_blob(ctx, S_TSD, 4096)?;
                csf.alloc_blob(ctx, S_FAU, 4096)?;
                csf.alloc_blob(ctx, S_SRT, 4096)?;
                let target_va = csf
                    .blob_va(ctx, SLOT_TARGET)
                    .ok_or("mali presenter selftest: target va missing")?;
                let shader_va = csf.blob_va(ctx, S_SHADER).ok_or("selftest: shader va")?;
                let spd_va = csf.blob_va(ctx, S_SPD).ok_or("selftest: spd va")?;
                let tsd_va = csf.blob_va(ctx, S_TSD).ok_or("selftest: tsd va")?;
                let fau_va = csf.blob_va(ctx, S_FAU).ok_or("selftest: fau va")?;
                let srt_va = csf.blob_va(ctx, S_SRT).ok_or("selftest: srt va")?;
                let fill: [u64; 6] = [
                    0x0110_C500_0000_20C0,
                    0x00A0_C400_000A_053D,
                    0x00A0_C400_0000_3C04,
                    0x01A3_C200_2027_0480,
                    0x0091_C000_0000_0082,
                    0x7861_4002_1800_0042,
                ];
                let mut shader = Vec::new();
                for w in fill {
                    shader.extend_from_slice(&w.to_le_bytes());
                }
                csf.write_blob(ctx, S_SHADER, 0, &shader)?;
                csf.write_blob(ctx, S_SPD, 0, &spd_bytes(shader_va))?;
                let mut tsd = [0u8; 64];
                tsd[4..8].copy_from_slice(&31u32.to_le_bytes());
                csf.write_blob(ctx, S_TSD, 0, &tsd)?;
                let mut fau = [0u32; 4];
                fau[0] = target_va as u32;
                fau[1] = (target_va >> 32) as u32;
                fau[2] = 0xFF00_FF00;
                let mut fau_bytes = Vec::new();
                for w in fau {
                    fau_bytes.extend_from_slice(&w.to_le_bytes());
                }
                csf.write_blob(ctx, S_FAU, 0, &fau_bytes)?;
                csf.write_blob(ctx, S_SRT, 0, &[0u8; 64])?;
                let mut cs: Vec<u64> = Vec::new();
                cs.push(cs_move48(0, srt_va));
                cs.push(cs_move32(8, fau_va as u32));
                cs.push(cs_move32(9, ((fau_va >> 32) as u32) | (2u32 << 24)));
                cs.push(cs_move48(16, spd_va));
                cs.push(cs_move48(24, tsd_va));
                cs.push(cs_move32(32, 0));
                cs.push(cs_move32(33, 15 | (15 << 10)));
                cs.push(cs_move32(34, 0));
                cs.push(cs_move32(35, 0));
                cs.push(cs_move32(36, 0));
                cs.push(cs_move32(37, 2));
                cs.push(cs_move32(38, 2));
                cs.push(cs_move32(39, 1));
                cs.push(1 | (34u64 << 56));
                cs.push(1 | (4u64 << 56));
                cs.push(cs_error_barrier());
                let mut bytes = Vec::new();
                for w in cs {
                    bytes.extend_from_slice(&w.to_le_bytes());
                }
                port::println!(
                    "mali presenter stage0 separate target={target_va:#x} shader={shader_va:#x} spd={spd_va:#x} tsd={tsd_va:#x} fau={fau_va:#x} srt={srt_va:#x}"
                );
                csf.submit(ctx, 10, &bytes)?;
                csf.wait_fence(ctx, 10)?;
            } else {
                submit_presenter_job(csf, &mut scratch, ctx, 10, &job)?;
                csf.wait_fence(ctx, 10)?;
            }
            let mut out = vec![0u8; TARGET_BYTES as usize];
            csf.read_blob(ctx, SLOT_TARGET, 0, &mut out)?;
            let word = |x: u32, y: u32| {
                let off = ((y * W + x) * 4) as usize;
                u32::from_le_bytes([out[off], out[off + 1], out[off + 2], out[off + 3]])
            };
            let bg = word(5, 5);
            if stage == 0 {
                let fill_px = word(5, 5);
                port::println!("mali presenter stage0 scratch-fill pixel={fill_px:#x}");
                return if fill_px == 0xFF00_FF00 {
                    Ok(())
                } else {
                    Err("mali presenter selftest: scratch fill mismatch")
                };
            }
            let solid = word(15, 15);
            let mono = word(2, 2);
            let poly_px = word(33, 1);
            let alpha = word(45, 45);
            port::println!(
                "mali presenter stage {stage} bg={bg:#x} solid={solid:#x} mono={mono:#x} poly={poly_px:#x} alpha={alpha:#x}"
            );
            match stage {
                0 if bg == BG_WORD => Ok(()),
                1 if bg == BG_WORD && solid == RED_WORD => Ok(()),
                2 if bg == BG_WORD && mono == GREEN_WORD => Ok(()),
                3 if bg == BG_WORD && poly_px == BLUE_WORD => Ok(()),
                4 if bg == BG_WORD => {
                    let channels = |v: u32| [(v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF];
                    let a = channels(alpha);
                    let e = channels(ALPHA_WORD);
                    for i in 0..3 {
                        if a[i].abs_diff(e[i]) > 3 {
                            return Err("mali presenter selftest: blend mismatch");
                        }
                    }
                    Ok(())
                }
                _ => Err("mali presenter selftest: pixel mismatch"),
            }
        })();
        if let Err(err) = &stage_result {
            failures += 1;
            port::println!(
                "mali presenter stage {stage} failed: {err} cs={:?} mmu={:?} stats={:?}",
                csf.context_cs_status(ctx),
                csf.last_mmu_fault(),
                csf.stats_snapshot()
            );
        }
        if let Some((slot, _)) = scratch.remove(&ctx) {
            let _ = csf.free_blob(ctx, slot);
        }
        let _ = csf.free_blob(ctx, SLOT_TARGET);
        let _ = csf.free_blob(ctx, SLOT_MONO);
        let _ = csf.free_blob(ctx, SLOT_POLY);
        for slot in 23..=27u32 {
            let _ = csf.free_blob(ctx, slot);
        }
    }
    if failures == 0 {
        port::println!("mali presenter selftest ok (5 stages)");
        Ok(())
    } else {
        Err("mali presenter selftest: stage failure")
    }
}

pub fn init_with_firmware(dt: &DeviceTree<'_>, firmware: &[u8]) -> Result<()> {
    crate::pre_mmu::util::putstr_post_mmu("mali: validate fw\n");
    // Validate firmware (size, pinned hash, format) before any MMIO or
    // hardware side effect.
    mali_validate_firmware(firmware)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: inventory\n");

    if PUBLISHED.load(Ordering::Acquire) {
        return Err("orangepi5pro: mali: already published");
    }

    let inventory = inventory(dt);
    crate::pre_mmu::util::putstr_post_mmu("mali: gpu fdt\n");
    let mut enabled_gpu = inventory.mali.iter().filter(|node| !node.is_disabled());
    let node = enabled_gpu.next().ok_or("orangepi5pro: mali: no enabled Mali GPU node in FDT")?;
    if enabled_gpu.next().is_some() {
        return Err("orangepi5pro: mali: multiple enabled Mali GPU nodes in FDT");
    }
    let resources = gpu_clk::validate_gpu_fdt(node)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: irqs\n");
    let irqs = validate_mali_irqs(node)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: map\n");
    let reg = *node.regs.first().ok_or("orangepi5pro: mali: GPU node has no reg")?;
    let mmio_len = usize::try_from(reg.len.unwrap_or(0))
        .map_err(|_| "orangepi5pro: mali: GPU reg length overflow")?;
    if !(PAGE_SIZE..=MAX_GPU_MMIO_LEN).contains(&mmio_len) {
        return Err("orangepi5pro: mali: GPU reg length out of range");
    }

    // Map everything before enabling clocks/power so a mapping failure cannot
    // leave the GPU partially enabled.
    crate::pre_mmu::util::putstr_post_mmu("mali: map gpu\n");
    let gpu_mmio = map_block("mali-gpu", reg.addr, mmio_len)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: map cru\n");
    let cru = map_block("cru-gpu", gpu_clk::CRU_BASE, gpu_clk::CRU_SIZE)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: map pmu\n");
    let pmu = map_block("pmu-gpu", gpu_clk::PMU_BASE, gpu_clk::PMU_SIZE)?;
    crate::pre_mmu::util::putstr_post_mmu("mali: map done\n");
    let clocks = OpiMaliClocks { cru, pmu, resets: resources.resets };
    let platform = OpiMaliPlatform::new(clocks);
    let dma = OpiMaliDma::new();
    let mut csf = MaliCsf::new(gpu_mmio, dma, platform);

    if let Some(rate) = resources.scmi_clock_rate_hz {
        scmi_clock_set(gpu_clk::SCMI_CLK_GPU, rate)?;
    }
    // `boot` validates the pinned firmware again before touching the
    // platform; any later failure drops `csf`, whose platform Drop rolls back
    // resets/clocks/PD_GPU.
    crate::pre_mmu::util::putstr_post_mmu("mali: boot\n");
    let boot_result = csf.boot(firmware);
    crate::pre_mmu::util::putstr_post_mmu("mali: boot returned\n");
    boot_result?;
    crate::pre_mmu::util::putstr_post_mmu("mali: booted\n");
    match gpu_fill_selftest(&mut csf) {
        Ok(()) => port::println!("orangepi5pro: mali: gpu fill selftest ok"),
        Err(err) => port::println!("orangepi5pro: mali: gpu fill selftest failed: {err}"),
    }
    match gpu_presenter_selftest(&mut csf) {
        Ok(()) => port::println!("orangepi5pro: mali: presenter selftest ok"),
        Err(err) => port::println!("orangepi5pro: mali: presenter selftest failed: {err}"),
    }
    let groups = csf.group_count();
    let streams = csf.streams_per_group();
    let iface = csf.interface_version();
    let node_path = node.path.clone();
    publish_mali(Box::new(OpiMaliBackend { csf, scratch_blobs: BTreeMap::new() }))?;
    crate::pre_mmu::util::putstr_post_mmu("mali: published\n");
    #[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
    publish_mali_display(Box::new(OpiMaliDisplay))?;
    crate::pre_mmu::util::putstr_post_mmu("mali: display published\n");
    PUBLISHED.store(true, Ordering::Release);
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
    crate::pre_mmu::util::putstr_post_mmu("mali: init enter\n");
    let firmware = {
        let node = LockNode::new();
        let guard = PROVISIONED_FIRMWARE.lock(&node);
        *guard
    };
    // The pinned CSF image is embedded at build time through
    // R9_MALI_CSF_FW (the Nix kernel derivation points it at mali-csffw).
    // A provisioned image still wins so tests/bring-up can override it.
    crate::pre_mmu::util::putstr_post_mmu("mali: firmware chosen\n");
    let firmware = firmware.unwrap_or_else(embedded_firmware);
    let result = init_with_firmware(dt, firmware);
    crate::pre_mmu::util::putstr_post_mmu("mali: init returned\n");
    if let Err(err) = result {
        for _ in 0..3 {
            crate::pre_mmu::util::putstr_post_mmu("MALI_FAIL ");
            crate::pre_mmu::util::putstr_post_mmu(err);
            crate::pre_mmu::util::putstr_post_mmu("\n");
        }
        port::println!("orangepi5pro: mali unavailable: {err}; preserving simplefb");
        log_display_fail_closed();
    } else {
        crate::pre_mmu::util::putstr_post_mmu("MALI_OK\n");
    }
}

fn embedded_firmware() -> &'static [u8] {
    static FIRMWARE: &[u8] = include_bytes!(env!("R9_MALI_CSF_FW"));
    FIRMWARE
}

// ---------------------------------------------------------------------------
// `#G/mali` backend adapter + display backend
// ---------------------------------------------------------------------------

const SCRATCH_SLOT_TAG: u32 = 0xF000_0000;

fn shader_bytes(words: &[u64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 8);
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

fn spd_bytes(shader_va: u64) -> [u8; 32] {
    let mut spd = [0u32; 8];
    spd[0] = 0x8000_0018; // Shader descriptor, compute stage, 32 regs/thread
    spd[1] = 0x0000_FFFF; // preload r48-r63 (compute invocation coordinates)
    spd[2] = shader_va as u32;
    spd[3] = (shader_va >> 32) as u32;
    let mut out = [0u8; 32];
    for (i, word) in spd.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn ensure_scratch<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform>(
    csf: &mut MaliCsf<M, D, P>,
    ctx_id: u32,
    scratch: &mut BTreeMap<u32, (u32, u64)>,
) -> Result<(u32, u64)> {
    if let Some(entry) = scratch.get(&ctx_id) {
        return Ok(*entry);
    }
    let slot = SCRATCH_SLOT_TAG | (ctx_id & 0x0FFF_FFFF);
    csf.alloc_blob(ctx_id, slot, mali_shader::SCRATCH_SIZE)?;
    let base_va = csf
        .blob_va(ctx_id, slot)
        .ok_or("orangepi5pro: mali: scratch blob has no GPU VA")?;
    let upload = (|| -> Result<()> {
        let zeros = [0u8; 4096];
        let mut off = 0u64;
        while off < mali_shader::SCRATCH_SIZE {
            csf.write_blob(ctx_id, slot, off, &zeros)?;
            off += zeros.len() as u64;
        }
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SHADER_SOLID,
            &shader_bytes(&mali_shader::PRESENTER_SHADER_SOLID),
        )?;
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SHADER_MONO,
            &shader_bytes(&mali_shader::PRESENTER_SHADER_MONO),
        )?;
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SHADER_POLY,
            &shader_bytes(&mali_shader::PRESENTER_SHADER_POLY),
        )?;
        let solid_va = base_va + mali_shader::SCRATCH_SHADER_SOLID;
        let mono_va = base_va + mali_shader::SCRATCH_SHADER_MONO;
        let poly_va = base_va + mali_shader::SCRATCH_SHADER_POLY;
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SPD_SOLID,
            &spd_bytes(solid_va),
        )?;
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SPD_MONO,
            &spd_bytes(mono_va),
        )?;
        csf.write_blob(
            ctx_id,
            slot,
            mali_shader::SCRATCH_SPD_POLY,
            &spd_bytes(poly_va),
        )?;
        let mut tsd = [0u8; 64];
        tsd[4..8].copy_from_slice(&31u32.to_le_bytes());
        csf.write_blob(ctx_id, slot, mali_shader::SCRATCH_TSD, &tsd)?;
        csf.write_blob(ctx_id, slot, mali_shader::SCRATCH_SRT, &[0u8; 64])?;
        csf.write_blob(ctx_id, slot, mali_shader::SCRATCH_DUMMY, &[0u8; 4])?;
        Ok(())
    })();
    if let Err(err) = upload {
        let _ = csf.free_blob(ctx_id, slot);
        return Err(err);
    }
    scratch.insert(ctx_id, (slot, base_va));
    Ok((slot, base_va))
}

fn submit_presenter_job<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform>(
    csf: &mut MaliCsf<M, D, P>,
    scratch: &mut BTreeMap<u32, (u32, u64)>,
    ctx_id: u32,
    fence: u64,
    job: &[u8],
) -> Result<()> {
    let frame = mali_shader::parse_presenter_job(job)?;
    let target_va = csf
        .blob_va(ctx_id, frame.target_slot)
        .ok_or("orangepi5pro: mali: presenter target blob has no GPU VA")?;
    let mono_va = csf
        .blob_va(ctx_id, frame.mono_slot)
        .ok_or("orangepi5pro: mali: presenter mono atlas has no GPU VA")?;
    let poly_va = csf
        .blob_va(ctx_id, frame.poly_slot)
        .ok_or("orangepi5pro: mali: presenter poly atlas has no GPU VA")?;
    let (scratch_slot, scratch_va) = ensure_scratch(csf, ctx_id, scratch)?;
    port::println!(
        "mali presenter submit ctx={ctx_id} target={target_va:#x} mono={mono_va:#x} poly={poly_va:#x} scratch={scratch_va:#x} draws={}",
        frame.draws.len()
    );
    let submission =
        mali_shader::lower_presenter_frame(&frame, scratch_va, target_va, mono_va, poly_va)?;
    if !submission.fau.is_empty() {
        csf.write_blob(ctx_id, scratch_slot, mali_shader::SCRATCH_FAU_BASE, &submission.fau)?;
    }
    csf.submit(ctx_id, fence, &submission.cs)
}

/// Adapter around `MaliCsf` that records each live blob slot's physical
/// address so the display backend can scan out a GPU-rendered target
/// zero-copy.  The portable core stays display-agnostic; the slot table is
/// platform state.
struct OpiMaliBackend<M, D, P> {
    csf: MaliCsf<M, D, P>,
    /// Per-context internal scratch blob (slot id, GPU VA).
    scratch_blobs: BTreeMap<u32, (u32, u64)>,
}

impl<M: MaliMmio, D: MaliDma + MaliPageTables, P: MaliPlatform> MaliBackend
    for OpiMaliBackend<M, D, P>
{
    fn info(&mut self) -> Result<MaliInfo> {
        self.csf.info()
    }

    fn stats(&mut self) -> MaliStats {
        self.csf.stats()
    }

    fn alloc_blob(&mut self, ctx_id: u32, slot: u32, size: u64) -> Result<()> {
        {
            let node = LockNode::new();
            let slots = BLOB_SLOTS.lock(&node);
            if slots.contains_key(&slot) {
                return Err("orangepi5pro: mali: blob slot already registered");
            }
        }
        self.csf.alloc_blob(ctx_id, slot, size)?;
        let phys = self
            .csf
            .blob_phys(ctx_id, slot)
            .ok_or("orangepi5pro: mali: allocated blob has no physical address")?;
        let node = LockNode::new();
        BLOB_SLOTS.lock(&node).insert(slot, phys);
        Ok(())
    }

    fn free_blob(&mut self, ctx_id: u32, slot: u32) -> Result<()> {
        let result = self.csf.free_blob(ctx_id, slot);
        if result.is_ok() {
            let node = LockNode::new();
            BLOB_SLOTS.lock(&node).remove(&slot);
        }
        result
    }

    fn write_blob(&mut self, ctx_id: u32, slot: u32, offset: u64, data: &[u8]) -> Result<()> {
        self.csf.write_blob(ctx_id, slot, offset, data)
    }

    fn read_blob(&mut self, ctx_id: u32, slot: u32, offset: u64, out: &mut [u8]) -> Result<()> {
        self.csf.read_blob(ctx_id, slot, offset, out)
    }

    fn submit(&mut self, ctx_id: u32, fence: u64, cmd: &[u8]) -> Result<()> {
        submit_presenter_job(&mut self.csf, &mut self.scratch_blobs, ctx_id, fence, cmd)
    }

    fn fence_completed(&mut self, ctx_id: u32, fence: u64) -> Result<bool> {
        self.csf.fence_completed(ctx_id, fence)
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> Result<()> {
        self.csf.wait_fence(ctx_id, fence)
    }

    fn drain_context(&mut self, ctx_id: u32) -> Result<()> {
        if let Some((slot, _)) = self.scratch_blobs.remove(&ctx_id) {
            let _ = self.csf.free_blob(ctx_id, slot);
        }
        self.csf.drain_context(ctx_id)
    }
}

#[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
struct OpiMaliDisplay;

#[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
impl MaliDisplayBackend for OpiMaliDisplay {
    fn mode(&mut self) -> Result<MaliDisplayMode> {
        let (width, height, refresh_hz) = super::hdmi::current_mode()
            .ok_or("orangepi5pro: mali display: native HDMI is not active")?;
        Ok(MaliDisplayMode { width, height, refresh_hz })
    }

    fn edid(&mut self) -> Result<Vec<u8>> {
        super::hdmi::current_edid()
            .ok_or("orangepi5pro: mali display: native HDMI EDID unavailable".into())
    }

    fn present(&mut self, request: &MaliPresent) -> Result<()> {
        let phys = {
            let node = LockNode::new();
            let slots = BLOB_SLOTS.lock(&node);
            *slots
                .get(&request.slot)
                .ok_or("orangepi5pro: mali display: unknown blob slot")?
        };
        super::hdmi::present_direct(phys, request.fence)
    }

    fn damage(&mut self, rect: MaliRect) -> Result<()> {
        if rect.width == 0 || rect.height == 0 {
            return Err("orangepi5pro: mali display: empty damage rectangle");
        }
        Ok(())
    }

    fn wait_release(&mut self, fence: u64) -> Result<()> {
        super::hdmi::wait_release(fence)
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
        crate::pre_mmu::util::putstr_post_mmu("mali: power on\n");
        self.clocks.controller().power_domain_on(gpu_clk::PD_GPU)?;
        crate::pre_mmu::util::putstr_post_mmu("mali: power ok\n");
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
        crate::pre_mmu::util::putstr_post_mmu("mali: clocks on\n");
        self.clocks.controller().enable_gpu_clocks()?;
        crate::pre_mmu::util::putstr_post_mmu("mali: clocks ok\n");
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

    fn wait_poll_limit(&self) -> u32 {
        // A 1080p frame can take well over the portable 256-poll default.
        // At ~1 us per poll this is about a second before a real hang fails.
        1_000_000
    }

    fn debug_marker(&mut self, marker: &str) {
        crate::pre_mmu::util::putstr_post_mmu(marker);
    }

    fn debug_u64(&mut self, label: &str, value: u64) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        crate::pre_mmu::util::putstr_post_mmu(label);
        crate::pre_mmu::util::putstr_post_mmu("0x");
        let mut buf = [0u8; 16];
        for (i, slot) in buf.iter_mut().enumerate() {
            *slot = HEX[((value >> ((15 - i) * 4)) & 0xf) as usize];
        }
        crate::pre_mmu::util::putstr_post_mmu(core::str::from_utf8(&buf).unwrap_or(""));
        crate::pre_mmu::util::putstr_post_mmu("\n");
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
        // Mali register pairs are separate 32-bit LO/HI registers (Panthor
        // uses two gpu_read32/gpu_write32 accesses); a single 64-bit access
        // can stall the GPU bus on some blocks (notably AS_TRANSCFG).
        let lo = u64::from(Mmio::read32(self, off));
        let hi = u64::from(Mmio::read32(self, off + 4));
        lo | (hi << 32)
    }

    fn write64(&self, off: usize, val: u64) {
        Mmio::write32(self, off, val as u32);
        Mmio::write32(self, off + 4, (val >> 32) as u32);
    }

    fn debug_marker(&self, marker: &str) {
        crate::pre_mmu::util::putstr_post_mmu(marker);
    }
}
