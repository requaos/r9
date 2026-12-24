//! Sv39 three-level virtual memory with Svpbmt page attributes.
//!
//! The page-table walker is generic over [`PtMemory`] so the host tests
//! exercise the real three-level split/merge/translate logic.  On target
//! [`HeapMemory`] backs frames with the identity-mapped kernel heap, and
//! [`activate`] installs `satp` in Sv39 mode.

use alloc::alloc::{Layout, alloc_zeroed};
use core::sync::atomic::{AtomicU64, Ordering};

use port::Result;

pub const PAGE_SIZE: usize = 4096;
pub const PAGE_SIZE_U64: u64 = 4096;
pub const PAGE_SIZE_2M: u64 = 2 * 1024 * 1024;
pub const PAGE_SIZE_1G: u64 = 1024 * 1024 * 1024;

/// Sv39 VA is 39 bits sign-extended; the lower canonical half is 256 GiB.
pub const VA_BITS: u32 = 39;
pub const LOWER_VA_LIMIT: u64 = 1 << 38;
pub const ROOT_ENTRIES: usize = 512;

/// First user virtual address; well above the kernel identity window
/// (0..32 GiB) and below the Sv39 lower-half limit (256 GiB).
pub const USER_BASE: u64 = 0x0000_0020_0000_0000;
/// Stack-growth bound (the donor's USTKSIZE reference value).
pub const USTKSIZE: u64 = 16 * 1024 * 1024;
/// Top of the user stack (exclusive), with the Tos page at the top.
pub const USER_STACK_TOP: u64 = USER_BASE + 0x4000_0000;
/// Ceiling for user image, heap and attached segments: below the stack
/// growth window.
pub const USTOP: u64 = USER_STACK_TOP - USTKSIZE;

pub const SATP_MODE_SV39: u64 = 8 << 60;
pub const SATP_PPN_MASK: u64 = (1 << 44) - 1;

pub const PTE_V: u64 = 1 << 0;
pub const PTE_R: u64 = 1 << 1;
pub const PTE_W: u64 = 1 << 2;
pub const PTE_X: u64 = 1 << 3;
pub const PTE_U: u64 = 1 << 4;
pub const PTE_G: u64 = 1 << 5;
pub const PTE_A: u64 = 1 << 6;
pub const PTE_D: u64 = 1 << 7;
pub const PTE_RSW_MASK: u64 = 3 << 8;
pub const PTE_PPN_SHIFT: u32 = 10;
pub const PTE_PPN_MASK: u64 = ((1 << 44) - 1) << PTE_PPN_SHIFT;
pub const PTE_PBMT_SHIFT: u32 = 61;
pub const PTE_PBMT_MASK: u64 = 3 << PTE_PBMT_SHIFT;
pub const PTE_LEAF_PERM: u64 = PTE_R | PTE_W | PTE_X;

/// Svpbmt memory type encoded in PTE bits 62:61.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pbmt {
    /// PMA: use the platform physical memory attributes (normal cacheable).
    Pma = 0,
    /// Non-cacheable, idempotent, weak ordered.
    Nc = 1,
    /// I/O: non-cacheable, non-idempotent, strongly ordered.
    Io = 2,
}

impl Pbmt {
    pub const fn bits(self) -> u64 {
        (self as u64) << PTE_PBMT_SHIFT
    }

    pub const fn from_pte(pte: u64) -> Pbmt {
        match (pte & PTE_PBMT_MASK) >> PTE_PBMT_SHIFT {
            1 => Pbmt::Nc,
            2 => Pbmt::Io,
            _ => Pbmt::Pma,
        }
    }
}

/// Leaf PTE attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub r: bool,
    pub w: bool,
    pub x: bool,
    pub u: bool,
    pub g: bool,
    pub a: bool,
    pub d: bool,
    pub pbmt: Pbmt,
}

impl Flags {
    pub const fn new(r: bool, w: bool, x: bool, u: bool, pbmt: Pbmt) -> Flags {
        Flags { r, w, x, u, g: false, a: true, d: true, pbmt }
    }

