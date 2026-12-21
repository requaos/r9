//! Wait-for-interrupt idle primitives for the Orange Pi 5 Pro platform.
//!
//! Kept as a tiny named module so the OPi5Pro boot/idle path and any future
//! main.rs platform arm share one audited `wfi` site instead of open-coding
//! the halt instruction in board code.

#![allow(dead_code)]

/// Halt this CPU until an interrupt (or event) wakes it.
pub fn wfi() {
    // SAFETY: wfi is a pure architectural halt; the caller owns the IRQ
    // mask/PSTATE discipline for this CPU and provides a wakeup source.
    unsafe { core::arch::asm!("wfi", options(nomem, nostack, preserves_flags)) };
}

/// Open an IRQ window around one WFI, returning with IRQs masked.
pub fn idle_once() {
    // SAFETY: the DAIFClr/wfi/DAIFSet sequence is the scheduler idle shape:
    // no memory operands, IRQs are re-masked before returning.
    unsafe {
        core::arch::asm!("msr DAIFClr, #2", "wfi", "msr DAIFSet, #2", options(nostack));
    }
}

/// Park this CPU forever (clean-halt fallback for non-scheduler contexts).
pub fn park_forever() -> ! {
    loop {
        wfi();
    }
}
