//! Portable page-out, page-in, kernel pager, and epoch quarantine engine
//! (Phase 17, plan 17-02, MEM-21/MEM-23, D-01/D-05/D-07/D-08/D-09/D-10/D-12/D-13).
//!
//! Safe Rust only (mounted under `#[forbid(unsafe_code)]` in `port/src/lib.rs`).
//!
//! Lock hierarchy (D-19, `port/src/smp.rs`):
//!   `PageCache(20)` < `VmShared(30)` < `ProcTable(50)`
//!     < `SwapStore(55)` < `SwapIndex(56)` < `PageOut(57)`
//!     < `RunQueue(60)` < `PageAlloc(70)`.
//!
//! Invariants preserved by every method in this module:
//! - No two of `SwapStore(55)`, `SwapIndex(56)`, `PageOut(57)` ever nest.
//! - `ProcTable(50) -> PageOut(57)` is strictly ascending (used in Pass A,
//!   fault cancel, and Pass B atomic handoff).
//! - No frame allocation happens while holding `PageOut(57)`, `SwapIndex(56)`,
//!   or `SwapStore(55)` locks; `SwapIndex` and `Lz4ZramPool` use non-evicting
//!   frame allocation so page-out never recurses into eviction.
//! - Quarantine uses a pre-allocated ring buffer (zero heap allocation on the
//!   page-out path).
//! - No device or 9P RPC is ever imported or called here (trap-context rule).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use ds::roaring::RoaringBitmap;

use crate::attach::SharedId;
use crate::framestore::Frames;
use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::mem::PhysAddr;
use crate::smp::{self, LockRank};
use crate::swap::{PagerError, SwapStoreStats, TieredSwapStore};
use crate::swapindex::{
    AnonKey, SpaceId, SpaceTable, SwapAliases, SwapEntry, SwapHandle, SwapIndex, TIER_BLOCK_SWAP,
    TIER_ZRAM_ARENA,
};

/// Maximum anonymous pages a faulting process reclaims from itself before
/// waiting briefly or failing (D-10).
pub const FALLBACK_BATCH_PAGES: usize = 32;

/// Maximum pages processed in one background pager Pass A / Pass B batch.
pub const PAGER_BATCH_PAGES: usize = 32;

/// Fixed pre-allocated capacity of the epoch-quarantine ring (zero heap growth
/// on the page-out path).
pub const QUARANTINE_CAP: usize = 512;

/// Upper bound (milliseconds) a faulting process may sleep waiting for
/// in-flight Pass A / pager reclaim before failing (D-05).
pub const FAULT_WAIT_MAX_MS: u64 = 20;

/// Exact D-13 OOM death string when compressed swap reached its cap (or could
/// not take an arena/index frame).
pub const OOM_ZRAM_FULL: &str = "out of memory: zram full";

/// Exact D-13 OOM death string when RAM is exhausted and no page can leave
/// (e.g. pinned or incompressible with no block device).
pub const OOM_NOTHING_TO_PAGE: &str = "out of memory: nothing to page";

/// Exact D-12 death string when a swapped unit fails its CRC32C check.
pub const SWAP_CORRUPT_PAGE: &str = "swap: corrupt page";

// ---------------------------------------------------------------------------
// 64-bit (35-bit private VPN) Roaring bitmap set (`VpnSet`)
// ---------------------------------------------------------------------------

/// Compressed set of 64-bit virtual page numbers backed by `RoaringBitmap`
/// per 32-bit high band (`hi = (vpn >> 32) as u32`, `lo = vpn as u32`).
///
/// User stacks sit near `0x7fff_f000_0000` (`vpn = 0x7_ffff_0000`, 35 bits),
/// which exceeds `u32::MAX`.  Banding by `vpn >> 32` keeps both low heap VPNs
/// (`band 0`) and high stack VPNs (`band 7`) lossless with O(1) empty checks
/// on first-touch faults.
#[derive(Default)]
pub struct VpnSet {
    bands: BTreeMap<u32, RoaringBitmap>,
    count: usize,
}

impl VpnSet {
    /// An empty VPN set (zero heap allocations).
    pub const fn new() -> Self {
        Self { bands: BTreeMap::new(), count: 0 }
    }

    /// True when the set holds no page numbers.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Cardinality of the set.
    #[inline]
    pub fn len(&self) -> usize {
        self.count
    }

    /// Fast O(1) membership test (`false` immediately when empty).
    #[inline]
    pub fn contains(&self, vpn: u64) -> bool {
        if self.count == 0 {
            return false;
        }
        let hi = (vpn >> 32) as u32;
        let lo = vpn as u32;
        self.bands.get(&hi).is_some_and(|bm| bm.contains(lo))
    }

    /// Insert `vpn`.  Returns `true` if newly inserted.
    pub fn insert(&mut self, vpn: u64) -> bool {
        let hi = (vpn >> 32) as u32;
        let lo = vpn as u32;
        let inserted = self.bands.entry(hi).or_default().insert(lo);
        if inserted {
            self.count += 1;
        }
        inserted
    }

    /// Remove `vpn`.  Returns `true` if it was present.
    pub fn remove(&mut self, vpn: u64) -> bool {
        if self.count == 0 {
            return false;
        }
        let hi = (vpn >> 32) as u32;
        let lo = vpn as u32;
        let mut empty_band = false;
        let removed = if let Some(bm) = self.bands.get_mut(&hi) {
            let r = bm.remove(lo);
            empty_band = bm.is_empty();
            r
        } else {
            false
        };
        if empty_band {
            self.bands.remove(&hi);
        }
        if removed {
            self.count -= 1;
        }
        removed
    }

    /// Snapshot every VPN currently in the set.
    pub fn snapshot_all(&self) -> Vec<u64> {
        if self.count == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.count);
        for (&hi, bm) in &self.bands {
            let prefix = u64::from(hi) << 32;
            for lo in bm.iter() {
                out.push(prefix | u64::from(lo));
            }
        }
        out
    }

    /// Drain every VPN in the set, leaving it empty.
    pub fn drain_all(&mut self) -> Vec<u64> {
        let out = self.snapshot_all();
        self.bands.clear();
        self.count = 0;
        out
    }

    /// Drain every VPN in `[start_vpn, end_vpn)`.
    pub fn drain_range(&mut self, start_vpn: u64, end_vpn: u64) -> Vec<u64> {
        if self.count == 0 || start_vpn >= end_vpn {
            return Vec::new();
        }
        let mut out = Vec::new();
        let hi_start = (start_vpn >> 32) as u32;
        let hi_end = ((end_vpn - 1) >> 32) as u32;
        let mut empty_bands = Vec::new();
        for (&hi, bm) in self.bands.range_mut(hi_start..=hi_end) {
            let prefix = u64::from(hi) << 32;
            let lo_min = if hi == hi_start { start_vpn as u32 } else { 0 };
            let lo_max = if hi == hi_end { (end_vpn - 1) as u32 } else { u32::MAX };
            let mut matched = Vec::new();
            for lo in bm.iter() {
                if lo >= lo_min && lo <= lo_max {
                    matched.push(lo);
                }
            }
            for lo in matched {
                if bm.remove(lo) {
                    self.count -= 1;
                    out.push(prefix | u64::from(lo));
                }
            }
            if bm.is_empty() {
                empty_bands.push(hi);
            }
        }
        for hi in empty_bands {
            self.bands.remove(&hi);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Owner identity and candidate descriptor
// ---------------------------------------------------------------------------

/// Owner of an anonymous page in the swap subsystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerId {
    /// A private process address space or RFMEM shared data space.
    Private(SpaceId),
    /// A `SharedSegment` attached via `segattach`.
    Shared(SharedId),
}

impl OwnerId {
    fn sort_key(self) -> (u8, u16, u32) {
        match self {
            OwnerId::Private(s) => (0, s.slot, u32::from(s.generation)),
            OwnerId::Shared(s) => (1, s.slot, s.generation),
        }
    }

    /// Build the cold-index [`AnonKey`] for `vpn` under this owner.
    #[inline]
    pub fn anon_key(self, vpn: u64) -> AnonKey {
        match self {
            OwnerId::Private(space) => AnonKey::private(space, vpn),
            OwnerId::Shared(seg_id) => AnonKey::shared(seg_id, vpn as u32),
        }
    }

    /// The owner and VPN an index key names.
    pub fn from_key(key: AnonKey) -> Option<(Self, u64)> {
        if let Some((slot, generation, page)) = key.unpack_shared() {
            Some((OwnerId::Shared(SharedId { slot, generation: u32::from(generation) }), u64::from(page)))
        } else {
            key.unpack_private().map(|(space, vpn)| (OwnerId::Private(space), vpn))
        }
    }
}

impl PartialOrd for OwnerId {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OwnerId {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

/// One candidate page picked in Pass A and carried to Pass B without heap
/// allocation (stored in a fixed stack array `[Option<EvictCandidate>; 32]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvictCandidate {
    /// Swap owner (`Private(SpaceId)` or `Shared(SharedId)`).
    pub owner: OwnerId,
    /// Virtual page number (`va >> 12` for private/RFMEM; `offset >> 12` for shared).
    pub vpn: u64,
    /// Page-aligned user VA (private/RFMEM) or byte offset inside segment (shared).
    pub va: usize,
    /// Physical address of the resident 4 KiB frame.
    pub pa: u64,
    /// Architecture-specific `SegKind` tag (for leaf restore on cancel/skip).
    pub kind_code: u8,
    /// Representative owning PID (private/RFMEM) or 0 for shared segment.
    pub pid: u64,
    /// True when `owner` is an RFMEM shared `Data`/`Bss` space.
    pub is_rfmem: bool,
}

/// Outcome of compressing and committing one Pass B / self-reclaim candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassBResult {
    /// Page was compressed, indexed, unmapped from records, and is ready for
    /// immediate physical frame free by the caller.
    SwappedOut,
    /// A fault cancelled `evicting` or the owner exited before commit; any
    /// speculative compressed slot was rolled back.
    Canceled,
    /// Page did not compress below `ZRAM_MAX_COMPRESSED_BYTES` and no block
    /// device is attached; leaf was restored and page remains resident.
    Incompressible,
    /// Zram hit its cap (or could not take an arena/index frame); leaf was
    /// restored and page remains resident.
    SwapFull,
}

/// Result of checking whether a faulting `(owner, vpn)` is in swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageInLookup {
    /// Not swapped — proceed with normal first-touch zero/attach fault.
    NotSwapped,
    /// Another CPU/thread is already paging this exact `(owner, vpn)` in —
    /// yield briefly and retry.
    Busy,
    /// Resident frame left by an RFMEM sibling that already paged it back in
    /// (Task 8); caller attaches `pa` and finishes.
    Resident(u64),
    /// Swapped out under `handle`; caller allocates a frame, calls
    /// `load_swapped_page`, maps it, and finishes.
    Swapped(SwapHandle),
    /// Whole 2 MiB block swapped to 512 units listed in the pinned 4 KiB
    /// handle-table frame at `PhysAddr` (D-06, MEM-24).
    HandleTable(PhysAddr),
}

/// Arch callbacks for reading and freeing pinned 4 KiB handle-table frames
/// holding 512 `SwapHandle`s of a swapped 2 MiB block (D-06, MEM-24).
#[derive(Clone, Copy)]
pub struct HandleTableHooks {
    pub read_frame: fn(PhysAddr, &mut [u8; 4096]),
    pub free_frame: fn(PhysAddr),
}

// ---------------------------------------------------------------------------
// Fixed-capacity epoch quarantine (MEM-23, D-08)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct QuarantineEntry {
    pa: PhysAddr,
    epoch_seq: u64,
}

/// Pre-allocated circular buffer of frames freed under a zero-IPI epoch that
/// must wait until `smp::epoch_passed(seq)` before returning to `PageAlloc`.
struct Quarantine {
    buf: Vec<QuarantineEntry>,
    head: usize,
    len: usize,
}

impl Quarantine {
    fn new(cap: usize) -> Self {
        let mut buf = Vec::with_capacity(cap);
        buf.resize(cap, QuarantineEntry { pa: PhysAddr::new(0), epoch_seq: 0 });
        Self { buf, head: 0, len: 0 }
    }

    fn cap(&self) -> usize {
        self.buf.len()
    }

    fn len(&self) -> usize {
        self.len
    }

    fn push(&mut self, pa: PhysAddr, epoch_seq: u64) -> bool {
        if self.len >= self.cap() {
            return false;
        }
        let tail = (self.head + self.len) % self.cap();
        self.buf[tail] = QuarantineEntry { pa, epoch_seq };
        self.len += 1;
        true
    }

    fn pop_ready(&mut self, out: &mut [PhysAddr]) -> usize {
        let mut popped = 0;
        while popped < out.len() && self.len > 0 {
            let front = self.buf[self.head];
            if !smp::epoch_passed(front.epoch_seq) {
                break;
            }
            out[popped] = front.pa;
            self.head = (self.head + 1) % self.cap();
            self.len -= 1;
            popped += 1;
        }
        popped
    }

    #[cfg(test)]
    fn oldest_seq(&self) -> Option<u64> {
        if self.len == 0 { None } else { Some(self.buf[self.head].epoch_seq) }
    }
}

// ---------------------------------------------------------------------------
// Lock-free pager statistics
// ---------------------------------------------------------------------------

