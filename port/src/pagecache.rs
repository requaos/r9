//! pagecache — the Flattened-TPHT `palloc.hash` image page cache and its
//! shared-text reverse map (MEM-16, D-14, D-15, D-17, D-18, D-29).
//!
//! The cache maps `(image_id, page_idx)` to one physical frame that every
//! process running the image can map.  Keys are the exact 64-bit packing
//! `((image_id as u64) << 32) | (page_idx as u64)`; the record is two
//! words with the key first, then the frame with its kind and generation
//! above it, and the full key in the record is what a fingerprint match is
//! verified against (no collision aliasing).
//!
//! Only *re-readable* pages are cacheable and droppable (D-14, D-15):
//!
//! - `SharedText` — user text and the image's other read-only pages
//!   (plan 09-18), mapped read-only,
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
//! Every operation runs under `Lock` at `LockRank::PageCache` (Rank 20),
//! lookups included, strictly below `PROC_TABLE` (50) and `PAGE_ALLOC`
//! (70).
//!
//! **A victim is chosen by the clock (plan 17-01, MEM-19; until 2026-12-01
//! a FIFO queue the evictor walked).**  A lookup touches its entry; the
//! table's home blocks carry sixteen 4-bit counters each
//! (`ds::tpht::flattened`), and a sweep of a block names its coldest
//! entries and ages the rest.  [`PageCache::reclaim`] sweeps from a hand:
//! first the pages nobody maps, from blocks that are not young — a block
//! whose coldest entry was touched within its last eight sweeps is left
//! alone and not aged; then the mapped pages of those blocks, through the
//! arch evictor; then anything.  A page nobody maps costs no arch work and
//! no flush.  The clock's second chance is what the queue lacked: under
//! sustained pressure the FIFO picked one hot page every round (the
//! measured `text page-in va=0x18000` thrash: >370k refaults of one page).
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
//!   index in the arch process table, which no second process occupies
//!   while an entry of the first remains: exit removes a process's entries
//!   ([`PageCache::remove_proc_rmaps`]) before the arch's exit sweep gives
//!   its slot back, and the sweep asks ([`PageCache::rmap_count_for`]).
//!
//! Unmapped frames (no entry left) cost nothing to reclaim: `evict_one`
//! hands them back without calling the arch evictor.
//!
//! **The table grows, and lives in frames.**  It is a [`GrowingTpht`] over
//! [`FrameStore`] (the structure and the frames of the per-process mapping
//! log): 64 home blocks to start, home-only at every size (plan 17-01: a
//! cache's every entry sits in a home slot with a clock — a spilled entry
//! has none), doubling where random placement fills its first block.
//! Until 2026-11-28 it was a fixed 1,024 home blocks on the kernel heap —
//! about 19,000 pages however much RAM the machine had (SCALE-AUDIT M10),
//! and nothing that grows with the machine may come from that heap
//! (SCALE-01).  Now the cache is as large as what it caches: boot takes
//! nothing for it, and the first table is built by the first insert.
//!
//! **The cap (plan 17-01).**  [`PageCache::set_max_blocks`], called once
//! at boot when the machine's frames are counted, bounds the table at a
//! power-of-two block count — one block per twelve managed frames is the
//! rule, the home slots at the load where the table doubles holding every
//! frame the machine has.  Below the cap a full block grows the table as
//! before.  At the cap it cannot double: an insert that finds its block
//! full sweeps it and takes the coldest entry nobody maps and no path
//! pins, and the frame goes back to `PageAlloc` through the
//! [`ReclaimHooks`] the architecture registers with [`set_reclaim_hooks`]; with no such entry in the
//! block the page is not cached ([`PageCacheError::Full`], as it was when
//! no frame could be had for a table), and the reclaim above makes room.
//!
//! *Growing under the lock.*  Every operation holds `PAGE_CACHE`, so the
//! table has no lock-free reader and needs no reader ticket.  What a step
//! may not do is take a frame under that lock: the frame allocator's
//! reclaim runs the evictor, which takes it.  So an insert that needs room
//! lets go of the lock, builds the next table outside it, takes the lock
//! again to swap it in, and is tried once more; one old block moves every
//! four inserts, inside the lock; a replaced table's frames go back after
//! it.  In the time that build takes the table may be replaced whole by
//! another CPU, so the next table goes in only while it is still the
//! double of the one it finds, and is built again from that one otherwise
//! (until 2026-11-29 it went in whatever it found).  `PageCacheError::Full`
//! now means only that no frame could be had for the table a page needs:
//! the cache then stays as it is.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use ds::tpht::TphtError;
use ds::tpht::flattened::Sweep;
use ds::tpht::growing::{Growth, GrowingTpht, Insert, Retired, Table};

use crate::framestore::{FrameStore, Frames};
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
    /// User text and the image's other read-only pages; droppable and
    /// re-readable.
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
/// pid: pids wrap, and a table index is one process at a time — the arch
/// gives a slot back only once its process's entries are gone (exit's
/// [`PageCache::remove_proc_rmaps`]) — and the evictor resolves an entry
/// by indexing the table.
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
    /// No frame could be had for the table the page needs: the cache stays
    /// as it is, and the page is not cached.
    Full,
    /// The physical address is not page-aligned or does not fit the packed
    /// value word.
    BadValue,
    /// The table cannot double again.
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

// Test seam, per thread: armed, the next table an insert builds on that
// thread is preceded, between its building and its installing, by another
// CPU's whole replacement (`PageCache::another_cpu_replaces_in_the_gap`).
// One-shot.  (A plain comment: rustdoc does not document a macro
// invocation.)
#[cfg(test)]
thread_local! {
    static ANOTHER_CPU_REPLACES_IN_THE_GAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Words in a record: the key, then the frame with its kind and generation.
const WORDS: usize = 2;

type CacheTable<F> = GrowingTpht<WORDS, FrameStore<F>>;

/// What an insert under the lock came back with.
enum Placed {
    In,
    Room { block: usize, in_new: bool },
    /// The table is at its cap and the entry's home block, `block`, is
    /// full: [`PageCache::evict_for_room`] sweeps it (plan 17-01).
    Full { block: usize },
}

/// The mutable cache state, always taken under `PAGE_CACHE` (Rank 20).
struct CacheState<F: Frames> {
    /// The table, on frames; it starts small and doubles as it fills.
    table: CacheTable<F>,
    /// `key -> [(proc_slot, page_va)]` for shared frames.
    rmap: BTreeMap<u64, Vec<RmapEntry>>,
    /// `pa -> key` of the untouched-data pages: the one kind a write takes
    /// out of the cache by its frame ([`PageCache::mark_data_dirty`]), which
    /// the queue used to find by a walk.
    untouched: BTreeMap<u64, PageKey>,
    /// Next packed metadata generation (wraps inside `GENERATION_BITS`).
    generation: u64,
    /// The hand: the next home block a reclaim sweeps.
    hand: usize,
    /// The round a reclaim is in, and how many blocks it has visited in it.
    round: Round,
    visited: usize,
    /// Whether a page nobody maps may exist: true from an insert or a
    /// mapping's removal, false once a whole round found none — the
    /// unmapped round is skipped until something is unmapped again.
    unmapped_hint: bool,
    /// Whether the cap was set: once, before the first insert.
    cap_set: bool,
}

/// A reclaim's rounds (plan 17-01): the pages nobody maps from blocks that
/// are not young, then the mapped pages of those blocks, then anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Round {
    Unmapped,
    Mapped,
    Any,
}

impl Round {
    /// The floor this round sweeps with: a block whose coldest entry is at
    /// or above it is young, and is left alone and not aged.
    fn floor(self) -> Option<u8> {
        match self {
            Round::Any => None,
            _ => Some(YOUNG_BELOW),
        }
    }

    /// Whether this round offers a mapped page to the arch evictor.
    fn takes_mapped(self) -> bool {
        !matches!(self, Round::Unmapped)
    }
}

