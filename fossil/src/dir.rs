//! On-disk directory records and compaction.
//!
//! A directory is a file of records: a 16-byte `R9DIR1` header carrying the
//! file's own byte length, then an append-only log of `rec_len`-prefixed
//! records.  A record is `rec_len: u16`, `kind: u8` (0 tombstone, 1 file,
//! 2 directory), `name_len: u16`, the name bytes, a 32-byte child root, a
//! `u64` size and a `u64` mtime, padded to eight bytes.  A name is opaque
//! bytes to [`MAX_NAME`] = 16,384 and compares byte for byte.
//!
//! The newest record wins. A record superseded by a newer one of its name
//! is tombstoned at once, and a tombstone of a name takes every live record
//! of it: a directory read again never finds an older version of a removed
//! name. Tombstones preserve `rec_len` and clear the rest in place. When
//! dead bytes exceed half the file, compaction keeps the newest live record
//! per name in file order.
//!
//! A scan can skip malformed records only when their lengths are trustworthy.
//! [`Dir::from_bytes`] rejects a directory if the scan reports any bad record.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use venti::score::Score;
use venti::tag::BLOCK_SIZE;

use crate::{FossilError, Result};

/// The longest name a record can carry: 16,384 bytes.
pub const MAX_NAME: usize = 16_384;
/// The directory header's magic.
pub const DIR_MAGIC: [u8; 6] = *b"R9DIR1";
/// The directory format's version.
pub const DIR_VERSION: u8 = 1;
/// The header's size: magic, version, a reserved byte and the file's length.
pub const DIR_HEADER_SIZE: usize = 16;
/// A tombstone: the record is dead and carries no name.
pub const KIND_TOMBSTONE: u8 = 0;
/// A file entry.
pub const KIND_FILE: u8 = 1;
/// A directory entry.
pub const KIND_DIR: u8 = 2;

/// The record's fixed bytes: `rec_len`, `kind`, `name_len`, the score, the
/// size and the mtime.
const FIXED_PART: usize = 5 + 32 + 8 + 8;

/// One directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    /// [`KIND_FILE`] or [`KIND_DIR`].
    pub kind: u8,
    /// The entry's name bytes.
    pub name: Vec<u8>,
    /// The child's root score (a file tree's or a directory file's).
    pub score: Score,
    /// The child's logical size in bytes.
    pub size: u64,
    /// The caller's modification time.
    pub mtime: u64,
}

impl DirEntry {
    /// A file entry.
    pub fn file(name: Vec<u8>, score: Score, size: u64, mtime: u64) -> DirEntry {
        DirEntry { kind: KIND_FILE, name, score, size, mtime }
    }

    /// A directory entry.
    pub fn dir(name: Vec<u8>, score: Score, size: u64, mtime: u64) -> DirEntry {
        DirEntry { kind: KIND_DIR, name, score, size, mtime }
    }
}

/// What a scan found: every live record in file order, and how many records
/// did not decode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The live records, in file order, superseded ones included.
    pub entries: Vec<DirEntry>,
    /// How many records did not decode.
    pub skipped: usize,
    /// The offset of the first record that did not decode.
    pub first_bad: Option<usize>,
}

/// Collect live records and report malformed ones. A zero `rec_len` ends
/// the log; an invalid record length stops the scan.
pub fn parse(bytes: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    scan(bytes, &mut parsed.skipped, &mut parsed.first_bad, &mut |record| {
        if record.kind != KIND_TOMBSTONE {
            parsed.entries.push(DirEntry {
                kind: record.kind,
                name: record.name.to_vec(),
                score: record.score,
                size: record.size,
                mtime: record.mtime,
            });
        }
    });
    parsed
}

/// The same scan as [`parse`], as an iterator over the decoded entries.
pub fn parse_all(bytes: &[u8]) -> alloc::vec::IntoIter<DirEntry> {
    parse(bytes).entries.into_iter()
}

/// The last live record with this name, byte for byte.
pub fn lookup<'a>(entries: &'a [DirEntry], name: &[u8]) -> Option<&'a DirEntry> {
    entries.iter().rev().find(|entry| entry.name == name)
}