/// Lock-free diagnostic counters exported via `#c/swap` (MEM-22).
#[derive(Default)]
pub struct PagerStats {
    pub passes: AtomicU64,
    pub pages_out: AtomicU64,
    pub pages_in: AtomicU64,
    pub incompressible: AtomicU64,
    pub swap_full: AtomicU64,
    pub evict_canceled: AtomicU64,
    pub corrupt_pages: AtomicU64,
    pub clean_unmapped_reclaimed: AtomicU64,
    pub clean_mapped_reclaimed: AtomicU64,
    pub fallback_pages_out: AtomicU64,
    pub quarantine_drained: AtomicU64,
}

/// Point-in-time snapshot of [`PagerStats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PagerStatsSnapshot {
    pub passes: u64,
    pub pages_out: u64,
    pub pages_in: u64,
    pub incompressible: u64,
    pub swap_full: u64,
    pub evict_canceled: u64,
    pub corrupt_pages: u64,
    pub clean_unmapped_reclaimed: u64,
    pub clean_mapped_reclaimed: u64,
    pub fallback_pages_out: u64,
    pub quarantine_drained: u64,
}

impl PagerStats {
    /// Lock-free snapshot of every counter.
    pub fn snapshot(&self) -> PagerStatsSnapshot {
        PagerStatsSnapshot {
            passes: self.passes.load(Ordering::Relaxed),
            pages_out: self.pages_out.load(Ordering::Relaxed),
            pages_in: self.pages_in.load(Ordering::Relaxed),
            incompressible: self.incompressible.load(Ordering::Relaxed),
            swap_full: self.swap_full.load(Ordering::Relaxed),
            evict_canceled: self.evict_canceled.load(Ordering::Relaxed),
            corrupt_pages: self.corrupt_pages.load(Ordering::Relaxed),
            clean_unmapped_reclaimed: self.clean_unmapped_reclaimed.load(Ordering::Relaxed),
            clean_mapped_reclaimed: self.clean_mapped_reclaimed.load(Ordering::Relaxed),
            fallback_pages_out: self.fallback_pages_out.load(Ordering::Relaxed),
            quarantine_drained: self.quarantine_drained.load(Ordering::Relaxed),
        }
    }
}

// ---------------------------------------------------------------------------
// Per-owner swap state under LockRank::PageOut (57)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OwnerSwapState {
    swapped: VpnSet,
    evicting: VpnSet,
    paging_in: VpnSet,
    /// A Tier-1 -> Tier-2 spill owns this page's index entry; a fault
    /// retries until the remap completes.
    spilling: VpnSet,
    clock_hand: usize,
}

struct PagerState {
    owners: BTreeMap<OwnerId, OwnerSwapState>,
    quarantine: Quarantine,
    in_flight_pass_a: usize,
    rr_cursor: usize,
    spill_cursor: usize,
}

impl PagerState {
    fn new() -> Self {
        Self {
            owners: BTreeMap::new(),
            quarantine: Quarantine::new(QUARANTINE_CAP),
            in_flight_pass_a: 0,
            rr_cursor: 0,
            spill_cursor: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Core portable engine (`PageOutEngine<F: Frames>`)
// ---------------------------------------------------------------------------

/// Complete portable swap & page-out engine, parameterized over frame backing
/// `F: Frames` so both architectures run the exact same state machine and host
/// tests verify every path on `HeapFrames` with zero global state.
pub struct PageOutEngine<F: Frames> {
    /// Address-space ID allocator and refcounts (`LockRank::SwapIndex` = 56).
    pub spaces: SpaceTable,
    /// Cold frame-backed `GrowingTpht` swap index (`LockRank::SwapIndex` = 56).
    pub index: SwapIndex<F>,
    /// Shared-handle alias refcounts for non-RFMEM forks (`LockRank::SwapIndex` = 56).
    pub aliases: SwapAliases,
    /// Two-tier compressed RAM + block-seam store (`LockRank::SwapStore` = 55).
    pub store: TieredSwapStore,
    /// Per-owner bitmaps, clock hands, and epoch quarantine (`LockRank::PageOut` = 57).
    state: IrqSpinLock<PagerState>,
    /// Lock-free diagnostic counters.
    pub stats: PagerStats,
    /// Arch hooks for reading/freeing 4 KiB handle-table frames (D-06).
    handle_hooks: Option<HandleTableHooks>,
    /// Non-zero while a fork is aliasing swapped handles; the Tier-2 spill
    /// stays out of the way so it cannot free a handle the fork is about
    /// to alias.
    forking: AtomicUsize,
    /// Spills past the fork gate.  The fork raises `forking`, then waits
    /// for this to reach zero before it aliases anything.
    spills: AtomicUsize,
}

/// RAII marker for the fork-alias window.
struct ForkGuard<'a> {
    forking: &'a AtomicUsize,
}

impl<'a> ForkGuard<'a> {
    fn enter(forking: &'a AtomicUsize, spills: &'a AtomicUsize) -> Self {
        forking.fetch_add(1, Ordering::SeqCst);
        let mut spins = 0u32;
        while spills.load(Ordering::SeqCst) != 0 {
            if spins.is_multiple_of(1024) {
                // The pager must run to finish the in-flight spill; a pure
                // spin here starves it (the fork caller holds PROC_TABLE,
                // which the spill does not need).
                let _ = crate::kproc::sleep_ms(1);
            }
            core::hint::spin_loop();
            spins = spins.wrapping_add(1);
        }
        Self { forking }
    }
}

impl Drop for ForkGuard<'_> {
    fn drop(&mut self) {
        self.forking.fetch_sub(1, Ordering::SeqCst);
    }
}

/// RAII marker for a spill in the fork gate.
struct SpillGuard<'a>(&'a AtomicUsize);

impl Drop for SpillGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<F: Frames> PageOutEngine<F> {
    /// Construct a fresh engine wrapping `store`.
    pub fn new(store: TieredSwapStore) -> Self {
        Self {
            spaces: SpaceTable::new(),
            index: SwapIndex::new(),
            aliases: SwapAliases::new(),
            store,
            state: IrqSpinLock::new("page_out", LockRank::PageOut, PagerState::new()),
            stats: PagerStats::default(),
            handle_hooks: None,
            forking: AtomicUsize::new(0),
            spills: AtomicUsize::new(0),
        }
    }

    /// Register arch hooks for 2 MiB block handle-table frames (D-06).
    pub fn set_handle_table_hooks(&mut self, hooks: HandleTableHooks) {
        self.handle_hooks = Some(hooks);
    }

    /// Snapshot of compressed store statistics (`#c/swap`).
    pub fn store_stats(&self) -> SwapStoreStats {
        self.store.stats()
    }

    /// Snapshot of pager counters (`#c/swap`).
    pub fn pager_stats(&self) -> PagerStatsSnapshot {
        self.stats.snapshot()
    }

    /// Record one completed background pager pass.
    pub fn record_pass(&self) {
        self.stats.passes.fetch_add(1, Ordering::Relaxed);
    }

    /// Record unmapped clean frames reclaimed without a TLB flush.
    pub fn record_clean_unmapped(&self, n: u64) {
        self.stats.clean_unmapped_reclaimed.fetch_add(n, Ordering::Relaxed);
    }

    /// Record mapped clean frames reclaimed via epoch + quarantine.
    pub fn record_clean_mapped(&self, n: u64) {
        self.stats.clean_mapped_reclaimed.fetch_add(n, Ordering::Relaxed);
    }

    /// Next round-robin cursor value (for fair multi-owner Pass A scanning).
    pub fn next_rr_cursor(&self) -> usize {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        let cur = st.rr_cursor;
        st.rr_cursor = cur.wrapping_add(1);
        cur
    }

    // -- Address-space and owner lifecycle -----------------------------------

