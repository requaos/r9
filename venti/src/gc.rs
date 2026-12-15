//! gc — mark-and-sweep's sets: the per-arena presence, the mark's referenced
//! blocks and the purge plan (STOR-06, D-24).
//!
//! A 300 TiB store is ~5.0 billion blocks, past `u32`, so neither presence nor
//! the mark can be one store-wide bitmap: both are one `RoaringBitmap` per
//! arena over arena-local block numbers, and the purge is the per-arena
//! difference `presence \ referenced` (D-24).  One arena is in memory at a
//! time; [`ArenaPresence::blocks`] is the arena's capacity, the occupancy
//! denominator, while the scan itself stops at the store's `next_block`.
//!
//! The mark is the caller's half: only Fossil knows that a directory is a file
//! of records and that a `Pointer` block holds scores, so a sweep takes the
//! mark as a callback and this module never reaches into `fossil`.  A mark
//! that cannot read a surviving root or child is `GcError::MarkIncomplete`,
//! and a sweep that receives it has not written a byte (D-25).

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use ds::roaring::RoaringBitmap;
use ds::tpht::store::TphtStore;

use crate::VentiError;
use crate::blockdev::{BlockDevice, DevError};
use crate::format::Geometry;
use crate::index::WORDS;
use crate::score::Score;
use crate::store::VentiStore;
use crate::tag::{TAG_SLAB_SIZE, TAGS_PER_SLAB, TagError, TagTable};

pub use crate::compress::ArenaId;

/// The slabs one presence read pulls: 64 slabs, a 64 KiB buffer.
pub const PRESENCE_CHUNK_BLOCKS: u64 = 64;

/// The hole marker: no block is stored at this score.
const ZERO_SCORE: Score = [0u8; 32];

/// What a sweep can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcError {
    /// A surviving root or a block it names could not be read.  Nothing has
    /// been cleared or trimmed.
    MarkIncomplete {
        /// The score that could not be read.
        score: Score,
        /// The arena the walk was in when it failed, when it is known.
        arena: Option<ArenaId>,
    },
    /// The store or a device refused an operation.
    Venti(VentiError),
}

impl From<VentiError> for GcError {
    fn from(error: VentiError) -> GcError {
        GcError::Venti(error)
    }
}

impl From<TagError> for GcError {
    fn from(error: TagError) -> GcError {
        GcError::Venti(VentiError::Tag(error))
    }
}

impl From<DevError> for GcError {
    fn from(error: DevError) -> GcError {
        GcError::Venti(VentiError::Device(error))
    }
}

/// The data super-block `local` of `arena`, or `None` past the device.
pub fn block_of(geometry: &Geometry, arena: ArenaId, local: u32) -> Option<u64> {
    let shift = geometry.arena_shift as u32;
    let capacity = 1u64.checked_shl(shift)?;
    if (local as u64) >= capacity {
        return None;
    }
    let block = arena.checked_mul(capacity)?.checked_add(u64::from(local))?;
    (block < geometry.block_count).then_some(block)
}

/// One arena's live blocks: the arena-local numbers of the super-blocks that
/// hold at least one non-zero tag, and the arena's capacity in blocks.
#[derive(Clone)]
pub struct ArenaPresence {
    /// The arena measured.
    pub arena: ArenaId,
    /// The arena-local indices of the blocks holding a live tag.
    pub live: RoaringBitmap,
    /// The arena's capacity in blocks: the occupancy denominator.
    pub blocks: u64,
}

impl fmt::Debug for ArenaPresence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArenaPresence")
            .field("arena", &self.arena)
            .field("live", &self.live.len())
            .field("blocks", &self.blocks)
            .finish()
    }
}

/// The mark's output: the referenced blocks per arena, over arena-local
/// numbers, with the store-wide count of distinct blocks.
#[derive(Clone, Default)]
pub struct Referenced {
    arenas: BTreeMap<ArenaId, RoaringBitmap>,
    blocks: u64,
}

impl Referenced {
    /// An empty referenced set.
    pub fn new() -> Referenced {
        Referenced::default()
    }

    /// Record `local` in `arena`; `false` when it was already there, so the
    /// mark's visited set and its output are the same structure.
    pub fn insert(&mut self, arena: ArenaId, local: u32) -> bool {
        let inserted = self.arenas.entry(arena).or_default().insert(local);
        if inserted {
            self.blocks += 1;
        }
        inserted
    }

    /// Whether `local` of `arena` is referenced.
    pub fn contains(&self, arena: ArenaId, local: u32) -> bool {
        self.arenas.get(&arena).is_some_and(|live| live.contains(local))
    }

    /// The number of distinct referenced blocks.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// One arena's referenced blocks, when it has any.
    pub fn arena(&self, arena: ArenaId) -> Option<&RoaringBitmap> {
        self.arenas.get(&arena)
    }

    /// The arenas the mark touched, ascending.
    pub fn arenas(&self) -> impl Iterator<Item = ArenaId> + '_ {
        self.arenas.keys().copied()
    }
}

impl fmt::Debug for Referenced {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Referenced")
            .field("arenas", &self.arenas.len())
            .field("blocks", &self.blocks)
            .finish()
    }
}

