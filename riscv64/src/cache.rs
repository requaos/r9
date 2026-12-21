//! Zicbom cache-block maintenance (cbo.clean / cbo.flush / cbo.inval /
//! cbo.zero) for non-coherent DMA and executable text updates.

use core::sync::atomic::{AtomicUsize, Ordering};

/// Zic64b is mandatory on both QEMU virt and SpacemiT K1; the DTB's
/// `riscv,cbom-block-size` overrides this when present.
pub const DEFAULT_BLOCK_SIZE: usize = 64;

static BLOCK_SIZE: AtomicUsize = AtomicUsize::new(DEFAULT_BLOCK_SIZE);

pub fn set_block_size(bytes: usize) {
    if bytes.is_power_of_two() && bytes >= 16 && bytes <= 4096 {
        BLOCK_SIZE.store(bytes, Ordering::Relaxed);
    }
}

pub fn block_size() -> usize {
    BLOCK_SIZE.load(Ordering::Relaxed)
}

/// First cache-line-aligned address and number of blocks covering
/// `[addr, addr + len)`.
pub fn block_span(addr: usize, len: usize, line: usize) -> (usize, usize) {
    if len == 0 || line == 0 {
        return (addr, 0);
    }
    let start = addr & !(line - 1);
    let end = addr.saturating_add(len);
    let blocks = end.saturating_sub(start).div_ceil(line);
    (start, blocks)
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn cbo_clean(addr: usize) {
    // SAFETY: Zicbom cbo.clean operates on the caller's mapped cache
    // block at addr; no register other than the address operand is read.
    unsafe {
        core::arch::asm!(
            ".option push",
            ".option arch, +zicbom",
            "cbo.clean ({addr})",
            ".option pop",
            addr = in(reg) addr,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn cbo_flush(addr: usize) {
    // SAFETY: Zicbom cbo.flush operates on the caller's mapped cache
    // block at addr; no other architectural state is touched.
    unsafe {
        core::arch::asm!(
            ".option push",
            ".option arch, +zicbom",
            "cbo.flush ({addr})",
            ".option pop",
            addr = in(reg) addr,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn cbo_inval(addr: usize) {
    // SAFETY: Zicbom cbo.inval invalidates the caller's mapped cache
    // block at addr; the caller ensures no dirty data may be discarded.
    unsafe {
        core::arch::asm!(
            ".option push",
            ".option arch, +zicbom",
            "cbo.inval ({addr})",
            ".option pop",
            addr = in(reg) addr,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
fn fence_rw() {
    // SAFETY: `fence rw, rw` orders prior data accesses before later ones;
    // no memory operands are implicit.
    unsafe {
        core::arch::asm!("fence rw, rw", options(nostack));
    }
}

pub fn clean_range(addr: usize, len: usize) {
    let line = block_size();
    let (start, blocks) = block_span(addr, len, line);
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        for i in 0..blocks {
            cbo_clean(start + i * line);
        }
        if blocks != 0 {
            fence_rw();
        }
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = (start, blocks);
    }
}

/// Write back and invalidate: used before handing a DMA buffer to a device.
pub fn flush_range(addr: usize, len: usize) {
    let line = block_size();
    let (start, blocks) = block_span(addr, len, line);
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        for i in 0..blocks {
            cbo_flush(start + i * line);
        }
        if blocks != 0 {
            fence_rw();
        }
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = (start, blocks);
    }
}

/// Invalidate: used before the CPU reads a device-written DMA buffer.
pub fn invalidate_range(addr: usize, len: usize) {
    let line = block_size();
    let (start, blocks) = block_span(addr, len, line);
    #[cfg(all(not(test), target_arch = "riscv64"))]
    {
        for i in 0..blocks {
            cbo_inval(start + i * line);
        }
        if blocks != 0 {
            fence_rw();
        }
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    {
        let _ = (start, blocks);
    }
}

/// Zero a buffer with cache-block cbo.zero where the block is fully
/// covered, falling back to a word loop for the partial edges.
#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn zero_range(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let line = block_size();
    let end = addr.saturating_add(len);
    let full_start = addr.next_multiple_of(line);
    let full_end = end & !(line - 1);
    let (head_end, tail_start) = if full_start < full_end {
        for block in (full_start..full_end).step_by(line) {
            // SAFETY: cbo.zero zeroes one fully-covered, mapped cache
            // block; the range is within the caller's writable buffer.
            unsafe {
                core::arch::asm!(
                    ".option push",
                    ".option arch, +zicboz",
                    "cbo.zero ({block})",
                    ".option pop",
                    block = in(reg) block,
                    options(nostack),
                );
            }
        }
        // SAFETY: a fence orders the zeroing before returning the buffer.
        unsafe {
            core::arch::asm!("fence rw, rw", options(nostack));
        }
        (full_start, full_end)
    } else {
        (end, end)
    };
    let mut p = addr;
    while p < head_end {
        // SAFETY: p is inside the caller's mapped writable buffer.
        unsafe { (p as *mut u8).write_volatile(0) };
        p += 1;
    }
    let mut q = tail_start;
    while q < end {
        // SAFETY: q is inside the caller's mapped writable buffer.
        unsafe { (q as *mut u8).write_volatile(0) };
        q += 1;
    }
}

#[cfg(not(all(not(test), target_arch = "riscv64")))]
pub fn zero_range(_addr: usize, _len: usize) {}

pub fn fence_i() {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: fence.i synchronizes instruction fetch with prior stores.
    unsafe {
        core::arch::asm!("fence.i", options(nostack));
    }
}

/// Make freshly written executable bytes visible to instruction fetch.
pub fn sync_icache(addr: usize, len: usize) {
    flush_range(addr, len);
    fence_i();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_span_covers_partial_head_and_tail() {
        assert_eq!(block_span(0x1000, 0, 64), (0x1000, 0));
        assert_eq!(block_span(0x1000, 1, 64), (0x1000, 1));
        assert_eq!(block_span(0x103f, 1, 64), (0x1000, 1));
        assert_eq!(block_span(0x1040, 1, 64), (0x1040, 1));
        assert_eq!(block_span(0x1001, 128, 64), (0x1000, 3));
    }

    #[test]
    fn range_helpers_are_noops_on_host_and_block_size_clamps() {
        set_block_size(64);
        assert_eq!(block_size(), 64);
        set_block_size(128);
        assert_eq!(block_size(), 128);
        set_block_size(7);
        assert_eq!(block_size(), 128, "non-power-of-two ignored");
        set_block_size(64);
        clean_range(0x1000, 100);
        flush_range(0x1000, 100);
        invalidate_range(0x1000, 100);
        zero_range(0x1000, 100);
        sync_icache(0x1000, 100);
    }
}
