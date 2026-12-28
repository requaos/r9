//! lease — distributed `QTLEASED` coherence: a 64-byte lease record in the
//! geometric TPHT spine, per-client revoke acknowledgement and fencing, and
//! the client-side volatility cache (RFC §§6.3.3, 7.1, 11.4).
//!
//! One [`LeaseRecord`] is exactly eight TPHT value words.  Up to four readers
//! stay inline (the same shape as [`ds::clientset::ClientSet`]); the fifth
//! spills to a Roaring bitmap kept beside the shard, so the record itself
//! never grows and the common case allocates nothing.  A writer upgrade
//! revokes exactly `sharers \ {writer}`; each `Rlease_ack` removes one
//! sharer, and the deadline path fences only the clients that stayed silent,
//! never the pooled connection they share with healthy tenants.
//!
//! The module is `#[forbid(unsafe_code)]`; all state is reached through the
//! safe `TphtStore` accessors.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

use ds::clientset::ClientSet;
use ds::roaring::RoaringBitmap;
use ds::tpht::TphtError;
use ds::tpht::flattened::FlattenedTphtShard;
use ds::tpht::store::TphtStore;
use ds::tpht::NoProbe;

use crate::chan::msg::Msg;
use crate::fid::VolatilityClass;
use crate::mcslock::{Lock, LockNode};
use crate::smp::LockRank;
pub use crate::quota_enforcer::ServingAuthorityKey;

/// The pinned `LeaseRecord` wire size.
pub const LEASE_RECORD_LEN: usize = 64;
/// The 2 MiB immutable promotion run, in 4 KiB pages.
pub const PROMOTION_PAGES: u64 = 512;
/// The default `Rlease_ack` deadline (RFC §6.3.3).
pub const LEASE_ACK_TIMEOUT_MS: u64 = 5_000;
/// No granted mode.
pub const LEASE_MODE_NONE: u8 = 0;
/// `Tlease_revoke.target_mode`: shared read.
pub const LEASE_MODE_READ: u8 = 1;
/// `Tlease_revoke.target_mode`: exclusive write.
pub const LEASE_MODE_WRITE: u8 = 2;
/// `Rlease_ack.client_status`: accepted.
pub const LEASE_ACK_ACCEPTED: u8 = 0;
/// Bound on distinct dirty byte ranges per tracked resource.
pub const MAX_DIRTY_RANGES: usize = 1024;
/// The first server-callback tag; the range is `0x8000..=0xFFFE`.
pub const CALLBACK_TAG_FIRST: u16 = 0x8000;
/// The last server-callback tag.
pub const CALLBACK_TAG_LAST: u16 = 0xFFFE;

const ROARING: u8 = 0x01;
const PAGE: u64 = 4096;

/// A lease's state.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseState {
    /// No readers or writers.
    Free = 0,
    /// Shared readers.
    Shared = 1,
    /// A writer is waiting for the share set to acknowledge revocation.
    Revoking = 2,
    /// One exclusive writer.
    Exclusive = 3,
}

impl LeaseState {
    fn from_byte(byte: u8) -> LeaseState {
        match byte {
            1 => LeaseState::Shared,
            2 => LeaseState::Revoking,
            3 => LeaseState::Exclusive,
            _ => LeaseState::Free,
        }
    }
}

/// The errors a lease operation reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseError {
    /// The TPHT could not grow.
    Table(TphtError),
    /// The qid has no lease.
    NotFound,
    /// Another tenant holds a conflicting lease.
    Conflict,
    /// The client is fenced for this server epoch.
    Fenced,
    /// The generation is below the current lease generation.
    Stale,
    /// The generation is above the current lease generation or invalid.
    Invalid,
    /// The client is not the generation's lease owner.
    Permission,
}

/// One half-open dirty byte range `[offset, offset + len)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRange {
    /// First dirty byte.
    pub offset: u64,
    /// Dirty byte count.
    pub len: u64,
}

impl DirtyRange {
    /// A dirty range at `offset` covering `len` bytes.
    pub const fn new(offset: u64, len: u64) -> DirtyRange {
        DirtyRange { offset, len }
    }

    /// The one-past-last dirty byte, saturating.
    pub const fn end(&self) -> u64 {
        self.offset.saturating_add(self.len)
    }

    /// Whether the range is empty.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// A bounded, merging set of dirty byte ranges (overlap/adjacent coalesced).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtyRangeSet {
    ranges: BTreeMap<u64, u64>,
}

impl DirtyRangeSet {
    /// An empty set.
    pub fn new() -> DirtyRangeSet {
        DirtyRangeSet::default()
    }

    /// Number of disjoint ranges retained.
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    /// Whether no range is dirty.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Total dirty bytes across disjoint ranges.
    pub fn total_bytes(&self) -> u64 {
        self.ranges.iter().map(|(start, end)| end.saturating_sub(*start)).sum()
    }

    /// Snapshot the merged dirty ranges in ascending order.
    pub fn snapshot(&self) -> Vec<DirtyRange> {
        self.ranges
            .iter()
            .map(|(start, end)| DirtyRange::new(*start, end.saturating_sub(*start)))
            .filter(|range| !range.is_empty())
            .collect()
    }

    fn insert_raw(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let keys: Vec<u64> = self
            .ranges
            .iter()
            .filter(|(existing_start, existing_end)| {
                **existing_start <= end && **existing_end >= start
            })
            .map(|(existing_start, _)| *existing_start)
            .collect();
        let mut merged_start = start;
        let mut merged_end = end;
        for key in keys {
            if let Some(existing_end) = self.ranges.remove(&key) {
                merged_start = merged_start.min(key);
                merged_end = merged_end.max(existing_end);
            }
        }
        self.ranges.insert(merged_start, merged_end);
    }

    fn coalesce_to_bound(&mut self) {
        while self.ranges.len() > MAX_DIRTY_RANGES {
            let Some((&first_start, &first_end)) = self.ranges.iter().next() else { break };
            let Some((&second_start, &second_end)) = self.ranges.iter().nth(1) else { break };
            self.ranges.remove(&first_start);
            self.ranges.remove(&second_start);
            self.ranges.insert(first_start.min(second_start), first_end.max(second_end));
        }
    }

    /// Insert `[offset, offset + len)`, merging overlaps and adjacency.
    /// Returns `true` when a nonempty range was accepted.
    pub fn insert(&mut self, offset: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let start = offset;
        let end = offset.saturating_add(len);
        if end <= start {
            return false;
        }
        self.insert_raw(start, end);
        self.coalesce_to_bound();
        true
    }

    /// Remove `[offset, offset + len)` from the set, splitting ranges if needed.
    pub fn remove(&mut self, offset: u64, len: u64) {
        if len == 0 {
            return;
        }
        let cut_start = offset;
        let cut_end = offset.saturating_add(len);
        if cut_end <= cut_start {
            return;
        }
        let overlapping: Vec<(u64, u64)> = self
            .ranges
            .iter()
            .filter(|(start, end)| **start < cut_end && **end > cut_start)
            .map(|(start, end)| (*start, *end))
            .collect();
        for (start, end) in overlapping {
            self.ranges.remove(&start);
            if start < cut_start {
                self.ranges.insert(start, cut_start);
            }
            if end > cut_end {
                self.ranges.insert(cut_end, end);
            }
        }
    }

    /// Clip the dirty set to `[offset, offset + len)`.
    pub fn intersect(&self, offset: u64, len: u64) -> Vec<DirtyRange> {
        if len == 0 {
            return Vec::new();
        }
        let clip_start = offset;
        let clip_end = offset.saturating_add(len);
        if clip_end <= clip_start {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (start, end) in &self.ranges {
            let lo = (*start).max(clip_start);
            let hi = (*end).min(clip_end);
            if lo < hi {
                out.push(DirtyRange::new(lo, hi - lo));
            }
        }
        out
    }

    /// Whether `[offset, offset + len)` is wholly dirtied.
    pub fn contains(&self, offset: u64, len: u64) -> bool {
        if len == 0 {
            return true;
        }
        let end = offset.saturating_add(len);
        self.ranges.iter().any(|(start, range_end)| *start <= offset && *range_end >= end)
    }

    /// Remove every dirty range.
    pub fn clear(&mut self) {
        self.ranges.clear();
    }
}

/// Stable backend object identity for lease coordination.
/// `qid.vers` is deliberately excluded: it is an object version/generation,
/// not part of the object's identity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct LeaseObjectId {
    /// Backend device id.
    pub dev: u32,
    /// Backend device instance number.
    pub devno: u32,
    /// Backend qid path.
    pub qid_path: u64,
}

impl LeaseObjectId {
    /// Build a full backend object identity.
    pub const fn new(dev: u32, devno: u32, qid_path: u64) -> Self {
        Self { dev, devno, qid_path }
    }

    /// The legacy qid-path identity `(0, 0, qid_path)`.
    pub const fn from_qid_path(qid_path: u64) -> Self {
        Self { dev: 0, devno: 0, qid_path }
    }
}

/// The 64-byte lease record that sits inline in the TPHT.
///
/// The inline reader array mirrors [`ClientSet`]'s `Empty`/`Single`/`Inline`
/// forms; `ROARING` moves the authoritative set to the table's side bitmap
/// and leaves `reader_count` as the total.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseRecord {
    qid_path: u64,
    lease_gen: u64,
    dirty_blocks: u64,
    revoked_start: u32,
    revoked_end: u32,
    target_mode: u8,
    state: u8,
    reader_count: u8,
    flags: u8,
    _reserved: [u8; 4],
    readers: [u32; 4],
    dev: u32,
    devno: u32,
}

const _: () = assert!(core::mem::size_of::<LeaseRecord>() == LEASE_RECORD_LEN);

impl LeaseRecord {
    fn new(object: LeaseObjectId) -> LeaseRecord {
        LeaseRecord {
            qid_path: object.qid_path,
            lease_gen: 1,
            dirty_blocks: 0,
            revoked_start: 0,
            revoked_end: u32::MAX,
            target_mode: LEASE_MODE_READ,
            state: LeaseState::Shared as u8,
            reader_count: 0,
            flags: 0,
            _reserved: [0; 4],
            readers: [0; 4],
            dev: object.dev,
            devno: object.devno,
        }
    }

    /// The full backend object identity.
    pub fn object(&self) -> LeaseObjectId {
        LeaseObjectId::new(self.dev, self.devno, self.qid_path)
    }

    /// The resource path.
    pub fn qid_path(&self) -> u64 {
        self.qid_path
    }