/// One contiguous run of purged arena-local blocks; `len` counts blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// The first block's arena-local index.
    pub first: u32,
    /// How many blocks the run covers.
    pub len: u32,
}

/// One arena's purge: the blocks to free and their contiguous runs.
#[derive(Clone)]
pub struct PurgePlan {
    /// The arena this plan was computed for.
    pub arena: ArenaId,
    /// The arena-local numbers of the blocks to purge.
    pub blocks: RoaringBitmap,
    /// The contiguous runs of `blocks`, each inside this arena.
    pub runs: Vec<Run>,
}

impl fmt::Debug for PurgePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PurgePlan")
            .field("arena", &self.arena)
            .field("blocks", &self.blocks.len())
            .field("runs", &self.runs)
            .finish()
    }
}

impl PartialEq for PurgePlan {
    fn eq(&self, other: &Self) -> bool {
        self.arena == other.arena
            && self.runs == other.runs
            && self.blocks.iter().eq(other.blocks.iter())
    }
}

impl Eq for PurgePlan {}

/// What a sweep does: compute the plans, or purge and trim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepMode {
    /// Read-only: the plans and their numbers, with no write and no trim.
    PlanOnly,
    /// Clear the purged tags and index entries, then trim each run.
    Apply,
}

/// One sweep's numbers and the plans it computed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// The arenas the presence pass measured.
    pub arenas: u64,
    /// The live blocks those arenas hold.
    pub presence_blocks: u64,
    /// The distinct blocks the mark referenced.
    pub referenced_blocks: u64,
    /// The blocks the plans purge: `presence \ referenced` plus the old
    /// blocks consolidation re-encoded and emptied.
    pub purged_blocks: u64,
    /// The contiguous runs across every plan.
    pub runs: u64,
    /// The TRIM calls issued, purge and consolidation alike.
    pub trim_calls: u64,
    /// The bytes the device discarded.
    pub trim_bytes: u64,
    /// The TRIM calls a device answered `Unsupported`.
    pub trim_unsupported: u64,
    /// The live blocks consolidation planned to re-encode.
    pub consolidation_planned: u64,
    /// The blocks consolidation re-encoded; zero under no codec.
    pub reencoded_blocks: u64,
    /// The per-arena purge plans, in arena order.
    pub plans: Vec<PurgePlan>,
}

/// Measure `arena`: read its tag slabs in 64 KiB chunks and record every
/// block whose slab holds a non-zero score.
pub fn presence<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    arena: ArenaId,
) -> Result<ArenaPresence, GcError> {
    let geometry = store.geometry();
    let shift = geometry.arena_shift as u32;
    let capacity = 1u64.checked_shl(shift).ok_or(VentiError::Corrupt("arena"))?;
    let first = arena.checked_mul(capacity).ok_or(VentiError::Corrupt("arena"))?;
    if first >= geometry.block_count {
        return Ok(ArenaPresence { arena, live: RoaringBitmap::new(), blocks: 0 });
    }
    let blocks = capacity.min(geometry.block_count - first);
    let scan = blocks.min(store.header().next_block.saturating_sub(first));
    let mut live = RoaringBitmap::new();
    let mut slab = vec![0u8; (PRESENCE_CHUNK_BLOCKS * TAG_SLAB_SIZE as u64) as usize];
    let mut done = 0u64;
    while done < scan {
        let take = (scan - done).min(PRESENCE_CHUNK_BLOCKS);
        let want = (take * TAG_SLAB_SIZE as u64) as usize;
        store.read_tag_slabs(first + done, take, &mut slab[..want])?;
        for (index, chunk) in slab[..want].chunks_exact_mut(TAG_SLAB_SIZE).enumerate() {
            let table = TagTable::new(chunk)?;
            if holds_tag(&table)? {
                live.insert((done + index as u64) as u32);
            }
        }
        done += take;
    }
    Ok(ArenaPresence { arena, live, blocks })
}

/// Whether a slab holds a non-zero score.  A tag that does not decode still
/// keeps its block live: an unreadable tag must never make a purge.
fn holds_tag(table: &TagTable<'_>) -> Result<bool, GcError> {
    for slot in 0..TAGS_PER_SLAB as u8 {
        match table.entry(slot) {
            Ok(tag) => {
                if tag.blake3_tag != ZERO_SCORE {
                    return Ok(true);
                }
            }
            Err(TagError::Empty) => {}
            Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

/// `presence \ referenced` for this arena, with the contiguous runs built
/// from arena-local blocks alone: a run never crosses an arena boundary.
pub fn plan_purge(presence: &ArenaPresence, referenced: &Referenced) -> PurgePlan {
    let blocks = match referenced.arena(presence.arena) {
        Some(referenced) => presence.live.difference(referenced),
        None => presence.live.clone(),
    };
    let runs = runs_of(&blocks);
    PurgePlan { arena: presence.arena, blocks, runs }
}

/// The contiguous runs of an ascending bitmap.
pub fn runs_of(blocks: &RoaringBitmap) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for value in blocks.iter() {
        match runs.last_mut() {
            Some(run) if run.len < u32::MAX && run.first.checked_add(run.len) == Some(value) => {
                run.len += 1
            }
            _ => runs.push(Run { first: value, len: 1 }),
        }
    }
    runs
}
