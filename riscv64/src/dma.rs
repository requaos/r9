//! Low-2 GiB DMA page pool (SpacemiT K1 `dma-ranges` require every bus
//! DMA address below `0x8000_0000`), with Zicbom sync helpers.

use alloc::vec;
use alloc::vec::Vec;

use port::Result;

use crate::cache;

pub const DMA_PAGE_SIZE: usize = 4096;
pub const LOW_2G_LIMIT: u64 = 0x8000_0000;
pub const DEFAULT_POOL_PAGES: usize = 1024; // 4 MiB
pub const POOL_ALIGN: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolWindow {
    pub base: u64,
    pub pages: usize,
    pub low_2g: bool,
}

fn align_up(v: u64, align: u64) -> u64 {
    (v + align - 1) & !(align - 1)
}

/// Subtract sorted exclusions from a physical interval, returning the free
/// sub-intervals.
fn free_intervals(start: u64, end: u64, excluded: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut cuts: Vec<(u64, u64)> = excluded
        .iter()
        .filter_map(|&(a, b)| {
            let lo = a.max(start);
            let hi = b.min(end);
            (lo < hi).then_some((lo, hi))
        })
        .collect();
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut cur = start;
    for (lo, hi) in cuts {
        if lo > cur {
            out.push((cur, lo));
        }
        if hi > cur {
            cur = hi;
        }
    }
    if cur < end {
        out.push((cur, end));
    }
    out
}

/// Pick a contiguous pool window: prefer a free interval wholly below
/// 2 GiB (`low_2g = true`), otherwise fall back to the first fit above it
/// (QEMU virt has no RAM below 2 GiB; K1 does).
pub fn select_window(
    ranges: &[(u64, u64)],
    excluded: &[(u64, u64)],
    pages: usize,
) -> Option<PoolWindow> {
    let bytes = (pages as u64).checked_mul(DMA_PAGE_SIZE as u64)?;
    let mut ranges_sorted = ranges.to_vec();
    ranges_sorted.sort_unstable();
    let mut fallback = None;
    for &(rstart, rlen) in &ranges_sorted {
        let rend = rstart.checked_add(rlen)?;
        for (lo, hi) in free_intervals(rstart, rend, excluded) {
            let base = align_up(lo, POOL_ALIGN);
            let Some(end) = base.checked_add(bytes) else { continue };
            if end > hi {
                continue;
            }
            if end <= LOW_2G_LIMIT {
                return Some(PoolWindow { base, pages, low_2g: true });
            }
            if fallback.is_none() {
                fallback = Some(PoolWindow { base, pages, low_2g: false });
            }
        }
    }
    fallback
}

/// Pick a pool window, rejecting an above-2-GiB fallback when the platform's
/// device buses require low-2-GiB DMA (SpacemiT K1 `storage-bus`/PCIe rules).
pub fn select_window_for_policy(
    ranges: &[(u64, u64)],
    excluded: &[(u64, u64)],
    pages: usize,
    require_low_2g: bool,
) -> Option<PoolWindow> {
    let window = select_window(ranges, excluded, pages)?;
    if require_low_2g && !window.low_2g {
        None
    } else {
        Some(window)
    }
}

#[derive(Clone, Debug)]
pub struct DmaPool {
    base: u64,
    pages: usize,
    low_2g: bool,
    used: Vec<bool>,
    next_hint: usize,
}

impl DmaPool {
    /// Create a pool.  With `enforce_low_2g` every page must lie below
    /// 0x8000_0000.
    pub fn new(base: u64, pages: usize, enforce_low_2g: bool) -> Result<DmaPool> {
        if pages == 0 {
            return Err("dma: empty pool");
        }
        if base & (DMA_PAGE_SIZE as u64 - 1) != 0 {
            return Err("dma: base not page aligned");
        }
        let end = base
            .checked_add((pages as u64) * DMA_PAGE_SIZE as u64)
            .ok_or("dma: pool address overflow")?;
        if enforce_low_2g && end > LOW_2G_LIMIT {
            return Err("dma: pool crosses the 2 GiB DMA limit");
        }
        Ok(DmaPool {
            base,
            pages,
            low_2g: end <= LOW_2G_LIMIT,
            used: vec![false; pages],
            next_hint: 0,
        })
    }