    /// Allocate a fresh [`SpaceId`] with refcount 1 (`SwapIndex(56)`).
    pub fn alloc_space(&self) -> Result<SpaceId, &'static str> {
        self.spaces.alloc().ok_or("swap: space table full")
    }

    /// Increment refcount of an existing [`SpaceId`] (`rfork(RFMEM)`).
    pub fn acquire_space(&self, id: SpaceId) -> Result<(), &'static str> {
        if self.spaces.retain(id) { Ok(()) } else { Err("swap: stale space id") }
    }

    /// Drop one member of `id`.  When the last member leaves, clears every
    /// `evicting` bit, drains every swapped VPN from `SwapIndex`, releases
    /// aliases, frees unaliased swap slots, and invokes `release_resident(pa)`
    /// for any `SwapEntry::Resident(pa)` anchor.
    pub fn release_space(&self, id: SpaceId, release_resident: impl FnMut(u64)) {
        if !self.spaces.release(id) {
            return;
        }
        self.destroy_owner(OwnerId::Private(id), release_resident);
    }

    /// Tear down all swap state for a `SharedSegment` when its last holder
    /// detaches or exits.
    pub fn destroy_shared_seg(&self, id: SharedId) {
        self.destroy_owner(OwnerId::Shared(id), |_| {});
    }

    fn destroy_owner(&self, owner: OwnerId, mut release_resident: impl FnMut(u64)) {
        let swapped = {
            let node = LockNode::new();
            let mut st = self.state.lock(&node);
            let Some(mut entry) = st.owners.remove(&owner) else {
                return;
            };
            st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(entry.evicting.len());
            let _ = entry.spilling.drain_all();
            entry.swapped.drain_all()
        };
        for vpn in swapped {
            self.drop_swapped_key(owner.anon_key(vpn), &mut release_resident);
        }
    }

    /// Drain swapped VPNs in `[start_vpn, end_vpn)` for `owner` (`segdetach`,
    /// `segfree`, `brk` shrink).  No-op with zero allocations when empty.
    pub fn drain_span(
        &self,
        owner: OwnerId,
        start_vpn: u64,
        end_vpn: u64,
        mut release_resident: impl FnMut(u64),
    ) -> usize {
        let drained = {
            let node = LockNode::new();
            let mut guard = self.state.lock(&node);
            let st = &mut *guard;
            let Some(entry) = st.owners.get_mut(&owner) else {
                return 0;
            };
            let ev = entry.evicting.drain_range(start_vpn, end_vpn);
            st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(ev.len());
            let _ = entry.spilling.drain_range(start_vpn, end_vpn);
            entry.swapped.drain_range(start_vpn, end_vpn)
        };
        let n = drained.len();
        for vpn in drained {
            self.drop_swapped_key(owner.anon_key(vpn), &mut release_resident);
        }
        n
    }

    /// Move already-swapped VPNs in `[start_vpn, end_vpn)` from `from` to `to`
    /// when a process enters its first `rfork(RFMEM)` family (zero RAM frames
    /// allocated).
    pub fn move_swapped_vpns(
        &self,
        from: SpaceId,
        to: SpaceId,
        start_vpn: u64,
        end_vpn: u64,
    ) -> Result<usize, &'static str> {
        let vpns = {
            let node = LockNode::new();
            let mut st = self.state.lock(&node);
            let Some(entry) = st.owners.get_mut(&OwnerId::Private(from)) else {
                return Ok(0);
            };
            entry.swapped.drain_range(start_vpn, end_vpn)
        };
        if vpns.is_empty() {
            return Ok(0);
        }
        let mut moved = Vec::with_capacity(vpns.len());
        for (idx, &vpn) in vpns.iter().enumerate() {
            let src_key = AnonKey::private(from, vpn);
            let Some(entry) = self.index.remove(src_key) else {
                continue;
            };
            let dst_key = AnonKey::private(to, vpn);
            if let Err(err) = self.index.insert(dst_key, entry) {
                // Best-effort restore on index OOM so no entry or remaining VPN is lost.
                let _ = self.index.insert(src_key, entry);
                let node = LockNode::new();
                let mut st = self.state.lock(&node);
                {
                    let src_owner = st.owners.entry(OwnerId::Private(from)).or_default();
                    for &rem in &vpns[idx..] {
                        src_owner.swapped.insert(rem);
                    }
                }
                if !moved.is_empty() {
                    let dst_owner = st.owners.entry(OwnerId::Private(to)).or_default();
                    for &already in &moved {
                        let _ = dst_owner.swapped.insert(already);
                    }
                }
                return Err(err);
            }
            moved.push(vpn);
        }
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        let dst_owner = st.owners.entry(OwnerId::Private(to)).or_default();
        for &vpn in &moved {
            dst_owner.swapped.insert(vpn);
        }
        Ok(moved.len())
    }

    fn drop_swapped_key(&self, key: AnonKey, release_resident: &mut impl FnMut(u64)) {
        let Some(entry) = self.index.remove(key) else {
            return;
        };
        match entry {
            SwapEntry::Swapped(handle) => {
                if self.aliases.release(handle) {
                    self.store.free_swap_slot(handle);
                }
            }
            SwapEntry::Resident(pa) => {
                release_resident(pa.addr());
            }
            SwapEntry::HandleTable(ht_pa) => {
                if let Some(hooks) = self.handle_hooks {
                    let mut raw = alloc::boxed::Box::new([0u8; 4096]);
                    (hooks.read_frame)(ht_pa, &mut raw);
                    for chunk in raw.chunks_exact(8) {
                        let h = SwapHandle(u64::from_le_bytes(chunk.try_into().unwrap()));
                        if self.aliases.release(h) {
                            self.store.free_swap_slot(h);
                        }
                    }
                    (hooks.free_frame)(ht_pa);
                }
            }
        }
    }

    // -- Clock hand & bitmap queries -----------------------------------------

    /// Fast O(1) check whether `(owner, vpn)` is currently swapped out.
    pub fn is_swapped(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let st = self.state.lock(&node);
        st.owners.get(&owner).is_some_and(|o| o.swapped.contains(vpn))
    }

    /// True if `(owner, vpn)` is currently marked `evicting` (Pass A in flight).
    pub fn is_evicting(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let st = self.state.lock(&node);
        st.owners.get(&owner).is_some_and(|o| o.evicting.contains(vpn))
    }

    /// Number of swapped pages recorded for `owner`.
    pub fn swapped_count(&self, owner: OwnerId) -> usize {
        let node = LockNode::new();
        let st = self.state.lock(&node);
        st.owners.get(&owner).map_or(0, |o| o.swapped.len())
    }

    /// Read the per-owner block clock hand (safe to call under `PROC_TABLE(50)`
    /// because `50 < 57`).
    pub fn clock_hand(&self, owner: OwnerId) -> usize {
        let node = LockNode::new();
        let st = self.state.lock(&node);
        st.owners.get(&owner).map_or(0, |o| o.clock_hand)
    }

    /// Persist the updated per-owner block clock hand (`50 < 57`).
    pub fn set_clock_hand(&self, owner: OwnerId, hand: usize) {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        st.owners.entry(owner).or_default().clock_hand = hand;
    }

    /// Number of pages currently between Pass A and Pass B.
    pub fn in_flight_pass_a(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).in_flight_pass_a
    }

    /// Claim `(owner, vpn)` for a Tier-1 -> Tier-2 spill.  A fault sees
    /// `Busy` between this and [`Self::clear_spilling`].
    fn mark_spilling(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        let entry = st.owners.entry(owner).or_default();
        if !entry.swapped.contains(vpn)
            || entry.evicting.contains(vpn)
            || entry.paging_in.contains(vpn)
            || entry.spilling.contains(vpn)
        {
            return false;
        }
        entry.spilling.insert(vpn)
    }

    fn clear_spilling(&self, owner: OwnerId, vpn: u64) {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        if let Some(entry) = st.owners.get_mut(&owner) {
            entry.spilling.remove(vpn);
        }
    }

    fn is_spilling(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).owners.get(&owner).is_some_and(|entry| entry.spilling.contains(vpn))
    }

    /// Drop one swapped VPN without touching its swap slot (the caller
    /// frees it).  Used by detach and owner teardown.
    fn forget_swapped(&self, owner: OwnerId, vpn: u64) {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        if let Some(entry) = st.owners.get_mut(&owner) {
            entry.swapped.remove(vpn);
            entry.spilling.remove(vpn);
        }
    }

    /// Spill up to `max_pages` existing Tier-1 units to the authenticated
    /// tier.  Every swapped page is already cold; owners are visited
    /// round-robin so repeated passes do not starve later address spaces.
    pub fn spill_tier1(&self, max_pages: usize) -> usize {
        if max_pages == 0 || !self.store.over_high_watermark() {
            return 0;
        }
        self.spills.fetch_add(1, Ordering::SeqCst);
        if self.forking.load(Ordering::SeqCst) != 0 {
            self.spills.fetch_sub(1, Ordering::SeqCst);
            return 0;
        }
        let _spill = SpillGuard(&self.spills);
        let owners: Vec<OwnerId> = {
            let node = LockNode::new();
            self.state.lock(&node).owners.keys().copied().collect()
        };
        if owners.is_empty() {
            return 0;
        }
        let mut cursor = {
            let node = LockNode::new();
            self.state.lock(&node).spill_cursor
        };
        let mut spilled = 0usize;
        for _ in 0..owners.len() {
            if spilled >= max_pages {
                break;
            }
            let owner = owners[cursor % owners.len()];
            cursor = cursor.wrapping_add(1);
            let vpns = {
                let node = LockNode::new();
                self.state
                    .lock(&node)
                    .owners
                    .get(&owner)
                    .map_or_else(Vec::new, |entry| entry.swapped.snapshot_all())
            };
            for vpn in vpns {
                if spilled >= max_pages {
                    break;
                }
                if !self.mark_spilling(owner, vpn) {
                    continue;
                }
                let key = owner.anon_key(vpn);
                let old = match self.index.get(key) {
                    Some(SwapEntry::Swapped(handle)) if handle.tier() == TIER_ZRAM_ARENA => handle,
                    _ => {
                        self.clear_spilling(owner, vpn);
                        continue;
                    }
                };
                // A handle shared by two owners (a non-RFMEM fork) must not
                // move under one of them: the other key would keep a freed
                // Tier-1 slot.
                if self.aliases.count(old) > 1 {
                    self.clear_spilling(owner, vpn);
                    continue;
                }
                match self.store.spill_unit_begin(old) {
                    Ok(Some(new)) => {
                        if self.index.remap_swapped(key, old, new).unwrap_or(false) {
                            self.store.spill_unit_commit(old);
                            spilled += 1;
                        } else {
                            self.store.spill_unit_abort(new);
                        }
                    }
                    _ => {}
                }
                self.clear_spilling(owner, vpn);
            }
        }
        {
            let node = LockNode::new();
            self.state.lock(&node).spill_cursor = cursor;
        }
        spilled
    }

    /// Detach Tier 2: clear every index entry that names a Tier-2 slot,
    /// forget those VPNs, then drain and TRIM the device.  Swapped data on
    /// the detached tier is discarded by design.
    pub fn detach_tier2(&self) -> usize {
        let mut victims: Vec<(AnonKey, SwapHandle)> = Vec::new();
        let mut ht_candidates: Vec<(AnonKey, PhysAddr)> = Vec::new();
        self.index.for_each(|key, entry| match entry {
            SwapEntry::Swapped(handle) if handle.tier() == TIER_BLOCK_SWAP => {
                victims.push((key, handle));
            }
            SwapEntry::HandleTable(ht_pa) => {
                ht_candidates.push((key, ht_pa));
            }
            _ => {}
        });
        let mut detached = 0usize;
        for (key, handle) in victims {
            let _ = self.index.remove(key);
            if let Some((owner, vpn)) = OwnerId::from_key(key) {
                self.forget_swapped(owner, vpn);
            }
            if self.aliases.release(handle) {
                detached += 1;
            }
        }
        if let Some(hooks) = self.handle_hooks {
            for (key, ht_pa) in ht_candidates {
                let mut raw = alloc::boxed::Box::new([0u8; 4096]);
                (hooks.read_frame)(ht_pa, &mut raw);
                let uses_tier2 = raw.chunks_exact(8).any(|chunk| {
                    let h = SwapHandle(u64::from_le_bytes(chunk.try_into().unwrap()));
                    h.tier() == TIER_BLOCK_SWAP
                });
                if !uses_tier2 {
                    continue;
                }
                if !matches!(self.index.remove(key), Some(SwapEntry::HandleTable(cur)) if cur == ht_pa)
                {
                    continue;
                }
                if let Some((owner, vpn)) = OwnerId::from_key(key) {
                    self.forget_swapped(owner, vpn);
                }
                for chunk in raw.chunks_exact(8) {
                    let h = SwapHandle(u64::from_le_bytes(chunk.try_into().unwrap()));
                    if self.aliases.release(h) {
                        if h.tier() == TIER_BLOCK_SWAP {
                            detached += 1;
                        } else {
                            self.store.free_swap_slot(h);
                        }
                    }
                }
                (hooks.free_frame)(ht_pa);
            }
        }
        if self.store.detach_authenticated_swap() {
            detached = detached.max(1);
        }
        detached
    }

    // -- Pass A / Cancel / Pass B state transitions --------------------------

    /// Mark `(owner, vpn)` as `evicting` during Pass A (legal under
    /// `PROC_TABLE(50)` since `50 < 57`).  Returns `false` if already evicting
    /// or currently paging in.
    pub fn mark_evicting(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let mut guard = self.state.lock(&node);
        let st = &mut *guard;
        let entry = st.owners.entry(owner).or_default();
        if entry.evicting.contains(vpn)
            || entry.paging_in.contains(vpn)
            || entry.spilling.contains(vpn)
        {
            return false;
        }
        entry.evicting.insert(vpn);
        st.in_flight_pass_a += 1;
        true
    }

    /// Cancel an in-flight Pass A eviction when a fault touches `(owner, vpn)`
    /// (legal under `PROC_TABLE(50)`).  Returns `true` if `evicting` was set
    /// and has now been cleared (caller restores the hardware leaf PTE).
    pub fn cancel_evicting(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let mut guard = self.state.lock(&node);
        let st = &mut *guard;
        let Some(entry) = st.owners.get_mut(&owner) else {
            return false;
        };
        if !entry.evicting.remove(vpn) {
            return false;
        }
        st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(1);
        self.stats.evict_canceled.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Clear `evicting` without counting a fault cancel (used when Pass B hits
    /// `Incompressible` or `SwapFull` and keeps the page resident).
    pub fn clear_evicting_stay_resident(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let mut guard = self.state.lock(&node);
        let st = &mut *guard;
        let Some(entry) = st.owners.get_mut(&owner) else {
            return false;
        };
        if !entry.evicting.remove(vpn) {
            return false;
        }
        st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(1);
        true
    }

    /// Cancel all in-flight Pass A evictions on `owner` (called by `rfork`
    /// under `PROC_TABLE(50)` before walking parent mappings) and return the
    /// cancelled VPNs so the caller can restore their leaves.
    pub fn cancel_all_evicting(&self, owner: OwnerId) -> Vec<u64> {
        let node = LockNode::new();
        let mut guard = self.state.lock(&node);
        let st = &mut *guard;
        let Some(entry) = st.owners.get_mut(&owner) else {
            return Vec::new();
        };
        let vpns = entry.evicting.drain_all();
        st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(vpns.len());
        vpns
    }

    /// Atomically transition `(owner, vpn)` from `evicting` to `swapped`
    /// inside Pass B's `PROC_TABLE(50) -> PageOut(57)` critical section.
    /// Returns `true` iff `evicting` was still set (not cancelled or exited).
    pub fn commit_evicting_to_swapped(&self, owner: OwnerId, vpn: u64) -> bool {
        let node = LockNode::new();
        let mut guard = self.state.lock(&node);
        let st = &mut *guard;
        let Some(entry) = st.owners.get_mut(&owner) else {
            return false;
        };
        if !entry.evicting.remove(vpn) {
            return false;
        }
        st.in_flight_pass_a = st.in_flight_pass_a.saturating_sub(1);
        entry.swapped.insert(vpn);
        true
    }

    /// Execute Pass B for one candidate after the epoch has passed (or for a
    /// count-1 private self-reclaim page whose local TLB was already flushed).
    ///
    /// Lock sequence (zero nesting of 55/56/57):
    /// 1. Quick `is_evicting` check (`PageOut(57)`).
    /// 2. `store.write_page_4k(pfn)` (`SwapStore(55)` alone).
    /// 3. `index.insert(key, Swapped(handle))` (`SwapIndex(56)` alone).
    /// 4. `commit_under_proc`: caller takes `[VmShared(30) ->] ProcTable(50)`,
    ///    calls [`Self::commit_evicting_to_swapped`] (`PageOut(57)`), removes
    ///    mapping record(s) if true, and drops locks.
    /// 5. On cancel/exit during compression, rolls back `SwapIndex(56)` and
    ///    `SwapStore(55)` cleanly.
    pub fn finish_pass_b_one(
        &self,
        cand: &EvictCandidate,
        is_fallback: bool,
        commit_under_proc: impl FnOnce() -> bool,
        restore_on_skip: impl FnOnce(),
    ) -> PassBResult {
        if !self.is_evicting(cand.owner, cand.vpn) {
            return PassBResult::Canceled;
        }
        let pfn = (cand.pa >> 12) as usize;
        let handle = match self.store.write_page_4k(pfn) {
            Ok(h) => h,
            Err(PagerError::Incompressible) => {
                self.stats.incompressible.fetch_add(1, Ordering::Relaxed);
                restore_on_skip();
                return PassBResult::Incompressible;
            }
            Err(_) => {
                self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
                restore_on_skip();
                return PassBResult::SwapFull;
            }
        };

        let key = cand.owner.anon_key(cand.vpn);
        if self.index.insert(key, SwapEntry::Swapped(handle)).is_err() {
            self.store.free_swap_slot(handle);
            self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
            restore_on_skip();
            return PassBResult::SwapFull;
        }

        if !commit_under_proc() {
            let _ = self.index.remove(key);
            self.store.free_swap_slot(handle);
            return PassBResult::Canceled;
        }

        self.stats.pages_out.fetch_add(1, Ordering::Relaxed);
        if is_fallback {
            self.stats.fallback_pages_out.fetch_add(1, Ordering::Relaxed);
        }
        PassBResult::SwappedOut
    }

    /// Complete Pass B for one whole 2 MiB block (`D-06`, `MEM-24`): compress
    /// all 512 contiguous 4 KiB sub-pages (`base_pfn..base_pfn + 512`), pack
    /// their 512 `SwapHandle`s into one pinned 4 KiB handle-table frame,
    /// publish one `SwapEntry::HandleTable` in `SwapIndex`, and commit under
    /// `commit_under_proc`.  On cancel / incompressible / swap-full, rolls back
    /// every written slot and frees the handle-table frame cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_pass_b_block(
        &self,
        owner: OwnerId,
        base_vpn: u64,
        block_pa: u64,
        is_fallback: bool,
        alloc_handle_frame: impl FnOnce() -> Option<PhysAddr>,
        write_handle_frame: impl FnOnce(PhysAddr, &[u8; 4096]),
        mut free_handle_frame: impl FnMut(PhysAddr),
        commit_under_proc: impl FnOnce() -> bool,
        restore_on_skip: impl FnOnce(),
    ) -> PassBResult {
        const UNITS: usize = crate::palloc::FRAMES_PER_BLOCK;
        if !self.is_evicting(owner, base_vpn) {
            return PassBResult::Canceled;
        }
        let Some(ht_pa) = alloc_handle_frame() else {
            self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
            restore_on_skip();
            return PassBResult::SwapFull;
        };

        let base_pfn = (block_pa >> 12) as usize;
        let mut handles = alloc::boxed::Box::new([SwapHandle(0); UNITS]);
        let mut written = 0usize;
        if self.store.has_authenticated_swap() {
            if !self.is_evicting(owner, base_vpn) {
                free_handle_frame(ht_pa);
                return PassBResult::Canceled;
            }
            let pfns: [usize; UNITS] = core::array::from_fn(|i| base_pfn + i);
            match self.store.write_block_2m(&pfns, &mut *handles) {
                Ok(()) => written = UNITS,
                Err(PagerError::Incompressible) => {
                    free_handle_frame(ht_pa);
                    self.stats.incompressible.fetch_add(1, Ordering::Relaxed);
                    restore_on_skip();
                    return PassBResult::Incompressible;
                }
                Err(_) => {
                    free_handle_frame(ht_pa);
                    self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
                    restore_on_skip();
                    return PassBResult::SwapFull;
                }
            }
        } else {
            for i in 0..UNITS {
                if i & 31 == 0 && !self.is_evicting(owner, base_vpn) {
                    for h in &handles[..written] {
                        self.store.free_swap_slot(*h);
                    }
                    free_handle_frame(ht_pa);
                    return PassBResult::Canceled;
                }
                match self.store.write_page_4k(base_pfn + i) {
                    Ok(h) => {
                        handles[i] = h;
                        written += 1;
                    }
                    Err(PagerError::Incompressible) => {
                        for h in &handles[..written] {
                            self.store.free_swap_slot(*h);
                        }
                        free_handle_frame(ht_pa);
                        self.stats.incompressible.fetch_add(1, Ordering::Relaxed);
                        restore_on_skip();
                        return PassBResult::Incompressible;
                    }
                    Err(_) => {
                        for h in &handles[..written] {
                            self.store.free_swap_slot(*h);
                        }
                        free_handle_frame(ht_pa);
                        self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
                        restore_on_skip();
                        return PassBResult::SwapFull;
                    }
                }
            }
        }
        if written != UNITS {
            free_handle_frame(ht_pa);
            self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
            restore_on_skip();
            return PassBResult::SwapFull;
        }

        let mut raw = alloc::boxed::Box::new([0u8; 4096]);
        for (i, h) in handles.iter().enumerate() {
            raw[i * 8..(i + 1) * 8].copy_from_slice(&h.raw().to_le_bytes());
        }
        write_handle_frame(ht_pa, &raw);

        let key = owner.anon_key(base_vpn);
        if self.index.insert(key, SwapEntry::HandleTable(ht_pa)).is_err() {
            for h in handles.iter() {
                self.store.free_swap_slot(*h);
            }
            free_handle_frame(ht_pa);
            self.stats.swap_full.fetch_add(1, Ordering::Relaxed);
            restore_on_skip();
            return PassBResult::SwapFull;
        }

        if !commit_under_proc() {
            let _ = self.index.remove(key);
            for h in handles.iter() {
                self.store.free_swap_slot(*h);
            }
            free_handle_frame(ht_pa);
            return PassBResult::Canceled;
        }

        self.stats.pages_out.fetch_add(UNITS as u64, Ordering::Relaxed);
        if is_fallback {
            self.stats.fallback_pages_out.fetch_add(UNITS as u64, Ordering::Relaxed);
        }
        crate::palloc::record_block_out();
        PassBResult::SwappedOut
    }

    // -- Page-in protocol ----------------------------------------------------

    /// Begin a page-in lookup for `(owner, vpn)`.
    ///
    /// - Returns `NotSwapped` in O(1) when `owner.swapped` does not contain `vpn`.
    /// - Serializes concurrent faulters on the same `(owner, vpn)` via `paging_in`
    ///   (returning `Busy` to the second faulter).
    /// - Otherwise returns `Swapped(handle)`, `Resident(pa)`, or
    ///   `HandleTable(ht_pa)` with `paging_in` held until the caller calls one
    ///   of `finish_page_in_*` or `abort_page_in`.
    pub fn begin_page_in(&self, owner: OwnerId, vpn: u64) -> PageInLookup {
        {
            let node = LockNode::new();
            let mut st = self.state.lock(&node);
            let Some(entry) = st.owners.get_mut(&owner) else {
                return PageInLookup::NotSwapped;
            };
            if !entry.swapped.contains(vpn) {
                return PageInLookup::NotSwapped;
            }
            if entry.paging_in.contains(vpn) || entry.spilling.contains(vpn) {
                return PageInLookup::Busy;
            }
            entry.paging_in.insert(vpn);
        }

        match self.index.get(owner.anon_key(vpn)) {
            Some(SwapEntry::Swapped(handle)) => PageInLookup::Swapped(handle),
            Some(SwapEntry::Resident(pa)) => PageInLookup::Resident(pa.addr()),
            Some(SwapEntry::HandleTable(ht_pa)) => PageInLookup::HandleTable(ht_pa),
            None => {
                self.abort_page_in(owner, vpn);
                PageInLookup::NotSwapped
            }
        }
    }

    /// Decompress and CRC32C-verify `handle` into physical frame `dst_pfn`
    /// (`SwapStore(55)` alone).  On `Corrupt`, increments `stats.corrupt_pages`
    /// and never writes `dst_pfn`.
    pub fn load_swapped_page(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {
        let res = self.store.read_page_4k(handle, dst_pfn);
        if res == Err(PagerError::Corrupt) {
            self.stats.corrupt_pages.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    /// Decompress and CRC32C-verify all 512 units listed in handle-table frame
    /// `ht_pa` into `dst_base_pfn..dst_base_pfn + 512` (D-06).  Returns
    /// `Err(PagerError::Corrupt)` immediately on any corrupted unit.
    pub fn load_swapped_block(
        &self,
        ht_pa: PhysAddr,
        dst_base_pfn: usize,
        read_handle_frame: impl FnOnce(PhysAddr, &mut [u8; 4096]),
    ) -> Result<(), PagerError> {
        let mut raw = alloc::boxed::Box::new([0u8; 4096]);
        read_handle_frame(ht_pa, &mut raw);
        for (i, chunk) in raw.chunks_exact(8).enumerate() {
            let h = SwapHandle(u64::from_le_bytes(chunk.try_into().unwrap()));
            self.load_swapped_page(h, dst_base_pfn + i)?;
        }
        Ok(())
    }

    /// Finish whole-block page-in after mapping the fresh 2 MiB block: removes
    /// the single index entry, clears `swapped`/`paging_in`, frees all 512 swap
    /// slots and the handle-table frame, and increments `pages_in` + `block_in`.
    pub fn finish_page_in_block(
        &self,
        owner: OwnerId,
        base_vpn: u64,
        ht_pa: PhysAddr,
        read_handle_frame: impl FnOnce(PhysAddr, &mut [u8; 4096]),
        mut free_handle_frame: impl FnMut(PhysAddr),
    ) {
        let mut raw = alloc::boxed::Box::new([0u8; 4096]);
        read_handle_frame(ht_pa, &mut raw);
        let _ = self.index.remove(owner.anon_key(base_vpn));
        {
            let node = LockNode::new();
            let mut st = self.state.lock(&node);
            if let Some(entry) = st.owners.get_mut(&owner) {
                entry.swapped.remove(base_vpn);
                entry.paging_in.remove(base_vpn);
            }
        }
        for chunk in raw.chunks_exact(8) {
            let h = SwapHandle(u64::from_le_bytes(chunk.try_into().unwrap()));
            if self.aliases.release(h) {
                self.store.free_swap_slot(h);
            }
        }
        free_handle_frame(ht_pa);
        self.stats
            .pages_in
            .fetch_add(crate::palloc::FRAMES_PER_BLOCK as u64, Ordering::Relaxed);
        crate::palloc::record_block_in();
    }

    /// Complete a private or shared-segment page-in after the caller has
    /// mapped the restored frame and published its mapping record(s).
    pub fn finish_page_in_swapped(&self, owner: OwnerId, vpn: u64, handle: SwapHandle) {
        let _ = self.index.remove(owner.anon_key(vpn));
        {
            let node = LockNode::new();
            let mut st = self.state.lock(&node);
            if let Some(entry) = st.owners.get_mut(&owner) {
                entry.swapped.remove(vpn);
                entry.paging_in.remove(vpn);
            }
        }
        if self.aliases.release(handle) {
            self.store.free_swap_slot(handle);
        }
        self.stats.pages_in.fetch_add(1, Ordering::Relaxed);
    }

    /// Transition an RFMEM swapped entry to `SwapEntry::Resident(pa)` after
    /// loading `pa` from `old_handle` (Task 8), freeing `old_handle` once
    /// unaliased.  `paging_in` stays held until either
    /// [`Self::finish_rfmem_all_mapped`] or [`Self::abort_page_in`] is called.
    pub fn publish_rfmem_resident(
        &self,
        space: SpaceId,
        vpn: u64,
        pa: u64,
        old_handle: SwapHandle,
    ) -> Result<(), &'static str> {
        let key = AnonKey::private(space, vpn);
        self.index.insert(key, SwapEntry::Resident(PhysAddr::new(pa)))?;
        if self.aliases.release(old_handle) {
            self.store.free_swap_slot(old_handle);
        }
        self.stats.pages_in.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Clear `SwapEntry::Resident(pa)` once every live member of the RFMEM
    /// family has mapped `pa`.
    pub fn finish_rfmem_all_mapped(&self, space: SpaceId, vpn: u64) {
        let _ = self.index.remove(AnonKey::private(space, vpn));
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        if let Some(entry) = st.owners.get_mut(&OwnerId::Private(space)) {
            entry.swapped.remove(vpn);
            entry.paging_in.remove(vpn);
        }
    }

    /// Release `paging_in` without clearing `swapped` (on allocation/map error
    /// or when an RFMEM `Resident(pa)` entry stays published for remaining
    /// siblings).
    pub fn abort_page_in(&self, owner: OwnerId, vpn: u64) {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        if let Some(entry) = st.owners.get_mut(&owner) {
            entry.paging_in.remove(vpn);
        }
    }

    // -- Fork aliasing (Task 8) ----------------------------------------------

    /// Duplicate swapped pages of `src` into a fresh non-RFMEM child space
    /// `dst` by aliasing each `SwapHandle` in [`SwapAliases`] (zero frames
    /// allocated for swapped pages; copy semantics preserved on first fault).
    ///
    /// Any VPN for which `skip_vpn(vpn)` is true (e.g. a `SharedSegment`
    /// range, which keeps its `SharedId` ownership) is skipped.  If an RFMEM
    /// parent had a transitional `SwapEntry::Resident(pa)`, `copy_resident`
    /// copies that frame eagerly for the non-RFMEM child.
    pub fn fork_alias_swapped(
        &self,
        src: OwnerId,
        dst: SpaceId,
        skip_vpn: impl Fn(u64) -> bool,
        mut copy_resident: impl FnMut(u64, u64) -> Result<(), &'static str>,
    ) -> Result<usize, &'static str> {
        let _fork = ForkGuard::enter(&self.forking, &self.spills);
        let vpns = {
            let node = LockNode::new();
            let st = self.state.lock(&node);
            match st.owners.get(&src) {
                Some(entry) => entry.swapped.snapshot_all(),
                None => return Ok(0),
            }
        };
        if vpns.is_empty() {
            return Ok(0);
        }
        let mut aliased = 0usize;
        for vpn in vpns {
            if skip_vpn(vpn) {
                continue;
            }
            if self.is_spilling(src, vpn) {
                // A spill already past its fork check is finishing; its
                // mark clears before the next page is visited.
                continue;
            }
            let Some(entry) = self.index.get(src.anon_key(vpn)) else {
                continue;
            };
            match entry {
                SwapEntry::Swapped(handle) => {
                    self.aliases.acquire(handle);
                    let dst_key = AnonKey::private(dst, vpn);
                    if let Err(err) = self.index.insert(dst_key, SwapEntry::Swapped(handle)) {
                        if self.aliases.release(handle) {
                            self.store.free_swap_slot(handle);
                        }
                        return Err(err);
                    }
                    {
                        let node = LockNode::new();
                        let mut st = self.state.lock(&node);
                        st.owners.entry(OwnerId::Private(dst)).or_default().swapped.insert(vpn);
                    }
                    aliased += 1;
                }
                SwapEntry::Resident(pa) => {
                    copy_resident(vpn, pa.addr())?;
                }
                SwapEntry::HandleTable(_) => {
                    // Shared-segment whole blocks keep their `SharedId` ownership
                    // and are never aliased into a private child space.
                }
            }
        }
        Ok(aliased)
    }

    // -- Epoch quarantine (MEM-23, D-08) -------------------------------------

    /// Queue `pa` for deferred free once `smp::epoch_passed(epoch_seq)` is
    /// true.  Returns `false` if the pre-allocated ring is full.
    pub fn quarantine_push(&self, pa: PhysAddr, epoch_seq: u64) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).quarantine.push(pa, epoch_seq)
    }

    /// Number of frames currently waiting in the epoch quarantine.
    pub fn quarantine_len(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).quarantine.len()
    }

    /// Free every quarantined frame whose epoch has passed, returning the
    /// number freed.  Drops `PageOut(57)` before invoking `free_frame`.
    pub fn drain_quarantine(&self, mut free_frame: impl FnMut(PhysAddr)) -> usize {
        let mut total = 0usize;
        let mut batch = [PhysAddr::new(0); 64];
        loop {
            let n = {
                let node = LockNode::new();
                self.state.lock(&node).quarantine.pop_ready(&mut batch)
            };
            if n == 0 {
                break;
            }
            for &pa in &batch[..n] {
                free_frame(pa);
            }
            total += n;
            self.stats.quarantine_drained.fetch_add(n as u64, Ordering::Relaxed);
        }
        total
    }
}

