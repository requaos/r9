//! Mali-G610 (Valhall v10) GPU MMU, address spaces and lifetime-managed BOs.
//!
//! The page-table model follows mainline Linux `drivers/gpu/drm/panthor`
//! (`panthor_mmu.c` + `panthor_mmu_regs.h` + `panthor_hw.c` arch v10 register
//! layout) and the AArch64 LPAE S1 4 KiB stages used by `io-pgtable-arm.c`:
//! 64-bit descriptors, 512 entries per 4 KiB table, level/page types, AF/nG/XN,
//! AP read-only and cache attribute index, plus Panthor's `mair_to_memattr`
//! translation.
//!
//! All MMIO, DMA and page-table memory access is through the safe traits in
//! [`super::mali`].  BO handles carry their owning context and a generation so
//! stale/dangling handles and cross-context access fail cleanly.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;



pub use super::mali::{
    DEFAULT_POLL_LIMIT, GPU_CMD, GPU_INT_CLEAR, GPU_INT_RAWSTAT,
    GPU_IRQ_CLEAN_CACHES_COMPLETED, GPU_IRQ_RESET_COMPLETED, GPU_SOFT_RESET,
    MMU_AS_CONTROL_BASE, MMU_AS_STRIDE, MMU_INT_BASE, MMU_INT_CLEAR, MMU_INT_MASK,
    MMU_INT_RAWSTAT, MMU_INT_STAT, MmuFault, MmuFaultAccess, decode_as_fault_status,
    decode_mmu_fault,
};
use super::mali::{MaliDma, MaliMmio, MaliPageTables, gpu_flush_caches};
pub use super::mali::{ERR_GPU_NO_AS, ERR_GPU_TIMEOUT};


// ---------------------------------------------------------------------------
// Error strings and MMU geometry.
// ---------------------------------------------------------------------------

pub const ERR_MMU_ALIGN: &str = "mali: MMU alignment error";
pub const ERR_MMU_RANGE: &str = "mali: MMU address range error";
pub const ERR_MMU_MAPPED: &str = "mali: MMU page already mapped";
pub const ERR_MMU_UNMAPPED: &str = "mali: MMU page not mapped";
pub const ERR_MMU_PT: &str = "mali: MMU page-table error";
pub const ERR_BO_CTX: &str = "mali: BO context id invalid";
pub const ERR_BO_SIZE: &str = "mali: BO size out of range";
pub const ERR_BO_ALIGN: &str = "mali: BO alignment invalid";
pub const ERR_BO_OWNER: &str = "mali: BO not owned by this context";
pub const ERR_BO_STALE: &str = "mali: BO handle is stale";
pub const ERR_BO_MAPPED: &str = "mali: BO already mapped";
pub const ERR_BO_UNMAPPED: &str = "mali: BO not mapped";
pub const ERR_BO_LIMIT: &str = "mali: too many BOs in context";

pub const MALI_MMU_PAGE_SHIFT: u32 = 12;
pub const MALI_MMU_PAGE_SIZE: usize = 1 << MALI_MMU_PAGE_SHIFT;
pub const MALI_MMU_PAGE_SIZE_U64: u64 = MALI_MMU_PAGE_SIZE as u64;
pub const MALI_MMU_PT_ENTRIES: usize = 512;
pub const MALI_MMU_PTE_BYTES: usize = 8;
pub const MALI_MMU_BLOCK_2M_SHIFT: u32 = 21;
pub const MALI_MMU_BLOCK_2M_SIZE: u64 = 1 << MALI_MMU_BLOCK_2M_SHIFT;

pub const MAX_BO_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_BO_ALIGN: u64 = 1 << 20;
pub const MAX_BOS_PER_CONTEXT: usize = 128;

// Address-space registers (panthor_mmu_regs.h), relative to an AS slot.
pub const AS_TRANSTAB: usize = 0x0;
pub const AS_MEMATTR: usize = 0x8;
pub const AS_LOCKADDR: usize = 0x10;
pub const AS_COMMAND: usize = 0x18;
pub const AS_FAULTSTATUS: usize = 0x1c;
pub const AS_FAULTADDRESS: usize = 0x20;
pub const AS_STATUS: usize = 0x28;
pub const AS_TRANSCFG: usize = 0x30;
pub const AS_FAULTEXTRA: usize = 0x38;

pub const AS_COMMAND_NOP: u32 = 0;
pub const AS_COMMAND_UPDATE: u32 = 1;
pub const AS_COMMAND_LOCK: u32 = 2;
pub const AS_COMMAND_UNLOCK: u32 = 3;
pub const AS_COMMAND_FLUSH_PT: u32 = 4;
pub const AS_COMMAND_FLUSH_MEM: u32 = 5;
pub const AS_STATUS_AS_ACTIVE: u32 = 1 << 0;
pub const AS_FAULTSTATUS_ACCESS_TYPE_MASK: u32 = 0x3 << 8;

pub const AS_TRANSCFG_ADRMODE_UNMAPPED: u64 = 1 << 0;
pub const AS_TRANSCFG_ADRMODE_IDENTITY: u64 = 2;
pub const AS_TRANSCFG_ADRMODE_AARCH64_4K: u64 = 6;
pub const AS_TRANSCFG_ADRMODE_AARCH64_64K: u64 = 8;
pub const AS_TRANSCFG_PTW_MEMATTR_NC: u64 = 1 << 24;
pub const AS_TRANSCFG_PTW_MEMATTR_WB: u64 = 2 << 24;
pub const AS_TRANSCFG_PTW_SH_NS: u64 = 0 << 28;
pub const AS_TRANSCFG_PTW_SH_OS: u64 = 2 << 28;
pub const AS_TRANSCFG_PTW_SH_IS: u64 = 3 << 28;
pub const AS_TRANSCFG_PTW_RA: u64 = 1 << 30;
pub const AS_TRANSCFG_DISABLE_HIER_AP: u64 = 1 << 33;
pub const AS_TRANSCFG_DISABLE_AF_FAULT: u64 = 1 << 34;
pub const AS_TRANSCFG_WXN: u64 = 1 << 35;
pub const AS_TRANSCFG_XREADABLE: u64 = 1 << 36;

pub const fn as_transcfg_ina_bits(bits: u32) -> u64 {
    ((bits & 0xff) as u64) << 6
}

pub const AS_MEMATTR_AARCH64_INNER_ALLOC_IMPL: u64 = 2 << 2;
pub const AS_MEMATTR_AARCH64_INNER_OUTER_NC: u64 = 1 << 6;
pub const AS_MEMATTR_AARCH64_INNER_OUTER_WB: u64 = 2 << 6;
pub const AS_MEMATTR_AARCH64_INNER_OUTER_FAULT: u64 = 3 << 6;
pub const AS_MEMATTR_AARCH64_SH_MIDGARD_INNER: u64 = 0 << 4;
pub const AS_MEMATTR_AARCH64_SH_CPU_INNER: u64 = 1 << 4;
pub const AS_MEMATTR_AARCH64_SH_CPU_INNER_SHADER_COH: u64 = 2 << 4;