/// The floor of the young rounds: a block whose coldest entry was touched
/// within its last seven sweeps (an entry touched goes to 15 and is aged
/// once a sweep) is skipped.  A constant to tune; `#c/swap` keeps the
/// counters that tune it.
const YOUNG_BELOW: u8 = 8;

/// The `palloc.hash` image page cache, its table in frames from `F`.
pub struct PageCache<F: Frames> {
    state: Lock<CacheState<F>>,
}

impl<F: Frames> PageCache<F> {
    /// An empty cache.  Its table is frames and is built by the first
    /// insert, so a cache can be a static and boot takes nothing for it.
    pub const fn new() -> Self {
        Self {
            state: Lock::new_ranked(
                "palloc_hash",
                LockRank::PageCache,
                CacheState {
                    table: GrowingTpht::new(Growth::CACHE),
                    rmap: BTreeMap::new(),
                    untouched: BTreeMap::new(),
                    generation: 0,
                    hand: 0,
                    round: Round::Unmapped,
                    visited: 0,
                    unmapped_hint: true,
                    cap_set: false,
                },
            ),
        }
    }

    /// Run `f` under `PAGE_CACHE`.  Whatever `f` puts in `freed` — a table
    /// the structure no longer reaches — is dropped once the lock is gone:
    /// its frames go back outside `PAGE_CACHE`, by the hundred.
    fn under<T>(&self, f: impl FnOnce(&mut CacheState<F>, &mut Vec<Retired<WORDS, FrameStore<F>>>) -> T) -> T {
        let mut freed = Vec::new();
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let value = f(&mut state, &mut freed);
        drop(state);
        drop(freed);
        value
    }

    /// Look up a cached image page, touching its clock (plan 17-01): the
    /// hit a sweep counts.  A cold or evicted page is `None`.
    pub fn lookup(&self, key: PageKey) -> Option<CachedPage> {
        self.under(|state, _| {
            let Some(value) = state.table.lookup_touched(key.packed()) else {
                record_cache_miss();
                return None;
            };
            record_cache_hit();
            decode(value[1]).map(|(pa, kind)| CachedPage { key, pa, kind })
        })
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
        self.under(|state, _| {
            let packed = key.packed();
            let Some(value) = state.table.lookup_touched(packed) else {
                record_cache_miss();
                return None;
            };
            let Some((pa, kind)) = decode(value[1]) else {
                record_cache_miss();
                return None;
            };
            push_rmap(state, packed, entry);
            record_cache_hit();
            Some(CachedPage { key, pa, kind })
        })
    }

    /// The miss path's step, in ONE critical section: re-check the cache
    /// and either join the frame another CPU inserted meanwhile, or make
    /// `pa` the cached frame — and record the mapping either way.
    ///
    /// `Ok(Some(page))` names the frame to map, which is `pa` or the other
    /// CPU's frame (the caller frees its own then).  `Err` means the page
    /// is not cached at all (no frame could be had for its table, the
    /// value is bad): nothing was recorded and the caller maps `pa` as a
    /// private page.  The entry-before-eviction rule of [`Self::claim`]
    /// holds here too.  An insert that needs room lets go of the lock to
    /// get it (see the module documentation) and begins the whole step
    /// again: the re-check is what keeps it one step.
    pub fn insert_or_claim(
        &self,
        key: PageKey,
        pa: PhysAddr,
        kind: PageKind,
        entry: RmapEntry,
    ) -> Result<Option<CachedPage>, PageCacheError> {
        enum Tried {
            Done(Result<Option<CachedPage>, PageCacheError>),
            Room { block: usize, in_new: bool },
            Full { block: usize },
            First,
        }
        loop {
            let tried = self.under(|state, freed| {
                if state.table.needs_table() {
                    return Tried::First;
                }
                let packed = key.packed();
                if let Some(value) = state.table.lookup_touched(packed) {
                    let Some((found_pa, found_kind)) = decode(value[1]) else {
                        return Tried::Done(Err(PageCacheError::BadValue));
                    };
                    push_rmap(state, packed, entry);
                    record_cache_hit();
                    return Tried::Done(Ok(Some(CachedPage { key, pa: found_pa, kind: found_kind })));
                }
                // The re-check this replaces was a lookup of its own: its
                // miss stays counted, as the join above counts its hit.
                record_cache_miss();
                match insert_entry_locked(state, key, pa, kind) {
                    Err(error) => Tried::Done(Err(error)),
                    Ok(Placed::In) => {
                        push_rmap(state, packed, entry);
                        entered(state, key, pa, kind, freed);
                        Tried::Done(Ok(Some(CachedPage { key, pa, kind })))
                    }
                    Ok(Placed::Room { block, in_new }) => Tried::Room { block, in_new },
                    Ok(Placed::Full { block }) => Tried::Full { block },
                }
            });
            match tried {
                Tried::Done(result) => return result,
                Tried::Room { block, in_new } => self.make_room(block, in_new)?,
                Tried::Full { block } => self.evict_for_room(block)?,
                Tried::First => self.ensure_table()?,
            }
        }
    }

    /// Cache a shared text frame (mapped read-only by every process).
    pub fn insert_text(&self, key: PageKey, pa: PhysAddr) -> Result<(), PageCacheError> {
        self.insert_entry(key, pa, PageKind::SharedText)
    }

    /// Cache an initialised-data frame no process has written yet.
    pub fn register_untouched_data(&self, key: PageKey, pa: PhysAddr) -> Result<(), PageCacheError> {
        self.insert_entry(key, pa, PageKind::UntouchedData)
    }

    /// Put the page in the cache, making room outside the lock as often as
    /// it takes.
    fn insert_entry(&self, key: PageKey, pa: PhysAddr, kind: PageKind) -> Result<(), PageCacheError> {
        enum Tried {
            Done(Result<(), PageCacheError>),
            Room { block: usize, in_new: bool },
            Full { block: usize },
            First,
        }
        loop {
            let tried = self.under(|state, freed| {
                if state.table.needs_table() {
                    return Tried::First;
                }
                match insert_entry_locked(state, key, pa, kind) {
                    Err(error) => Tried::Done(Err(error)),
                    Ok(Placed::In) => {
                        entered(state, key, pa, kind, freed);
                        Tried::Done(Ok(()))
                    }
                    Ok(Placed::Room { block, in_new }) => Tried::Room { block, in_new },
                    Ok(Placed::Full { block }) => Tried::Full { block },
                }
            });
            match tried {
                Tried::Done(result) => return result,
                Tried::Room { block, in_new } => self.make_room(block, in_new)?,
                Tried::Full { block } => self.evict_for_room(block)?,
                Tried::First => self.ensure_table()?,
            }
        }
    }

    /// Build the first table, outside the lock, and install it inside: no
    /// frame may be taken under `PAGE_CACHE`.  Only reached once the
    /// insert's own critical section found no table, so it costs a second
    /// lock round trip once in the cache's life; one built for a table
    /// that another CPU installed meanwhile comes back unused, and is
    /// freed after the lock.
    fn ensure_table(&self) -> Result<(), PageCacheError> {
        let first = Table::<WORDS, FrameStore<F>>::first(Growth::CACHE)?;
        self.under(|state, freed| freed.extend(state.table.install_first(first)));
        Ok(())
    }

