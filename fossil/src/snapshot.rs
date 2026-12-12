//! snapshot — the snapshot table (D-18, STOR-05).
//!
//! A snapshot is one row naming the live root's score at a commit: its name,
//! its epoch, the compression level the commit asked for and the root.  The
//! table is one Venti `BlockType::Meta` block named by the header's
//! `aux_root`: a `R9SNAP1` header and unpadded rows, rewritten as a new block
//! per commit so a dropped row leaves in the same write.  As `Meta` the table
//! is a leaf to GC and never mistaken for a directory.
//!
//! Every row is bounds-checked before a slice: a malformed `rec_len` or
//! `name_len` is `CorruptSnapshot(index)`, never a misread (T-13-10).

use alloc::vec::Vec;

use venti::compress::CompressLevel;
use venti::score::Score;
use venti::tag::BLOCK_SIZE;

use crate::dir::MAX_NAME;
use crate::{FossilError, Result};

/// The table's magic.
pub const SNAP_MAGIC: [u8; 7] = *b"R9SNAP1";
/// The table format's version.
pub const SNAP_VERSION: u8 = 1;
/// The header's size: magic, version and the row count.
pub const SNAP_HEADER_SIZE: usize = 16;
/// A row's fixed bytes: `rec_len`, `epoch`, `level`, `name_len` and `root`.
pub const SNAP_FIXED_SIZE: usize = 2 + 8 + 1 + 2 + 32;
/// The most rows one block holds: `(BLOCK_SIZE - 16) / 45` = 1,456.
pub const MAX_ROWS: usize = (BLOCK_SIZE - SNAP_HEADER_SIZE) / SNAP_FIXED_SIZE;

/// One snapshot: the live root as of one commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The commit's name, byte for byte.
    pub name: Vec<u8>,
    /// The caller's epoch in seconds.
    pub epoch: u64,
    /// The compression level the commit requested, as a byte.
    pub level: u8,
    /// The root directory's score at the commit.
    pub root: Score,
}

/// The row's level byte for a [`CompressLevel`].
pub fn level_byte(level: CompressLevel) -> u8 {
    match level {
        CompressLevel::One => 1,
        CompressLevel::Three => 3,
    }
}

/// The snapshot table: rows oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotTable {
    /// The rows, oldest first.
    pub rows: Vec<Snapshot>,
}

impl SnapshotTable {
    /// An empty table.
    pub fn new() -> SnapshotTable {
        SnapshotTable { rows: Vec::new() }
    }

    /// How many rows the table holds.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the table holds no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The newest row named `name`, byte for byte.
    pub fn lookup(&self, name: &[u8]) -> Option<&Snapshot> {
        self.rows.iter().rev().find(|row| row.name == name)
    }

    /// A table with `snapshot` appended; the receiver is left untouched.
    pub fn append(&self, snapshot: Snapshot) -> Result<SnapshotTable> {
        if snapshot.name.len() > MAX_NAME {
            return Err(FossilError::NameTooLong);
        }
        if self.rows.len() >= MAX_ROWS {
            return Err(FossilError::TableFull);
        }
        let mut rows = Vec::new();
        rows.try_reserve_exact(self.rows.len() + 1).map_err(|_| FossilError::TooLarge)?;
        rows.extend_from_slice(&self.rows);
        rows.push(snapshot);
        Ok(SnapshotTable { rows })
    }

    /// Encode the header and every row; the bytes are the block's plaintext.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.rows.len() > MAX_ROWS {
            return Err(FossilError::TableFull);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&SNAP_MAGIC);
        out.push(SNAP_VERSION);
        out.extend_from_slice(&(self.rows.len() as u64).to_le_bytes());
        for row in &self.rows {
            if row.name.len() > MAX_NAME {
                return Err(FossilError::NameTooLong);
            }
            let rec_len = u16::try_from(SNAP_FIXED_SIZE + row.name.len())
                .map_err(|_| FossilError::TooLarge)?;
            out.extend_from_slice(&rec_len.to_le_bytes());
            out.extend_from_slice(&row.epoch.to_le_bytes());
            out.push(row.level);
            out.extend_from_slice(&(row.name.len() as u16).to_le_bytes());
            out.extend_from_slice(&row.name);
            out.extend_from_slice(&row.root);
        }
        if out.len() > BLOCK_SIZE {
            return Err(FossilError::TableFull);
        }
        Ok(out)
    }

    /// Decode a table block, refusing a malformed row by its index.
    pub fn decode(bytes: &[u8]) -> Result<SnapshotTable> {
        if bytes.len() < SNAP_HEADER_SIZE {
            return Err(FossilError::Corrupt("the snapshot table is shorter than its header"));
        }
        if bytes[..SNAP_MAGIC.len()] != SNAP_MAGIC {
            return Err(FossilError::Corrupt("the snapshot table's magic"));
        }
        if bytes[7] != SNAP_VERSION {
            return Err(FossilError::Corrupt("the snapshot table's version"));
        }
        let count = u64::from_le_bytes(bytes[8..16].try_into().expect("eight bytes"));
        if count > MAX_ROWS as u64 {
            return Err(FossilError::Corrupt("the snapshot table's row count"));
        }
        let mut rows = Vec::new();
        rows.try_reserve_exact(count as usize).map_err(|_| FossilError::TooLarge)?;
        let mut at = SNAP_HEADER_SIZE;
        for index in 0..count as usize {
            let Some(fixed_end) = at.checked_add(SNAP_FIXED_SIZE) else {
                return Err(FossilError::CorruptSnapshot(index));
            };
            if fixed_end > bytes.len() {
                return Err(FossilError::CorruptSnapshot(index));
            }
            let rec_len = u16::from_le_bytes(bytes[at..at + 2].try_into().expect("two bytes")) as usize;
            if rec_len < SNAP_FIXED_SIZE {
                return Err(FossilError::CorruptSnapshot(index));
            }
            let Some(end) = at.checked_add(rec_len) else {
                return Err(FossilError::CorruptSnapshot(index));
            };
            if end > bytes.len() {
                return Err(FossilError::CorruptSnapshot(index));
            }
            let epoch = u64::from_le_bytes(bytes[at + 2..at + 10].try_into().expect("eight bytes"));
            let level = bytes[at + 10];
            let name_len =
                u16::from_le_bytes(bytes[at + 11..at + 13].try_into().expect("two bytes")) as usize;
            if name_len > rec_len - SNAP_FIXED_SIZE {
                return Err(FossilError::CorruptSnapshot(index));
            }
            let name_at = at + 13;
            let name = bytes[name_at..name_at + name_len].to_vec();
            let root_at = name_at + name_len;
            let mut root = [0u8; 32];
            root.copy_from_slice(&bytes[root_at..root_at + 32]);
            rows.push(Snapshot { name, epoch, level, root });
            at = end;
        }
        Ok(SnapshotTable { rows })
    }
}
