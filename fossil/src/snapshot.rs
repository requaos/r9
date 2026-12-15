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

use alloc::collections::BTreeMap;
use alloc::vec;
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

/// One day of seconds: the Son bucket.
pub const DAY: u64 = 86_400;
/// One week of seconds: the Father bucket.
pub const WEEK: u64 = 604_800;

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
        CompressLevel::Nine => 9,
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
            let rec_len =
                u16::from_le_bytes(bytes[at..at + 2].try_into().expect("two bytes")) as usize;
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
            if name_len > MAX_NAME || name_len != rec_len - SNAP_FIXED_SIZE {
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

impl SnapshotTable {
    /// Keep only the rows `plan` keeps, in table order.
    pub fn retain(&mut self, plan: &RetentionPlan) {
        let mut rows = Vec::with_capacity(plan.keep.len());
        for &index in &plan.keep {
            if let Some(row) = self.rows.get(index) {
                rows.push(row.clone());
            }
        }
        self.rows = rows;
    }
}

/// The Grandfather-Father-Son policy: the last `sons` daily buckets and the
/// last `fathers` weekly buckets, plus the row just committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    /// Daily buckets kept (Son).
    pub sons: usize,
    /// Weekly buckets kept (Father).
    pub fathers: usize,
}

impl Retention {
    /// The policy with `sons` daily and `fathers` weekly buckets.
    pub const fn new(sons: usize, fathers: usize) -> Retention {
        Retention { sons, fathers }
    }
}

impl Default for Retention {
    /// The Plan 9 `fossil` defaults: seven days and four weeks (D-17).
    fn default() -> Retention {
        Retention { sons: 7, fathers: 4 }
    }
}

/// What a retention plan keeps and drops, by row index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetentionPlan {
    /// The indices of the rows to keep, ascending.
    pub keep: Vec<usize>,
    /// The indices of the rows to drop, ascending.
    pub drop: Vec<usize>,
}

/// Plan retention over `rows` (oldest first) under `retention`.
///
/// The windows end at the newest epoch in the table; a row is kept when it is
/// the newest in its bucket for either tier.  The last row — the commit that
/// just happened — is always kept, whatever its epoch.  A pure function: no
/// clock is read and two calls with the same inputs are equal (D-17).
pub fn plan_retention(rows: &[Snapshot], retention: Retention) -> RetentionPlan {
    let mut plan = RetentionPlan::default();
    let Some(newest_epoch) = rows.iter().map(|row| row.epoch).max() else {
        return plan;
    };
    let daily_last = newest_epoch / DAY;
    let weekly_last = newest_epoch / WEEK;
    let daily_first = daily_last.saturating_sub(retention.sons.saturating_sub(1) as u64);
    let weekly_first = weekly_last.saturating_sub(retention.fathers.saturating_sub(1) as u64);

    let mut daily: BTreeMap<u64, usize> = BTreeMap::new();
    let mut weekly: BTreeMap<u64, usize> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let bucket = row.epoch / DAY;
        if retention.sons > 0 && (daily_first..=daily_last).contains(&bucket) {
            daily
                .entry(bucket)
                .and_modify(|slot| {
                    if newer(row, &rows[*slot]) {
                        *slot = index;
                    }
                })
                .or_insert(index);
        }
        let bucket = row.epoch / WEEK;
        if retention.fathers > 0 && (weekly_first..=weekly_last).contains(&bucket) {
            weekly
                .entry(bucket)
                .and_modify(|slot| {
                    if newer(row, &rows[*slot]) {
                        *slot = index;
                    }
                })
                .or_insert(index);
        }
    }

    let mut keep = vec![false; rows.len()];
    for &index in daily.values().chain(weekly.values()) {
        keep[index] = true;
    }
    keep[rows.len() - 1] = true;
    for (index, kept) in keep.iter().enumerate() {
        if *kept {
            plan.keep.push(index);
        } else {
            plan.drop.push(index);
        }
    }
    plan
}

/// Whether `a` supersedes `b` in one bucket: the larger epoch, then the name.
fn newer(a: &Snapshot, b: &Snapshot) -> bool {
    (a.epoch, &a.name) > (b.epoch, &b.name)
}