/// Encode one record and append it to `out`; a record is padded to eight
/// bytes, and a name longer than [`MAX_NAME`] is refused.
pub fn encode_entry(entry: &DirEntry, out: &mut Vec<u8>) -> Result<()> {
    if entry.name.len() > MAX_NAME {
        return Err(FossilError::NameTooLong);
    }
    if entry.kind != KIND_FILE && entry.kind != KIND_DIR {
        return Err(FossilError::Corrupt("a live record's kind"));
    }
    let raw = FIXED_PART.checked_add(entry.name.len()).ok_or(FossilError::TooLarge)?;
    let rec_len = (raw + 7) & !7;
    let rec_len = u16::try_from(rec_len).map_err(|_| FossilError::TooLarge)?;
    let name_len = u16::try_from(entry.name.len()).map_err(|_| FossilError::TooLarge)?;
    let start = out.len();
    out.extend_from_slice(&rec_len.to_le_bytes());
    out.push(entry.kind);
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&entry.name);
    out.extend_from_slice(&entry.score);
    out.extend_from_slice(&entry.size.to_le_bytes());
    out.extend_from_slice(&entry.mtime.to_le_bytes());
    out.resize(start + rec_len as usize, 0);
    Ok(())
}

/// An in-memory directory: the bytes and the newest record offset per name.
#[derive(Clone)]
pub struct Dir {
    bytes: Vec<u8>,
    live: BTreeMap<Vec<u8>, usize>,
    dead_bytes: usize,
    dirty_from: usize,
    header_dirty: bool,
}

impl Dir {
    /// An empty directory: the header alone.
    pub fn new() -> Dir {
        let mut bytes = vec![0u8; DIR_HEADER_SIZE];
        bytes[..6].copy_from_slice(&DIR_MAGIC);
        bytes[6] = DIR_VERSION;
        bytes[8..16].copy_from_slice(&(DIR_HEADER_SIZE as u64).to_le_bytes());
        Dir { bytes, live: BTreeMap::new(), dead_bytes: 0, dirty_from: 0, header_dirty: true }
    }

