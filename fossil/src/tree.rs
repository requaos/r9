//! Sparse files as Merkle trees of 64 KiB Venti blocks.
//!
//! A data leaf is one 64 KiB `BlockType::Data` block; a pointer node is one
//! 64 KiB `BlockType::Pointer` block holding [`SCORES_PER_BLOCK`] 32-byte
//! scores.  The root is a single [`Score`] and a zero score is a hole: an
//! absent block reads as zeros and is never allocated, nor is a block that
//! is all zeros, at either level.  The store dedups by score and keeps the
//! type of a block's first put, so one all-zero block cannot be a file's
//! data and another file's root pointer both: a fresh file past one block
//! takes a root pointer whose only entry is its old, zero root, and once a
//! one-NUL-byte file (rc's `$status`) had stored that block as data, every
//! such file's write failed `expected pointer block`.  Depth grows with the
//! block count — one new root pointer block whose first entry is the old root
//! — so a write past 4 GiB touches only the blocks on its path.
//!
//! Traversal rejects a pointer block of the wrong size as `Corrupt` and
//! an index beyond the tree's reach as `BadOffset`.

use alloc::vec;
use alloc::vec::Vec;

use ds::tpht::store::TphtStore;
use venti::blockdev::BlockDevice;
use venti::index::WORDS;
use venti::score::Score;
use venti::store::VentiStore;
use venti::tag::{BLOCK_SIZE, BlockType};

use crate::cache::BlockCache;
use crate::{FossilError, Result};

/// Scores one 64 KiB pointer block holds: 2,048.
pub const SCORES_PER_BLOCK: usize = BLOCK_SIZE / 32;

/// The deepest pointer chain a `u64` byte size can need.
pub const MAX_DEPTH: usize = 5;

/// The hole marker: no block is stored at this score.
pub const ZERO_SCORE: Score = [0u8; 32];

/// A file's logical end and the score of its root block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    /// The root block's score; zero for an empty file.
    pub root: Score,
    /// The file's logical size in bytes.
    pub size: u64,
}

impl Tree {
    /// An empty file: a zero root and a zero size.
    pub const fn empty() -> Tree {
        Tree { root: ZERO_SCORE, size: 0 }
    }

    /// The tree with `root` and `size`.
    pub const fn new(root: Score, size: u64) -> Tree {
        Tree { root, size }
    }

    /// Whether the file has no bytes.
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Read at `offset` into `buf`, stopping at the file's end; returns the
    /// bytes read.
    pub fn read<D: BlockDevice, S: TphtStore<WORDS>>(
        &self,
        store: &VentiStore<D, S>,
        cache: &mut BlockCache,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        read(store, cache, &self.root, self.size, offset, buf)
    }

    /// Write `data` at `offset`, growing the file and its depth as needed.
    pub fn write<D: BlockDevice, S: TphtStore<WORDS>>(
        &mut self,
        store: &mut VentiStore<D, S>,
        offset: u64,
        data: &[u8],
    ) -> Result<()> {
        let (root, size) = write(store, &self.root, self.size, offset, data)?;
        self.root = root;
        self.size = size;
        Ok(())
    }
}

/// The smallest depth whose reach (`SCORES_PER_BLOCK^depth` blocks) covers
/// `blocks`; 0 for a file that fits one data block.
pub fn depth_for(blocks: u64) -> u8 {
    if blocks <= 1 {
        return 0;
    }
    let mut reach = SCORES_PER_BLOCK as u64;
    let mut depth = 1u8;
    while reach < blocks && (depth as usize) < MAX_DEPTH {
        reach = reach.saturating_mul(SCORES_PER_BLOCK as u64);
        depth += 1;
    }
    depth
}

/// The pointer-block entries that address `block` at `depth`, root first.
/// `None` when the depth is past [`MAX_DEPTH`] or the block is past the
/// depth's reach.
pub fn path_of(block: u64, depth: u8) -> Option<[u16; MAX_DEPTH]> {
    if depth as usize > MAX_DEPTH {
        return None;
    }
    let mut path = [0u16; MAX_DEPTH];
    if depth == 0 {
        return (block == 0).then_some(path);
    }
    let reach = (SCORES_PER_BLOCK as u64).checked_pow(depth as u32)?;
    if block >= reach {
        return None;
    }
    for (level, slot) in path.iter_mut().enumerate().take(depth as usize) {
        let shift = depth as usize - 1 - level;
        let divisor = (SCORES_PER_BLOCK as u64).checked_pow(shift as u32)?;
        *slot = ((block / divisor) % SCORES_PER_BLOCK as u64) as u16;
    }
    Some(path)
}