// ---------------------------------------------------------------------------
// Global kernel pager kproc lifecycle & hooks (D-05, D-09, MEM-20/21/23)
// ---------------------------------------------------------------------------

/// Architecture callbacks driving the global kernel pager kproc.
#[derive(Clone, Copy)]
pub struct PagerHooks {
    /// Frames needed to return free memory to the High-Water target (~15%).
    pub deficit_to_target: fn() -> usize,
    /// Drain epoch-passed frames from the quarantine ring; returns freed count.
    pub drain_quarantine: fn() -> usize,
    /// Current length of the epoch quarantine ring.
    pub quarantine_len: fn() -> usize,
    /// Reclaim up to `want` clean page-cache frames (unmapped freed at once,
    /// mapped queued into quarantine under one epoch).
    pub reclaim_clean_batch: fn(usize) -> usize,
    /// Run Pass A -> `request_epoch()` -> wait `epoch_passed` -> Pass B over
    /// up to `want` anonymous pages (private + RFMEM + shared segments).
    pub reclaim_anon_batch: fn(usize) -> usize,
    /// Spill up to `want` cold Tier-1 units to an attached authenticated
    /// tier; returns how many moved.
    pub spill_tier1: fn(usize) -> usize,
    /// Increment the pager pass counter.
    pub record_pass: fn(),
}