    pub const fn kernel_rw() -> Flags {
        Flags::new(true, true, false, false, Pbmt::Pma)
    }

    pub const fn kernel_ro() -> Flags {
        Flags::new(true, false, false, false, Pbmt::Pma)
    }

    pub const fn kernel_rx() -> Flags {
        Flags::new(true, false, true, false, Pbmt::Pma)
    }

    pub const fn user_rw() -> Flags {
        Flags::new(true, true, false, true, Pbmt::Pma)
    }

    pub const fn user_ro() -> Flags {
        Flags::new(true, false, false, true, Pbmt::Pma)
    }

    pub const fn user_rx() -> Flags {
        Flags::new(true, false, true, true, Pbmt::Pma)
    }

    /// MMIO: device registers are writable, non-executable, strongly ordered.
    pub const fn mmio() -> Flags {
        Flags::new(true, true, false, false, Pbmt::Io)
    }

    /// MMIO fallback when the hart does not implement Svpbmt (PMA only).
    pub const fn mmio_pma() -> Flags {
        Flags::new(true, true, false, false, Pbmt::Pma)
    }

    /// DMA descriptor/data pages mapped non-cacheable.
    pub const fn dma_nc() -> Flags {
        Flags::new(true, true, false, false, Pbmt::Nc)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.r && !self.w && !self.x {
            return Err("sv39: leaf without R/W/X");
        }
        if self.w && !self.r {
            return Err("sv39: W set without R");
        }
        Ok(())
    }

    pub fn leaf_bits(&self) -> u64 {
        let mut bits = PTE_V;
        if self.r {
            bits |= PTE_R;
        }
        if self.w {
            bits |= PTE_W;
        }
        if self.x {
            bits |= PTE_X;
        }
        if self.u {
            bits |= PTE_U;
        }
        if self.g {
            bits |= PTE_G;
        }
        if self.a {
            bits |= PTE_A;
        }
        if self.d {
            bits |= PTE_D;
        }
        bits | self.pbmt.bits()
    }

    pub fn from_pte(pte: u64) -> Flags {
        Flags {
            r: pte & PTE_R != 0,
            w: pte & PTE_W != 0,
            x: pte & PTE_X != 0,
            u: pte & PTE_U != 0,
            g: pte & PTE_G != 0,
            a: pte & PTE_A != 0,
            d: pte & PTE_D != 0,
            pbmt: Pbmt::from_pte(pte),
        }
    }
}

/// Alignment-checked mapping size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSize {
    Page4K,
    Page2M,
    Page1G,
}

impl PageSize {
    pub const fn bytes(self) -> u64 {
        match self {
            PageSize::Page4K => PAGE_SIZE_U64,
            PageSize::Page2M => PAGE_SIZE_2M,
            PageSize::Page1G => PAGE_SIZE_1G,
        }
    }

    pub const fn level(self) -> usize {
        match self {
            PageSize::Page4K => 0,
            PageSize::Page2M => 1,
            PageSize::Page1G => 2,
        }
    }

    pub const fn from_level(level: usize) -> Option<PageSize> {
        match level {
            0 => Some(PageSize::Page4K),
            1 => Some(PageSize::Page2M),
            2 => Some(PageSize::Page1G),
            _ => None,
        }
    }
}

/// Physical frame backend for page-table walks.
pub trait PtMemory {
    /// Allocate one zeroed 4 KiB frame and return its physical address.
    fn alloc_frame(&mut self) -> Option<u64>;
    fn read(&self, pa: u64) -> u64;
    fn write(&mut self, pa: u64, val: u64);
}

/// One resolved translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translation {
    pub pa: u64,
    pub size: u64,
    pub level: usize,
    pub pte: u64,
    pub flags: Flags,
}

/// A resolved mapping returned by unmap/protect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub va: u64,
    pub pa: u64,
    pub size: u64,
    pub flags: Flags,
}