    /// The lease generation (bumped on a fenced timeout and on a grant).
    pub fn lease_gen(&self) -> u64 {
        self.lease_gen
    }

    /// The lease state.
    pub fn state(&self) -> LeaseState {
        LeaseState::from_byte(self.state)
    }

    /// `LEASE_MODE_READ` or `LEASE_MODE_WRITE`.
    pub fn target_mode(&self) -> u8 {
        self.target_mode
    }

    /// The dirty 4 KiB block bitmap (bit `n` = block `n`).
    pub fn dirty_blocks(&self) -> u64 {
        self.dirty_blocks
    }

    /// The revoked block range `[start, end)`.
    pub fn revoked_range(&self) -> (u32, u32) {
        (self.revoked_start, self.revoked_end)
    }

    /// The total reader count.
    pub fn reader_count(&self) -> u8 {
        self.reader_count
    }

    /// Whether the readers live in the side Roaring bitmap.
    pub fn is_roaring(&self) -> bool {
        self.flags & ROARING != 0
    }

    /// The inline reader set, or `None` when the readers spilled to Roaring.
    pub fn inline_readers(&self) -> Option<ClientSet> {
        if self.is_roaring() {
            return None;
        }
        Some(match self.reader_count {
            0 => ClientSet::Empty,
            1 => ClientSet::Single(self.readers[0]),
            2..=4 => ClientSet::Inline {
                count: self.reader_count,
                ids: self.readers,
            },
            _ => ClientSet::Empty,
        })
    }

    fn contains(&self, client_id: u32) -> bool {
        !self.is_roaring() && self.readers[..self.reader_count as usize].contains(&client_id)
    }

    /// Insert one inline reader; returns `true` when the fifth reader needs
    /// the side bitmap.  The caller builds that bitmap from the four inline
    /// ids plus `client_id`.
    fn insert_inline(&mut self, client_id: u32) -> bool {
        if self.contains(client_id) {
            return false;
        }
        if self.reader_count < 4 {
            let used = self.reader_count as usize;
            let at = self.readers[..used].partition_point(|&existing| existing < client_id);
            self.readers.copy_within(at..used, at + 1);
            self.readers[at] = client_id;
            self.reader_count += 1;
            return false;
        }
        self.flags |= ROARING;
        true
    }

    fn set_exclusive(&mut self, writer: u32) {
        self.readers = [writer, 0, 0, 0];
        self.reader_count = 1;
        self.flags = 0;
        self.state = LeaseState::Exclusive as u8;
        self.target_mode = LEASE_MODE_WRITE;
    }

    fn set_shared(&mut self) {
        self.state = LeaseState::Shared as u8;
        self.target_mode = LEASE_MODE_READ;
    }

    fn to_words(&self) -> [u64; 8] {
        let mut words = [0u64; 8];
        words[0] = self.qid_path;
        words[1] = self.lease_gen;
        words[2] = self.dirty_blocks;
        words[3] = self.revoked_start as u64 | (self.revoked_end as u64) << 32;
        words[4] = self.target_mode as u64
            | (self.state as u64) << 8
            | (self.reader_count as u64) << 16
            | (self.flags as u64) << 24;
        words[5] = self.readers[0] as u64 | (self.readers[1] as u64) << 32;
        words[6] = self.readers[2] as u64 | (self.readers[3] as u64) << 32;
        words[7] = self.dev as u64 | (self.devno as u64) << 32;
        words
    }

    fn from_words(words: &[u64; 8]) -> LeaseRecord {
        LeaseRecord {
            qid_path: words[0],
            lease_gen: words[1],
            dirty_blocks: words[2],
            revoked_start: words[3] as u32,
            revoked_end: (words[3] >> 32) as u32,
            target_mode: words[4] as u8,
            state: (words[4] >> 8) as u8,
            reader_count: (words[4] >> 16) as u8,
            flags: (words[4] >> 24) as u8,
            _reserved: [0; 4],
            readers: [
                words[5] as u32,
                (words[5] >> 32) as u32,
                words[6] as u32,
                (words[6] >> 32) as u32,
            ],
            dev: words[7] as u32,
            devno: (words[7] >> 32) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    UpgradeWrite(u32),
    DowngradeRead(u32),
}

/// One in-flight revoke/acknowledgement round.
struct Pending {
    kind: PendingKind,
    targets: BTreeSet<u32>,
    deadline_ms: u64,
    lease_gen: u64,
}

impl Pending {
    fn requester(&self) -> u32 {
        match self.kind {
            PendingKind::UpgradeWrite(client) | PendingKind::DowngradeRead(client) => client,
        }
    }
}

struct Inner<S: TphtStore<8>> {
    shard: FlattenedTphtShard<8, NoProbe, S>,
    /// Stable TPHT storage keys per full backend object identity.
    keys: BTreeMap<LeaseObjectId, u64>,
    key_owners: BTreeMap<u64, LeaseObjectId>,
    roaring: BTreeMap<LeaseObjectId, Box<RoaringBitmap>>,
    pending: BTreeMap<LeaseObjectId, Pending>,
    fenced: BTreeSet<u32>,
    dirty: BTreeMap<LeaseObjectId, DirtyRangeSet>,
    next_tag: u16,
}

/// The result of a shared-read request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadRequest {
    /// The lease was granted immediately at this generation.
    Granted(u64),
    /// A revoke/downgrade round was started; the caller must wait for the
    /// listed targets and then use the new generation.
    Revoke(RevokePlan),
}

/// The revoke request a writer upgrade produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokePlan {
    /// The server callback tag (`0x8000..=0xFFFE`).
    pub tag: u16,
    /// The resource.
    pub qid_path: u64,
    /// The lease generation the writer is taking.
    pub lease_gen: u64,
    /// `LEASE_MODE_WRITE`.
    pub target_mode: u8,
    /// The first revoked 4 KiB block.
    pub revoked_start: u32,
    /// The one-past-last revoked block.
    pub revoked_end: u32,
    /// Exactly the sharers that must acknowledge, never the writer.
    pub clients: Vec<u32>,
}

impl RevokePlan {
    /// The `Tlease_revoke` the server sends on Control: one block range
    /// `start_le[4] end_le[4]` in `block_ranges`.
    pub fn message(&self) -> Msg {
        let mut block_ranges = Vec::with_capacity(8);
        block_ranges.extend_from_slice(&self.revoked_start.to_le_bytes());
        block_ranges.extend_from_slice(&self.revoked_end.to_le_bytes());
        Msg::TleaseRevoke {
            qid_path: self.qid_path,
            lease_gen: self.lease_gen,
            target_mode: self.target_mode,
            num_blocks: 1,
            block_ranges,
        }
    }
}

/// The result of a deadline expiry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeoutFence {
    /// The resource.
    pub qid_path: u64,
    /// The generation after the timeout bump.
    pub lease_gen: u64,
    /// The writer that was waiting.
    pub writer: u32,
    /// The unresponsive clients, and only them.
    pub fenced: Vec<u32>,
}

/// The distributed lease table.
pub struct LeaseTable<S: TphtStore<8>> {
    inner: Lock<Inner<S>>,
}

impl<S: TphtStore<8>> LeaseTable<S> {
    /// Build a table for `blocks` TPHT home blocks.
    pub fn new(blocks: usize) -> Result<LeaseTable<S>, LeaseError> {
        let shard =
            FlattenedTphtShard::<8, NoProbe, S>::new(blocks).map_err(LeaseError::Table)?;
        Ok(LeaseTable {
            inner: Lock::new_ranked(
                "lease-table",
                LockRank::DevMid,
                Inner {
                    shard,
                    keys: BTreeMap::new(),
                    key_owners: BTreeMap::new(),
                    roaring: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    fenced: BTreeSet::new(),
                    dirty: BTreeMap::new(),
                    next_tag: 0,
                },
            ),
        })
    }

    /// A reader joins `qid` (`(0, 0, qid)`); returns the lease generation.
    pub fn acquire_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<u64, LeaseError> {
        self.acquire_read_object(LeaseObjectId::from_qid_path(qid), client_id, now_ms)
    }

