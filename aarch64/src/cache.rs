//! Cache maintenance for bounce frames and GPU buffers.
//!
//! `DC CIVAC` over the CTR_EL0 data-cache line size, then `DSB ISH` so
//! the clean/invalidate is complete before the frame is reused.

#[cfg(any(dev_exec, dev_gpu, platform = "raspi4b"))]
use core::arch::asm;

/// Clean and invalidate the cache lines covering `[addr, addr + len)`.
#[cfg(any(dev_exec, dev_gpu, platform = "raspi4b"))]
pub fn clean_invalidate_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let ctr: u64;
    // SAFETY: EL1 can read CTR_EL0. DminLine [19:16] is log2(words),
    // so the byte stride is 4 << DminLine, independent of IminLine.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
    }
    let line = 4u64 << ((ctr >> 16) & 0xf);
    let mut at = (addr as u64) & !(line - 1);
    let end = addr as u64 + len as u64;
    while at < end {
        // SAFETY: the caller keeps the intersecting lines mapped. Rounding
        // down includes the first partial line; DC CIVAC works by VA to PoC.
        unsafe {
            asm!("dc civac, {}", in(reg) at, options(nostack));
        }
        at += line;
    }
    // SAFETY: this EL1 barrier completes maintenance in the inner-shareable domain.
    unsafe {
        asm!("dsb ish", options(nostack));
    }
}