pub fn is_canonical(va: u64) -> bool {
    let sign = (va >> 38) & 1;
    let upper = va >> 39;
    if sign == 0 { upper == 0 } else { upper == (1 << (64 - 39)) - 1 }
}

pub fn level_index(va: u64, level: usize) -> usize {
    ((va >> (12 + 9 * level)) & 0x1ff) as usize
}

pub fn pte_ppn(pte: u64) -> u64 {
    (pte & PTE_PPN_MASK) >> PTE_PPN_SHIFT
}

pub fn make_leaf_pte(pa: u64, flags: Flags) -> Result<u64> {
    if pa & (PAGE_SIZE_U64 - 1) != 0 {
        return Err("sv39: unaligned physical address");
    }
    if (pa >> 56) != 0 {
        return Err("sv39: physical address exceeds PPN width");
    }
    flags.validate()?;
    Ok(((pa >> 12) << PTE_PPN_SHIFT) | flags.leaf_bits())
}

pub fn make_table_pte(table_pa: u64) -> Result<u64> {
    if table_pa & (PAGE_SIZE_U64 - 1) != 0 {
        return Err("sv39: unaligned table address");
    }
    if (table_pa >> 56) != 0 {
        return Err("sv39: table address exceeds PPN width");
    }
    Ok(((table_pa >> 12) << PTE_PPN_SHIFT) | PTE_V)
}

fn is_leaf(pte: u64) -> bool {
    pte & PTE_V != 0 && pte & PTE_LEAF_PERM != 0
}

/// Three-level Sv39 page table rooted at a physical address.
#[derive(Clone, Copy, Debug)]
pub struct Sv39 {
    root: u64,
}

impl Sv39 {
    pub fn new(mem: &mut impl PtMemory) -> Result<Sv39> {
        let root = mem.alloc_frame().ok_or("sv39: out of page-table frames")?;
        Ok(Sv39 { root })
    }

    pub const fn from_root(root: u64) -> Sv39 {
        Sv39 { root }
    }

    /// Build a user root that shares every present kernel root entry.
    pub fn new_user_shadow(mem: &mut impl PtMemory, kernel_root: u64) -> Result<Sv39> {
        let root = mem.alloc_frame().ok_or("sv39: out of page-table frames")?;
        for i in 0..ROOT_ENTRIES {
            let pte = mem.read(kernel_root + (i * 8) as u64);
            if pte & PTE_V != 0 {
                mem.write(root + (i * 8) as u64, pte);
            }
        }
        Ok(Sv39 { root })
    }

    pub const fn root(&self) -> u64 {
        self.root
    }

    pub const fn satp(&self) -> u64 {
        SATP_MODE_SV39 | ((self.root >> 12) & SATP_PPN_MASK)
    }

    pub fn translate(&self, mem: &impl PtMemory, va: u64) -> Option<Translation> {
        if !is_canonical(va) {
            return None;
        }
        let mut table = self.root;
        for level in (0..=2).rev() {
            let idx = level_index(va, level);
            let pte = mem.read(table + (idx * 8) as u64);
            if pte & PTE_V == 0 {
                return None;
            }
            if is_leaf(pte) {
                let size = PageSize::from_level(level)?.bytes();
                let base = pte_ppn(pte) << 12;
                let pa = base + (va & (size - 1));
                return Some(Translation {
                    pa,
                    size,
                    level,
                    pte,
                    flags: Flags::from_pte(pte),
                });
            }
            if level == 0 {
                return None;
            }
            table = pte_ppn(pte) << 12;
        }
        None
    }

    fn split_superpage(
        mem: &mut impl PtMemory,
        table: u64,
        idx: usize,
        leaf_pte: u64,
        level: usize,
    ) -> Result<u64> {
        let child = mem.alloc_frame().ok_or("sv39: out of page-table frames")?;
        let parent_size = PageSize::from_level(level)
            .ok_or("sv39: bad split level")?
            .bytes();
        let child_size = parent_size >> 9;
        let leaf_flags = leaf_pte & !PTE_PPN_MASK;
        let base = pte_ppn(leaf_pte) << 12;
        for i in 0..512u64 {
            let pa = base + i * child_size;
            let pte = ((pa >> 12) << PTE_PPN_SHIFT) | leaf_flags;
            mem.write(child + i * 8, pte);
        }
        mem.write(table + (idx * 8) as u64, make_table_pte(child)?);
        Ok(child)
    }

