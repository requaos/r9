//! cache — the byte-bounded block cache (D-16, STOR-10 seed).
//!
//! A `Score`-keyed map with a FIFO order ring.  `put` evicts until the new
//! block fits, so the cache's bytes never pass its capacity; `get` returns a
//! clone and a miss always falls through to the store.  Capacity zero
//! disables it, and a block larger than the whole cache is not stored.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use venti::score::Score;
use venti::tag::BlockType;

/// The byte-bounded block cache.
pub struct BlockCache {
    capacity: usize,
    used: usize,
    blocks: BTreeMap<Score, (Option<BlockType>, Vec<u8>)>,
    order: VecDeque<Score>,
}

impl BlockCache {
    /// A cache that holds at most `capacity_bytes` of block bytes.
    pub fn new(capacity_bytes: usize) -> BlockCache {
        BlockCache {
            capacity: capacity_bytes,
            used: 0,
            blocks: BTreeMap::new(),
            order: VecDeque::new(),
        }
    }

    /// The capacity in bytes.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The bytes currently cached.
    pub fn used(&self) -> usize {
        self.used
    }

    /// How many blocks are cached.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether no block is cached.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The cached bytes for `score`, or `None` on a miss.
    pub fn get(&mut self, score: &Score) -> Option<Vec<u8>> {
        self.blocks.get(score).map(|(_, bytes)| bytes.clone())
    }

    /// The cached `(BlockType, bytes)` for `score`, when typed.
    pub(crate) fn get_typed(&mut self, score: &Score) -> Option<(Option<BlockType>, Vec<u8>)> {
        self.blocks.get(score).cloned()
    }

    /// Cache `bytes` under `score`, evicting the oldest blocks until it fits.
    pub fn put(&mut self, score: Score, bytes: Vec<u8>) {
        self.put_entry(score, None, bytes);
    }

    /// Cache `bytes` with its verified `BlockType`.
    pub(crate) fn put_typed(&mut self, score: Score, kind: BlockType, bytes: Vec<u8>) {
        self.put_entry(score, Some(kind), bytes);
    }

    fn put_entry(&mut self, score: Score, kind: Option<BlockType>, bytes: Vec<u8>) {
        if self.capacity == 0 || bytes.len() > self.capacity {
            return;
        }
        if let Some(existing) = self.blocks.get_mut(&score) {
            if existing.0.is_none() && kind.is_some() {
                existing.0 = kind;
            }
            return;
        }
        while self.used + bytes.len() > self.capacity {
            if !self.evict_oldest() {
                break;
            }
        }
        self.used += bytes.len();
        self.order.push_back(score);
        self.blocks.insert(score, (kind, bytes));
    }

    /// Evict the oldest block; `false` when the cache is empty.
    fn evict_oldest(&mut self) -> bool {
        while let Some(oldest) = self.order.pop_front() {
            if let Some((_, bytes)) = self.blocks.remove(&oldest) {
                self.used -= bytes.len();
                return true;
            }
        }
        false
    }
}