    /// Load a directory's bytes, refusing a bad header or a record that does
    /// not decode.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Dir> {
        if bytes.len() < DIR_HEADER_SIZE {
            return Err(FossilError::Corrupt("a directory is shorter than its header"));
        }
        if bytes[..6] != DIR_MAGIC {
            return Err(FossilError::Corrupt("directory magic"));
        }
        if bytes[6] != DIR_VERSION {
            return Err(FossilError::Corrupt("directory version"));
        }
        let size = u64::from_le_bytes(bytes[8..16].try_into().expect("eight bytes"));
        let bytes_len = bytes.len();
        if size != bytes_len as u64 {
            return Err(FossilError::Corrupt("the directory header's size"));
        }
        let mut live = BTreeMap::new();
        let mut dead = 0usize;
        let mut skipped = 0usize;
        let mut first_bad = None;
        scan(&bytes, &mut skipped, &mut first_bad, &mut |record| {
            if record.kind == KIND_TOMBSTONE {
                dead += record.rec_len;
            } else if let Some(old) = live.insert(record.name.to_vec(), record.offset) {
                dead += rec_len_at(&bytes, old).unwrap_or(0);
            }
        });
        if skipped > 0 {
            return Err(FossilError::CorruptEntry { offset: first_bad.unwrap_or(DIR_HEADER_SIZE) });
        }
        Ok(Dir { bytes, live, dead_bytes: dead, dirty_from: bytes_len, header_dirty: false })
    }

    /// The directory's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The directory's byte length.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether no live entry remains.
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    /// The offset a save must start at; 0 means the whole file.
    pub fn dirty_from(&self) -> usize {
        self.dirty_from
    }

    /// Whether the header's length field changed.
    pub fn header_dirty(&self) -> bool {
        self.header_dirty
    }

    /// Mark the current bytes as written.
    pub fn mark_saved(&mut self) {
        self.dirty_from = self.bytes.len();
        self.header_dirty = false;
    }

    /// The newest live record with `name`.
    pub fn lookup(&self, name: &[u8]) -> Option<DirEntry> {
        let offset = *self.live.get(name)?;
        decode_at(&self.bytes, offset)
    }

    /// Append a live record; a same-name record becomes garbage — in the
    /// bytes too, not only in the count.  Left alive under a later record
    /// of its name, it came back when a tombstone took that newer record
    /// and the file was read again.
    pub fn push(&mut self, entry: &DirEntry) -> Result<()> {
        if entry.name.is_empty() {
            return Err(FossilError::Corrupt("an empty name"));
        }
        let old_len = self.bytes.len();
        encode_entry(entry, &mut self.bytes)?;
        if let Some(old) = self.live.insert(entry.name.clone(), old_len)
            && let Some(rec_len) = tombstone_at(&mut self.bytes, old)
        {
            self.dead_bytes += rec_len;
            self.dirty_from = self.dirty_from.min(old);
        }
        self.set_size();
        self.header_dirty = true;
        self.dirty_from = self.dirty_from.min(old_len);
        self.maybe_compact();
        Ok(())
    }

    /// Tombstone every live record of `name`, the newest first; `false`
    /// when the name is not held.  A directory written before a superseded
    /// record was tombstoned at its push still carries such records alive,
    /// and the newest alone is not the name.
    pub fn tombstone(&mut self, name: &[u8]) -> bool {
        let Some(offset) = self.live.get(name).copied() else {
            return false;
        };
        let Some(rec_len) = tombstone_at(&mut self.bytes, offset) else {
            return false;
        };
        self.live.remove(name);
        self.dead_bytes += rec_len;
        self.dirty_from = self.dirty_from.min(offset);
        let mut superseded = Vec::new();
        scan(&self.bytes, &mut 0, &mut None, &mut |record| {
            if record.kind != KIND_TOMBSTONE && record.name == name {
                superseded.push(record.offset);
            }
        });
        // Already counted dead, by the push or the read that found them.
        for other in superseded {
            if tombstone_at(&mut self.bytes, other).is_some() {
                self.dirty_from = self.dirty_from.min(other);
            }
        }
        self.maybe_compact();
        true
    }

    /// Rewrite the newest live record per name, in file order.
    pub fn compact(&mut self) {
        let mut kept: Vec<(usize, DirEntry)> = Vec::with_capacity(self.live.len());
        for offset in self.live.values() {
            if let Some(entry) = decode_at(&self.bytes, *offset) {
                kept.push((*offset, entry));
            }
        }
        kept.sort_by_key(|(offset, _)| *offset);
        let mut bytes = vec![0u8; DIR_HEADER_SIZE];
        bytes[..6].copy_from_slice(&DIR_MAGIC);
        bytes[6] = DIR_VERSION;
        for (_, entry) in &kept {
            let _ = encode_entry(entry, &mut bytes);
        }
        let len = bytes.len() as u64;
        bytes[8..16].copy_from_slice(&len.to_le_bytes());
        self.bytes = bytes;
        self.live.clear();
        let mut offset = DIR_HEADER_SIZE;
        while offset < self.bytes.len() {
            let Some(rec_len) = rec_len_at(&self.bytes, offset) else { break };
            let kind = self.bytes[offset + 2];
            if kind != KIND_TOMBSTONE {
                let name_len = u16::from_le_bytes(
                    self.bytes[offset + 3..offset + 5].try_into().expect("two bytes"),
                ) as usize;
                self.live.insert(self.bytes[offset + 5..offset + 5 + name_len].to_vec(), offset);
            }
            offset += rec_len;
        }
        self.dead_bytes = 0;
        self.dirty_from = 0;
        self.header_dirty = true;
    }

    /// Every live entry, in file order.
    pub fn entries(&self) -> Vec<DirEntry> {
        let mut entries = Vec::new();
        self.list(|entry| entries.push(entry.clone()));
        entries
    }

    /// Call `f` for every live entry, in file order.
    pub fn list<F: FnMut(&DirEntry)>(&self, mut f: F) {
        scan(&self.bytes, &mut 0, &mut None, &mut |record| {
            if record.kind == KIND_TOMBSTONE {
                return;
            }
            if self.live.get(record.name) == Some(&record.offset) {
                f(&DirEntry {
                    kind: record.kind,
                    name: record.name.to_vec(),
                    score: record.score,
                    size: record.size,
                    mtime: record.mtime,
                });
            }
        });
    }

    fn set_size(&mut self) {
        let len = self.bytes.len() as u64;
        self.bytes[8..16].copy_from_slice(&len.to_le_bytes());
    }

    fn maybe_compact(&mut self) {
        if self.dead_bytes.saturating_mul(2) > self.bytes.len() {
            self.compact();
        }
    }
}

impl Default for Dir {
    fn default() -> Dir {
        Dir::new()
    }
}

/// One record as the scanner reads it.
struct Record<'a> {
    offset: usize,
    rec_len: usize,
    kind: u8,
    name: &'a [u8],
    score: Score,
    size: u64,
    mtime: u64,
}

