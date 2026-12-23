//! palloc — the portable, non-cryptographic page-frame pools (MEM-07,
//! D-14, D-17, D-21).
//!
//! Frame state includes three Roaring pools indexed by physical frame number:
//!
//! - `dirty` — a frame that is free but not yet zeroed,
//! - `clean` — a zeroed frame ready to hand out,
//! - `active` — a frame handed out and not yet freed.
//!
//! The evictable set is the exact set algebra
//! `Evictable = Dirty \ (Pinned ∪ Active)` (D-14, D-21): a pinned or active
//! frame can never be selected for reclaim.  Nested pins work through the
//! atomic count per frame. The first pin in a 256 MiB chunk allocates a
//! table outside `PAGE_ALLOC` and publishes it under that lock. Later pins,
//! unpins and `is_pinned` need no lock; the pager can check pins while
//! holding `PAGE_CACHE` (20).
//!
//! The High-Water Pager zeroes dirty frames in batches *outside* the
//! `PAGE_ALLOC` lock and holds about 15% of managed memory clean — up to
//! an absolute ceiling: on a large machine the targets are sizes, not
//! shares of RAM (15% of 100 GiB would be 15 GiB zeroed before the first
//! allocation).  Under pressure `alloc_clean` drops `PAGE_ALLOC`
//! completely before calling the arch evictor: the evictor acquires
//! `PAGE_CACHE` (Rank 20) and `PROC_TABLE` (Rank 50), shoots down TLBs,
//! and re-enters `PAGE_ALLOC` (Rank 70) to return reclaimed frames.
//! Holding Rank 70 across that call would invert the documented lock
//! order.
//!
//! Frame numbers index 256 MiB chunks: `chunk = pfn >> 16`,
//! `offset = pfn & 0xFFFF`, and the physical address is
//! `(((chunk as usize) << 16) | (offset as usize)) * 4096` — exactly
//! `pfn * 4096` with the chunk split made explicit so the 256 MiB boundary
//! is provably free of off-by-one or truncation (T-05-29).
//!
//! `palloc_max_frames=<N>` caps the managed frame count so a small-memory
//! `-smp 2` gate can drive the evictor deterministically while QEMU `-m`
//! stays large enough for the static `.bss` and initrd.
//!
//! NUMA (P4B, spec §9): `clean` and `dirty` are per memory domain while
//! `active`, `managed`, pins and 2 MiB blocks stay global and authoritative.
//! Everything remains under the one `PAGE_ALLOC` (Rank 70) lock, so no new
//! lock rank is needed.  Allocation is local-first with remote fallback,
//! freeing returns a frame to its home (origin) domain, and only complete
//! 2 MiB windows wholly inside one domain may promote to a block.  A system
//! with no topology keeps one domain 0 pool and the original order.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cmp::Ordering as Cmp;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};

use ds::roaring::RoaringBitmap;

use crate::mcslock::{IrqLockGuard, IrqSpinLock, LockNode, OnceStatic};
use crate::mem::{PhysAddr, PhysRange};
use crate::numa::{DEFAULT_DOMAIN, DomainHint, DomainId, DomainSpan, NumaTopology, PfnRange};
use crate::pagealloc::PageAllocError;
use crate::smp::{current_cpu_id, LockRank, MAX_CPUS};
use crate::superpage::{self, SuperpageResidency};

/// How deep the calling cpu is inside the page allocator's critical
/// sections, one count a cpu.  The kernel heap's growth reads it: the
/// heap may take this allocator's lock only with its own released (the
/// rank order: a Roaring container's upgrade takes the heap's lock with
/// PAGE_ALLOC held, so the reverse nesting would be a cycle), and from
/// inside that lock the growth would take it again.
static INSIDE: [AtomicUsize; MAX_CPUS] = [const { AtomicUsize::new(0) }; MAX_CPUS];

// How many times this thread has entered the critical section (tests).
#[cfg(test)]
thread_local! {
    static ENTERS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// Whether the calling cpu is inside the page allocator's critical
/// section (it holds PAGE_ALLOC).
pub fn held_on_this_cpu() -> bool {
    INSIDE[current_cpu_id()].load(Ordering::Relaxed) != 0
}

/// The page allocator's critical section: the pool state under
/// PAGE_ALLOC, with the calling cpu counted in [`INSIDE`] for as long
/// as the lock is held.  Fields and methods reach the state through
/// `Deref`/`DerefMut`.
struct Section<'a> {
    state: IrqLockGuard<'a, PoolState>,
    cpu: usize,
}

impl Deref for Section<'_> {
    type Target = PoolState;

    fn deref(&self) -> &PoolState {
        &self.state
    }
}

impl DerefMut for Section<'_> {
    fn deref_mut(&mut self) -> &mut PoolState {
        &mut self.state
    }
}

impl Drop for Section<'_> {
    fn drop(&mut self) {
        // Still under the lock: nothing can run between this and the
        // guard's own drop.
        INSIDE[self.cpu].fetch_sub(1, Ordering::Relaxed);
    }
}

/// Frames per 256 MiB chunk (`1 << 16`).
pub const FRAMES_PER_CHUNK: u32 = 1 << 16;
/// The frame size this allocator manages.
pub const FRAME_SIZE: usize = 4096;
/// 4 KiB frames in one 2 MiB block (`1 << BLOCK_SHIFT`).
pub const FRAMES_PER_BLOCK: usize = superpage::SUBPAGES;
/// Bit shift from frame number (`pfn`) to 2 MiB window number (`pfn >> 9`).
pub const BLOCK_SHIFT: u32 = 9;
/// Size of one 2 MiB block in bytes.
pub const BLOCK_SIZE: usize = FRAMES_PER_BLOCK * FRAME_SIZE;
/// Default informational block reserve (64 blocks = 128 MiB; MEM-24).
pub const DEFAULT_BLOCK_RESERVE: usize = 64;
/// Sub-block batch refilled from `dirty` when `clean` is empty while `dirty`
/// still has free 4 KiB frames (strictly `< FRAMES_PER_BLOCK`).
const SUB_BLOCK_REFILL_BATCH: usize = LOW_WATER_MIN;
/// Clean-frame target as a percentage of managed frames (D-14/D-17).
pub const CLEAN_TARGET_PCT: usize = 15;
/// The clean target's ceiling, in frames (64 MiB): the pool is a size,
/// not a share of the machine.
pub const CLEAN_TARGET_MAX: usize = 1 << 14;
/// Low-water floor, in frames (D-17, Claude's discretion).
pub const LOW_WATER_MIN: usize = 16;
/// The low-water mark's ceiling, in frames (16 MiB).
pub const LOW_WATER_MAX: usize = 1 << 12;
/// How many evictor round trips `alloc_clean` attempts before `OutOfSpace`.
pub const MAX_EVICT_ATTEMPTS: usize = 4;
/// Frames requested from the arch evictor per reclaim attempt.
///
/// One frame per attempt is not enough: the reclaimed frame returns to the
/// shared `dirty` pool, and a concurrent allocator on the other CPU can take
/// it before this caller's retry reaches `refill_clean_batch`, so a caller
/// can lose every attempt to a peer and report `OutOfSpace` while the pool
/// is still reclaimable (the small-pool pressure gate's live failure).  A
/// batch leaves the caller its own margin: peers can steal a few frames, not
/// the whole reclaim.
pub const EVICT_BATCH_FRAMES: usize = 16;

/// Physical address of frame `pfn`: the exact 256 MiB chunk/offset formula.
pub fn pfn_to_phys(pfn: u32) -> PhysAddr {
    let chunk = pfn >> 16;
    let offset = pfn & 0xFFFF;
    PhysAddr::new(((((chunk as usize) << 16) | (offset as usize)) * FRAME_SIZE) as u64)
}

/// Frame number of a page-aligned physical address.
///
/// Returns [`PageAllocError::MisalignedAddr`] for a non-page-aligned
/// address and [`PageAllocError::OutOfBounds`] for an address whose frame
/// number does not fit `u32`.
pub fn phys_to_pfn(pa: PhysAddr) -> Result<u32, PageAllocError> {
    if pa.addr() % FRAME_SIZE as u64 != 0 {
        return Err(PageAllocError::MisalignedAddr);
    }
    u32::try_from(pa.addr() / FRAME_SIZE as u64).map_err(|_| PageAllocError::OutOfBounds)
}

/// Parse the `palloc_high_first=1` token: the pools hand out the
/// machine's HIGHEST frames first (the lowest, as always, without it).
/// A verification leg's knob (.planning/SCALE-AUDIT.md, M12): on an 8
/// GiB guest every frame the kernel hands out lies above 4 GiB — page
/// tables, user pages, the NIC's DMA rings — so a driver that addressed
/// 32 bits, or a kernel path that could not reach such a frame, fails
/// there instead of on a large machine.
///
/// A kernel knob is always `key=value`, never a bare word: the boot
/// line's pairs parser takes a word without `=` as a continuation of
/// the pair before it, and a first word without one is a boot panic
/// (mb2.rs).  Any value but `1` is off.
pub fn high_first_bootarg(cmdline: &str) -> bool {
    cmdline.split_whitespace().find_map(|token| token.strip_prefix("palloc_high_first=")) == Some("1")
}

/// Parse an exact whitespace-delimited `palloc_max_frames=<N>` token.
///
/// `N` must be greater than zero; an absent, malformed, or zero value is
/// `None`.
pub fn parse_max_frames_bootarg(cmdline: &str) -> Option<usize> {
    cmdline
        .split_whitespace()
        .find_map(|token| token.strip_prefix("palloc_max_frames="))
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|frames| *frames > 0)
}

/// Parse an exact whitespace-delimited `block_reserve=<N>` token (MEM-24).
///
/// `0` is valid; an absent or malformed token returns `None`.
pub fn parse_block_reserve_bootarg(cmdline: &str) -> Option<usize> {
    cmdline
        .split_whitespace()
        .find_map(|token| token.strip_prefix("block_reserve="))
        .and_then(|value| value.parse::<usize>().ok())
}

/// Lock-free evictor counters served by `#c/swap` (D-17).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvictorStats {
    pub dropped_text: u64,
    pub dropped_data: u64,
    pub pinned_skipped: u64,
    /// Calls into the arch evictor (one per reclaim attempt).
    pub evict_calls: u64,
    /// Victims whose frame was returned to `PAGE_ALLOC`.
    pub reclaimed: u64,
    /// Victims whose frame could not be returned to `PAGE_ALLOC`.
    pub free_failures: u64,
}

/// Lock-free `palloc.hash` accounting served by `#c/swap` beside the
/// evictor counters (MEM-16 diagnostics): the page cache records every
/// insert, lookup and eviction here so a live run can distinguish an empty
/// cache from a non-droppable one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Keys currently resident in `palloc.hash`.
    pub entries: u64,
    /// Entries currently on the droppable FIFO.
    pub droppable: u64,
    /// Successful inserts.
    pub inserts: u64,
    /// Inserts the TPHT rejected (full / duplicate key).
    pub insert_failures: u64,
    /// Successful lookups.
    pub hits: u64,
    /// Failed lookups.
    pub misses: u64,
}

/// Lock-free 2 MiB block-class counters served by `#c/swap` (MEM-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockStats {
    pub free: u64,
    pub reserve: u64,
    pub promotions: u64,
    pub demotions: u64,
    pub block_out: u64,
    pub block_in: u64,
    pub no_block: u64,
}

static EVICT_DROPPED_TEXT: AtomicU64 = AtomicU64::new(0);
static EVICT_DROPPED_DATA: AtomicU64 = AtomicU64::new(0);
static EVICT_PINNED_SKIPPED: AtomicU64 = AtomicU64::new(0);
static EVICT_CALLS: AtomicU64 = AtomicU64::new(0);
static EVICT_RECLAIMED: AtomicU64 = AtomicU64::new(0);
static EVICT_FREE_FAILURES: AtomicU64 = AtomicU64::new(0);
static CACHE_ENTRIES: AtomicU64 = AtomicU64::new(0);
static CACHE_DROPPABLE: AtomicU64 = AtomicU64::new(0);
static CACHE_INSERTS: AtomicU64 = AtomicU64::new(0);
static CACHE_INSERT_FAILURES: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static BLOCK_PROMOTIONS: AtomicU64 = AtomicU64::new(0);
static BLOCK_DEMOTIONS: AtomicU64 = AtomicU64::new(0);
static BLOCK_OUT: AtomicU64 = AtomicU64::new(0);
static BLOCK_IN: AtomicU64 = AtomicU64::new(0);
static BLOCK_NO_BLOCK: AtomicU64 = AtomicU64::new(0);

/// Count one dropped re-readable text page.
pub fn record_evict_text() {
    EVICT_DROPPED_TEXT.fetch_add(1, Ordering::Relaxed);
}

/// Count one dropped untouched initialised-data page.
pub fn record_evict_data() {
    EVICT_DROPPED_DATA.fetch_add(1, Ordering::Relaxed);
}

/// Count one eviction pass that skipped a pinned frame.
pub fn record_pinned_skipped() {
    EVICT_PINNED_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

/// Count one call into the arch evictor (one reclaim attempt).
pub fn record_evict_call() {
    EVICT_CALLS.fetch_add(1, Ordering::Relaxed);
}

/// Count one victim whose frame was actually returned to `PAGE_ALLOC`.
pub fn record_evict_reclaimed() {
    EVICT_RECLAIMED.fetch_add(1, Ordering::Relaxed);
}

/// Count one victim whose frame could not be returned to `PAGE_ALLOC`.
pub fn record_evict_free_failure() {
    EVICT_FREE_FAILURES.fetch_add(1, Ordering::Relaxed);
}

/// A lock-free snapshot of the evictor counters.
pub fn evictor_stats() -> EvictorStats {
    EvictorStats {
        dropped_text: EVICT_DROPPED_TEXT.load(Ordering::Relaxed),
        dropped_data: EVICT_DROPPED_DATA.load(Ordering::Relaxed),
        pinned_skipped: EVICT_PINNED_SKIPPED.load(Ordering::Relaxed),
        evict_calls: EVICT_CALLS.load(Ordering::Relaxed),
        reclaimed: EVICT_RECLAIMED.load(Ordering::Relaxed),
        free_failures: EVICT_FREE_FAILURES.load(Ordering::Relaxed),
    }
}

/// Count one successful `palloc.hash` insert (and one resident key).
pub fn record_cache_insert() {
    CACHE_ENTRIES.fetch_add(1, Ordering::Relaxed);
    CACHE_INSERTS.fetch_add(1, Ordering::Relaxed);
}

/// Count one rejected `palloc.hash` insert.
pub fn record_cache_insert_failure() {
    CACHE_INSERT_FAILURES.fetch_add(1, Ordering::Relaxed);
}

/// Count one key removed from `palloc.hash` (eviction).
pub fn record_cache_remove() {
    let _ = CACHE_ENTRIES.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        Some(n.saturating_sub(1))
    });
}