    fn ensure_child(
        mem: &mut impl PtMemory,
        table: u64,
        idx: usize,
        level: usize,
    ) -> Result<u64> {
        let slot = table + (idx * 8) as u64;
        let pte = mem.read(slot);
        if pte & PTE_V == 0 {
            let child = mem.alloc_frame().ok_or("sv39: out of page-table frames")?;
            mem.write(slot, make_table_pte(child)?);
            return Ok(child);
        }
        if is_leaf(pte) {
            return Self::split_superpage(mem, table, idx, pte, level);
        }
        Ok(pte_ppn(pte) << 12)
    }

    pub fn map(
        &mut self,
        mem: &mut impl PtMemory,
        va: u64,
        pa: u64,
        size: PageSize,
        flags: Flags,
    ) -> Result<()> {
        self.map_with(mem, va, pa, size, flags, false)
    }

    pub fn map_replace(
        &mut self,
        mem: &mut impl PtMemory,
        va: u64,
        pa: u64,
        size: PageSize,
        flags: Flags,
    ) -> Result<()> {
        self.map_with(mem, va, pa, size, flags, true)
    }

    pub fn map_with(
        &mut self,
        mem: &mut impl PtMemory,
        va: u64,
        pa: u64,
        size: PageSize,
        flags: Flags,
        replace: bool,
    ) -> Result<()> {
        let bytes = size.bytes();
        if !is_canonical(va) {
            return Err("sv39: non-canonical virtual address");
        }
        if va & (bytes - 1) != 0 {
            return Err("sv39: virtual address not aligned to page size");
        }
        if pa & (bytes - 1) != 0 {
            return Err("sv39: physical address not aligned to page size");
        }
        let leaf = make_leaf_pte(pa, flags)?;
        let target = size.level();
        let mut table = self.root;
        for level in (target + 1..=2).rev() {
            let idx = level_index(va, level);
            table = Self::ensure_child(mem, table, idx, level)?;
        }
        let slot = table + (level_index(va, target) * 8) as u64;
        let existing = mem.read(slot);
        if existing & PTE_V != 0 {
            if existing & PTE_LEAF_PERM == 0 {
                return Err("sv39: virtual address already has a subtree");
            }
            if !replace {
                return Err("sv39: virtual address already mapped");
            }
        }
        mem.write(slot, leaf);
        Ok(())
    }

    pub fn map_range(
        &mut self,
        mem: &mut impl PtMemory,
        mut va: u64,
        mut pa: u64,
        len: u64,
        flags: Flags,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        if va & (PAGE_SIZE_U64 - 1) != 0 || pa & (PAGE_SIZE_U64 - 1) != 0 {
            return Err("sv39: map_range requires page alignment");
        }
        let end = va.checked_add(len).ok_or("sv39: map_range overflow")?;
        while va < end {
            let remaining = end - va;
            let size = if remaining >= PAGE_SIZE_1G
                && va & (PAGE_SIZE_1G - 1) == 0
                && pa & (PAGE_SIZE_1G - 1) == 0
            {
                PageSize::Page1G
            } else if remaining >= PAGE_SIZE_2M
                && va & (PAGE_SIZE_2M - 1) == 0
                && pa & (PAGE_SIZE_2M - 1) == 0
            {
                PageSize::Page2M
            } else {
                PageSize::Page4K
            };
            self.map_with(mem, va, pa, size, flags, true)?;
            va += size.bytes();
            pa += size.bytes();
        }
        Ok(())
    }

