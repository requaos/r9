//! SBI interface.
//!
//! The legacy chapter-5 console and timer calls, the IPI extension the
//! `port::smp` hooks send through, and the SRST power-off the boot smoke
//! exits through.

#![allow(dead_code)]

const SBI_SET_TIMER: usize = 0;
const SBI_CONSOLE_PUTCHAR: usize = 1;
const SBI_CONSOLE_GETCHAR: usize = 2;
const _SBI_CLEAR_IPI: usize = 3;
const _SBI_SEND_IPI: usize = 4;
const _SBI_REMOTE_FENCE_I: usize = 5;
const _SBI_REMOTE_SFENCE_VMA: usize = 6;
const _SBI_REMOTE_SFENCE_VMA_ASID: usize = 7;
const SBI_SHUTDOWN: usize = 8;

#[cfg(target_arch = "riscv64")]
fn sbi_call_legacy(eid: usize, arg0: usize, arg1: usize, arg2: usize) -> usize {
    let ret;
    // SAFETY: the SBI legacy calling convention — a0-a2 carry the
    // arguments and a7 the extension id, and `ecall` traps to M-mode and
    // returns in a0.  No memory operands.
    unsafe {
        core::arch::asm!(
            "ecall",
            inlateout("x10") arg0 => ret,
            in("x11") arg1,
            in("x12") arg2,
            in("x17") eid
        );
    }
    ret
}

#[cfg(not(target_arch = "riscv64"))]
fn sbi_call_legacy(_eid: usize, _arg0: usize, _arg1: usize, _arg2: usize) -> usize {
    0
}

pub fn _set_timer(timer: usize) {
    sbi_call_legacy(SBI_SET_TIMER, timer, 0, 0);
}

/// Legacy SBI timer programming (`SBI_SET_TIMER`, EID 0): the fallback
/// when the hart does not advertise Sstc.
pub fn set_timer(time: u64) {
    sbi_call_legacy(SBI_SET_TIMER, time as usize, 0, 0);
}

const SBI_EXT_HSM: usize = 0x48534d;
const SBI_HSM_HART_START: usize = 0;

#[cfg(target_arch = "riscv64")]
fn sbi_call_hsm(eid: usize, fid: usize, arg0: usize, arg1: usize, arg2: usize) -> (usize, usize) {
    let err;
    let val;
    // SAFETY: SBI calling convention: a0-a2 args, a6 fid, a7 eid, ecall
    // returns error in a0 and value in a1.  No memory operands.
    unsafe {
        core::arch::asm!(
            "ecall",
            inlateout("x10") arg0 => err,
            inlateout("x11") arg1 => val,
            in("x12") arg2,
            in("x16") fid,
            in("x17") eid,
        );
    }
    (err, val)
}

/// Start a secondary hart through OpenSBI HSM (`hart_start`).
#[cfg(target_arch = "riscv64")]
pub fn hart_start(hartid: usize, start_addr: usize, opaque: usize) -> bool {
    let (err, _) = sbi_call_hsm(SBI_EXT_HSM, SBI_HSM_HART_START, hartid, start_addr, opaque);
    err == 0
}

#[cfg(not(target_arch = "riscv64"))]
pub fn hart_start(_hartid: usize, _start_addr: usize, _opaque: usize) -> bool {
    false
}

#[deprecated = "expected to be deprecated; no replacement"]
pub fn _consputb(c: u8) {
    sbi_call_legacy(SBI_CONSOLE_PUTCHAR, c as usize, 0, 0);
}

#[deprecated = "expected to be deprecated; no replacement"]
pub fn _consgetb() -> u8 {
    sbi_call_legacy(SBI_CONSOLE_GETCHAR, 0, 0, 0).try_into().unwrap()
}

/// Send a supervisor software interrupt to `hartid` through the SBI IPI
/// extension.  The hart sees it as `sip.SSIP`; `port::smp`'s reschedule
/// and shootdown senders are this call.
#[cfg(target_arch = "riscv64")]
pub fn send_ipi(hartid: usize) -> bool {
    sbi_rt::send_ipi(sbi_rt::HartMask::from_mask_base(1, hartid)).error == 0
}

#[cfg(not(target_arch = "riscv64"))]
pub fn send_ipi(_hartid: usize) -> bool {
    false
}

/// Power the machine off through SBI SRST.  QEMU exits with status 0, so a
/// scripted smoke never hangs on a parked hart.
#[cfg(target_arch = "riscv64")]
pub fn shutdown() -> ! {
    let _ = sbi_rt::system_reset(sbi_rt::Shutdown, sbi_rt::NoReason);
    loop {
        // SAFETY: wfi is a hint instruction with no memory operands; SRST
        // did not return, so the hart parks here.
        unsafe { core::arch::asm!("wfi") }
    }
}

#[cfg(not(target_arch = "riscv64"))]
pub fn shutdown() -> ! {
    panic!("sbi::shutdown called on a non-riscv64 build")
}