/// How many 64 KiB blocks a `size`-byte file occupies.
pub fn blocks_for(size: u64) -> u64 {
    size.div_ceil(BLOCK_SIZE as u64)
}

/// Read at `offset` from the tree rooted at `root`, stopping at `size`.
pub fn read<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    root: &Score,
    size: u64,
    offset: u64,
    buf: &mut [u8],
) -> Result<usize> {
    let want = u64::try_from(buf.len()).map_err(|_| FossilError::TooLarge)?;
    let end = offset.checked_add(want).ok_or(FossilError::BadOffset)?;
    if offset >= size {
        return Ok(0);
    }
    let end = end.min(size);
    let depth = depth_for(blocks_for(size));
    let mut done = 0usize;
    let mut pos = offset;
    while pos < end {
        let block_index = pos / BLOCK_SIZE as u64;
        let within = (pos % BLOCK_SIZE as u64) as usize;
        let take = ((BLOCK_SIZE - within) as u64).min(end - pos) as usize;
        let block = read_block(store, cache, root, depth, block_index)?;
        buf[done..done + take].copy_from_slice(&block[within..within + take]);
        done += take;
        pos += take as u64;
    }
    Ok(done)
}

/// Write `data` at `offset`, returning the new root and size.
pub fn write<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    root: &Score,
    size: u64,
    offset: u64,
    data: &[u8],
) -> Result<(Score, u64)> {
    let len = u64::try_from(data.len()).map_err(|_| FossilError::TooLarge)?;
    let end = offset.checked_add(len).ok_or(FossilError::BadOffset)?;
    if data.is_empty() {
        return Ok((*root, size));
    }
    if offset == 0 && len >= size {
        return build(store, data);
    }
    let new_size = size.max(end);
    let old_blocks = blocks_for(size);
    let new_blocks = blocks_for(new_size);
    let old_depth = depth_for(old_blocks);
    let new_depth = depth_for(new_blocks);
    if new_depth < old_depth {
        return Err(FossilError::Corrupt("a write cannot shrink the depth"));
    }

    let mut current = *root;
    let mut depth = old_depth;
    while depth < new_depth {
        let mut block = vec![0u8; BLOCK_SIZE];
        block[..32].copy_from_slice(&current);
        current = put_pointer(store, &block)?;
        depth += 1;
    }

    let first = offset / BLOCK_SIZE as u64;
    let last = (end - 1) / BLOCK_SIZE as u64;
    let mut reads = BlockCache::new(0);
    for block_index in first..=last {
        let block_start = block_index * BLOCK_SIZE as u64;
        let copy_start = offset.max(block_start);
        let copy_end = end.min(block_start.saturating_add(BLOCK_SIZE as u64));
        let within = (copy_start - block_start) as usize;
        let from = (copy_start - offset) as usize;
        let to = (copy_end - offset) as usize;

        let mut block = if block_index < old_blocks {
            read_block(store, &mut reads, &current, depth, block_index)?
        } else {
            vec![0u8; BLOCK_SIZE]
        };
        block[within..within + (to - from)].copy_from_slice(&data[from..to]);
        let leaf = put_data(store, &block)?;
        current = set_leaf(store, &current, depth, block_index, &leaf)?;
    }
    Ok((current, new_size))
}

/// Store `block` as a data leaf, or name it a hole when it is all zeros.
fn put_data<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    block: &[u8],
) -> Result<Score> {
    if block.iter().all(|&byte| byte == 0) {
        return Ok(ZERO_SCORE);
    }
    Ok(store.put(BlockType::Data, block)?.score)
}

/// Store `block` as a pointer block, or name it a hole when it is all zeros:
/// one whose every entry is a hole is a hole.
fn put_pointer<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    block: &[u8],
) -> Result<Score> {
    if block.iter().all(|&byte| byte == 0) {
        return Ok(ZERO_SCORE);
    }
    Ok(store.put(BlockType::Pointer, block)?.score)
}

/// Build a fresh tree over `bytes`, returning its root and size.  Used when a
/// file is rewritten shorter than its old depth (a directory's compaction).
pub fn build<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    bytes: &[u8],
) -> Result<(Score, u64)> {
    if bytes.is_empty() {
        return Ok((ZERO_SCORE, 0));
    }
    let mut scores: Vec<Score> = Vec::with_capacity(bytes.len().div_ceil(BLOCK_SIZE));
    for chunk in bytes.chunks(BLOCK_SIZE) {
        let mut block = vec![0u8; BLOCK_SIZE];
        block[..chunk.len()].copy_from_slice(chunk);
        scores.push(put_data(store, &block)?);
    }
    while scores.len() > 1 {
        let mut next: Vec<Score> = Vec::with_capacity(scores.len().div_ceil(SCORES_PER_BLOCK));
        for group in scores.chunks(SCORES_PER_BLOCK) {
            let mut block = vec![0u8; BLOCK_SIZE];
            for (index, score) in group.iter().enumerate() {
                block[index * 32..index * 32 + 32].copy_from_slice(score);
            }
            next.push(put_pointer(store, &block)?);
        }
        scores = next;
    }
    let size = u64::try_from(bytes.len()).map_err(|_| FossilError::TooLarge)?;
    Ok((scores[0], size))
}