    /// A reader joins a full backend object identity.
    pub fn acquire_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        _now_ms: u64,
    ) -> Result<u64, LeaseError> {
        if client_id == 0 {
            return Err(LeaseError::Conflict);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner.fenced.contains(&client_id) {
            return Err(LeaseError::Fenced);
        }
        let mut record = inner.load(object).unwrap_or_else(|| LeaseRecord::new(object));
        if record.state() == LeaseState::Exclusive && !inner.contains(&record, client_id) {
            return Err(LeaseError::Conflict);
        }
        if record.state() == LeaseState::Revoking && !inner.contains(&record, client_id) {
            return Err(LeaseError::Conflict);
        }
        if record.reader_count == 0 && !record.is_roaring() {
            record.set_shared();
        }
        inner.add_reader(&mut record, client_id);
        inner.store(&record)?;
        Ok(record.lease_gen)
    }

    /// Request shared read access for `qid` (`(0, 0, qid)`).
    pub fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<ReadRequest, LeaseError> {
        self.request_read_object(LeaseObjectId::from_qid_path(qid), client_id, now_ms)
    }

    /// Request shared read access, revoking/downgrading an exclusive owner
    /// when another client holds the lease.
    pub fn request_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<ReadRequest, LeaseError> {
        if client_id == 0 {
            return Err(LeaseError::Conflict);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner.fenced.contains(&client_id) {
            return Err(LeaseError::Fenced);
        }
        let Some(mut record) = inner.load(object) else {
            let mut fresh = LeaseRecord::new(object);
            fresh.set_shared();
            inner.add_reader(&mut fresh, client_id);
            inner.store(&fresh)?;
            return Ok(ReadRequest::Granted(fresh.lease_gen));
        };
        match record.state() {
            LeaseState::Exclusive => {
                if inner.contains(&record, client_id) {
                    return Ok(ReadRequest::Granted(record.lease_gen));
                }
                let owners = inner.client_ids(&record);
                let Some(_owner) = owners.first().copied() else {
                    record.set_shared();
                    inner.add_reader(&mut record, client_id);
                    inner.store(&record)?;
                    return Ok(ReadRequest::Granted(record.lease_gen));
                };
                let tag = inner.alloc_tag();
                let pending = Pending {
                    kind: PendingKind::DowngradeRead(client_id),
                    targets: owners.iter().copied().collect(),
                    deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
                    lease_gen: record.lease_gen,
                };
                let plan = RevokePlan {
                    tag,
                    qid_path: object.qid_path,
                    lease_gen: record.lease_gen,
                    target_mode: LEASE_MODE_READ,
                    revoked_start: 0,
                    revoked_end: u32::MAX,
                    clients: owners,
                };
                record.state = LeaseState::Revoking as u8;
                record.target_mode = LEASE_MODE_READ;
                inner.pending.insert(object, pending);
                inner.store(&record)?;
                Ok(ReadRequest::Revoke(plan))
            }
            LeaseState::Shared => {
                if inner.contains(&record, client_id) {
                    return Ok(ReadRequest::Granted(record.lease_gen));
                }
                inner.add_reader(&mut record, client_id);
                inner.store(&record)?;
                Ok(ReadRequest::Granted(record.lease_gen))
            }
            LeaseState::Revoking => {
                if inner.contains(&record, client_id) {
                    Ok(ReadRequest::Granted(record.lease_gen))
                } else {
                    Err(LeaseError::Conflict)
                }
            }
            LeaseState::Free => {
                record.set_shared();
                inner.add_reader(&mut record, client_id);
                inner.store(&record)?;
                Ok(ReadRequest::Granted(record.lease_gen))
            }
        }
    }

    /// A writer asks for `qid` (`(0, 0, qid)`).
    pub fn upgrade_write(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<RevokePlan>, LeaseError> {
        self.upgrade_write_object(LeaseObjectId::from_qid_path(qid), client_id, now_ms)
    }

    /// A writer asks for a full backend object identity. `Some(plan)` means
    /// the caller must send the revoke and wait for the acks; `None` means the
    /// lease is already exclusive to the writer.
    pub fn upgrade_write_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<RevokePlan>, LeaseError> {
        if client_id == 0 {
            return Err(LeaseError::Conflict);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner.fenced.contains(&client_id) {
            return Err(LeaseError::Fenced);
        }
        let Some(mut record) = inner.load(object) else {
            let mut fresh = LeaseRecord::new(object);
            fresh.set_exclusive(client_id);
            inner.store(&fresh)?;
            return Ok(None);
        };
        if record.state() == LeaseState::Exclusive {
            if inner.contains(&record, client_id) {
                return Ok(None);
            }
            let owners = inner.client_ids(&record);
            if owners.is_empty() {
                record.set_exclusive(client_id);
                inner.store(&record)?;
                return Ok(None);
            }
            let tag = inner.alloc_tag();
            let pending = Pending {
                kind: PendingKind::UpgradeWrite(client_id),
                targets: owners.iter().copied().collect(),
                deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
                lease_gen: record.lease_gen,
            };
            let plan = RevokePlan {
                tag,
                qid_path: object.qid_path,
                lease_gen: record.lease_gen,
                target_mode: LEASE_MODE_WRITE,
                revoked_start: 0,
                revoked_end: u32::MAX,
                clients: owners,
            };
            record.state = LeaseState::Revoking as u8;
            record.target_mode = LEASE_MODE_WRITE;
            inner.pending.insert(object, pending);
            inner.store(&record)?;
            return Ok(Some(plan));
        }
        if record.state() == LeaseState::Revoking {
            return if inner.pending.get(&object).is_some_and(|pending| {
                pending.kind == PendingKind::UpgradeWrite(client_id)
            }) {
                Ok(None)
            } else {
                Err(LeaseError::Conflict)
            };
        }
        let sharers: Vec<u32> =
            inner.client_ids(&record).into_iter().filter(|id| *id != client_id).collect();
        if sharers.is_empty() {
            record.set_exclusive(client_id);
            inner.roaring.remove(&object);
            inner.store(&record)?;
            return Ok(None);
        }
        record.state = LeaseState::Revoking as u8;
        record.target_mode = LEASE_MODE_WRITE;
        let tag = inner.alloc_tag();
        let (revoked_start, revoked_end) = (0, u32::MAX);
        let pending = Pending {
            kind: PendingKind::UpgradeWrite(client_id),
            targets: sharers.iter().copied().collect(),
            deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
            lease_gen: record.lease_gen,
        };
        let plan = RevokePlan {
            tag,
            qid_path: object.qid_path,
            lease_gen: record.lease_gen,
            target_mode: LEASE_MODE_WRITE,
            revoked_start,
            revoked_end,
            clients: sharers,
        };
        inner.pending.insert(object, pending);
        inner.store(&record)?;
        Ok(Some(plan))
    }

    /// Policy-driven write-to-read downgrade of an exclusive write lease.
    /// The object transitions to shared read only after the writer
    /// acknowledges; a timeout fences only the silent writer.
    pub fn downgrade_write(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<RevokePlan>, LeaseError> {
        if client_id == 0 {
            return Err(LeaseError::Conflict);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner.fenced.contains(&client_id) {
            return Err(LeaseError::Fenced);
        }
        let Some(mut record) = inner.load(object) else {
            return Ok(None);
        };
        match record.state() {
            LeaseState::Shared | LeaseState::Free => Ok(None),
            LeaseState::Revoking => Err(LeaseError::Conflict),
            LeaseState::Exclusive => {
                let owners = inner.client_ids(&record);
                if owners.is_empty() {
                    record.set_shared();
                    inner.add_reader(&mut record, client_id);
                    inner.store(&record)?;
                    return Ok(None);
                }
                if !owners.contains(&client_id) {
                    return Err(LeaseError::Permission);
                }
                let tag = inner.alloc_tag();
                let pending = Pending {
                    kind: PendingKind::DowngradeRead(client_id),
                    targets: owners.iter().copied().collect(),
                    deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
                    lease_gen: record.lease_gen,
                };
                let plan = RevokePlan {
                    tag,
                    qid_path: object.qid_path,
                    lease_gen: record.lease_gen,
                    target_mode: LEASE_MODE_READ,
                    revoked_start: 0,
                    revoked_end: u32::MAX,
                    clients: owners,
                };
                record.state = LeaseState::Revoking as u8;
                record.target_mode = LEASE_MODE_READ;
                inner.pending.insert(object, pending);
                inner.store(&record)?;
                Ok(Some(plan))
            }
        }
    }

    /// Table-level alias for [`Self::downgrade_write`].
    pub fn request_downgrade_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<RevokePlan>, LeaseError> {
        self.downgrade_write(object, client_id, now_ms)
    }

    fn acknowledge_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: Option<u64>,
        status: u8,
    ) -> Result<bool, LeaseError> {
        if status != LEASE_ACK_ACCEPTED {
            return Err(LeaseError::Invalid);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let Some(pending) = inner.pending.get(&object) else {
            return Err(LeaseError::NotFound);
        };
        if lease_gen.is_some_and(|generation| generation != pending.lease_gen) {
            return Err(LeaseError::Stale);
        }
        if !pending.targets.contains(&client_id) {
            return Err(LeaseError::Conflict);
        }
        let complete = {
            let pending = inner.pending.get_mut(&object).expect("pending exists");
            pending.targets.remove(&client_id);
            pending.targets.is_empty()
        };
        if !complete {
            return Ok(false);
        }
        let pending = inner.pending.remove(&object).expect("pending exists");
        inner.complete_pending(object, pending)?;
        Ok(true)
    }

    /// One legacy `Rlease_ack` for `qid` (`(0, 0, qid)`).
    pub fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        self.on_revoke_ack_object(LeaseObjectId::from_qid_path(qid), client_id)
    }

    /// Object-scoped legacy `Rlease_ack`; `true` when granted.
    pub fn on_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<bool, LeaseError> {
        self.acknowledge_object(object, client_id, None, LEASE_ACK_ACCEPTED)
    }

    /// Generation- and status-validated `Rlease_ack` for `qid` (`(0, 0, qid)`).
    pub fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.validate_revoke_ack_object(
            LeaseObjectId::from_qid_path(qid),
            client_id,
            lease_gen,
            status,
        )
    }

    /// Object-scoped generation- and status-validated `Rlease_ack`.
    pub fn validate_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.acknowledge_object(object, client_id, Some(lease_gen), status)
    }

    /// Expire every revoke deadline at `now_ms`; only the silent clients are
    /// fenced, and every requester is unblocked with a bumped generation.
    pub fn poll_timeouts(&self, now_ms: u64) -> Vec<TimeoutFence> {
        self.poll_timeouts_objects(now_ms)
            .into_iter()
            .map(|(_, fence)| fence)
            .collect()
    }

    fn poll_timeouts_objects(&self, now_ms: u64) -> Vec<(LeaseObjectId, TimeoutFence)> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let due: Vec<LeaseObjectId> = inner
            .pending
            .iter()
            .filter(|(_, pending)| now_ms >= pending.deadline_ms)
            .map(|(object, _)| *object)
            .collect();
        let mut fences = Vec::with_capacity(due.len());
        for object in due {
            let Some(pending) = inner.pending.remove(&object) else { continue };
            let fenced: Vec<u32> = pending.targets.iter().copied().collect();
            inner.fenced.extend(fenced.iter().copied());
            let requester = pending.requester();
            let applied = match pending.kind {
                PendingKind::UpgradeWrite(writer) => inner.grant(object, writer),
                PendingKind::DowngradeRead(reader) => {
                    inner.downgrade_timeout(object, reader, &fenced)
                }
            };
            if applied.is_err() {
                continue;
            }
            let lease_gen = inner.load(object).map_or(0, |record| record.lease_gen);
            fences.push((
                object,
                TimeoutFence {
                    qid_path: object.qid_path,
                    lease_gen,
                    writer: requester,
                    fenced,
                },
            ));
        }
        fences
    }

    /// Validate a fenced write/Tsync against `qid` (`(0, 0, qid)`).
    pub fn check_fence(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.check_fence_object(
            LeaseObjectId::from_qid_path(qid),
            client_id,
            lease_gen,
            write,
        )
    }

    /// Alias for [`Self::check_fence_object`].
    pub fn validate_fence_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.check_fence_object(object, client_id, lease_gen, write)
    }

    /// Validate a fenced write/Tsync against the authoritative table state.
    pub fn check_fence_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        if client_id == 0 {
            return Err(LeaseError::Permission);
        }
        let node = LockNode::new();
        let inner = self.inner.lock(&node);
        if inner.fenced.contains(&client_id) {
            return Err(LeaseError::Fenced);
        }
        let Some(record) = inner.load(object) else {
            return if lease_gen == 0 { Ok(()) } else { Err(LeaseError::Stale) };
        };
        if lease_gen < record.lease_gen {
            return Err(LeaseError::Stale);
        }
        if lease_gen > record.lease_gen {
            return Err(LeaseError::Invalid);
        }
        match record.state() {
            LeaseState::Exclusive => {
                if inner.contains(&record, client_id) {
                    Ok(())
                } else {
                    Err(LeaseError::Permission)
                }
            }
            LeaseState::Shared => {
                if write || !inner.contains(&record, client_id) {
                    Err(LeaseError::Permission)
                } else {
                    Ok(())
                }
            }
            LeaseState::Revoking => {
                if !write && inner.contains(&record, client_id) {
                    Ok(())
                } else {
                    Err(LeaseError::Conflict)
                }
            }
            LeaseState::Free => Err(LeaseError::Permission),
        }
    }

    /// The current generation for `qid` (`(0, 0, qid)`), when a lease exists.
    pub fn lease_generation(&self, qid: u64) -> Option<u64> {
        self.lease_generation_object(LeaseObjectId::from_qid_path(qid))
    }

    /// The current generation for a full backend object identity.
    pub fn lease_generation_object(&self, object: LeaseObjectId) -> Option<u64> {
        let node = LockNode::new();
        self.inner.lock(&node).load(object).map(|record| record.lease_gen)
    }

    /// Mark `[offset, offset + len)` dirty for `qid` (`(0, 0, qid)`).
    pub fn mark_dirty_range(&self, qid: u64, offset: u64, len: u64) -> bool {
        self.mark_dirty_range_object(LeaseObjectId::from_qid_path(qid), offset, len)
    }

    /// Mark `[offset, offset + len)` dirty for a full backend object identity.
    pub fn mark_dirty_range_object(
        &self,
        object: LeaseObjectId,
        offset: u64,
        len: u64,
    ) -> bool {
        if len == 0 {
            return false;
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let set = inner.dirty.entry(object).or_default();
        let changed = set.insert(offset, len);
        let summary = dirty_summary(set);
        if let Some(mut record) = inner.load(object) {
            record.dirty_blocks = summary;
            let _ = inner.store(&record);
        }
        changed
    }

    /// Snapshot the complete dirty byte ranges of `qid` (`(0, 0, qid)`).
    pub fn dirty_ranges(&self, qid: u64) -> Vec<DirtyRange> {
        self.dirty_ranges_object(LeaseObjectId::from_qid_path(qid))
    }

    /// Snapshot the complete dirty byte ranges of a full object identity.
    pub fn dirty_ranges_object(&self, object: LeaseObjectId) -> Vec<DirtyRange> {
        let node = LockNode::new();
        self.inner
            .lock(&node)
            .dirty
            .get(&object)
            .map(DirtyRangeSet::snapshot)
            .unwrap_or_default()
    }

    /// Clear all dirty ranges of `qid` (`(0, 0, qid)`).
    pub fn clear_dirty(&self, qid: u64) {
        self.clear_dirty_object(LeaseObjectId::from_qid_path(qid));
    }

    /// Clear all dirty ranges of a full backend object identity.
    pub fn clear_dirty_object(&self, object: LeaseObjectId) {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        inner.dirty.remove(&object);
        if let Some(mut record) = inner.load(object) {
            record.dirty_blocks = 0;
            let _ = inner.store(&record);
        }
    }

    /// Whether `client_id` is fenced at the server.
    pub fn is_client_fenced(&self, client_id: u32) -> bool {
        let node = LockNode::new();
        self.inner.lock(&node).fenced.contains(&client_id)
    }

    /// The reader/writer set of `qid` (`(0, 0, qid)`), including Roaring spill.
    pub fn readers(&self, qid: u64) -> Option<ClientSet> {
        self.readers_object(LeaseObjectId::from_qid_path(qid))
    }

    /// The reader/writer set of a full backend object identity.
    pub fn readers_object(&self, object: LeaseObjectId) -> Option<ClientSet> {
        let node = LockNode::new();
        let inner = self.inner.lock(&node);
        let record = inner.load(object)?;
        if record.is_roaring() {
            inner.roaring.get(&object).cloned().map(ClientSet::Roaring)
        } else {
            record.inline_readers()
        }
    }

    /// The stored record for `qid` (`(0, 0, qid)`).
    pub fn record(&self, qid: u64) -> Option<LeaseRecord> {
        self.record_object(LeaseObjectId::from_qid_path(qid))
    }

    /// The stored record for a full backend object identity.
    pub fn record_object(&self, object: LeaseObjectId) -> Option<LeaseRecord> {
        let node = LockNode::new();
        self.inner.lock(&node).load(object)
    }

    /// A client releases its hold on `qid` (`(0, 0, qid)`).
    pub fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        self.release_object(LeaseObjectId::from_qid_path(qid), client_id)
    }

    /// A client releases its hold on a full backend object identity; the
    /// last release drops the record.
    pub fn release_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<(), LeaseError> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner
            .pending
            .get(&object)
            .is_some_and(|pending| pending.targets.contains(&client_id))
        {
            drop(inner);
            let _ = self.on_revoke_ack_object(object, client_id)?;
            return Ok(());
        }
        let Some(mut record) = inner.load(object) else { return Err(LeaseError::NotFound) };
        let empty = if record.is_roaring() {
            if let Some(bitmap) = inner.roaring.get_mut(&object) {
                let _ = bitmap.remove(client_id);
                let remaining = bitmap.len();
                record.reader_count = remaining.min(u8::MAX as u64) as u8;
                remaining == 0
            } else {
                true
            }
        } else if record.contains(client_id) {
            let used = record.reader_count as usize;
            let at = record.readers[..used]
                .iter()
                .position(|id| *id == client_id)
                .ok_or(LeaseError::NotFound)?;
            record.readers.copy_within(at + 1..used, at);
            record.readers[used - 1] = 0;
            record.reader_count -= 1;
            record.reader_count == 0
        } else {
            record.reader_count == 0
        };
        if empty {
            inner.remove_record(object);
            inner.roaring.remove(&object);
        } else {
            inner.store(&record)?;
        }
        Ok(())
    }
}

