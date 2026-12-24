//! Simple physical-frame allocator for RISC-V user pages and kernel copies.
//!
//! The kernel identity-maps RAM, so a frame's physical address is also its
//! kernel virtual address.  Free intervals are derived once from the DTB
//! memory ranges minus the kernel image, DTB, reserved-memory, initrd and
//! DMA pool.  Allocation descends from the top of RAM and returned frames
//! go on a free list.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use port::mcslock::Lock;
use port::Result;

pub const PAGE_SIZE: u64 = 4096;

#[derive(Debug)]
struct FramePool {
    /// Free intervals `(lo, hi)`, ascending, carved top-down.
    intervals: Vec<(u64, u64)>,
    /// Index of the highest interval still holding unallocated frames.
    current: Option<usize>,
    /// Lower edge of the current interval's unconsumed span.
    cursor: u64,
    free: Vec<u64>,
    /// Shared-frame holder counts above the implicit first holder.
    shared: BTreeMap<u64, u32>,
}

impl FramePool {
    fn from_ranges(ranges: &[(u64, u64)], excluded: &[(u64, u64)]) -> FramePool {
        let mut intervals = Vec::new();
        for &(start, len) in ranges {
            let end = start.saturating_add(len);
            let start = start.next_multiple_of(PAGE_SIZE);
            let end = end & !(PAGE_SIZE - 1);
            if start >= end {
                continue;
            }
            let mut cuts: Vec<(u64, u64)> = excluded
                .iter()
                .filter_map(|&(a, b)| {
                    let lo = a.max(start);
                    let hi = b.min(end);
                    (lo < hi).then_some((lo, hi))
                })
                .collect();
            cuts.sort_unstable();
            let mut cur = start;
            for (lo, hi) in cuts {
                if lo > cur {
                    intervals.push((cur, lo));
                }
                cur = cur.max(hi);
            }
            if cur < end {
                intervals.push((cur, end));
            }
        }
        intervals.sort_unstable();
        let current = intervals.len().checked_sub(1);
        let cursor = current.map_or(0, |i| intervals[i].1);
        FramePool { intervals, current, cursor, free: Vec::new(), shared: BTreeMap::new() }
    }

    fn alloc(&mut self) -> Option<u64> {
        if let Some(pa) = self.free.pop() {
            return Some(pa);
        }
        while let Some(idx) = self.current {
            if self.cursor >= self.intervals[idx].0 + PAGE_SIZE {
                self.cursor -= PAGE_SIZE;
                return Some(self.cursor);
            }
            self.current = idx.checked_sub(1);
            if let Some(next) = self.current {
                self.cursor = self.intervals[next].1;
            }
        }
        None
    }

    fn retain(&mut self, pa: u64) {
        if let Some(count) = self.shared.get_mut(&pa) {
            *count = count.saturating_add(1);
        } else {
            self.shared.insert(pa, 2);
        }
    }

    fn free(&mut self, pa: u64) {
        if pa == 0 || pa & (PAGE_SIZE - 1) != 0 {
            return;
        }
        if let Some(count) = self.shared.get_mut(&pa) {
            if *count > 1 {
                *count -= 1;
                if *count == 1 {
                    self.shared.remove(&pa);
                }
                return;
            }
            self.shared.remove(&pa);
        }
        self.free.push(pa);
    }

    fn total_pages(&self) -> u64 {
        self.intervals
            .iter()
            .map(|&(lo, hi)| (hi - lo) / PAGE_SIZE)
            .sum()
    }

    fn free_pages(&self) -> u64 {
        let mut free = self.free.len() as u64;
        for (index, &(lo, hi)) in self.intervals.iter().enumerate() {
            if Some(index) < self.current {
                free += (hi - lo) / PAGE_SIZE;
            } else if Some(index) == self.current {
                free += self.cursor.saturating_sub(lo) / PAGE_SIZE;
            }
        }
        free
    }
}

static POOL: Lock<FramePool> = Lock::new("frame_pool", FramePool {
    intervals: Vec::new(),
    current: None,
    cursor: 0,
    free: Vec::new(),
    shared: BTreeMap::new(),
});

pub fn init(ranges: &[(u64, u64)], excluded: &[(u64, u64)]) {
    let pool = FramePool::from_ranges(ranges, excluded);
    let node = port::mcslock::LockNode::new();
    *POOL.lock(&node) = pool;
}

pub fn alloc_frame() -> Result<u64> {
    let pa = {
        let node = port::mcslock::LockNode::new();
        POOL.lock(&node).alloc().ok_or("pagealloc: out of frames")?
    };
    zero_frame(pa);
    Ok(pa)
}

pub fn retain_frame(pa: u64) {
    if pa == 0 {
        return;
    }
    let node = port::mcslock::LockNode::new();
    POOL.lock(&node).retain(pa);
}

pub fn free_frame(pa: u64) {
    if pa == 0 {
        return;
    }
    let node = port::mcslock::LockNode::new();
    POOL.lock(&node).free(pa);
}

/// `(total, free)` managed frames, for `#c/swap` and staging capacity.
pub fn frame_counts() -> (u64, u64) {
    let node = port::mcslock::LockNode::new();
    let pool = POOL.lock(&node);
    (pool.total_pages(), pool.free_pages())
}

fn zero_frame(pa: u64) {
    // SAFETY: pa names a live frame owned by the caller (newly allocated
    // from the DTB RAM map and identity-mapped); clearing one full page
    // touches only that frame.
    unsafe { core::ptr::write_bytes(pa as *mut u8, 0, PAGE_SIZE as usize) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_counts_track_allocation_and_free() {
        let mut pool = FramePool::from_ranges(&[(0u64, 0x40_000u64)], &[]);
        assert_eq!(pool.total_pages(), 64);
        assert_eq!(pool.free_pages(), 64);
        let a = pool.alloc().unwrap();
        let b = pool.alloc().unwrap();
        assert_eq!(pool.free_pages(), 62);
        pool.free(a);
        pool.free(b);
        assert_eq!(pool.free_pages(), 64);
        pool.retain(a);
        assert_eq!(pool.free_pages(), 64);
    }

    #[test]
    fn subtracts_exclusions_and_allocates_top_down() {
        let ranges = [(0x8000_0000u64, 0x0100_0000u64)];
        let excluded = [(0x8050_0000, 0x8060_0000), (0x8080_0000, 0x8090_0000)];
        let mut pool = FramePool::from_ranges(&ranges, &excluded);
        let first = pool.alloc().unwrap();
        assert_eq!(first, 0x80ff_f000);
        assert_eq!(pool.alloc().unwrap(), 0x80ff_e000);
        // Walk down to the holes.
        let mut prev = first;
        loop {
            let Some(pa) = pool.alloc() else { break };
            assert!(pa < prev);
            assert!(!(excluded.iter().any(|&(lo, hi)| pa >= lo && pa < hi)));
            prev = pa;
        }
        assert!(!pool.intervals.is_empty());
        pool.free(0x80ff_f000);
        assert_eq!(pool.alloc().unwrap(), 0x80ff_f000);
    }
}
