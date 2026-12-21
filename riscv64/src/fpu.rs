//! FPU and lazy RVV (`sstatus.VS`) context save/restore.
//!
//! Scalar F registers are saved/restored on every proc switch.  Vector
//! registers start disabled (`sstatus.VS = Off`); the first vector
//! instruction traps to `handle_illegal_vector_trap`, which enables VS
//! and retries.  From then on the state is saved only when VS is Dirty.

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::trap::{
    SSTATUS_FS_MASK, SSTATUS_FS_SHIFT, TrapFrame,
};

pub const MISA_F: u64 = 1 << 5;
pub const MISA_D: u64 = 1 << 3;
pub const MISA_V: u64 = 1 << 21;

pub const SSTATUS_VS_SHIFT: u32 = 9;
pub const SSTATUS_VS_MASK: u64 = 3 << SSTATUS_VS_SHIFT;
pub const VS_OFF: u64 = 0;
pub const VS_INITIAL: u64 = 1;
pub const VS_CLEAN: u64 = 2;
pub const VS_DIRTY: u64 = 3;
pub const FS_OFF: u64 = 0;
pub const FS_INITIAL: u64 = 1;
pub const FS_CLEAN: u64 = 2;
pub const FS_DIRTY: u64 = 3;

pub const MAX_VLENB: usize = 128; // 1024-bit VLEN upper bound
pub const RVV_DATA_BYTES: usize = MAX_VLENB * 32;

static FP_PRESENT: AtomicBool = AtomicBool::new(false);
static VECTOR_PRESENT: AtomicBool = AtomicBool::new(false);
static LAZY_VECTOR_TRAPS: AtomicU64 = AtomicU64::new(0);

/// Scalar FP register file + fcsr.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct FpState {
    pub f: [u64; 32],
    pub fcsr: u64,
    pub pad: u64,
}

const _: () = assert!(core::mem::size_of::<FpState>() == 272);
const _: () = assert!(core::mem::align_of::<FpState>() == 16);

impl FpState {
    pub const ZERO: FpState = FpState { f: [0; 32], fcsr: 0, pad: 0 };

    pub fn clear(&mut self) {
        self.f = [0; 32];
        self.fcsr = 0;
    }
}

/// Packed vector register file (v0..v31 at vlenb stride) + metadata.
#[repr(C, align(64))]
pub struct RvvState {
    pub data: [u8; RVV_DATA_BYTES],
    pub vtype: u64,
    pub vl: u64,
    pub vcsr: u64,
    pub vlenb: u64,
}

const _: () = assert!(core::mem::offset_of!(RvvState, data) == 0);
const _: () = assert!(core::mem::offset_of!(RvvState, vtype) == RVV_DATA_BYTES);
const _: () = assert!(core::mem::offset_of!(RvvState, vl) == RVV_DATA_BYTES + 8);
const _: () = assert!(core::mem::offset_of!(RvvState, vcsr) == RVV_DATA_BYTES + 16);
const _: () = assert!(core::mem::offset_of!(RvvState, vlenb) == RVV_DATA_BYTES + 24);

impl RvvState {
    pub fn new_zeroed() -> Box<RvvState> {
        Box::new(RvvState {
            data: [0; RVV_DATA_BYTES],
            vtype: 0,
            vl: 0,
            vcsr: 0,
            vlenb: 0,
        })
    }

    pub fn clone_box(&self) -> Box<RvvState> {
        let mut copy = RvvState::new_zeroed();
        copy.data.copy_from_slice(&self.data);
        copy.vtype = self.vtype;
        copy.vl = self.vl;
        copy.vcsr = self.vcsr;
        copy.vlenb = self.vlenb;
        copy
    }
}

pub fn fp_present() -> bool {
    FP_PRESENT.load(Ordering::Relaxed)
}

pub fn vector_present() -> bool {
    VECTOR_PRESENT.load(Ordering::Relaxed)
}

pub fn lazy_vector_traps() -> u64 {
    LAZY_VECTOR_TRAPS.load(Ordering::Relaxed)
}

pub fn sstatus_vs(sstatus: u64) -> u64 {
    (sstatus & SSTATUS_VS_MASK) >> SSTATUS_VS_SHIFT
}

pub fn sstatus_fs(sstatus: u64) -> u64 {
    (sstatus & SSTATUS_FS_MASK) >> SSTATUS_FS_SHIFT
}

