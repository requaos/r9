//! gc — Fossil's mark over the surviving roots (STOR-06, D-25).
//!
//! The mark is the caller's half of a sweep.  Every surviving root is a
//! directory file's root (the live root and the retained snapshots' roots)
//! except the snapshot table, which the header names as a `Meta` block; the
//! walk marks the directory's own tree, parses its live records, and recurses
//! into each child with the kind its record carries.  A file tree is a
//! `Pointer` chain over `Data` leaves, so `Pointer` blocks are followed and
//! `Data`/`Meta` blocks are leaves.
//!
//! `dir` never tags a directory root `BlockType::Dir`: a directory is a file
//! of records, stored with `tree::write` like any file (13-03, D-14/D-15).
//! The kind therefore comes from the caller — the roots are directories and a
//! record's `kind` names its child — not from the tag.  `BlockType::Dir`
//! stays reserved for a future format.
//!
//! A root or child that cannot be read, a pointer block that is not 64 KiB,
//! and a directory that does not parse are all `MarkIncomplete`: a GC that
//! cannot see everything purges nothing (D-25).  The visited set is
//! [`Referenced`] itself, so a block shared by two roots is visited once.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use ds::tpht::store::TphtStore;
use venti::blockdev::BlockDevice;
use venti::gc::Referenced;
use venti::index::WORDS;
use venti::score::Score;
use venti::store::VentiStore;
use venti::tag::{BLOCK_SIZE, BlockType};

use crate::cache::BlockCache;
use crate::dir::{DIR_HEADER_SIZE, DIR_MAGIC, DIR_VERSION, Dir, KIND_DIR, KIND_FILE};
use crate::tree::{self, ZERO_SCORE};

pub use venti::gc::GcError;

/// The blocks reachable from `roots`: a directory's own tree, every live
/// record's child, and a file tree's pointer chain.
pub fn mark<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    roots: &[Score],
) -> Result<Referenced, GcError> {
    let mut walk = Mark {
        store,
        referenced: Referenced::new(),
        dirs: BTreeSet::new(),
        pointer_depths: BTreeMap::new(),
    };
    for root in roots {
        walk.root(root)?;
    }
    Ok(walk.referenced)
}

struct Mark<'a, D: BlockDevice, S: TphtStore<WORDS>> {
    store: &'a VentiStore<D, S>,
    referenced: Referenced,
    /// The directory roots already parsed: a corrupt record that names its
    /// own root cannot make the walk recurse for ever.
    dirs: BTreeSet<Score>,
    /// Deepest pointer level validated for each global block so shared
    /// subtrees are bounded by `tree::MAX_DEPTH` without exponential re-walks.
    pointer_depths: BTreeMap<u64, usize>,
}