    /// Remove the leaf mapping covering `va`.  Superpages must be unmapped
    /// on their own aligned boundary.
    pub fn unmap(&mut self, mem: &mut impl PtMemory, va: u64) -> Result<Option<Mapping>> {
        if !is_canonical(va) {
            return Err("sv39: non-canonical virtual address");
        }
        let mut table = self.root;
        for level in (0..=2).rev() {
            let idx = level_index(va, level);
            let slot = table + (idx * 8) as u64;
            let pte = mem.read(slot);
            if pte & PTE_V == 0 {
                return Ok(None);
            }
            if is_leaf(pte) {
                let size = PageSize::from_level(level)
                    .ok_or("sv39: bad leaf level")?
                    .bytes();
                if va & (size - 1) != 0 {
                    return Err("sv39: unmap inside a superpage");
                }
                let base = pte_ppn(pte) << 12;
                let flags = Flags::from_pte(pte);
                mem.write(slot, 0);
                return Ok(Some(Mapping { va: va & !(size - 1), pa: base, size, flags }));
            }
            if level == 0 {
                return Ok(None);
            }
            table = pte_ppn(pte) << 12;
        }
        Ok(None)
    }

    pub fn protect(
        &mut self,
        mem: &mut impl PtMemory,
        va: u64,
        size: PageSize,
        flags: Flags,
    ) -> Result<()> {
        let size_bytes = size.bytes();
        if !is_canonical(va) || va & (size_bytes - 1) != 0 {
            return Err("sv39: protect address alignment");
        }
        let Some(t) = self.translate(mem, va) else {
            return Err("sv39: protect on unmapped address");
        };
        if t.level != size.level() || va & (t.size - 1) != 0 {
            return Err("sv39: protect size mismatch");
        }
        let leaf = make_leaf_pte(t.pa, flags)?;
        let mut table = self.root;
        for level in (0..=2).rev() {
            let idx = level_index(va, level);
            let slot = table + (idx * 8) as u64;
            if level == t.level {
                mem.write(slot, leaf);
                return Ok(());
            }
            let pte = mem.read(slot);
            table = pte_ppn(pte) << 12;
        }
        Err("sv39: protect walk failed")
    }
}

/// Target frame backend: kernel heap frames are identity-mapped.
pub struct HeapMemory;

impl PtMemory for HeapMemory {
    fn alloc_frame(&mut self) -> Option<u64> {
        let layout = Layout::from_size_align(PAGE_SIZE, PAGE_SIZE).ok()?;
        // SAFETY: layout is a valid 4 KiB page alignment/size; alloc_zeroed
        // returns either null or a zeroed allocation owned by the kernel
        // heap.  Identity mapping makes the pointer's address its PA.
        let ptr = unsafe { alloc_zeroed(layout) };
        if ptr.is_null() {
            None
        } else {
            Some(ptr as u64)
        }
    }

    fn read(&self, pa: u64) -> u64 {
        // SAFETY: every PA passed to the walk is a live identity-mapped
        // page-table frame allocated through alloc_frame (or a kernel root).
        unsafe { (pa as *const u64).read() }
    }

    fn write(&mut self, pa: u64, val: u64) {
        // SAFETY: as read: pa names a live identity-mapped page-table word
        // exclusively owned by the active page-table builder.
        unsafe { (pa as *mut u64).write(val) }
    }
}

/// Host-test frame backend: a flat vector indexed by frame number.
#[cfg(test)]
pub struct VecMemory {
    frames: std::vec::Vec<[u64; 512]>,
}

#[cfg(test)]
impl VecMemory {
    pub fn new() -> VecMemory {
        VecMemory { frames: std::vec::Vec::new() }
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn frame(pa: u64) -> usize {
        (pa / PAGE_SIZE_U64) as usize
    }
}

#[cfg(test)]
impl PtMemory for VecMemory {
    fn alloc_frame(&mut self) -> Option<u64> {
        let idx = self.frames.len() as u64;
        self.frames.push([0u64; 512]);
        Some(idx * PAGE_SIZE_U64)
    }