/// A per-client Control sender the lease hub drives.  The server installs
/// one per pooled connection; the sink seals the `Tlease_revoke` on
/// `MeshLane::Control` and writes it to that connection.
pub trait LeaseControl: Send + Sync {
    /// Send one revoke on Control; the callback tag is the frame's tag.
    fn send_revoke(&self, tag: u16, message: &Msg) -> Result<(), LeaseError>;
}

/// A writer waiting for its revoke acks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseWait {
    /// The resource.
    pub qid_path: u64,
    /// The waiting writer.
    pub writer: u32,
    /// The lease generation the writer observed.
    pub lease_gen: u64,
    /// The absolute `Rlease_ack` deadline.
    pub deadline_ms: u64,
}

/// The result of a broker shared-read request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseReadGrant {
    /// The generation observed now (or the pre-revoke generation when
    /// `wait` is present).
    pub lease_gen: u64,
    /// A revoke/downgrade wait the caller must resolve before using the
    /// lease.
    pub wait: Option<LeaseWait>,
}

/// The shared lease coordinator: one `LeaseTable` across every pooled
/// connection plus the per-client Control sinks that deliver revokes.
pub struct LeaseHub<S: TphtStore<8>> {
    table: LeaseTable<S>,
    controls: Lock<BTreeMap<u32, Arc<dyn LeaseControl>>>,
    wait_objects: Lock<BTreeMap<(u64, u32, u64, u64), LeaseObjectId>>,
}

impl<S: TphtStore<8>> LeaseHub<S> {
    /// Wrap a lease table.
    pub fn new(table: LeaseTable<S>) -> LeaseHub<S> {
        LeaseHub {
            table,
            controls: Lock::new("lease-hub", BTreeMap::new()),
            wait_objects: Lock::new("lease-hub-waits", BTreeMap::new()),
        }
    }

    /// The underlying table.
    pub fn table(&self) -> &LeaseTable<S> {
        &self.table
    }

    /// Install a pooled connection's Control sink.
    pub fn register(&self, client_id: u32, control: Arc<dyn LeaseControl>) {
        let node = LockNode::new();
        self.controls.lock(&node).insert(client_id, control);
    }

    /// Remove a closed connection's sink.
    pub fn deregister(&self, client_id: u32) {
        let node = LockNode::new();
        let _ = self.controls.lock(&node).remove(&client_id);
    }

    /// A read open joins `qid` (`(0, 0, qid)`) and returns its generation.
    pub fn acquire_read(&self, qid: u64, client_id: u32, now_ms: u64) -> Result<u64, LeaseError> {
        self.acquire_read_object(LeaseObjectId::from_qid_path(qid), client_id, now_ms)
    }

    /// A read open joins a full backend object identity.
    pub fn acquire_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<u64, LeaseError> {
        self.table.acquire_read_object(object, client_id, now_ms)
    }

    fn wait_key(wait: &LeaseWait) -> (u64, u32, u64, u64) {
        (wait.qid_path, wait.writer, wait.lease_gen, wait.deadline_ms)
    }

    fn fanout(
        &self,
        object: LeaseObjectId,
        requester: u32,
        plan: RevokePlan,
        now_ms: u64,
    ) -> LeaseWait {
        let message = plan.message();
        let controls: Vec<Arc<dyn LeaseControl>> = {
            let node = LockNode::new();
            let map = self.controls.lock(&node);
            plan.clients.iter().filter_map(|client| map.get(client).cloned()).collect()
        };
        for control in controls {
            let _ = control.send_revoke(plan.tag, &message);
        }
        let wait = LeaseWait {
            qid_path: object.qid_path,
            writer: requester,
            lease_gen: plan.lease_gen,
            deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
        };
        let node = LockNode::new();
        self.wait_objects.lock(&node).insert(Self::wait_key(&wait), object);
        wait
    }

    fn forget_wait(&self, wait: &LeaseWait, object: LeaseObjectId) {
        let key = Self::wait_key(wait);
        let node = LockNode::new();
        let mut waits = self.wait_objects.lock(&node);
        if waits.get(&key) == Some(&object) {
            waits.remove(&key);
        }
    }

    fn resolve_wait_object(&self, wait: &LeaseWait) -> LeaseObjectId {
        let node = LockNode::new();
        self.wait_objects
            .lock(&node)
            .get(&Self::wait_key(wait))
            .copied()
            .unwrap_or_else(|| LeaseObjectId::from_qid_path(wait.qid_path))
    }