pub const fn as_memattr_aarch64_inner_alloc_expl(write: bool, read: bool) -> u64 {
    (3 << 2) | if write { 1 } else { 0 } | if read { 2 } else { 0 }
}

// AArch64 LPAE S1 4K PTE bits (io-pgtable-arm.c).
pub const MALI_MMU_PTE_TYPE_SHIFT: u32 = 0;
pub const MALI_MMU_PTE_TYPE_MASK: u64 = 0x3;
pub const MALI_MMU_PTE_TYPE_BLOCK: u64 = 1;
pub const MALI_MMU_PTE_TYPE_PAGE: u64 = 3;
pub const MALI_MMU_PTE_TYPE_TABLE: u64 = 3;
pub const MALI_MMU_PTE_ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;
pub const MALI_MMU_PTE_NSTABLE: u64 = 1 << 63;
pub const MALI_MMU_PTE_XN: u64 = 3 << 53;
pub const MALI_MMU_PTE_DBM: u64 = 1 << 51;
pub const MALI_MMU_PTE_AF: u64 = 1 << 10;
pub const MALI_MMU_PTE_SH_SHIFT: u32 = 8;
pub const MALI_MMU_PTE_SH_MASK: u64 = 3 << MALI_MMU_PTE_SH_SHIFT;
pub const MALI_MMU_PTE_SH_NS: u64 = 0 << 8;
pub const MALI_MMU_PTE_SH_OS: u64 = 2 << 8;
pub const MALI_MMU_PTE_SH_IS: u64 = 3 << 8;
pub const MALI_MMU_PTE_NS: u64 = 1 << 5;
pub const MALI_MMU_PTE_VALID: u64 = 1 << 0;
pub const MALI_MMU_PTE_SW_SYNC: u64 = 1 << 55;
pub const MALI_MMU_PTE_AP_UNPRIV: u64 = 1 << 6;
pub const MALI_MMU_PTE_AP_RDONLY_BIT: u32 = 7;
pub const MALI_MMU_PTE_AP_RDONLY: u64 = 1 << MALI_MMU_PTE_AP_RDONLY_BIT;
pub const MALI_MMU_PTE_ATTRINDX_SHIFT: u32 = 2;
pub const MALI_MMU_PTE_ATTRINDX_MASK: u64 = 0x7 << MALI_MMU_PTE_ATTRINDX_SHIFT;
pub const MALI_MMU_PTE_NG: u64 = 1 << 11;

pub const MALI_MMU_MAIR_ATTR_IDX_NC: u32 = 0;
pub const MALI_MMU_MAIR_ATTR_IDX_CACHE: u32 = 1;
pub const MALI_MMU_MAIR_ATTR_IDX_DEV: u32 = 2;
pub const MALI_MMU_MAIR_ATTR_IDX_INC_OCACHE: u32 = 3;
pub const MALI_MMU_MAIR_ATTR_NC: u8 = 0x44;
pub const MALI_MMU_MAIR_ATTR_WBRWA: u8 = 0xff;
pub const MALI_MMU_MAIR_ATTR_DEVICE: u8 = 0x04;
pub const MALI_MMU_MAIR_ATTR_INC_OWBRWA: u8 = 0xf4;
pub const MALI_MMU_MAIR_DEFAULT: u64 = (MALI_MMU_MAIR_ATTR_NC as u64)
    | ((MALI_MMU_MAIR_ATTR_WBRWA as u64) << 8)
    | ((MALI_MMU_MAIR_ATTR_DEVICE as u64) << 16)
    | ((MALI_MMU_MAIR_ATTR_INC_OWBRWA as u64) << 24);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmuConfig {
    pub va_bits: u32,
    pub pa_bits: u32,
    pub coherent: bool,
}

impl MmuConfig {
    pub fn new(va_bits: u32, pa_bits: u32, coherent: bool) -> Result<Self> {
        if !(21..=48).contains(&va_bits) {
            return Err(ERR_MMU_RANGE);
        }
        if !(12..=48).contains(&pa_bits) {
            return Err(ERR_MMU_RANGE);
        }
        Ok(Self { va_bits, pa_bits, coherent })
    }

    pub fn levels(&self) -> usize {
        let idx_bits = self.va_bits.saturating_sub(MALI_MMU_PAGE_SHIFT);
        core::cmp::max(1, idx_bits.div_ceil(9)) as usize
    }

    pub fn top_level_bits(&self) -> u32 {
        let levels = self.levels() as u32;
        self.va_bits - MALI_MMU_PAGE_SHIFT - 9 * (levels - 1)
    }

    pub fn va_limit(&self) -> u64 {
        1u64 << self.va_bits
    }

    pub fn pa_limit(&self) -> u64 {
        1u64 << self.pa_bits
    }

    pub fn block_level(&self) -> Option<usize> {
        let levels = self.levels();
        if levels >= 2 { Some(levels - 2) } else { None }
    }

    pub fn memattr(&self) -> u64 {
        mair_to_memattr(MALI_MMU_MAIR_DEFAULT, self.coherent)
    }

    pub fn transcfg(&self) -> u64 {
        let mut cfg = AS_TRANSCFG_PTW_MEMATTR_WB
            | AS_TRANSCFG_PTW_RA
            | AS_TRANSCFG_ADRMODE_AARCH64_4K
            | as_transcfg_ina_bits(55 - self.va_bits);
        if self.coherent {
            cfg |= AS_TRANSCFG_PTW_SH_OS;
        }
        cfg
    }
}