    pub fn from_window(w: PoolWindow) -> Result<DmaPool> {
        DmaPool::new(w.base, w.pages, w.low_2g)
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn pages(&self) -> usize {
        self.pages
    }

    pub fn low_2g(&self) -> bool {
        self.low_2g
    }

    pub fn free_page_count(&self) -> usize {
        self.used.iter().filter(|&&u| !u).count()
    }

    pub fn contains(&self, pa: u64, len: usize) -> bool {
        let end = self.base + (self.pages as u64) * DMA_PAGE_SIZE as u64;
        pa >= self.base && pa.saturating_add(len as u64) <= end
    }

    /// Allocate `count` physically contiguous pages.
    pub fn alloc_pages(&mut self, count: usize) -> Option<u64> {
        if count == 0 || count > self.pages {
            return None;
        }
        let mut i = self.next_hint.min(self.pages - count);
        while i + count <= self.pages {
            if self.used[i..i + count].iter().all(|&u| !u) {
                for slot in &mut self.used[i..i + count] {
                    *slot = true;
                }
                self.next_hint = i + count;
                return Some(self.base + (i as u64) * DMA_PAGE_SIZE as u64);
            }
            i += 1;
        }
        None
    }

    pub fn free_pages(&mut self, pa: u64, count: usize) -> Result<()> {
        if count == 0 {
            return Err("dma: zero free count");
        }
        let off = pa.checked_sub(self.base).ok_or("dma: free outside pool")?;
        if off % DMA_PAGE_SIZE as u64 != 0 {
            return Err("dma: unaligned free");
        }
        let first = (off / DMA_PAGE_SIZE as u64) as usize;
        let Some(slice) = self.used.get_mut(first..first + count) else {
            return Err("dma: free past pool end");
        };
        for slot in slice {
            *slot = false;
        }
        self.next_hint = self.next_hint.min(first);
        Ok(())
    }

    /// Flush CPU writes to a DMA buffer before ringing a device doorbell.
    pub fn sync_for_device(&self, pa: u64, len: usize) {
        debug_assert!(self.contains(pa, len));
        cache::flush_range(pa as usize, len);
    }

    /// Invalidate CPU cache lines before reading device-written data.
    pub fn sync_for_cpu(&self, pa: u64, len: usize) {
        debug_assert!(self.contains(pa, len));
        cache::invalidate_range(pa as usize, len);
    }
}

/// Identity-mapped physical memory access used by DMA glue.
pub fn read_u8(pa: u64) -> u8 {
    // SAFETY: pa names a live identity-mapped physical byte (pool page or
    // device buffer allocated by this kernel).
    unsafe { (pa as *const u8).read_volatile() }
}

pub fn write_u8(pa: u64, val: u8) {
    // SAFETY: pa names a live identity-mapped physical byte owned by the
    // kernel DMA buffer being filled.
    unsafe { (pa as *mut u8).write_volatile(val) }
}

pub fn read_u32(pa: u64) -> u32 {
    // SAFETY: pa is a 4-byte-aligned live identity-mapped DMA word.
    unsafe { (pa as *const u32).read_volatile() }
}

pub fn write_u32(pa: u64, val: u32) {
    // SAFETY: pa is a 4-byte-aligned live identity-mapped DMA word.
    unsafe { (pa as *mut u32).write_volatile(val) }
}

pub fn read_bytes(pa: u64, off: usize, out: &mut [u8]) {
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = read_u8(pa + (off + i) as u64);
    }
}

pub fn write_bytes(pa: u64, off: usize, data: &[u8]) {
    for (i, byte) in data.iter().copied().enumerate() {
        write_u8(pa + (off + i) as u64, byte);
    }
}

