//! pagecache — the Flattened-TPHT `palloc.hash` image page cache and its
//! shared-text reverse map (MEM-16, D-14, D-15, D-17, D-18, D-29).
//!
//! The cache maps `(image_id, page_idx)` to one physical frame that every
//! process running the image can map.  Keys are the exact 64-bit packing
//! `((image_id as u64) << 32) | (page_idx as u64)`; the full key is stored
//! in the TPHT value so a fingerprint match is verified against the whole
//! key (no collision aliasing).
//!
//! Only *re-readable* pages are cacheable and droppable (D-14, D-15):
//!
//! - `SharedText` — user text, mapped read-only,
//! - `UntouchedData` — initialised-data pages no process has written.
//!
//! Dirty anonymous memory (bss, stack, heap, written data) is never
//! inserted, and the moment an untouched page is written it leaves:
//! [`PageCache::mark_data_dirty`] takes it out of the queue, the hash and
//! the reverse map.  So what the cache holds is exactly what it may drop,
//! and "still in the cache" is one answer for every reader of it: the
//! evictor, a fork asking whether a parent's data page is still untouched,
//! and exit's ownership test.
//!
//! Every writer, rmap mutation and queue mutation runs under `Lock` at
//! `LockRank::PageCache` (Rank 20), strictly below `PROC_TABLE` (50) and
//! `PAGE_ALLOC` (70).
//!
//! **The reverse map is the evictor's map from a frame to its mappings.**
//! No arch walks process logs to find them.  That is sound only under three
//! rules, all held here:
//!
//! - *An entry before the frame can be evicted.*  A fault joining a cached
//!   frame goes through [`PageCache::claim`] (or `insert_or_claim` on the
//!   miss path): the lookup and the entry are ONE critical section, so an
//!   eviction that begins after it sees the entry.  The arch then installs
//!   the leaf and publishes the record LAST: until the process's log names
//!   the frame, the entry is one the evictor cannot act on, and it leaves
//!   the frame alone.  A mapping that is not installed after all drops its
//!   entry again ([`PageCache::remove_rmap`]).
//! - *A frame leaves the cache only when the arch has evicted it, or the
//!   page has been written.*  [`PageCache::evict_one`] chooses a victim,
//!   calls the arch evictor, and removes the frame from the hash, the
//!   queue and the reverse map only on `Dropped`.  Anything else — a
//!   mapping still being installed, a process between taking its records
//!   and dropping its entries on exit — leaves the frame cached exactly
//!   as it was, so "still in the cache" stays the ownership test exit
//!   relies on.  A written page is nobody's to drop, and leaves the same
//!   way: by [`PageCache::mark_data_dirty`], or here when the arch
//!   answers `DirtyRestored`.
//! - *A unique slot per process.*  `RmapEntry::proc_slot` is the process's
//!   index in the arch process table, which no second process occupies.
//!
//! Unmapped frames (no entry left) cost nothing to reclaim: `evict_one`
//! hands them back without calling the arch evictor.
//!
//! TPHT sizing follows DEBT-04's production rule:
//! `banks_for_occupancy(num_blocks, 85)` (twice the measured worst-case
//! spill at 85% occupancy).

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use ds::tpht::flattened::{FlattenedTphtShard, banks_for_occupancy};
use ds::tpht::store::BoxedStore;
use ds::tpht::{NoProbe, TphtError};

use crate::mcslock::{Lock, LockNode};
use crate::mem::PhysAddr;
use crate::palloc::{
    record_cache_droppable, record_cache_hit, record_cache_insert, record_cache_insert_failure,
    record_cache_miss, record_cache_remove, record_evict_data, record_evict_text,
    record_pinned_skipped,
};
use crate::smp::LockRank;

/// Physical addresses are packed below bit 52; the top 12 bits of the value
/// word carry the page metadata (`kind` and generation).
pub const PA_BITS: u32 = 52;
/// Mask of the physical address inside a TPHT value word.
pub const PA_MASK: u64 = (1 << PA_BITS) - 1;
/// Generation field width inside the packed metadata.
pub const GENERATION_BITS: u32 = 10;

/// The `(image_id, page_idx)` cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageKey {
    pub image_id: u32,
    pub page_idx: u32,
}

impl PageKey {
    /// A cache key.
    pub const fn new(image_id: u32, page_idx: u32) -> Self {
        Self { image_id, page_idx }
    }

    /// The exact 64-bit TPHT key: `(image_id << 32) | page_idx`.
    pub const fn packed(self) -> u64 {
        ((self.image_id as u64) << 32) | (self.page_idx as u64)
    }

    /// Recover a key from its packed form.
    pub const fn from_packed(packed: u64) -> Self {
        Self { image_id: (packed >> 32) as u32, page_idx: packed as u32 }
    }
}

/// What kind of image page a cache entry holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKind {
    /// User text, mapped read-only; droppable and re-readable.
    SharedText,
    /// Initialised data no process has written; droppable until written.
    UntouchedData,
}

impl PageKind {
    fn bit(self) -> u64 {
        match self {
            PageKind::SharedText => 0,
            PageKind::UntouchedData => 1,
        }
    }

    fn from_bit(bit: u64) -> Self {
        if bit & 1 == 0 { PageKind::SharedText } else { PageKind::UntouchedData }
    }
}

/// One process mapping of a shared frame.
///
/// `proc_slot` is the process's index in the arch process table, not its
/// pid: pids wrap, a table index is one process for as long as the table
/// lives, and the evictor resolves an entry by indexing the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RmapEntry {
    pub proc_slot: u16,
    pub page_va: usize,
}