    /// Make room for an insert whose home block is `block` (numbered in
    /// the old table's blocks, or in the new one's when `in_new`): finish a
    /// replacement the entry is headed into, move the old blocks up to its
    /// own, or — no replacement on — build the next table outside the lock
    /// and swap it in inside.
    ///
    /// Two critical sections with a build between them, and in that time
    /// the structure is anyone's.  A replacement another CPU began makes
    /// the table unneeded, and its blocks are the ones to move.  A
    /// replacement another CPU finished makes the table wrong: no longer
    /// the double of the one it finds.  Until 2026-11-29 it was installed
    /// all the same, as the "double" of a table its own size, and the
    /// blocks then moved into it had nowhere to go (`a doubled table has
    /// room for the block it takes over`, the panic four inserting threads
    /// met once in some forty runs).  So it is installed only if the table
    /// it was doubled from is still the one there, and built again from
    /// the one that is.
    fn make_room(&self, block: usize, in_new: bool) -> Result<(), PageCacheError> {
        /// What the second critical section found.
        enum Found {
            /// Our table is in: the replacement is ours.
            Installed,
            /// Another's replacement is on: it takes this block too.
            Replacing,
            /// The table was replaced whole since ours was doubled from it.
            MovedOn,
        }
        if in_new {
            self.under(|state, freed| freed.extend(state.table.finish()));
        }
        loop {
            let (replacing, blocks) = self.under(|state, _| (state.table.replacing(), state.table.blocks()));
            if replacing {
                self.under(|state, freed| freed.extend(state.table.move_to(block)));
                return Ok(());
            }
            let mut next = Some(Table::<WORDS, FrameStore<F>>::doubled(blocks, Growth::CACHE)?);
            #[cfg(test)]
            self.another_cpu_replaces_in_the_gap();
            let found = self.under(|state, freed| {
                if state.table.blocks() != blocks {
                    Found::MovedOn
                } else if state.table.replacing() {
                    // Another's replacement of the same table: `block` is
                    // one of its old table's own.
                    freed.extend(state.table.move_to(block));
                    Found::Replacing
                } else {
                    let next = next.take().expect("a table is installed once");
                    let back = state.table.replace_with(next, block);
                    freed.extend(back.unused);
                    freed.extend(back.replaced);
                    Found::Installed
                }
            });
            drop(next);
            match found {
                Found::Installed | Found::Replacing => return Ok(()),
                Found::MovedOn => continue,
            }
        }
    }

    /// Mark a cached data frame as written: the page LEAVES the cache —
    /// its hash entry, its reverse-map entries and its place in the index
    /// (plan 17-01: the `pa -> key` index of untouched data pages, where
    /// the queue's walk found it until 2026-12-01).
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
        self.under(|state, _| {
            let Some(key) = state.untouched.remove(&pa.addr()) else {
                return false;
            };
            let packed = key.packed();
            if state.table.lookup(packed).is_some_and(|value| value[1] & PA_MASK == pa.addr())
                && state.table.remove(packed)
            {
                record_cache_remove();
            }
            state.rmap.remove(&packed);
            record_cache_droppable(state.table.len());
            true
        })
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
        self.under(|state, _| push_rmap(state, key.packed(), entry));
    }

    /// Forget an entry whose mapping was not installed after all (the
    /// arch unwound a failed page-in).  Returns whether it was there.
    pub fn remove_rmap(&self, key: PageKey, entry: RmapEntry) -> bool {
        self.under(|state, _| {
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
                state.unmapped_hint = true;
            }
            true
        })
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
        self.under(|state, _| {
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
            if !empty.is_empty() {
                state.unmapped_hint = true;
            }
            for packed in empty {
                state.rmap.remove(&packed);
            }
            removed
        })
    }

    /// How many mappings `proc_slot` still has in the reverse map.  The
    /// arch's exit sweep asks before it gives a slot back, where the
    /// answer must be zero: exit's `remove_proc_rmaps` has run.  A read
    /// under `PAGE_CACHE` alone — take it before the process table's
    /// lock, never under it (the evictor holds this one on its way to
    /// that one).
    pub fn rmap_count_for(&self, proc_slot: u16) -> usize {
        self.under(|state, _| {
            state.rmap.values().map(|entries| entries.iter().filter(|entry| entry.proc_slot == proc_slot).count()).sum()
        })
    }

    /// Reclaim one droppable frame by the clock (plan 17-01): the next
    /// victim of [`Self::reclaim`], or `None` when a sweep of every block in
    /// every round found nothing it may take.
    ///
    /// The returned candidate is the frame to return to `PageAlloc`; its
    /// `rmaps` are empty when no process mapped it — then the arch evictor
    /// was not called and no TLB flush is needed (`None`).
    pub fn evict_one(
        &self,
        is_pinned: impl Fn(PhysAddr) -> bool,
        mut evict: impl FnMut(&EvictionCandidate) -> EvictOutcome,
    ) -> Option<(EvictionCandidate, Option<usize>)> {
        self.evict_next(&is_pinned, &mut evict)
    }

    /// Reclaim up to `want` droppable frames by the clock (plan 17-01),
    /// each in a critical section of its own, as [`Self::evict_one`] was
    /// called once a frame.  Fewer come back when nothing more may be
    /// taken; the caller's flush is in each (`None`: unmapped, no flush).
    ///
    /// The arch evictor runs under `PAGE_CACHE` (Rank 20) here and may take
    /// `PROC_TABLE` (50) inside — the ascending order.  It must not call
    /// back into the cache.  Pinned frames are skipped and counted in
    /// `palloc::record_pinned_skipped()`.
    pub fn reclaim(
        &self,
        is_pinned: impl Fn(PhysAddr) -> bool,
        mut evict: impl FnMut(&EvictionCandidate) -> EvictOutcome,
        want: usize,
    ) -> Vec<(EvictionCandidate, Option<usize>)> {
        let mut taken = Vec::new();
        while taken.len() < want {
            let Some(victim) = self.evict_next(&is_pinned, &mut evict) else {
                break;
            };
            taken.push(victim);
        }
        taken
    }

    /// The next victim, or `None`.  The hand sweeps the current table's
    /// home blocks in turn; a round ends when the hand has gone round, and
    /// the next begins where the hand stands:
    ///
    /// 1. the pages nobody maps, from blocks that are not young — the
    ///    round the `unmapped_hint` skips once a whole round found none;
    /// 2. the mapped pages of those blocks, through the arch evictor;
    /// 3. anything, young blocks too.
    ///
    /// A sweep of a block names up to three of its coldest entries.  A pin
    /// is checked outside the sweep's section (it takes `PAGE_ALLOC`, Rank
    /// 70, under this lock — ascending); an entry nobody maps is taken
    /// without the arch evictor; a mapped one is offered, and a frame the
    /// arch keeps, or a page a write dirtied under the evictor, leaves the
    /// round as it left the queue: kept in place, or out of the cache.
    fn evict_next(
        &self,
        is_pinned: &impl Fn(PhysAddr) -> bool,
        evict: &mut impl FnMut(&EvictionCandidate) -> EvictOutcome,
    ) -> Option<(EvictionCandidate, Option<usize>)> {
        self.under(|state, _| {
            let blocks = state.table.blocks();
            if blocks == 0 {
                return None;
            }
            loop {
                if state.round == Round::Unmapped && !state.unmapped_hint {
                    state.round = Round::Mapped;
                    state.visited = 0;
                }
                while state.visited < blocks {
                    let block = state.hand;
                    state.hand = (block + 1) % blocks;
                    state.visited += 1;
                    if let Some(victim) =
                        sweep_block(state, block, state.round.floor(), state.round.takes_mapped(), is_pinned, evict)
                    {
                        return Some(victim);
                    }
                }
                // The round is over; the next one starts where the hand is.
                match state.round {
                    Round::Unmapped => {
                        state.unmapped_hint = false;
                        state.round = Round::Mapped;
                    }
                    Round::Mapped => state.round = Round::Any,
                    Round::Any => {
                        state.round = Round::Unmapped;
                        record_cache_droppable(state.table.len());
                        return None;
                    }
                }
                state.visited = 0;
            }
        })
    }

    /// Make room in the full block an insert at the cap landed in (plan
    /// 17-01): sweep it and take the coldest entry nobody maps and no path
    /// pins; its frame goes back to `PageAlloc` once the lock is gone,
    /// through the [`ReclaimHooks`].  `Err(Full)` when the block holds no
    /// such entry or the hooks are not registered: the page is not cached,
    /// as when no frame could be had for a table, and the reclaim makes
    /// room.
    fn evict_for_room(&self, block: usize) -> Result<(), PageCacheError> {
        let freed = self.under(|state, _| {
            let ReclaimHooks { is_pinned, .. } = reclaim_hooks()?;
            let sweep = state.table.sweep_home(block, None);
            for cold in sweep.coldest() {
                let Some((key, pa, kind)) = words_at(state, block, cold.ptr) else {
                    continue;
                };
                if is_pinned(pa) {
                    record_pinned_skipped();
                    continue;
                }
                if state.rmap.get(&key.packed()).is_some_and(|entries| !entries.is_empty()) {
                    continue;
                }
                let candidate = take_unmapped(state, key, pa, kind)?;
                return Some(candidate.pa);
            }
            None
        });
        match freed {
            Some(pa) => {
                if let Some(ReclaimHooks { free_frame, .. }) = reclaim_hooks() {
                    free_frame(pa);
                }
                Ok(())
            }
            None => Err(PageCacheError::Full),
        }
    }

    /// Bound the table at `max_blocks` home blocks (plan 17-01): a power of
    /// two at least the growth's start.  Called once at boot, before the
    /// first insert — a table already built is refused — and never after.
    pub fn set_max_blocks(&self, max_blocks: usize) -> Result<(), PageCacheError> {
        if !max_blocks.is_power_of_two() || max_blocks < Growth::CACHE.start_blocks {
            return Err(PageCacheError::BadBlockCount);
        }
        self.under(|state, _| {
            if state.cap_set || !state.table.needs_table() {
                return Err(PageCacheError::BadBlockCount);
            }
            state.cap_set = true;
            state.table = GrowingTpht::new(Growth { max_blocks: Some(max_blocks), ..Growth::CACHE });
            Ok(())
        })
    }

    /// Whether a replacement is on, and how many old blocks are left to
    /// move (host tests).
    #[cfg(test)]
    pub(crate) fn replacing(&self) -> (bool, usize) {
        self.under(|state, _| (state.table.replacing(), state.table.blocks_to_move()))
    }

    /// Test seam: once, between the building of the next table and its
    /// installing — where nothing is held, and another CPU may change the
    /// structure — do what that CPU may do in the time: begin a replacement
    /// of its own and finish it.
    #[cfg(test)]
    fn another_cpu_replaces_in_the_gap(&self) {
        if !ANOTHER_CPU_REPLACES_IN_THE_GAP.with(|armed| armed.replace(false)) {
            return;
        }
        self.under(|state, freed| {
            if !state.table.replacing() {
                let spare = Table::<WORDS, FrameStore<F>>::doubled(state.table.blocks(), Growth::CACHE)
                    .expect("a table for the test");
                let back = state.table.replace_with(spare, 0);
                freed.extend(back.unused);
                freed.extend(back.replaced);
            }
            freed.extend(state.table.finish());
        });
    }

    /// Frames the table holds, the directory's own included (host tests).
    #[cfg(test)]
    pub(crate) fn frames_held(&self) -> usize {
        self.under(|state, _| {
            let mut held = 0;
            state.table.each_store(&mut |store: &crate::framestore::FrameStore<F>| held += store.held());
            held
        })
    }
    /// The entries in the cache (host tests): what the queue's length was.
    #[cfg(test)]
    pub(crate) fn cached(&self) -> usize {
        self.under(|state, _| state.table.len())
    }

    /// The reverse-map entries of `key`, in order (host tests).
    #[cfg(test)]
    pub(crate) fn rmap_of(&self, key: PageKey) -> Vec<RmapEntry> {
        self.under(|state, _| state.rmap.get(&key.packed()).cloned().unwrap_or_default())
    }

    /// Home blocks of the current table (host tests).
    #[cfg(test)]
    pub(crate) fn blocks(&self) -> usize {
        self.under(|state, _| state.table.blocks())
    }

    /// The home block of `key` in the current table (host tests): keys of
    /// one block are what the clock's pins need.
    #[cfg(test)]
    pub(crate) fn home_block_of(&self, key: PageKey) -> usize {
        let blocks = self.blocks();
        ds::tpht::feistel::split(key.packed(), blocks.trailing_zeros()).0
    }
}