static PAGER_HOOKS: Lock<Option<PagerHooks>> = Lock::new("pager_hooks", None);
static PAGER_PID: AtomicU64 = AtomicU64::new(0);
static PAGER_STARTED: AtomicBool = AtomicBool::new(false);
static PAGER_SLEEPING: AtomicBool = AtomicBool::new(false);
static PAGER_WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static FAULT_WAITERS: AtomicUsize = AtomicUsize::new(0);

/// Register the architecture's pager callbacks once during boot.
pub fn set_pager_hooks(hooks: PagerHooks) {
    let node = LockNode::new();
    let mut guard = PAGER_HOOKS.lock(&node);
    *guard = Some(hooks);
}

fn pager_hooks() -> Option<PagerHooks> {
    let node = LockNode::new();
    *PAGER_HOOKS.lock(&node)
}

/// Start the kernel pager process once (idempotent: a second call, such as
/// `#c/swap` receiving `"start"` after boot, simply wakes the running pager).
pub fn start_pager() -> Result<u64, &'static str> {
    if PAGER_STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        wake_pager();
        return Ok(PAGER_PID.load(Ordering::Acquire));
    }
    match crate::kproc::kproc_create("pager", pager_entry) {
        Ok(pid) => {
            PAGER_PID.store(pid, Ordering::Release);
            wake_pager();
            Ok(pid)
        }
        Err(err) => {
            PAGER_STARTED.store(false, Ordering::Release);
            Err(err)
        }
    }
}

/// Wake the kernel pager if it is parked (lock-free fast path safe from
/// `allocate_physpage`, CPU 0 timer tick, and `#c/swap`).
pub fn wake_pager() {
    PAGER_WAKE_PENDING.store(true, Ordering::SeqCst);
    if PAGER_SLEEPING.load(Ordering::SeqCst) {
        let pid = PAGER_PID.load(Ordering::Acquire);
        if pid != 0 {
            let _ = crate::kproc::wake(&[pid]);
        }
    }
}

/// Called from CPU 0's timer tick (`tick % 10 == 0`): drains epoch-passed
/// quarantine frames and wakes the pager if memory is below target.
pub fn on_cpu0_tick(tick: u64) {
    if !tick.is_multiple_of(10) {
        return;
    }
    let Some(hooks) = pager_hooks() else {
        return;
    };
    let _ = (hooks.drain_quarantine)();
    if (hooks.deficit_to_target)() > 0 || (hooks.quarantine_len)() > 0 {
        wake_pager();
    }
}

/// Wait briefly (up to [`FAULT_WAIT_MAX_MS`]) for the background pager /
/// epoch quarantine to free a frame after a faulting process exhausted its own
/// bounded self-reclaim (D-05).  Returns `Some(pa)` as soon as `try_alloc`
/// succeeds, or `None` after `FAULT_WAIT_MAX_MS`.
pub fn wait_for_pager_briefly(mut try_alloc: impl FnMut() -> Option<PhysAddr>) -> Option<PhysAddr> {
    FAULT_WAITERS.fetch_add(1, Ordering::AcqRel);
    wake_pager();
    let step_ms = 2u64;
    let steps = FAULT_WAIT_MAX_MS / step_ms;
    let mut found = None;
    for _ in 0..steps {
        if let Some(hooks) = pager_hooks() {
            let _ = (hooks.drain_quarantine)();
        }
        if let Some(pa) = try_alloc() {
            found = Some(pa);
            break;
        }
        wake_pager();
        let _ = crate::kproc::sleep_ms(step_ms);
    }
    if found.is_none() {
        if let Some(hooks) = pager_hooks() {
            let _ = (hooks.drain_quarantine)();
        }
        found = try_alloc();
    }
    FAULT_WAITERS.fetch_sub(1, Ordering::AcqRel);
    found
}