impl<D: BlockDevice, S: TphtStore<WORDS>> Mark<'_, D, S> {
    /// A surviving root: the snapshot table is a leaf; every other root is a
    /// directory file's root.
    fn root(&mut self, score: &Score) -> Result<(), GcError> {
        let entry = self
            .store
            .entry_of(score)
            .ok_or(GcError::MarkIncomplete { score: *score, arena: None })?;
        match BlockType::from_u8(entry.tag.block_type) {
            Some(BlockType::Meta) => self.tree(score),
            _ => self.directory(score),
        }
    }

    /// Mark a directory file and all descendant directories/files iteratively.
    fn directory(&mut self, root_score: &Score) -> Result<(), GcError> {
        let mut dir_stack = Vec::new();
        dir_stack.push(*root_score);
        while let Some(score) = dir_stack.pop() {
            if !self.dirs.insert(score) {
                continue;
            }
            self.tree(&score)?;
            let bytes = dir_bytes(self.store, &score)?;
            let dir = Dir::from_bytes(bytes)
                .map_err(|_| GcError::MarkIncomplete { score, arena: None })?;
            for entry in dir.entries() {
                match entry.kind {
                    KIND_DIR => {
                        if entry.score == ZERO_SCORE {
                            return Err(GcError::MarkIncomplete { score, arena: None });
                        }
                        dir_stack.push(entry.score);
                    }
                    KIND_FILE => {
                        if entry.score != ZERO_SCORE {
                            self.tree(&entry.score)?;
                        }
                    }
                    _ => {
                        return Err(GcError::MarkIncomplete { score: entry.score, arena: None });
                    }
                }
            }
        }
        Ok(())
    }

    /// Mark a tree iteratively, enforcing `Pointer` depth <= `tree::MAX_DEPTH`.
    fn tree(&mut self, root_score: &Score) -> Result<(), GcError> {
        let mut stack: Vec<(Score, Option<u64>, usize)> = Vec::new();
        stack.push((*root_score, None, 0));
        while let Some((score, parent, depth)) = stack.pop() {
            if score == ZERO_SCORE {
                continue;
            }
            let entry = self.store.entry_of(&score).ok_or(GcError::MarkIncomplete {
                score,
                arena: parent.map(|block| self.store.geometry().arena_of(block)),
            })?;
            let arena = self.store.geometry().arena_of(entry.block);
            let local = self.store.geometry().local_block(entry.block);
            let newly_marked = self.referenced.insert(arena, local);

            match BlockType::from_u8(entry.tag.block_type) {
                Some(BlockType::Pointer) => {
                    if depth >= tree::MAX_DEPTH {
                        return Err(GcError::MarkIncomplete { score, arena: Some(arena) });
                    }
                    if let Some(&prev_depth) = self.pointer_depths.get(&entry.block)
                        && prev_depth >= depth
                        && !newly_marked
                    {
                        continue;
                    }
                    self.pointer_depths.insert(entry.block, depth);
                    let bytes = self
                        .store
                        .get(&score)
                        .map_err(|_| GcError::MarkIncomplete { score, arena: Some(arena) })?;
                    if bytes.len() != BLOCK_SIZE {
                        return Err(GcError::MarkIncomplete { score, arena: Some(arena) });
                    }
                    for child in bytes.chunks_exact(32).rev() {
                        let mut child_score = [0u8; 32];
                        child_score.copy_from_slice(child);
                        if child_score != ZERO_SCORE {
                            stack.push((child_score, Some(entry.block), depth + 1));
                        }
                    }
                }
                Some(_) => {}
                None => return Err(GcError::MarkIncomplete { score, arena: Some(arena) }),
            }
        }
        Ok(())
    }
}

/// A directory file's bytes: the logical size lives in the first data block's
/// header, so the chain is followed to that block before the file is read.
fn dir_bytes<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    score: &Score,
) -> Result<Vec<u8>, GcError> {
    let mut cache = BlockCache::new(0);
    let mut current = *score;
    for steps in 0..=tree::MAX_DEPTH {
        let (kind, block) = tree::block(store, &mut cache, &current)
            .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
        match kind {
            BlockType::Data => {
                if block.len() < DIR_HEADER_SIZE
                    || block[..6] != DIR_MAGIC[..]
                    || block[6] != DIR_VERSION
                {
                    return Err(GcError::MarkIncomplete { score: *score, arena: None });
                }
                let size = u64::from_le_bytes(block[8..16].try_into().expect("eight bytes"));
                if size < DIR_HEADER_SIZE as u64
                    || tree::depth_for(tree::blocks_for(size)) as usize != steps
                {
                    return Err(GcError::MarkIncomplete { score: *score, arena: None });
                }
                let size = usize::try_from(size)
                    .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(size)
                    .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
                bytes.resize(size, 0);
                let read = tree::read(store, &mut cache, score, size as u64, 0, &mut bytes)
                    .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
                if read != size {
                    return Err(GcError::MarkIncomplete { score: *score, arena: None });
                }
                return Ok(bytes);
            }
            BlockType::Pointer => {
                if steps == tree::MAX_DEPTH || block.len() != BLOCK_SIZE {
                    return Err(GcError::MarkIncomplete { score: *score, arena: None });
                }
                current.copy_from_slice(&block[..32]);
                if current == ZERO_SCORE {
                    return Err(GcError::MarkIncomplete { score: *score, arena: None });
                }
            }
            _ => return Err(GcError::MarkIncomplete { score: *score, arena: None }),
        }
    }
    Err(GcError::MarkIncomplete { score: *score, arena: None })
}
