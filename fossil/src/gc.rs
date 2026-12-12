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
    let mut walk = Mark { store, referenced: Referenced::new(), dirs: Vec::new() };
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
    dirs: Vec<Score>,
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
            Some(BlockType::Meta) => self.tree(score, None),
            _ => self.directory(score),
        }
    }

    /// Mark a directory file: its own tree, then every live record's child.
    fn directory(&mut self, score: &Score) -> Result<(), GcError> {
        if self.dirs.contains(score) {
            return Ok(());
        }
        self.dirs.push(*score);
        self.tree(score, None)?;
        let bytes = dir_bytes(self.store, score)?;
        let dir = Dir::from_bytes(bytes)
            .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
        for entry in dir.entries() {
            if entry.score == ZERO_SCORE {
                continue;
            }
            match entry.kind {
                KIND_DIR => self.directory(&entry.score)?,
                KIND_FILE => self.tree(&entry.score, None)?,
                _ => {
                    return Err(GcError::MarkIncomplete { score: entry.score, arena: None });
                }
            }
        }
        Ok(())
    }

    /// Mark one tree block and, for a pointer, its non-zero children.
    fn tree(&mut self, score: &Score, parent: Option<u64>) -> Result<(), GcError> {
        if *score == ZERO_SCORE {
            return Ok(());
        }
        let entry = self.store.entry_of(score).ok_or(GcError::MarkIncomplete {
            score: *score,
            arena: parent.map(|block| self.store.geometry().arena_of(block)),
        })?;
        let arena = self.store.geometry().arena_of(entry.block);
        if !self.referenced.insert(arena, self.store.geometry().local_block(entry.block)) {
            return Ok(());
        }
        match BlockType::from_u8(entry.tag.block_type) {
            Some(BlockType::Pointer) => {
                let bytes = self
                    .store
                    .get(score)
                    .map_err(|_| GcError::MarkIncomplete { score: *score, arena: Some(arena) })?;
                if bytes.len() != BLOCK_SIZE {
                    return Err(GcError::MarkIncomplete { score: *score, arena: Some(arena) });
                }
                for child in bytes.chunks_exact(32) {
                    let mut child_score = [0u8; 32];
                    child_score.copy_from_slice(child);
                    self.tree(&child_score, Some(entry.block))?;
                }
                Ok(())
            }
            Some(_) => Ok(()),
            None => Err(GcError::MarkIncomplete { score: *score, arena: Some(arena) }),
        }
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
    for _ in 0..=tree::MAX_DEPTH {
        let block = tree::block(store, &mut cache, &current)
            .map_err(|_| GcError::MarkIncomplete { score: *score, arena: None })?;
        if block.len() >= DIR_HEADER_SIZE && block[..6] == DIR_MAGIC[..] && block[6] == DIR_VERSION
        {
            let size = u64::from_le_bytes(block[8..16].try_into().expect("eight bytes"));
            if size < DIR_HEADER_SIZE as u64 {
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
        if block.len() != BLOCK_SIZE {
            return Err(GcError::MarkIncomplete { score: *score, arena: None });
        }
        current.copy_from_slice(&block[..32]);
        if current == ZERO_SCORE {
            return Err(GcError::MarkIncomplete { score: *score, arena: None });
        }
    }
    Err(GcError::MarkIncomplete { score: *score, arena: None })
}