/// Panthor's `mair_to_memattr`: map the eight 8-bit MAIR attributes to the GPU
/// AS_MEMATTR 8-bit attribute lanes (write-back only when inner/outer WB).
pub fn mair_to_memattr(mair: u64, coherent: bool) -> u64 {
    let mut memattr = 0u64;
    for i in 0..8u32 {
        let in_attr = ((mair >> (8 * i)) & 0xff) as u8;
        let outer = in_attr >> 4;
        let inner = in_attr & 0xf;
        let out_attr: u64 = if (outer & 3) == 0 || (outer & 4) == 0 || (inner & 4) == 0 {
            AS_MEMATTR_AARCH64_INNER_OUTER_NC
                | AS_MEMATTR_AARCH64_SH_MIDGARD_INNER
                | as_memattr_aarch64_inner_alloc_expl(false, false)
        } else {
            AS_MEMATTR_AARCH64_INNER_OUTER_WB
                | as_memattr_aarch64_inner_alloc_expl(inner & 1 != 0, inner & 2 != 0)
                | if coherent {
                    AS_MEMATTR_AARCH64_SH_CPU_INNER
                } else {
                    AS_MEMATTR_AARCH64_SH_MIDGARD_INNER
                }
        };
        memattr |= out_attr << (8 * i);
    }
    memattr
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmuPerms {
    pub write: bool,
    pub exec: bool,
    pub cache: bool,
}

impl MmuPerms {
    pub const fn new(write: bool, exec: bool, cache: bool) -> Self {
        Self { write, exec, cache }
    }

    pub const READ_ONLY_CACHED: Self = Self::new(false, false, true);
    pub const READ_WRITE_CACHED: Self = Self::new(true, false, true);
    pub const READ_WRITE_EXEC_CACHED: Self = Self::new(true, true, true);
    pub const READ_WRITE_UNCACHED: Self = Self::new(true, false, false);
}

pub fn paddr_to_iopte(paddr: u64) -> u64 {
    let pte = paddr;
    (pte | (pte >> (48 - 12))) & MALI_MMU_PTE_ADDR_MASK
}

pub fn pte_address(pte: u64) -> u64 {
    pte & MALI_MMU_PTE_ADDR_MASK
}

pub fn encode_leaf_pte(phys: u64, perms: MmuPerms, block: bool) -> Result<u64> {
    if block {
        if !phys.is_multiple_of(MALI_MMU_BLOCK_2M_SIZE) {
            return Err(ERR_MMU_ALIGN);
        }
    } else if !phys.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
        return Err(ERR_MMU_ALIGN);
    }
    if phys >= (1u64 << 48) || paddr_to_iopte(phys) != phys {
        return Err(ERR_MMU_RANGE);
    }
    let mut pte = MALI_MMU_PTE_NG
        | MALI_MMU_PTE_AP_UNPRIV
        | MALI_MMU_PTE_AF
        | if block { MALI_MMU_PTE_TYPE_BLOCK } else { MALI_MMU_PTE_TYPE_PAGE };
    if !perms.write {
        pte |= MALI_MMU_PTE_AP_RDONLY;
    }
    if !perms.exec {
        pte |= MALI_MMU_PTE_XN;
    }
    if perms.cache {
        pte |= (MALI_MMU_MAIR_ATTR_IDX_CACHE as u64) << MALI_MMU_PTE_ATTRINDX_SHIFT;
        pte |= MALI_MMU_PTE_SH_IS;
    } else {
        pte |= MALI_MMU_PTE_SH_OS;
    }
    Ok(pte | paddr_to_iopte(phys))
}

pub fn encode_table_pte(table_phys: u64, coherent: bool) -> Result<u64> {
    if !table_phys.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
        return Err(ERR_MMU_ALIGN);
    }
    if table_phys >= (1u64 << 48) || paddr_to_iopte(table_phys) != table_phys {
        return Err(ERR_MMU_RANGE);
    }
    let mut pte = paddr_to_iopte(table_phys) | MALI_MMU_PTE_TYPE_TABLE;
    if !coherent {
        pte |= MALI_MMU_PTE_SW_SYNC;
    }
    Ok(pte)
}

pub fn decode_leaf_perms(pte: u64) -> MmuPerms {
    MmuPerms {
        write: pte & MALI_MMU_PTE_AP_RDONLY == 0,
        exec: pte & MALI_MMU_PTE_XN == 0,
        cache: ((pte & MALI_MMU_PTE_ATTRINDX_MASK) >> MALI_MMU_PTE_ATTRINDX_SHIFT)
            == MALI_MMU_MAIR_ATTR_IDX_CACHE as u64,
    }
}

// ---------------------------------------------------------------------------
// VA allocator.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaAllocator {
    limit: u64,
    used: Vec<(u64, u64)>,
    /// Lowest address the automatic allocator may hand out.
    base: u64,
}

impl VaAllocator {
    pub fn new(limit: u64) -> Self {
        Self { limit, used: Vec::new(), base: 0 }
    }

    pub fn with_base(limit: u64, base: u64) -> Self {
        Self { limit, used: Vec::new(), base }
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    fn validate(size: u64, align: u64) -> Result<()> {
        if size == 0
            || !size.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
            || align == 0
            || !align.is_power_of_two()
            || !align.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
        {
            return Err(ERR_MMU_ALIGN);
        }
        Ok(())
    }

    fn first_fit(start: u64, end: u64, size: u64, align: u64) -> Option<u64> {
        if start > end {
            return None;
        }
        let mask = align - 1;
        let cand = start.checked_add(mask)? & !mask;
        if cand <= end && size <= end - cand { Some(cand) } else { None }
    }

    pub fn alloc(&mut self, size: u64, align: u64) -> Result<u64> {
        Self::validate(size, align)?;
        if size > self.limit {
            return Err(ERR_MMU_RANGE);
        }
        let mut gap_start = self.base;
        let mut found = None;
        for &(start, end) in &self.used {
            if end <= gap_start {
                continue;
            }
            if let Some(cand) = Self::first_fit(gap_start, start, size, align) {
                found = Some(cand);
                break;
            }
            gap_start = end;
        }
        let start = match found {
            Some(v) => v,
            None => Self::first_fit(gap_start, self.limit, size, align).ok_or(ERR_MMU_RANGE)?,
        };
        self.insert_used(start, size);
        Ok(start)
    }

    pub fn reserve_fixed(&mut self, start: u64, size: u64) -> Result<()> {
        Self::validate(size, MALI_MMU_PAGE_SIZE_U64)?;
        if !start.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
            return Err(ERR_MMU_ALIGN);
        }
        let end = start.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        if end > self.limit {
            return Err(ERR_MMU_RANGE);
        }
        for &(s, e) in &self.used {
            if start < e && s < end {
                return Err(ERR_MMU_MAPPED);
            }
        }
        self.insert_used(start, size);
        Ok(())
    }

    fn insert_used(&mut self, start: u64, size: u64) {
        let end = start + size;
        let pos = self.used.iter().position(|&(s, _)| s > start).unwrap_or(self.used.len());
        self.used.insert(pos, (start, end));
    }

    pub fn free(&mut self, start: u64, size: u64) -> Result<()> {
        Self::validate(size, MALI_MMU_PAGE_SIZE_U64)?;
        if !start.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
            return Err(ERR_MMU_ALIGN);
        }
        let end = start.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        let Some(pos) = self.used.iter().position(|&(s, e)| s == start && e == end) else {
            return Err(ERR_MMU_RANGE);
        };
        self.used.remove(pos);
        Ok(())
    }

    pub fn is_reserved(&self, start: u64, size: u64) -> bool {
        let Some(end) = start.checked_add(size) else {
            return false;
        };
        self.used.iter().any(|&(s, e)| s == start && e == end)
    }

    pub fn free_bytes(&self) -> u64 {
        let used: u64 = self.used.iter().map(|&(s, e)| e - s).sum();
        self.limit.saturating_sub(used)
    }
}