    /// Request shared read access for `qid` (`(0, 0, qid)`).
    pub fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        self.request_read_object(LeaseObjectId::from_qid_path(qid), client_id, now_ms)
    }

    /// Request shared read access, revoking/downgrading an exclusive owner
    /// when needed.
    pub fn request_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        match self.table.request_read_object(object, client_id, now_ms)? {
            ReadRequest::Granted(lease_gen) => Ok(LeaseReadGrant { lease_gen, wait: None }),
            ReadRequest::Revoke(plan) => {
                let wait = self.fanout(object, client_id, plan, now_ms);
                Ok(LeaseReadGrant { lease_gen: wait.lease_gen, wait: Some(wait) })
            }
        }
    }

    /// A write open asks for `qid` (`(0, 0, qid)`).
    pub fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.request_write_object(LeaseObjectId::from_qid_path(qid), writer, now_ms)
    }

    /// A write open asks for a full backend object identity. `Some(wait)` means
    /// the revoke frames were sent to exactly `sharers \ {writer}` and the
    /// caller must wait before replying; `None` means the writer already owns
    /// the lease.
    pub fn request_write_object(
        &self,
        object: LeaseObjectId,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        let Some(plan) = self.table.upgrade_write_object(object, writer, now_ms)? else {
            return Ok(None);
        };
        Ok(Some(self.fanout(object, writer, plan, now_ms)))
    }

    /// Policy-driven write-to-read downgrade for a full backend object.
    pub fn request_downgrade_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        let Some(plan) = self.table.downgrade_write(object, client_id, now_ms)? else {
            return Ok(None);
        };
        Ok(Some(self.fanout(object, client_id, plan, now_ms)))
    }

    /// Block until the requester is granted or the 5 s deadline fences the
    /// silent targets.
    pub fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        let object = self.resolve_wait_object(wait);
        self.wait_for(object, wait, now)
    }

    /// Object-scoped bounded wait.
    pub fn wait_object(
        &self,
        object: LeaseObjectId,
        wait: &LeaseWait,
        now: &dyn Fn() -> u64,
    ) -> Result<u64, LeaseError> {
        self.wait_for(object, wait, now)
    }

    fn wait_for(
        &self,
        object: LeaseObjectId,
        wait: &LeaseWait,
        now: &dyn Fn() -> u64,
    ) -> Result<u64, LeaseError> {
        loop {
            if let Some(record) = self.table.record_object(object) {
                if record.lease_gen != wait.lease_gen {
                    self.forget_wait(wait, object);
                    return Ok(record.lease_gen);
                }
                if record.state() == LeaseState::Exclusive
                    && record.contains(wait.writer)
                {
                    self.forget_wait(wait, object);
                    return Ok(record.lease_gen);
                }
                if record.state() == LeaseState::Shared && record.contains(wait.writer) {
                    self.forget_wait(wait, object);
                    return Ok(record.lease_gen);
                }
            }
            let now_ms = now();
            let fences = self.table.poll_timeouts_objects(now_ms);
            if let Some((_, fence)) = fences.iter().find(|(id, _)| *id == object) {
                self.forget_wait(wait, object);
                return Ok(fence.lease_gen);
            }
            if now_ms >= wait.deadline_ms {
                // A coarse clock may already be past the deadline without a
                // tick landing inside the window; force it deterministically.
                let fences = self.table.poll_timeouts_objects(wait.deadline_ms);
                if let Some((_, fence)) = fences.iter().find(|(id, _)| *id == object) {
                    self.forget_wait(wait, object);
                    return Ok(fence.lease_gen);
                }
            }
            wait_once();
        }
    }

    /// Route one `Rlease_ack` for `qid` (`(0, 0, qid)`).
    pub fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        self.on_revoke_ack_object(LeaseObjectId::from_qid_path(qid), client_id)
    }

    /// Object-scoped legacy `Rlease_ack`.
    pub fn on_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<bool, LeaseError> {
        self.table.on_revoke_ack_object(object, client_id)
    }

    /// Route a generation/status-validated `Rlease_ack` for `qid`.
    pub fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.validate_revoke_ack_object(
            LeaseObjectId::from_qid_path(qid),
            client_id,
            lease_gen,
            status,
        )
    }

    /// Object-scoped generation/status-validated `Rlease_ack`.
    pub fn validate_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.table.validate_revoke_ack_object(object, client_id, lease_gen, status)
    }

    /// Validate a fenced write/Tsync against `qid`.
    pub fn validate_fence(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.validate_fence_object(
            LeaseObjectId::from_qid_path(qid),
            client_id,
            lease_gen,
            write,
        )
    }

    /// Validate a fenced write/Tsync against a full backend object identity.
    pub fn validate_fence_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.table.check_fence_object(object, client_id, lease_gen, write)
    }

    /// The current lease generation of `qid`.
    pub fn lease_generation(&self, qid: u64) -> Option<u64> {
        self.lease_generation_object(LeaseObjectId::from_qid_path(qid))
    }

    /// The current lease generation of a full backend object identity.
    pub fn lease_generation_object(&self, object: LeaseObjectId) -> Option<u64> {
        self.table.lease_generation_object(object)
    }

    /// Release a client's hold on `qid`.
    pub fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        self.release_object(LeaseObjectId::from_qid_path(qid), client_id)
    }

    /// Release a client's hold on a full backend object identity.
    pub fn release_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<(), LeaseError> {
        self.table.release_object(object, client_id)
    }

    /// The fenced-client set.
    pub fn is_client_fenced(&self, client_id: u32) -> bool {
        self.table.is_client_fenced(client_id)
    }
}

/// The type-erased lease surface an `ExportSession` drives (the table is
/// generic over its frame/boxed store).
pub trait LeaseBroker: Send + Sync {
    /// A read open joins `qid`.
    fn acquire_read(&self, qid: u64, client_id: u32, now_ms: u64) -> Result<u64, LeaseError>;
    /// A read open joins a full backend object identity.
    fn acquire_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<u64, LeaseError> {
        self.acquire_read(object.qid_path, client_id, now_ms)
    }
    /// Request shared read access, possibly initiating an exclusive-owner
    /// downgrade.  Default preserves the legacy acquire-read behavior.
    fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        self.acquire_read(qid, client_id, now_ms)
            .map(|lease_gen| LeaseReadGrant { lease_gen, wait: None })
    }
    /// Object-scoped shared read request.
    fn request_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        self.request_read(object.qid_path, client_id, now_ms)
    }
    /// A write open requests the revoke; `Some` means the caller must wait.
    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError>;
    /// Object-scoped write open/upgrade request.
    fn request_write_object(
        &self,
        object: LeaseObjectId,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.request_write(object.qid_path, writer, now_ms)
    }
    /// Policy-driven write-to-read downgrade for a full backend object.
    /// Legacy mocks that do not implement leases return `Ok(None)`.
    fn request_downgrade_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        let _ = (object, client_id, now_ms);
        Ok(None)
    }
    /// Alias for [`Self::request_downgrade_object`].
    fn request_downgrade(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.request_downgrade_object(object, client_id, now_ms)
    }
    /// Block until the writer is granted or the deadline fences the silent
    /// sharers.
    fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError>;
    /// Object-scoped bounded wait.
    fn wait_object(
        &self,
        object: LeaseObjectId,
        wait: &LeaseWait,
        now: &dyn Fn() -> u64,
    ) -> Result<u64, LeaseError> {
        let _ = object;
        self.wait(wait, now)
    }
    /// Route one `Rlease_ack`.
    fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError>;
    /// Object-scoped legacy `Rlease_ack`.
    fn on_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<bool, LeaseError> {
        self.on_revoke_ack(object.qid_path, client_id)
    }
    /// Route a generation/status-validated `Rlease_ack`.
    fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        if status != LEASE_ACK_ACCEPTED {
            return Err(LeaseError::Invalid);
        }
        let _ = lease_gen;
        self.on_revoke_ack(qid, client_id)
    }
    /// Object-scoped generation/status-validated `Rlease_ack`.
    fn validate_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.validate_revoke_ack(object.qid_path, client_id, lease_gen, status)
    }
    /// Validate a fenced write/Tsync generation and owner.
    fn validate_fence(
        &self,
        _qid: u64,
        _client_id: u32,
        _lease_gen: u64,
        _write: bool,
    ) -> Result<(), LeaseError> {
        Ok(())
    }
    /// Object-scoped fenced write/Tsync validation.
    fn validate_fence_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.validate_fence(object.qid_path, client_id, lease_gen, write)
    }
    /// The current lease generation of `qid`, when known.
    fn lease_generation(&self, _qid: u64) -> Option<u64> {
        None
    }
    /// The current lease generation of a full backend object identity.
    fn lease_generation_object(&self, object: LeaseObjectId) -> Option<u64> {
        self.lease_generation(object.qid_path)
    }
    /// Release a client's hold.
    fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError>;
    /// Release a client's hold on a full backend object identity.
    fn release_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<(), LeaseError> {
        self.release(object.qid_path, client_id)
    }
    /// Whether the client is fenced at this server epoch.
    fn is_client_fenced(&self, client_id: u32) -> bool;
    /// Install a pooled connection's Control sink.
    fn register(&self, client_id: u32, control: Arc<dyn LeaseControl>);
    /// Remove a closed connection's sink.
    fn deregister(&self, client_id: u32);
}

impl<S: TphtStore<8>> LeaseBroker for LeaseHub<S> {
    fn acquire_read(&self, qid: u64, client_id: u32, now_ms: u64) -> Result<u64, LeaseError> {
        LeaseHub::acquire_read(self, qid, client_id, now_ms)
    }

    fn acquire_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<u64, LeaseError> {
        LeaseHub::acquire_read_object(self, object, client_id, now_ms)
    }

    fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        LeaseHub::request_read(self, qid, client_id, now_ms)
    }

    fn request_read_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        LeaseHub::request_read_object(self, object, client_id, now_ms)
    }

    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        LeaseHub::request_write(self, qid, writer, now_ms)
    }

    fn request_write_object(
        &self,
        object: LeaseObjectId,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        LeaseHub::request_write_object(self, object, writer, now_ms)
    }

    fn request_downgrade_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        LeaseHub::request_downgrade_object(self, object, client_id, now_ms)
    }

    fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        LeaseHub::wait(self, wait, now)
    }

    fn wait_object(
        &self,
        object: LeaseObjectId,
        wait: &LeaseWait,
        now: &dyn Fn() -> u64,
    ) -> Result<u64, LeaseError> {
        LeaseHub::wait_object(self, object, wait, now)
    }

    fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        LeaseHub::on_revoke_ack(self, qid, client_id)
    }

    fn on_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<bool, LeaseError> {
        LeaseHub::on_revoke_ack_object(self, object, client_id)
    }

    fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        LeaseHub::validate_revoke_ack(self, qid, client_id, lease_gen, status)
    }

    fn validate_revoke_ack_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        LeaseHub::validate_revoke_ack_object(self, object, client_id, lease_gen, status)
    }

    fn validate_fence(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        LeaseHub::validate_fence(self, qid, client_id, lease_gen, write)
    }

    fn validate_fence_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        LeaseHub::validate_fence_object(self, object, client_id, lease_gen, write)
    }

    fn lease_generation(&self, qid: u64) -> Option<u64> {
        LeaseHub::lease_generation(self, qid)
    }

    fn lease_generation_object(&self, object: LeaseObjectId) -> Option<u64> {
        LeaseHub::lease_generation_object(self, object)
    }

    fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        LeaseHub::release(self, qid, client_id)
    }

    fn release_object(
        &self,
        object: LeaseObjectId,
        client_id: u32,
    ) -> Result<(), LeaseError> {
        LeaseHub::release_object(self, object, client_id)
    }

    fn is_client_fenced(&self, client_id: u32) -> bool {
        LeaseHub::is_client_fenced(self, client_id)
    }

    fn register(&self, client_id: u32, control: Arc<dyn LeaseControl>) {
        LeaseHub::register(self, client_id, control)
    }

    fn deregister(&self, client_id: u32) {
        LeaseHub::deregister(self, client_id)
    }
}

/// Maximum distinct lease domains retained process-wide.
pub const MAX_LEASE_DOMAINS: usize = 16;

struct LeaseDomainRegistry {
    entries: Vec<(ServingAuthorityKey, Arc<dyn LeaseBroker>)>,
}

static LEASE_DOMAINS: Lock<LeaseDomainRegistry> =
    Lock::new("lease-domain-hubs", LeaseDomainRegistry { entries: Vec::new() });

/// Retain one hub per lease domain `(domain, issuer_id)`. Repeated calls for
/// the same domain return the same hub; the bounded registry never evicts or
/// resets an entry. `make` is invoked at most once per retained domain.
pub fn retain_domain_hub(
    key: ServingAuthorityKey,
    make: impl FnOnce() -> crate::Result<Arc<dyn LeaseBroker>>,
) -> crate::Result<Arc<dyn LeaseBroker>> {
    let node = LockNode::new();
    let mut registry = LEASE_DOMAINS.lock(&node);
    if let Some((_, hub)) = registry.entries.iter().find(|(entry, _)| *entry == key) {
        return Ok(Arc::clone(hub));
    }
    if registry.entries.len() >= MAX_LEASE_DOMAINS {
        return Err("lease domain registry full");
    }
    let hub = make()?;
    registry.entries.push((key, Arc::clone(&hub)));
    Ok(hub)
}

/// Look up an already retained domain hub without creating one.
pub fn domain_hub(key: ServingAuthorityKey) -> Option<Arc<dyn LeaseBroker>> {
    let node = LockNode::new();
    let registry = LEASE_DOMAINS.lock(&node);
    registry
        .entries
        .iter()
        .find(|(entry, _)| *entry == key)
        .map(|(_, hub)| Arc::clone(hub))
}

/// Number of retained lease domains (diagnostic/tests).
pub fn lease_domain_count() -> usize {
    let node = LockNode::new();
    LEASE_DOMAINS.lock(&node).entries.len()
}

/// P5B recovery-authority adapter over the shared lease broker.  A proof is
/// accepted only when the broker still names that exact generation and the
/// fenced-write validation succeeds for the same client (never over a newer
/// owner and never for a fenced/revoked generation).
pub struct LeaseRecoveryAuthority {
    broker: Arc<dyn LeaseBroker>,
    authority_id: u32,
    privileged_uid: u32,
}

impl LeaseRecoveryAuthority {
    /// Build an authority proving generation ownership through `broker`.
    pub fn new(
        broker: Arc<dyn LeaseBroker>,
        authority_id: u32,
        privileged_uid: u32,
    ) -> LeaseRecoveryAuthority {
        LeaseRecoveryAuthority { broker, authority_id, privileged_uid }
    }
}

impl crate::burst::RecoveryAuthority for LeaseRecoveryAuthority {
    fn authority_id(&self) -> u32 {
        self.authority_id
    }

    fn is_privileged(&self, caller: &crate::burst::RecoveryCaller) -> bool {
        caller.uid == self.privileged_uid
    }

    fn prove_current(&self, proof: &crate::burst::ReplayProof) -> bool {
        if proof.observed_generation != proof.lease_generation {
            return false;
        }
        self.broker.lease_generation(proof.qid_path) == Some(proof.lease_generation)
            && self
                .broker
                .validate_fence(
                    proof.qid_path,
                    proof.client_id,
                    proof.lease_generation,
                    true,
                )
                .is_ok()
    }
}

/// A pacing hook for [`LeaseHub::wait`]: the kernel parks one tick; host
/// tests install a yield/sleep so the waiting thread does not spin hot.
static LEASE_WAIT_HOOK: Lock<Option<fn()>> = Lock::new("lease-wait", None);

/// Install the wait hook (host pins; the kernel leaves it unset).
#[doc(hidden)]
pub fn set_lease_wait_hook(hook: fn()) {
    let node = LockNode::new();
    *LEASE_WAIT_HOOK.lock(&node) = Some(hook);
}

pub(crate) fn wait_once() {
    let hook = {
        let node = LockNode::new();
        *LEASE_WAIT_HOOK.lock(&node)
    };
    match hook {
        Some(hook) => hook(),
        None => {
            let _ = crate::kproc::sleep_ms(1);
        }
    }
}

