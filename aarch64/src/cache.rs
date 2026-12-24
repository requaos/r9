//! Cache maintenance for bounce frames and GPU buffers.
//!
//! `DC CIVAC` over the CTR_EL0 data-cache line size, then `DSB ISH` so
//! the clean/invalidate is complete before the frame is reused.

#[cfg(any(dev_exec, dev_gpu, platform = "raspi4b", platform = "orangepi5pro"))]
use core::arch::asm;

/// Clean and invalidate the cache lines covering `[addr, addr + len)`.
#[cfg(any(dev_exec, dev_gpu, platform = "raspi4b", platform = "orangepi5pro"))]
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
    // SAFETY: full-system barrier completes maintenance to PoC for DMA masters.
    unsafe {
        asm!("dsb sy", options(nostack));
    }
}

/// Invalidate (without clean/writeback) cache lines covering `[addr, addr + len)`.
/// Caller must ensure `[addr, addr + len)` is cache-line-aligned or owns the
/// intersecting lines (e.g. dedicated 4 KiB DMA pages) with no unsynced CPU writes.
#[cfg(any(dev_exec, dev_gpu, platform = "raspi4b"))]
pub fn invalidate_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let ctr: u64;
    // SAFETY: EL1 can read CTR_EL0.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
    }
    let line = 4u64 << ((ctr >> 16) & 0xf);
    let mut at = (addr as u64) & !(line - 1);
    let end = addr as u64 + len as u64;
    while at < end {
        // SAFETY: the caller owns the intersecting lines of the DMA page.
        unsafe {
            asm!("dc ivac, {}", in(reg) at, options(nostack));
        }
        at += line;
    }
    // SAFETY: full-system barrier completes invalidation before CPU loads.
    unsafe {
        asm!("dsb sy", options(nostack));
    }
}
