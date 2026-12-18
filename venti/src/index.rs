//! Score index backed by a chained TPHT with Feistel head selection.
//!
//! A 300 TiB store has roughly five billion super-blocks, enough for a
//! significant chance of a 64-bit collision. The first score word selects
//! a head; the second is the `u64` chain key. Each value stores the full
//! score alongside the tag offset so a match can be checked byte for byte.
//! Different scores sharing a head and chain key cause [`IndexError::HintCollision`].
//!
//! [`plan_index`] budgets at least 16 MiB for two-byte heads and spends
//! the remainder on the entry pool. The in-memory index can fill before
//! the device does; insertion then returns [`IndexError::IndexFull`].

use alloc::format;
use alloc::string::String;
use core::sync::atomic::AtomicU16;

use ds::tpht::TphtError;
use ds::tpht::chained::{BANK_NODES, ChainedTphtOverflow};
use ds::tpht::feistel;
use ds::tpht::store::{TphtStore, bank_layout};

use crate::blockdev::DevError;
use crate::disk_index::DiskIndexStats;
use crate::score::{Score, chain_fold, head_fold, score_words};

/// The score index contract shared by RAM and disk-backed indexes.
pub trait ScoreIndex {
    /// The entry offset indexed for `score`, if any.
    fn lookup(&mut self, score: &Score) -> Result<Option<u64>, IndexError>;
    /// Index `score` at `entry_offset`.
    fn insert(&mut self, score: &Score, entry_offset: u64) -> Result<Insert, IndexError>;
    /// Remove `score`, reporting whether an entry was removed.
    fn remove(&mut self, score: &Score) -> Result<bool, IndexError>;
    /// Persist any pending index state.
    fn flush(&mut self) -> Result<(), IndexError> {
        Ok(())
    }
    /// The highest contiguous arena super-block committed to the index.
    fn indexed_next_block(&self) -> Option<u64> {
        None
    }
    /// Record the highest contiguous arena super-block committed to the index.
    fn set_indexed_next_block(&mut self, _next_block: u64) -> Result<(), IndexError> {
        Ok(())
    }
    /// Disk-index counters, for an index that lives on a device.
    fn disk_stats(&self) -> Option<DiskIndexStats> {
        None
    }
}

/// The value's word count: four score words and the entry offset.
pub const WORDS: usize = 5;

/// The head floor in bytes: 16 MiB of chain heads.
pub const HEAD_BYTES_FLOOR: u64 = 16 * 1024 * 1024;

/// The head floor in slots: 8,388,608 two-byte heads (`u16` is ds's head).
pub const FLOOR_SLOTS: u64 = HEAD_BYTES_FLOOR / core::mem::size_of::<AtomicU16>() as u64;

/// The fewest overflow banks an index is built with.
pub const MIN_BANKS: u64 = 64;

/// The most head slots ds's Feistel split can address (`index_bits <= 32`).
pub const MAX_SLOTS: u64 = 1 << 32;

/// The smallest budget the floor and 64 banks fit in: 32 MiB.
///
/// The head cap is half the budget and the slot count is the next power of
/// two down from half of that (two bytes a head), so the floor is reachable
/// exactly when `budget / 2 / 2 >= 8,388,608` — 32 MiB — which leaves the
/// other 16 MiB as the pool (1,173 banks).
pub const MIN_BUDGET_BYTES: u64 = 2 * HEAD_BYTES_FLOOR;

/// The plan of one index: what each size is, why, and what it can hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPlan {
    /// Chain heads: a power of two from the 16 MiB floor to the budget cap.
    pub slots: usize,
    /// Overflow banks, each of [`BANK_NODES`] entries.
    pub banks: usize,
    /// Bytes of chain heads (`slots * 2`).
    pub head_bytes: u64,
    /// Bytes of entry pool (the budget less the heads).
    pub pool_bytes: u64,
    /// Entries the pool can hold (`banks * 255`).
    pub capacity: u64,
    /// The numbers that set each size, for the mount line.
    pub rule: String,
}

/// What an index operation can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexError {
    /// The entry pool is exhausted (or a head's two candidate banks are
    /// full): the index is at its named capacity, and the store returns this
    /// rather than dropping an entry.
    IndexFull,
    /// The budget cannot hold the head floor and at least 64 banks; `needed`
    /// and `budget` are bytes.
    NoMemory {
        /// The smallest budget that would work.
        needed: u64,
        /// The budget offered.
        budget: u64,
    },
    /// Different scores select the same head and chain key.
    HintCollision,
    /// The head slot count is zero, not a power of two, or above `1 << 32`.
    BadSlots,
    /// The index device refused a read, write or flush.
    Device(DevError),
    /// The index image's header, geometry or bucket is malformed.
    BadFormat(&'static str),
}

impl From<DevError> for IndexError {
    fn from(error: DevError) -> IndexError {
        IndexError::Device(error)
    }
}

