//! V3D 4.2 MMU helpers: page table mapping and GPU VA allocation.

use core::sync::atomic::Ordering;

use port::Result;

use super::v3d::{
    V3d, V3dDma, V3dRegs, ERR_PTE_ALIGN, ERR_PTE_RANGE, ERR_VA_ALIGN, ERR_VA_RANGE,
    V3D_MMU_PAGE_SHIFT, V3D_MMU_PAGE_SIZE, V3D_MMU_PT_ENTRIES, V3D_PTE_PFN_MASK, encode_pte,
};

impl<R: V3dRegs + ?Sized, D: V3dDma + ?Sized> V3d<'_, R, D> {
    pub fn map_pages(&self, gpu_va: u32, phys_pages: &[u64], writeable: bool) -> Result<()> {
        if (gpu_va as usize & (V3D_MMU_PAGE_SIZE - 1)) != 0 {
            return Err(ERR_VA_ALIGN);
        }
        if phys_pages.is_empty() {
            return Ok(());
        }
        let start_idx = (gpu_va as usize) >> V3D_MMU_PAGE_SHIFT;
        let end_idx = start_idx.checked_add(phys_pages.len()).ok_or(ERR_VA_RANGE)?;
        if end_idx > V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }

        for &paddr in phys_pages {
            let _ = encode_pte(paddr, writeable)?;
        }
        for (i, &paddr) in phys_pages.iter().enumerate() {
            let pte = encode_pte(paddr, writeable)?;
            self.dma.write_pte(start_idx + i, pte)?;
        }

        self.sync_pt_range(start_idx, phys_pages.len());
        self.flush_mmu_tlb()
    }

    pub fn map_range(
        &self,
        gpu_va: u32,
        phys_base: u64,
        size: usize,
        writeable: bool,
    ) -> Result<()> {
        if (gpu_va as usize & (V3D_MMU_PAGE_SIZE - 1)) != 0
            || (size & (V3D_MMU_PAGE_SIZE - 1)) != 0
        {
            return Err(ERR_VA_ALIGN);
        }
        if (phys_base & (V3D_MMU_PAGE_SIZE as u64 - 1)) != 0 {
            return Err(ERR_PTE_ALIGN);
        }
        if size == 0 {
            return Ok(());
        }

        let pages = size >> V3D_MMU_PAGE_SHIFT;
        let start_idx = (gpu_va as usize) >> V3D_MMU_PAGE_SHIFT;
        let end_idx = start_idx.checked_add(pages).ok_or(ERR_VA_RANGE)?;
        if end_idx > V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }
        let last_paddr = phys_base
            .checked_add(((pages - 1) as u64) << V3D_MMU_PAGE_SHIFT)
            .ok_or(ERR_PTE_RANGE)?;
        let _ = encode_pte(last_paddr, writeable)?;

        for i in 0..pages {
            let paddr = phys_base + ((i as u64) << V3D_MMU_PAGE_SHIFT);
            let pte = encode_pte(paddr, writeable)?;
            self.dma.write_pte(start_idx + i, pte)?;
        }

        self.sync_pt_range(start_idx, pages);
        self.flush_mmu_tlb()
    }

    pub fn unmap_range(&self, gpu_va: u32, size: usize) -> Result<()> {
        if (gpu_va as usize & (V3D_MMU_PAGE_SIZE - 1)) != 0
            || (size & (V3D_MMU_PAGE_SIZE - 1)) != 0
        {
            return Err(ERR_VA_ALIGN);
        }
        if size == 0 {
            return Ok(());
        }

        let pages = size >> V3D_MMU_PAGE_SHIFT;
        let start_idx = (gpu_va as usize) >> V3D_MMU_PAGE_SHIFT;
        let end_idx = start_idx.checked_add(pages).ok_or(ERR_VA_RANGE)?;
        if end_idx > V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }

        for i in 0..pages {
            self.dma.write_pte(start_idx + i, 0)?;
        }

        self.sync_pt_range(start_idx, pages);
        self.flush_mmu_tlb()
    }

    pub fn translate(&self, gpu_va: u32) -> Result<Option<(u64, bool)>> {
        let idx = (gpu_va as usize) >> V3D_MMU_PAGE_SHIFT;
        if idx >= V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }
        let pte = self.dma.read_pte(idx)?;
        Ok(super::v3d::decode_pte(pte).map(|(pa, writeable)| {
            (pa + u64::from(gpu_va & (V3D_MMU_PAGE_SIZE as u32 - 1)), writeable)
        }))
    }

    fn sync_pt_range(&self, start_idx: usize, count: usize) {
        let pt_pa = self.dma.page_table_paddr();
        let off = (start_idx as u64) * 4;
        self.dma.sync_for_device(pt_pa + off, count * 4);
        self.dma.fence(Ordering::Release);
    }
}