// ---------------------------------------------------------------------------
// Page-table address space.
// ---------------------------------------------------------------------------

type TablePath = Vec<(u64, usize, u64)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmuTranslation {
    pub phys: u64,
    pub perms: MmuPerms,
    pub block: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaliVm {
    config: MmuConfig,
    root: u64,
    va: VaAllocator,
    mapped_bytes: u64,
}

impl MaliVm {
    pub fn new<P: MaliPageTables + ?Sized>(pt: &mut P, config: MmuConfig) -> Result<Self> {
        Self::new_with_base(pt, config, 0)
    }

    /// Create a VM whose automatic allocations start at `va_base`, matching
    /// Panthor's firmware VM auto-VA window inside the shared region.
    pub fn new_with_base<P: MaliPageTables + ?Sized>(
        pt: &mut P,
        config: MmuConfig,
        va_base: u64,
    ) -> Result<Self> {
        let root = pt.alloc_table()?;
        if !root.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
            || root >= (1u64 << 48)
            || paddr_to_iopte(root) != root
        {
            let _ = pt.free_table(root);
            return Err(ERR_MMU_ALIGN);
        }
        Ok(Self {
            config,
            root,
            va: VaAllocator::with_base(config.va_limit(), va_base),
            mapped_bytes: 0,
        })
    }

    pub fn config(&self) -> MmuConfig {
        self.config
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn mapped_bytes(&self) -> u64 {
        self.mapped_bytes
    }

    pub fn alloc_va(&mut self, size: u64, align: u64) -> Result<u64> {
        self.va.alloc(size, align)
    }

    pub fn free_va(&mut self, start: u64, size: u64) -> Result<()> {
        self.va.free(start, size)
    }

    pub fn reserve_va(&mut self, start: u64, size: u64) -> Result<()> {
        self.va.reserve_fixed(start, size)
    }

    fn level_shift(&self, level: usize) -> u32 {
        let levels = self.config.levels() as u32;
        MALI_MMU_PAGE_SHIFT + 9 * (levels - 1 - level as u32)
    }

    fn level_index(&self, va: u64, level: usize) -> usize {
        let shift = self.level_shift(level);
        let bits = if level == 0 { self.config.top_level_bits() } else { 9 };
        let mask = (1u64 << bits) - 1;
        ((va >> shift) & mask) as usize
    }

    fn validate_range(&self, va: u64, phys: u64, size: u64) -> Result<()> {
        if size == 0
            || !size.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
            || !va.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
            || !phys.is_multiple_of(MALI_MMU_PAGE_SIZE_U64)
        {
            return Err(ERR_MMU_ALIGN);
        }
        let va_end = va.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        if va_end > self.config.va_limit() {
            return Err(ERR_MMU_RANGE);
        }
        let pa_end = phys.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        if pa_end > self.config.pa_limit() || pa_end > (1u64 << 48) {
            return Err(ERR_MMU_RANGE);
        }
        Ok(())
    }

    fn lookup_leaf<P: MaliPageTables + ?Sized>(
        &self,
        pt: &P,
        va: u64,
        leaf_level: usize,
    ) -> Result<Option<u64>> {
        if va >= self.config.va_limit() {
            return Err(ERR_MMU_RANGE);
        }
        let mut table = self.root;
        for level in 0..=leaf_level {
            if table == 0 || !table.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
                return Err(ERR_MMU_PT);
            }
            let idx = self.level_index(va, level);
            if idx >= MALI_MMU_PT_ENTRIES {
                return Err(ERR_MMU_PT);
            }
            let pte = pt.read_pte(table, idx)?;
            if pte == 0 {
                return Ok(None);
            }
            if level == leaf_level {
                if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_BLOCK
                    || pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_PAGE
                {
                    return Ok(Some(pte));
                }
                return Err(ERR_MMU_PT);
            }
            if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_TABLE {
                table = pte_address(pte);
            } else if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_BLOCK {
                return Ok(Some(pte));
            } else {
                return Err(ERR_MMU_PT);
            }
        }
        Ok(None)
    }

    fn resolve_leaf<P: MaliPageTables + ?Sized>(
        &self,
        pt: &P,
        va: u64,
        leaf_level: usize,
    ) -> Result<(u64, usize, TablePath)> {
        let mut path = Vec::new();
        let mut table = self.root;
        for level in 0..leaf_level {
            let idx = self.level_index(va, level);
            let pte = pt.read_pte(table, idx)?;
            if pte == 0 {
                return Err(ERR_MMU_UNMAPPED);
            }
            if pte & MALI_MMU_PTE_TYPE_MASK != MALI_MMU_PTE_TYPE_TABLE {
                return Err(ERR_MMU_UNMAPPED);
            }
            let child = pte_address(pte);
            path.push((table, idx, child));
            table = child;
        }
        Ok((table, self.level_index(va, leaf_level), path))
    }

    fn walk_alloc_tables<P: MaliPageTables + ?Sized>(
        &self,
        pt: &mut P,
        va: u64,
        leaf_level: usize,
        created: &mut Vec<(u64, usize, u64)>,
    ) -> Result<(u64, usize)> {
        let mut table = self.root;
        for level in 0..leaf_level {
            let idx = self.level_index(va, level);
            let pte = pt.read_pte(table, idx)?;
            if pte == 0 {
                let new_table = pt.alloc_table()?;
                if !new_table.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
                    let _ = pt.free_table(new_table);
                    return Err(ERR_MMU_ALIGN);
                }
                let table_pte = encode_table_pte(new_table, self.config.coherent)?;
                if let Err(err) = pt.write_pte(table, idx, table_pte) {
                    let _ = pt.free_table(new_table);
                    return Err(err);
                }
                pt.sync_table(table, idx, 1);
                pt.fence(Ordering::Release);
                created.push((table, idx, new_table));
                table = new_table;
            } else if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_TABLE {
                table = pte_address(pte);
            } else if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_BLOCK {
                return Err(ERR_MMU_MAPPED);
            } else {
                return Err(ERR_MMU_PT);
            }
        }
        Ok((table, self.level_index(va, leaf_level)))
    }

    fn rollback_tables<P: MaliPageTables + ?Sized>(
        &self,
        pt: &mut P,
        created: &[(u64, usize, u64)],
    ) {
        for &(parent, idx, child) in created.iter().rev() {
            let _ = pt.write_pte(parent, idx, 0);
            pt.sync_table(parent, idx, 1);
            let _ = pt.free_table(child);
            pt.fence(Ordering::Release);
        }
    }

    fn map_at<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        va: u64,
        phys: u64,
        size: u64,
        perms: MmuPerms,
    ) -> Result<()> {
        let leaf_level = self.config.levels() - 1;
        let pages = (size >> MALI_MMU_PAGE_SHIFT) as usize;
        for page in 0..pages {
            let page_va = va + (page as u64) * MALI_MMU_PAGE_SIZE_U64;
            if self.lookup_leaf(pt, page_va, leaf_level)?.is_some() {
                return Err(ERR_MMU_MAPPED);
            }
        }
        let mut created = Vec::new();
        let mut written = Vec::new();
        for page in 0..pages {
            let page_va = va + (page as u64) * MALI_MMU_PAGE_SIZE_U64;
            let page_phys = phys + (page as u64) * MALI_MMU_PAGE_SIZE_U64;
            let pte = encode_leaf_pte(page_phys, perms, false)?;
            let res = (|| -> Result<()> {
                let (table, idx) = self.walk_alloc_tables(pt, page_va, leaf_level, &mut created)?;
                if pt.read_pte(table, idx)? != 0 {
                    return Err(ERR_MMU_MAPPED);
                }
                pt.write_pte(table, idx, pte)?;
                pt.sync_table(table, idx, 1);
                pt.fence(Ordering::Release);
                Ok(())
            })();
            if let Err(err) = res {
                for &wva in written.iter().rev() {
                    self.clear_leaf_without_prune(pt, wva, leaf_level);
                }
                self.rollback_tables(pt, &created);
                return Err(err);
            }
            written.push(page_va);
        }
        self.mapped_bytes += size;
        Ok(())
    }

    fn map_at_block<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        va: u64,
        phys: u64,
        perms: MmuPerms,
    ) -> Result<()> {
        let block_level = self.config.block_level().ok_or(ERR_MMU_RANGE)?;
        if self.lookup_leaf(pt, va, block_level)?.is_some() {
            return Err(ERR_MMU_MAPPED);
        }
        let pte = encode_leaf_pte(phys, perms, true)?;
        let mut created = Vec::new();
        let res = (|| -> Result<()> {
            let (table, idx) = self.walk_alloc_tables(pt, va, block_level, &mut created)?;
            if pt.read_pte(table, idx)? != 0 {
                return Err(ERR_MMU_MAPPED);
            }
            pt.write_pte(table, idx, pte)?;
            pt.sync_table(table, idx, 1);
            pt.fence(Ordering::Release);
            Ok(())
        })();
        if let Err(err) = res {
            self.rollback_tables(pt, &created);
            return Err(err);
        }
        self.mapped_bytes += MALI_MMU_BLOCK_2M_SIZE;
        Ok(())
    }

    pub fn map_auto<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        phys: u64,
        size: u64,
        perms: MmuPerms,
    ) -> Result<u64> {
        self.validate_range(0, phys, size)?;
        let va = self.va.alloc(size, MALI_MMU_PAGE_SIZE_U64)?;
        if let Err(err) = self.map_at(pt, va, phys, size, perms) {
            let _ = self.va.free(va, size);
            return Err(err);
        }
        Ok(va)
    }

    pub fn map_pages<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        va: u64,
        phys: u64,
        size: u64,
        perms: MmuPerms,
    ) -> Result<()> {
        self.validate_range(va, phys, size)?;
        let leaf_level = self.config.levels() - 1;
        if self.lookup_leaf(pt, va, leaf_level)?.is_some() {
            return Err(ERR_MMU_MAPPED);
        }
        self.va.reserve_fixed(va, size)?;
        if let Err(err) = self.map_at(pt, va, phys, size, perms) {
            let _ = self.va.free(va, size);
            return Err(err);
        }
        Ok(())
    }

    pub fn map_2m_block<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        phys: u64,
        perms: MmuPerms,
    ) -> Result<u64> {
        if !phys.is_multiple_of(MALI_MMU_BLOCK_2M_SIZE)
            || phys.checked_add(MALI_MMU_BLOCK_2M_SIZE).ok_or(ERR_MMU_RANGE)?
                > self.config.pa_limit()
        {
            return Err(ERR_MMU_ALIGN);
        }
        let va = self.va.alloc(MALI_MMU_BLOCK_2M_SIZE, MALI_MMU_BLOCK_2M_SIZE)?;
        if let Err(err) = self.map_at_block(pt, va, phys, perms) {
            let _ = self.va.free(va, MALI_MMU_BLOCK_2M_SIZE);
            return Err(err);
        }
        Ok(va)
    }

    fn clear_leaf_without_prune<P: MaliPageTables + ?Sized>(
        &self,
        pt: &mut P,
        va: u64,
        leaf_level: usize,
    ) {
        if let Ok((table, idx, _)) = self.resolve_leaf(pt, va, leaf_level) {
            let _ = pt.write_pte(table, idx, 0);
            pt.sync_table(table, idx, 1);
        }
    }

    fn table_is_empty<P: MaliPageTables + ?Sized>(&self, pt: &P, table: u64) -> Result<bool> {
        for idx in 0..MALI_MMU_PT_ENTRIES {
            if pt.read_pte(table, idx)? != 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn prune_tables<P: MaliPageTables + ?Sized>(
        &self,
        pt: &mut P,
        path: &[(u64, usize, u64)],
        leaf_table: u64,
        leaf_level: usize,
    ) {
        if leaf_level == 0 {
            return;
        }
        let mut child = leaf_table;
        let mut path_idx = path.len();
        while child != self.root && path_idx > 0 {
            let empty = self.table_is_empty(pt, child).unwrap_or(false);
            if !empty {
                break;
            }
            let (parent, slot, expected) = path[path_idx - 1];
            if expected != child {
                break;
            }
            let _ = pt.write_pte(parent, slot, 0);
            pt.sync_table(parent, slot, 1);
            let _ = pt.free_table(child);
            pt.fence(Ordering::Release);
            child = parent;
            path_idx -= 1;
        }
    }

    pub fn unmap<P: MaliPageTables + ?Sized>(
        &mut self,
        pt: &mut P,
        va: u64,
        size: u64,
    ) -> Result<()> {
        if size == 0 || !size.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) || !va.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
            return Err(ERR_MMU_ALIGN);
        }
        let va_end = va.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        if va_end > self.config.va_limit() {
            return Err(ERR_MMU_RANGE);
        }
        if !self.va.is_reserved(va, size) {
            return Err(ERR_MMU_RANGE);
        }
        let leaf_level = self.config.levels() - 1;
        // Detect a 2 MiB block mapping (which lives one level above the leaf).
        let block_level = self.config.block_level();
        let is_block_range = size == MALI_MMU_BLOCK_2M_SIZE
            && va.is_multiple_of(MALI_MMU_BLOCK_2M_SIZE)
            && block_level.is_some_and(|lvl| {
                matches!(self.lookup_leaf(pt, va, lvl), Ok(Some(pte)) if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_BLOCK)
            });
        if is_block_range {
            let lvl = block_level.expect("checked");
            let (table, idx, path) = self.resolve_leaf(pt, va, lvl)?;
            pt.write_pte(table, idx, 0)?;
            pt.sync_table(table, idx, 1);
            pt.fence(Ordering::Release);
            self.prune_tables(pt, &path, table, lvl);
            self.va.free(va, size)?;
            self.mapped_bytes -= size;
            return Ok(());
        }

        let pages = (size >> MALI_MMU_PAGE_SHIFT) as usize;
        for page in 0..pages {
            let page_va = va + (page as u64) * MALI_MMU_PAGE_SIZE_U64;
            let Some(pte) = self.lookup_leaf(pt, page_va, leaf_level)? else {
                return Err(ERR_MMU_RANGE);
            };
            if pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_BLOCK {
                return Err(ERR_MMU_RANGE);
            }
        }
        for page in 0..pages {
            let page_va = va + (page as u64) * MALI_MMU_PAGE_SIZE_U64;
            let (table, idx, path) = self.resolve_leaf(pt, page_va, leaf_level)?;
            pt.write_pte(table, idx, 0)?;
            pt.sync_table(table, idx, 1);
            pt.fence(Ordering::Release);
            self.prune_tables(pt, &path, table, leaf_level);
        }
        self.va.free(va, size)?;
        self.mapped_bytes -= size;
        Ok(())
    }

    pub fn translate<P: MaliPageTables + ?Sized>(
        &self,
        pt: &P,
        va: u64,
    ) -> Result<Option<MmuTranslation>> {
        if va >= self.config.va_limit() {
            return Err(ERR_MMU_RANGE);
        }
        let levels = self.config.levels();
        let mut table = self.root;
        for level in 0..levels {
            if table == 0 || !table.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
                return Err(ERR_MMU_PT);
            }
            let idx = self.level_index(va, level);
            if idx >= MALI_MMU_PT_ENTRIES {
                return Err(ERR_MMU_PT);
            }
            let pte = pt.read_pte(table, idx)?;
            if pte == 0 {
                return Ok(None);
            }
            let ty = pte & MALI_MMU_PTE_TYPE_MASK;
            if level == levels - 1 {
                if ty != MALI_MMU_PTE_TYPE_PAGE {
                    return Err(ERR_MMU_PT);
                }
                let phys = pte_address(pte) + (va & (MALI_MMU_PAGE_SIZE_U64 - 1));
                return Ok(Some(MmuTranslation {
                    phys,
                    perms: decode_leaf_perms(pte),
                    block: false,
                }));
            }
            if ty == MALI_MMU_PTE_TYPE_TABLE {
                table = pte_address(pte);
            } else if ty == MALI_MMU_PTE_TYPE_BLOCK {
                let Some(block_level) = self.config.block_level() else {
                    return Err(ERR_MMU_PT);
                };
                if level != block_level {
                    return Err(ERR_MMU_PT);
                }
                let block_offset = va & (MALI_MMU_BLOCK_2M_SIZE - 1);
                return Ok(Some(MmuTranslation {
                    phys: pte_address(pte) + block_offset,
                    perms: decode_leaf_perms(pte),
                    block: true,
                }));
            } else {
                return Err(ERR_MMU_PT);
            }
        }
        Ok(None)
    }

    fn free_tree<P: MaliPageTables + ?Sized>(
        pt: &mut P,
        table: u64,
        level: usize,
        leaf_level: usize,
    ) -> Result<()> {
        if level < leaf_level {
            let mut children = Vec::new();
            for idx in 0..MALI_MMU_PT_ENTRIES {
                let pte = pt.read_pte(table, idx)?;
                if pte != 0 && pte & MALI_MMU_PTE_TYPE_MASK == MALI_MMU_PTE_TYPE_TABLE {
                    children.push(pte_address(pte));
                }
            }
            for child in children {
                Self::free_tree(pt, child, level + 1, leaf_level)?;
            }
        }
        pt.free_table(table)
    }

    pub fn destroy<P: MaliPageTables + ?Sized>(&mut self, pt: &mut P) -> Result<()> {
        if self.root != 0 {
            let leaf_level = self.config.levels() - 1;
            Self::free_tree(pt, self.root, 0, leaf_level)?;
            self.root = 0;
        }
        self.va = VaAllocator::new(self.config.va_limit());
        self.mapped_bytes = 0;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// BO ownership/lifetime manager.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoHandle {
    pub ctx_id: u32,
    pub id: u64,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoInfo {
    pub handle: BoHandle,
    pub size: u64,
    pub align: u64,
    pub gpu_va: Option<u64>,
    pub refs: u32,
}

struct BoRecord {
    handle: BoHandle,
    size: u64,
    align: u64,
    base_phys: u64,
    alloc_pages: usize,
    phys: u64,
    gpu_va: Option<u64>,
    refs: u32,
}

struct ContextBoState {
    generation: u32,
    ids: Vec<u64>,
}

pub struct BoManager {
    next_id: u64,
    next_generation: u32,
    records: alloc::collections::BTreeMap<u64, BoRecord>,
    contexts: alloc::collections::BTreeMap<u32, ContextBoState>,
}

impl BoManager {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            next_generation: 1,
            records: alloc::collections::BTreeMap::new(),
            contexts: alloc::collections::BTreeMap::new(),
        }
    }

    pub fn live_bos(&self) -> usize {
        self.records.len()
    }

    pub fn context_bos(&self, ctx_id: u32) -> usize {
        self.contexts.get(&ctx_id).map_or(0, |c| c.ids.len())
    }

    fn ensure_context(&mut self, ctx_id: u32) -> Result<&mut ContextBoState> {
        if ctx_id == 0 {
            return Err(ERR_BO_CTX);
        }
        if !self.contexts.contains_key(&ctx_id) {
            let generation = self.next_generation;
            self.next_generation = self.next_generation.wrapping_add(1);
            self.contexts.insert(ctx_id, ContextBoState { generation, ids: Vec::new() });
        }
        Ok(self.contexts.get_mut(&ctx_id).expect("inserted"))
    }

    fn validate(&self, ctx_id: u32, handle: BoHandle) -> Result<&BoRecord> {
        if handle.ctx_id != ctx_id {
            return Err(ERR_BO_OWNER);
        }
        let rec = self.records.get(&handle.id).ok_or(ERR_BO_STALE)?;
        if rec.handle != handle {
            return Err(ERR_BO_STALE);
        }
        Ok(rec)
    }

    pub fn alloc<D: MaliDma + ?Sized>(
        &mut self,
        dma: &mut D,
        ctx_id: u32,
        size: u64,
        align: u64,
    ) -> Result<BoHandle> {
        if ctx_id == 0 {
            return Err(ERR_BO_CTX);
        }
        if size == 0 || !size.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) || size > MAX_BO_BYTES {
            return Err(ERR_BO_SIZE);
        }
        if align < MALI_MMU_PAGE_SIZE_U64
            || !align.is_power_of_two()
            || align > MAX_BO_ALIGN
        {
            return Err(ERR_BO_ALIGN);
        }
        if self.contexts.get(&ctx_id).is_some_and(|c| c.ids.len() >= MAX_BOS_PER_CONTEXT) {
            return Err(ERR_BO_LIMIT);
        }
        let pages = (size >> MALI_MMU_PAGE_SHIFT) as usize;
        let align_pages = (align >> MALI_MMU_PAGE_SHIFT) as usize;
        let total_pages = pages.checked_add(align_pages - 1).ok_or(ERR_BO_SIZE)?;
        let base_phys = dma.alloc_pages(total_pages)?;
        if !base_phys.is_multiple_of(MALI_MMU_PAGE_SIZE_U64) {
            let _ = dma.free_pages(base_phys, total_pages);
            return Err(ERR_BO_ALIGN);
        }
        let mask = align - 1;
        let aligned_phys = base_phys.checked_add(mask).ok_or(ERR_BO_SIZE)? & !mask;
        if aligned_phys.checked_add(size).ok_or(ERR_BO_SIZE)? > base_phys + (total_pages as u64) * 4096 {
            let _ = dma.free_pages(base_phys, total_pages);
            return Err(ERR_BO_ALIGN);
        }
        if let Err(err) = self.ensure_context(ctx_id) {
            let _ = dma.free_pages(base_phys, total_pages);
            return Err(err);
        }
        let generation = self.contexts.get(&ctx_id).expect("context").generation;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let handle = BoHandle { ctx_id, id, generation };
        self.contexts.get_mut(&ctx_id).expect("context").ids.push(id);
        self.records.insert(
            id,
            BoRecord {
                handle,
                size,
                align,
                base_phys,
                alloc_pages: total_pages,
                phys: aligned_phys,
                gpu_va: None,
                refs: 1,
            },
        );
        Ok(handle)
    }

    pub fn info(&self, ctx_id: u32, handle: BoHandle) -> Result<BoInfo> {
        let rec = self.validate(ctx_id, handle)?;
        Ok(BoInfo {
            handle: rec.handle,
            size: rec.size,
            align: rec.align,
            gpu_va: rec.gpu_va,
            refs: rec.refs,
        })
    }

    pub fn physical(&self, ctx_id: u32, handle: BoHandle) -> Result<u64> {
        Ok(self.validate(ctx_id, handle)?.phys)
    }

    pub fn retain(&mut self, ctx_id: u32, handle: BoHandle) -> Result<BoHandle> {
        self.validate(ctx_id, handle)?;
        let rec = self.records.get_mut(&handle.id).expect("validated");
        rec.refs = rec.refs.checked_add(1).ok_or(ERR_BO_LIMIT)?;
        Ok(handle)
    }

    pub fn map<P: MaliPageTables + ?Sized>(
        &mut self,
        vm: &mut MaliVm,
        pt: &mut P,
        ctx_id: u32,
        handle: BoHandle,
        perms: MmuPerms,
    ) -> Result<u64> {
        let rec = self.validate(ctx_id, handle)?;
        if rec.gpu_va.is_some() {
            return Err(ERR_BO_MAPPED);
        }
        let phys = rec.phys;
        let size = rec.size;
        let va = vm.map_auto(pt, phys, size, perms)?;
        let rec = self.records.get_mut(&handle.id).expect("validated");
        rec.gpu_va = Some(va);
        Ok(va)
    }

    pub fn unmap<P: MaliPageTables + ?Sized>(
        &mut self,
        vm: &mut MaliVm,
        pt: &mut P,
        ctx_id: u32,
        handle: BoHandle,
    ) -> Result<()> {
        let rec = self.validate(ctx_id, handle)?;
        let Some(va) = rec.gpu_va else {
            return Err(ERR_BO_UNMAPPED);
        };
        let size = rec.size;
        vm.unmap(pt, va, size)?;
        let rec = self.records.get_mut(&handle.id).expect("validated");
        rec.gpu_va = None;
        Ok(())
    }

    pub fn write<D: MaliDma + ?Sized>(
        &mut self,
        dma: &mut D,
        ctx_id: u32,
        handle: BoHandle,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        let rec = self.validate(ctx_id, handle)?;
        let len = data.len() as u64;
        if offset > rec.size || len > rec.size - offset {
            return Err(ERR_BO_SIZE);
        }
        let phys = rec.phys;
        dma.write(phys, offset as usize, data)?;
        dma.sync_for_device(phys + offset, data.len());
        Ok(())
    }

    pub fn read<D: MaliDma + ?Sized>(
        &mut self,
        dma: &mut D,
        ctx_id: u32,
        handle: BoHandle,
        offset: u64,
        out: &mut [u8],
    ) -> Result<()> {
        let rec = self.validate(ctx_id, handle)?;
        let len = out.len() as u64;
        if offset > rec.size || len > rec.size - offset {
            return Err(ERR_BO_SIZE);
        }
        let phys = rec.phys;
        dma.sync_for_cpu(phys + offset, out.len());
        dma.read(phys, offset as usize, out)?;
        Ok(())
    }

    pub fn release<D: MaliDma + MaliPageTables + ?Sized>(
        &mut self,
        vm: &mut MaliVm,
        dma: &mut D,
        ctx_id: u32,
        handle: BoHandle,
    ) -> Result<()> {
        let rec = self.validate(ctx_id, handle)?;
        if rec.refs > 1 {
            let rec = self.records.get_mut(&handle.id).expect("validated");
            rec.refs -= 1;
            return Ok(());
        }
        let gpu_va = rec.gpu_va;
        let size = rec.size;
        let base_phys = rec.base_phys;
        let alloc_pages = rec.alloc_pages;
        if let Some(va) = gpu_va
            && vm.root() != 0
        {
            vm.unmap(dma, va, size)?;
        }
        self.records.remove(&handle.id);
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.ids.retain(|&id| id != handle.id);
        }
        dma.free_pages(base_phys, alloc_pages)?;
        if self.contexts.get(&ctx_id).is_some_and(|c| c.ids.is_empty()) {
            self.contexts.remove(&ctx_id);
        }
        Ok(())
    }

    pub fn teardown_context<D: MaliDma + MaliPageTables + ?Sized>(
        &mut self,
        vm: &mut MaliVm,
        dma: &mut D,
        ctx_id: u32,
    ) -> Result<()> {
        let Some(ctx) = self.contexts.remove(&ctx_id) else {
            return Ok(());
        };
        for id in ctx.ids {
            let Some(rec) = self.records.remove(&id) else {
                continue;
            };
            if let Some(va) = rec.gpu_va
                && vm.root() != 0
            {
                let _ = vm.unmap(dma, va, rec.size);
            }
            dma.free_pages(rec.base_phys, rec.alloc_pages)?;
        }
        Ok(())
    }
}