/// Publish the droppable FIFO's current length.
pub fn record_cache_droppable(len: usize) {
    CACHE_DROPPABLE.store(len as u64, Ordering::Relaxed);
}

/// Count one successful `palloc.hash` lookup.
pub fn record_cache_hit() {
    CACHE_HITS.fetch_add(1, Ordering::Relaxed);
}

/// Count one failed `palloc.hash` lookup.
pub fn record_cache_miss() {
    CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
}

/// A lock-free snapshot of the `palloc.hash` accounting.
pub fn cache_stats() -> CacheStats {
    CacheStats {
        entries: CACHE_ENTRIES.load(Ordering::Relaxed),
        droppable: CACHE_DROPPABLE.load(Ordering::Relaxed),
        inserts: CACHE_INSERTS.load(Ordering::Relaxed),
        insert_failures: CACHE_INSERT_FAILURES.load(Ordering::Relaxed),
        hits: CACHE_HITS.load(Ordering::Relaxed),
        misses: CACHE_MISSES.load(Ordering::Relaxed),
    }
}

/// Count one 2 MiB window promotion.
pub fn record_block_promotion() {
    BLOCK_PROMOTIONS.fetch_add(1, Ordering::Relaxed);
}

/// Count one 2 MiB window in-place demotion.
pub fn record_block_demotion() {
    BLOCK_DEMOTIONS.fetch_add(1, Ordering::Relaxed);
}

/// Count one whole 2 MiB block paged out to swap.
pub fn record_block_out() {
    BLOCK_OUT.fetch_add(1, Ordering::Relaxed);
}

/// Count one whole 2 MiB block paged back in from swap.
pub fn record_block_in() {
    BLOCK_IN.fetch_add(1, Ordering::Relaxed);
}

/// Count one 2 MiB block allocation miss (fallback or exhaustion).
pub fn record_no_block() {
    BLOCK_NO_BLOCK.fetch_add(1, Ordering::Relaxed);
}

/// A lock-free snapshot of the monotonic 2 MiB block-class event counters.
pub fn block_event_stats() -> BlockStats {
    BlockStats {
        free: 0,
        reserve: 0,
        promotions: BLOCK_PROMOTIONS.load(Ordering::Relaxed),
        demotions: BLOCK_DEMOTIONS.load(Ordering::Relaxed),
        block_out: BLOCK_OUT.load(Ordering::Relaxed),
        block_in: BLOCK_IN.load(Ordering::Relaxed),
        no_block: BLOCK_NO_BLOCK.load(Ordering::Relaxed),
    }
}

/// Reset the counters (host tests only).
#[cfg(test)]
pub(crate) fn reset_evictor_stats() {
    EVICT_DROPPED_TEXT.store(0, Ordering::Relaxed);
    EVICT_DROPPED_DATA.store(0, Ordering::Relaxed);
    EVICT_PINNED_SKIPPED.store(0, Ordering::Relaxed);
    EVICT_CALLS.store(0, Ordering::Relaxed);
    EVICT_RECLAIMED.store(0, Ordering::Relaxed);
    EVICT_FREE_FAILURES.store(0, Ordering::Relaxed);
    CACHE_ENTRIES.store(0, Ordering::Relaxed);
    CACHE_DROPPABLE.store(0, Ordering::Relaxed);
    CACHE_INSERTS.store(0, Ordering::Relaxed);
    CACHE_INSERT_FAILURES.store(0, Ordering::Relaxed);
    CACHE_HITS.store(0, Ordering::Relaxed);
    CACHE_MISSES.store(0, Ordering::Relaxed);
    BLOCK_PROMOTIONS.store(0, Ordering::Relaxed);
    BLOCK_DEMOTIONS.store(0, Ordering::Relaxed);
    BLOCK_OUT.store(0, Ordering::Relaxed);
    BLOCK_IN.store(0, Ordering::Relaxed);
    BLOCK_NO_BLOCK.store(0, Ordering::Relaxed);
}

/// Serialise host tests that assert on the process-wide counters.
#[cfg(test)]
pub(crate) fn stats_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static STATS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    STATS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One domain's clean/dirty 4 KiB frame pools.  `active` and managed
/// accounting stay global in [`PoolState`].
struct DomainPool {
    id: DomainId,
    clean: RoaringBitmap,
    dirty: RoaringBitmap,
}

/// The mutable pool state, always taken under `PAGE_ALLOC` (Rank 70).
struct PoolState {
    /// Per-domain clean/dirty pools in topology order.
    domains: Vec<DomainPool>,
    /// Topology for CPU-to-domain hints and preference ordering.
    topology: NumaTopology,
    /// Effective disjoint PFN spans (clipped to the managed extent with
    /// uncovered gaps assigned to domain 0), sorted by start.
    spans: Vec<DomainSpan>,
    active: RoaringBitmap,
    /// Every frame the allocator manages — the bound each frame number
    /// is checked against; empty before `init_ranges`.
    managed: RoaringBitmap,
    total_managed: usize,
    low_water: usize,
    target_clean: usize,
    /// The hand-out order: the highest managed frame first when set (the
    /// `palloc_high_first` boot token), the lowest otherwise.  Set once
    /// at boot, before the first frame moves.
    high_first: bool,
    /// Aligned 2 MiB window indices `w = pfn >> 9` whose 512 frames are all in
    /// `managed` and all belong to one memory domain.
    complete_windows: RoaringBitmap,
    /// Free 2 MiB blocks (frames in no 4 KiB pool; `residency[w].is_empty()`).
    blocks_free: RoaringBitmap,
    /// Subset of `blocks_free` whose contents are unzeroed (returned by
    /// `free_block`) and need zeroing before hand-out.
    blocks_dirty: RoaringBitmap,
    /// Currently allocated 2 MiB blocks (`residency[w].is_full()`; frames not
    /// in 4 KiB `active` unless demoted via `demote_block`).
    blocks_active: RoaringBitmap,
    /// Lowest window index covered by `residency`.
    window_base: u32,
    /// One 64-byte `SuperpageResidency` per 2 MiB window in `window_base..`.
    residency: Vec<SuperpageResidency>,
    /// Informational block reserve (`block_reserve=<n>`, default 64 blocks).
    block_reserve: usize,
}

impl PoolState {
    fn empty() -> Self {
        Self {
            domains: Vec::new(),
            topology: NumaTopology::default(),
            spans: Vec::new(),
            active: RoaringBitmap::new(),
            managed: RoaringBitmap::new(),
            total_managed: 0,
            low_water: LOW_WATER_MIN,
            target_clean: 0,
            high_first: false,
            complete_windows: RoaringBitmap::new(),
            blocks_free: RoaringBitmap::new(),
            blocks_dirty: RoaringBitmap::new(),
            blocks_active: RoaringBitmap::new(),
            window_base: 0,
            residency: Vec::new(),
            block_reserve: DEFAULT_BLOCK_RESERVE,
        }
    }

    fn pool_index(&self, domain: DomainId) -> Option<usize> {
        self.domains.iter().position(|pool| pool.id == domain)
    }

    /// The domain owning `pfn` by the effective spans, or domain 0.
    fn domain_of_pfn(&self, pfn: u32) -> DomainId {
        let at = self.spans.partition_point(|span| span.range.start <= pfn);
        if let Some(span) = at.checked_sub(1).and_then(|idx| self.spans.get(idx))
            && span.range.contains(pfn)
        {
            return span.domain;
        }
        DEFAULT_DOMAIN
    }

    fn clean_len(&self) -> u64 {
        self.domains.iter().map(|pool| pool.clean.len()).sum()
    }

    fn dirty_len(&self) -> u64 {
        self.domains.iter().map(|pool| pool.dirty.len()).sum()
    }

    fn dirty_union(&self) -> RoaringBitmap {
        let mut out = RoaringBitmap::new();
        for pool in &self.domains {
            if !pool.dirty.is_empty() {
                out = out.union(&pool.dirty);
            }
        }
        out
    }

    /// Pool indices in local-first preference order.
    fn preference_indices(&self, local: DomainId) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::with_capacity(self.domains.len());
        for id in self.topology.preference_order(local) {
            if let Some(idx) = self.pool_index(id)
                && !out.contains(&idx)
            {
                out.push(idx);
            }
        }
        for idx in 0..self.domains.len() {
            if self.domains[idx].id == DEFAULT_DOMAIN && !out.contains(&idx) {
                out.push(idx);
            }
        }
        if out.is_empty() {
            out.extend(0..self.domains.len());
        }
        out
    }

    fn residency_for(&self, w: u32) -> Option<&SuperpageResidency> {
        let idx = w.checked_sub(self.window_base)? as usize;
        self.residency.get(idx)
    }

    fn set_residency(&self, pfn: u32) {
        if let Some(line) = self.residency_for(pfn >> BLOCK_SHIFT) {
            line.set_bit((pfn & (FRAMES_PER_BLOCK as u32 - 1)) as usize);
        }
    }

    fn clear_residency(&self, pfn: u32) {
        if let Some(line) = self.residency_for(pfn >> BLOCK_SHIFT) {
            line.clear_bit((pfn & (FRAMES_PER_BLOCK as u32 - 1)) as usize);
        }
    }

    fn clean_blocks_count(&self) -> usize {
        self.blocks_free.len().saturating_sub(self.blocks_dirty.len()) as usize
    }

    fn clean_equiv_frames(&self) -> usize {
        self.clean_len() as usize + self.clean_blocks_count() * FRAMES_PER_BLOCK
    }

    /// `pinned`: how many frames hold a pin, as [`PinCounts::total`]
    /// reads it (the counts are not under this lock).
    fn free_equiv_frames(&self, pinned: usize) -> usize {
        self.clean_len() as usize
            + self.dirty_len().saturating_sub(pinned as u64) as usize
            + (self.blocks_free.len() as usize) * FRAMES_PER_BLOCK
    }

    /// Graduate window `w` into `blocks_free` if it is complete, belongs to
    /// one domain, has empty residency, and all 512 frames are in that
    /// domain's clean pool with none pinned.
    fn try_form_block(&mut self, pins: &PinCounts, w: u32) -> bool {
        if !self.complete_windows.contains(w)
            || self.blocks_free.contains(w)
            || self.blocks_active.contains(w)
        {
            return false;
        }
        let base = w << BLOCK_SHIFT;
        let end = base + FRAMES_PER_BLOCK as u32;
        let Some(pool_idx) = self.pool_index(self.domain_of_pfn(base)) else {
            return false;
        };
        if self.domains[pool_idx].clean.len() < FRAMES_PER_BLOCK as u64 {
            return false;
        }
        let Some(line) = self.residency_for(w) else {
            return false;
        };
        if !line.is_empty() {
            return false;
        }
        if !self.domains[pool_idx].clean.contains(base)
            || !self.domains[pool_idx].clean.contains(end - 1)
            || pins.holds(base)
            || pins.holds(end - 1)
        {
            return false;
        }
        for pfn in base + 1..end - 1 {
            if !self.domains[pool_idx].clean.contains(pfn) || pins.holds(pfn) {
                return false;
            }
        }
        let mut window_run = RoaringBitmap::new();
        window_run.insert_run(base..end);
        self.domains[pool_idx].clean.andnot(&window_run);
        self.blocks_free.insert(w);
        true
    }
}

/// The High-Water Pager's clean target for `total` managed frames
/// (D-14/D-17): about [`CLEAN_TARGET_PCT`] percent, never more than
/// [`CLEAN_TARGET_MAX`] frames.
fn clean_target(total: usize) -> usize {
    (total * CLEAN_TARGET_PCT / 100).min(CLEAN_TARGET_MAX)
}

/// The low-water mark for `total` managed frames (D-17): about 5 percent,
/// between [`LOW_WATER_MIN`] and [`LOW_WATER_MAX`] frames.
fn low_water(total: usize) -> usize {
    (total * 5 / 100).clamp(LOW_WATER_MIN, LOW_WATER_MAX)
}

/// The chunk a pin table covers, as the pool bitmaps' chunks are: 256 MiB,
/// named by a frame number's high bits (`pfn >> 16`).
const PIN_CHUNK_SHIFT: u32 = 16;
const PIN_CHUNK_FRAMES: usize = 1 << PIN_CHUNK_SHIFT;

/// Per-frame pin counts for syscall buffers and pager scans.
///
/// The counts are atomics: a pin is one `fetch_update`, an unpin another,
/// `is_pinned` a load.  They live in a table of 65,536 `AtomicU16` per
/// 256 MiB chunk of the managed span, made when the chunk's first frame
/// is pinned and never freed.  A machine pays 128 KiB for each chunk that
/// has ever held a pinned frame, plus one pointer per chunk in the index.
///
/// `init_ranges` publishes the chunk index and managed ranges through
/// [`OnceStatic`]. Individual count tables are published on demand.
/// A count is `u16`: a 65,536th holder of one frame is refused by name.
struct PinCounts {
    /// One cell per chunk of the span.
    index: OnceStatic<PinIndex>,
    /// The managed frames as stretches: the lock-free paths' bound.
    managed: OnceStatic<ManagedStretches>,
    /// Number of frames with at least one pin.
    total: AtomicUsize,
}

struct PinIndex {
    /// The chunk of the span's first frame; a frame's cell is
    /// `(pfn >> PIN_CHUNK_SHIFT) - first_chunk`.
    first_chunk: u32,
    chunks: Box<[OnceStatic<PinChunk>]>,
}

struct PinChunk {
    counts: Box<[AtomicU16]>,
}

/// A chunk's table before its first pin: every count zero.
fn zero_chunk() -> Box<[AtomicU16]> {
    core::iter::repeat_with(|| AtomicU16::new(0)).take(PIN_CHUNK_FRAMES).collect::<Vec<_>>().into_boxed_slice()
}

struct ManagedStretches {
    /// Ascending, disjoint, half-open `[first, end)` frame ranges.
    stretches: Box<[(u32, u32)]>,
}

impl PinCounts {
    const fn new() -> Self {
        Self {
            index: OnceStatic::new(),
            managed: OnceStatic::new(),
            total: AtomicUsize::new(0),
        }
    }