/// The result of an insert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    /// The score was not present and its entry offset is now indexed.
    Inserted,
    /// The same score was already present; this is its entry offset.
    AlreadyPresent(u64),
}

/// Plan an index for `store_blocks` blocks of store and `budget_bytes` of
/// memory.  Deterministic: the same two numbers give the same plan.
pub fn plan_index(store_blocks: u64, budget_bytes: u64) -> Result<IndexPlan, IndexError> {
    if budget_bytes < MIN_BUDGET_BYTES {
        return Err(IndexError::NoMemory { needed: MIN_BUDGET_BYTES, budget: budget_bytes });
    }

    // Two blocks a head is the target: a head-fold collision is then the
    // ordinary two-entry chain the chained overflow exists for.
    let want = next_pow2(store_blocks / 2);
    let head_cap = budget_bytes / 2;
    let max_slots = next_pow2_down(head_cap / 2).min(MAX_SLOTS);
    let slots = want.clamp(FLOOR_SLOTS, max_slots);

    let head_bytes = slots
        .checked_mul(2)
        .ok_or(IndexError::NoMemory { needed: MIN_BUDGET_BYTES, budget: budget_bytes })?;
    if head_bytes < HEAD_BYTES_FLOOR || head_bytes >= budget_bytes {
        return Err(IndexError::NoMemory {
            needed: head_bytes.saturating_add(MIN_BANKS * bank_bytes()),
            budget: budget_bytes,
        });
    }

    let pool_bytes = budget_bytes - head_bytes;
    let bank_bytes = bank_bytes();
    let min_pool = MIN_BANKS * bank_bytes;
    if pool_bytes < min_pool {
        return Err(IndexError::NoMemory {
            needed: head_bytes.saturating_add(min_pool),
            budget: budget_bytes,
        });
    }
    let banks = usize::try_from(pool_bytes / bank_bytes).map_err(|_| IndexError::NoMemory {
        needed: head_bytes.saturating_add(min_pool),
        budget: budget_bytes,
    })?;
    let capacity = banks as u64 * BANK_NODES as u64;

    let rule = format!(
        "floor 16 MiB = {FLOOR_SLOTS} two-byte heads; store {store_blocks} blocks wants {want} heads; \
         budget {budget_bytes} B caps at {slots} heads ({head_bytes} B) and {pool_bytes} B of pool = \
         {banks} banks * {BANK_NODES} nodes = {capacity} entries"
    );

    let slots = usize::try_from(slots).map_err(|_| IndexError::NoMemory {
        needed: head_bytes.saturating_add(min_pool),
        budget: budget_bytes,
    })?;
    Ok(IndexPlan { slots, banks, head_bytes, pool_bytes, capacity, rule })
}

/// One overflow bank's bytes for [`WORDS`]-word values.
fn bank_bytes() -> u64 {
    bank_layout::<WORDS>().bytes as u64
}

/// The next power of two at or above `value` (1 for 0; `1 << 63` on
/// overflow, which then clamps).
fn next_pow2(value: u64) -> u64 {
    value.max(1).checked_next_power_of_two().unwrap_or(1 << 63)
}

/// The next power of two at or below `value` (0 for 0).
fn next_pow2_down(value: u64) -> u64 {
    if value == 0 { 0 } else { 1u64 << (63 - value.leading_zeros()) }
}

/// The score index: a Feistel head index over a chained TPHT overflow.
pub struct VentiTphtIndex<S: TphtStore<WORDS>> {
    chained: ChainedTphtOverflow<WORDS, S>,
    slots: usize,
    index_bits: u32,
}

impl<S: TphtStore<WORDS>> VentiTphtIndex<S> {
    /// Build an index of `slots` heads and `banks` overflow banks.
    pub fn new(slots: usize, banks: usize) -> Result<VentiTphtIndex<S>, IndexError> {
        if slots == 0 || !slots.is_power_of_two() || slots as u64 > MAX_SLOTS {
            return Err(IndexError::BadSlots);
        }
        let index_bits = slots.trailing_zeros();
        let chained = ChainedTphtOverflow::new(slots, banks).map_err(map_tpht)?;
        Ok(VentiTphtIndex { chained, slots, index_bits })
    }

    /// The head slot count.
    pub fn slots(&self) -> usize {
        self.slots
    }

    /// `log2(slots)`, the width of the Feistel head index.
    pub fn index_bits(&self) -> u32 {
        self.index_bits
    }