impl Default for BoManager {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// GPU address-space slot management (AS regs + fault decode).
// ---------------------------------------------------------------------------

pub struct MaliMmu {
    config: MmuConfig,
    as_present: u32,
    alloc_mask: u32,
}

impl MaliMmu {
    pub fn new(config: MmuConfig, as_present: u32) -> Result<Self> {
        if as_present & 1 == 0 {
            return Err(ERR_GPU_NO_AS);
        }
        Ok(Self { config, as_present, alloc_mask: 1 })
    }

    pub fn config(&self) -> MmuConfig {
        self.config
    }

    pub fn alloc_as(&mut self) -> Result<u32> {
        let free = self.as_present & !self.alloc_mask;
        if free == 0 {
            return Err(ERR_GPU_NO_AS);
        }
        let id = free.trailing_zeros();
        self.alloc_mask |= 1 << id;
        Ok(id)
    }

    pub fn free_as(&mut self, as_id: u32) {
        if as_id != 0 && as_id < 32 {
            self.alloc_mask &= !(1 << as_id);
        }
    }

    pub fn free_as_count(&self) -> u32 {
        (self.as_present & !self.alloc_mask).count_ones()
    }

    fn as_reg(as_id: u32, reg: usize) -> usize {
        MMU_AS_CONTROL_BASE + (as_id as usize) * MMU_AS_STRIDE + reg
    }