impl<F: Frames> Default for PageCache<F> {
    fn default() -> Self {
        PageCache::new()
    }
}

/// What the cache needs of the architecture to reclaim on its own, with no
/// caller to hand a victim to (plan 17-01): whether a frame is pinned, and
/// a frame's return to `PageAlloc`.  Registered once at boot by
/// [`crate::palloc::set_reclaim_hooks`]; the reclaim a caller drives
/// ([`PageCache::reclaim`]) takes its pin test from that caller, as ever.
#[derive(Clone, Copy)]
pub struct ReclaimHooks {
    /// Whether `pa` is pinned (MEM-10): a pinned frame is never a victim.
    pub is_pinned: fn(PhysAddr) -> bool,
    /// Give `pa` back to `PageAlloc`.
    pub free_frame: fn(PhysAddr),
}

/// The table's cap for a machine of `managed_frames` frames (plan 17-01):
/// one home block per twelve frames, rounded down to a power of two and
/// never below the growth's start — the home slots at the load where the
/// table doubles holding every frame the machine has.
pub fn cache_cap_for(managed_frames: usize) -> usize {
    (1usize << (managed_frames / 12).max(1).ilog2()).max(Growth::CACHE.start_blocks)
}

static RECLAIM_HOOKS: Lock<Option<ReclaimHooks>> = Lock::new("palloc_hooks", None);

/// Register the hooks the cache reclaims on its own with (plan 17-01).
/// Called once during boot, before the first insert at a cap.
pub fn set_reclaim_hooks(hooks: ReclaimHooks) {
    let node = LockNode::new();
    *RECLAIM_HOOKS.lock(&node) = Some(hooks);
}

fn reclaim_hooks() -> Option<ReclaimHooks> {
    let node = LockNode::new();
    *RECLAIM_HOOKS.lock(&node)
}

/// Decode `(pa, kind)` from a record's second word.
fn decode(word: u64) -> Option<(PhysAddr, PageKind)> {
    let meta = word >> PA_BITS;
    // The kind is the entry's low bit (`insert_entry_locked`); the
    // generation sits above it.  Until 2026-12-03 this read `meta >> 1`,
    // the generation's own low bit: every odd insert read back as the
    // other kind.
    let kind = PageKind::from_bit(meta);
    Some((PhysAddr::new(word & PA_MASK), kind))
}

/// Add an entry under the lock, once (the same entry twice is once).
fn push_rmap<F: Frames>(state: &mut CacheState<F>, packed: u64, entry: RmapEntry) {
    let entries = state.rmap.entry(packed).or_default();
    if !entries.contains(&entry) {
        entries.push(entry);
    }
}

/// [`PageCache::insert_entry`] with the lock held: the table's part alone.
/// Room being needed is not an error: the caller gets it outside the lock.
fn insert_entry_locked<F: Frames>(
    state: &mut CacheState<F>,
    key: PageKey,
    pa: PhysAddr,
    kind: PageKind,
) -> Result<Placed, PageCacheError> {
    if pa.addr() & (crate::palloc::FRAME_SIZE as u64 - 1) != 0 || pa.addr() > PA_MASK {
        return Err(PageCacheError::BadValue);
    }
    let packed = key.packed();
    let generation = state.generation & ((1 << GENERATION_BITS) - 1);
    state.generation = (generation + 1) & ((1 << GENERATION_BITS) - 1);
    let meta = (generation << 1) | kind.bit();
    let value = [packed, pa.addr() | (meta << PA_BITS)];
    match state.table.insert(packed, value) {
        Ok(Insert::Done) => Ok(Placed::In),
        Ok(Insert::Replace { block, in_new }) => Ok(Placed::Room { block, in_new }),
        Ok(Insert::Evict { block }) => Ok(Placed::Full { block }),
        Err(error) => {
            record_cache_insert_failure();
            Err(PageCacheError::from(error))
        }
    }
}