    fn read(&self, pa: u64) -> u64 {
        let idx = Self::frame(pa);
        let word = ((pa % PAGE_SIZE_U64) / 8) as usize;
        self.frames.get(idx).and_then(|f| f.get(word)).copied().unwrap_or(0)
    }

    fn write(&mut self, pa: u64, val: u64) {
        let idx = Self::frame(pa);
        let word = ((pa % PAGE_SIZE_U64) / 8) as usize;
        if let Some(frame) = self.frames.get_mut(idx) {
            frame[word] = val;
        }
    }
}

// ---------------------------------------------------------------------------
// Target activation primitives.
// ---------------------------------------------------------------------------

/// Kernel root page-table PA, published once at boot.
pub static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);

pub fn set_kernel_root(root: u64) {
    KERNEL_ROOT.store(root, Ordering::Release);
}

pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Acquire)
}

pub fn kernel_space() -> Option<Sv39> {
    let root = kernel_root();
    (root != 0).then_some(Sv39 { root })
}

#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn activate(root_pa: u64) {
    let satp = SATP_MODE_SV39 | ((root_pa >> 12) & SATP_PPN_MASK);
    // SAFETY: installing a constructed Sv39 root into satp and flushing
    // the local TLB is the architected address-space switch sequence.
    unsafe {
        core::arch::asm!(
            "csrw satp, {satp}",
            "sfence.vma zero, zero",
            satp = in(reg) satp,
            options(nostack),
        );
    }
}

#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn activate_kernel_root() {
    activate(kernel_root());
}

#[cfg(all(not(test), not(target_arch = "riscv64")))]
pub fn activate(_root_pa: u64) {}
#[cfg(all(not(test), not(target_arch = "riscv64")))]
pub fn activate_kernel_root() {}

#[cfg(all(not(test), target_arch = "riscv64"))]
pub fn flush_tlb_page(va: u64) {
    // SAFETY: sfence.vma invalidates the local TLB entry for va.
    unsafe {
        core::arch::asm!("sfence.vma {va}, zero", va = in(reg) va, options(nostack));
    }
}

#[cfg(all(not(test), not(target_arch = "riscv64")))]
pub fn flush_tlb_page(_va: u64) {}

#[cfg(test)]
pub fn activate(_root_pa: u64) {}

#[cfg(test)]
pub fn activate_kernel_root() {}