/// What the arch evictor did with a victim ([`PageCache::evict_one`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvictOutcome {
    /// Every mapping of the frame is cleared and its record dropped: the
    /// frame leaves the cache.  The address is the page the remote TLB
    /// flush must reach (`None`: flush everything).
    Dropped(Option<usize>),
    /// A concurrent write dirtied the frame: its leaves are restored and it
    /// stays mapped, and it leaves the cache like any written page.
    DirtyRestored,
    /// The frame cannot be evicted now and stays cached exactly as it was:
    /// a mapping is still being installed, or the frame has more owners
    /// than its kind allows.
    Skipped,
}

/// A cache hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachedPage {
    pub key: PageKey,
    pub pa: PhysAddr,
    pub kind: PageKind,
}

/// A frame chosen for eviction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvictionCandidate {
    pub key: PageKey,
    pub pa: PhysAddr,
    pub kind: PageKind,
    /// Every mapping the arch layer must unmap before the frame returns to
    /// `PageAlloc`, as the reverse map has them.  Empty when no process
    /// maps the frame (the cache reclaims it without the arch layer).
    pub rmaps: Vec<RmapEntry>,
}

/// Whether every one of a victim's entries names a mapping that is
/// installed, by the arch evictor's own test.  The evictor may act only
/// when this is true: an entry whose mapping is not there is either still
/// being installed on the process's own CPU or belongs to a process on its
/// way out, and neither may be treated as absent.
pub fn rmap_entries_live(rmaps: &[RmapEntry], is_live: impl FnMut(&RmapEntry) -> bool) -> bool {
    rmaps.iter().all(is_live)
}

/// Cache errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageCacheError {
    /// The key is already cached.
    Exists,
    /// The TPHT's overflow banks are full.
    Full,
    /// The physical address is not page-aligned or does not fit the packed
    /// value word.
    BadValue,
    /// The TPHT rejected the block count.
    BadBlockCount,
}

impl From<TphtError> for PageCacheError {
    fn from(error: TphtError) -> Self {
        match error {
            TphtError::Exists => PageCacheError::Exists,
            TphtError::BadBlockCount => PageCacheError::BadBlockCount,
            _ => PageCacheError::Full,
        }
    }
}

/// A droppable queue entry: the key, its frame and its kind.
type Droppable = (PageKey, PhysAddr, PageKind);

/// The mutable cache state, always taken under `PAGE_CACHE` (Rank 20).
struct CacheState {
    /// On the kernel heap, said here in so many words: no store is a
    /// default, and nothing that names one can drift onto a fixed heap
    /// without saying so.
    shard: FlattenedTphtShard<2, NoProbe, BoxedStore<2>>,
    /// `key -> [(proc_slot, page_va)]` for shared frames.
    rmap: BTreeMap<u64, Vec<RmapEntry>>,
    /// FIFO of cacheable, currently droppable pages.
    droppable: VecDeque<Droppable>,
    /// Next packed metadata generation (wraps inside `GENERATION_BITS`).
    generation: u64,
}

/// The `palloc.hash` image page cache.
pub struct PageCache {
    state: Lock<CacheState>,
}

impl PageCache {
    /// Build a cache over `num_blocks` TPHT home blocks with DEBT-04's
    /// production bank sizing for 85% occupancy.
    pub fn new(num_blocks: usize) -> Result<Self, PageCacheError> {
        let banks = banks_for_occupancy(num_blocks, 85);
        let shard = FlattenedTphtShard::<2, NoProbe, BoxedStore<2>>::with_banks(num_blocks, banks)?;
        Ok(Self {
            state: Lock::new_ranked(
                "palloc_hash",
                LockRank::PageCache,
                CacheState {
                    shard,
                    rmap: BTreeMap::new(),
                    droppable: VecDeque::new(),
                    generation: 0,
                },
            ),
        })
    }