/// The page is in the table: an untouched-data page joins the index a
/// write takes it out by, the page may be nobody's, and one old block moves
/// when one is due.  A table the move empties goes to `freed`, to be
/// dropped after the lock.
fn entered<F: Frames>(
    state: &mut CacheState<F>,
    key: PageKey,
    pa: PhysAddr,
    kind: PageKind,
    freed: &mut Vec<Retired<WORDS, FrameStore<F>>>,
) {
    if kind == PageKind::UntouchedData {
        state.untouched.insert(pa.addr(), key);
    }
    state.unmapped_hint = true;
    record_cache_insert();
    record_cache_droppable(state.table.len());
    freed.extend(state.table.step());
}

fn record_evict(kind: PageKind) {
    match kind {
        PageKind::SharedText => record_evict_text(),
        PageKind::UntouchedData => record_evict_data(),
    }
}

/// The entry a sweep named, read by its slot id: `None` for a slot that is
/// empty or a record that does not decode.
fn words_at<F: Frames>(
    state: &CacheState<F>,
    block: usize,
    ptr: ds::tpht::TinyPtr,
) -> Option<(PageKey, PhysAddr, PageKind)> {
    let words = state.table.read_slot(((block << 4) | usize::from(ptr.get() - 1)) as u32)?;
    let (pa, kind) = decode(words[1])?;
    Some((PageKey::from_packed(words[0]), pa, kind))
}

/// Whether a process maps the page (an entry still being installed counts
/// as a mapping, and is never treated as an absence).
fn is_mapped<F: Frames>(state: &CacheState<F>, packed: u64) -> bool {
    state.rmap.get(&packed).is_some_and(|entries| !entries.is_empty())
}

/// Take an unmapped page out of the cache and build the candidate.
fn take_unmapped<F: Frames>(
    state: &mut CacheState<F>,
    key: PageKey,
    pa: PhysAddr,
    kind: PageKind,
) -> Option<EvictionCandidate> {
    let packed = key.packed();
    if !state.table.remove(packed) {
        return None;
    }
    state.untouched.remove(&pa.addr());
    record_cache_remove();
    record_evict(kind);
    record_cache_droppable(state.table.len());
    // An unmapped page has no entries left; take any stale ones with it.
    let rmaps = state.rmap.remove(&packed).unwrap_or_default();
    Some(EvictionCandidate { key, pa, kind, rmaps })
}

/// Sweep one home block for a victim: `floor` is the young block's floor
/// (`None`: any block), and `take_mapped` says whether a mapped page may
/// be offered to the arch evictor — the unmapped round offers none.  A pin
/// is checked outside the sweep's section.  `None` when the block is young
/// or empty, or everything it named was refused.
fn sweep_block<F: Frames>(
    state: &mut CacheState<F>,
    block: usize,
    floor: Option<u8>,
    take_mapped: bool,
    is_pinned: &impl Fn(PhysAddr) -> bool,
    evict: &mut impl FnMut(&EvictionCandidate) -> EvictOutcome,
) -> Option<(EvictionCandidate, Option<usize>)> {
    let sweep = state.table.sweep_home(block, floor);
    if !matches!(sweep, Sweep::Cold { .. }) {
        return None;
    }
    // The entries the sweep named — `coldest()` is the `len` the sweep
    // gave, never the array's tail of empty places.
    // A page nobody maps goes before a mapped one in its block, and costs
    // no arch work.
    for cold in sweep.coldest() {
        let Some((key, pa, kind)) = words_at(state, block, cold.ptr) else {
            continue;
        };
        if is_mapped(state, key.packed()) {
            continue;
        }
        if is_pinned(pa) {
            record_pinned_skipped();
            continue;
        }
        if let Some(candidate) = take_unmapped(state, key, pa, kind) {
            return Some((candidate, None));
        }
    }
    if !take_mapped {
        return None;
    }
    for cold in sweep.coldest() {
        let Some((key, pa, kind)) = words_at(state, block, cold.ptr) else {
            continue;
        };
        if !is_mapped(state, key.packed()) {
            continue;
        }
        if is_pinned(pa) {
            record_pinned_skipped();
            continue;
        }
        match try_evict(state, key, pa, kind, evict) {
            Tried::Reclaimed(candidate, va) => return Some((candidate, va)),
            Tried::Undroppable | Tried::Kept | Tried::Stale => continue,
        }
    }
    None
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
    /// A stale entry: its key had left the hash already.
    Stale,
}