/// Read one 64 KiB block of the tree, zero-filling a hole.
fn read_block<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    root: &Score,
    depth: u8,
    block_index: u64,
) -> Result<Vec<u8>> {
    let path = path_of(block_index, depth).ok_or(FossilError::BadOffset)?;
    let mut score = *root;
    for entry in path.iter().take(depth as usize) {
        if score == ZERO_SCORE {
            return Ok(vec![0u8; BLOCK_SIZE]);
        }
        let (kind, block) = get_typed_block(store, cache, &score)?;
        if kind != BlockType::Pointer {
            return Err(FossilError::Corrupt("expected pointer block"));
        }
        if block.len() != BLOCK_SIZE {
            return Err(FossilError::Corrupt("a pointer block is not 64 KiB"));
        }
        let at = *entry as usize * 32;
        score.copy_from_slice(&block[at..at + 32]);
    }
    if score == ZERO_SCORE {
        return Ok(vec![0u8; BLOCK_SIZE]);
    }
    let (leaf_kind, data) = get_typed_block(store, cache, &score)?;
    if leaf_kind != BlockType::Data {
        return Err(FossilError::Corrupt("expected data block"));
    }
    if data.len() > BLOCK_SIZE {
        return Err(FossilError::Corrupt("a data block is larger than 64 KiB"));
    }
    let mut block = vec![0u8; BLOCK_SIZE];
    block[..data.len()].copy_from_slice(&data);
    Ok(block)
}

/// Read a block and its `BlockType` through the cache, for a caller that
/// discovers a file's root before it knows the file's size.
pub(crate) fn block<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    score: &Score,
) -> Result<(BlockType, Vec<u8>)> {
    get_typed_block(store, cache, score)
}

/// Read a block and its `BlockType` through the cache, falling through to the
/// store on a miss.
fn get_typed_block<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    cache: &mut BlockCache,
    score: &Score,
) -> Result<(BlockType, Vec<u8>)> {
    if let Some((Some(kind), bytes)) = cache.get_typed(score) {
        return Ok((kind, bytes));
    }
    let tag_entry = store.entry_of(score).ok_or(venti::VentiError::NotFound)?;
    let kind = BlockType::from_u8(tag_entry.tag.block_type)
        .ok_or(FossilError::Corrupt("unknown block type"))?;
    let bytes = store.get(score)?;
    cache.put_typed(*score, kind, bytes.clone());
    Ok((kind, bytes))
}

/// Set one leaf's score and rewrite the pointer path bottom-up.
fn set_leaf<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    root: &Score,
    depth: u8,
    block_index: u64,
    leaf: &Score,
) -> Result<Score> {
    if depth == 0 {
        return Ok(*leaf);
    }
    let path = path_of(block_index, depth).ok_or(FossilError::BadOffset)?;
    let mut levels: Vec<Vec<u8>> = Vec::with_capacity(depth as usize);
    let mut score = *root;
    for (level, entry) in path.iter().enumerate().take(depth as usize) {
        let bytes = if score == ZERO_SCORE {
            vec![0u8; BLOCK_SIZE]
        } else {
            let tag_entry = store.entry_of(&score).ok_or(venti::VentiError::NotFound)?;
            if tag_entry.tag.block_type != BlockType::Pointer as u8 {
                return Err(FossilError::Corrupt("expected pointer block"));
            }
            let block = store.get(&score)?;
            if block.len() != BLOCK_SIZE {
                return Err(FossilError::Corrupt("a pointer block is not 64 KiB"));
            }
            block
        };
        if level + 1 < depth as usize {
            let at = *entry as usize * 32;
            score.copy_from_slice(&bytes[at..at + 32]);
        }
        levels.push(bytes);
    }

    let deepest = levels.len() - 1;
    let at = path[deepest] as usize * 32;
    levels[deepest][at..at + 32].copy_from_slice(leaf);
    let mut child = put_pointer(store, &levels[deepest])?;
    for level in (0..deepest).rev() {
        let at = path[level] as usize * 32;
        levels[level][at..at + 32].copy_from_slice(&child);
        child = put_pointer(store, &levels[level])?;
    }
    Ok(child)
}
