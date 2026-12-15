//! Legacy bounce-frame cache maintenance (RFC §§9.2, 10.2).
//!
//! `DC CIVAC` over the CTR_EL0 data-cache line size, then `DSB ISH` so
//! the clean/invalidate is complete before the frame is reused.

#[cfg(any(dev_exec, dev_gpu))]
use core::arch::asm;

/// Clean and invalidate the cache lines covering `[addr, addr + len)`.
#[cfg(any(dev_exec, dev_gpu))]
pub fn clean_invalidate_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let ctr: u64;
    // SAFETY: CTR_EL0 is readable at EL1 (the kernel's exception level);
    // the read touches no memory, clobbers no general register and has no
    // side effects.
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack));
    }
    let line = 4u64 << ((ctr >> 16) & 0xf);
    let mut at = (addr as u64) & !(line - 1);
    let end = addr as u64 + len as u64;
    while at < end {
        // SAFETY: `at` is cache-line aligned and inside the caller's live
        // bounce-frame allocation (address + length contract); DC CIVAC
        // cleans and invalidates that line to the point of coherency and
        // changes no register or flag.
        unsafe {
            asm!("dc civac, {}", in(reg) at, options(nostack));
        }
        at += line;
    }
    // SAFETY: DSB ISH has no operands and touches no memory; it waits for
    // the clean/invalidate loop to complete on every inner-shareable
    // observer before the frame is reused.
    unsafe {
        asm!("dsb ish", options(nostack));
    }
}