/// Offer one mapped entry to the arch evictor and settle the cache by its
/// answer.  The entries leave the reverse map for the call, so nothing is
/// cloned under the lock; they go back unless the frame is reclaimed.
fn try_evict<F: Frames>(
    state: &mut CacheState<F>,
    key: PageKey,
    pa: PhysAddr,
    kind: PageKind,
    evict: &mut impl FnMut(&EvictionCandidate) -> EvictOutcome,
) -> Tried {
    let packed = key.packed();
    let rmaps = state.rmap.remove(&packed).unwrap_or_default();
    let mut candidate = EvictionCandidate { key, pa, kind, rmaps };
    match evict(&candidate) {
        EvictOutcome::Dropped(va) => {
            if !state.table.remove(packed) {
                return Tried::Stale;
            }
            state.untouched.remove(&pa.addr());
            record_cache_remove();
            record_evict(kind);
            record_cache_droppable(state.table.len());
            Tried::Reclaimed(candidate, va)
        }
        EvictOutcome::Skipped => {
            state.rmap.insert(packed, core::mem::take(&mut candidate.rmaps));
            Tried::Kept
        }
        // Written under the evictor: like any written page, the frame is
        // its owner's now, and the entries with it are gone.
        EvictOutcome::DirtyRestored => {
            if state.table.remove(packed) {
                record_cache_remove();
            }
            state.untouched.remove(&pa.addr());
            record_cache_droppable(state.table.len());
            Tried::Undroppable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framestore::test_frames::{HeapFrames, budget, outstanding};
    use crate::palloc::{evictor_stats, reset_evictor_stats};

    /// The cache on the tests' heap pages.
    type Cache = PageCache<HeapFrames>;

    fn cache() -> Cache {
        Cache::new()
    }

    fn pa(frame: u64) -> PhysAddr {
        PhysAddr::new(frame * crate::palloc::FRAME_SIZE as u64)
    }

    /// `evict_one` with an arch evictor that takes whatever it is offered
    /// and maps nothing: the cache's own choice.
    ///
    /// The evictor counters are process-wide, and other tests assert on
    /// them: every test that may change them, this helper's callers
    /// included, holds `stats_test_guard()` for its length, or it changes
    /// them under a test that is reading them (seen once in 108 runs of the
    /// binary on 2026-11-29).
    fn take_victim(cache: &Cache, is_pinned: impl Fn(PhysAddr) -> bool) -> Option<EvictionCandidate> {
        cache.evict_one(is_pinned, |_| EvictOutcome::Dropped(None)).map(|(candidate, _)| candidate)
    }

    /// Test 1 (MEM-16): one shared text frame maps into two processes and
    /// both mappings are recorded.
    #[test]
    fn shared_text_maps_one_frame_into_two_processes() {
        let _stats = crate::palloc::stats_test_guard();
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
        assert_eq!(cache.cached(), 2);

        assert!(cache.mark_data_dirty(pa(21)));
        assert_eq!(cache.cached(), 1);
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
        // One block (plan 17-01: a sweep is one block's), so the pinned
        // page is a candidate of the sweep that takes the other.
        let (pinned, free) = keys_of_one_block();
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
        let _stats = crate::palloc::stats_test_guard();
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

    /// The exit sweep's question (plan 09-02): a slot's entries are
    /// counted until exit removes them, and not after.
    #[test]
    fn rmap_count_for_sees_a_slots_entries_until_exit_removes_them() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let a = PageKey::new(5, 0x10);
        let b = PageKey::new(5, 0x20);
        cache.insert_text(a, pa(60)).unwrap();
        cache.insert_text(b, pa(61)).unwrap();
        cache.add_rmap(a, RmapEntry { proc_slot: 9, page_va: 0x1000 });
        cache.add_rmap(a, RmapEntry { proc_slot: 10, page_va: 0x2000 });
        cache.add_rmap(b, RmapEntry { proc_slot: 9, page_va: 0x3000 });
        assert_eq!(cache.rmap_count_for(9), 2);
        assert_eq!(cache.rmap_count_for(10), 1);
        assert_eq!(cache.rmap_count_for(11), 0);
        assert_eq!(cache.remove_proc_rmaps(9), 2);
        assert_eq!(cache.rmap_count_for(9), 0, "the sweep's answer once the process is gone");
        assert_eq!(cache.rmap_count_for(10), 1, "and another slot's entries are not touched");
    }

    /// Test 5 (MEM-16 adjacency/encoding): adjacent page indices and image
    /// ids pack to distinct keys; a cold lookup is `None`.
    #[test]
    fn adjacent_keys_are_distinct_and_cold_lookup_is_none() {
        let _stats = crate::palloc::stats_test_guard();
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
        let _stats = crate::palloc::stats_test_guard();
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

    /// A page reads back as the kind it was cached as, at every generation
    /// the insert took.  Until 2026-12-03 `decode` read the kind from the
    /// generation's low bit instead of the kind bit: every odd insert read
    /// back as the other kind — a text page two processes mapped was then
    /// skipped by the evictor (`UntouchedData` with two owners), and a
    /// private data page flushed every CPU (`SharedText` flushes all).  The
    /// tests above passed by parity: each cache's first insert is even.
    #[test]
    fn a_page_reads_back_as_its_own_kind_at_every_generation() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        for g in 0..4u64 {
            let text = PageKey::new(30, g as u32);
            let data = PageKey::new(31, g as u32);
            if g % 2 == 0 {
                cache.insert_text(text, pa(100 + 2 * g)).unwrap();
                cache.register_untouched_data(data, pa(101 + 2 * g)).unwrap();
            } else {
                cache.register_untouched_data(data, pa(101 + 2 * g)).unwrap();
                cache.insert_text(text, pa(100 + 2 * g)).unwrap();
            }
            let entry = RmapEntry { proc_slot: 1, page_va: 0x1000 * (g + 1) as usize };
            assert_eq!(cache.claim(text, entry).expect("text hit").kind, PageKind::SharedText, "text, generation {g}");
            assert_eq!(
                cache.claim(data, entry).expect("data hit").kind,
                PageKind::UntouchedData,
                "data, generation {g}"
            );
        }
    }

    /// The miss path in one critical section: the first frame to arrive is
    /// the cached one, a caller that arrives after it joins THAT frame, and
    /// each keeps its own entry.  Until 2026-11-28 the joiner on aarch64
    /// recorded no entry at all.
    #[test]
    fn insert_or_claim_joins_the_frame_another_cpu_inserted() {
        let _stats = crate::palloc::stats_test_guard();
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

    /// A page whose table cannot be had is not cached: the caller maps it
    /// as a private page, no entry is left behind for it, and every page
    /// cached before it still is.
    #[test]
    fn a_page_the_cache_has_no_frame_for_is_not_claimed() {
        let before = outstanding();
        let cache = cache();
        assert_eq!(outstanding(), before, "an empty cache holds no frame");
        for i in 0..200u32 {
            cache.insert_text(PageKey::new(1, i), pa(1_000 + u64::from(i))).unwrap();
        }
        assert_eq!(cache.blocks(), 64, "still the first table: 200 pages fill no block");
        // No frame beyond what is held: the table cannot grow any further.
        budget(outstanding());
        let mut refused_key = None;
        let mut cached = Vec::new();
        for i in 200..3000u32 {
            let key = PageKey::new(1, i);
            match cache.insert_text(key, pa(1_000 + u64::from(i))) {
                Ok(()) => cached.push(key),
                Err(PageCacheError::Full) => refused_key = refused_key.or(Some(key)),
                Err(error) => panic!("unexpected {error:?}"),
            }
        }
        let key = refused_key.expect("the table ran out of frames");
        let entry = RmapEntry { proc_slot: 3, page_va: 0x3000 };
        assert_eq!(cache.insert_or_claim(key, pa(2_000), PageKind::SharedText, entry), Err(PageCacheError::Full));
        assert_eq!(cache.claim(key, entry), None, "and it never got in");
        assert!(cache.rmap_of(key).is_empty(), "a refused page records no entry");
        for i in 0..200u32 {
            assert!(cache.lookup(PageKey::new(1, i)).is_some(), "page {i}, cached before, still is");
        }
        for key in cached {
            assert!(cache.lookup(key).is_some(), "{key:?} went in while frames were to be had");
        }
        budget(usize::MAX);
        drop(cache);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// The cache is as large as what it caches: 50,000 pages, each found,
    /// where the fixed table held about 19,000.  Nothing is built until the
    /// first page, and every frame comes back with the cache.
    #[test]
    fn the_table_grows_with_what_is_cached_and_gives_its_frames_back() {
        let before = outstanding();
        let cache = cache();
        assert_eq!(cache.blocks(), 0, "nothing is built until the first page");
        assert_eq!(outstanding(), before);
        let pages = 50_000u32;
        for i in 0..pages {
            cache.insert_text(PageKey::new(7, i), pa(0x10_0000 + u64::from(i))).unwrap();
        }
        // 4096 blocks hold 65,536 slots: the table stopped doubling at 76%.
        assert!(cache.blocks() >= 4096, "{} blocks for {pages} pages", cache.blocks());
        for i in [0u32, 1, 999, 19_000, 30_000, pages - 1] {
            assert_eq!(cache.lookup(PageKey::new(7, i)).map(|page| page.pa), Some(pa(0x10_0000 + u64::from(i))));
        }
        drop(cache);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// A doubling under way is no excuse for a lost page: inserts that
    /// cross several doublings from four threads all stay findable.
    #[test]
    fn inserts_across_many_doublings_from_four_threads_all_stay_findable() {
        let before = outstanding();
        let cache = std::sync::Arc::new(cache());
        std::thread::scope(|scope| {
            for image in 0..4u32 {
                let cache = std::sync::Arc::clone(&cache);
                scope.spawn(move || {
                    for i in 0..20_000u32 {
                        cache.insert_text(PageKey::new(image, i), pa(0x100_0000 + u64::from(image) * 0x100_000 + u64::from(i))).unwrap();
                    }
                });
            }
        });
        for image in 0..4u32 {
            for i in [0u32, 1, 12_345, 19_999] {
                assert!(cache.lookup(PageKey::new(image, i)).is_some(), "image {image} page {i}");
            }
        }
        assert!(cache.blocks() >= 8192, "{} blocks", cache.blocks());
        drop(cache);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// The next table is built outside the lock, and in that time another
    /// CPU may finish a whole replacement.  A table doubled from the one
    /// that was current then is not the double of the one it finds.  Until
    /// 2026-11-29 it was installed all the same, as the "double" of a table
    /// its own size: the blocks then moved into it had nowhere to go, which
    /// is the panic `a doubled table has room for the block it takes over`
    /// that four inserting threads met once in some forty runs.
    #[test]
    fn a_table_doubled_from_one_replaced_in_the_gap_is_built_again() {
        let before = outstanding();
        let cache = cache();
        let pages = 2000u32;
        for i in 0..pages {
            cache.insert_text(PageKey::new(9, i), pa(0x20_0000 + u64::from(i))).unwrap();
        }
        cache.under(|state, freed| freed.extend(state.table.finish()));
        let was = cache.blocks();

        // An insert found its block full in the old table's own blocks.
        ANOTHER_CPU_REPLACES_IN_THE_GAP.with(|armed| armed.set(true));
        cache.make_room(0, false).unwrap();

        let (replacing, to_move) = cache.replacing();
        assert_eq!(cache.blocks(), was * 4, "doubled from the table that is there, the double of the one the first next table was built for");
        assert!(replacing, "the replacement is on");
        assert_eq!(to_move, was * 2 - 1, "and one block of that table has moved");
        for i in [0u32, 1, 999, pages - 1] {
            assert_eq!(cache.lookup(PageKey::new(9, i)).map(|page| page.pa), Some(pa(0x20_0000 + u64::from(i))), "page {i}");
        }
        drop(cache);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// A mapping that is not installed after all drops its entry again;
    /// the frame is then an unmapped one and is reclaimed without the arch
    /// evictor.
    #[test]
    fn an_uninstalled_mapping_drops_its_entry() {
        let _stats = crate::palloc::stats_test_guard();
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
        let _stats = crate::palloc::stats_test_guard();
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
        let _stats = crate::palloc::stats_test_guard();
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
        assert_eq!(cache.cached(), 2);

        // Everything kept: nothing changes.
        assert_eq!(cache.evict_one(|_| false, |_| EvictOutcome::Skipped), None);
        assert_eq!(cache.cached(), 2);
        assert!((cache.lookup(a).is_some()) && cache.lookup(b).is_some(), "both stay cached");
        assert_eq!(cache.rmap_of(a).len(), 1);
        assert_eq!(cache.rmap_of(b).len(), 1);

        // The first mapped page offered (the block's colder one) is kept;
        // the other is offered in the same call and taken.  Which of the
        // two is offered first is the clock's order, not the queue's.
        let mut offered = Vec::new();
        let (victim, _) = cache
            .evict_one(|_| false, |candidate| {
                offered.push(candidate.key);
                if offered.len() == 1 {
                    EvictOutcome::Skipped
                } else {
                    EvictOutcome::Dropped(None)
                }
            })
            .expect("the second page is taken");
        assert_eq!(offered.len(), 2);
        assert_eq!(victim.key, offered[1]);
        let kept = offered[0];
        assert!(cache.lookup(kept).is_some(), "the kept page stays cached");
        assert_eq!(cache.rmap_of(kept).len(), 1, "with its entry");
        assert_eq!(cache.cached(), 1);
        assert_eq!(cache.lookup(victim.key), None, "the taken one is gone");
    }

    /// A frame a concurrent write dirtied under the evictor stays mapped,
    /// leaves the index and the cache with its entries.
    #[test]
    fn a_dirtied_frame_leaves_the_cache_and_the_index() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let key = PageKey::new(12, 4);
        let entry = RmapEntry { proc_slot: 1, page_va: 0x1000 };
        cache.register_untouched_data(key, pa(4)).unwrap();
        cache.add_rmap(key, entry);
        assert_eq!(cache.evict_one(|_| false, |_| EvictOutcome::DirtyRestored), None);
        assert_eq!(cache.cached(), 0, "never droppable again");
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
    /// The table's doublings on the page-in path, measured on demand (the
    /// record of 2026-11-28, SCALE-AUDIT M10): each phase's cost, the
    /// slowest insert in it (the next table being built), a dependent chain
    /// of lookups, and the eviction of everything, for sequential and for
    /// scattered keys.  Run it pinned to one core:
    /// `taskset -c 2 cargo test -p port --lib measure_the_table_s_doublings -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "a measurement run on demand for the SCALE-AUDIT record; not part of the test suite"]
    fn measure_the_table_s_doublings() {
        use std::time::Instant;

        const PAGES: usize = 300_000;
        const BASE: u64 = 0x10_0000;

        struct Phase {
            blocks: usize,
            inserts: usize,
            ns: u128,
            worst: u128,
        }

        /// Fill the cache with the keys in order and measure every insert.
        /// The page-in path is `insert_text` on a fresh key; the page's
        /// frame is `BASE + i`, so a lookup's answer names the next key.
        fn fill(keys: &[PageKey]) -> (Cache, Vec<Phase>) {
            let cache = cache();
            let mut phases = Vec::new();
            let mut phase = Phase { blocks: cache.blocks(), inserts: 0, ns: 0, worst: 0 };
            for (i, key) in keys.iter().enumerate() {
                let started = Instant::now();
                cache.insert_text(*key, pa(BASE + i as u64)).unwrap();
                let spent = started.elapsed().as_nanos();
                let blocks = cache.blocks();
                if blocks != phase.blocks {
                    phases.push(phase);
                    phase = Phase { blocks, inserts: 0, ns: 0, worst: 0 };
                }
                phase.inserts += 1;
                phase.ns += spent;
                phase.worst = phase.worst.max(spent);
            }
            phases.push(phase);
            (cache, phases)
        }

        /// A dependent chain of lookups: each one's answer (the page's
        /// frame) names the next key, so no lookup can start early.
        fn lookups(cache: &Cache, keys: &[PageKey], rounds: usize) -> f64 {
            let mut sink = 0u64;
            let mut at = 0usize;
            let mut best = f64::MAX;
            for _ in 0..rounds {
                let started = Instant::now();
                for _ in 0..keys.len() {
                    let page = cache.lookup(keys[at]).expect("cached");
                    sink = sink.wrapping_add(page.pa.addr());
                    at = (page.pa.addr() / 4096 - BASE + 1) as usize % keys.len();
                }
                best = best.min(started.elapsed().as_nanos() as f64 / keys.len() as f64);
            }
            assert_ne!(sink, 0);
            best
        }

        fn report(name: &str, keys: &[PageKey]) {
            let (cache, phases) = fill(keys);
            let held = cache.frames_held();
            eprintln!("== {name}: {} pages, {} home blocks, {} frames ({} bytes a page)", keys.len(), cache.blocks(), held, held * 4096 / keys.len());
            eprintln!("   blocks   inserts   ns/insert   worst insert us");
            for phase in phases.iter().filter(|phase| phase.inserts > 0) {
                eprintln!("   {:>7}   {:>7}   {:>9.1}   {:>14.1}", phase.blocks, phase.inserts, phase.ns as f64 / phase.inserts as f64, phase.worst as f64 / 1000.0);
            }
            let best = lookups(&cache, keys, 5);
            eprintln!("   lookup (dependent chain): {best:.1} ns");
            let mut evicted = 0usize;
            let started = Instant::now();
            while cache.evict_one(|_| false, |_| EvictOutcome::Dropped(None)).is_some() {
                evicted += 1;
            }
            eprintln!("   evict {evicted}: {:.1} ns a page", started.elapsed().as_nanos() as f64 / evicted.max(1) as f64);
        }

        // The size the fixed table held (about 19,000 pages), for
        // comparison with what the cache used to be.
        let small: Vec<PageKey> = (0..19_000u32).map(|i| PageKey::new(7, i)).collect();
        report("sequential keys, 19000 pages (the fixed table's size)", &small);

        let sequential: Vec<PageKey> = (0..PAGES as u32).map(|i| PageKey::new(7, i)).collect();
        report("sequential keys (one image)", &sequential);

        // Scattered keys: 64 images, each page index a permutation of its
        // own range far apart in the key space.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut scattered = Vec::with_capacity(PAGES);
        for i in 0..PAGES {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let page = ((state >> 20) as u32) % (1 << 22);
            scattered.push(PageKey::new(i as u32 % 64 + 1, page));
        }
        scattered.sort_unstable();
        scattered.dedup();
        report("scattered keys (64 images)", &scattered);
    }

    // ---- The clock (plan 17-01, MEM-19) ---------------------------------------

    /// Two keys of one image whose home is one block in a fresh cache (64
    /// blocks): what the clock's pins need, for a sweep is one block's.
    fn keys_of_one_block() -> (PageKey, PageKey) {
        let home = |key: PageKey| ds::tpht::feistel::split(key.packed(), 6).0;
        let first = PageKey::new(12, 1);
        let block = home(first);
        (2..u32::MAX)
            .map(|page| PageKey::new(12, page))
            .find(|key| home(*key) == block)
            .map(|second| (first, second))
            .expect("a second key of the first one's block")
    }

    /// A page touched since its block was last swept is never the victim
    /// while an older page shares the block: the second chance the queue
    /// lacked (RED on the queue: the oldest page went, touched or not).
    #[test]
    fn a_hot_page_is_never_the_victim_while_a_cold_one_shares_its_block() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let (hot, cold) = keys_of_one_block();
        cache.insert_text(hot, pa(1)).unwrap();
        cache.insert_text(cold, pa(2)).unwrap();
        cache.lookup(hot).expect("the page is cached: touched");

        let victim = take_victim(&cache, |_| false).expect("a victim");
        assert_eq!(victim.key, cold, "the cold page goes, though it is the younger");
        assert_eq!(cache.lookup(hot).map(|page| page.pa), Some(pa(1)));
    }

    /// A page nobody maps in the block goes before a mapped one, whatever
    /// their counters, and costs no arch work.
    #[test]
    fn an_unmapped_page_in_the_block_goes_before_a_mapped_one() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let (mapped, unmapped) = keys_of_one_block();
        cache.insert_text(mapped, pa(1)).unwrap();
        cache.add_rmap(mapped, RmapEntry { proc_slot: 7, page_va: 0x1000 });
        cache.insert_text(unmapped, pa(2)).unwrap();
        cache.lookup(unmapped).expect("the younger page: touched");

        let (victim, va) =
            cache.evict_one(|_| false, |_| panic!("an unmapped page needs no arch work")).expect("a victim");
        assert_eq!((victim.key, va), (unmapped, None));
        assert!(cache.rmap_of(mapped).len() == 1, "the mapped page stays cached");
    }

    /// A page the arch keeps is offered again in a later call, and is not
    /// offered twice in one: the next candidate of the block is tried.
    #[test]
    fn a_page_the_arch_keeps_is_offered_again_in_a_later_call_not_twice_in_one() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let (a, b) = keys_of_one_block();
        cache.insert_text(a, pa(1)).unwrap();
        cache.add_rmap(a, RmapEntry { proc_slot: 1, page_va: 0x1000 });
        cache.insert_text(b, pa(2)).unwrap();
        cache.add_rmap(b, RmapEntry { proc_slot: 2, page_va: 0x2000 });

        // The first page offered is kept; the other is offered in the same
        // call and taken.
        let mut offered = Vec::new();
        let (victim, _) = cache
            .evict_one(|_| false, |candidate| {
                offered.push(candidate.key);
                if offered.len() == 1 {
                    EvictOutcome::Skipped
                } else {
                    EvictOutcome::Dropped(None)
                }
            })
            .expect("the second page is taken");
        assert_eq!(offered.len(), 2, "kept, the next candidate is offered at once");
        assert_ne!(offered[0], offered[1], "and the kept one is not offered twice");
        assert_eq!(victim.key, offered[1]);
        let kept = offered[0];
        assert!(cache.lookup(kept).is_some(), "the kept page stays cached");
        assert_eq!(cache.rmap_of(kept).len(), 1, "with its entry");

        // The next call offers it again, and takes it.
        let (victim, _) = cache.evict_one(|_| false, |_| EvictOutcome::Dropped(None)).expect("the kept page goes now");
        assert_eq!(victim.key, kept);
        assert_eq!(cache.cached(), 0);
    }

    /// `reclaim(.., n)` answers `n` victims when `n` are droppable, and
    /// fewer when fewer are.
    #[test]
    fn reclaim_answers_n_when_n_are_droppable() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        for page in 0..5u32 {
            cache.insert_text(PageKey::new(12, page), pa(u64::from(page) + 1)).unwrap();
        }
        let taken = cache.reclaim(|_| false, |_| EvictOutcome::Dropped(None), 3);
        assert_eq!(taken.len(), 3);
        assert!(taken.iter().all(|(_, va)| va.is_none()), "unmapped: no flush");
        assert_eq!(cache.cached(), 2);
        let taken = cache.reclaim(|_| false, |_| EvictOutcome::Dropped(None), 5);
        assert_eq!(taken.len(), 2, "only two were left");
        assert_eq!(cache.cached(), 0);
    }

    /// The reclaim hooks the tests register: a count of the frames given
    /// back, nothing pinned.  Registered once: a static the cache holds.
    static TEST_FREED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

    fn test_reclaim_hooks() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            super::set_reclaim_hooks(ReclaimHooks {
                is_pinned: |_| false,
                free_frame: |pa: PhysAddr| {
                    TEST_FREED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    assert_ne!(pa.addr(), 0);
                },
            });
        });
    }

    /// At the cap the table does not double: an insert whose block is full
    /// sweeps it, takes the coldest entry nobody maps, and its frame goes
    /// back through the hooks; every page is cached or was given back.
    /// Without the hooks the page is not cached (`Full`), as when no frame
    /// could be had for a table.
    #[test]
    fn at_the_cap_a_full_block_gives_its_coldest_unmapped_entry_back() {
        test_reclaim_hooks();
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        cache.set_max_blocks(64).expect("the start is a valid cap");
        assert!(cache.set_max_blocks(64).is_err(), "a second call is refused");
        assert!(cache.set_max_blocks(100).is_err(), "a cap is a power of two");

        let keys: Vec<PageKey> = (0..1_200u32).map(|page| PageKey::new(12, page)).collect();
        let before = TEST_FREED.load(core::sync::atomic::Ordering::Relaxed);
        for (i, key) in keys.iter().enumerate() {
            cache.insert_text(*key, pa(0x100 + i as u64)).expect("a full block gives an entry back: every page is cached");
        }
        let freed = TEST_FREED.load(core::sync::atomic::Ordering::Relaxed) - before;
        assert_eq!(cache.blocks(), 64, "the cap is not doubled past");
        assert!(freed > 0, "full blocks gave entries back");
        assert_eq!(cache.cached(), 1_200 - freed);
        let absent = keys.iter().filter(|key| cache.lookup(**key).is_none()).count();
        assert_eq!(absent, freed, "every page a sweep took had its frame given back");
        for (i, key) in keys.iter().enumerate() {
            if let Some(page) = cache.lookup(*key) {
                assert_eq!(page.pa, pa(0x100 + i as u64));
            }
        }
    }

    /// Without a cap the table doubles as before: a cache at 64 blocks
    /// grows past them.
    #[test]
    fn without_a_cap_the_table_doubles_as_before() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        for page in 0..1_200u32 {
            cache.insert_text(PageKey::new(12, page), pa(0x100 + u64::from(page))).unwrap();
        }
        assert!(cache.blocks() > 64);
        assert_eq!(cache.cached(), 1_200);
    }

    #[test]
    fn mapped_pinned_frame_is_never_evicted() {
        let _stats = crate::palloc::stats_test_guard();
        let cache = cache();
        let key = PageKey::new(77, 1);
        let entry = RmapEntry { proc_slot: 1, page_va: 0x40_0000 };
        cache.insert_text(key, pa(0x9000)).unwrap();
        cache.claim(key, entry).expect("mapped hit");

        let mut evictor_called = false;
        let victim = cache.evict_one(
            |p| p == pa(0x9000),
            |_| {
                evictor_called = true;
                EvictOutcome::Dropped(None)
            },
        );
        assert!(victim.is_none(), "mapped pinned frame must never be evicted");
        assert!(!evictor_called, "pinned frame must not reach arch evictor");
        assert_eq!(cache.lookup(key).map(|p| p.pa), Some(pa(0x9000)));
        assert!(crate::palloc::evictor_stats().pinned_skipped >= 1);
    }
}