#[cfg(test)]
pub fn flush_tlb_page(_va: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn root_entries(mem: &VecMemory, root: u64) -> usize {
        (0..512).filter(|i| mem.read(root + (*i as u64) * 8) & PTE_V != 0).count()
    }

    #[test]
    fn pte_flag_and_svpbmt_encoding() {
        let mmio = make_leaf_pte(0x1000_0000, Flags::mmio()).unwrap();
        assert_eq!(Pbmt::from_pte(mmio), Pbmt::Io);
        assert_eq!(mmio & PTE_PBMT_MASK, 2 << 61);
        assert_eq!(mmio & PTE_R, PTE_R);
        assert_eq!(mmio & PTE_W, PTE_W);
        assert_eq!(mmio & PTE_X, 0);
        assert_eq!(mmio & PTE_A, PTE_A);
        assert_eq!(mmio & PTE_D, PTE_D);

        let nc = make_leaf_pte(0x8000_0000, Flags::dma_nc()).unwrap();
        assert_eq!(Pbmt::from_pte(nc), Pbmt::Nc);
        assert_eq!(nc & PTE_PBMT_MASK, 1 << 61);

        let pma = make_leaf_pte(0x8000_0000, Flags::kernel_rx()).unwrap();
        assert_eq!(Pbmt::from_pte(pma), Pbmt::Pma);
        assert_eq!(pma & PTE_PBMT_MASK, 0);
        assert!(pma & PTE_X != 0 && pma & PTE_W == 0 && pma & PTE_U == 0);
    }

    #[test]
    fn rejects_bad_flags_alignment_and_noncanonical() {
        assert!(make_leaf_pte(0x8000_0000, Flags::new(true, false, false, false, Pbmt::Pma))
            .is_ok());
        assert!(make_leaf_pte(0x8000_0001, Flags::kernel_rw()).is_err());
        assert!(make_leaf_pte(0x8000_0000, Flags::new(false, true, false, false, Pbmt::Pma))
            .is_err());
        assert!(make_leaf_pte(0x8000_0000, Flags::new(false, false, false, false, Pbmt::Pma))
            .is_err());
        assert!(!is_canonical(1 << 38));
        assert!(is_canonical((1 << 38) - 1));
        assert!(is_canonical(u64::MAX));
        let mut mem = VecMemory::new();
        let mut pt = Sv39::new(&mut mem).unwrap();
        assert!(pt.map(&mut mem, 0x1001, 0x2000, PageSize::Page4K, Flags::kernel_rw()).is_err());
        assert!(pt
            .map(&mut mem, 1 << 40, 0x2000, PageSize::Page4K, Flags::kernel_rw())
            .is_err());
    }

    #[test]
    fn three_level_map_translate_unmap_roundtrip() {
        let mut mem = VecMemory::new();
        let mut pt = Sv39::new(&mut mem).unwrap();
        let va = USER_BASE + 0x2_3000;
        let pa = 0x9000_0000;
        pt.map(&mut mem, va, pa, PageSize::Page4K, Flags::user_rw()).unwrap();
        // Three levels: root, L1, L0 = 3 frames total.
        assert_eq!(mem.frame_count(), 3);
        let t = pt.translate(&mem, va + 0x123).unwrap();
        assert_eq!(t.pa, pa + 0x123);
        assert_eq!(t.size, 4096);
        assert_eq_flags(t.flags, Flags::user_rw());
        assert!(pt.map(&mut mem, va, pa, PageSize::Page4K, Flags::user_rx()).is_err());
        pt.map_replace(&mut mem, va, pa, PageSize::Page4K, Flags::user_ro()).unwrap();
        assert!(pt.translate(&mem, va).unwrap().flags.x == false);
        assert!(pt.translate(&mem, va).unwrap().flags.u);
        let removed = pt.unmap(&mut mem, va).unwrap().unwrap();
        assert_eq!(removed.pa, pa);
        assert_eq!(removed.size, 4096);
        assert!(pt.translate(&mem, va).is_none());
        assert!(pt.unmap(&mut mem, va).unwrap().is_none());
    }

    #[test]
    fn superpages_split_when_subpage_mapped_and_keep_attributes() {
        let mut mem = VecMemory::new();
        let mut pt = Sv39::new(&mut mem).unwrap();
        pt.map(&mut mem, 0x4000_0000, 0x4000_0000, PageSize::Page1G, Flags::mmio()).unwrap();
        assert_eq!(mem.frame_count(), 1);
        let t = pt.translate(&mem, 0x4567_8000).unwrap();
        assert_eq!(t.size, PAGE_SIZE_1G);
        assert_eq!(t.pa, 0x4567_8000);
        assert_eq!(t.flags.pbmt, Pbmt::Io);

        // Split the 1 GiB leaf and replace one 4 KiB page with cacheable RAM.
        pt.map_replace(&mut mem, 0x4000_0000, 0x8000_0000, PageSize::Page4K, Flags::kernel_rw())
            .unwrap();
        assert_eq!(mem.frame_count(), 3);
        let small = pt.translate(&mem, 0x4000_0000).unwrap();
        assert_eq!(small.size, 4096);
        assert_eq!(small.pa, 0x8000_0000);
        assert_eq!(small.flags.pbmt, Pbmt::Pma);

        let rest = pt.translate(&mem, 0x4000_1000).unwrap();
        assert_eq!(rest.size, 4096);
        assert_eq!(rest.pa, 0x4000_1000);
        assert_eq!(rest.flags.pbmt, Pbmt::Io);
        // Splitting the 1 GiB leaf turns the remaining range into 2 MiB
        // leaves that keep the original IO attributes.
        let large = pt.translate(&mem, 0x5000_0000).unwrap();
        assert_eq!(large.size, PAGE_SIZE_2M);
        assert_eq!(large.pa, 0x5000_0000);
        assert_eq!(large.flags.pbmt, Pbmt::Io);
        let whole_rest = pt.translate(&mem, 0x7fe0_0000).unwrap();
        assert_eq!(whole_rest.pa, 0x7fe0_0000);
        assert_eq!(whole_rest.flags.pbmt, Pbmt::Io);
    }

    #[test]
    fn map_range_picks_largest_aligned_leaves() {
        let mut mem = VecMemory::new();
        let mut pt = Sv39::new(&mut mem).unwrap();
        // 1 GiB aligned range maps with one root leaf.
        pt.map_range(&mut mem, 0x1_0000_0000, 0x1_0000_0000, PAGE_SIZE_1G, Flags::kernel_rw())
            .unwrap();
        assert_eq!(mem.frame_count(), 1);
        assert_eq!(root_entries(&mem, pt.root()), 1);
        let t = pt.translate(&mem, 0x1_1234_5678).unwrap();
        assert_eq!(t.size, PAGE_SIZE_1G);
        assert_eq!(t.pa, 0x1_1234_5678);
    }

    #[test]
    fn user_shadow_copies_kernel_root_entries() {
        let mut mem = VecMemory::new();
        let mut ker = Sv39::new(&mut mem).unwrap();
        ker.map(&mut mem, 0x1000_0000, 0x1000_0000, PageSize::Page4K, Flags::mmio()).unwrap();
        ker.map(&mut mem, 0x8020_0000, 0x8020_0000, PageSize::Page4K, Flags::kernel_rx()).unwrap();
        let mut user = Sv39::new_user_shadow(&mut mem, ker.root()).unwrap();
        assert_ne!(user.root(), ker.root());
        assert!(user.translate(&mem, 0x1000_0000).is_some());
        assert!(user.translate(&mem, 0x8020_0000).is_some());
        // A new user page lives only in the user root.
        let va = USER_BASE + 0x4000;
        user.map(&mut mem, va, 0xA000_0000, PageSize::Page4K, Flags::user_rx()).unwrap();
        assert!(user.translate(&mem, va).is_some());
        assert!(ker.translate(&mem, va).is_none());
        // Root shares the kernel L2 entries; only the user index is new.
        let ker_root = ker.root();
        let user_root = user.root();
        let mut differing = 0;
        for i in 0..512 {
            if mem.read(ker_root + (i * 8) as u64) != mem.read(user_root + (i * 8) as u64) {
                differing += 1;
            }
        }
        assert_eq!(differing, 1);
    }

    #[test]
    fn translate_rejects_invalid_and_protect_updates_flags() {
        let mut mem = VecMemory::new();
        let mut pt = Sv39::new(&mut mem).unwrap();
        assert!(pt.translate(&mem, 0x8000_0000).is_none());
        pt.map(&mut mem, 0x8000_0000, 0x8000_0000, PageSize::Page4K, Flags::kernel_rw()).unwrap();
        pt.protect(&mut mem, 0x8000_0000, PageSize::Page4K, Flags::kernel_ro()).unwrap();
        let t = pt.translate(&mem, 0x8000_0000).unwrap();
        assert!(!t.flags.w && t.flags.r);
        assert!(pt.protect(&mut mem, 0x8000_0000, PageSize::Page2M, Flags::kernel_ro()).is_err());
    }

    #[test]
    fn satp_encodes_sv39_mode_and_root_ppn() {
        let mut mem = VecMemory::new();
        let pt = Sv39::new(&mut mem).unwrap();
        let satp = pt.satp();
        assert_eq!(satp >> 60, 8);
        assert_eq!(satp & SATP_PPN_MASK, pt.root() >> 12);
        assert_eq!(pt.satp(), SATP_MODE_SV39 | (pt.root() >> 12));
    }

    fn assert_eq_flags(a: Flags, b: Flags) {
        assert_eq!(a, b);
    }
}