    /// Whether `pfn` is a managed frame, by the published stretches.
    fn manages(&self, pfn: u32) -> bool {
        self.managed.get().is_some_and(|map| {
            map.stretches.binary_search_by(|&(first, end)| {
                if pfn < first {
                    Cmp::Greater
                } else if pfn >= end {
                    Cmp::Less
                } else {
                    Cmp::Equal
                }
            }).is_ok()
        })
    }

    /// The published table of `pfn`'s chunk, if the chunk has one.
    fn table(&self, pfn: u32) -> Option<&'static PinChunk> {
        let index = self.index.get()?;
        let chunk = (pfn >> PIN_CHUNK_SHIFT).checked_sub(index.first_chunk)?;
        index.chunks.get(chunk as usize)?.get()
    }

    fn count(table: &'static PinChunk, pfn: u32) -> &'static AtomicU16 {
        &table.counts[(pfn & (PIN_CHUNK_FRAMES as u32 - 1)) as usize]
    }

    /// Whether `pfn` holds a pin: a load, at any rank.  `SeqCst`, as the
    /// count up is: a taker of a leaf reads the counts past a barrier from
    /// its mark, and a pin reads its leaf back past its count (x86_64's
    /// `PTE_RETIRING` has the protocol), and the argument that one of the
    /// two reads always sees the other's write stands on these and the
    /// leaf's two having one total order.
    fn holds(&self, pfn: u32) -> bool {
        self.table(pfn).is_some_and(|table| Self::count(table, pfn).load(Ordering::SeqCst) != 0)
    }

    /// How many frames hold a pin.
    fn total(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }

    /// One more holder of `pfn`.  The 0 -> 1 count makes the frame a
    /// pinned one; the limit leaves it as it is.  `SeqCst` for [`Self::holds`]'s
    /// reason.
    fn count_up(&self, table: &'static PinChunk, pfn: u32) -> Result<(), PageAllocError> {
        match Self::count(table, pfn)
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
        {
            Ok(0) => {
                self.total.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(_) => Err(PageAllocError::OutOfSpace),
        }
    }

    /// One holder fewer of `pfn`; the 1 -> 0 count makes the frame
    /// unpinned.  A frame that holds none is `NotAllocated`.
    fn count_down(&self, table: &'static PinChunk, pfn: u32) -> Result<(), PageAllocError> {
        match Self::count(table, pfn)
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        {
            Ok(1) => {
                self.total.fetch_sub(1, Ordering::Relaxed);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(_) => Err(PageAllocError::NotAllocated),
        }
    }

    /// The frames that hold a pin, as a bitmap: for the lock-held readers
    /// that do set algebra with the pools (tests and diagnostics; a run
    /// for the heap when it met a pinned frame).  It walks every table
    /// ever made, so no hot path calls it.
    fn frames(&self) -> RoaringBitmap {
        let mut out = RoaringBitmap::new();
        let Some(index) = self.index.get() else { return out };
        for (at, cell) in index.chunks.iter().enumerate() {
            let Some(table) = cell.get() else { continue };
            let base = (index.first_chunk + at as u32) << PIN_CHUNK_SHIFT;
            for (off, count) in table.counts.iter().enumerate() {
                if count.load(Ordering::Acquire) != 0 {
                    out.insert(base + off as u32);
                }
            }
        }
        out
    }

    /// `init_ranges`'s publication, under `PAGE_ALLOC`: the new managed
    /// stretches; an index for the new span, a new one when the old is
    /// outgrown (its tables stay where they are, unreachable); and every
    /// table of a span that fits emptied — a re-seed drops every pin.
    fn reseed(&self, first_chunk: u32, chunks: usize, stretches: Box<[(u32, u32)]>) {
        self.managed.republish(Box::leak(Box::new(ManagedStretches { stretches })));
        let fits = self.index.get().is_some_and(|index| {
            first_chunk >= index.first_chunk
                && first_chunk + chunks as u32 <= index.first_chunk + index.chunks.len() as u32
        });
        if fits {
            let index = self.index.get().unwrap();
            for cell in index.chunks.iter() {
                if let Some(table) = cell.get() {
                    table.counts.iter().for_each(|count| count.store(0, Ordering::Release));
                }
            }
        } else {
            let index = PinIndex {
                first_chunk,
                chunks: core::iter::repeat_with(OnceStatic::new).take(chunks).collect::<Vec<_>>().into_boxed_slice(),
            };
            self.index.republish(Box::leak(Box::new(index)));
        }
        self.total.store(0, Ordering::Relaxed);
    }
}

/// The portable frame allocator.
pub struct PageAlloc {
    state: IrqSpinLock<PoolState>,
    /// The pin counts, outside the lock (see [`PinCounts`]).
    pins: PinCounts,
}

impl Default for PageAlloc {
    fn default() -> Self {
        Self::new()
    }
}

impl PageAlloc {
    /// An allocator with empty pools; call [`Self::init_ranges`] before use.
    pub fn new() -> Self {
        Self {
            state: IrqSpinLock::new("page_alloc", LockRank::PageAlloc, PoolState::empty()),
            pins: PinCounts::new(),
        }
    }

    /// Enter the critical section: PAGE_ALLOC taken, the calling cpu
    /// counted.  The count is taken after the lock and dropped before
    /// it, so nothing runs in between either way.
    fn enter<'a>(&'a self, node: &'a LockNode) -> Section<'a> {
        let state = self.state.lock(node);
        let cpu = current_cpu_id();
        INSIDE[cpu].fetch_add(1, Ordering::Relaxed);
        #[cfg(test)]
        ENTERS.with(|enters| enters.set(enters.get() + 1));
        Section { state, cpu }
    }

    /// Whether the calling cpu counts as inside the critical section
    /// (tests: the count is what the heap's growth reads).
    #[cfg(test)]
    fn probe_inside(&self) -> bool {
        let node = LockNode::new();
        let _section = self.enter(&node);
        held_on_this_cpu()
    }

    /// Run `f` and report how many times this thread entered the
    /// critical section meanwhile (tests: a pin must not).
    #[cfg(test)]
    fn enters<R>(&self, f: impl FnOnce() -> R) -> (R, usize) {
        let before = ENTERS.with(|enters| enters.get());
        let out = f();
        let seen = ENTERS.with(|enters| enters.get()) - before;
        (out, seen)
    }

    /// Take `frames` consecutive managed frames for one owner (the kernel
    /// heap's next extent).  They come from one domain's dirty pool, never
    /// from the clean one: those are the ready zeroed frames every allocation
    /// draws on.  Local domain first, then remote fallback.  If no dirty run
    /// fits and `frames <= FRAMES_PER_BLOCK`, one domain-local free block is
    /// carved so heap growth never stalls while blocks are free.  The frames
    /// are marked active; the caller zeroes them.  `None` when no such run is
    /// free.
    pub fn take_run(&self, frames: usize) -> Option<PhysAddr> {
        if frames == 0 {
            return None;
        }
        let local = self.local_domain();
        let node = LockNode::new();
        let mut state = self.enter(&node);
        let order = state.preference_indices(local);
        for idx in &order {
            let first = {
                let pool = &state.domains[*idx];
                let first = pool.dirty.find_run_excluding(frames, &RoaringBitmap::new(), &state.active);
                match first {
                    Some(first) if (first..first + frames as u32).any(|pfn| self.pins.holds(pfn)) => {
                        let pinned = self.pins.frames();
                        pool.dirty.find_run_excluding(frames, &pinned, &state.active)
                    }
                    other => other,
                }
            };
            if let Some(first) = first {
                for pfn in first..first + frames as u32 {
                    state.domains[*idx].dirty.remove(pfn);
                }
                for pfn in first..first + frames as u32 {
                    state.active.insert(pfn);
                    state.set_residency(pfn);
                }
                return Some(pfn_to_phys(first));
            }
        }
        if frames <= FRAMES_PER_BLOCK {
            let high_first = state.high_first;
            for idx in order {
                let domain = state.domains[idx].id;
                let Some(w) = take_free_block_in_domain(&mut state, domain, high_first) else {
                    continue;
                };
                let was_dirty = state.blocks_dirty.remove(w);
                let first = w << BLOCK_SHIFT;
                let taken_end = first + frames as u32;
                let block_end = first + FRAMES_PER_BLOCK as u32;
                state.active.insert_run(first..taken_end);
                for pfn in first..taken_end {
                    state.set_residency(pfn);
                }
                if taken_end < block_end {
                    if was_dirty {
                        state.domains[idx].dirty.insert_run(taken_end..block_end);
                    } else {
                        state.domains[idx].clean.insert_run(taken_end..block_end);
                    }
                }
                return Some(pfn_to_phys(first));
            }
        }
        None
    }

    /// Seed the managed frames from `available_mem` minus `used_ranges`,
    /// optionally capped to `max_frames`.
    ///
    /// Every managed frame starts in its domain's `dirty` pool (fresh RAM
    /// contents are undefined until zeroed).  The boot path calls
    /// [`Self::refill_clean_pool`] with its real `zero_frame` once the
    /// allocator is installed; `alloc_clean` also refills on demand.
    /// Without a topology every managed frame belongs to domain 0 and the
    /// pool order is unchanged.
    pub fn init_ranges(
        &self,
        available_mem: PhysRange,
        used_ranges: impl Iterator<Item = PhysRange>,
        max_frames: Option<usize>,
    ) -> Result<(), PageAllocError> {
        self.init_ranges_with_topology(
            available_mem,
            used_ranges,
            max_frames,
            &NumaTopology::default(),
        )
    }

    /// Seed the managed frames and domain-aware clean/dirty pools from
    /// `available_mem` minus `used_ranges`, optionally capped to `max_frames`,
    /// using firmware-derived `topology` for PFN-to-domain ownership.
    pub fn init_ranges_with_topology(
        &self,
        available_mem: PhysRange,
        used_ranges: impl Iterator<Item = PhysRange>,
        max_frames: Option<usize>,
        topology: &NumaTopology,
    ) -> Result<(), PageAllocError> {
        let start = available_mem.start().addr();
        let end = available_mem.end().addr();
        if !start.is_multiple_of(FRAME_SIZE as u64) || !end.is_multiple_of(FRAME_SIZE as u64) {
            return Err(PageAllocError::MisalignedAddr);
        }
        let first = phys_to_pfn(PhysAddr::new(start))?;
        let last = phys_to_pfn(PhysAddr::new(end))?;

        // The used ranges as frame ranges, ascending and merged (one
        // pass of a sort: a firmware memory map is a handful of entries).
        let mut used: Vec<(u32, u32)> = Vec::new();
        for range in used_ranges {
            let rs = range.start().addr();
            let re = range.end().addr();
            let rf = phys_to_pfn(PhysAddr::new(rs))?;
            let rl = phys_to_pfn(PhysAddr::new(re))?;
            if rf < rl {
                used.push((rf, rl));
            }
        }
        used.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(used.len());
        for range in used {
            match merged.last_mut() {
                Some(last) if range.0 <= last.1 => last.1 = last.1.max(range.1),
                _ => merged.push(range),
            }
        }
        let used = merged;

        // The managed frames as runs: each stretch of the available range
        // between two used ones goes in whole, so a chunk of the machine
        // costs a few bytes of the kernel heap, never a bitmap container.
        let mut managed = RoaringBitmap::new();
        let mut stretches: Vec<(u32, u32)> = Vec::new();
        let mut at = first;
        for &(used_first, used_last) in &used {
            if at < used_first {
                let seg_end = used_first.min(last);
                if at < seg_end {
                    managed.insert_run(at..seg_end);
                    stretches.push((at, seg_end));
                }
            }
            at = at.max(used_last);
        }
        if at < last {
            managed.insert_run(at..last);
            stretches.push((at, last));
        }
        let total = match max_frames {
            Some(cap) => managed.len().min(cap as u64),
            None => managed.len(),
        } as usize;

        // Every managed frame starts dirty, and the managed set IS the
        // dirty pool's union.  Uncapped, that is the whole set; capped, the
        // first `total` frames, lowest first — frames past a cap are not
        // managed at all, on any path.
        let (managed, stretches) = if total as u64 == managed.len() {
            (managed, stretches)
        } else {
            // The first `total` managed frames are the managed frames
            // below the frame the count reaches: the walk stops at the
            // `total`-th of them, so `cut` is the frame after it.
            let mut seen = 0u64;
            let mut cut = first;
            for value in managed.iter() {
                seen += 1;
                cut = value + 1;
                if seen == total as u64 {
                    break;
                }
            }
            let mut kept = RoaringBitmap::new();
            let mut kept_stretches: Vec<(u32, u32)> = Vec::new();
            let mut at = first;
            for &(used_first, used_last) in &used {
                if at >= cut {
                    break;
                }
                if at < used_first {
                    let seg_end = used_first.min(cut);
                    if at < seg_end {
                        kept.insert_run(at..seg_end);
                        kept_stretches.push((at, seg_end));
                    }
                }
                at = at.max(used_last);
            }
            if at < cut {
                kept.insert_run(at..cut);
                kept_stretches.push((at, cut));
            }
            (kept, kept_stretches)
        };

        // Effective domain spans clipped to the managed extent; uncovered
        // gaps fall back to domain 0.
        let mut spans: Vec<DomainSpan> = Vec::new();
        if let (Some(&(managed_lo, _)), Some(&(_, managed_hi))) = (stretches.first(), stretches.last()) {
            let raw = topology.domain_spans();
            let mut cursor = managed_lo;
            for span in raw {
                if span.range.end <= managed_lo || span.range.start >= managed_hi {
                    continue;
                }
                let span_start = span.range.start.max(managed_lo);
                let span_end = span.range.end.min(managed_hi);
                if span_start >= span_end {
                    continue;
                }
                if cursor < span_start {
                    push_span(&mut spans, DomainSpan {
                        range: PfnRange { start: cursor, end: span_start },
                        domain: DEFAULT_DOMAIN,
                    });
                }
                if cursor < span_end {
                    let start = cursor.max(span_start);
                    push_span(&mut spans, DomainSpan {
                        range: PfnRange { start, end: span_end },
                        domain: span.domain,
                    });
                    cursor = span_end;
                }
            }
            if cursor < managed_hi {
                push_span(&mut spans, DomainSpan {
                    range: PfnRange { start: cursor, end: managed_hi },
                    domain: DEFAULT_DOMAIN,
                });
            }
        }

        // Domain pools in topology discovery order, plus domain 0 for the
        // fallback.  Each managed stretch is split across the effective spans.
        let mut domain_ids: Vec<DomainId> = Vec::new();
        for domain in &topology.domains {
            if !domain_ids.contains(&domain.id) {
                domain_ids.push(domain.id);
            }
        }
        for span in &spans {
            if !domain_ids.contains(&span.domain) {
                domain_ids.push(span.domain);
            }
        }
        if !domain_ids.contains(&DEFAULT_DOMAIN) {
            domain_ids.push(DEFAULT_DOMAIN);
        }
        let mut pools: Vec<DomainPool> = domain_ids
            .into_iter()
            .map(|id| DomainPool { id, clean: RoaringBitmap::new(), dirty: RoaringBitmap::new() })
            .collect();
        for &(seg_start, seg_end) in &stretches {
            for span in &spans {
                if span.range.end <= seg_start {
                    continue;
                }
                if span.range.start >= seg_end {
                    break;
                }
                let lo = seg_start.max(span.range.start);
                let hi = seg_end.min(span.range.end);
                if lo < hi
                    && let Some(pool) = pools.iter_mut().find(|pool| pool.id == span.domain)
                {
                    pool.dirty.insert_run(lo..hi);
                }
            }
        }

        // Complete 2 MiB windows fully inside managed RAM AND wholly owned by
        // one domain, plus one 64-byte SuperpageResidency per window.
        let mut complete_windows = RoaringBitmap::new();
        for &(seg_start, seg_end) in &stretches {
            let w_first = seg_start.div_ceil(FRAMES_PER_BLOCK as u32);
            let w_end = seg_end >> BLOCK_SHIFT;
            for w in w_first..w_end {
                let base = w << BLOCK_SHIFT;
                let end = base + FRAMES_PER_BLOCK as u32;
                if range_in_one_domain(&spans, base, end) {
                    complete_windows.insert(w);
                }
            }
        }
        let (window_base, residency) =
            match (complete_windows.iter().next(), complete_windows.last()) {
                (Some(lo), Some(hi)) => {
                    let count = (hi - lo + 1) as usize;
                    let mut lines = Vec::with_capacity(count);
                    for _ in 0..count {
                        lines.push(SuperpageResidency::new());
                    }
                    (lo, lines)
                }
                _ => (0, Vec::new()),
            };

        let node = LockNode::new();
        let mut state = self.enter(&node);
        state.domains = pools;
        state.topology = topology.clone();
        state.spans = spans;
        state.active = RoaringBitmap::new();
        state.managed = managed;
        // The pin counts follow the new map: the index covers its chunks.
        let (first_chunk, chunks) = match (stretches.first(), stretches.last()) {
            (Some(&(first, _)), Some(&(_, end))) => (first >> PIN_CHUNK_SHIFT, ((end - 1) >> PIN_CHUNK_SHIFT) - (first >> PIN_CHUNK_SHIFT) + 1),
            _ => (0, 0),
        };
        self.pins.reseed(first_chunk, chunks as usize, stretches.into_boxed_slice());
        state.total_managed = total;
        state.target_clean = clean_target(total);
        state.low_water = low_water(total);
        state.complete_windows = complete_windows;
        state.blocks_free = RoaringBitmap::new();
        state.blocks_dirty = RoaringBitmap::new();
        state.blocks_active = RoaringBitmap::new();
        state.window_base = window_base;
        state.residency = residency;
        Ok(())
    }

    /// Hand the machine's highest frames out first ([`high_first_bootarg`]).
    /// Boot only, after `init_ranges` and before the first frame moves:
    /// the pools are not re-ordered, the two ends they pop from change.
    pub fn set_high_first(&self) {
        let node = LockNode::new();
        self.enter(&node).high_first = true;
    }

    /// Whether the highest frames are handed out first ([`Self::set_high_first`]).
    pub fn high_first(&self) -> bool {
        let node = LockNode::new();
        self.enter(&node).high_first
    }

    /// The calling CPU's local domain from the installed topology (domain 0
    /// fallback when no topology or CPU index is unmapped).
    fn local_domain(&self) -> DomainId {
        let node = LockNode::new();
        let state = self.enter(&node);
        state.topology.domain_of_cpu(current_cpu_id())
    }

    /// The local domain for `cpu` from the installed topology, falling back
    /// to domain 0.
    pub fn domain_of_cpu(&self, cpu: usize) -> DomainId {
        let node = LockNode::new();
        self.enter(&node).topology.domain_of_cpu(cpu)
    }

    /// The domain owning `pfn` from the installed topology/PFN map, falling
    /// back to domain 0.
    pub fn domain_of_pfn(&self, pfn: u32) -> DomainId {
        let node = LockNode::new();
        self.enter(&node).domain_of_pfn(pfn)
    }

    /// The consumer-domain placement hint for `cpu`; `None` on a
    /// single-domain/fallback topology.
    pub fn domain_hint_for_cpu(&self, cpu: usize) -> DomainHint {
        let node = LockNode::new();
        self.enter(&node).topology.consumer_hint(cpu)
    }

    /// Clean and dirty 4 KiB pool cardinalities for one domain, if that
    /// domain has a pool.
    pub fn domain_pool_lens(&self, domain: DomainId) -> Option<(u64, u64)> {
        let node = LockNode::new();
        let state = self.enter(&node);
        let idx = state.pool_index(domain)?;
        Some((state.domains[idx].clean.len(), state.domains[idx].dirty.len()))
    }

    /// The number of managed frames.
    pub fn total_managed(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).total_managed
    }

    /// The low-water mark: `alloc_clean` tops the clean pool up to the
    /// target when `clean.len()` is below this.
    pub fn low_water_mark(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).low_water
    }

    /// The High-Water Pager's clean target (~15% of managed frames).
    pub fn target_clean(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).target_clean
    }

    /// Set the informational 2 MiB block reserve target (`block_reserve=<n>`).
    pub fn set_block_reserve(&self, blocks: usize) {
        let node = LockNode::new();
        self.enter(&node).block_reserve = blocks;
    }

    /// The informational 2 MiB block reserve target (default 64 blocks).
    pub fn block_reserve(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).block_reserve
    }

    /// Number of free 2 MiB blocks currently held in `blocks_free`.
    pub fn free_blocks(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).blocks_free.len() as usize
    }

    /// Number of currently allocated 2 MiB blocks.
    pub fn active_blocks(&self) -> usize {
        let node = LockNode::new();
        self.enter(&node).blocks_active.len() as usize
    }

    /// Whether window `block_id` (`pfn >> 9`) is currently a free 2 MiB block.
    pub fn is_free_block(&self, block_id: u32) -> bool {
        let node = LockNode::new();
        self.enter(&node).blocks_free.contains(block_id)
    }

    /// Whether `base` is currently an active (undemoted) 2 MiB block.
    pub fn is_active_block(&self, base: PhysAddr) -> bool {
        if !base.is_multiple_of(BLOCK_SIZE as u64) {
            return false;
        }
        let Ok(pfn) = phys_to_pfn(base) else {
            return false;
        };
        let node = LockNode::new();
        self.enter(&node).blocks_active.contains(pfn >> BLOCK_SHIFT)
    }

    /// Combined snapshot of free/reserve blocks and monotonic block-class
    /// event counters for `#c/swap`.
    pub fn block_stats(&self) -> BlockStats {
        let mut stats = block_event_stats();
        let node = LockNode::new();
        let state = self.enter(&node);
        stats.free = state.blocks_free.len();
        stats.reserve = state.block_reserve as u64;
        stats
    }

    /// Pool cardinalities `(clean, dirty, active, pinned)` — host tests and
    /// live diagnostics.  `active` counts both 4 KiB frames and live 2 MiB
    /// blocks (`blocks_active * 512`).
    pub fn pool_lens(&self) -> (u64, u64, u64, u64) {
        let node = LockNode::new();
        let state = self.enter(&node);
        (
            state.clean_len(),
            state.dirty_len(),
            state.active.len() + state.blocks_active.len() * FRAMES_PER_BLOCK as u64,
            self.pins.total() as u64,
        )
    }

    /// The exact evictable set: `dirty \ (pinned ∪ active)`.  The pinned
    /// frames are gathered from their tables: a diagnostic, no hot path.
    pub fn evictable_dirty(&self) -> RoaringBitmap {
        let node = LockNode::new();
        let state = self.enter(&node);
        let pinned = self.pins.frames();
        state.dirty_union().difference(&pinned.union(&state.active))
    }

    /// Add a holder of `pfn`. Only the first pin path may take `PAGE_ALLOC`
    /// to publish the chunk's table. A frame
    /// past the managed bound is refused by name, as on every path, and
    /// so is a 65,536th holder of one frame.
    pub fn pin_frame(&self, pfn: u32) -> Result<(), PageAllocError> {
        if !self.pins.manages(pfn) {
            return Err(PageAllocError::OutOfBounds);
        }
        match self.pins.table(pfn) {
            Some(table) => self.pins.count_up(table, pfn),
            None => self.pin_first_in_chunk(pfn),
        }
    }

    /// The first pin in a chunk.  Its table is made outside the lock —
    /// the heap may have to grow for it, which it cannot under
    /// `PAGE_ALLOC` — and published under the lock after a second look:
    /// another cpu may have made it meanwhile, and the table that lost is
    /// dropped with its box.
    fn pin_first_in_chunk(&self, pfn: u32) -> Result<(), PageAllocError> {
        if let Some(table) = self.pins.table(pfn) {
            return self.pins.count_up(table, pfn);
        }
        let made = Box::new(PinChunk {
            counts: zero_chunk(),
        });
        let node = LockNode::new();
        let state = self.enter(&node);
        // The bound again under the lock: a re-seed may have moved it.
        if !state.managed.contains(pfn) {
            return Err(PageAllocError::OutOfBounds);
        }
        let index = self.pins.index.get().ok_or(PageAllocError::OutOfBounds)?;
        let chunk = (pfn >> PIN_CHUNK_SHIFT)
            .checked_sub(index.first_chunk)
            .ok_or(PageAllocError::OutOfBounds)?;
        let cell = index.chunks.get(chunk as usize).ok_or(PageAllocError::OutOfBounds)?;
        let table = match cell.get() {
            Some(table) => table,
            None => {
                cell.publish(Box::leak(made));
                cell.get().ok_or(PageAllocError::UnableToMap)?
            }
        };
        drop(state);
        self.pins.count_up(table, pfn)
    }

    /// One holder fewer of `pfn`; the frame is unpinned on the `1 -> 0`
    /// count. No block coalescing is needed: `free_frame` refuses pinned
    /// frames and zeroing batches skip them.
    pub fn unpin_frame(&self, pfn: u32) -> Result<(), PageAllocError> {
        if !self.pins.manages(pfn) {
            return Err(PageAllocError::OutOfBounds);
        }
        self.pins.table(pfn).ok_or(PageAllocError::NotAllocated).and_then(|table| self.pins.count_down(table, pfn))
    }

    /// Whether `pfn` is pinned: a load, so it takes no lock and is legal
    /// wherever it is called — under `PAGE_CACHE` (Rank 20), as the pager
    /// calls it page by page.
    pub fn is_pinned(&self, pfn: u32) -> bool {
        self.pins.holds(pfn)
    }

    /// Return a frame to its origin (home) domain's dirty pool.  Double-free,
    /// a pinned frame, a frame inside an undemoted 2 MiB block, and an
    /// out-of-range frame are rejected cleanly.
    pub fn free_frame(&self, pa: PhysAddr) -> Result<(), PageAllocError> {
        let pfn = phys_to_pfn(pa)?;
        let node = LockNode::new();
        let mut state = self.enter(&node);
        if !state.managed.contains(pfn) {
            return Err(PageAllocError::OutOfBounds);
        }
        if self.pins.holds(pfn) {
            return Err(PageAllocError::NotAllocated);
        }
        if !state.active.remove(pfn) {
            return Err(PageAllocError::NotAllocated);
        }
        state.clear_residency(pfn);
        let domain = state.domain_of_pfn(pfn);
        if let Some(idx) = state.pool_index(domain) {
            state.domains[idx].dirty.insert(pfn);
        }
        Ok(())
    }

    /// Allocate one 2 MiB-aligned, zeroed block of 512 frames (MEM-24).
    ///
    /// Pops from `blocks_free` first (local domain first, then remote;
    /// lowest first, or highest under `palloc_high_first`); if `blocks_free`
    /// is empty, claims an unallocated, unpinned, single-domain complete
    /// window from its domain's `clean ∪ dirty`.  Any dirty frames are zeroed
    /// via `zero_frame` *outside* `PAGE_ALLOC`.  Returns `OutOfSpace` without
    /// invoking 4 KiB eviction so the caller can decide whether to fall back
    /// to 4 KiB or page out another whole block (D-06).
    pub fn alloc_block<Z>(&self, zero_frame: Z) -> Result<PhysAddr, PageAllocError>
    where
        Z: Fn(PhysAddr),
    {
        let local = self.local_domain();
        self.alloc_block_in_domain(local, zero_frame)
    }

    /// Domain-hinted variant of [`Self::alloc_block`].
    pub fn alloc_block_in_domain<Z>(
        &self,
        local: DomainId,
        zero_frame: Z,
    ) -> Result<PhysAddr, PageAllocError>
    where
        Z: Fn(PhysAddr),
    {
        enum Claim {
            Clean(u32),
            AllDirty(u32),
            PartialDirty(u32, [u64; superpage::WORDS]),
        }

        let claim = {
            let node = LockNode::new();
            let mut state = self.enter(&node);
            let high_first = state.high_first;
            let order = state.preference_indices(local);
            let mut popped = None;
            for &idx in &order {
                let domain = state.domains[idx].id;
                if let Some(w) = take_free_block_in_domain(&mut state, domain, high_first) {
                    popped = Some(w);
                    break;
                }
            }
            if let Some(w) = popped {
                let was_dirty = state.blocks_dirty.remove(w);
                state.blocks_active.insert(w);
                if let Some(line) = state.residency_for(w) {
                    line.set_all();
                }
                let base = w << BLOCK_SHIFT;
                Some(if was_dirty { Claim::AllDirty(base) } else { Claim::Clean(base) })
            } else {
                let mut candidates: Vec<u32> = state.complete_windows.iter().collect();
                if high_first {
                    candidates.reverse();
                }
                let mut found = None;
                'domains: for &idx in &order {
                    let domain = state.domains[idx].id;
                    for &w in &candidates {
                        if state.domain_of_pfn(w << BLOCK_SHIFT) != domain {
                            continue;
                        }
                        if state.blocks_free.contains(w) || state.blocks_active.contains(w) {
                            continue;
                        }
                        if !state.residency_for(w).is_some_and(SuperpageResidency::is_empty) {
                            continue;
                        }
                        let base = w << BLOCK_SHIFT;
                        let end = base + FRAMES_PER_BLOCK as u32;
                        let mut dirty_mask = [0u64; superpage::WORDS];
                        let mut all_free = true;
                        for sub in 0..FRAMES_PER_BLOCK {
                            let pfn = base + sub as u32;
                            if self.pins.holds(pfn) {
                                all_free = false;
                                break;
                            }
                            if state.domains[idx].dirty.contains(pfn) {
                                dirty_mask[sub / 64] |= 1u64 << (sub % 64);
                            } else if !state.domains[idx].clean.contains(pfn) {
                                all_free = false;
                                break;
                            }
                        }
                        if !all_free {
                            continue;
                        }
                        let mut window_run = RoaringBitmap::new();
                        window_run.insert_run(base..end);
                        state.domains[idx].clean.andnot(&window_run);
                        state.domains[idx].dirty.andnot(&window_run);
                        state.blocks_active.insert(w);
                        if let Some(line) = state.residency_for(w) {
                            line.set_all();
                        }
                        found = Some(Claim::PartialDirty(base, dirty_mask));
                        break 'domains;
                    }
                }
                found
            }
        };

        let Some(claim) = claim else {
            return Err(PageAllocError::OutOfSpace);
        };
        match claim {
            Claim::Clean(base) => Ok(pfn_to_phys(base)),
            Claim::AllDirty(base) => {
                for sub in 0..FRAMES_PER_BLOCK as u32 {
                    zero_frame(pfn_to_phys(base + sub));
                }
                Ok(pfn_to_phys(base))
            }
            Claim::PartialDirty(base, dirty_mask) => {
                for (word_idx, mut bits) in dirty_mask.into_iter().enumerate() {
                    while bits != 0 {
                        let tz = bits.trailing_zeros();
                        let sub = (word_idx as u32) * 64 + tz;
                        zero_frame(pfn_to_phys(base + sub));
                        bits &= bits - 1;
                    }
                }
                Ok(pfn_to_phys(base))
            }
        }
    }

    /// Return a live 2 MiB block to the block class (`residency.reset()`,
    /// returned to `blocks_free` as dirty so the next `alloc_block` or
    /// High-Water refill zeroes it outside the lock).  Misaligned, non-block,
    /// double-freed, or pinned blocks are rejected cleanly.
    pub fn free_block(&self, base: PhysAddr) -> Result<(), PageAllocError> {
        if !base.is_multiple_of(BLOCK_SIZE as u64) {
            return Err(PageAllocError::MisalignedAddr);
        }
        let pfn = phys_to_pfn(base)?;
        let w = pfn >> BLOCK_SHIFT;
        let node = LockNode::new();
        let mut state = self.enter(&node);
        if !state.complete_windows.contains(w) {
            return Err(PageAllocError::OutOfBounds);
        }
        if !state.blocks_active.contains(w) {
            return Err(PageAllocError::NotAllocated);
        }
        let end = pfn + FRAMES_PER_BLOCK as u32;
        for f in pfn..end {
            if self.pins.holds(f) {
                return Err(PageAllocError::NotAllocated);
            }
        }
        state.blocks_active.remove(w);
        if let Some(line) = state.residency_for(w) {
            line.reset();
        }
        state.blocks_free.insert(w);
        state.blocks_dirty.insert(w);
        Ok(())
    }

    /// Convert a live 2 MiB block in place into 512 active 4 KiB frames
    /// (MEM-24 demotion).  Leaves `residency` full; callers then free
    /// individual frames via [`Self::free_frame`], and once all 512 are freed
    /// and zeroed the window graduates back into `blocks_free`.
    pub fn demote_block(&self, base: PhysAddr) -> Result<(), PageAllocError> {
        if !base.is_multiple_of(BLOCK_SIZE as u64) {
            return Err(PageAllocError::MisalignedAddr);
        }
        let pfn = phys_to_pfn(base)?;
        let w = pfn >> BLOCK_SHIFT;
        let node = LockNode::new();
        let mut state = self.enter(&node);
        if !state.complete_windows.contains(w) {
            return Err(PageAllocError::OutOfBounds);
        }
        if !state.blocks_active.remove(w) {
            return Err(PageAllocError::NotAllocated);
        }
        state.active.insert_run(pfn..pfn + FRAMES_PER_BLOCK as u32);
        Ok(())
    }

    /// Zero up to `max_frames` dirty frames into the clean pool, graduating
    /// any complete, empty-residency window whose 512 frames are all clean
    /// into `blocks_free`.
    ///
    /// The `PAGE_ALLOC` lock is released around `zero_frame`, so the
    /// High-Water Pager never zeroes while holding the rank-70 lock.
    /// Returns the number of frames moved.
    pub fn refill_clean_batch<F>(&self, max_frames: usize, zero_frame: F) -> usize
    where
        F: Fn(PhysAddr),
    {
        if max_frames == 0 {
            return 0;
        }
        let batch: Vec<u32> = {
            let node = LockNode::new();
            let mut state = self.enter(&node);
            let high_first = state.high_first;
            let mut batch = Vec::new();
            // Drain dirty frames round-robin across domains in the same
            // per-domain order the pools hand out (lowest first, or highest
            // when `high_first`).  A pinned or active frame — no free frame
            // is, but the pools are not disjoint by type — is set aside and
            // put back before the lock goes.
            let mut aside: Vec<(usize, u32)> = Vec::new();
            let count = state.domains.len();
            let mut next = 0usize;
            while count > 0 && batch.len() < max_frames {
                let mut progressed = false;
                for _ in 0..count {
                    if batch.len() >= max_frames {
                        break;
                    }
                    let idx = next;
                    next = (next + 1) % count;
                    loop {
                        let popped = pop_end(&mut state.domains[idx].dirty, high_first);
                        let Some(pfn) = popped else { break };
                        if self.pins.holds(pfn) || state.active.contains(pfn) {
                            aside.push((idx, pfn));
                        } else {
                            batch.push(pfn);
                            progressed = true;
                            break;
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
            for (idx, pfn) in aside {
                state.domains[idx].dirty.insert(pfn);
            }
            batch
        };
        let mut moved = 0usize;
        if !batch.is_empty() {
            for pfn in &batch {
                zero_frame(pfn_to_phys(*pfn));
            }
            let node = LockNode::new();
            let mut state = self.enter(&node);
            for pfn in &batch {
                let domain = state.domain_of_pfn(*pfn);
                if let Some(idx) = state.pool_index(domain) {
                    state.domains[idx].clean.insert(*pfn);
                }
            }
            let mut windows: Vec<u32> = batch
                .iter()
                .map(|pfn| *pfn >> BLOCK_SHIFT)
                .filter(|w| state.complete_windows.contains(*w))
                .collect();
            windows.sort_unstable();
            windows.dedup();
            for w in windows {
                state.try_form_block(&self.pins, w);
            }
            moved += batch.len();
        }
        // When dirty 4 KiB frames are exhausted and room for a full 2 MiB
        // block remains in the budget, pre-zero dirty blocks into clean blocks.
        while max_frames.saturating_sub(moved) >= FRAMES_PER_BLOCK {
            let dirty_w = {
                let node = LockNode::new();
                let mut state = self.enter(&node);
                let high_first = state.high_first;
                let w = if high_first {
                    state.blocks_dirty.pop_last()
                } else {
                    pop_first(&mut state.blocks_dirty)
                };
                if let Some(w) = w {
                    state.blocks_free.remove(w);
                    if let Some(line) = state.residency_for(w) {
                        line.set_all();
                    }
                }
                w
            };
            let Some(w) = dirty_w else { break };
            let base = w << BLOCK_SHIFT;
            for sub in 0..FRAMES_PER_BLOCK as u32 {
                zero_frame(pfn_to_phys(base + sub));
            }
            let node = LockNode::new();
            let mut state = self.enter(&node);
            if let Some(line) = state.residency_for(w) {
                line.reset();
            }
            state.blocks_free.insert(w);
            moved += FRAMES_PER_BLOCK;
        }
        moved
    }

    /// Top the clean pool up to the High-Water target (~15%).  Clean 2 MiB
    /// blocks count as 512 clean frames each.  Returns the number of frames
    /// moved.
    pub fn refill_clean_pool<F>(&self, zero_frame: F) -> usize
    where
        F: Fn(PhysAddr),
    {
        let node = LockNode::new();
        let state = self.enter(&node);
        let want = state.target_clean.saturating_sub(state.clean_equiv_frames());
        drop(state);
        self.refill_clean_batch(want, zero_frame)
    }

    /// Allocate one zeroed frame, local-first to the calling CPU's domain
    /// (the single-domain topology keeps the original domain-0 path).
    ///
    /// `zero_frame` zeroes a dirty frame (called outside `PAGE_ALLOC`);
    /// `evict_fn(target)` runs the arch evictor and returns how many frames
    /// it reclaimed.  Never carves a 2 MiB block while any frame is free in
    /// `clean` or `dirty`; carves one (512 clean frames) when both 4 KiB pools
    /// are empty.  `alloc_clean` drops `PAGE_ALLOC` (Rank 70) completely
    /// before invoking `evict_fn`, which may acquire `PAGE_CACHE` (Rank 20)
    /// and `PROC_TABLE` (Rank 50) and re-enter `PAGE_ALLOC` (Rank 70) to
    /// return frames.
    pub fn alloc_clean<Z, E>(&self, zero_frame: Z, evict_fn: E) -> Result<PhysAddr, PageAllocError>
    where
        Z: Fn(PhysAddr),
        E: FnMut(usize) -> usize,
    {
        let local = self.local_domain();
        self.alloc_clean_in_domain(local, zero_frame, evict_fn)
    }

    /// Allocate one zeroed frame with an explicit local domain hint.
    ///
    /// Tries the local domain's clean then dirty pool first, then remote
    /// domains in topology preference order (SLIT order when known), always
    /// falling back remotely before eviction or OOM.  Active/managed/pin
    /// accounting stays global.
    pub fn alloc_clean_in_domain<Z, E>(
        &self,
        local: DomainId,
        zero_frame: Z,
        mut evict_fn: E,
    ) -> Result<PhysAddr, PageAllocError>
    where
        Z: Fn(PhysAddr),
        E: FnMut(usize) -> usize,
    {
        let order: Vec<usize> = {
            let node = LockNode::new();
            let state = self.enter(&node);
            state.preference_indices(local)
        };
        for attempt in 0..=MAX_EVICT_ATTEMPTS {
            let need = {
                let node = LockNode::new();
                let state = self.enter(&node);
                let clean_equiv = state.clean_equiv_frames();
                if clean_equiv < state.low_water {
                    state.target_clean.saturating_sub(clean_equiv)
                } else {
                    0
                }
            };
            if need > 0 {
                self.refill_clean_batch(need, &zero_frame);
            }

            for &idx in &order {
                // Fast path: a ready clean 4 KiB frame in this domain.
                let popped = {
                    let node = LockNode::new();
                    let mut state = self.enter(&node);
                    let high_first = state.high_first;
                    let popped = pop_end(&mut state.domains[idx].clean, high_first);
                    if let Some(pfn) = popped {
                        state.active.insert(pfn);
                        state.set_residency(pfn);
                    }
                    popped
                };
                if let Some(pfn) = popped {
                    return Ok(pfn_to_phys(pfn));
                }

                // This domain's clean pool is empty (e.g. clean_equiv is held
                // in `blocks_free`): pull a sub-block batch from its dirty
                // pool before moving to a remote domain.  The frames come
                // straight off that domain's `dirty`, lowest (or highest)
                // first; a pinned or active frame is set aside and put back
                // before the lock goes.
                let dirty_batch: Vec<u32> = {
                    let node = LockNode::new();
                    let mut state = self.enter(&node);
                    let high_first = state.high_first;
                    let mut batch = Vec::new();
                    let mut aside = Vec::new();
                    while batch.len() < SUB_BLOCK_REFILL_BATCH {
                        let popped = pop_end(&mut state.domains[idx].dirty, high_first);
                        let Some(pfn) = popped else { break };
                        if self.pins.holds(pfn) || state.active.contains(pfn) {
                            aside.push(pfn);
                        } else {
                            batch.push(pfn);
                        }
                    }
                    for pfn in aside {
                        state.domains[idx].dirty.insert(pfn);
                    }
                    batch
                };
                if !dirty_batch.is_empty() {
                    for pfn in &dirty_batch {
                        zero_frame(pfn_to_phys(*pfn));
                    }
                    let first = dirty_batch[0];
                    let node = LockNode::new();
                    let mut state = self.enter(&node);
                    state.active.insert(first);
                    state.set_residency(first);
                    let domain = state.domains[idx].id;
                    for &pfn in &dirty_batch[1..] {
                        let pfn_domain = state.domain_of_pfn(pfn);
                        let pool = if pfn_domain == domain {
                            idx
                        } else {
                            state.pool_index(pfn_domain).unwrap_or(idx)
                        };
                        state.domains[pool].clean.insert(pfn);
                    }
                    let mut windows: Vec<u32> = Vec::new();
                    for &pfn in &dirty_batch[1..] {
                        let w = pfn >> BLOCK_SHIFT;
                        if state.complete_windows.contains(w) && !windows.contains(&w) {
                            windows.push(w);
                        }
                    }
                    for w in windows {
                        state.try_form_block(&self.pins, w);
                    }
                    return Ok(pfn_to_phys(first));
                }
            }

            // Both 4 KiB pools are empty in every domain: carve one 2 MiB
            // block (local domain first) into 512 clean frames.
            let carved = {
                let node = LockNode::new();
                let mut state = self.enter(&node);
                let high_first = state.high_first;
                let mut result = None;
                for &idx in &order {
                    let domain = state.domains[idx].id;
                    let Some(w) = take_free_block_in_domain(&mut state, domain, high_first) else {
                        continue;
                    };
                    let was_dirty = state.blocks_dirty.remove(w);
                    let base = w << BLOCK_SHIFT;
                    let chosen = if high_first { base + FRAMES_PER_BLOCK as u32 - 1 } else { base };
                    let rest = if high_first {
                        base..base + FRAMES_PER_BLOCK as u32 - 1
                    } else {
                        base + 1..base + FRAMES_PER_BLOCK as u32
                    };
                    if !was_dirty {
                        let domain = state.domain_of_pfn(base);
                        let pool = state.pool_index(domain).unwrap_or(idx);
                        state.domains[pool].clean.insert_run(rest);
                        state.active.insert(chosen);
                        state.set_residency(chosen);
                        return Ok(pfn_to_phys(chosen));
                    }
                    if let Some(line) = state.residency_for(w) {
                        line.set_all();
                    }
                    result = Some((domain, w, base, chosen, rest));
                    break;
                }
                result
            };
            if let Some((domain, w, base, chosen, rest)) = carved {
                for sub in 0..FRAMES_PER_BLOCK as u32 {
                    zero_frame(pfn_to_phys(base + sub));
                }
                let node = LockNode::new();
                let mut state = self.enter(&node);
                if let Some(line) = state.residency_for(w) {
                    line.reset();
                }
                let pool = state.pool_index(domain).unwrap_or(0);
                state.domains[pool].clean.insert_run(rest);
                state.active.insert(chosen);
                state.set_residency(chosen);
                return Ok(pfn_to_phys(chosen));
            }

            if attempt == MAX_EVICT_ATTEMPTS {
                break;
            }
            // The guard above is gone: PAGE_ALLOC (Rank 70) is NOT held
            // across evict_fn (Rank 20 -> 50 -> 70 re-entry is legal).
            if evict_fn(EVICT_BATCH_FRAMES) == 0 {
                return Err(PageAllocError::OutOfSpace);
            }
        }
        Err(PageAllocError::OutOfSpace)
    }

    /// Allocate one zeroed frame without invoking eviction on exhaustion
    /// (used by `SwapIndex` and `Lz4ZramPool` arenas so page-out
    /// never recurses into eviction).
    pub fn alloc_clean_no_evict<Z>(&self, zero_frame: Z) -> Result<PhysAddr, PageAllocError>
    where
        Z: Fn(PhysAddr),
    {
        self.alloc_clean(zero_frame, |_| 0)
    }

    /// Approximate free frames currently available (`clean + evictable dirty +
    /// blocks_free * 512`) without allocating a Roaring difference bitmap
    /// (O(1) under `PAGE_ALLOC`).
    pub fn free_frames_approx(&self) -> usize {
        let node = LockNode::new();
        let state = self.enter(&node);
        state.free_equiv_frames(self.pins.total())
    }

    /// Frames needed to restore the free pool back to the High-Water target
    /// (`target_clean`, ~15% of managed RAM).  Returns 0 when free memory is
    /// at or above target.
    pub fn deficit_to_target(&self) -> usize {
        let node = LockNode::new();
        let state = self.enter(&node);
        state.target_clean.saturating_sub(state.free_equiv_frames(self.pins.total()))
    }
}

/// Pop from the low or high end of a pool according to the hand-out order.
fn pop_end(bitmap: &mut RoaringBitmap, high_first: bool) -> Option<u32> {
    if high_first { bitmap.pop_last() } else { pop_first(bitmap) }
}

/// Remove and return a free block window owned by `domain`, respecting the
/// hand-out order.  Blocks are always single-domain complete windows.
fn take_free_block_in_domain(state: &mut PoolState, domain: DomainId, high_first: bool) -> Option<u32> {
    let mut chosen = None;
    for w in state.blocks_free.iter() {
        if state.domain_of_pfn(w << BLOCK_SHIFT) != domain {
            continue;
        }
        chosen = Some(w);
        if !high_first {
            break;
        }
    }
    if let Some(w) = chosen {
        state.blocks_free.remove(w);
    }
    chosen
}

/// Append a domain span to an ascending list, merging adjacent spans of the
/// same domain.
fn push_span(spans: &mut Vec<DomainSpan>, span: DomainSpan) {
    if span.range.start >= span.range.end {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.domain == span.domain
        && last.range.end >= span.range.start
    {
        last.range.end = last.range.end.max(span.range.end);
        return;
    }
    spans.push(span);
}

/// True when `[base, end)` lies wholly inside one domain span.
fn range_in_one_domain(spans: &[DomainSpan], base: u32, end: u32) -> bool {
    let at = spans.partition_point(|span| span.range.start <= base);
    let Some(span) = at.checked_sub(1).and_then(|idx| spans.get(idx)) else {
        return false;
    };
    span.range.contains(base) && span.range.end >= end
}

/// Remove and return the smallest member of `bitmap`.
fn pop_first(bitmap: &mut RoaringBitmap) -> Option<u32> {
    let value = bitmap.iter().next()?;
    bitmap.remove(value);
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames_phys(frames: usize) -> PhysRange {
        PhysRange::with_end(0, (frames * FRAME_SIZE) as u64)
    }

    fn allocator(frames: usize) -> PageAlloc {
        let alloc = PageAlloc::new();
        alloc.init_ranges(frames_phys(frames), core::iter::empty(), None).unwrap();
        alloc
    }

    /// Test 1 (MEM-07 adjacency): the exact chunk/offset formula across the
    /// 256 MiB boundary.
    #[test]
    fn pfn_to_phys_is_exact_across_the_256mib_chunk_boundary() {
        // chunk 0, last offset.
        assert_eq!(pfn_to_phys(0xFFFF).addr(), 0xFFFF * 4096);
        // chunk 1, offset 0 — the next 256 MiB chunk.
        assert_eq!(pfn_to_phys(0x1_0000).addr(), 0x1000_0000);
        assert_eq!(pfn_to_phys(0x1_0000).addr(), 256 * 1024 * 1024);
        // The two adjacent frames are distinct and contiguous.
        assert_eq!(pfn_to_phys(0xFFFF).addr() + 4096, pfn_to_phys(0x1_0000).addr());
        // Round trip.
        for pfn in [0u32, 1, 0xFFFF, 0x1_0000, 0x2_3456] {
            assert_eq!(phys_to_pfn(pfn_to_phys(pfn)).unwrap(), pfn);
        }
        assert_eq!(phys_to_pfn(PhysAddr::new(1)), Err(PageAllocError::MisalignedAddr));
    }

    /// Test 2 (MEM-07): `Evictable = Dirty \ (Pinned ∪ Active)`.
    #[test]
    fn evictable_dirty_excludes_pinned_and_active_frames() {
        let alloc = allocator(64);
        // Pin two frames while they are still in `dirty`.
        alloc.pin_frame(3).unwrap();
        alloc.pin_frame(5).unwrap();
        assert_eq!(alloc.evictable_dirty().len(), 62, "fresh frames are all dirty");

        let active = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
        let active_pfn = phys_to_pfn(active).unwrap();

        let (clean, dirty, active_len, pinned) = alloc.pool_lens();
        assert!(clean + dirty + active_len <= 64);
        assert_eq!(pinned, 2);

        let evictable = alloc.evictable_dirty();
        assert!(!evictable.contains(active_pfn), "active is not evictable");
        assert!(!evictable.contains(3), "pinned is not evictable");
        assert!(!evictable.contains(5), "pinned is not evictable");
        assert_eq!(
            evictable.len(),
            dirty - 2,
            "the two pinned frames are still dirty and are the only exclusions"
        );
        for pfn in evictable.iter() {
            assert!(!alloc.is_pinned(pfn));
        }
    }

    /// Test 3 (MEM-07 idempotency): nested pins leave the pool only on the
    /// `1 -> 0` transition.
    #[test]
    fn nested_pin_unpin_transitions_once() {
        let alloc = allocator(8);
        alloc.pin_frame(3).unwrap();
        alloc.pin_frame(3).unwrap();
        assert!(alloc.is_pinned(3));
        assert!(!alloc.evictable_dirty().contains(3));

        alloc.unpin_frame(3).unwrap();
        assert!(alloc.is_pinned(3), "one nested pin remains");
        assert!(!alloc.evictable_dirty().contains(3));

        alloc.unpin_frame(3).unwrap();
        assert!(!alloc.is_pinned(3));
        assert!(alloc.evictable_dirty().contains(3));

        assert_eq!(alloc.unpin_frame(3), Err(PageAllocError::NotAllocated));
        assert_eq!(alloc.pin_frame(99), Err(PageAllocError::OutOfBounds));
    }

    /// The pin counts are sparse (SCALE-AUDIT M5): the managed set is the
    /// bound.  A frame the allocator does not manage — inside a used hole
    /// of the memory map, past a cap, or past the span — is refused by
    /// name on every path; a pin leaves no entry behind once it is gone.
    #[test]
    fn only_managed_frames_can_be_pinned_or_freed() {
        let hole = PhysRange::with_end(16 * FRAME_SIZE as u64, 24 * FRAME_SIZE as u64);
        let alloc = PageAlloc::new();
        alloc.init_ranges(frames_phys(64), core::iter::once(hole.clone()), None).unwrap();
        assert_eq!(alloc.pin_frame(20), Err(PageAllocError::OutOfBounds), "inside the hole");
        assert!(!alloc.is_pinned(20));
        assert_eq!(alloc.free_frame(pfn_to_phys(20)), Err(PageAllocError::OutOfBounds));
        assert_eq!(alloc.pin_frame(64), Err(PageAllocError::OutOfBounds), "past the span");
        assert_eq!(alloc.unpin_frame(1_000), Err(PageAllocError::OutOfBounds));
        assert_eq!(alloc.free_frame(pfn_to_phys(64)), Err(PageAllocError::OutOfBounds));
        alloc.pin_frame(30).unwrap();
        assert!(alloc.is_pinned(30));

        // Capped: the frames past the cap are not managed either.
        let capped = PageAlloc::new();
        capped.init_ranges(frames_phys(64), core::iter::empty(), Some(20)).unwrap();
        assert_eq!(capped.pin_frame(19), Ok(()));
        assert_eq!(capped.pin_frame(20), Err(PageAllocError::OutOfBounds));

        // Re-seeding drops every pin.
        alloc.init_ranges(frames_phys(64), core::iter::once(hole), None).unwrap();
        assert!(!alloc.is_pinned(30));
        assert_eq!(alloc.unpin_frame(30), Err(PageAllocError::NotAllocated));
    }

    /// Only first publication of the count table needs `PAGE_ALLOC`.
    #[test]
    fn a_pin_an_unpin_and_is_pinned_take_no_lock() {
        let alloc = allocator(64);
        let ((), first) = alloc.enters(|| alloc.pin_frame(30).unwrap());
        assert_eq!(first, 1, "the chunk's table is made under PAGE_ALLOC, once");
        let (seen, look) = alloc.enters(|| alloc.is_pinned(30));
        let ((), pin) = alloc.enters(|| alloc.pin_frame(30).unwrap());
        let ((), unpins) = alloc.enters(|| {
            alloc.unpin_frame(30).unwrap();
            alloc.unpin_frame(30).unwrap();
        });
        let (gone, look_again) = alloc.enters(|| alloc.is_pinned(30));
        assert_eq!((pin, look, look_again, unpins), (0, 0, 0, 0), "acquisitions of PAGE_ALLOC");
        assert!(seen, "pinned");
        assert!(!gone, "and not once the last holder left");
        let ((), again) = alloc.enters(|| alloc.pin_frame(40).unwrap());
        assert_eq!(again, 0, "the next frame of the chunk: its table is there");
        alloc.unpin_frame(40).unwrap();
        assert!(!alloc.is_pinned(40));
    }

    /// A re-seed publishes the new map: every count is zero whoever made
    /// it, in this chunk or a later one; a frame outside the new span is
    /// refused; and a span that outgrew its index gets a new one.
    #[test]
    fn a_reseed_drops_every_pin_of_every_chunk() {
        let alloc = allocator(1usize << 17);
        alloc.pin_frame(5).unwrap();
        alloc.pin_frame((1 << 16) + 9).unwrap();
        assert_eq!(alloc.pool_lens().3, 2);
        // The same span again: the tables stay, emptied.
        alloc.init_ranges(frames_phys(1 << 17), core::iter::empty(), None).unwrap();
        assert!(!alloc.is_pinned(5) && !alloc.is_pinned((1 << 16) + 9));
        assert_eq!(alloc.pool_lens().3, 0);
        assert_eq!(alloc.unpin_frame(5), Err(PageAllocError::NotAllocated));
        // A smaller span: its frame count fits the index, and the frame
        // beyond the span is not managed.
        alloc.init_ranges(frames_phys(1000), core::iter::empty(), None).unwrap();
        assert_eq!(alloc.pin_frame(70000), Err(PageAllocError::OutOfBounds));
        // A span larger than the index ever covered.
        alloc.init_ranges(frames_phys(1 << 18), core::iter::empty(), None).unwrap();
        alloc.pin_frame((1 << 17) + 3).unwrap();
        assert!(alloc.is_pinned((1 << 17) + 3));
        alloc.pin_frame(5).unwrap();
        assert!(alloc.is_pinned(5), "and a count made before the new index does not come back");
        assert_eq!(alloc.pool_lens().3, 2);
    }

    /// The count of one frame is a `u16`: the 65,536th pin is refused by
    /// name, and the count does not wrap (a wrap would read as unpinned
    /// with the holders still on it).
    #[test]
    fn a_frame_pinned_to_the_count_limit_is_refused_not_wrapped() {
        let alloc = allocator(64);
        for _ in 0..u16::MAX {
            alloc.pin_frame(7).unwrap();
        }
        assert_eq!(alloc.pin_frame(7), Err(PageAllocError::OutOfSpace), "past the limit");
        assert!(alloc.is_pinned(7), "and still pinned");
        for _ in 0..u16::MAX {
            alloc.unpin_frame(7).unwrap();
        }
        assert!(!alloc.is_pinned(7), "released by the last holder");
        assert_eq!(alloc.unpin_frame(7), Err(PageAllocError::NotAllocated));
    }

    /// The counts live one table per 256 MiB chunk: a frame of the second
    /// chunk is pinned, looked up and released exactly as one of the
    /// first, and leaves the evictable set and the heap's runs as it did
    /// when the pins were one map.
    #[test]
    fn a_frame_of_a_later_chunk_is_pinned_as_one_of_the_first() {
        let frames = 1usize << 17; // two whole chunks
        let alloc = allocator(frames);
        let first_of_later = 1u32 << 16;
        let later = first_of_later + 700;
        alloc.pin_frame(10).unwrap();
        let ((), made) = alloc.enters(|| alloc.pin_frame(later).unwrap());
        assert_eq!(made, 1, "the second chunk's table is made under the lock, once");
        let ((), again) = alloc.enters(|| alloc.pin_frame(first_of_later).unwrap());
        assert_eq!(again, 0, "and not for the next frame of that chunk");
        for pinned in [10, later, first_of_later] {
            assert!(alloc.is_pinned(pinned), "{pinned}");
            assert!(!alloc.is_pinned(pinned + 1), "{} is not pinned", pinned + 1);
            assert_eq!(alloc.pool_lens().3, 3);
        }
        let evictable = alloc.evictable_dirty();
        for pinned in [10, later, first_of_later] {
            assert!(!evictable.contains(pinned), "{pinned} is not evictable");
        }
        assert_eq!(evictable.len(), frames as u64 - 3);

        // A run for the heap stops short of a pinned frame: the first run
        // of sixteen clear of frame 10 starts at 11.
        let run = phys_to_pfn(alloc.take_run(16).unwrap()).unwrap();
        assert_eq!(run, 11);

        // Released in any order; the chunk boundary is nothing special.
        alloc.unpin_frame(later).unwrap();
        alloc.unpin_frame(10).unwrap();
        assert!(alloc.is_pinned(first_of_later) && !alloc.is_pinned(10));
        alloc.unpin_frame(first_of_later).unwrap();
        assert_eq!(alloc.pool_lens().3, 0);
    }

    /// With the high-first order every frame comes off the top: the
    /// first frame is the last managed one, a frame freed above the
    /// pool's top is taken before the rest, and the pool runs down to
    /// the lowest frame.  Without it the first frame is the lowest.
    #[test]
    fn high_first_hands_out_the_highest_frames_first() {
        const N: u64 = 1000;
        let take = |alloc: &PageAlloc| {
            alloc.alloc_clean(|_| {}, |_: usize| 0).expect("a frame").addr() / FRAME_SIZE as u64
        };
        // The order as ever: the lowest frame first.
        assert_eq!(take(&allocator(N as usize)), 0);

        let alloc = allocator(N as usize);
        alloc.set_high_first();
        assert_eq!(take(&alloc), N - 1, "the last managed frame");
        let mut prev = take(&alloc);
        assert_eq!(prev, N - 2);
        let mut left = N - 2;
        while left > 0 {
            let got = take(&alloc);
            assert_eq!(got, prev - 1, "every frame, descending, to the lowest");
            prev = got;
            left -= 1;
        }
        assert_eq!(prev, 0);
        assert!(alloc.alloc_clean(|_| {}, |_: usize| 0).is_err(), "and then no frame");

        // A frame freed above the pool's top comes back before the rest.
        let alloc = allocator(N as usize);
        alloc.set_high_first();
        for _ in 0..N - 2 {
            take(&alloc);
        }
        // The two left are 1 and 0; freeing 500 and 700 puts two higher
        // frames into the dirty pool than either.
        alloc.free_frame(PhysAddr::new(500 * FRAME_SIZE as u64)).unwrap();
        alloc.free_frame(PhysAddr::new(700 * FRAME_SIZE as u64)).unwrap();
        assert_eq!(take(&alloc), 700);
        assert_eq!(take(&alloc), 500);
        assert_eq!(take(&alloc), 1);
        assert_eq!(take(&alloc), 0);
    }

    /// The token is a pair whose value is exactly `1`: absent, off, a
    /// look-alike, and a bare word (which the boot line cannot carry)
    /// are all off.
    #[test]
    fn the_high_first_token_is_a_pair_set_to_one() {
        assert!(!high_first_bootarg(""));
        assert!(!high_first_bootarg("init=/amd64/init -c"));
        assert!(!high_first_bootarg("palloc_high_first"));
        assert!(!high_first_bootarg("palloc_high_first=0"));
        assert!(!high_first_bootarg("palloc_high_first=on"));
        assert!(!high_first_bootarg("palloc_max_frames=16"));
        assert!(!high_first_bootarg("xpalloc_high_first=1"));
        assert!(high_first_bootarg("palloc_high_first=1"));
        assert!(high_first_bootarg("a=1\tpalloc_high_first=1 b=2"));
    }

    /// A run of consecutive frames comes off the dirty pool whole, from
    /// the lowest run clear of the pinned and active frames, and is
    /// active from then on: not dirty, not evictable, freeable.
    #[test]
    fn a_run_of_frames_is_taken_clear_of_pinned_and_active_ones() {
        let alloc = allocator(100);
        // Inside the critical section the cpu counts as holding it.
        assert!(alloc.probe_inside(), "inside: held");

        let frame = |n: u64| PhysAddr::new(n * FRAME_SIZE as u64);
        assert_eq!(alloc.take_run(0), None, "no frames is no run");
        assert_eq!(alloc.take_run(60), Some(frame(0)), "the lowest run: frames 0..60");
        assert_eq!(alloc.evictable_dirty().len(), 40, "the run is not evictable any more");
        // Two frames freed out of the middle of what was taken leave
        // runs of 1, 1 and 40 frames.
        alloc.free_frame(frame(50)).unwrap();
        alloc.free_frame(frame(52)).unwrap();
        assert_eq!(alloc.take_run(41), None, "no run reaches past the holes");
        assert_eq!(alloc.take_run(40), Some(frame(60)), "frames 60..100 are one run");
        assert_eq!(alloc.take_run(1), Some(frame(50)), "then the lone frames, lowest first");
        assert_eq!(alloc.take_run(1), Some(frame(52)));
        assert_eq!(alloc.take_run(1), None, "and nothing is left");

        // A pinned frame is passed over the same way.
        let alloc = allocator(100);
        alloc.pin_frame(5).unwrap();
        assert_eq!(alloc.take_run(6).unwrap().addr(), 6 * FRAME_SIZE as u64);
        assert_eq!(alloc.take_run(94), None, "frames 0..5 are too few, 6..100 was taken");
        alloc.unpin_frame(5).unwrap();
        assert_eq!(alloc.take_run(5).unwrap().addr(), 0);
    }

    /// The managed frames are the available range minus the used ranges,
    /// whatever order the used ranges come in and however they overlap, sit
    /// next to each other, cross a chunk boundary or run past the end; a
    /// cap keeps the lowest of them.  The seeding builds each free stretch
    /// as one run.
    #[test]
    fn init_ranges_keeps_the_free_stretches_and_a_cap_the_lowest() {
        let frames = (3 << 16) + 1000;
        let range = |a: usize, b: usize| {
            PhysRange::with_end((a * FRAME_SIZE) as u64, (b * FRAME_SIZE) as u64)
        };
        let used = [
            range(10, 20),
            range(15, 25), // overlapping the first
            range(30, 40),
            range(40, 50), // next to the one before
            range(5, 8),   // out of order, and empty next
            range(60, 60),
            range(1 << 16, (1 << 16) + 7), // across nothing: inside the second chunk
            range((1 << 16) - 3, (1 << 16) + 1), // across the chunk boundary
            range(frames + 5, frames + 9), // past the end
        ];
        let holes = [(5u32, 8u32), (10, 25), (30, 50), ((1 << 16) - 3, (1 << 16) + 7)];
        let model: Vec<u32> = (0..frames as u32)
            .filter(|frame| !holes.iter().any(|&(a, b)| a <= *frame && *frame < b))
            .collect();

        let alloc = PageAlloc::new();
        alloc.init_ranges(frames_phys(frames), used.iter().cloned(), None).unwrap();
        assert_eq!(alloc.total_managed(), model.len());
        let dirty: Vec<u32> = alloc.evictable_dirty().iter().collect();
        assert_eq!(dirty, model, "every free frame, lowest first, and no other");

        let capped = PageAlloc::new();
        capped.init_ranges(frames_phys(frames), used.iter().cloned(), Some(20)).unwrap();
        assert_eq!(capped.total_managed(), 20);
        let dirty: Vec<u32> = capped.evictable_dirty().iter().collect();
        assert_eq!(dirty, model[..20].to_vec(), "a cap keeps the lowest managed frames");

        // A used range that covers the whole available range leaves nothing.
        let none = PageAlloc::new();
        none.init_ranges(frames_phys(16), core::iter::once(range(0, 16)), Some(0)).unwrap();
        assert_eq!(none.total_managed(), 0);
        let none = PageAlloc::new();
        none.init_ranges(frames_phys(16), core::iter::once(range(0, 16)), None).unwrap();
        assert_eq!(none.total_managed(), 0, "with no cap either");
    }

    /// Test 4 (MEM-07 ordering): the High-Water Pager zeroes outside
    /// `PAGE_ALLOC`, and `alloc_clean` drops Rank 70 before `evict_fn`,
    /// which legally acquires `PAGE_CACHE` (Rank 20) and re-enters
    /// `PAGE_ALLOC` (Rank 70).
    #[test]
    fn high_water_refill_and_evictor_run_without_the_page_alloc_lock() {
        use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        static PAGE_CACHE_LOCK: crate::mcslock::Lock<()> =
            crate::mcslock::Lock::new_ranked("test_palloc_page_cache", LockRank::PageCache, ());

        let alloc = allocator(64);
        let zeroed = AtomicUsize::new(0);
        let moved = alloc.refill_clean_pool(|pa| {
            assert_eq!(pa.addr() % FRAME_SIZE as u64, 0);
            zeroed.fetch_add(1, AtomicOrdering::Relaxed);
        });
        assert_eq!(moved, alloc.target_clean());
        assert_eq!(moved, 64 * CLEAN_TARGET_PCT / 100);
        assert_eq!(zeroed.load(AtomicOrdering::Relaxed), moved);
        assert!(moved >= alloc.low_water_mark().min(moved));

        // Exhaust every managed frame.
        let mut first = None;
        loop {
            match alloc.alloc_clean(|_| {}, |_| 0) {
                Ok(pa) => {
                    first.get_or_insert(pa);
                }
                Err(PageAllocError::OutOfSpace) => break,
                Err(other) => panic!("unexpected alloc error: {other:?}"),
            }
        }
        let first = first.expect("at least one frame");

        // evict_fn is called with PAGE_ALLOC released: taking the Rank-20
        // lock here would panic on a rank assertion if Rank 70 were held.
        let pa = alloc
            .alloc_clean(
                |_| {},
                |_batch| {
                    let node = LockNode::new();
                    let _page_cache = PAGE_CACHE_LOCK.lock(&node);
                    alloc.free_frame(first).expect("reclaim one active frame");
                    1
                },
            )
            .expect("reclaim and retry");
        assert_eq!(pa, first);
    }

    /// Test 5c (MEM-15 starvation guard): `alloc_clean` asks the arch evictor
    /// for [`EVICT_BATCH_FRAMES`] per attempt, not one frame.  A single
    /// reclaimed frame returns to the shared dirty pool and a peer CPU can
    /// take it before this caller retries — the measured live failure where
    /// two pressure workers starved each other to `OutOfSpace` while the
    /// cache was still reclaimable.
    #[test]
    fn alloc_clean_requests_the_reclaim_batch() {
        let alloc = allocator(8);
        let mut last = None;
        loop {
            match alloc.alloc_clean(|_| {}, |_| 0) {
                Ok(pa) => last = Some(pa),
                Err(PageAllocError::OutOfSpace) => break,
                Err(other) => panic!("unexpected alloc error: {other:?}"),
            }
        }
        let victim = last.expect("at least one frame");

        let mut requested = 0;
        let pa = alloc
            .alloc_clean(
                |_| {},
                |batch| {
                    requested = batch;
                    alloc.free_frame(victim).expect("reclaim one active frame");
                    1
                },
            )
            .expect("the reclaimed frame satisfies the retry");
        assert_eq!(requested, EVICT_BATCH_FRAMES);
        assert_eq!(pa, victim);
    }

    /// Test 5 (MEM-07 cap): the bootarg parser and the managed-frame cap.
    #[test]
    fn max_frames_bootarg_caps_managed_frames() {
        assert_eq!(parse_max_frames_bootarg("palloc_max_frames=2048"), Some(2048));
        assert_eq!(parse_max_frames_bootarg("quiet palloc_max_frames=7 console=0"), Some(7));
        assert_eq!(parse_max_frames_bootarg("palloc_max_frames=0"), None);
        assert_eq!(parse_max_frames_bootarg("palloc_max_frames=abc"), None);
        assert_eq!(parse_max_frames_bootarg("xpalloc_max_frames=9"), None);
        assert_eq!(parse_max_frames_bootarg("palloc_max_frames"), None);

        let alloc = PageAlloc::new();
        alloc
            .init_ranges(frames_phys(64), core::iter::empty(), Some(20))
            .unwrap();
        assert_eq!(alloc.total_managed(), 20);
        assert_eq!(alloc.evictable_dirty().len(), 20);
        assert_eq!(alloc.target_clean(), 20 * CLEAN_TARGET_PCT / 100);
    }

    /// Test 5b (MEM-07 empty): freeing into empty pools and double-free.
    #[test]
    fn free_into_empty_pools_and_double_free_are_clean() {
        let alloc = allocator(8);
        let pa = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
        alloc.free_frame(pa).unwrap();
        assert!(alloc.evictable_dirty().contains(phys_to_pfn(pa).unwrap()));
        assert_eq!(alloc.free_frame(pa), Err(PageAllocError::NotAllocated));

        let pinned = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
        alloc.pin_frame(phys_to_pfn(pinned).unwrap()).unwrap();
        assert_eq!(alloc.free_frame(pinned), Err(PageAllocError::NotAllocated));

        let empty = PageAlloc::new();
        assert_eq!(
            empty.alloc_clean(|_| {}, |_| 0),
            Err(PageAllocError::OutOfSpace),
            "empty pools ask the evictor, then fail cleanly"
        );
    }

    /// The pool targets are sizes, not shares of the machine (SCALE-AUDIT
    /// M7): past a point the clean target and the low-water mark stop
    /// growing with RAM.
    #[test]
    fn the_pool_targets_stop_growing_with_the_machine() {
        // A 4 GiB machine: a million frames, well past both ceilings.
        let big = PageAlloc::new();
        big.init_ranges(frames_phys(1 << 20), core::iter::empty(), None).unwrap();
        assert_eq!(big.total_managed(), 1 << 20);
        assert_eq!(big.evictable_dirty().len(), 1 << 20, "every managed frame starts dirty");
        assert_eq!(big.target_clean(), CLEAN_TARGET_MAX, "64 MiB, not 15% of 4 GiB");
        assert_eq!(big.low_water_mark(), LOW_WATER_MAX, "16 MiB, not 5% of 4 GiB");

        // Small machines keep the percentages.
        let small = allocator(64);
        assert_eq!(small.target_clean(), 64 * CLEAN_TARGET_PCT / 100);
        assert_eq!(small.low_water_mark(), LOW_WATER_MIN);

        // The ceilings are reached where the percentage passes them.
        let n = CLEAN_TARGET_MAX * 100 / CLEAN_TARGET_PCT;
        assert_eq!(clean_target(n), CLEAN_TARGET_MAX - 1, "15% of one frame below");
        assert_eq!(clean_target(n + 1), CLEAN_TARGET_MAX);
        assert_eq!(clean_target(n * 100), CLEAN_TARGET_MAX);
        let n = LOW_WATER_MAX * 100 / 5;
        assert_eq!(low_water(n), LOW_WATER_MAX);
        assert_eq!(low_water(n - 1), (n - 1) * 5 / 100, "5% of one frame below");
        assert_eq!(low_water(n * 100), LOW_WATER_MAX);
        assert_eq!(low_water(1), LOW_WATER_MIN);
    }

    /// Two threads allocate/evict and churn
    /// nested pins; zero duplicate frames, zero pinned frames handed to the
    /// evictor, zero rank violations, and `pinned_skipped > 0`.
    #[test]
    #[cfg_attr(miri, ignore = "does not terminate under Miri's scheduler: one seed passed, a second spun for 40 minutes")]
    fn pin_guard_and_concurrent_alloc_evict() {
        use std::collections::HashSet;
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use std::sync::{Arc, Mutex};

        let _stats = stats_test_guard();
        reset_evictor_stats();

        static PAGE_CACHE_LOCK: crate::mcslock::Lock<()> =
            crate::mcslock::Lock::new_ranked("test_palloc_concurrent_page_cache", LockRank::PageCache, ());

        let alloc = Arc::new(allocator(256));
        // Sixteen frames the pin thread keeps pinned for the whole run.
        let pinned: Vec<PhysAddr> = (0..16)
            .map(|_| {
                let pa = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
                alloc.pin_frame(phys_to_pfn(pa).unwrap()).unwrap();
                pa
            })
            .collect();
        let pinned = Arc::new(pinned);

        let retired = Arc::new(Mutex::new(Vec::<PhysAddr>::new()));
        let outstanding = Arc::new(Mutex::new(HashSet::<u32>::new()));
        let stop = Arc::new(AtomicBool::new(false));

        std::thread::scope(|scope| {
            // Thread 1: nested pin/unpin churn; the pin count never reaches
            // zero, so no frame in `pinned` is ever evictable.
            let pin_alloc = Arc::clone(&alloc);
            let pin_list = Arc::clone(&pinned);
            let pin_stop = Arc::clone(&stop);
            let pinner = scope.spawn(move || {
                while !pin_stop.load(AtomicOrdering::Relaxed) {
                    for pa in pin_list.iter() {
                        pin_alloc.pin_frame(phys_to_pfn(*pa).unwrap()).unwrap();
                    }
                    for pa in pin_list.iter() {
                        assert!(pin_alloc.is_pinned(phys_to_pfn(*pa).unwrap()));
                        pin_alloc.unpin_frame(phys_to_pfn(*pa).unwrap()).unwrap();
                    }
                }
            });

            // Thread 0: allocate, break the low-water mark, and run an
            // evictor that observes pinned frames (counted) and frees only
            // retired frames.
            let ev_alloc = Arc::clone(&alloc);
            let ev_pinned = Arc::clone(&pinned);
            let ev_retired = Arc::clone(&retired);
            let ev_outstanding = Arc::clone(&outstanding);
            let allocator_thread = scope.spawn(move || {
                let mut mine: Vec<PhysAddr> = Vec::new();
                for _ in 0..2_000 {
                    if mine.len() >= 32 {
                        let pa = mine.remove(0);
                        let pfn = phys_to_pfn(pa).unwrap();
                        assert!(ev_outstanding.lock().unwrap().remove(&pfn));
                        ev_retired.lock().unwrap().push(pa);
                    }
                    let result = ev_alloc.alloc_clean(
                        |_| {},
                        |_batch| {
                            let node = LockNode::new();
                            let _page_cache = PAGE_CACHE_LOCK.lock(&node);
                            for pa in ev_pinned.iter() {
                                if ev_alloc.is_pinned(phys_to_pfn(*pa).unwrap()) {
                                    record_pinned_skipped();
                                }
                            }
                            let mut retired = ev_retired.lock().unwrap();
                            if let Some(pa) = retired.pop() {
                                drop(retired);
                                ev_alloc.free_frame(pa).expect("retired frames are unpinned and active");
                                1
                            } else {
                                0
                            }
                        },
                    );
                    match result {
                        Ok(pa) => {
                            let pfn = phys_to_pfn(pa).unwrap();
                            assert!(
                                ev_outstanding.lock().unwrap().insert(pfn),
                                "frame {pfn} handed out twice"
                            );
                            mine.push(pa);
                        }
                        Err(PageAllocError::OutOfSpace) => break,
                        Err(other) => panic!("unexpected alloc error: {other:?}"),
                    }
                }
                mine
            });

            let mine = allocator_thread.join().expect("allocator thread");
            stop.store(true, AtomicOrdering::Relaxed);
            pinner.join().expect("pin thread");
            drop(mine);
        });

        for pa in pinned.iter() {
            assert!(alloc.is_pinned(phys_to_pfn(*pa).unwrap()), "pinned frames stay pinned");
        }
        assert!(evictor_stats().pinned_skipped > 0, "the evictor saw pinned frames");
    }

    /// A window with one dirty frame is no block
    /// until the refill zeroes it; once all 512 frames are clean with empty
    /// residency, the window becomes a block and its 512 frames leave the 4 KiB
    /// pools.
    #[test]
    fn clean_window_graduates_to_block_only_after_last_dirty_frame_is_zeroed() {
        let alloc = allocator(FRAMES_PER_BLOCK);
        assert_eq!(alloc.free_blocks(), 0);
        assert!(!alloc.is_free_block(0));

        // 511 clean + 1 dirty: still no block.
        assert_eq!(alloc.refill_clean_batch(FRAMES_PER_BLOCK - 1, |_| {}), FRAMES_PER_BLOCK - 1);
        assert_eq!(alloc.free_blocks(), 0, "one dirty frame prevents block formation");
        assert!(!alloc.is_free_block(0));
        let (clean, dirty, active, _) = alloc.pool_lens();
        assert_eq!((clean, dirty, active), (511, 1, 0));

        // Zero the last dirty frame: the window becomes a block and leaves the
        // 4 KiB pools.
        assert_eq!(alloc.refill_clean_batch(1, |_| {}), 1);
        assert_eq!(alloc.free_blocks(), 1);
        assert!(alloc.is_free_block(0));
        let (clean, dirty, active, _) = alloc.pool_lens();
        assert_eq!((clean, dirty, active), (0, 0, 0), "block frames leave the 4 KiB pools");
    }

    /// `alloc_block` hands out an aligned, zeroed run
    /// (zeroing outside `PAGE_ALLOC` only when dirty), `free_block` returns it
    /// to the block class and rejects double-free/misaligned/pinned blocks, and
    /// `demote_block` turns a live block into 512 active 4 KiB frames whose
    /// individual frees graduate back to a block once refilled.
    #[test]
    fn alloc_free_and_demote_block_round_trip() {
        use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        static PAGE_CACHE_LOCK: crate::mcslock::Lock<()> =
            crate::mcslock::Lock::new_ranked("test_palloc_block_zero", LockRank::PageCache, ());

        let alloc = allocator(2 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.refill_clean_batch(2 * FRAMES_PER_BLOCK, |_| {}), 2 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.free_blocks(), 2);

        // Clean block requires zero calls to `zero_frame`.
        let zeroed = AtomicUsize::new(0);
        let b0 = alloc
            .alloc_block(|pa| {
                // Taking Rank 20 panics if PAGE_ALLOC (Rank 70) is held.
                let node = LockNode::new();
                let _g = PAGE_CACHE_LOCK.lock(&node);
                assert_eq!(pa.addr() % FRAME_SIZE as u64, 0);
                zeroed.fetch_add(1, AtomicOrdering::Relaxed);
            })
            .expect("first block");
        assert_eq!(b0.addr(), 0);
        assert_eq!(b0.addr() % BLOCK_SIZE as u64, 0);
        assert_eq!(zeroed.load(AtomicOrdering::Relaxed), 0, "clean block needs no zeroing");
        assert_eq!(alloc.free_blocks(), 1);
        assert_eq!(alloc.active_blocks(), 1);
        assert!(alloc.is_active_block(b0));
        // Undemoted block frame cannot be freed as a 4 KiB frame.
        assert_eq!(alloc.free_frame(b0), Err(PageAllocError::NotAllocated));
        // Misaligned free_block is rejected.
        assert_eq!(
            alloc.free_block(PhysAddr::new(FRAME_SIZE as u64)),
            Err(PageAllocError::MisalignedAddr)
        );
        // Pinned sub-frame blocks free_block.
        alloc.pin_frame(7).unwrap();
        assert_eq!(alloc.free_block(b0), Err(PageAllocError::NotAllocated));
        alloc.unpin_frame(7).unwrap();

        // Freeing b0 returns it to blocks_free (dirty); double-free rejected.
        alloc.free_block(b0).unwrap();
        assert_eq!(alloc.free_block(b0), Err(PageAllocError::NotAllocated));
        assert_eq!(alloc.free_blocks(), 2);
        assert_eq!(alloc.active_blocks(), 0);

        // Re-allocating b0 (lowest window) zeroes all 512 frames outside lock.
        let b0_again = alloc
            .alloc_block(|pa| {
                // Taking Rank 20 panics if PAGE_ALLOC (Rank 70) is held.
                let node = LockNode::new();
                let _g = PAGE_CACHE_LOCK.lock(&node);
                assert_eq!(pa.addr() % FRAME_SIZE as u64, 0);
                zeroed.fetch_add(1, AtomicOrdering::Relaxed);
            })
            .expect("reallocated dirty block");
        assert_eq!(b0_again, b0);
        assert_eq!(zeroed.load(AtomicOrdering::Relaxed), FRAMES_PER_BLOCK);

        // Demoting b0 converts it into 512 active 4 KiB frames; free_block is
        // now rejected, and freeing + zeroing all 512 reforms the block.
        alloc.demote_block(b0).unwrap();
        assert!(!alloc.is_active_block(b0));
        assert_eq!(alloc.free_block(b0), Err(PageAllocError::NotAllocated));
        for i in 0..FRAMES_PER_BLOCK {
            alloc.free_frame(PhysAddr::new((i * FRAME_SIZE) as u64)).unwrap();
        }
        assert_eq!(alloc.free_blocks(), 1, "still dirty until refilled");
        assert_eq!(alloc.refill_clean_batch(FRAMES_PER_BLOCK, |_| {}), FRAMES_PER_BLOCK);
        assert_eq!(alloc.free_blocks(), 2, "window reforms as a block");
    }

    /// A 4 KiB allocation never carves a block while
    /// any frame is free in `clean` or `dirty`, and carves one (512 clean
    /// frames: 1 active + 511 clean) when neither pool has a free frame.
    #[test]
    fn four_kib_alloc_never_carves_while_free_frames_exist_and_carves_when_empty() {
        // Window 0 (0..512) + 4 extra frames (512..516).
        let alloc = allocator(FRAMES_PER_BLOCK + 4);
        assert_eq!(alloc.refill_clean_batch(FRAMES_PER_BLOCK, |_| {}), FRAMES_PER_BLOCK);
        assert_eq!(alloc.free_blocks(), 1, "window 0 is a block");
        let (clean, dirty, _, _) = alloc.pool_lens();
        assert_eq!((clean, dirty), (0, 4), "4 frames remain in dirty");

        // All 4 dirty frames satisfy 4 KiB allocations without carving window 0.
        for expected_pfn in 512u64..516 {
            let pa = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
            assert_eq!(pa.addr(), expected_pfn * FRAME_SIZE as u64);
            assert_eq!(alloc.free_blocks(), 1, "block stays intact while 4 KiB frames exist");
        }

        // Now both 4 KiB pools are empty; the next 4 KiB allocation carves window 0.
        let carved = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
        assert_eq!(carved.addr(), 0);
        assert_eq!(alloc.free_blocks(), 0, "block carved");
        let (clean, dirty, active, _) = alloc.pool_lens();
        assert_eq!((clean, dirty, active), (511, 0, 5), "511 clean frames left after carving");
    }

    /// Managed count, low-water, High-Water
    /// target, `free_frames_approx`, and `deficit_to_target` count a block as
    /// 512 frames; `palloc_high_first` reverses block hand-out order; and
    /// `block_reserve=<n>` parses cleanly.
    #[test]
    fn blocks_count_as_512_frames_and_high_first_reverses_block_order() {
        let alloc = allocator(4 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.total_managed(), 4 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.block_reserve(), DEFAULT_BLOCK_RESERVE);
        alloc.set_block_reserve(12);
        assert_eq!(alloc.block_reserve(), 12);

        // Zero all 4 windows into blocks: free_frames_approx and deficit see
        // all 2048 frames even though clean and dirty are both empty.
        assert_eq!(alloc.refill_clean_batch(4 * FRAMES_PER_BLOCK, |_| {}), 4 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.free_blocks(), 4);
        assert_eq!(alloc.free_frames_approx(), 4 * FRAMES_PER_BLOCK);
        assert_eq!(alloc.deficit_to_target(), 0);
        // High-Water refill sees clean_equiv >= target_clean and does 0 work.
        assert_eq!(alloc.refill_clean_pool(|_| {}), 0);

        // Default order: lowest block first (0, 1, 2, 3).
        let got: Vec<u64> = (0..4)
            .map(|_| alloc.alloc_block(|_| {}).unwrap().addr() / BLOCK_SIZE as u64)
            .collect();
        assert_eq!(got, vec![0, 1, 2, 3]);
        assert_eq!(alloc.alloc_block(|_| {}), Err(PageAllocError::OutOfSpace));

        // High-first order: highest block first (3, 2, 1, 0).
        let hi = allocator(4 * FRAMES_PER_BLOCK);
        hi.set_high_first();
        assert_eq!(hi.refill_clean_batch(4 * FRAMES_PER_BLOCK, |_| {}), 4 * FRAMES_PER_BLOCK);
        let got_hi: Vec<u64> = (0..4)
            .map(|_| hi.alloc_block(|_| {}).unwrap().addr() / BLOCK_SIZE as u64)
            .collect();
        assert_eq!(got_hi, vec![3, 2, 1, 0]);

        // Unrefilled dirty RAM fallback also respects high_first and zeroes
        // outside the lock.
        let unrefilled = allocator(3 * FRAMES_PER_BLOCK);
        unrefilled.set_high_first();
        assert_eq!(unrefilled.free_blocks(), 0);
        let top = unrefilled.alloc_block(|_| {}).unwrap();
        assert_eq!(top.addr(), 2 * BLOCK_SIZE as u64);

        // Bootarg parser.
        assert_eq!(parse_block_reserve_bootarg("block_reserve=32"), Some(32));
        assert_eq!(parse_block_reserve_bootarg("quiet block_reserve=0 console=0"), Some(0));
        assert_eq!(parse_block_reserve_bootarg("block_reserve=abc"), None);
        assert_eq!(parse_block_reserve_bootarg("xblock_reserve=8"), None);
        assert_eq!(parse_block_reserve_bootarg("block_reserve"), None);
    }
}