    /// Look up a cached image page.  A cold or evicted page is `None`.
    pub fn lookup(&self, key: PageKey) -> Option<CachedPage> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        let packed = key.packed();
        let found = state.shard.lookup(packed, |value| value[1] == packed);
        let Some(found) = found else {
            record_cache_miss();
            return None;
        };
        record_cache_hit();
        let (pa, kind) = decode(&found.value)?;
        Some(CachedPage { key, pa, kind })
    }

    /// Look `key` up for a mapping that is about to be installed, and
    /// record the mapping in the reverse map, in ONE critical section.
    ///
    /// This is the only way a fault may use a cached frame.  Because the
    /// entry exists before the lock is released, no eviction that begins
    /// afterwards can miss the mapping, however long the arch takes to
    /// install it.  The arch publishes the process's record last and calls
    /// [`Self::remove_rmap`] if the mapping is not installed after all.
    /// A cold or evicted page is `None`.
    pub fn claim(&self, key: PageKey, entry: RmapEntry) -> Option<CachedPage> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let packed = key.packed();
        let Some(found) = state.shard.lookup(packed, |value| value[1] == packed) else {
            record_cache_miss();
            return None;
        };
        let Some((pa, kind)) = decode(&found.value) else {
            record_cache_miss();
            return None;
        };
        push_rmap(&mut state, packed, entry);
        record_cache_hit();
        Some(CachedPage { key, pa, kind })
    }

    /// The miss path's step, in ONE critical section: re-check the cache
    /// and either join the frame another CPU inserted meanwhile, or make
    /// `pa` the cached frame — and record the mapping either way.
    ///
    /// `Ok(Some(page))` names the frame to map, which is `pa` or the other
    /// CPU's frame (the caller frees its own then).  `Err` means the page
    /// is not cached at all (the table is full, the value is bad): nothing
    /// was recorded and the caller maps `pa` as a private page.  The
    /// entry-before-eviction rule of [`Self::claim`] holds here too.
    pub fn insert_or_claim(
        &self,
        key: PageKey,
        pa: PhysAddr,
        kind: PageKind,
        entry: RmapEntry,
    ) -> Result<Option<CachedPage>, PageCacheError> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let packed = key.packed();
        if let Some(found) = state.shard.lookup(packed, |value| value[1] == packed) {
            let (found_pa, found_kind) = decode(&found.value).ok_or(PageCacheError::BadValue)?;
            push_rmap(&mut state, packed, entry);
            record_cache_hit();
            return Ok(Some(CachedPage { key, pa: found_pa, kind: found_kind }));
        }
        // The re-check this replaces was a lookup of its own: its miss
        // stays counted, as the join above counts its hit.
        record_cache_miss();
        insert_entry_locked(&mut state, key, pa, kind)?;
        push_rmap(&mut state, packed, entry);
        Ok(Some(CachedPage { key, pa, kind }))
    }

    /// Cache a shared text frame (mapped read-only by every process).
    pub fn insert_text(&self, key: PageKey, pa: PhysAddr) -> Result<(), PageCacheError> {
        self.insert_entry(key, pa, PageKind::SharedText)
    }

    /// Cache an initialised-data frame no process has written yet.
    pub fn register_untouched_data(&self, key: PageKey, pa: PhysAddr) -> Result<(), PageCacheError> {
        self.insert_entry(key, pa, PageKind::UntouchedData)
    }

    fn insert_entry(&self, key: PageKey, pa: PhysAddr, kind: PageKind) -> Result<(), PageCacheError> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        insert_entry_locked(&mut state, key, pa, kind)
    }

    /// Mark a cached data frame as written: the page LEAVES the cache —
    /// its queue entry, its hash entry and its reverse-map entries.
    ///
    /// A written page is nobody's to drop: its bytes are no longer the
    /// image's, so it is not re-readable; no fork may copy it as an
    /// untouched page; and its frame is its owner's to free at exit.
    /// Until 2026-11-28 only the queue entry went.  The hash entry that
    /// stayed still answered "cached" to the fork's test of the parent's
    /// page — the child's copy of a WRITTEN page was mapped read-only and
    /// queued as droppable, and under pressure was dropped and re-read
    /// from the image — and to exit's, which left the frame for an evictor
    /// that no longer had it.
    ///
    /// Returns whether a page left: false for a frame the cache does not
    /// hold as untouched data (never cached, already written, or text).
    pub fn mark_data_dirty(&self, pa: PhysAddr) -> bool {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let mut left = false;
        let mut at = 0;
        while at < state.droppable.len() {
            let (key, frame, kind) = state.droppable[at];
            if frame != pa || kind != PageKind::UntouchedData {
                at += 1;
                continue;
            }
            state.droppable.remove(at);
            let packed = key.packed();
            if let Some(found) = state.shard.lookup(packed, |value| value[1] == packed)
                && decode(&found.value).is_some_and(|(cached, _)| cached == pa)
                && state.shard.remove(packed, |value| value[1] == packed)
            {
                record_cache_remove();
            }
            state.rmap.remove(&packed);
            left = true;
        }
        record_cache_droppable(state.droppable.len());
        left
    }
    /// Record that `proc_slot` maps `key` at `page_va`, for a mapping that
    /// is already installed (its leaf is in place and the process's record
    /// names the frame) and whose frame is not in the cache yet.
    ///
    /// The entry must come BEFORE the frame is inserted: once the frame is
    /// cached it is droppable, and an evictor finding no entry would treat
    /// it as unmapped and free it.  A fault installing a mapping uses
    /// [`Self::claim`] instead.
    pub fn add_rmap(&self, key: PageKey, entry: RmapEntry) {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        push_rmap(&mut state, key.packed(), entry);
    }

    /// Forget an entry whose mapping was not installed after all (the
    /// arch unwound a failed page-in).  Returns whether it was there.
    pub fn remove_rmap(&self, key: PageKey, entry: RmapEntry) -> bool {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let packed = key.packed();
        let Some(entries) = state.rmap.get_mut(&packed) else {
            return false;
        };
        let Some(at) = entries.iter().position(|stored| *stored == entry) else {
            return false;
        };
        entries.remove(at);
        if entries.is_empty() {
            state.rmap.remove(&packed);
        }
        true
    }

    /// Drop every mapping owned by `proc_slot` (exit/exec).  Cached frames
    /// stay in the hash and stay cached for other processes; one no
    /// process maps any more is the next thing `evict_one` reclaims.
    /// Returns the number of removed mappings.
    ///
    /// Exit calls this AFTER its records are gone, and under that order an
    /// entry without a record always means "being installed or being
    /// dismantled": the evictor leaves such a frame alone until this runs.
    pub fn remove_proc_rmaps(&self, proc_slot: u16) -> usize {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let mut removed = 0;
        let mut empty = Vec::new();
        for (packed, entries) in state.rmap.iter_mut() {
            let before = entries.len();
            entries.retain(|entry| entry.proc_slot != proc_slot);
            removed += before - entries.len();
            if entries.is_empty() {
                empty.push(*packed);
            }
        }
        for packed in empty {
            state.rmap.remove(&packed);
        }
        removed
    }

    /// Reclaim one droppable frame: choose it, let the arch evictor try it,
    /// and take it out of the cache only when it reports
    /// [`EvictOutcome::Dropped`].
    ///
    /// One critical section covers the choice AND the removal, so a frame
    /// the arch evictor does not take is left cached exactly as it was — in
    /// the hash, in the queue, in the reverse map.  (Until 2026-11-28 the
    /// victim left the hash first and every abort stranded it.)  The
    /// returned candidate is the frame to return to `PageAlloc`; its
    /// `rmaps` are empty when no process mapped it, and then the arch
    /// evictor was not called and no TLB flush is needed.  `None`: nothing
    /// droppable could be reclaimed.
    ///
    /// The arch evictor runs under `PAGE_CACHE` (Rank 20) here and may take
    /// `PROC_TABLE` (50) inside — the ascending order.  It must not call
    /// back into the cache.  Pinned frames are skipped and counted in
    /// `palloc::record_pinned_skipped()`.
    ///
    /// **Victim order: unmapped first.**  A cached page no process maps (its
    /// last entry was dropped by exit) costs nothing to reclaim — no leaf
    /// to clear, no TLB shootdown, and no immediate re-fault.  A page a
    /// running process maps is cheaper to keep: evicting it forces that
    /// process to fault the same page straight back in, and under sustained
    /// pressure the FIFO alone selects the hot page every round (the
    /// measured `text page-in va=0x18000` thrash: >370k refaults of one
    /// page).  When every droppable page is mapped, they go oldest first;
    /// one the arch keeps goes to the back of the queue.
    pub fn evict_one(
        &self,
        is_pinned: impl Fn(PhysAddr) -> bool,
        mut evict: impl FnMut(&EvictionCandidate) -> EvictOutcome,
    ) -> Option<(EvictionCandidate, Option<usize>)> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);

        // Pass 1: an unmapped page.  Only the first mapped entry is held
        // out of the queue (the oldest, tried first in pass 2); the rest
        // keep their FIFO order.
        let mut oldest_mapped: Option<Droppable> = None;
        for _ in 0..state.droppable.len() {
            let Some(entry) = state.droppable.pop_front() else {
                break;
            };
            if is_pinned(entry.1) {
                record_pinned_skipped();
                state.droppable.push_back(entry);
                continue;
            }
            if state.rmap.get(&entry.0.packed()).is_some_and(|entries| !entries.is_empty()) {
                if oldest_mapped.is_none() {
                    oldest_mapped = Some(entry);
                } else {
                    state.droppable.push_back(entry);
                }
                continue;
            }
            // A stale queue entry (its key left the hash already) is
            // dropped here; an unmapped page is reclaimed as it is.
            if let Some(candidate) = take_droppable(&mut state, entry) {
                if let Some(held) = oldest_mapped.take() {
                    state.droppable.push_front(held);
                }
                record_cache_droppable(state.droppable.len());
                return Some((candidate, None));
            }
        }

        // Pass 2: every page left is mapped — the oldest first.
        let mut next = oldest_mapped;
        let passes = state.droppable.len() + usize::from(next.is_some());
        for _ in 0..passes {
            let entry = match next.take() {
                Some(entry) => entry,
                None => match state.droppable.pop_front() {
                    Some(entry) => entry,
                    None => break,
                },
            };
            // The entries pinned in pass 1 came back round to the queue:
            // they are not offered either.
            if is_pinned(entry.1) {
                record_pinned_skipped();
                state.droppable.push_back(entry);
                continue;
            }
            match try_evict(&mut state, entry, &mut evict) {
                Tried::Reclaimed(candidate, va) => {
                    record_cache_droppable(state.droppable.len());
                    return Some((candidate, va));
                }
                Tried::Undroppable | Tried::Stale => {}
                Tried::Kept => state.droppable.push_back(entry),
            }
        }
        record_cache_droppable(state.droppable.len());
        None
    }

    /// The number of droppable queue entries (host tests).
    #[cfg(test)]
    pub(crate) fn droppable_len(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).droppable.len()
    }

    /// The reverse-map entries of `key`, in order (host tests).
    #[cfg(test)]
    pub(crate) fn rmap_of(&self, key: PageKey) -> Vec<RmapEntry> {
        let node = LockNode::new();
        self.state.lock(&node).rmap.get(&key.packed()).cloned().unwrap_or_default()
    }
}