    pub fn wait_as_ready<M: MaliMmio + ?Sized>(
        &self,
        mmio: &M,
        as_id: u32,
        polls: u32,
    ) -> Result<()> {
        for _ in 0..polls {
            if mmio.read32(Self::as_reg(as_id, AS_STATUS)) & AS_STATUS_AS_ACTIVE == 0 {
                return Ok(());
            }
        }
        Err(ERR_GPU_TIMEOUT)
    }

    /// Flush GPU caches and the AS TLB/page-table walker for `[start, start+size)`
    /// using Panthor's LOCK / cache flush / UNLOCK sequence.
    pub fn flush_region<M: MaliMmio + ?Sized>(
        &self,
        mmio: &M,
        as_id: u32,
        start: u64,
        size: u64,
    ) -> Result<()> {
        if as_id >= 32 || self.as_present & (1 << as_id) == 0 {
            return Err(ERR_GPU_NO_AS);
        }
        if size == 0 {
            return Ok(());
        }
        let end = start.checked_add(size).ok_or(ERR_MMU_RANGE)?;
        let xor = start ^ (end - 1);
        let fls = 64 - xor.leading_zeros();
        // AS_LOCK_REGION_MIN_SIZE = 8 pages = 32 KiB (ilog2 = 15).
        let width = core::cmp::max(fls, 15) - 1;
        let region_start = start & !((1u64 << (width + 1)) - 1);
        let lockaddr = region_start | u64::from(width);
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.write64(Self::as_reg(as_id, AS_LOCKADDR), lockaddr);
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.write32(Self::as_reg(as_id, AS_COMMAND), AS_COMMAND_LOCK);
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        gpu_flush_caches(mmio, DEFAULT_POLL_LIMIT)?;
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.write32(Self::as_reg(as_id, AS_COMMAND), AS_COMMAND_UNLOCK);
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        Ok(())
    }