pub fn init(fp_present: bool, vector_present: bool) {
    FP_PRESENT.store(fp_present, Ordering::Relaxed);
    VECTOR_PRESENT.store(vector_present, Ordering::Relaxed);
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn enable_fs_for_kernel() {
    // SAFETY: read-modify-write of sstatus.FS (bits 14:13 = Initial);
    // all other sstatus bits are preserved.
    unsafe {
        core::arch::asm!(
            "csrr t0, sstatus",
            "li t1, 0x6000",
            "not t1, t1",
            "and t0, t0, t1",
            "li t1, 0x2000",
            "or t0, t0, t1",
            "csrw sstatus, t0",
            out("t0") _,
            out("t1") _,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn enable_vs_for_kernel() {
    // SAFETY: read-modify-write of sstatus.VS (bits 10:9 = Initial);
    // all other sstatus bits are preserved.
    unsafe {
        core::arch::asm!(
            "csrr t0, sstatus",
            "li t1, 0x600",
            "not t1, t1",
            "and t0, t0, t1",
            "li t1, 0x200",
            "or t0, t0, t1",
            "csrw sstatus, t0",
            out("t0") _,
            out("t1") _,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn disable_vs() {
    // SAFETY: clears both sstatus.VS bits (Off), preserving all others.
    unsafe {
        core::arch::asm!(
            "csrr t0, sstatus",
            "li t1, 0x600",
            "not t1, t1",
            "and t0, t0, t1",
            "csrw sstatus, t0",
            out("t0") _,
            out("t1") _,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), not(target_arch = "riscv64")))]
pub fn disable_vs() {}

#[cfg(test)]
pub fn disable_vs() {}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn save_fp_raw(dst: *mut FpState) {
    // SAFETY: dst names a live, 16-byte-aligned FpState owned by the caller;
    // the asm writes only its 264 bytes and clobbers t0.
    unsafe {
        core::arch::asm!(
            "fsd f0, 0({dst})",
            "fsd f1, 8({dst})",
            "fsd f2, 16({dst})",
            "fsd f3, 24({dst})",
            "fsd f4, 32({dst})",
            "fsd f5, 40({dst})",
            "fsd f6, 48({dst})",
            "fsd f7, 56({dst})",
            "fsd f8, 64({dst})",
            "fsd f9, 72({dst})",
            "fsd f10, 80({dst})",
            "fsd f11, 88({dst})",
            "fsd f12, 96({dst})",
            "fsd f13, 104({dst})",
            "fsd f14, 112({dst})",
            "fsd f15, 120({dst})",
            "fsd f16, 128({dst})",
            "fsd f17, 136({dst})",
            "fsd f18, 144({dst})",
            "fsd f19, 152({dst})",
            "fsd f20, 160({dst})",
            "fsd f21, 168({dst})",
            "fsd f22, 176({dst})",
            "fsd f23, 184({dst})",
            "fsd f24, 192({dst})",
            "fsd f25, 200({dst})",
            "fsd f26, 208({dst})",
            "fsd f27, 216({dst})",
            "fsd f28, 224({dst})",
            "fsd f29, 232({dst})",
            "fsd f30, 240({dst})",
            "fsd f31, 248({dst})",
            "frcsr t0",
            "sd t0, 256({dst})",
            dst = in(reg) dst,
            out("t0") _,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn restore_fp_raw(src: *const FpState) {
    // SAFETY: src names a live, 16-byte-aligned FpState; all 32 f registers
    // and fcsr are loaded from it, clobbering only FP state and t0.
    unsafe {
        core::arch::asm!(
            "fld f0, 0({src})",
            "fld f1, 8({src})",
            "fld f2, 16({src})",
            "fld f3, 24({src})",
            "fld f4, 32({src})",
            "fld f5, 40({src})",
            "fld f6, 48({src})",
            "fld f7, 56({src})",
            "fld f8, 64({src})",
            "fld f9, 72({src})",
            "fld f10, 80({src})",
            "fld f11, 88({src})",
            "fld f12, 96({src})",
            "fld f13, 104({src})",
            "fld f14, 112({src})",
            "fld f15, 120({src})",
            "fld f16, 128({src})",
            "fld f17, 136({src})",
            "fld f18, 144({src})",
            "fld f19, 152({src})",
            "fld f20, 160({src})",
            "fld f21, 168({src})",
            "fld f22, 176({src})",
            "fld f23, 184({src})",
            "fld f24, 192({src})",
            "fld f25, 200({src})",
            "fld f26, 208({src})",
            "fld f27, 216({src})",
            "fld f28, 224({src})",
            "fld f29, 232({src})",
            "fld f30, 240({src})",
            "fld f31, 248({src})",
            "ld t0, 256({src})",
            "fscsr t0",
            src = in(reg) src,
            out("t0") _,
            options(nostack),
        );
    }
}

macro_rules! rvv_save_body {
    () => {
        concat!(
            ".option push\n",
            ".option arch, +v\n",
            "li t3, 4096\n",
            "add t3, {dst}, t3\n",
            "csrr t0, vtype\n",
            "sd t0, 0(t3)\n",
            "csrr t0, vl\n",
            "sd t0, 8(t3)\n",
            "csrr t0, vcsr\n",
            "sd t0, 16(t3)\n",
            "csrr t0, vlenb\n",
            "sd t0, 24(t3)\n",
            "vsetvli t2, x0, e8, m1\n",
            "mv t1, {dst}\n",
            "vse8.v v0, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v1, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v2, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v3, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v4, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v5, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v6, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v7, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v8, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v9, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v10, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v11, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v12, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v13, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v14, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v15, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v16, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v17, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v18, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v19, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v20, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v21, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v22, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v23, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v24, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v25, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v26, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v27, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v28, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v29, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v30, (t1)\n", "add t1, t1, t0\n",
            "vse8.v v31, (t1)\n",
            ".option pop\n",
        )
    };
}

macro_rules! rvv_restore_body {
    () => {
        concat!(
            ".option push\n",
            ".option arch, +v\n",
            "vsetvli t2, x0, e8, m1\n",
            "li t3, 4096\n",
            "add t3, {src}, t3\n",
            "ld t0, 24(t3)\n",
            "mv t1, {src}\n",
            "vle8.v v0, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v1, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v2, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v3, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v4, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v5, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v6, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v7, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v8, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v9, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v10, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v11, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v12, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v13, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v14, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v15, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v16, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v17, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v18, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v19, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v20, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v21, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v22, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v23, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v24, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v25, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v26, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v27, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v28, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v29, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v30, (t1)\n", "add t1, t1, t0\n",
            "vle8.v v31, (t1)\n",
            "ld t0, 16(t3)\n",
            "csrw vcsr, t0\n",
            "csrw vstart, zero\n",
            "ld t0, 8(t3)\n",
            "ld t2, 0(t3)\n",
            "vsetvl x0, t0, t2\n",
            ".option pop\n",
        )
    };
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn save_rvv_raw(dst: *mut RvvState) {
    // SAFETY: dst is a live aligned RvvState; the asm writes vlenb*32
    // bytes of register state plus metadata at fixed offsets and clobbers
    // t0/t1/t2.
    unsafe {
        core::arch::asm!(
            rvv_save_body!(),
            dst = in(reg) dst,
            out("t0") _,
            out("t1") _,
            out("t2") _,
            out("t3") _,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn restore_rvv_raw(src: *const RvvState) {
    // SAFETY: src is a live aligned RvvState captured by save_rvv_raw;
    // restores all vector registers and CSR metadata.
    unsafe {
        core::arch::asm!(
            rvv_restore_body!(),
            src = in(reg) src,
            out("t0") _,
            out("t1") _,
            out("t2") _,
            out("t3") _,
            options(nostack),
        );
    }
}

/// Save this CPU's live user state into a proc slot.  Vector state is
/// only touched when `vector_active` and the saved frame marked VS Dirty.
pub fn save_proc(
    fp: &mut FpState,
    rvv: &mut Option<Box<RvvState>>,
    frame_sstatus: u64,
    vector_active: bool,
) {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        if fp_present() {
            enable_fs_for_kernel();
            save_fp_raw(fp as *mut FpState);
        }
        if vector_present() && vector_active && sstatus_vs(frame_sstatus) == VS_DIRTY {
            if rvv.is_none() {
                *rvv = Some(RvvState::new_zeroed());
            }
            if let Some(state) = rvv.as_mut() {
                enable_vs_for_kernel();
                save_rvv_raw(state.as_mut() as *mut RvvState);
            }
        }
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = (fp, rvv, frame_sstatus, vector_active);
    }
}

/// Restore a proc slot's F/RVV registers onto this CPU before sret.  The
/// caller normalizes the frame sstatus with [`prepare_frame_for_resume`].
pub fn restore_proc(fp: &FpState, rvv: Option<&RvvState>) {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        if fp_present() {
            enable_fs_for_kernel();
            restore_fp_raw(fp as *const FpState);
        }
        if vector_present() {
            if let Some(state) = rvv {
                enable_vs_for_kernel();
                restore_rvv_raw(state as *const RvvState);
            } else {
                disable_vs();
            }
        }
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = (fp, rvv);
    }
}

/// Frame sstatus after a switch-out save / before a switch-in resume:
/// FS=Initial when F exists, VS=Clean when vector state exists, else Off.
pub fn prepare_frame_for_resume(sstatus: u64, has_rvv: bool) -> u64 {
    let mut s = sstatus & !(SSTATUS_FS_MASK | SSTATUS_VS_MASK);
    if fp_present() {
        s |= FS_INITIAL << SSTATUS_FS_SHIFT;
    }
    if vector_present() && has_rvv {
        s |= VS_CLEAN << SSTATUS_VS_SHIFT;
    }
    s
}

/// Decode whether an instruction word is a vector opcode (RVV arithmetic
/// or vector load/store width forms).
pub fn is_vector_insn(insn: u32) -> bool {
    let opcode = insn & 0x7f;
    let funct3 = (insn >> 12) & 0x7;
    match opcode {
        0x57 => true,
        0x07 | 0x27 => matches!(funct3, 0 | 5 | 6 | 7),
        _ => false,
    }
}

/// Handle an illegal-instruction trap as a lazy-RVV first-use event.
/// Returns true when VS was enabled and the instruction should be retried.
pub fn handle_illegal_vector_trap(frame: &mut TrapFrame) -> bool {
    if !vector_present() {
        return false;
    }
    if sstatus_vs(frame.sstatus) != VS_OFF {
        return false;
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    let insn = {
        // SAFETY: sepc names the faulting instruction in the current
        // address space; with the C extension it can be 2-byte aligned,
        // so read the 32-bit encoding unaligned.
        unsafe { (frame.sepc as *const u32).read_unaligned() }
    };
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    let insn = {
        let _ = frame;
        0u32
    };
    if !is_vector_insn(insn) {
        return false;
    }
    frame.sstatus = (frame.sstatus & !SSTATUS_VS_MASK) | (VS_INITIAL << SSTATUS_VS_SHIFT);
    if frame.from_user() {
        crate::proc::note_lazy_vector();
    }
    LAZY_VECTOR_TRAPS.fetch_add(1, Ordering::Relaxed);
    true
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn vector_vlenb() -> u64 {
    let v: u64;
    // SAFETY: vlenb is readable from S-mode when V is present.
    unsafe {
        core::arch::asm!("csrr {v}, vlenb", v = out(reg) v, options(nomem, nostack));
    }
    v
}

/// Exercise FP save/restore and lazy-RVV first-use + vector save/restore.
/// Returns (fpu_ok, rvv_checked) where rvv_checked is false when V is absent.
pub fn self_check() -> (bool, bool) {
    if !fp_present() {
        return (true, false);
    }
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        enable_fs_for_kernel();
        let mut before = FpState::ZERO;
        save_fp_raw(&mut before);
        let pattern: u64 = 0x3ff0_0000_0000_0000;
        let mut state = FpState::ZERO;
        // SAFETY: pattern is a live aligned u64; fld writes f0 only.
        unsafe {
            core::arch::asm!("fld f0, 0({p})", p = in(reg) &pattern as *const u64, options(nostack));
        }
        save_fp_raw(&mut state as *mut FpState);
        let zero: u64 = 0;
        // SAFETY: zero is a live aligned u64; fld clears f0.
        unsafe {
            core::arch::asm!("fld f0, 0({p})", p = in(reg) &zero as *const u64, options(nostack));
        }
        restore_fp_raw(&state as *const FpState);
        save_fp_raw(&mut state as *mut FpState);
        let fp_ok = state.f[0] == pattern;
        restore_fp_raw(&before as *const FpState);

        if !vector_present() {
            return (fp_ok, false);
        }
        // Force VS Off so the first vector instruction traps lazily.
        disable_vs();
        let traps_before = lazy_vector_traps();
        let vl: u64;
        // SAFETY: vsetvli is the first vector instruction; with VS=Off it
        // traps and the trap handler enables VS and retries.  No memory
        // operands.
        unsafe {
            core::arch::asm!(
                ".option push",
                ".option arch, +v",
                "vsetvli {vl}, zero, e8, m1",
                ".option pop",
                vl = out(reg) vl,
                options(nostack),
            );
        }
        let lazy_ok = lazy_vector_traps() == traps_before + 1 && vl > 0;
        let vlenb = vector_vlenb();
        let mut src = [0u8; MAX_VLENB];
        let mut out = [0u8; MAX_VLENB];
        for (i, b) in src.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        enable_vs_for_kernel();
        // SAFETY: src is a live aligned 128-byte buffer; vsetvli selects
        // e8/m1 so vl=vlenb <= 128 and vle8.v loads within src.
        unsafe {
            core::arch::asm!(
                ".option push",
                ".option arch, +v",
                "vsetvli t0, zero, e8, m1",
                "vle8.v v0, ({src})",
                ".option pop",
                src = in(reg) src.as_ptr(),
                out("t0") _,
                options(nostack),
            );
        }
        let mut saved = RvvState::new_zeroed();
        save_rvv_raw(saved.as_mut() as *mut RvvState);
        let zeroes = [0u8; MAX_VLENB];
        // SAFETY: zeroes is a live aligned buffer; overwrite v0.
        unsafe {
            core::arch::asm!(
                ".option push",
                ".option arch, +v",
                "vsetvli t0, zero, e8, m1",
                "vle8.v v0, ({src})",
                ".option pop",
                src = in(reg) zeroes.as_ptr(),
                out("t0") _,
                options(nostack),
            );
        }
        restore_rvv_raw(saved.as_ref() as *const RvvState);
        // SAFETY: out is a live aligned buffer; store v0 bytes into it.
        unsafe {
            core::arch::asm!(
                ".option push",
                ".option arch, +v",
                "vsetvli t0, zero, e8, m1",
                "vse8.v v0, ({dst})",
                ".option pop",
                dst = in(reg) out.as_mut_ptr(),
                out("t0") _,
                options(nostack),
            );
        }
        let n = (vlenb as usize).min(MAX_VLENB);
        let rvv_ok = saved.vlenb == vlenb && out[..n] == src[..n];
        disable_vs();
        (fp_ok && lazy_ok && rvv_ok, true)
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        (true, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_layouts_and_sstatus_fields() {
        assert_eq!(core::mem::size_of::<FpState>(), 272);
        assert_eq!(core::mem::offset_of!(FpState, fcsr), 256);
        assert_eq!(core::mem::offset_of!(RvvState, vtype), RVV_DATA_BYTES);
        assert_eq!(core::mem::offset_of!(RvvState, vlenb), RVV_DATA_BYTES + 24);
        assert_eq!(sstatus_vs(0), VS_OFF);
        assert_eq!(sstatus_vs(VS_DIRTY << SSTATUS_VS_SHIFT), VS_DIRTY);
        assert_eq!(sstatus_fs(FS_CLEAN << SSTATUS_FS_SHIFT), FS_CLEAN);
    }

    #[test]
    fn vector_opcode_decoder() {
        assert!(is_vector_insn(0x0000_7557)); // vsetvli
        assert!(is_vector_insn(0x0200_0057)); // vector arith
        assert!(is_vector_insn(0x0200_0007)); // vle8.v
        assert!(is_vector_insn(0x0200_0027)); // vse8.v
        assert!(!is_vector_insn(0x0000_0073)); // ecall
        assert!(!is_vector_insn(0x0000_0013)); // addi
        assert!(!is_vector_insn(0x0000_2007)); // lw? fid load? funct3=2 not vector
    }

    #[test]
    fn frame_sstatus_normalization_clears_dirty_bits() {
        let dirty = (FS_DIRTY << SSTATUS_FS_SHIFT) | (VS_DIRTY << SSTATUS_VS_SHIFT) | 0x1;
        let out = prepare_frame_for_resume(dirty, false);
        assert_eq!(out & 0x1, 0x1, "unrelated bits preserved");
        assert_eq!(out & (3 << SSTATUS_FS_SHIFT), 0, "fp absent in host init");
        assert_eq!(out & SSTATUS_VS_MASK, 0);
    }
}