/// Decode `(pa, kind)` from a TPHT value word pair.
fn decode(value: &[u64; 2]) -> Option<(PhysAddr, PageKind)> {
    let meta = value[0] >> PA_BITS;
    let kind = PageKind::from_bit(meta >> 1);
    Some((PhysAddr::new(value[0] & PA_MASK), kind))
}

/// Add an entry under the lock, once (the same entry twice is once).
fn push_rmap(state: &mut CacheState, packed: u64, entry: RmapEntry) {
    let entries = state.rmap.entry(packed).or_default();
    if !entries.contains(&entry) {
        entries.push(entry);
    }
}

/// [`PageCache::insert_entry`] with the lock held.
fn insert_entry_locked(state: &mut CacheState, key: PageKey, pa: PhysAddr, kind: PageKind) -> Result<(), PageCacheError> {
    if pa.addr() & (crate::palloc::FRAME_SIZE as u64 - 1) != 0 || pa.addr() > PA_MASK {
        return Err(PageCacheError::BadValue);
    }
    let packed = key.packed();
    let generation = state.generation & ((1 << GENERATION_BITS) - 1);
    state.generation = (generation + 1) & ((1 << GENERATION_BITS) - 1);
    let meta = (generation << 1) | kind.bit();
    let value = [pa.addr() | (meta << PA_BITS), packed];
    let inserted = state.shard.insert(packed, value, |candidate| candidate[1] == packed);
    if let Err(err) = inserted {
        record_cache_insert_failure();
        return Err(PageCacheError::from(err));
    }
    state.droppable.push_back((key, pa, kind));
    record_cache_insert();
    record_cache_droppable(state.droppable.len());
    Ok(())
}

fn record_evict(kind: PageKind) {
    match kind {
        PageKind::SharedText => record_evict_text(),
        PageKind::UntouchedData => record_evict_data(),
    }
}

/// Remove an unmapped queue entry from the hash and build the candidate.
/// Returns `None` for a stale entry (its key was already gone).
fn take_droppable(state: &mut CacheState, (key, pa, kind): Droppable) -> Option<EvictionCandidate> {
    let packed = key.packed();
    if !state.shard.remove(packed, |value| value[1] == packed) {
        return None;
    }
    record_cache_remove();
    record_evict(kind);
    // An unmapped page has no entries left; take any stale ones with it.
    let rmaps = state.rmap.remove(&packed).unwrap_or_default();
    Some(EvictionCandidate { key, pa, kind, rmaps })
}