    pub fn enable_as<M: MaliMmio + ?Sized>(
        &self,
        mmio: &M,
        as_id: u32,
        root: u64,
    ) -> Result<()> {
        mmio.debug_marker("mali mmu: enable enter\n");
        if as_id >= 32 || self.as_present & (1 << as_id) == 0 {
            return Err(ERR_GPU_NO_AS);
        }
        mmio.debug_marker("mali mmu: wait1\n");
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.debug_marker("mali mmu: w transtab\n");
        mmio.write64(Self::as_reg(as_id, AS_TRANSTAB), root);
        mmio.debug_marker("mali mmu: w memattr\n");
        mmio.write64(Self::as_reg(as_id, AS_MEMATTR), self.config.memattr());
        mmio.debug_marker("mali mmu: w transcfg\n");
        mmio.write64(Self::as_reg(as_id, AS_TRANSCFG), self.config.transcfg());
        mmio.debug_marker("mali mmu: w update\n");
        mmio.write32(Self::as_reg(as_id, AS_COMMAND), AS_COMMAND_UPDATE);
        mmio.debug_marker("mali mmu: wait2\n");
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.debug_marker("mali mmu: mask\n");
        let mask = mmio.read32(MMU_INT_MASK);
        mmio.write32(MMU_INT_MASK, mask | (1 << as_id));
        mmio.debug_marker("mali mmu: enabled\n");
        Ok(())
    }