pub fn zero_bytes(pa: u64, len: usize) {
    for i in 0..len {
        write_u8(pa + i as u64, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_low_2g_window_when_low_ram_exists() {
        // K1-style split memory: bank0 below 2 GiB, bank1 above 4 GiB.
        // Bank 0 is 0..2 GiB; reserve OpenSBI/kernel at its base (first
        // 32 MiB), leaving a 2 MiB-aligned free range at 0x200_0000.
        let ranges = [(0u64, 0x8000_0000u64), (0x1_0000_0000, 0x1_8000_0000)];
        let excluded = [(0x0u64, 0x0200_0000u64)];
        let w = select_window(&ranges, &excluded, 1024).unwrap();
        assert!(w.low_2g, "must choose the low 2 GiB pool");
        assert_eq!(w.base % POOL_ALIGN, 0);
        assert!(w.base >= 0x0200_0000);
        assert!(w.base + (w.pages as u64) * DMA_PAGE_SIZE as u64 <= LOW_2G_LIMIT);
        assert_eq!(w.base, 0x0200_0000);
        // Only above-2-GiB RAM yields a non-low2g fallback.
        let high_only = [(0x1_0000_0000u64, 0x1_8000_0000u64)];
        let w = select_window(&high_only, &[], 1024).unwrap();
        assert!(!w.low_2g);
        assert_eq!(w.base, 0x1_0000_0000);
    }

    #[test]
    fn falls_back_above_2g_on_qemu_virt() {
        let ranges = [(0x8000_0000u64, 0x4000_0000u64)];
        let excluded = [(0x8000_0000u64, 0x8060_0000), (0x87e0_0000, 0x8810_0000)];
        let w = select_window(&ranges, &excluded, 1024).unwrap();
        assert!(!w.low_2g, "QEMU virt has no RAM below 2 GiB");
        assert_eq!(w.base, 0x8060_0000);
        let mut pool = DmaPool::from_window(w).unwrap();
        assert!(!pool.low_2g());
        let pa = pool.alloc_pages(22).unwrap();
        assert!(pool.contains(pa, 22 * DMA_PAGE_SIZE));
        assert!(pa >= 0x8060_0000 && pa + 22 * 4096 <= 0x87e0_0000);
    }

    #[test]
    fn low_2g_pool_rejects_crossing_limit() {
        assert!(DmaPool::new(0x7ff0_0000, 4096, true).is_err());
        let mut pool = DmaPool::new(0x7000_0000, 1024, true).unwrap();
        assert!(pool.low_2g());
        assert_eq!(pool.free_page_count(), 1024);
        let a = pool.alloc_pages(16).unwrap();
        assert_eq!(a, 0x7000_0000);
        assert!(pool.contains(a, 16 * 4096));
        assert_eq!(pool.free_page_count(), 1008);
        let b = pool.alloc_pages(16).unwrap();
        assert_eq!(b, 0x7000_0000 + 16 * 4096);
        pool.free_pages(a, 16).unwrap();
        assert_eq!(pool.free_page_count(), 1008);
        assert!(pool.free_pages(0x1000, 1).is_err());
        assert!(pool.alloc_pages(2000).is_none());
    }

    #[test]
    fn contiguous_allocation_skips_fragmentation() {
        let mut pool = DmaPool::new(0x4000_0000, 8, true).unwrap();
        let a = pool.alloc_pages(4).unwrap();
        let b = pool.alloc_pages(4).unwrap();
        pool.free_pages(a + 4096, 1).unwrap();
        assert!(pool.alloc_pages(2).is_none(), "no two contiguous pages free");
        let c = pool.alloc_pages(1).unwrap();
        assert_eq!(c, a + 4096);
        pool.free_pages(a, 4).unwrap();
        let d = pool.alloc_pages(4).unwrap();
        assert_eq!(d, a);
        let _ = (b, c);
    }
    #[test]
    fn policy_rejects_above_2g_when_required() {
        let high_only = [(0x1_0000_0000u64, 0x1_8000_0000u64)];
        assert!(select_window_for_policy(&high_only, &[], 1024, true).is_none());
        assert!(select_window_for_policy(&high_only, &[], 1024, false).is_some());
        let split = [(0u64, 0x8000_0000u64), (0x1_0000_0000, 0x1_8000_0000)];
        let excluded = [(0u64, 0x0200_0000u64)];
        let w = select_window_for_policy(&split, &excluded, 1024, true).unwrap();
        assert!(w.low_2g);
        assert!(w.base < LOW_2G_LIMIT);
    }

}
