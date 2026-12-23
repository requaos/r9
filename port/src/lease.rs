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
    roaring_id: u64,
}

const _: () = assert!(core::mem::size_of::<LeaseRecord>() == LEASE_RECORD_LEN);

impl LeaseRecord {
    fn new(qid_path: u64) -> LeaseRecord {
        LeaseRecord {
            qid_path,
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
            roaring_id: 0,
        }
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
        self.roaring_id = 0;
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
        words[7] = self.roaring_id;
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
            roaring_id: words[7],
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
    roaring: BTreeMap<u64, Box<RoaringBitmap>>,
    pending: BTreeMap<u64, Pending>,
    fenced: BTreeSet<u32>,
    dirty: BTreeMap<u64, DirtyRangeSet>,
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
                    roaring: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    fenced: BTreeSet::new(),
                    dirty: BTreeMap::new(),
                    next_tag: 0,
                },
            ),
        })
    }

    /// A reader joins `qid`; returns the lease generation it observed.
    /// Exclusive conflicts are surfaced as [`LeaseError::Conflict`]; callers
    /// that can drive an exclusive-owner downgrade use [`Self::request_read`].
    pub fn acquire_read(
        &self,
        qid: u64,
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
        let mut record = inner.load(qid).unwrap_or_else(|| LeaseRecord::new(qid));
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

    /// Request shared read access, revoking/downgrading an exclusive owner
    /// when another client holds the lease.
    pub fn request_read(
        &self,
        qid: u64,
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
        let Some(mut record) = inner.load(qid) else {
            let mut fresh = LeaseRecord::new(qid);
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
                    qid_path: qid,
                    lease_gen: record.lease_gen,
                    target_mode: LEASE_MODE_READ,
                    revoked_start: 0,
                    revoked_end: u32::MAX,
                    clients: owners,
                };
                record.state = LeaseState::Revoking as u8;
                record.target_mode = LEASE_MODE_READ;
                inner.pending.insert(qid, pending);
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

    /// A writer asks for `qid`.  `Some(plan)` means the caller must send the
    /// revoke and wait for the acks; `None` means the lease is already
    /// exclusive to the writer.  A conflicting exclusive owner is revoked.
    pub fn upgrade_write(
        &self,
        qid: u64,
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
        let Some(mut record) = inner.load(qid) else {
            let mut fresh = LeaseRecord::new(qid);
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
                qid_path: qid,
                lease_gen: record.lease_gen,
                target_mode: LEASE_MODE_WRITE,
                revoked_start: 0,
                revoked_end: u32::MAX,
                clients: owners,
            };
            record.state = LeaseState::Revoking as u8;
            record.target_mode = LEASE_MODE_WRITE;
            inner.pending.insert(qid, pending);
            inner.store(&record)?;
            return Ok(Some(plan));
        }
        if record.state() == LeaseState::Revoking {
            return if inner.pending.get(&qid).is_some_and(|pending| {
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
            inner.roaring.remove(&qid);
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
            qid_path: qid,
            lease_gen: record.lease_gen,
            target_mode: LEASE_MODE_WRITE,
            revoked_start,
            revoked_end,
            clients: sharers,
        };
        inner.pending.insert(qid, pending);
        inner.store(&record)?;
        Ok(Some(plan))
    }

    fn acknowledge(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: Option<u64>,
        status: u8,
    ) -> Result<bool, LeaseError> {
        if status != LEASE_ACK_ACCEPTED {
            return Err(LeaseError::Invalid);
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let Some(pending) = inner.pending.get(&qid) else {
            return Err(LeaseError::NotFound);
        };
        if lease_gen.is_some_and(|generation| generation != pending.lease_gen) {
            return Err(LeaseError::Stale);
        }
        if !pending.targets.contains(&client_id) {
            return Err(LeaseError::Conflict);
        }
        let complete = {
            let pending = inner.pending.get_mut(&qid).expect("pending exists");
            pending.targets.remove(&client_id);
            pending.targets.is_empty()
        };
        if !complete {
            return Ok(false);
        }
        let pending = inner.pending.remove(&qid).expect("pending exists");
        inner.complete_pending(qid, pending)?;
        Ok(true)
    }

    /// One legacy `Rlease_ack`; `true` when the requester is now granted.
    pub fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        self.acknowledge(qid, client_id, None, LEASE_ACK_ACCEPTED)
    }

    /// Generation- and status-validated `Rlease_ack`; `true` when the
    /// requester is now granted.  Status other than [`LEASE_ACK_ACCEPTED`]
    /// is rejected without mutating state.
    pub fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.acknowledge(qid, client_id, Some(lease_gen), status)
    }

    /// Expire every revoke deadline at `now_ms`; only the silent clients are
    /// fenced, and every requester is unblocked with a bumped generation.
    pub fn poll_timeouts(&self, now_ms: u64) -> Vec<TimeoutFence> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let due: Vec<u64> = inner
            .pending
            .iter()
            .filter(|(_, pending)| now_ms >= pending.deadline_ms)
            .map(|(qid, _)| *qid)
            .collect();
        let mut fences = Vec::with_capacity(due.len());
        for qid in due {
            let Some(pending) = inner.pending.remove(&qid) else { continue };
            let fenced: Vec<u32> = pending.targets.iter().copied().collect();
            inner.fenced.extend(fenced.iter().copied());
            let requester = pending.requester();
            let applied = match pending.kind {
                PendingKind::UpgradeWrite(writer) => inner.grant(qid, writer),
                PendingKind::DowngradeRead(reader) => inner.downgrade_timeout(qid, reader, &fenced),
            };
            if applied.is_err() {
                continue;
            }
            let lease_gen = inner.load(qid).map_or(0, |record| record.lease_gen);
            fences.push(TimeoutFence {
                qid_path: qid,
                lease_gen,
                writer: requester,
                fenced,
            });
        }
        fences
    }

    /// Validate a fenced write/Tsync against the authoritative table state.
    pub fn check_fence(
        &self,
        qid: u64,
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
        let Some(record) = inner.load(qid) else {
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

    /// The current generation for `qid`, when a lease record exists.
    pub fn lease_generation(&self, qid: u64) -> Option<u64> {
        let node = LockNode::new();
        self.inner.lock(&node).load(qid).map(|record| record.lease_gen)
    }

    /// Mark `[offset, offset + len)` dirty for `qid`.
    pub fn mark_dirty_range(&self, qid: u64, offset: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        let set = inner.dirty.entry(qid).or_default();
        let changed = set.insert(offset, len);
        let summary = dirty_summary(set);
        if let Some(mut record) = inner.load(qid) {
            record.dirty_blocks = summary;
            let _ = inner.store(&record);
        }
        changed
    }

    /// Snapshot the complete dirty byte ranges of `qid`.
    pub fn dirty_ranges(&self, qid: u64) -> Vec<DirtyRange> {
        let node = LockNode::new();
        self.inner
            .lock(&node)
            .dirty
            .get(&qid)
            .map(DirtyRangeSet::snapshot)
            .unwrap_or_default()
    }

    /// Clear all dirty ranges of `qid`.
    pub fn clear_dirty(&self, qid: u64) {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        inner.dirty.remove(&qid);
        if let Some(mut record) = inner.load(qid) {
            record.dirty_blocks = 0;
            let _ = inner.store(&record);
        }
    }

    /// Whether `client_id` is fenced at the server.
    pub fn is_client_fenced(&self, client_id: u32) -> bool {
        let node = LockNode::new();
        self.inner.lock(&node).fenced.contains(&client_id)
    }

    /// The reader/writer set, including the Roaring spill.
    pub fn readers(&self, qid: u64) -> Option<ClientSet> {
        let node = LockNode::new();
        let inner = self.inner.lock(&node);
        let record = inner.load(qid)?;
        if record.is_roaring() {
            inner.roaring.get(&qid).cloned().map(ClientSet::Roaring)
        } else {
            record.inline_readers()
        }
    }

    /// The stored record.
    pub fn record(&self, qid: u64) -> Option<LeaseRecord> {
        let node = LockNode::new();
        self.inner.lock(&node).load(qid)
    }

    /// A client releases its hold; the last release drops the record.
    pub fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner
            .pending
            .get(&qid)
            .is_some_and(|pending| pending.targets.contains(&client_id))
        {
            drop(inner);
            let _ = self.on_revoke_ack(qid, client_id)?;
            return Ok(());
        }
        let Some(mut record) = inner.load(qid) else { return Err(LeaseError::NotFound) };
        let empty = if record.is_roaring() {
            if let Some(bitmap) = inner.roaring.get_mut(&qid) {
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
            let _ = inner.shard.remove(qid, |_| true);
            inner.roaring.remove(&qid);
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
}

impl<S: TphtStore<8>> LeaseHub<S> {
    /// Wrap a lease table.
    pub fn new(table: LeaseTable<S>) -> LeaseHub<S> {
        LeaseHub { table, controls: Lock::new("lease-hub", BTreeMap::new()) }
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

    /// A read open joins `qid` and returns its lease generation.
    pub fn acquire_read(&self, qid: u64, client_id: u32, now_ms: u64) -> Result<u64, LeaseError> {
        self.table.acquire_read(qid, client_id, now_ms)
    }

    fn fanout(&self, qid: u64, requester: u32, plan: RevokePlan, now_ms: u64) -> LeaseWait {
        let message = plan.message();
        let controls: Vec<Arc<dyn LeaseControl>> = {
            let node = LockNode::new();
            let map = self.controls.lock(&node);
            plan.clients.iter().filter_map(|client| map.get(client).cloned()).collect()
        };
        for control in controls {
            let _ = control.send_revoke(plan.tag, &message);
        }
        LeaseWait {
            qid_path: qid,
            writer: requester,
            lease_gen: plan.lease_gen,
            deadline_ms: now_ms.saturating_add(LEASE_ACK_TIMEOUT_MS),
        }
    }

    /// Request shared read access, revoking/downgrading an exclusive owner
    /// when needed.
    pub fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        match self.table.request_read(qid, client_id, now_ms)? {
            ReadRequest::Granted(lease_gen) => Ok(LeaseReadGrant { lease_gen, wait: None }),
            ReadRequest::Revoke(plan) => {
                let wait = self.fanout(qid, client_id, plan, now_ms);
                Ok(LeaseReadGrant { lease_gen: wait.lease_gen, wait: Some(wait) })
            }
        }
    }

    /// A write open asks for `qid`.  `Some(wait)` means the revoke frames
    /// were sent to exactly `sharers \ {writer}` and the caller must
    /// [`Self::wait`] before replying; `None` means the writer already owns
    /// the lease.
    pub fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        let Some(plan) = self.table.upgrade_write(qid, writer, now_ms)? else {
            return Ok(None);
        };
        // Best-effort fanout: a dead sharer whose socket broke before
        // `deregister` must not abort revokes to healthy sharers or leave
        // `LeaseTable` wedged in `Revoking` — `wait` fences silent/dead
        // sharers at `deadline_ms`.
        Ok(Some(self.fanout(qid, writer, plan, now_ms)))
    }

    /// Block until the requester is granted or the 5 s deadline fences the
    /// silent targets.  `now` is the caller's millisecond clock (the kernel
    /// tick, or a host test's atomic).
    pub fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        loop {
            if let Some(record) = self.table.record(wait.qid_path) {
                if record.lease_gen != wait.lease_gen {
                    return Ok(record.lease_gen);
                }
                if record.state() == LeaseState::Exclusive && record.contains(wait.writer) {
                    return Ok(record.lease_gen);
                }
                if record.state() == LeaseState::Shared && record.contains(wait.writer) {
                    return Ok(record.lease_gen);
                }
            }
            let now_ms = now();
            let fences = self.table.poll_timeouts(now_ms);
            if let Some(fence) = fences.iter().find(|fence| fence.qid_path == wait.qid_path) {
                return Ok(fence.lease_gen);
            }
            if now_ms >= wait.deadline_ms {
                // A coarse clock may already be past the deadline without a
                // tick landing inside the window; force it deterministically.
                let fences = self.table.poll_timeouts(wait.deadline_ms);
                if let Some(fence) = fences.iter().find(|fence| fence.qid_path == wait.qid_path) {
                    return Ok(fence.lease_gen);
                }
            }
            wait_once();
        }
    }

    /// Route one `Rlease_ack`; `true` when the requester is granted.
    pub fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        self.table.on_revoke_ack(qid, client_id)
    }

    /// Route a generation/status-validated `Rlease_ack`.
    pub fn validate_revoke_ack(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        status: u8,
    ) -> Result<bool, LeaseError> {
        self.table.validate_revoke_ack(qid, client_id, lease_gen, status)
    }

    /// Validate a fenced write/Tsync against the shared table.
    pub fn validate_fence(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        self.table.check_fence(qid, client_id, lease_gen, write)
    }

    /// The current lease generation of `qid`.
    pub fn lease_generation(&self, qid: u64) -> Option<u64> {
        self.table.lease_generation(qid)
    }

    /// The fenced-client set (a sibling on the same pooled connection is
    /// not in it unless it was itself silent).
    pub fn is_client_fenced(&self, client_id: u32) -> bool {
        self.table.is_client_fenced(client_id)
    }
}

/// The type-erased lease surface an `ExportSession` drives (the table is
/// generic over its frame/boxed store).
pub trait LeaseBroker: Send + Sync {
    /// A read open joins `qid`.
    fn acquire_read(&self, qid: u64, client_id: u32, now_ms: u64) -> Result<u64, LeaseError>;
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
    /// A write open requests the revoke; `Some` means the caller must wait.
    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError>;
    /// Block until the writer is granted or the deadline fences the silent
    /// sharers.
    fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError>;
    /// Route one `Rlease_ack`.
    fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError>;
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
    /// The current lease generation of `qid`, when known.
    fn lease_generation(&self, _qid: u64) -> Option<u64> {
        None
    }
    /// Release a client's hold.
    fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError>;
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

    fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        LeaseHub::request_read(self, qid, client_id, now_ms)
    }

    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        LeaseHub::request_write(self, qid, writer, now_ms)
    }

    fn wait(&self, wait: &LeaseWait, now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        LeaseHub::wait(self, wait, now)
    }

    fn on_revoke_ack(&self, qid: u64, client_id: u32) -> Result<bool, LeaseError> {
        LeaseHub::on_revoke_ack(self, qid, client_id)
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

    fn validate_fence(
        &self,
        qid: u64,
        client_id: u32,
        lease_gen: u64,
        write: bool,
    ) -> Result<(), LeaseError> {
        LeaseHub::validate_fence(self, qid, client_id, lease_gen, write)
    }

    fn lease_generation(&self, qid: u64) -> Option<u64> {
        LeaseHub::lease_generation(self, qid)
    }

    fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        self.table.release(qid, client_id)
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

impl<S: TphtStore<8>> Inner<S> {
    fn load(&self, qid: u64) -> Option<LeaseRecord> {
        self.shard
            .lookup(qid, |value| value[0] == qid)
            .map(|found| LeaseRecord::from_words(&found.value))
    }

    fn store(&mut self, record: &LeaseRecord) -> Result<(), LeaseError> {
        let _ = self.shard.remove(record.qid_path, |_| true);
        self.shard
            .insert(record.qid_path, record.to_words(), |_| true)
            .map_err(LeaseError::Table)?;
        Ok(())
    }

    fn contains(&self, record: &LeaseRecord, client_id: u32) -> bool {
        if record.is_roaring() {
            self.roaring
                .get(&record.qid_path)
                .is_some_and(|bitmap| bitmap.contains(client_id))
        } else {
            record.contains(client_id)
        }
    }

    fn client_ids(&self, record: &LeaseRecord) -> Vec<u32> {
        if record.is_roaring() {
            self.roaring
                .get(&record.qid_path)
                .map(|bitmap| bitmap.iter().collect())
                .unwrap_or_default()
        } else {
            record.readers[..record.reader_count as usize].to_vec()
        }
    }

    fn add_reader(&mut self, record: &mut LeaseRecord, client_id: u32) {
        if record.is_roaring() {
            let bitmap = self
                .roaring
                .entry(record.qid_path)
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
            record.roaring_id = record.qid_path;
            self.roaring.insert(record.qid_path, bitmap);
        }
    }

    fn grant(&mut self, qid: u64, writer: u32) -> Result<(), LeaseError> {
        let Some(mut record) = self.load(qid) else { return Err(LeaseError::NotFound) };
        record.set_exclusive(writer);
        record.lease_gen = record.lease_gen.saturating_add(1);
        record.dirty_blocks = 0;
        self.roaring.remove(&qid);
        self.dirty.remove(&qid);
        self.store(&record)
    }

    fn complete_pending(&mut self, qid: u64, pending: Pending) -> Result<(), LeaseError> {
        match pending.kind {
            PendingKind::UpgradeWrite(writer) => self.grant(qid, writer),
            PendingKind::DowngradeRead(reader) => {
                let Some(mut record) = self.load(qid) else {
                    return Err(LeaseError::NotFound);
                };
                record.set_shared();
                self.add_reader(&mut record, reader);
                record.lease_gen = record.lease_gen.saturating_add(1);
                record.dirty_blocks = 0;
                self.dirty.remove(&qid);
                self.store(&record)
            }
        }
    }

    fn downgrade_timeout(
        &mut self,
        qid: u64,
        reader: u32,
        fenced: &[u32],
    ) -> Result<(), LeaseError> {
        let Some(mut record) = self.load(qid) else {
            return Err(LeaseError::NotFound);
        };
        if record.is_roaring() {
            if let Some(bitmap) = self.roaring.get_mut(&qid) {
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
        if record.reader_count == 0 && !record.is_roaring() {
            self.add_reader(&mut record, reader);
        } else if !record.contains(reader) {
            self.add_reader(&mut record, reader);
        }
        record.lease_gen = record.lease_gen.saturating_add(1);
        record.dirty_blocks = 0;
        self.dirty.remove(&qid);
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
