//! Legacy bounce-frame cache maintenance (RFC §§9.2, 10.2).
//!
//! `CLFLUSHOPT` where CPUID leaf 7 advertises it (EBX bit 23), else the
//! baseline `CLFLUSH`; a final `MFENCE` orders the flushes before the
//! frame is reusable.  `qemu64` under TCG does not advertise CLFLUSHOPT,
//! so the fallback is the gate path.

#[cfg(dev_exec)]
use core::arch::asm;
#[cfg(dev_exec)]
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(dev_exec)]
static HAVE_CLFLUSHOPT: AtomicBool = AtomicBool::new(false);

/// Record the CPU's CLFLUSHOPT support once, at boot.
#[cfg(dev_exec)]
pub fn probe() {
    let max_leaf = crate::cpu::cpuid(0, 0).0;
    if max_leaf >= 7 {
        let ebx = crate::cpu::cpuid(7, 0).1;
        HAVE_CLFLUSHOPT.store(ebx & (1 << 23) != 0, Ordering::Relaxed);
    }
}

/// Clean and invalidate the cache lines covering `[addr, addr + len)`.
#[cfg(dev_exec)]
pub fn clean_invalidate_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let opt = HAVE_CLFLUSHOPT.load(Ordering::Relaxed);
    let mut line = addr & !63;
    let end = addr.saturating_add(len);
    while line < end {
        // SAFETY: `line` is 64-byte aligned and lies within the caller's
        // live bounce-frame allocation (address + length contract);
        // CLFLUSHOPT/CLFLUSH write back and invalidate that line only,
        // change no register or flag, and are CPL-0-safe.  CLFLUSHOPT is
        // chosen only after the boot CPUID probe advertised it.
        unsafe {
            if opt {
                asm!("clflushopt [{}]", in(reg) line, options(nostack, preserves_flags));
            } else {
                asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags));
            }
        }
        line += 64;
    }
    // SAFETY: MFENCE has no operands, touches no memory and changes no
    // flag; it orders the flushes above before the frame is reused.
    unsafe {
        asm!("mfence", options(nostack, preserves_flags));
    }
}