/// One GPU VA range reservation in pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaRange {
    pub start_page: u32,
    pub page_count: u32,
}

/// Bump/free-list allocator for the 4 GiB V3D MMU address space (page 0 is
/// never handed out; hardware treats zero addresses specially).
pub struct MmuAddressSpace {
    next_page: u32,
    free: alloc::vec::Vec<VaRange>,
    total_pages: u32,
}

impl MmuAddressSpace {
    pub const fn new() -> Self {
        Self {
            next_page: 1,
            free: alloc::vec::Vec::new(),
            total_pages: V3D_MMU_PT_ENTRIES as u32,
        }
    }

    pub fn alloc(&mut self, pages: u32, align_pages: u32) -> Result<u32> {
        if pages == 0 {
            return Err(ERR_VA_RANGE);
        }
        let align = align_pages.max(1).next_power_of_two();
        for index in 0..self.free.len() {
            let range = self.free[index];
            let aligned = (range.start_page + align - 1) & !(align - 1);
            let Some(end) = aligned.checked_add(pages) else {
                continue;
            };
            if end <= range.start_page + range.page_count {
                let mut replacement = alloc::vec::Vec::new();
                if aligned > range.start_page {
                    replacement.push(VaRange {
                        start_page: range.start_page,
                        page_count: aligned - range.start_page,
                    });
                }
                if end < range.start_page + range.page_count {
                    replacement.push(VaRange {
                        start_page: end,
                        page_count: range.start_page + range.page_count - end,
                    });
                }
                self.free.remove(index);
                self.free.extend(replacement);
                return Ok(aligned);
            }
        }
        let aligned = (self.next_page + align - 1) & !(align - 1);
        let Some(end) = aligned.checked_add(pages) else {
            return Err(ERR_VA_RANGE);
        };
        if end > self.total_pages {
            return Err(ERR_VA_RANGE);
        }
        self.next_page = end;
        Ok(aligned)
    }

    pub fn free(&mut self, start_page: u32, pages: u32) {
        if start_page == 0 || pages == 0 {
            return;
        }
        if start_page.checked_add(pages).is_none_or(|end| end > self.total_pages) {
            return;
        }
        self.free.push(VaRange { start_page, page_count: pages });
        self.free.sort_by_key(|r| r.start_page);
        let mut merged: alloc::vec::Vec<VaRange> = alloc::vec::Vec::with_capacity(self.free.len());
        for next in self.free.drain(..) {
            if let Some(last) = merged.last_mut() {
                let last_end = last.start_page + last.page_count;
                if next.start_page <= last_end {
                    let next_end = next.start_page + next.page_count;
                    last.page_count = last_end.max(next_end) - last.start_page;
                    continue;
                }
            }
            merged.push(next);
        }
        self.free = merged;
        // Reclaim a trailing free block to keep the bump pointer tight.
        while let Some(last) = self.free.last().copied() {
            if last.start_page + last.page_count == self.next_page {
                self.free.pop();
                self.next_page = last.start_page;
            } else {
                break;
            }
        }
    }
}

impl Default for MmuAddressSpace {
    fn default() -> Self {
        Self::new()
    }
}

pub fn va_to_gpu_va(page: u32) -> Result<u32> {
    page.checked_mul(V3D_MMU_PAGE_SIZE as u32).ok_or(ERR_VA_RANGE)
}

pub fn gpu_va_to_page(va: u32) -> Result<u32> {
    if (va as usize) & (V3D_MMU_PAGE_SIZE - 1) != 0 {
        return Err(ERR_VA_ALIGN);
    }
    Ok(va >> V3D_MMU_PAGE_SHIFT)
}

const _: () = assert!(V3D_PTE_PFN_MASK as u64 == ((1u64 << 28) - 1));