fn lease_object_storage_key(object: LeaseObjectId) -> u64 {
    if object.dev == 0 && object.devno == 0 {
        return object.qid_path;
    }
    let mut x = object.qid_path
        ^ (u64::from(object.dev) << 32)
        ^ u64::from(object.devno);
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

impl<S: TphtStore<8>> Inner<S> {
    fn load(&self, object: LeaseObjectId) -> Option<LeaseRecord> {
        let key = *self.keys.get(&object)?;
        self.shard
            .lookup(key, |value| LeaseRecord::from_words(value).object() == object)
            .map(|found| LeaseRecord::from_words(&found.value))
    }

    fn remove_record(&mut self, object: LeaseObjectId) {
        if let Some(key) = self.keys.remove(&object) {
            let _ = self.shard.remove(key, |value| {
                LeaseRecord::from_words(value).object() == object
            });
            self.key_owners.remove(&key);
        }
    }

    fn store(&mut self, record: &LeaseRecord) -> Result<(), LeaseError> {
        let object = record.object();
        let key = match self.keys.get(&object).copied() {
            Some(key) => key,
            None => {
                let mut candidate = lease_object_storage_key(object);
                while self.key_owners.contains_key(&candidate) {
                    candidate = candidate.wrapping_add(0x9E37_79B9_7F4A_7C15);
                }
                self.keys.insert(object, candidate);
                self.key_owners.insert(candidate, object);
                candidate
            }
        };
        let _ = self.shard.remove(key, |value| {
            LeaseRecord::from_words(value).object() == object
        });
        if let Err(error) = self.shard.insert(
            key,
            record.to_words(),
            |value| LeaseRecord::from_words(value).object() == object,
        ) {
            self.keys.remove(&object);
            self.key_owners.remove(&key);
            return Err(LeaseError::Table(error));
        }
        Ok(())
    }

    fn contains(&self, record: &LeaseRecord, client_id: u32) -> bool {
        if record.is_roaring() {
            self.roaring
                .get(&record.object())
                .is_some_and(|bitmap| bitmap.contains(client_id))
        } else {
            record.contains(client_id)
        }
    }

    fn client_ids(&self, record: &LeaseRecord) -> Vec<u32> {
        if record.is_roaring() {
            self.roaring
                .get(&record.object())
                .map(|bitmap| bitmap.iter().collect())
                .unwrap_or_default()
        } else {
            record.readers[..record.reader_count as usize].to_vec()
        }
    }

    fn add_reader(&mut self, record: &mut LeaseRecord, client_id: u32) {
        let object = record.object();
        if record.is_roaring() {
            let bitmap = self
                .roaring
                .entry(object)
                .or_insert_with(|| Box::new(RoaringBitmap::new()));
            if bitmap.insert(client_id) {
                record.reader_count = record.reader_count.saturating_add(1);
            }
            return;
        }
        if record.insert_inline(client_id) {
            let mut bitmap = Box::new(RoaringBitmap::new());
            for id in record.readers {
                if id != 0 {
                    bitmap.insert(id);
                }
            }
            bitmap.insert(client_id);
            record.reader_count = 5;
            record.readers = [0; 4];
            self.roaring.insert(object, bitmap);
        }
    }

    fn grant(&mut self, object: LeaseObjectId, writer: u32) -> Result<(), LeaseError> {
        let Some(mut record) = self.load(object) else { return Err(LeaseError::NotFound) };
        record.set_exclusive(writer);
        record.lease_gen = record.lease_gen.saturating_add(1);
        record.dirty_blocks = 0;
        self.roaring.remove(&object);
        self.dirty.remove(&object);
        self.store(&record)
    }

    fn complete_pending(
        &mut self,
        object: LeaseObjectId,
        pending: Pending,
    ) -> Result<(), LeaseError> {
        match pending.kind {
            PendingKind::UpgradeWrite(writer) => self.grant(object, writer),
            PendingKind::DowngradeRead(reader) => {
                let Some(mut record) = self.load(object) else {
                    return Err(LeaseError::NotFound);
                };
                record.set_shared();
                self.add_reader(&mut record, reader);
                record.lease_gen = record.lease_gen.saturating_add(1);
                record.dirty_blocks = 0;
                self.dirty.remove(&object);
                self.store(&record)
            }
        }
    }

    fn downgrade_timeout(
        &mut self,
        object: LeaseObjectId,
        reader: u32,
        fenced: &[u32],
    ) -> Result<(), LeaseError> {
        let Some(mut record) = self.load(object) else {
            return Err(LeaseError::NotFound);
        };
        if record.is_roaring() {
            if let Some(bitmap) = self.roaring.get_mut(&object) {
                for client in fenced {
                    let _ = bitmap.remove(*client);
                }
                let remaining = bitmap.len();
                record.reader_count = remaining.min(u8::MAX as u64) as u8;
            }
        } else {
            let used = record.reader_count as usize;
            let mut kept = 0usize;
            let old = record.readers;
            for idx in 0..used {
                let id = old[idx];
                if !fenced.contains(&id) && id != 0 {
                    record.readers[kept] = id;
                    kept += 1;
                }
            }
            for slot in &mut record.readers[kept..] {
                *slot = 0;
            }
            record.reader_count = kept as u8;
        }
        record.set_shared();
        if !fenced.contains(&reader) && !self.contains(&record, reader) {
            self.add_reader(&mut record, reader);
        }
        record.lease_gen = record.lease_gen.saturating_add(1);
        record.dirty_blocks = 0;
        self.dirty.remove(&object);
        self.store(&record)
    }

    fn alloc_tag(&mut self) -> u16 {
        let offset = self.next_tag & 0x7FFF;
        self.next_tag = if offset >= CALLBACK_TAG_LAST - CALLBACK_TAG_FIRST { 0 } else { offset + 1 };
        CALLBACK_TAG_FIRST + offset
    }
}

fn dirty_summary(set: &DirtyRangeSet) -> u64 {
    let mut bits = 0u64;
    for range in set.snapshot() {
        let start_page = range.offset / PAGE;
        let end_page = range.end().div_ceil(PAGE);
        let lo = start_page.min(64);
        let hi = end_page.min(64);
        for page in lo..hi {
            bits |= 1u64 << page;
        }
    }
    bits
}

/// The client-side volatility cache: `Immutable` and `Leased` pages are
/// cached, `Volatile` pages never are, and a revoke drops the leased pages in
/// its block range.  Dirty tracking covers complete merged byte/page ranges
/// and supports write quiescing around revoke snapshots.
#[derive(Default)]
pub struct LeaseCache {
    classes: BTreeMap<u64, (VolatilityClass, u64)>,
    pages: BTreeMap<(u64, u64), Vec<u8>>,
    dirty: BTreeMap<u64, DirtyRangeSet>,
    quiesced: BTreeMap<u64, u32>,
    promoted: BTreeMap<u64, Vec<u64>>,
}

impl LeaseCache {
    /// An empty cache.
    pub fn new() -> LeaseCache {
        LeaseCache::default()
    }

    /// Record the server's volatility class for `qid`.  A new lease
    /// generation invalidates the qid's cached pages.
    pub fn set_class(&mut self, qid: u64, class: VolatilityClass, lease_gen: u64) {
        if let Some((_, previous)) = self.classes.get(&qid) {
            if *previous != lease_gen {
                self.pages.retain(|(cached, _), _| *cached != qid);
                self.promoted.remove(&qid);
                self.dirty.remove(&qid);
            }
        }
        self.classes.insert(qid, (class, lease_gen));
    }

    /// The qid's class, if the server named one.
    pub fn class(&self, qid: u64) -> Option<VolatilityClass> {
        self.classes.get(&qid).map(|(class, _)| *class)
    }

    /// Cache whole page-aligned 4 KiB pages.  Volatile, partial, or unaligned
    /// slices are ignored so chunked sub-page reads never poison cached pages.
    pub fn store(&mut self, qid: u64, offset: u64, data: &[u8]) {
        let Some((class, _)) = self.classes.get(&qid).copied() else { return };
        let page_len = PAGE as usize;
        if class == VolatilityClass::Volatile
            || data.is_empty()
            || !offset.is_multiple_of(PAGE)
            || !data.len().is_multiple_of(page_len)
        {
            return;
        }
        let base_page = offset / PAGE;
        for (idx, chunk) in data.chunks_exact(page_len).enumerate() {
            self.pages
                .insert((qid, base_page.saturating_add(idx as u64)), chunk.to_vec());
        }
    }

    /// A cached read, or `None` when the range is not wholly cached (or the
    /// qid is volatile).
    pub fn lookup(&self, qid: u64, offset: u64, count: u32) -> Option<Vec<u8>> {
        let (class, _) = self.classes.get(&qid).copied()?;
        if class == VolatilityClass::Volatile || count == 0 {
            return None;
        }
        let end_off = offset.checked_add(count as u64)?;
        let start = offset / PAGE;
        let end = end_off.div_ceil(PAGE);
        let mut out = Vec::new();
        for page in start..end {
            let data = self.pages.get(&(qid, page))?;
            out.extend_from_slice(data);
        }
        let first = (offset % PAGE) as usize;
        let last = first.checked_add(count as usize)?;
        if last > out.len() {
            return None;
        }
        Some(out[first..last].to_vec())
    }

    /// Drop every cached page of `qid` in `[start_block, end_block)`.
    pub fn invalidate(&mut self, qid: u64, start_block: u32, end_block: u32) -> usize {
        if start_block >= end_block {
            return 0;
        }
        let before = self.pages.len();
        self.pages.retain(|(cached, page), _| {
            *cached != qid || *page < start_block as u64 || *page >= end_block as u64
        });
        if let Some(runs) = self.promoted.get_mut(&qid) {
            runs.retain(|start| {
                *start + PROMOTION_PAGES <= start_block as u64 || *start >= end_block as u64
            });
            if runs.is_empty() {
                self.promoted.remove(&qid);
            }
        }
        before - self.pages.len()
    }

    /// The first wholly cached 2 MiB run of an immutable qid, as its first
    /// page.  A promoted run keeps the pages resident; the caller may map
    /// them as one superpage.
    pub fn promotion_candidate(&self, qid: u64) -> Option<u64> {
        if self.class(qid) != Some(VolatilityClass::Immutable) {
            return None;
        }
        let pages: Vec<u64> = self
            .pages
            .keys()
            .filter(|(cached, _)| *cached == qid)
            .map(|(_, page)| *page)
            .collect();
        let mut start = *pages.first()?;
        let mut previous = start;
        let mut run = 1u64;
        for &page in &pages[1..] {
            if page == previous.saturating_add(1) {
                run += 1;
                if run >= PROMOTION_PAGES {
                    return Some(start);
                }
            } else {
                start = page;
                run = 1;
            }
            previous = page;
        }
        None
    }

    /// Mark the 2 MiB run at `start_page` promoted; `false` when the run is
    /// not wholly cached, not immutable, or already promoted.
    pub fn promote(&mut self, qid: u64, start_page: u64) -> bool {
        if self.class(qid) != Some(VolatilityClass::Immutable) {
            return false;
        }
        if self.promoted.get(&qid).is_some_and(|runs| runs.contains(&start_page)) {
            return false;
        }
        let ready = (start_page..start_page + PROMOTION_PAGES)
            .all(|page| self.pages.contains_key(&(qid, page)));
        if !ready {
            return false;
        }
        self.promoted.entry(qid).or_default().push(start_page);
        true
    }

    /// Whether `page` lies in a promoted 2 MiB run.
    pub fn is_promoted(&self, qid: u64, page: u64) -> bool {
        self.promoted.get(&qid).is_some_and(|runs| {
            runs.iter()
                .any(|start| page >= *start && page < *start + PROMOTION_PAGES)
        })
    }

    /// Drop the leased pages in the revoke range and clear dirty bytes in
    /// that range; returns how many cached pages left.
    pub fn revoke(&mut self, qid: u64, start_block: u32, end_block: u32) -> usize {
        if start_block >= end_block {
            return 0;
        }
        let Some((class, _)) = self.classes.get(&qid).copied() else { return 0 };
        if class != VolatilityClass::Leased {
            return 0;
        }
        let removed = self.invalidate(qid, start_block, end_block);
        let start = start_block as u64 * PAGE;
        let end = end_block as u64 * PAGE;
        if let Some(dirty) = self.dirty.get_mut(&qid) {
            dirty.remove(start, end.saturating_sub(start));
        }
        removed
    }

    /// Stop new dirty marks for `qid` while a revoke snapshot is taken.
    /// Returns `true` when this call newly quiesced writes.
    pub fn quiesce(&mut self, qid: u64) -> bool {
        let depth = self.quiesced.entry(qid).or_insert(0);
        let newly = *depth == 0;
        *depth = depth.saturating_add(1);
        newly
    }

    /// Alias for [`Self::quiesce`].
    pub fn quiesce_writes(&mut self, qid: u64) -> bool {
        self.quiesce(qid)
    }

    /// Resume dirty marks for `qid` after a revoke snapshot.
    pub fn resume_writes(&mut self, qid: u64) -> bool {
        let Some(depth) = self.quiesced.get_mut(&qid) else { return false };
        if *depth <= 1 {
            self.quiesced.remove(&qid);
            true
        } else {
            *depth -= 1;
            false
        }
    }

    /// Whether writes for `qid` are currently quiesced.
    pub fn is_write_quiesced(&self, qid: u64) -> bool {
        self.quiesced.get(&qid).is_some_and(|depth| *depth > 0)
    }

    /// Mark `[offset, offset + len)` dirty for a leased qid.  Returns `false`
    /// when the qid is not leased or writes are quiesced.
    pub fn mark_dirty_range(&mut self, qid: u64, offset: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let Some((class, _)) = self.classes.get(&qid).copied() else { return false };
        if class != VolatilityClass::Leased || self.is_write_quiesced(qid) {
            return false;
        }
        let set = self.dirty.entry(qid).or_default();
        set.insert(offset, len)
    }

    /// Mark a leased page dirty (legacy block granularity).
    pub fn mark_dirty(&mut self, qid: u64, offset: u64) {
        let page_start = offset / PAGE * PAGE;
        let _ = self.mark_dirty_range(qid, page_start, PAGE);
    }

    /// Snapshot complete dirty byte ranges in `[start_block, end_block)`.
    pub fn dirty_snapshot(
        &self,
        qid: u64,
        start_block: u32,
        end_block: u32,
    ) -> Vec<DirtyRange> {
        if start_block >= end_block {
            return Vec::new();
        }
        let start = start_block as u64 * PAGE;
        let end = end_block as u64 * PAGE;
        self.dirty
            .get(&qid)
            .map(|set| set.intersect(start, end.saturating_sub(start)))
            .unwrap_or_default()
    }

    /// Alias for [`Self::dirty_snapshot`].
    pub fn snapshot_dirty(
        &self,
        qid: u64,
        start_block: u32,
        end_block: u32,
    ) -> Vec<DirtyRange> {
        self.dirty_snapshot(qid, start_block, end_block)
    }

    /// Snapshot all complete dirty byte ranges of `qid`.
    pub fn dirty_ranges(&self, qid: u64) -> Vec<DirtyRange> {
        self.dirty.get(&qid).map(DirtyRangeSet::snapshot).unwrap_or_default()
    }

    /// Clear all dirty ranges of `qid`.
    pub fn clear_dirty(&mut self, qid: u64) {
        self.dirty.remove(&qid);
    }

    /// Clear dirty bytes in `[offset, offset + len)` for `qid`.
    pub fn clear_dirty_range(&mut self, qid: u64, offset: u64, len: u64) {
        if let Some(dirty) = self.dirty.get_mut(&qid) {
            dirty.remove(offset, len);
            if dirty.is_empty() {
                self.dirty.remove(&qid);
            }
        }
    }

    /// The legacy qid dirty block bitmap (pages 0..64 summarized from the
    /// complete dirty range set).
    pub fn dirty_blocks(&self, qid: u64) -> u64 {
        self.dirty.get(&qid).map(dirty_summary).unwrap_or(0)
    }
}

/// Whether a class may use `PAGE_ALIGNED` frames: volatile I/O travels
/// unpadded (RFC §6.2, §7).
pub fn page_aligned(class: VolatilityClass) -> bool {
    class != VolatilityClass::Volatile
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use ds::tpht::store::BoxedStore;

    type Table = LeaseTable<BoxedStore<8>>;
    type Hub = LeaseHub<BoxedStore<8>>;

    fn table() -> Table {
        LeaseTable::new(64).expect("lease table")
    }

    struct Sink {
        sent: Arc<std::sync::Mutex<alloc::vec::Vec<(u16, Msg)>>>,
    }

    impl LeaseControl for Sink {
        fn send_revoke(&self, tag: u16, message: &Msg) -> Result<(), LeaseError> {
            self.sent.lock().unwrap().push((tag, message.clone()));
            Ok(())
        }
    }

    #[test]
    fn object_leases_are_independent_of_qid_vers_and_dev_devno() {
        let table = table();
        let a = LeaseObjectId::new(1, 2, 500);
        let b = LeaseObjectId::new(1, 3, 500);
        let c = LeaseObjectId::new(2, 2, 500);
        table.upgrade_write_object(a, 10, 1_000).expect("exclusive a");
        // Same qid.path on another device is a different object.
        assert_eq!(table.acquire_read_object(b, 20, 1_000).expect("read b"), 1);
        assert_eq!(table.acquire_read_object(c, 30, 1_000).expect("read c"), 1);
        assert!(table.request_downgrade_object(a, 30, 1_000).is_err());
        assert_eq!(table.acquire_read_object(a, 20, 1_000), Err(LeaseError::Conflict));
        let ra = table.record_object(a).expect("a record");
        let rb = table.record_object(b).expect("b record");
        assert_eq!(ra.object(), a);
        assert_eq!(rb.object(), b);
        assert_eq!(ra.state(), LeaseState::Exclusive);
        assert_eq!(rb.state(), LeaseState::Shared);
        assert!(table.readers_object(b).unwrap().contains(20));
        assert!(!table.readers_object(a).unwrap().contains(20));
        // The legacy qid wrapper addresses only (0, 0, qid).
        let legacy = LeaseObjectId::from_qid_path(500);
        table.acquire_read(500, 40, 1_000).expect("legacy read");
        assert!(table.record_object(legacy).is_some());
        assert_eq!(table.lease_generation_object(a), Some(1));
        assert_eq!(table.lease_generation_object(legacy), Some(1));
        assert_ne!(table.record_object(legacy).unwrap().object(), a);
    }

    #[test]
    fn two_client_shared_exclusive_and_object_revoke_ack() {
        let table = table();
        let object = LeaseObjectId::new(7, 9, 0x55);
        assert_eq!(table.acquire_read_object(object, 10, 1_000).unwrap(), 1);
        assert_eq!(table.acquire_read_object(object, 20, 1_000).unwrap(), 1);
        let plan = table
            .upgrade_write_object(object, 10, 1_000)
            .unwrap()
            .expect("revoke other reader");
        assert_eq!(plan.clients, alloc::vec![20]);
        assert_eq!(plan.qid_path, 0x55);
        assert_eq!(plan.target_mode, LEASE_MODE_WRITE);
        assert!(table
            .check_fence_object(object, 20, 1, true)
            .is_err());
        assert!(table.on_revoke_ack_object(object, 10).is_err(), "only target can ack");
        assert_eq!(
            table.validate_revoke_ack_object(object, 20, plan.lease_gen + 1, LEASE_ACK_ACCEPTED),
            Err(LeaseError::Stale)
        );
        assert!(table
            .validate_revoke_ack_object(object, 20, plan.lease_gen, LEASE_ACK_ACCEPTED)
            .expect("target ack"));
        let record = table.record_object(object).expect("record");
        assert_eq!(record.state(), LeaseState::Exclusive);
        assert!(record.lease_gen() > plan.lease_gen);
        assert!(table
            .validate_fence_object(object, 10, record.lease_gen(), true)
            .is_ok());
        assert_eq!(
            table.validate_fence_object(object, 20, record.lease_gen(), true),
            Err(LeaseError::Permission)
        );
    }

    #[test]
    fn policy_downgrade_ack_transitions_to_shared_and_timeout_fences_only_writer() {
        let table = table();
        let object = LeaseObjectId::new(4, 4, 0x77);
        assert_eq!(table.upgrade_write_object(object, 11, 1_000).unwrap(), None);
        let plan = table
            .downgrade_write(object, 11, 1_000)
            .unwrap()
            .expect("write-to-read revoke");
        assert_eq!(plan.target_mode, LEASE_MODE_READ);
        assert_eq!(plan.clients, alloc::vec![11]);
        assert_eq!(table.record_object(object).unwrap().state(), LeaseState::Revoking);
        assert!(table.on_revoke_ack_object(object, 11).unwrap());
        let record = table.record_object(object).unwrap();
        assert_eq!(record.state(), LeaseState::Shared);
        assert!(record.lease_gen() > 1);
        assert!(table.readers_object(object).unwrap().contains(11));
        assert!(table.check_fence_object(object, 11, record.lease_gen(), false).is_ok());
        assert!(table.check_fence_object(object, 11, record.lease_gen(), true).is_err());

        let silent = LeaseObjectId::new(4, 5, 0x77);
        assert_eq!(table.upgrade_write_object(silent, 12, 2_000).unwrap(), None);
        table
            .downgrade_write(silent, 12, 2_000)
            .unwrap()
            .expect("write-to-read revoke");
        let before = table.lease_generation_object(silent).unwrap();
        assert!(table.poll_timeouts(2_000 + LEASE_ACK_TIMEOUT_MS - 1).is_empty());
        let fences = table.poll_timeouts(2_000 + LEASE_ACK_TIMEOUT_MS);
        assert_eq!(fences.len(), 1);
        assert_eq!(fences[0].fenced, alloc::vec![12]);
        assert!(table.is_client_fenced(12));
        let record = table.record_object(silent).unwrap();
        assert_eq!(record.state(), LeaseState::Shared);
        assert!(record.lease_gen() > before);
        assert!(!table.readers_object(silent).unwrap().contains(12));
        assert_eq!(
            table.check_fence_object(silent, 12, record.lease_gen(), false),
            Err(LeaseError::Fenced)
        );
    }

    #[test]
    fn lease_hub_object_request_write_ack_and_wait() {
        set_lease_wait_hook(|| core::hint::spin_loop());
        let hub = Arc::new(Hub::new(table()));
        let object = LeaseObjectId::new(5, 6, 0x99);
        hub.acquire_read_object(object, 1, 1_000).expect("reader");
        let sent = Arc::new(std::sync::Mutex::new(alloc::vec::Vec::new()));
        hub.register(1, Arc::new(Sink { sent: Arc::clone(&sent) }));
        let wait = hub
            .request_write_object(object, 2, 1_000)
            .expect("request write")
            .expect("revoke");
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert_eq!(wait.qid_path, 0x99);
        assert!(hub.validate_revoke_ack_object(object, 1, wait.lease_gen, LEASE_ACK_ACCEPTED).unwrap());
        let generation = hub
            .wait_object(object, &wait, &|| 1_000)
            .expect("wait completes");
        assert!(generation > wait.lease_gen);
        assert!(hub
            .validate_fence_object(object, 2, generation, true)
            .is_ok());
        assert_eq!(hub.lease_generation(0x99), None, "default qid object differs");
    }

    #[test]
    fn retain_domain_hub_is_shared_bounded_and_retains_on_failure() {
        let key_a = ServingAuthorityKey::new([0x31; 16], [0x41; 16]);
        let key_b = ServingAuthorityKey::new([0x32; 16], [0x41; 16]);
        let made = Arc::new(AtomicUsize::new(0));
        let make = |made: &Arc<AtomicUsize>| -> crate::Result<Arc<dyn LeaseBroker>> {
            made.fetch_add(1, Ordering::Relaxed);
            let hub = Hub::new(table());
            Ok(Arc::new(hub) as Arc<dyn LeaseBroker>)
        };
        let first = retain_domain_hub(key_a, || make(&made)).expect("first hub");
        let second = retain_domain_hub(key_a, || panic!("must reuse retained hub"))
            .expect("retained hub");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(made.load(Ordering::Relaxed), 1);
        let other = retain_domain_hub(key_b, || make(&made)).expect("second domain");
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(domain_hub(key_a).is_some());
        let failed_key = ServingAuthorityKey::new([0x33; 16], [0x41; 16]);
        assert!(retain_domain_hub(failed_key, || Err("factory failed")).is_err());
        assert!(domain_hub(failed_key).is_none());
        let mut filled = lease_domain_count();
        let mut i = 0u8;
        while filled < MAX_LEASE_DOMAINS {
            let key = ServingAuthorityKey::new([i.wrapping_add(0x90); 16], [i.wrapping_add(0x60); 16]);
            if retain_domain_hub(key, || make(&made)).is_ok() {
                filled = lease_domain_count();
            }
            i = i.wrapping_add(1);
            assert!(i != 0, "lease domain registry did not fill");
        }
        let overflow = ServingAuthorityKey::new([0xEF; 16], [0xEF; 16]);
        assert!(retain_domain_hub(overflow, || make(&made)).is_err());
        assert!(domain_hub(key_a).is_some());
    }
}