    pub fn disable_as<M: MaliMmio + ?Sized>(&self, mmio: &M, as_id: u32) -> Result<()> {
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        mmio.write64(Self::as_reg(as_id, AS_TRANSTAB), 0);
        mmio.write64(Self::as_reg(as_id, AS_MEMATTR), 0);
        mmio.write64(Self::as_reg(as_id, AS_TRANSCFG), AS_TRANSCFG_ADRMODE_UNMAPPED);
        mmio.write32(Self::as_reg(as_id, AS_COMMAND), AS_COMMAND_UPDATE);
        self.wait_as_ready(mmio, as_id, DEFAULT_POLL_LIMIT)?;
        let mask = mmio.read32(MMU_INT_MASK);
        mmio.write32(MMU_INT_MASK, mask & !(1 << as_id));
        gpu_flush_caches(mmio, DEFAULT_POLL_LIMIT)?;
        Ok(())
    }

    pub fn read_as_fault<M: MaliMmio + ?Sized>(
        &self,
        mmio: &M,
        as_id: u32,
    ) -> Result<Option<MmuFault>> {
        let raw = mmio.read32(Self::as_reg(as_id, AS_FAULTSTATUS));
        if raw == 0 {
            return Ok(None);
        }
        let addr = mmio.read64(Self::as_reg(as_id, AS_FAULTADDRESS));
        Ok(decode_mmu_fault(as_id, raw, addr))
    }
}