/// Entry point of the kernel pager process (`kproc`, D-05, D-09, MEM-20/21).
///
/// Reclaims cheapest-first to keep free frames at or above the High-Water
/// target:
/// 1. Drain epoch-passed quarantine frames.
/// 2. Clean page-cache frames (unmapped without flush, mapped via epoch + quarantine).
/// 3. Anonymous pages (Pass A -> zero-IPI epoch -> Pass B).
///
/// Sleeps 1 ms between active passes (the tick it rides is a millisecond on
/// both architectures since 2026-12-10) and
/// parks via `kproc::block_here` when memory is above target and quarantine is
/// empty.  Never returns; never issues a 9P RPC.
pub fn pager_entry() -> ! {
    loop {
        let Some(hooks) = pager_hooks() else {
            let _ = crate::kproc::sleep_ms(10);
            continue;
        };

        let _ = (hooks.drain_quarantine)();
        let deficit = (hooks.deficit_to_target)();
        let qlen = (hooks.quarantine_len)();

        if deficit == 0 && qlen == 0 && FAULT_WAITERS.load(Ordering::Acquire) == 0 {
            PAGER_WAKE_PENDING.store(false, Ordering::SeqCst);
            PAGER_SLEEPING.store(true, Ordering::SeqCst);
            let still_idle = !PAGER_WAKE_PENDING.load(Ordering::SeqCst)
                && (hooks.deficit_to_target)() == 0
                && (hooks.quarantine_len)() == 0
                && FAULT_WAITERS.load(Ordering::Acquire) == 0;
            if still_idle {
                let _ = crate::kproc::block_here();
            }
            PAGER_SLEEPING.store(false, Ordering::SeqCst);
            continue;
        }

        if deficit > 0 || FAULT_WAITERS.load(Ordering::Acquire) > 0 {
            (hooks.record_pass)();
            let spilled = (hooks.spill_tier1)(PAGER_BATCH_PAGES);
            let clean = (hooks.reclaim_clean_batch)(PAGER_BATCH_PAGES);
            let _ = (hooks.drain_quarantine)();
            let rem_deficit = (hooks.deficit_to_target)();
            let anon = if rem_deficit > 0 || FAULT_WAITERS.load(Ordering::Acquire) > 0 {
                (hooks.reclaim_anon_batch)(PAGER_BATCH_PAGES)
            } else {
                0
            };
            if clean == 0 && anon == 0 && spilled == 0 {
                // Nothing could be reclaimed right now (e.g. zram full or all
                // remaining pages pinned/incompressible); yield 1 ms so we
                // never spin-burn a CPU.
                let _ = crate::kproc::sleep_ms(1);
                continue;
            }
        }

        // Between active passes: 1 ms timed sleep (or immediate next pass when
        // a faulter is actively waiting on frames).
        if FAULT_WAITERS.load(Ordering::Acquire) == 0 || (hooks.quarantine_len)() > 0 {
            let _ = crate::kproc::sleep_ms(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Host tests (Tasks 7 & 8 pins on mock processes + HeapFrames)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framestore::test_frames::HeapFrames;
    use crate::swap::{ARENA_BYTES, Lz4ZramPool, ZramFrameOps};
    use ds::lz4::LZ4_PAGE_SIZE;
    use std::sync::Mutex;

    struct MockHw {
        pages: Vec<[u8; LZ4_PAGE_SIZE]>,
        free_list: Vec<usize>,
        arenas: Vec<Option<Vec<u8>>>,
        live_arenas: usize,
        corrupt_next_arena_byte: bool,
    }

    static HW: Mutex<MockHw> = Mutex::new(MockHw {
        pages: Vec::new(),
        free_list: Vec::new(),
        arenas: Vec::new(),
        live_arenas: 0,
        corrupt_next_arena_byte: false,
    });
    static HW_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_hw(num_pages: usize) {
        let mut hw = HW.lock().unwrap();
        hw.pages = vec![[0u8; LZ4_PAGE_SIZE]; num_pages];
        hw.free_list = (0..num_pages).rev().collect();
        hw.arenas.clear();
        hw.live_arenas = 0;
        hw.corrupt_next_arena_byte = false;
    }

    fn hw_alloc_page() -> Option<usize> {
        let mut hw = HW.lock().unwrap();
        let pfn = hw.free_list.pop()?;
        hw.pages[pfn].fill(0);
        Some(pfn)
    }

    fn hw_free_page(pfn: usize) {
        let mut hw = HW.lock().unwrap();
        hw.free_list.push(pfn);
    }

    fn hw_ops() -> ZramFrameOps {
        ZramFrameOps {
            current_core_id: || 0,
            alloc_arena_64k: || {
                let mut hw = HW.lock().unwrap();
                let idx = hw.arenas.len();
                hw.arenas.push(Some(vec![0u8; ARENA_BYTES]));
                hw.live_arenas += 1;
                Some(idx)
            },
            free_arena_64k: |tok| {
                let mut hw = HW.lock().unwrap();
                let slot = &mut hw.arenas[tok];
                assert!(slot.is_some(), "double arena free");
                *slot = None;
                hw.live_arenas -= 1;
            },
            read_phys_page: |pfn, dst| {
                let hw = HW.lock().unwrap();
                dst.copy_from_slice(&hw.pages[pfn]);
            },
            write_phys_page: |pfn, src| {
                let mut hw = HW.lock().unwrap();
                hw.pages[pfn].copy_from_slice(src);
            },
            read_arena_slice: |tok, off, dst| {
                let hw = HW.lock().unwrap();
                let arena = hw.arenas[tok].as_ref().unwrap();
                dst.copy_from_slice(&arena[off..off + dst.len()]);
            },
            write_arena_slice: |tok, off, src| {
                let mut hw = HW.lock().unwrap();
                let corrupt = hw.corrupt_next_arena_byte;
                hw.corrupt_next_arena_byte = false;
                let arena = hw.arenas[tok].as_mut().unwrap();
                arena[off..off + src.len()].copy_from_slice(src);
                if corrupt {
                    arena[off] ^= 0x40;
                }
            },
        }
    }

    fn make_engine(zram_cap: usize) -> PageOutEngine<HeapFrames> {
        let pool = Lz4ZramPool::new(hw_ops(), 2, zram_cap);
        PageOutEngine::new(TieredSwapStore::new(pool))
    }

    fn fill_compressible(pfn: usize, tag: u32) {
        let mut hw = HW.lock().unwrap();
        let page = &mut hw.pages[pfn];
        for (i, chunk) in page.chunks_exact_mut(4).enumerate() {
            let val = if i % 16 < 12 { tag } else { tag.wrapping_add(i as u32) };
            chunk.copy_from_slice(&val.to_le_bytes());
        }
    }

    fn fill_incompressible(pfn: usize, seed: u64) {
        let mut hw = HW.lock().unwrap();
        let mut x = seed ^ 0x9E37_79B9_7F4A_7C15;
        for b in hw.pages[pfn].iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = (x >> 24) as u8;
        }
    }

    /// Mock process table entry for host verification of Tasks 7 & 8.
    struct MockProc {
        space: SpaceId,
        /// `vpn -> (pfn, leaf_present)`
        mappings: BTreeMap<u64, (usize, bool)>,
    }

    impl MockProc {
        fn new(engine: &PageOutEngine<HeapFrames>) -> Self {
            Self { space: engine.alloc_space().unwrap(), mappings: BTreeMap::new() }
        }
    }

    /// The pager's Tier-2 spill path: existing cold Tier-1 units move to
    /// the authenticated device, fault back byte-for-byte, and detach clears
    /// the index and trims the slots.
    /// A whole 2 MiB block pages out as ONE authenticated 2 MiB unit (512
    /// sealed sub-frames), then faults back and trims the run.
    #[test]
    fn whole_block_takes_the_two_mib_authenticated_path() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        let _stats = crate::palloc::stats_test_guard();
        reset_hw(1030);
        let mut engine = make_engine(0);
        let disk = crate::swap_blk::RamSwapDisk::new(1024);
        engine
            .store
            .attach_authenticated_swap(disk.clone(), b"2m block", 2)
            .expect("attach tier2");

        fn read_ht(pa: PhysAddr, dst: &mut [u8; 4096]) {
            let pfn = (pa.addr() >> 12) as usize;
            dst.copy_from_slice(&HW.lock().unwrap().pages[pfn]);
        }
        fn free_ht(pa: PhysAddr) {
            let pfn = (pa.addr() >> 12) as usize;
            HW.lock().unwrap().pages[pfn].fill(0);
        }
        engine.set_handle_table_hooks(HandleTableHooks { read_frame: read_ht, free_frame: free_ht });

        let owner = OwnerId::Shared(SharedId { slot: 4, generation: 1 });
        let base_vpn: u64 = 1024;
        let src_base_pfn: usize = 0;
        let dst_base_pfn: usize = 512;
        let ht_pa = PhysAddr::new(1024u64 << 12);
        {
            let mut hw = HW.lock().unwrap();
            for i in 0..512usize {
                for (j, b) in hw.pages[src_base_pfn + i].iter_mut().enumerate() {
                    *b = ((i ^ (j >> 5)) & 0xFF) as u8;
                }
            }
        }

        assert!(engine.mark_evicting(owner, base_vpn));
        let res = engine.finish_pass_b_block(
            owner,
            base_vpn,
            (src_base_pfn as u64) << 12,
            false,
            || Some(ht_pa),
            |pa, buf| {
                HW.lock().unwrap().pages[(pa.addr() >> 12) as usize].copy_from_slice(buf);
            },
            |_| panic!("handle table is freed by the page-in"),
            || engine.commit_evicting_to_swapped(owner, base_vpn),
            || panic!("must not skip"),
        );
        assert_eq!(res, PassBResult::SwappedOut);
        assert_eq!(engine.store_stats().tier2_used, 512);
        assert_eq!(engine.index.len(), 1);

        let PageInLookup::HandleTable(found_ht) = engine.begin_page_in(owner, base_vpn) else {
            panic!("expected HandleTable lookup");
        };
        engine.load_swapped_block(found_ht, dst_base_pfn, read_ht).expect("2 MiB block load");
        {
            let hw = HW.lock().unwrap();
            for i in 0..512usize {
                assert_eq!(hw.pages[dst_base_pfn + i], hw.pages[src_base_pfn + i], "subpage {i}");
            }
        }
        let mut freed = None;
        engine.finish_page_in_block(owner, base_vpn, found_ht, read_ht, |pa| freed = Some(pa));
        assert_eq!(freed, Some(ht_pa));
        assert_eq!(engine.store_stats().tier2_used, 0);
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(disk.discarded().len(), 512);
    }

    #[test]
    fn pager_spills_cold_tier1_and_detach_clears_the_tier() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(64);
        let engine = make_engine(ARENA_BYTES);
        let disk = crate::swap_blk::RamSwapDisk::new(128);
        engine
            .store
            .attach_authenticated_swap(disk.clone(), b"pageout spill", 1)
            .expect("attach tier2");

        let mut proc = MockProc::new(&engine);
        let owner = OwnerId::Private(proc.space);
        let mut originals = BTreeMap::new();
        for vpn in 0..14u64 {
            let pfn = hw_alloc_page().unwrap();
            fill_compressible(pfn, 0x1000 + vpn as u32);
            originals.insert(vpn, HW.lock().unwrap().pages[pfn]);
            proc.mappings.insert(vpn, (pfn, true));
            assert!(engine.mark_evicting(owner, vpn));
            proc.mappings.get_mut(&vpn).unwrap().1 = false;
            let cand = EvictCandidate {
                owner,
                vpn,
                va: (vpn << 12) as usize,
                pa: (pfn as u64) << 12,
                kind_code: 0,
                pid: 1,
                is_rfmem: false,
            };
            assert_eq!(
                engine.finish_pass_b_one(
                    &cand,
                    false,
                    || {
                        if engine.commit_evicting_to_swapped(owner, vpn) {
                            proc.mappings.remove(&vpn);
                            true
                        } else {
                            false
                        }
                    },
                    || unreachable!(),
                ),
                PassBResult::SwappedOut
            );
            hw_free_page(pfn);
        }
        assert_eq!(engine.store_stats().zram_pages, 14);
        assert_eq!(engine.spill_tier1(4), 4, "four cold units move");
        assert_eq!(engine.store_stats().tier2_used, 4);

        for vpn in 0..4u64 {
            let PageInLookup::Swapped(handle) = engine.begin_page_in(owner, vpn) else {
                panic!("vpn {vpn} is not swapped");
            };
            assert_eq!(handle.tier(), TIER_BLOCK_SWAP);
            let pfn = hw_alloc_page().unwrap();
            engine.load_swapped_page(handle, pfn).expect("tier2 fault");
            assert_eq!(HW.lock().unwrap().pages[pfn], originals[&vpn]);
            engine.finish_page_in_swapped(owner, vpn, handle);
            hw_free_page(pfn);
        }
        assert_eq!(engine.store_stats().tier2_used, 0);

        for vpn in 14..18u64 {
            let pfn = hw_alloc_page().unwrap();
            fill_compressible(pfn, 0x2000 + vpn as u32);
            proc.mappings.insert(vpn, (pfn, true));
            assert!(engine.mark_evicting(owner, vpn));
            proc.mappings.get_mut(&vpn).unwrap().1 = false;
            let cand = EvictCandidate {
                owner,
                vpn,
                va: (vpn << 12) as usize,
                pa: (pfn as u64) << 12,
                kind_code: 0,
                pid: 1,
                is_rfmem: false,
            };
            assert_eq!(
                engine.finish_pass_b_one(
                    &cand,
                    false,
                    || {
                        if engine.commit_evicting_to_swapped(owner, vpn) {
                            proc.mappings.remove(&vpn);
                            true
                        } else {
                            false
                        }
                    },
                    || unreachable!(),
                ),
                PassBResult::SwappedOut
            );
            hw_free_page(pfn);
        }
        assert_eq!(engine.store_stats().zram_pages, 14);
        assert_eq!(engine.spill_tier1(4), 4, "spill another four");
        assert_eq!(engine.store_stats().tier2_used, 4);
        assert!(engine.detach_tier2() >= 1);
        assert!(!engine.store.has_authenticated_swap());
        assert_eq!(engine.store_stats().tier2_used, 0);
        let mut block_entries = 0;
        engine.index.for_each(|_, entry| {
            if matches!(entry, SwapEntry::Swapped(handle) if handle.tier() == TIER_BLOCK_SWAP) {
                block_entries += 1;
            }
        });
        assert_eq!(block_entries, 0, "detach clears Tier-2 index entries");
        assert!(!disk.discarded().is_empty(), "detach trims the drained slots");
    }

    #[test]
    fn vpn_set_handles_35bit_stack_vpns_without_truncation() {
        let mut set = VpnSet::new();
        assert!(set.is_empty());
        // Low heap VPN and high 35-bit stack VPN that share identical low 32 bits.
        let low_vpn: u64 = 0x0000_0000_ffff_0000;
        let stack_vpn: u64 = 0x0000_0007_ffff_0000;
        assert!(set.insert(stack_vpn));
        assert!(set.contains(stack_vpn));
        assert!(!set.contains(low_vpn), "35-bit stack VPN must not collide with low 32-bit VPN");
        assert!(set.insert(low_vpn));
        assert_eq!(set.len(), 2);
        let drained = set.drain_range(stack_vpn, stack_vpn + 1);
        assert_eq!(drained, vec![stack_vpn]);
        assert!(!set.contains(stack_vpn));
        assert!(set.contains(low_vpn));
    }

    /// Task 7 pin 1: private page (including 35-bit stack VA) and shared segment
    /// page both page out through Pass A -> Pass B and return byte-for-byte.
    #[test]
    fn private_and_shared_pages_page_out_and_return_byte_for_byte() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(32);
        let engine = make_engine(4 * ARENA_BYTES);

        // Private 35-bit stack page.
        let mut proc = MockProc::new(&engine);
        let stack_vpn: u64 = 0x7_ffff_0005;
        let pfn_priv = hw_alloc_page().unwrap();
        fill_compressible(pfn_priv, 0xCAFE_0001);
        let orig_priv = HW.lock().unwrap().pages[pfn_priv];
        proc.mappings.insert(stack_vpn, (pfn_priv, true));

        // Shared segment page.
        let seg_id = SharedId { slot: 3, generation: 9 };
        let seg_vpn: u64 = 17;
        let pfn_seg = hw_alloc_page().unwrap();
        fill_compressible(pfn_seg, 0xBEEF_0017);
        let orig_seg = HW.lock().unwrap().pages[pfn_seg];
        let mut seg_pages: BTreeMap<u64, usize> = BTreeMap::new();
        seg_pages.insert(seg_vpn, pfn_seg);

        // Pass A: mark evicting and clear leaf.
        let owner_priv = OwnerId::Private(proc.space);
        assert!(engine.mark_evicting(owner_priv, stack_vpn));
        proc.mappings.get_mut(&stack_vpn).unwrap().1 = false;

        let owner_seg = OwnerId::Shared(seg_id);
        assert!(engine.mark_evicting(owner_seg, seg_vpn));
        assert_eq!(engine.in_flight_pass_a(), 2);

        // Pass B: compress, index, handoff, free physical frames.
        let cand_priv = EvictCandidate {
            owner: owner_priv,
            vpn: stack_vpn,
            va: (stack_vpn << 12) as usize,
            pa: (pfn_priv as u64) << 12,
            kind_code: 0,
            pid: 1,
            is_rfmem: false,
        };
        assert_eq!(
            engine.finish_pass_b_one(
                &cand_priv,
                false,
                || {
                    if engine.commit_evicting_to_swapped(owner_priv, stack_vpn) {
                        proc.mappings.remove(&stack_vpn);
                        true
                    } else {
                        false
                    }
                },
                || unreachable!(),
            ),
            PassBResult::SwappedOut
        );
        hw_free_page(pfn_priv);

        let cand_seg = EvictCandidate {
            owner: owner_seg,
            vpn: seg_vpn,
            va: (seg_vpn << 12) as usize,
            pa: (pfn_seg as u64) << 12,
            kind_code: 0,
            pid: 0,
            is_rfmem: false,
        };
        assert_eq!(
            engine.finish_pass_b_one(
                &cand_seg,
                false,
                || {
                    if engine.commit_evicting_to_swapped(owner_seg, seg_vpn) {
                        seg_pages.remove(&seg_vpn);
                        true
                    } else {
                        false
                    }
                },
                || unreachable!(),
            ),
            PassBResult::SwappedOut
        );
        hw_free_page(pfn_seg);

        assert_eq!(engine.in_flight_pass_a(), 0);
        assert_eq!(engine.store_stats().stored_pages, 2);
        assert!(engine.is_swapped(owner_priv, stack_vpn));
        assert!(engine.is_swapped(owner_seg, seg_vpn));

        // Page-in private stack page into a fresh frame and verify bytes.
        let PageInLookup::Swapped(h_priv) = engine.begin_page_in(owner_priv, stack_vpn) else {
            panic!("expected Swapped for private page");
        };
        // Concurrent second faulter sees Busy.
        assert_eq!(engine.begin_page_in(owner_priv, stack_vpn), PageInLookup::Busy);
        let new_priv = hw_alloc_page().unwrap();
        engine.load_swapped_page(h_priv, new_priv).expect("decompress private");
        engine.finish_page_in_swapped(owner_priv, stack_vpn, h_priv);
        assert_eq!(HW.lock().unwrap().pages[new_priv], orig_priv);
        assert!(!engine.is_swapped(owner_priv, stack_vpn));

        // Page-in shared segment page into a fresh frame and verify bytes.
        let PageInLookup::Swapped(h_seg) = engine.begin_page_in(owner_seg, seg_vpn) else {
            panic!("expected Swapped for shared seg page");
        };
        let new_seg = hw_alloc_page().unwrap();
        engine.load_swapped_page(h_seg, new_seg).expect("decompress shared");
        engine.finish_page_in_swapped(owner_seg, seg_vpn, h_seg);
        assert_eq!(HW.lock().unwrap().pages[new_seg], orig_seg);

        // Zero stored pages, zero arenas, empty index.
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(engine.store_stats().zram_arenas, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
        assert_eq!(engine.index.len(), 0);
        assert_eq!(engine.pager_stats().pages_out, 2);
        assert_eq!(engine.pager_stats().pages_in, 2);
    }

    /// Task 7 pin 2: a fault on an evicting page cancels Pass A, restores the
    /// leaf, and Pass B skips (even if compression raced before commit).
    #[test]
    fn fault_on_evicting_page_cancels_and_pass_b_skips() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(16);
        let engine = make_engine(4 * ARENA_BYTES);
        let mut proc = MockProc::new(&engine);
        let owner = OwnerId::Private(proc.space);
        let vpn = 42u64;
        let pfn = hw_alloc_page().unwrap();
        fill_compressible(pfn, 0x1234_5678);
        proc.mappings.insert(vpn, (pfn, true));

        // Pass A clears leaf and marks evicting.
        assert!(engine.mark_evicting(owner, vpn));
        proc.mappings.get_mut(&vpn).unwrap().1 = false;

        // Fault arrives before Pass B: cancels evicting and restores leaf.
        assert!(engine.cancel_evicting(owner, vpn));
        proc.mappings.get_mut(&vpn).unwrap().1 = true;
        assert_eq!(engine.pager_stats().evict_canceled, 1);

        // Pass B runs and skips cleanly.
        let cand = EvictCandidate {
            owner,
            vpn,
            va: (vpn << 12) as usize,
            pa: (pfn as u64) << 12,
            kind_code: 0,
            pid: 1,
            is_rfmem: false,
        };
        assert_eq!(
            engine.finish_pass_b_one(&cand, false, || panic!("must not commit"), || panic!()),
            PassBResult::Canceled
        );
        assert!(!engine.is_swapped(owner, vpn));
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);

        // Also test cancel racing *during* Pass B compression (between write_page_4k and commit):
        assert!(engine.mark_evicting(owner, vpn));
        assert_eq!(
            engine.finish_pass_b_one(
                &cand,
                false,
                || {
                    // Simulate fault cancelling right before commit acquires PROC_TABLE.
                    assert!(engine.cancel_evicting(owner, vpn));
                    engine.commit_evicting_to_swapped(owner, vpn)
                },
                || unreachable!(),
            ),
            PassBResult::Canceled
        );
        assert_eq!(engine.index.len(), 0);
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    /// Task 7 pin 3: an incompressible page stays resident, clears evicting,
    /// restores its leaf, and increments `incompressible` (not `swap_full`).
    #[test]
    fn incompressible_page_stays_resident_and_restores_leaf() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(16);
        let engine = make_engine(4 * ARENA_BYTES);
        let mut proc = MockProc::new(&engine);
        let owner = OwnerId::Private(proc.space);
        let vpn = 9u64;
        let pfn = hw_alloc_page().unwrap();
        fill_incompressible(pfn, 0xDEAD_BEEF);
        proc.mappings.insert(vpn, (pfn, true));

        assert!(engine.mark_evicting(owner, vpn));
        proc.mappings.get_mut(&vpn).unwrap().1 = false;

        let cand = EvictCandidate {
            owner,
            vpn,
            va: (vpn << 12) as usize,
            pa: (pfn as u64) << 12,
            kind_code: 0,
            pid: 1,
            is_rfmem: false,
        };
        let mut restored = false;
        let res = engine.finish_pass_b_one(
            &cand,
            false,
            || panic!("incompressible must not commit"),
            || {
                assert!(engine.clear_evicting_stay_resident(owner, vpn));
                proc.mappings.get_mut(&vpn).unwrap().1 = true;
                restored = true;
            },
        );
        assert_eq!(res, PassBResult::Incompressible);
        assert!(restored);
        assert!(proc.mappings[&vpn].1, "leaf restored");
        assert!(!engine.is_evicting(owner, vpn));
        assert!(!engine.is_swapped(owner, vpn));
        assert_eq!(engine.pager_stats().incompressible, 1);
        assert_eq!(engine.pager_stats().swap_full, 0);
        assert_eq!(engine.index.len(), 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    /// Task 7 pin 4: exit, `segfree`, and shared-segment release drain their
    /// swapped sets to an empty index and zero zram arenas.
    #[test]
    fn exit_and_segfree_drain_to_empty_index_and_zero_arenas() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(64);
        let engine = make_engine(4 * ARENA_BYTES);

        let proc = MockProc::new(&engine);
        let owner_priv = OwnerId::Private(proc.space);
        let seg_id = SharedId { slot: 1, generation: 2 };
        let owner_seg = OwnerId::Shared(seg_id);

        for i in 0..20u64 {
            let pfn = hw_alloc_page().unwrap();
            fill_compressible(pfn, i as u32 + 100);
            let owner = if i < 10 { owner_priv } else { owner_seg };
            assert!(engine.mark_evicting(owner, i));
            let cand = EvictCandidate {
                owner,
                vpn: i,
                va: (i << 12) as usize,
                pa: (pfn as u64) << 12,
                kind_code: 0,
                pid: 1,
                is_rfmem: false,
            };
            assert_eq!(
                engine.finish_pass_b_one(&cand, false, || engine.commit_evicting_to_swapped(owner, i), || panic!()),
                PassBResult::SwappedOut
            );
            hw_free_page(pfn);
        }
        assert_eq!(engine.store_stats().stored_pages, 20);
        assert!(engine.store_stats().zram_arenas >= 1);

        // Partial segfree drains half of the shared segment.
        assert_eq!(engine.drain_span(owner_seg, 10, 15, |_| {}), 5);
        assert_eq!(engine.store_stats().stored_pages, 15);

        // Process exit drains its private space; segment release drains the rest.
        engine.release_space(proc.space, |_| {});
        assert_eq!(engine.store_stats().stored_pages, 5);
        engine.destroy_shared_seg(seg_id);

        assert_eq!(engine.index.len(), 0);
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(engine.store_stats().zram_arenas, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    /// Task 7 pin 5 + D-12: corrupt swap unit returns `PagerError::Corrupt`,
    /// increments `corrupt_pages`, and leaves destination frame untouched.
    #[test]
    fn corrupt_swap_unit_is_rejected_and_counted() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(16);
        let engine = make_engine(4 * ARENA_BYTES);
        let proc = MockProc::new(&engine);
        let owner = OwnerId::Private(proc.space);
        let pfn = hw_alloc_page().unwrap();
        fill_compressible(pfn, 0x55AA_55AA);

        // Corrupt the compressed byte written to the arena.
        HW.lock().unwrap().corrupt_next_arena_byte = true;
        assert!(engine.mark_evicting(owner, 7));
        let cand = EvictCandidate {
            owner,
            vpn: 7,
            va: 7 << 12,
            pa: (pfn as u64) << 12,
            kind_code: 0,
            pid: 1,
            is_rfmem: false,
        };
        assert_eq!(
            engine.finish_pass_b_one(&cand, false, || engine.commit_evicting_to_swapped(owner, 7), || panic!()),
            PassBResult::SwappedOut
        );
        hw_free_page(pfn);

        let PageInLookup::Swapped(handle) = engine.begin_page_in(owner, 7) else {
            panic!("expected Swapped");
        };
        let dst = hw_alloc_page().unwrap();
        HW.lock().unwrap().pages[dst].fill(0xCC);
        assert_eq!(engine.load_swapped_page(handle, dst), Err(PagerError::Corrupt));
        assert_eq!(HW.lock().unwrap().pages[dst], [0xCC; LZ4_PAGE_SIZE]);
        assert_eq!(engine.pager_stats().corrupt_pages, 1);
        engine.abort_page_in(owner, 7);
        engine.release_space(proc.space, |_| {});
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    /// Task 8 pins:
    /// 1. Non-RFMEM fork aliases swapped pages; child reads parent's swapped
    ///    page into a private frame while parent's copy survives; alias
    ///    outlives one owner's exit and frees only when the last leaves.
    /// 2. RFMEM sharers share `SpaceId` and see `Resident(pa)` until all map.
    #[test]
    fn fork_non_rfmem_alias_and_rfmem_resident_sharing() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(32);
        let engine = make_engine(4 * ARENA_BYTES);

        // --- Part 1: Non-RFMEM fork aliasing ---
        let parent = MockProc::new(&engine);
        let p_owner = OwnerId::Private(parent.space);
        let pfn = hw_alloc_page().unwrap();
        fill_compressible(pfn, 0xFACE_B00C);
        let orig = HW.lock().unwrap().pages[pfn];

        assert!(engine.mark_evicting(p_owner, 10));
        let cand = EvictCandidate {
            owner: p_owner,
            vpn: 10,
            va: 10 << 12,
            pa: (pfn as u64) << 12,
            kind_code: 0,
            pid: 1,
            is_rfmem: false,
        };
        assert_eq!(
            engine.finish_pass_b_one(&cand, false, || engine.commit_evicting_to_swapped(p_owner, 10), || panic!()),
            PassBResult::SwappedOut
        );
        hw_free_page(pfn);

        // Fork child without RFMEM: aliases parent's swapped page with 0 frames.
        let child = MockProc::new(&engine);
        let c_owner = OwnerId::Private(child.space);
        assert_eq!(
            engine.fork_alias_swapped(p_owner, child.space, |_| false, |_, _| Ok(())).unwrap(),
            1
        );
        assert!(engine.is_swapped(c_owner, 10));
        assert_eq!(engine.store_stats().stored_pages, 1, "single shared compressed slot");

        // Parent exits FIRST -> alias keeps compressed slot alive for child!
        engine.release_space(parent.space, |_| {});
        assert_eq!(engine.store_stats().stored_pages, 1, "alias outlived parent exit");

        // Child faults it back byte-for-byte -> now last owner, slot frees!
        let PageInLookup::Swapped(ch) = engine.begin_page_in(c_owner, 10) else {
            panic!("child must see Swapped");
        };
        let c_pfn = hw_alloc_page().unwrap();
        engine.load_swapped_page(ch, c_pfn).unwrap();
        engine.finish_page_in_swapped(c_owner, 10, ch);
        assert_eq!(HW.lock().unwrap().pages[c_pfn], orig);
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
        engine.release_space(child.space, |_| {});

        // --- Part 2: RFMEM shared space + Resident(pa) handoff ---
        let rf_space = engine.alloc_space().unwrap();
        engine.acquire_space(rf_space).unwrap(); // 2 RFMEM members
        let rf_owner = OwnerId::Private(rf_space);

        let pfn2 = hw_alloc_page().unwrap();
        fill_compressible(pfn2, 0x9988_7766);
        let orig2 = HW.lock().unwrap().pages[pfn2];
        assert!(engine.mark_evicting(rf_owner, 20));
        let cand2 = EvictCandidate {
            owner: rf_owner,
            vpn: 20,
            va: 20 << 12,
            pa: (pfn2 as u64) << 12,
            kind_code: 0,
            pid: 2,
            is_rfmem: true,
        };
        assert_eq!(
            engine.finish_pass_b_one(&cand2, false, || engine.commit_evicting_to_swapped(rf_owner, 20), || panic!()),
            PassBResult::SwappedOut
        );
        hw_free_page(pfn2);

        // Member A faults it in and publishes Resident(pa) for Member B.
        let PageInLookup::Swapped(rh) = engine.begin_page_in(rf_owner, 20) else {
            panic!("RFMEM member A sees Swapped");
        };
        let restored_pfn = hw_alloc_page().unwrap();
        let restored_pa = (restored_pfn as u64) << 12;
        engine.load_swapped_page(rh, restored_pfn).unwrap();
        assert_eq!(HW.lock().unwrap().pages[restored_pfn], orig2);
        engine.publish_rfmem_resident(rf_space, 20, restored_pa, rh).unwrap();
        // Compressed slot is already freed; Resident(pa) stays until B maps.
        assert_eq!(engine.store_stats().stored_pages, 0);
        engine.abort_page_in(rf_owner, 20); // release paging_in while B hasn't mapped yet

        // Member B faults on the same VPN and receives Resident(restored_pa)!
        assert_eq!(engine.begin_page_in(rf_owner, 20), PageInLookup::Resident(restored_pa));
        engine.finish_rfmem_all_mapped(rf_space, 20);
        assert!(!engine.is_swapped(rf_owner, 20));
        assert_eq!(engine.index.len(), 0);

        // Releasing both RFMEM members recycles the space cleanly.
        engine.release_space(rf_space, |_| {});
        engine.release_space(rf_space, |_| {});
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    /// Quarantine holds frames until every online CPU has acked the epoch
    /// (MEM-23, D-08).
    #[test]
    fn quarantine_holds_frames_until_epoch_passes() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        reset_hw(8);
        let engine = make_engine(2 * ARENA_BYTES);

        let mut q = Quarantine::new(4);
        let cur = smp::current_epoch();
        // A future sequence that has not yet been acked by online CPUs stays held,
        // while an already-passed sequence drains immediately.
        assert!(q.push(PhysAddr::new(0x1000), cur));
        assert_eq!(q.oldest_seq(), Some(cur));
        let mut out = [PhysAddr::new(0); 4];
        if smp::epoch_passed(cur) {
            assert_eq!(q.pop_ready(&mut out), 1);
            assert_eq!(out[0], PhysAddr::new(0x1000));
        }

        // Engine quarantine push + drain at an already-passed sequence (0).
        assert!(engine.quarantine_push(PhysAddr::new(0x2000), 0));
        assert!(engine.quarantine_push(PhysAddr::new(0x3000), 0));
        assert_eq!(engine.quarantine_len(), 2);
        let mut freed = Vec::new();
        assert_eq!(engine.drain_quarantine(|pa| freed.push(pa)), 2);
        assert_eq!(freed, vec![PhysAddr::new(0x2000), PhysAddr::new(0x3000)]);
        assert_eq!(engine.quarantine_len(), 0);
        assert_eq!(engine.pager_stats().quarantine_drained, 2);
    }

    /// Plan 17-03 Task 5 pins (portable engine):
    /// 1. Whole 2 MiB block pages out to ONE `SwapEntry::HandleTable` index
    ///    entry and ONE 4 KiB handle-table frame;
    /// 2. Page-in restores all 512 sub-pages byte-for-byte into a fresh
    ///    512-frame block, checking every unit's CRC32C, and frees the handle
    ///    table and all 512 swap slots;
    /// 3. A fault during Pass A cancels cleanly and leaves the block resident;
    /// 4. A corrupted unit inside the handle table fails `load_swapped_block`
    ///    with `PagerError::Corrupt` (caller maps nothing and kills);
    /// 5. Segment destroy drains a swapped block's handle table and all 512
    ///    swap slots cleanly to zero arenas.
    #[test]
    fn whole_block_swap_out_page_in_cancel_corrupt_and_destroy() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        // Pins B, D and E below count into `palloc`'s block counters,
        // which `#c/swap` prints: a test that moves them holds the
        // counters' guard for its length, as the page cache's tests do.
        let _stats = crate::palloc::stats_test_guard();
        // 512 source frames + 512 destination frames + 4 handle-table frames.
        reset_hw(1030);
        let mut engine = make_engine(16 * ARENA_BYTES);

        fn read_ht(pa: PhysAddr, dst: &mut [u8; 4096]) {
            let pfn = (pa.addr() >> 12) as usize;
            dst.copy_from_slice(&HW.lock().unwrap().pages[pfn]);
        }
        fn free_ht(pa: PhysAddr) {
            let pfn = (pa.addr() >> 12) as usize;
            HW.lock().unwrap().pages[pfn].fill(0);
        }
        engine.set_handle_table_hooks(HandleTableHooks {
            read_frame: read_ht,
            free_frame: free_ht,
        });

        let seg_id = SharedId { slot: 3, generation: 1 };
        let owner = OwnerId::Shared(seg_id);
        let base_vpn: u64 = 512; // 2 MiB-aligned offset
        let src_base_pfn: usize = 0;
        let dst_base_pfn: usize = 512;
        let ht_pfn: usize = 1024;
        let ht_pa = PhysAddr::new((ht_pfn as u64) << 12);

        // Seed 512 distinct compressible pages in src_base_pfn..src_base_pfn+512
        // (mix of repeated words and structured compressible data).
        {
            let mut hw = HW.lock().unwrap();
            for i in 0..512usize {
                let page = &mut hw.pages[src_base_pfn + i];
                if i % 4 == 0 {
                    // Zero / uniform fill -> Tier 0 inline fill.
                    let word = (i as u32).wrapping_mul(0x0101_0001).to_le_bytes();
                    for chunk in page.chunks_exact_mut(4) {
                        chunk.copy_from_slice(&word);
                    }
                } else {
                    for (j, b) in page.iter_mut().enumerate() {
                        *b = ((i ^ (j >> 4)) & 0xFF) as u8;
                    }
                }
            }
        }

        // Pin A: Pass A cancel aborts Pass B cleanly.
        assert!(engine.mark_evicting(owner, base_vpn));
        assert!(engine.cancel_evicting(owner, base_vpn));
        let mut ht_freed = 0usize;
        let res = engine.finish_pass_b_block(
            owner,
            base_vpn,
            (src_base_pfn as u64) << 12,
            false,
            || Some(ht_pa),
            |pa, buf| {
                HW.lock().unwrap().pages[(pa.addr() >> 12) as usize].copy_from_slice(buf);
            },
            |_| ht_freed += 1,
            || true,
            || {},
        );
        assert_eq!(res, PassBResult::Canceled);
        assert_eq!(engine.index.len(), 0);
        assert_eq!(ht_freed, 0);

        // Pin B: Whole-block Pass A -> Pass B creates ONE index entry and ONE
        // handle-table frame.
        assert!(engine.mark_evicting(owner, base_vpn));
        let res = engine.finish_pass_b_block(
            owner,
            base_vpn,
            (src_base_pfn as u64) << 12,
            false,
            || Some(ht_pa),
            |pa, buf| {
                HW.lock().unwrap().pages[(pa.addr() >> 12) as usize].copy_from_slice(buf);
            },
            |_| panic!("handle table must not be freed on success"),
            || engine.commit_evicting_to_swapped(owner, base_vpn),
            || panic!("must not skip"),
        );
        assert_eq!(res, PassBResult::SwappedOut);
        assert_eq!(engine.index.len(), 1, "one index entry for all 512 units");
        assert!(engine.is_swapped(owner, base_vpn));

        // Pin C: Corrupting one zram unit triggers PagerError::Corrupt on load.
        let PageInLookup::HandleTable(found_ht) = engine.begin_page_in(owner, base_vpn) else {
            panic!("expected HandleTable lookup");
        };
        assert_eq!(found_ht, ht_pa);
        assert_eq!(engine.begin_page_in(owner, base_vpn), PageInLookup::Busy);

        // Corrupt a byte in zram arena 0 temporarily, verify Corrupt, then restore.
        let saved_byte = {
            let mut hw = HW.lock().unwrap();
            let arena = hw.arenas[0].as_mut().unwrap();
            let b = arena[10];
            arena[10] ^= 0xFF;
            b
        };
        assert_eq!(
            engine.load_swapped_block(found_ht, dst_base_pfn, read_ht),
            Err(PagerError::Corrupt)
        );
        assert!(engine.pager_stats().corrupt_pages >= 1);
        HW.lock().unwrap().arenas[0].as_mut().unwrap()[10] = saved_byte;

        // Pin D: Clean page-in restores all 512 pages byte-for-byte into
        // dst_base_pfn..dst_base_pfn+512 and frees the handle table & all slots.
        engine.load_swapped_block(found_ht, dst_base_pfn, read_ht).expect("clean block load");
        {
            let hw = HW.lock().unwrap();
            for i in 0..512usize {
                assert_eq!(hw.pages[dst_base_pfn + i], hw.pages[src_base_pfn + i], "subpage {i}");
            }
        }
        let mut freed_pa = None;
        engine.finish_page_in_block(owner, base_vpn, found_ht, read_ht, |pa| freed_pa = Some(pa));
        assert_eq!(freed_pa, Some(ht_pa));
        assert_eq!(engine.index.len(), 0);
        assert!(!engine.is_swapped(owner, base_vpn));
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);

        // Pin E: Swapping out again and destroying the shared segment drains
        // the handle table and all 512 swap slots to 0 arenas.
        assert!(engine.mark_evicting(owner, base_vpn));
        let res2 = engine.finish_pass_b_block(
            owner,
            base_vpn,
            (src_base_pfn as u64) << 12,
            false,
            || Some(ht_pa),
            |pa, buf| {
                HW.lock().unwrap().pages[(pa.addr() >> 12) as usize].copy_from_slice(buf);
            },
            |_| panic!("no rollback"),
            || engine.commit_evicting_to_swapped(owner, base_vpn),
            || panic!("no skip"),
        );
        assert_eq!(res2, PassBResult::SwappedOut);
        engine.destroy_shared_seg(seg_id);
        assert_eq!(engine.index.len(), 0);
        assert_eq!(engine.store_stats().stored_pages, 0);
        assert_eq!(HW.lock().unwrap().live_arenas, 0);
    }

    #[test]
    fn move_swapped_vpns_oom_preserves_source_vpns_and_detach_tier2_cleans_handle_table() {
        let _guard = HW_TEST_LOCK.lock().unwrap();
        let _stats = crate::palloc::stats_test_guard();
        reset_hw(600);
        let mut engine = make_engine(16 * ARENA_BYTES);

        // Part A: Swap out 3 private VPNs for space_src outside `target_block`,
        // pack `target_block` to all 16 home slots in the 16-block initial table,
        // then deny frames (`budget(0)`) so `move_swapped_vpns` deterministically
        // hits OOM on the first insert without losing the other 2 VPNs!
        let space_src = SpaceId { slot: 10, generation: 1 };
        let space_dst = SpaceId { slot: 20, generation: 2 };
        let space_fill = SpaceId { slot: 99, generation: 1 };
        let mut src_vpns = Vec::new();
        let mut cand_vpn = 1u64;
        let dst_block = loop {
            let b_src = ds::tpht::feistel::split(AnonKey::private(space_src, cand_vpn).0, 4).0;
            let b_dst = ds::tpht::feistel::split(AnonKey::private(space_dst, cand_vpn).0, 4).0;
            if b_src != b_dst {
                src_vpns.push(cand_vpn);
                break b_dst;
            }
            cand_vpn += 1;
        };
        while src_vpns.len() < 3 {
            cand_vpn += 1;
            let b_src = ds::tpht::feistel::split(AnonKey::private(space_src, cand_vpn).0, 4).0;
            if b_src != dst_block {
                src_vpns.push(cand_vpn);
            }
        }
        for (idx, &vpn) in src_vpns.iter().enumerate() {
            let owner = OwnerId::Private(space_src);
            assert!(engine.mark_evicting(owner, vpn));
            let cand = EvictCandidate {
                owner,
                vpn,
                va: (vpn as usize) << 12,
                pa: ((idx as u64) + 1) << 12,
                kind_code: 0,
                pid: 10,
                is_rfmem: false,
            };
            assert_eq!(
                engine.finish_pass_b_one(
                    &cand,
                    false,
                    || engine.commit_evicting_to_swapped(owner, vpn),
                    || panic!("no skip"),
                ),
                PassBResult::SwappedOut
            );
        }
        let mut filled = 0usize;
        let mut fill_vpn = 0u64;
        while filled < 16 {
            let key = AnonKey::private(space_fill, fill_vpn);
            if ds::tpht::feistel::split(key.0, 4).0 == dst_block {
                engine.index.insert(key, SwapEntry::Swapped(SwapHandle((1u64 << 62) | 1))).unwrap();
                filled += 1;
            }
            fill_vpn += 1;
        }
        assert_eq!(engine.index.blocks(), 16, "still on the initial 16-block table");
        crate::framestore::test_frames::budget(0);
        let oom_res = engine.move_swapped_vpns(space_src, space_dst, 0, cand_vpn + 10);
        crate::framestore::test_frames::budget(usize::MAX);
        assert!(oom_res.is_err(), "packed target home block must trigger SwapIndex OOM");
        assert_eq!(
            engine.swapped_count(OwnerId::Private(space_src)),
            3,
            "OOM during move_swapped_vpns orphaned remaining source VPNs!"
        );

        // Part B: Detaching Tier 2 must also drop 2 MiB HandleTable entries backed by Tier 2!
        static HT_FREED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
        fn read_ht(pa: PhysAddr, dst: &mut [u8; 4096]) {
            let pfn = (pa.addr() >> 12) as usize;
            dst.copy_from_slice(&HW.lock().unwrap().pages[pfn]);
        }
        fn free_ht(pa: PhysAddr) {
            let pfn = (pa.addr() >> 12) as usize;
            HW.lock().unwrap().pages[pfn].fill(0);
            HT_FREED.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        }
        engine.set_handle_table_hooks(HandleTableHooks { read_frame: read_ht, free_frame: free_ht });

        let disk = crate::swap_blk::RamSwapDisk::new(1024);
        engine.store.attach_authenticated_swap(disk, &[0x77; 32], 9).unwrap();

        let owner = OwnerId::Private(SpaceId { slot: 55, generation: 1 });
        let base_vpn = 512;
        let ht_pa = PhysAddr::new(550 << 12);
        assert!(engine.mark_evicting(owner, base_vpn));
        assert_eq!(
            engine.finish_pass_b_block(
                owner,
                base_vpn,
                0,
                false,
                || Some(ht_pa),
                |pa, buf| {
                    HW.lock().unwrap().pages[(pa.addr() >> 12) as usize].copy_from_slice(buf);
                },
                |_| panic!("no rollback"),
                || engine.commit_evicting_to_swapped(owner, base_vpn),
                || panic!("no skip"),
            ),
            PassBResult::SwappedOut
        );
        assert!(engine.is_swapped(owner, base_vpn));
        let before_freed = HT_FREED.load(core::sync::atomic::Ordering::SeqCst);
        assert!(engine.detach_tier2() > 0);
        assert!(
            !engine.is_swapped(owner, base_vpn),
            "Tier-2 backed 2 MiB HandleTable entry must be detached with Tier 2"
        );
        assert_eq!(
            HT_FREED.load(core::sync::atomic::Ordering::SeqCst),
            before_freed + 1,
            "HandleTable frame must be freed on Tier 2 detach"
        );
    }
}