/// What became of a mapped entry offered to the arch evictor.
enum Tried {
    /// The arch evictor cleared the mappings; the frame left the cache.
    Reclaimed(EvictionCandidate, Option<usize>),
    /// A concurrent write dirtied the frame under the evictor: it stays
    /// mapped and leaves the cache.
    Undroppable,
    /// The frame stays cached, droppable and in place, as it was.
    Kept,
    /// A stale queue entry: its key had left the hash already.
    Stale,
}

/// Offer one mapped queue entry to the arch evictor and settle the cache
/// by its answer.  The entries leave the reverse map for the call, so
/// nothing is cloned under the lock; they go back unless the frame is
/// reclaimed.
fn try_evict(
    state: &mut CacheState,
    (key, pa, kind): Droppable,
    evict: &mut impl FnMut(&EvictionCandidate) -> EvictOutcome,
) -> Tried {
    let packed = key.packed();
    let rmaps = state.rmap.remove(&packed).unwrap_or_default();
    let mut candidate = EvictionCandidate { key, pa, kind, rmaps };
    match evict(&candidate) {
        EvictOutcome::Dropped(va) => {
            if !state.shard.remove(packed, |value| value[1] == packed) {
                return Tried::Stale;
            }
            record_cache_remove();
            record_evict(kind);
            Tried::Reclaimed(candidate, va)
        }
        EvictOutcome::Skipped => {
            state.rmap.insert(packed, core::mem::take(&mut candidate.rmaps));
            Tried::Kept
        }
        // Written under the evictor: like any written page, the frame is
        // its owner's now, and the entries with it are gone.
        EvictOutcome::DirtyRestored => {
            if state.shard.remove(packed, |value| value[1] == packed) {
                record_cache_remove();
            }
            Tried::Undroppable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palloc::{evictor_stats, reset_evictor_stats};

    fn cache() -> PageCache {
        PageCache::new(16).expect("16 home blocks")
    }

    fn pa(frame: u64) -> PhysAddr {
        PhysAddr::new(frame * crate::palloc::FRAME_SIZE as u64)
    }

    /// `evict_one` with an arch evictor that takes whatever it is offered
    /// and maps nothing: the cache's own choice.
    fn take_victim(cache: &PageCache, is_pinned: impl Fn(PhysAddr) -> bool) -> Option<EvictionCandidate> {
        cache.evict_one(is_pinned, |_| EvictOutcome::Dropped(None)).map(|(candidate, _)| candidate)
    }

    /// Test 1 (MEM-16): one shared text frame maps into two processes and
    /// both mappings are recorded.
    #[test]
    fn shared_text_maps_one_frame_into_two_processes() {
        let cache = cache();
        let key = PageKey::new(7, 3);
        cache.insert_text(key, pa(10)).unwrap();
        cache.add_rmap(key, RmapEntry { proc_slot: 1, page_va: 0x4000 });
        cache.add_rmap(key, RmapEntry { proc_slot: 2, page_va: 0x9000 });

        let a = cache.lookup(key).expect("process A lookup");
        let b = cache.lookup(key).expect("process B lookup");
        assert_eq!(a.pa, b.pa, "both processes map the same physical frame");
        assert_eq!(a.pa, pa(10));
        assert_eq!(a.kind, PageKind::SharedText);

        let victim = take_victim(&cache, |_| false).expect("victim");
        assert_eq!(victim.key, key);
        assert_eq!(victim.rmaps.len(), 2);
        assert_eq!(cache.lookup(key), None, "key removed before the arch unmaps");
    }

    /// Test 2 (MEM-16): written data is never a victim — it leaves the
    /// cache, with its reverse-map entries, so no reader mistakes it for a
    /// page the cache owns.
    #[test]
    fn mark_data_dirty_removes_the_page_permanently() {
        let _stats = crate::palloc::stats_test_guard();
        reset_evictor_stats();
        let cache = cache();
        let text = PageKey::new(1, 1);
        let data = PageKey::new(1, 2);
        let entry = RmapEntry { proc_slot: 1, page_va: 0x2000 };
        cache.insert_text(text, pa(20)).unwrap();
        cache.register_untouched_data(data, pa(21)).unwrap();
        cache.add_rmap(data, entry);
        assert_eq!(cache.droppable_len(), 2);

        assert!(cache.mark_data_dirty(pa(21)));
        assert_eq!(cache.droppable_len(), 1);
        assert!(!cache.mark_data_dirty(pa(21)), "already removed");
        assert!(!cache.mark_data_dirty(pa(99)), "a frame the cache does not hold");
        assert!(!cache.mark_data_dirty(pa(20)), "text is not written");
        assert_eq!(cache.lookup(text).map(|page| page.pa), Some(pa(20)), "and the text page stays");

        let victim = take_victim(&cache, |_| false).expect("victim");
        assert_eq!(victim.key, text, "only the text page is droppable");
        assert_eq!(victim.kind, PageKind::SharedText);
        assert_eq!(cache.lookup(data), None, "written data leaves the cache");
        assert!(cache.rmap_of(data).is_empty(), "with its entry");
        assert!(evictor_stats().dropped_text >= 1);
        assert_eq!(evictor_stats().dropped_data, 0);
    }

    /// Test 3 (MEM-16): pinned frames are skipped and counted; a reclaimed
    /// victim's key is gone from the hash.
    #[test]
    fn evict_one_skips_pinned_frames() {
        let _stats = crate::palloc::stats_test_guard();
        reset_evictor_stats();
        let cache = cache();
        let pinned = PageKey::new(2, 1);
        let free = PageKey::new(2, 2);
        cache.insert_text(pinned, pa(30)).unwrap();
        cache.insert_text(free, pa(31)).unwrap();

        let victim = take_victim(&cache, |frame| frame == pa(30)).expect("an unpinned victim");
        assert_eq!(victim.key, free);
        assert_eq!(victim.pa, pa(31));
        assert!(evictor_stats().pinned_skipped >= 1);
        assert!(cache.lookup(pinned).is_some(), "pinned frame is still cached");
        assert_eq!(cache.lookup(free), None);
    }

    /// Test 3b (MEM-10 pin seam): a REAL pinned cached frame — pinned
    /// through `PageAlloc::pin_frame`, the exact call `UserSlice`'s PinGuard
    /// makes — is skipped by the evictor and counted in `pinned_skipped`,
    /// then becomes the victim once unpinned.
    ///
    /// This is the honest replacement for the mem-pressure gate's old
    /// `pinned_skipped > 0` assertion: no userland path in the current image
    /// can pin a CACHED page (writable buffers are promoted off the
    /// droppable queue; the only read-only user slice is an uncached
    /// stack/.bss page), so the pin contract is proven here at the
    /// cache/allocator seam instead of asserted on an unreachable live path.
    #[test]
    fn pinned_cached_page_is_skipped_until_unpinned() {
        use crate::mem::PhysRange;
        use crate::palloc::PageAlloc;

        let _stats = crate::palloc::stats_test_guard();
        reset_evictor_stats();
        let alloc = PageAlloc::new();
        alloc
            .init_ranges(PhysRange::with_end(0, 16 * crate::palloc::FRAME_SIZE as u64), core::iter::empty(), None)
            .unwrap();
        let pa = alloc.alloc_clean(|_| {}, |_| 0).unwrap();
        let pfn = crate::palloc::phys_to_pfn(pa).unwrap();
        alloc.pin_frame(pfn).unwrap();

        let cache = cache();
        let key = PageKey::new(9, 9);
        cache.insert_text(key, pa).unwrap();
        let pinned = |frame: PhysAddr| {
            crate::palloc::phys_to_pfn(frame).is_ok_and(|pfn| alloc.is_pinned(pfn))
        };
        assert_eq!(take_victim(&cache, pinned), None, "the only candidate is pinned");
        assert!(evictor_stats().pinned_skipped >= 1, "the skip is counted");
        assert!(cache.lookup(key).is_some(), "a pinned page stays cached");

        alloc.unpin_frame(pfn).unwrap();
        let victim = take_victim(&cache, pinned).expect("unpinned page is evictable");
        assert_eq!(victim.pa, pa);
        assert_eq!(victim.kind, PageKind::SharedText);
        assert_eq!(cache.lookup(key), None, "the victim left the hash");
    }

    /// Test 3c (MEM-16 victim order): an unmapped cached page (its rmap was
    /// dropped by exec/exit) is chosen before a mapped one, so reclamation
    /// drains cold pages instead of forcing a live proc to re-fault a hot
    /// page straight back in.
    #[test]
    fn unmapped_pages_are_evicted_before_mapped_ones() {
        let _stats = crate::palloc::stats_test_guard();
        reset_evictor_stats();
        let cache = cache();
        let mapped = PageKey::new(4, 1);
        let cold = PageKey::new(4, 2);
        cache.insert_text(mapped, pa(50)).unwrap();
        cache.insert_text(cold, pa(51)).unwrap();
        cache.add_rmap(mapped, RmapEntry { proc_slot: 7, page_va: 0x1000 });

        let victim = take_victim(&cache, |_| false).expect("victim");
        assert_eq!(victim.key, cold, "the unmapped page goes first");
        assert!(victim.rmaps.is_empty());
        assert!(cache.lookup(mapped).is_some(), "the mapped page stays cached");

        let victim = take_victim(&cache, |_| false).expect("mapped fallback");
        assert_eq!(victim.key, mapped, "with only mapped pages left, the oldest is taken");
        assert_eq!(victim.rmaps, vec![RmapEntry { proc_slot: 7, page_va: 0x1000 }]);
    }

    /// Test 4 (MEM-16): process exit drops its mappings but keeps the frames
    /// cached for every other process.
    #[test]
    fn remove_proc_rmaps_keeps_shared_text_cached() {
        let cache = cache();
        let key = PageKey::new(3, 0);
        cache.insert_text(key, pa(40)).unwrap();
        cache.add_rmap(key, RmapEntry { proc_slot: 0, page_va: 0x1000 });
        cache.add_rmap(key, RmapEntry { proc_slot: 1, page_va: 0x2000 });

        assert_eq!(cache.remove_proc_rmaps(0), 1);
        assert!(cache.lookup(key).is_some(), "shared text frame stays cached");
        let victim = take_victim(&cache, |_| false).expect("victim");
        assert_eq!(victim.rmaps, vec![RmapEntry { proc_slot: 1, page_va: 0x2000 }]);
        assert_eq!(cache.remove_proc_rmaps(42), 0);
    }

    /// Test 5 (MEM-16 adjacency/encoding): adjacent page indices and image
    /// ids pack to distinct keys; a cold lookup is `None`.
    #[test]
    fn adjacent_keys_are_distinct_and_cold_lookup_is_none() {
        let keys = [PageKey::new(1, 1), PageKey::new(1, 2), PageKey::new(2, 1)];
        for (i, a) in keys.iter().enumerate() {
            for b in &keys[i + 1..] {
                assert_ne!(a.packed(), b.packed(), "{a:?} and {b:?} alias");
            }
        }
        assert_eq!(PageKey::new(0xDEAD_BEEF, 0xCAFE_F00D).packed(), 0xDEAD_BEEF_CAFE_F00D);
        assert_eq!(PageKey::from_packed(0xDEAD_BEEF_CAFE_F00D), PageKey::new(0xDEAD_BEEF, 0xCAFE_F00D));

        let cache = cache();
        assert_eq!(cache.lookup(PageKey::new(9, 9)), None);
        assert_eq!(take_victim(&cache, |_| false), None, "empty queue");
        assert_eq!(cache.insert_text(PageKey::new(1, 1), PhysAddr::new(1)), Err(PageCacheError::BadValue));
    }

    /// Task 3 (MEM-16 concurrency): concurrent insert/lookup/rmap beside
    /// victim selection; every evicted key is gone from the hash, no stale
    /// lookup survives eviction, and the rank order (PAGE_CACHE 20) holds.
    #[test]
    fn concurrent_lookup_insert_rmap_and_eviction() {
        use std::sync::Arc;

        let _stats = crate::palloc::stats_test_guard();
        reset_evictor_stats();
        let cache = Arc::new(cache());

        std::thread::scope(|scope| {
            let writer_cache = Arc::clone(&cache);
            let writer = scope.spawn(move || {
                for i in 0..512u32 {
                    let key = PageKey::new(5, i);
                    writer_cache.insert_text(key, pa(100 + i as u64)).unwrap();
                    writer_cache.add_rmap(key, RmapEntry { proc_slot: (i % 4) as u16, page_va: i as usize * 4096 });
                    if i % 32 == 0 {
                        writer_cache.remove_proc_rmaps((i / 32 % 4) as u16);
                    }
                    let hit = writer_cache.lookup(key);
                    if let Some(hit) = hit {
                        assert_eq!(hit.pa, pa(100 + i as u64));
                        assert_eq!(hit.key, key);
                    }
                }
            });

            let evict_cache = Arc::clone(&cache);
            let evictor = scope.spawn(move || {
                let mut victims = 0;
                for _ in 0..2_000 {
                    if let Some(candidate) = take_victim(&evict_cache, |_| false) {
                        victims += 1;
                        assert!(
                            evict_cache.lookup(candidate.key).is_none(),
                            "the victim key must leave the hash before the arch unmaps"
                        );
                        assert_eq!(candidate.pa.addr() % crate::palloc::FRAME_SIZE as u64, 0);
                    }
                }
                victims
            });

            writer.join().expect("writer thread");
            let victims = evictor.join().expect("evictor thread");
            // Every remaining droppable entry is still uniquely cached.
            let mut drained = 0;
            while let Some(candidate) = take_victim(&cache, |_| false) {
                drained += 1;
                assert!(cache.lookup(candidate.key).is_none());
            }
            assert!(victims + drained > 0, "the cache produced eviction candidates");
        });
    }

    /// A fault claims a cached frame through ONE critical section: the
    /// entry is there the moment `claim` returns, and a cold key records
    /// nothing.
    #[test]
    fn claim_records_the_mapping_with_the_lookup() {
        let cache = cache();
        let key = PageKey::new(11, 1);
        let entry = RmapEntry { proc_slot: 4, page_va: 0x5000 };
        assert_eq!(cache.claim(key, entry), None, "cold");
        assert!(cache.rmap_of(key).is_empty(), "a cold claim records nothing");

        cache.insert_text(key, pa(60)).unwrap();
        let page = cache.claim(key, entry).expect("hit");
        assert_eq!(page.pa, pa(60));
        assert_eq!(page.kind, PageKind::SharedText);
        assert_eq!(cache.rmap_of(key), vec![entry]);
        // The entry makes the page a mapped one: the arch evictor is called.
        let mut offered = Vec::new();
        let (victim, va) = cache
            .evict_one(|_| false, |candidate| {
                offered.push(candidate.key);
                EvictOutcome::Dropped(Some(0x5000))
            })
            .expect("victim");
        assert_eq!(offered, vec![victim.key], "the arch evictor was offered exactly this candidate");
        assert_eq!(victim.rmaps, vec![entry]);
        assert_eq!(va, Some(0x5000), "the arch's address comes back with the frame");
        assert!(cache.rmap_of(key).is_empty(), "a reclaimed frame's entries go with it");
    }

    /// The miss path in one critical section: the first frame to arrive is
    /// the cached one, a caller that arrives after it joins THAT frame, and
    /// each keeps its own entry.  Until 2026-11-28 the joiner on aarch64
    /// recorded no entry at all.
    #[test]
    fn insert_or_claim_joins_the_frame_another_cpu_inserted() {
        let cache = cache();
        let key = PageKey::new(11, 2);
        let mine = RmapEntry { proc_slot: 1, page_va: 0x1000 };
        let other = RmapEntry { proc_slot: 2, page_va: 0x2000 };

        let first = cache
            .insert_or_claim(key, pa(70), PageKind::UntouchedData, mine)
            .expect("the table has room")
            .expect("our frame becomes the cached one");
        assert_eq!((first.pa, first.kind), (pa(70), PageKind::UntouchedData));

        let second = cache
            .insert_or_claim(key, pa(71), PageKind::UntouchedData, other)
            .expect("the table has room")
            .expect("a re-check that finds the key joins it");
        assert_eq!(second.pa, pa(70), "the later frame is not the cached one");
        assert_eq!(cache.rmap_of(key), vec![mine, other]);

        let victim = take_victim(&cache, |_| false).expect("victim");
        assert_eq!(victim.pa, pa(70));
        assert_eq!(victim.rmaps, vec![mine, other]);
        assert_eq!(cache.lookup(key), None, "reclaimed");
    }

    /// A page the cache cannot take is not claimed: the caller maps it as
    /// a private page, and no entry is left behind for it.
    #[test]
    fn a_page_the_cache_refuses_is_not_claimed() {
        // One home block: 16 slots and two banks of 255 nodes.
        let cache = PageCache::new(1).expect("one home block");
        for i in 0..526u32 {
            cache.insert_text(PageKey::new(1, i), pa(1_000 + u64::from(i))).unwrap();
        }
        let key = PageKey::new(1, 526);
        let entry = RmapEntry { proc_slot: 3, page_va: 0x3000 };
        assert_eq!(
            cache.insert_or_claim(key, pa(2_000), PageKind::SharedText, entry),
            Err(PageCacheError::Full)
        );
        assert_eq!(cache.claim(key, entry), None, "and it never got in");
        assert!(cache.rmap_of(key).is_empty(), "a refused page records no entry");
    }

    /// A mapping that is not installed after all drops its entry again;
    /// the frame is then an unmapped one and is reclaimed without the arch
    /// evictor.
    #[test]
    fn an_uninstalled_mapping_drops_its_entry() {
        let cache = cache();
        let key = PageKey::new(11, 3);
        let entry = RmapEntry { proc_slot: 5, page_va: 0x7000 };
        cache.insert_text(key, pa(80)).unwrap();
        cache.claim(key, entry).expect("hit");

        assert!(cache.remove_rmap(key, entry), "the entry goes");
        assert!(!cache.remove_rmap(key, entry), "once");
        assert!(cache.rmap_of(key).is_empty());

        let mut called = false;
        let (victim, va) = cache
            .evict_one(|_| false, |_| {
                called = true;
                EvictOutcome::Skipped
            })
            .expect("the frame is reclaimed as unmapped");
        assert!(!called, "an unmapped frame never reaches the arch evictor");
        assert_eq!((victim.pa, victim.rmaps.is_empty(), va), (pa(80), true, None));
        assert_eq!(cache.lookup(key), None);
    }

    /// `add_rmap` is for a mapping that is installed before its frame is
    /// cached (aarch64's eager data pages, rfork's fresh copies): the entry
    /// must be first, so the frame is never droppable without it.
    #[test]
    fn add_rmap_records_an_installed_mapping_once() {
        let cache = cache();
        let key = PageKey::new(11, 4);
        let entry = RmapEntry { proc_slot: 6, page_va: 0x9000 };
        cache.add_rmap(key, entry);
        cache.add_rmap(key, entry);
        assert_eq!(cache.rmap_of(key), vec![entry], "the same entry is one entry");
        cache.insert_text(key, pa(90)).unwrap();
        assert_eq!(take_victim(&cache, |_| false).expect("victim").rmaps, vec![entry]);
    }

    /// A frame the arch evictor keeps stays cached exactly as it was — in
    /// the hash, in the queue, with its entries — and a kept page does not
    /// stop the pages behind it (MEM-15/D-14: a mapping still being
    /// installed, or a process between taking its records and dropping its
    /// entries).
    #[test]
    fn a_frame_the_arch_keeps_stays_cached() {
        let cache = cache();
        let a = PageKey::new(12, 1);
        let b = PageKey::new(12, 2);
        let cold = PageKey::new(12, 3);
        cache.insert_text(a, pa(1)).unwrap();
        cache.add_rmap(a, RmapEntry { proc_slot: 1, page_va: 0x1000 });
        cache.insert_text(b, pa(2)).unwrap();
        cache.add_rmap(b, RmapEntry { proc_slot: 2, page_va: 0x2000 });
        cache.insert_text(cold, pa(3)).unwrap();

        // The unmapped page goes first although it is the youngest, and
        // the arch evictor is not consulted for it.
        let (victim, _) = cache.evict_one(|_| false, |_| panic!("an unmapped page needs no arch work")).expect("victim");
        assert_eq!(victim.key, cold);
        assert_eq!(cache.droppable_len(), 2);

        // Everything kept: nothing changes.
        assert_eq!(cache.evict_one(|_| false, |_| EvictOutcome::Skipped), None);
        assert_eq!(cache.droppable_len(), 2);
        assert!((cache.lookup(a).is_some()) && cache.lookup(b).is_some(), "both stay cached");
        assert_eq!(cache.rmap_of(a).len(), 1);
        assert_eq!(cache.rmap_of(b).len(), 1);

        // The oldest mapped page is offered first; kept, the next one is
        // offered in the same call and taken.
        let mut offered = Vec::new();
        let (victim, _) = cache
            .evict_one(|_| false, |candidate| {
                offered.push(candidate.key);
                if candidate.key == a {
                    EvictOutcome::Skipped
                } else {
                    EvictOutcome::Dropped(None)
                }
            })
            .expect("the second page is taken");
        assert_eq!(offered, vec![a, b]);
        assert_eq!(victim.key, b);
        assert!(cache.lookup(a).is_some(), "the kept page stays cached");
        assert_eq!(cache.rmap_of(a).len(), 1, "with its entry");
        assert_eq!(cache.droppable_len(), 1);
        assert_eq!(cache.lookup(b), None, "the taken one is gone");
    }

    /// A frame a concurrent write dirtied under the evictor stays mapped,
    /// leaves the queue and the cache with its entries.
    #[test]
    fn a_dirtied_frame_leaves_the_cache_and_the_queue() {
        let cache = cache();
        let key = PageKey::new(12, 4);
        let entry = RmapEntry { proc_slot: 1, page_va: 0x1000 };
        cache.register_untouched_data(key, pa(4)).unwrap();
        cache.add_rmap(key, entry);
        assert_eq!(cache.evict_one(|_| false, |_| EvictOutcome::DirtyRestored), None);
        assert_eq!(cache.droppable_len(), 0, "never droppable again");
        assert_eq!(cache.lookup(key), None, "and not cached: the page is its owner's");
        assert!(cache.rmap_of(key).is_empty(), "with no entry left behind");
        assert_eq!(take_victim(&cache, |_| false), None);
        assert!(!cache.mark_data_dirty(pa(4)), "a page already gone");
    }

    /// The evictor acts only when every entry names an installed mapping:
    /// one that does not is a mapping being installed or a process on its
    /// way out, never an absence.
    #[test]
    fn entries_are_live_only_when_every_one_is() {
        let entries = [RmapEntry { proc_slot: 1, page_va: 0x1000 }, RmapEntry { proc_slot: 2, page_va: 0x2000 }];
        assert!(rmap_entries_live(&entries, |_| true));
        assert!(rmap_entries_live(&[], |_| false), "no entry is no claim");
        assert!(!rmap_entries_live(&entries, |entry| entry.proc_slot == 1));
        assert!(!rmap_entries_live(&entries, |_| false));
    }
}