    /// Index `score` at `entry_offset`.
    ///
    /// A score already present reports [`Insert::AlreadyPresent`] with the
    /// existing entry offset; a different score sharing the head and chain key is
    /// [`IndexError::HintCollision`] and the first entry is untouched.
    pub fn insert(&self, score: &Score, entry_offset: u64) -> Result<Insert, IndexError> {
        let block = feistel::split(head_fold(score), self.index_bits).0;
        let key = chain_fold(score);
        let words = score_words(score);
        let value = [words[0], words[1], words[2], words[3], entry_offset];

        match self.chained.insert(block, key, value) {
            Ok(()) => Ok(Insert::Inserted),
            Err(TphtError::Exists) => match self.chained.lookup(block, key) {
                Some(stored) if same_score(&stored, &words) => {
                    Ok(Insert::AlreadyPresent(stored[4]))
                }
                // Preserve the existing entry if identity cannot be confirmed.
                Some(_) | None => Err(IndexError::HintCollision),
            },
            Err(other) => Err(map_tpht(other)),
        }
    }

    /// The entry offset indexed for `score`, if any.  Every match compares
    /// all four score words, so a head- or chain-fold collision returns
    /// `None` rather than another block's offset.
    pub fn lookup(&self, score: &Score) -> Option<u64> {
        let block = feistel::split(head_fold(score), self.index_bits).0;
        let stored = self.chained.lookup(block, chain_fold(score))?;
        if same_score(&stored, &score_words(score)) { Some(stored[4]) } else { None }
    }

    /// Remove `score`, returning its entry offset.  The value is read and
    /// fully checked before the chain is mutated, so a fold collision cannot
    /// remove another block's entry.
    pub fn remove(&self, score: &Score) -> Option<u64> {
        let block = feistel::split(head_fold(score), self.index_bits).0;
        let key = chain_fold(score);
        let stored = self.chained.lookup(block, key)?;
        if !same_score(&stored, &score_words(score)) {
            return None;
        }
        if self.chained.remove(block, key) { Some(stored[4]) } else { None }
    }
}

impl<S: TphtStore<WORDS>> ScoreIndex for VentiTphtIndex<S> {
    fn lookup(&mut self, score: &Score) -> Result<Option<u64>, IndexError> {
        Ok(VentiTphtIndex::lookup(self, score))
    }

    fn insert(&mut self, score: &Score, entry_offset: u64) -> Result<Insert, IndexError> {
        VentiTphtIndex::insert(self, score, entry_offset)
    }

    fn remove(&mut self, score: &Score) -> Result<bool, IndexError> {
        Ok(VentiTphtIndex::remove(self, score).is_some())
    }
}

/// Whether a stored value's first four words are `words`.
fn same_score(stored: &[u64; WORDS], words: &[u64; 4]) -> bool {
    stored[0] == words[0] && stored[1] == words[1] && stored[2] == words[2] && stored[3] == words[3]
}

/// Map ds's errors onto the index's named ones.
fn map_tpht(error: TphtError) -> IndexError {
    match error {
        TphtError::BanksFull | TphtError::HomeFull => IndexError::IndexFull,
        // Only a frame-backed store can report this; the heap aborts.  The
        // index has no byte figures to name, so the store's own error stands
        // with zeroes here and the allocation site names the shortfall.
        TphtError::NoMemory => IndexError::NoMemory { needed: 0, budget: 0 },
        TphtError::BadBlockCount | TphtError::Exists => IndexError::BadSlots,
    }
}

/// Heap-backed index for host and userland callers.
#[cfg(feature = "heap")]
pub mod heap {
    use ds::tpht::store::BoxedStore;

    use super::{IndexError, VentiTphtIndex, WORDS};

    /// The index over `BoxedStore`: what host tests and userland build.
    pub type HeapIndex = VentiTphtIndex<BoxedStore<WORDS>>;

    /// Build a heap-backed index of `slots` heads and `banks` banks.
    pub fn heap_index(slots: usize, banks: usize) -> Result<HeapIndex, IndexError> {
        HeapIndex::new(slots, banks)
    }
}

#[cfg(test)]
mod tests {
    use super::{FLOOR_SLOTS, HEAD_BYTES_FLOOR, MIN_BUDGET_BYTES, next_pow2, next_pow2_down};

    #[test]
    fn the_floor_is_sixteen_mib_of_two_byte_heads() {
        assert_eq!(HEAD_BYTES_FLOOR, 16 * 1024 * 1024);
        assert_eq!(FLOOR_SLOTS, 8_388_608, "the guide's 16M is one-byte heads; ours are u16");
        assert_eq!(MIN_BUDGET_BYTES, 32 * 1024 * 1024, "the floor plus a 16 MiB pool");
    }

    #[test]
    fn the_power_of_two_helpers_are_exact_at_the_boundaries() {
        assert_eq!(next_pow2(0), 1);
        assert_eq!(next_pow2(1), 1);
        assert_eq!(next_pow2(2_477_865_728), 1 << 32);
        assert_eq!(next_pow2_down(8_388_608), 8_388_608);
        assert_eq!(next_pow2_down(8_388_607), 1 << 22);
        assert_eq!(next_pow2_down(0), 0);
    }
}