/// Walk the log from the header, yielding every record including tombstones.
/// Keep the first bad offset for diagnostics. An invalid `rec_len` leaves
/// no reliable boundary at which to resume scanning.
fn scan<'a>(
    bytes: &'a [u8],
    skipped: &mut usize,
    first_bad: &mut Option<usize>,
    f: &mut impl FnMut(Record<'a>),
) {
    let mut offset = DIR_HEADER_SIZE;
    while offset + 2 <= bytes.len() {
        let Some(rec_len) = rec_len_at(bytes, offset) else { break };
        if rec_len == 0 {
            return;
        }
        let end = offset.checked_add(rec_len);
        if rec_len < FIXED_PART || rec_len % 8 != 0 || end.is_none_or(|end| end > bytes.len()) {
            *skipped += 1;
            first_bad.get_or_insert(offset);
            return;
        }
        let kind = bytes[offset + 2];
        let name_len =
            u16::from_le_bytes(bytes[offset + 3..offset + 5].try_into().expect("two bytes"))
                as usize;
        if kind > KIND_DIR || name_len > MAX_NAME || FIXED_PART + name_len > rec_len {
            *skipped += 1;
            first_bad.get_or_insert(offset);
            offset += rec_len;
            continue;
        }
        if kind == KIND_TOMBSTONE && name_len != 0 {
            *skipped += 1;
            first_bad.get_or_insert(offset);
            offset += rec_len;
            continue;
        }
        if kind != KIND_TOMBSTONE && name_len == 0 {
            *skipped += 1;
            first_bad.get_or_insert(offset);
            offset += rec_len;
            continue;
        }
        let name = &bytes[offset + 5..offset + 5 + name_len];
        let base = offset + 5 + name_len;
        let mut score = [0u8; 32];
        score.copy_from_slice(&bytes[base..base + 32]);
        let size = u64::from_le_bytes(bytes[base + 32..base + 40].try_into().expect("eight bytes"));
        let mtime =
            u64::from_le_bytes(bytes[base + 40..base + 48].try_into().expect("eight bytes"));
        f(Record { offset, rec_len, kind, name, score, size, mtime });
        offset += rec_len;
    }
    if bytes[offset.min(bytes.len())..].iter().any(|&byte| byte != 0) {
        *skipped += 1;
        first_bad.get_or_insert(offset);
    }
}

/// The record's length at `offset`, or `None` when it does not fit.
fn rec_len_at(bytes: &[u8], offset: usize) -> Option<usize> {
    let end = offset.checked_add(2)?;
    if end > bytes.len() {
        return None;
    }
    Some(u16::from_le_bytes(bytes[offset..end].try_into().expect("two bytes")) as usize)
}

/// Decode the live record at `offset`; `None` for a tombstone or a bad record.
fn decode_at(bytes: &[u8], offset: usize) -> Option<DirEntry> {
    let rec_len = rec_len_at(bytes, offset)?;
    if rec_len < FIXED_PART || offset.checked_add(rec_len)? > bytes.len() {
        return None;
    }
    let kind = bytes[offset + 2];
    if kind != KIND_FILE && kind != KIND_DIR {
        return None;
    }
    let name_len =
        u16::from_le_bytes(bytes[offset + 3..offset + 5].try_into().expect("two bytes")) as usize;
    if name_len == 0 || name_len > MAX_NAME || FIXED_PART + name_len > rec_len {
        return None;
    }
    let name = bytes[offset + 5..offset + 5 + name_len].to_vec();
    let base = offset + 5 + name_len;
    let mut score = [0u8; 32];
    score.copy_from_slice(&bytes[base..base + 32]);
    let size = u64::from_le_bytes(bytes[base + 32..base + 40].try_into().expect("eight bytes"));
    let mtime = u64::from_le_bytes(bytes[base + 40..base + 48].try_into().expect("eight bytes"));
    Some(DirEntry { kind, name, score, size, mtime })
}

/// Tombstone the record at `offset` in place; returns its `rec_len`.
fn tombstone_at(bytes: &mut [u8], offset: usize) -> Option<usize> {
    let rec_len = rec_len_at(bytes, offset)?;
    if rec_len < FIXED_PART || offset.checked_add(rec_len)? > bytes.len() {
        return None;
    }
    bytes[offset + 2] = KIND_TOMBSTONE;
    bytes[offset + 3] = 0;
    bytes[offset + 4] = 0;
    bytes[offset + 5..offset + rec_len].fill(0);
    Some(rec_len)
}

/// The largest directory file this layer will read into memory is the one a
/// caller can write; the tree bounds every block at [`BLOCK_SIZE`].
const _: () = assert!(BLOCK_SIZE > DIR_HEADER_SIZE);
