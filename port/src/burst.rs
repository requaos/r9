//! P5B persistent block-level burst journal and asynchronous drain
//! (locked spec §§7.1–7.4, 1, 11; plan §11 P5B).
//!
//! The journal is a versioned, checksummed append log over fixed 8 KiB
//! records (two 4 KiB blocks) on a safe [`BurstBlockDev`].  Every record
//! commits with an explicit flush of its body followed by an FUA commit
//! marker; slot reuse and crash scanning are governed by an alternating
//! checksummed superblock carrying the recovery watermark.  Reclamation is
//! only allowed after a callers' remote Durable Commit.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;

use crate::mcslock::{Lock, LockNode};
use crate::swap_blk::{self, SwapBlkError, SwapBlockDev};

/// Mount policy bit enabling local burst buffering (checked by `Mnt`).
pub const MNT_BURST_BUFFER: u32 = 0x0080;

/// Fixed journal block size.
pub const JOURNAL_BLOCK_SIZE: usize = 4096;
/// Each record occupies two contiguous blocks (8 KiB) to cover a full RPC.
pub const JOURNAL_RECORD_BLOCKS: u32 = 2;
/// Bytes per record slot.
pub const JOURNAL_RECORD_BYTES: usize = JOURNAL_BLOCK_SIZE * JOURNAL_RECORD_BLOCKS as usize;
/// Fixed record header length.
pub const JOURNAL_HEADER_LEN: usize = 128;
/// Largest payload one record can carry.
pub const MAX_RECORD_PAYLOAD: usize = JOURNAL_RECORD_BYTES - JOURNAL_HEADER_V2_LEN;

/// On-disk format version (v2 carries operation key/fingerprint).
pub const JOURNAL_VERSION: u32 = 2;
/// Legacy version-1 record/superblock version.
pub const JOURNAL_VERSION_V1: u32 = 1;
/// v2 record header length before the payload.
pub const JOURNAL_HEADER_V2_LEN: usize = 192;
/// Superblock magic.
pub const JOURNAL_SUPER_MAGIC: [u8; 8] = *b"R9BSUP01";
/// Record magic.
pub const JOURNAL_RECORD_MAGIC: [u8; 8] = *b"R9BREC01";
/// Superblock area occupies blocks 0 and 1.
pub const JOURNAL_DATA_START: u64 = 2;
/// Atomic commit marker for a committed record.
pub const JOURNAL_COMMIT_MARKER: u32 = 0x434D_4954;
/// Default maximum priority barriers.
pub const DEFAULT_MAX_PRIORITY_BARRIERS: usize = 16;
/// Default drain batch record bound.
pub const DEFAULT_BATCH_RECORDS: usize = 8;
/// Default drain batch byte bound.
pub const DEFAULT_BATCH_BYTES: usize = 32 * 1024;

/// Why a journal or block-device operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurstError {
    /// The device failed or refused the transfer.
    Io,
    /// The device/format is not usable for journaling.
    Unsupported,
    /// No valid superblock was found.
    NotFormatted,
    /// Untrusted on-disk metadata failed validation.
    Corrupt,
    /// Bounded capacity or worker queue is full.
    Full,
    /// A record payload or offset exceeds the bound.
    TooLarge,
    /// Zero-length writes are not journal records.
    EmptyWrite,
    /// Client id or lease generation is missing/invalid.
    InvalidIdentity,
    /// A record belongs to a stale lease generation.
    StaleGeneration,
    /// A replay proof or authority does not establish current ownership.
    NoAuthority,
    /// The caller is not privileged or a proof is malformed.
    Permission,
    /// A replay proof named different identity/range fields.
    InvalidProof,
}

impl BurstError {
    /// A static Plan 9 error word for this failure.
    pub const fn words(self) -> &'static str {
        match self {
            BurstError::Io => "burst journal: i/o error",
            BurstError::Unsupported => "burst journal: unsupported",
            BurstError::NotFormatted => "burst journal: not formatted",
            BurstError::Corrupt => "burst journal: corrupt metadata",
            BurstError::Full => "burst journal full",
            BurstError::TooLarge => "burst journal: record too large",
            BurstError::EmptyWrite => "burst journal: empty write",
            BurstError::InvalidIdentity => "burst journal: invalid lease identity",
            BurstError::StaleGeneration => "stale generation",
            BurstError::NoAuthority => "burst recovery: generation not authoritative",
            BurstError::Permission => "burst recovery: permission denied",
            BurstError::InvalidProof => "burst recovery: invalid proof",
        }
    }
}

/// Journal identity: authenticated client plus lease generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct LeaseIdentity {
    /// Authenticated pooled-client id.
    pub client_id: u32,
    /// Lease generation bound into the fence.
    pub lease_generation: u64,
}

/// One committed journal write record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalRecord {
    /// Monotonic sequence number (starts at 1).
    pub seq: u64,
    /// Client/generation identity.
    pub identity: LeaseIdentity,
    /// File qid path (stable range identity).
    pub qid_path: u64,
    /// Starting byte offset.
    pub offset: u64,
    /// Payload bytes.
    pub data: Vec<u8>,
    /// Stable operation key carried unchanged through recovery/retry.
    pub operation_key: Option<crate::operation::OperationKey>,
    /// 32-byte request fingerprint paired with `operation_key`.
    pub operation_fingerprint: Option<[u8; 32]>,
}

/// One quarantined undrained range exposed by the recovery interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuarantinedRange {
    /// Journal sequence of the quarantined record.
    pub seq: u64,
    /// File qid path.
    pub qid_path: u64,
    /// Client/generation identity of the quarantined write.
    pub identity: LeaseIdentity,
    /// Starting byte offset.
    pub offset: u64,
    /// Byte length.
    pub len: u64,
    /// Sticky reason it was quarantined.
    pub error: &'static str,
}

/// Crash-scan result returned by [`BurstBuffer::open`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Persisted recovery watermark.
    pub watermark: u64,
    /// Next sequence number after recovered records.
    pub next_seq: u64,
    /// Count of valid committed records above the watermark.
    pub recovered: usize,
    /// Their sequence numbers in ascending order.
    pub recovered_seqs: Vec<u64>,
    /// Checksummed uncommitted records ignored as partial/torn.
    pub ignored_uncommitted: usize,
    /// Records rejected by strict metadata/checksum validation.
    pub corrupt_records: usize,
}

/// A bounded journal configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurstConfig {
    /// Maximum active records (also capped by physical slots).
    pub max_records: usize,
    /// Maximum active payload bytes.
    pub max_bytes: usize,
    /// Maximum records per drain batch.
    pub batch_records: usize,
    /// Maximum payload bytes per drain batch.
    pub batch_bytes: usize,
    /// Maximum queued revocation priority barriers.
    pub max_priority_barriers: usize,
}

impl BurstConfig {
    /// Default limits: physical slot/byte bound, 8-record/32 KiB batches.
    pub const fn new() -> BurstConfig {
        BurstConfig {
            max_records: usize::MAX,
            max_bytes: usize::MAX,
            batch_records: DEFAULT_BATCH_RECORDS,
            batch_bytes: DEFAULT_BATCH_BYTES,
            max_priority_barriers: DEFAULT_MAX_PRIORITY_BARRIERS,
        }
    }

    /// Set record and payload byte capacity bounds.
    pub const fn with_capacity(records: usize, bytes: usize) -> BurstConfig {
        BurstConfig { max_records: records, max_bytes: bytes, ..BurstConfig::new() }
    }

    /// Set drain batch record and byte bounds.
    pub const fn with_batch_limits(mut self, records: usize, bytes: usize) -> BurstConfig {
        self.batch_records = records;
        self.batch_bytes = bytes;
        self
    }

    /// Set the revocation priority queue bound.
    pub const fn with_priority_bound(mut self, bound: usize) -> BurstConfig {
        self.max_priority_barriers = bound;
        self
    }
}

impl Default for BurstConfig {
    fn default() -> Self {
        BurstConfig::new()
    }
}

/// Safe block-device contract used by the journal.
///
/// `write_blocks(..., fua = true)` must make the written bytes durable
/// before returning `Ok`; `flush` persists all earlier writes.  `read_blocks`
/// returns current device-visible bytes.
pub trait BurstBlockDev: Send + Sync {
    /// Device logical block size in bytes (must be 4096 for the journal).
    fn block_size(&self) -> usize;
    /// Capacity in logical blocks.
    fn block_count(&self) -> u64;
    /// Read a contiguous run of whole blocks.
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> core::result::Result<(), BurstError>;
    /// Write a contiguous run of whole blocks; `fua` requests a durable
    /// write (write + FUA/flush), `fua == false` is cacheable.
    fn write_blocks(&self, lba: u64, buf: &[u8], fua: bool) -> core::result::Result<(), BurstError>;
    /// Explicit device flush/cache barrier.
    fn flush(&self) -> core::result::Result<(), BurstError>;
}

/// Adapter from the existing 4 KiB [`SwapBlockDev`] seam to [`BurstBlockDev`].
///
/// `#S` exposes block reads/writes plus an explicit FLUSH primitive; the
/// journal/commit/watermark semantics live here, not in `#S`.
pub struct SwapBlockAdapter {
    dev: Arc<dyn SwapBlockDev>,
}

impl SwapBlockAdapter {
    /// Wrap a swap block device.
    pub fn new(dev: Arc<dyn SwapBlockDev>) -> SwapBlockAdapter {
        SwapBlockAdapter { dev }
    }

    /// The underlying swap device.
    pub fn inner(&self) -> Arc<dyn SwapBlockDev> {
        Arc::clone(&self.dev)
    }
}

fn map_swap_error(err: SwapBlkError) -> BurstError {
    match err {
        SwapBlkError::Io => BurstError::Io,
        SwapBlkError::Unsupported | SwapBlkError::TooLarge | SwapBlkError::NoSpace => {
            BurstError::Unsupported
        }
        _ => BurstError::Io,
    }
}

impl BurstBlockDev for SwapBlockAdapter {
    fn block_size(&self) -> usize {
        swap_blk::BLOCK_SIZE
    }

    fn block_count(&self) -> u64 {
        self.dev.total_blocks()
    }

    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> core::result::Result<(), BurstError> {
        if buf.is_empty() || !buf.len().is_multiple_of(swap_blk::BLOCK_SIZE) {
            return Err(BurstError::Io);
        }
        let blocks = (buf.len() / swap_blk::BLOCK_SIZE) as u64;
        if lba.checked_add(blocks).is_none_or(|end| end > self.dev.total_blocks()) {
            return Err(BurstError::Io);
        }
        self.dev.read_block(lba, buf).map_err(map_swap_error)
    }

    fn write_blocks(&self, lba: u64, buf: &[u8], fua: bool) -> core::result::Result<(), BurstError> {
        if buf.is_empty() || !buf.len().is_multiple_of(swap_blk::BLOCK_SIZE) {
            return Err(BurstError::Io);
        }
        let blocks = (buf.len() / swap_blk::BLOCK_SIZE) as u64;
        if lba.checked_add(blocks).is_none_or(|end| end > self.dev.total_blocks()) {
            return Err(BurstError::Io);
        }
        if fua {
            self.dev.write_block_fua(lba, buf).map_err(map_swap_error)
        } else {
            self.dev.write_block(lba, buf).map_err(map_swap_error)
        }
    }

    fn flush(&self) -> core::result::Result<(), BurstError> {
        self.dev.flush().map_err(map_swap_error)
    }
}

#[derive(Clone, Copy, Debug)]
struct Geometry {
    total_blocks: u64,
    slots: u64,
}

impl Geometry {
    fn from_device(dev: &dyn BurstBlockDev) -> core::result::Result<Geometry, BurstError> {
        if dev.block_size() != JOURNAL_BLOCK_SIZE {
            return Err(BurstError::Unsupported);
        }
        let total = dev.block_count();
        if total <= JOURNAL_DATA_START + u64::from(JOURNAL_RECORD_BLOCKS) - 1 {
            return Err(BurstError::TooLarge);
        }
        let data_blocks = total - JOURNAL_DATA_START;
        let slots = data_blocks / u64::from(JOURNAL_RECORD_BLOCKS);
        if slots == 0 {
            return Err(BurstError::TooLarge);
        }
        Ok(Geometry { total_blocks: total, slots })
    }

    fn record_lba(&self, seq: u64) -> u64 {
        let slot = (seq - 1) % self.slots;
        JOURNAL_DATA_START + slot * u64::from(JOURNAL_RECORD_BLOCKS)
    }

    fn slot_for_seq(&self, seq: u64) -> u64 {
        (seq - 1) % self.slots
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Superblock {
    total_blocks: u64,
    slots: u64,
    super_seq: u64,
    watermark: u64,
}

fn encode_superblock(sb: &Superblock) -> [u8; JOURNAL_BLOCK_SIZE] {
    let mut out = [0u8; JOURNAL_BLOCK_SIZE];
    out[0..8].copy_from_slice(&JOURNAL_SUPER_MAGIC);
    out[8..12].copy_from_slice(&JOURNAL_VERSION.to_le_bytes());
    out[12..16].copy_from_slice(&(JOURNAL_BLOCK_SIZE as u32).to_le_bytes());
    out[16..24].copy_from_slice(&sb.total_blocks.to_le_bytes());
    out[24..32].copy_from_slice(&JOURNAL_DATA_START.to_le_bytes());
    out[32..40].copy_from_slice(&sb.slots.to_le_bytes());
    out[40..48].copy_from_slice(&sb.super_seq.to_le_bytes());
    out[48..56].copy_from_slice(&sb.watermark.to_le_bytes());
    out[56..60].copy_from_slice(&JOURNAL_RECORD_BLOCKS.to_le_bytes());
    let sum = crypto::mac::blake3_hash(&out[..64]);
    out[64..96].copy_from_slice(&sum);
    out
}

fn decode_superblock(
    bytes: &[u8],
    geometry: &Geometry,
) -> core::result::Result<Option<Superblock>, BurstError> {
    if bytes.len() != JOURNAL_BLOCK_SIZE {
        return Err(BurstError::Corrupt);
    }
    if bytes[..JOURNAL_BLOCK_SIZE].iter().all(|&b| b == 0) {
        return Ok(None);
    }
    if bytes[0..8] != JOURNAL_SUPER_MAGIC {
        return Err(BurstError::Corrupt);
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4"));
    if !matches!(version, JOURNAL_VERSION | JOURNAL_VERSION_V1) {
        return Err(BurstError::Corrupt);
    }
    let block_size = u32::from_le_bytes(bytes[12..16].try_into().expect("4"));
    if block_size as usize != JOURNAL_BLOCK_SIZE {
        return Err(BurstError::Corrupt);
    }
    let total_blocks = u64::from_le_bytes(bytes[16..24].try_into().expect("8"));
    let data_start = u64::from_le_bytes(bytes[24..32].try_into().expect("8"));
    let slots = u64::from_le_bytes(bytes[32..40].try_into().expect("8"));
    let super_seq = u64::from_le_bytes(bytes[40..48].try_into().expect("8"));
    let watermark = u64::from_le_bytes(bytes[48..56].try_into().expect("8"));
    let record_blocks = u32::from_le_bytes(bytes[56..60].try_into().expect("4"));
    if total_blocks != geometry.total_blocks
        || data_start != JOURNAL_DATA_START
        || slots != geometry.slots
        || record_blocks != JOURNAL_RECORD_BLOCKS
        || super_seq == 0
        || watermark == u64::MAX
    {
        return Err(BurstError::Corrupt);
    }
    let reserved = u32::from_le_bytes(bytes[60..64].try_into().expect("4"));
    if reserved != 0 || bytes[96..].iter().any(|&b| b != 0) {
        return Err(BurstError::Corrupt);
    }
    let expected = crypto::mac::blake3_hash(&bytes[..64]);
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= expected[i] ^ bytes[64 + i];
    }
    if diff != 0 {
        return Err(BurstError::Corrupt);
    }
    Ok(Some(Superblock { total_blocks, slots, super_seq, watermark }))
}

fn encode_record(record: &JournalRecord, commit_marker: u32) -> core::result::Result<Vec<u8>, BurstError> {
    if record.data.is_empty() {
        return Err(BurstError::EmptyWrite);
    }
    if record.data.len() > MAX_RECORD_PAYLOAD {
        return Err(BurstError::TooLarge);
    }
    if record.identity.client_id == 0 || record.identity.lease_generation == 0 {
        return Err(BurstError::InvalidIdentity);
    }
    if record.seq == 0 {
        return Err(BurstError::Corrupt);
    }
    if record.offset.checked_add(record.data.len() as u64).is_none() {
        return Err(BurstError::TooLarge);
    }
    let mut out = vec![0u8; JOURNAL_RECORD_BYTES];
    out[0..8].copy_from_slice(&JOURNAL_RECORD_MAGIC);
    out[8..12].copy_from_slice(&JOURNAL_VERSION.to_le_bytes());
    out[12..16].copy_from_slice(&commit_marker.to_le_bytes());
    out[16..24].copy_from_slice(&record.seq.to_le_bytes());
    out[24..32].copy_from_slice(&record.identity.lease_generation.to_le_bytes());
    out[32..36].copy_from_slice(&record.identity.client_id.to_le_bytes());
    out[36..40].copy_from_slice(&(record.data.len() as u32).to_le_bytes());
    out[40..48].copy_from_slice(&record.qid_path.to_le_bytes());
    out[48..56].copy_from_slice(&record.offset.to_le_bytes());
    if let Some(key) = &record.operation_key {
        out[56..72].copy_from_slice(&key.export_id);
        out[72..88].copy_from_slice(&key.logical_session_id);
        out[88..104].copy_from_slice(&key.operation_id);
    }
    if let Some(fp) = &record.operation_fingerprint {
        out[104..136].copy_from_slice(fp);
    }
    out[JOURNAL_HEADER_V2_LEN..JOURNAL_HEADER_V2_LEN + record.data.len()]
        .copy_from_slice(&record.data);
    let mut hasher_input = Vec::with_capacity(136 + record.data.len());
    hasher_input.extend_from_slice(&out[..136]);
    hasher_input.extend_from_slice(&record.data);
    let sum = crypto::mac::blake3_hash(&hasher_input);
    out[136..168].copy_from_slice(&sum);
    Ok(out)
}

enum RecordSlot {
    Empty,
    Uncommitted,
    Valid(JournalRecord),
    Legacy(JournalRecord),
    Corrupt,
}

fn decode_record(bytes: &[u8]) -> RecordSlot {
    if bytes.len() != JOURNAL_RECORD_BYTES {
        return RecordSlot::Corrupt;
    }
    if bytes.iter().all(|&b| b == 0) {
        return RecordSlot::Empty;
    }
    if bytes[0..8] != JOURNAL_RECORD_MAGIC {
        return RecordSlot::Corrupt;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4"));
    let marker = u32::from_le_bytes(bytes[12..16].try_into().expect("4"));
    if marker == 0 {
        return RecordSlot::Uncommitted;
    }
    if marker != JOURNAL_COMMIT_MARKER {
        return RecordSlot::Corrupt;
    }
    let seq = u64::from_le_bytes(bytes[16..24].try_into().expect("8"));
    let lease_generation = u64::from_le_bytes(bytes[24..32].try_into().expect("8"));
    let client_id = u32::from_le_bytes(bytes[32..36].try_into().expect("4"));
    let payload_len = u32::from_le_bytes(bytes[36..40].try_into().expect("4")) as usize;
    let qid_path = u64::from_le_bytes(bytes[40..48].try_into().expect("8"));
    let offset = u64::from_le_bytes(bytes[48..56].try_into().expect("8"));
    if !matches!(version, JOURNAL_VERSION | JOURNAL_VERSION_V1) {
        return RecordSlot::Corrupt;
    }
    let header_len = if version == JOURNAL_VERSION { JOURNAL_HEADER_V2_LEN } else { JOURNAL_HEADER_LEN };
    if seq == 0
        || client_id == 0
        || lease_generation == 0
        || payload_len == 0
        || payload_len > MAX_RECORD_PAYLOAD
        || offset.checked_add(payload_len as u64).is_none()
        || header_len + payload_len > JOURNAL_RECORD_BYTES
    {
        return RecordSlot::Corrupt;
    }
    if bytes[header_len + payload_len..].iter().any(|&b| b != 0) {
        return RecordSlot::Corrupt;
    }
    let (operation_key, operation_fingerprint) = if version == JOURNAL_VERSION {
        if bytes[168..JOURNAL_HEADER_V2_LEN].iter().any(|&b| b != 0) {
            return RecordSlot::Corrupt;
        }
        let key_bytes = &bytes[56..104];
        let fp_bytes = &bytes[104..136];
        let has_key = key_bytes.iter().any(|&b| b != 0);
        let has_fp = fp_bytes.iter().any(|&b| b != 0);
        if has_key != has_fp {
            return RecordSlot::Corrupt;
        }
        if has_key {
            let mut export_id = [0u8; 16];
            let mut logical_session_id = [0u8; 16];
            let mut operation_id = [0u8; 16];
            export_id.copy_from_slice(&key_bytes[0..16]);
            logical_session_id.copy_from_slice(&key_bytes[16..32]);
            operation_id.copy_from_slice(&key_bytes[32..48]);
            let key = crate::operation::OperationKey {
                export_id,
                logical_session_id,
                operation_id,
            };
            if !key.valid() {
                return RecordSlot::Corrupt;
            }
            let mut fp = [0u8; 32];
            fp.copy_from_slice(fp_bytes);
            if !fp.iter().any(|&b| b != 0) {
                return RecordSlot::Corrupt;
            }
            (Some(key), Some(fp))
        } else {
            (None, None)
        }
    } else {
        // Legacy v1 layout: reserved header bytes and checksum over [..64]+payload.
        if bytes[56..64].iter().any(|&b| b != 0)
            || bytes[96..JOURNAL_HEADER_LEN].iter().any(|&b| b != 0)
        {
            return RecordSlot::Corrupt;
        }
        (None, None)
    };
    let payload = &bytes[header_len..header_len + payload_len];
    let expected = if version == JOURNAL_VERSION {
        let mut input = Vec::with_capacity(136 + payload_len);
        input.extend_from_slice(&bytes[..136]);
        input.extend_from_slice(payload);
        crypto::mac::blake3_hash(&input)
    } else {
        let mut input = Vec::with_capacity(64 + payload_len);
        input.extend_from_slice(&bytes[..64]);
        input.extend_from_slice(payload);
        crypto::mac::blake3_hash(&input)
    };
    let checksum_at = if version == JOURNAL_VERSION { 136 } else { 64 };
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= expected[i] ^ bytes[checksum_at + i];
    }
    if diff != 0 {
        return RecordSlot::Corrupt;
    }
    let record = JournalRecord {
        seq,
        identity: LeaseIdentity { client_id, lease_generation },
        qid_path,
        offset,
        data: payload.to_vec(),
        operation_key,
        operation_fingerprint,
    };
    if version == JOURNAL_VERSION_V1 {
        RecordSlot::Legacy(record)
    } else {
        RecordSlot::Valid(record)
    }
}
struct StoredEntry {
    record: JournalRecord,
    durable: bool,
    quarantine_error: Option<&'static str>,
}

struct JournalState {
    dev: Arc<dyn BurstBlockDev>,
    geometry: Geometry,
    config: BurstConfig,
    max_records: usize,
    max_bytes: usize,
    active_slot: u64,
    super_seq: u64,
    watermark: u64,
    next_seq: u64,
    entries: BTreeMap<u64, StoredEntry>,
    payload_bytes: usize,
    priority: VecDeque<PriorityBarrier>,
}

impl JournalState {
    fn sync_superblock(&mut self, watermark: u64) -> core::result::Result<(), BurstError> {
        let seq = self
            .super_seq
            .checked_add(1)
            .ok_or(BurstError::Corrupt)?;
        let target = if self.active_slot == 0 { 1 } else { 0 };
        let sb = Superblock {
            total_blocks: self.geometry.total_blocks,
            slots: self.geometry.slots,
            super_seq: seq,
            watermark,
        };
        let bytes = encode_superblock(&sb);
        self.dev.write_blocks(target, &bytes, true)?;
        self.active_slot = target;
        self.super_seq = seq;
        self.watermark = watermark;
        Ok(())
    }

    fn append(
        &mut self,
        identity: LeaseIdentity,
        qid_path: u64,
        offset: u64,
        data: &[u8],
        operation_key: Option<crate::operation::OperationKey>,
        operation_fingerprint: Option<[u8; 32]>,
    ) -> core::result::Result<u64, BurstError> {
        if data.is_empty() {
            return Err(BurstError::EmptyWrite);
        }
        if data.len() > MAX_RECORD_PAYLOAD {
            return Err(BurstError::TooLarge);
        }
        if identity.client_id == 0 || identity.lease_generation == 0 {
            return Err(BurstError::InvalidIdentity);
        }
        if offset.checked_add(data.len() as u64).is_none() {
            return Err(BurstError::TooLarge);
        }
        if self.entries.len() >= self.max_records
            || self.payload_bytes.saturating_add(data.len()) > self.max_bytes
        {
            return Err(BurstError::Full);
        }
        let seq = self.next_seq;
        let slot = self.geometry.slot_for_seq(seq);
        if self.entries.keys().any(|&existing| self.geometry.slot_for_seq(existing) == slot) {
            return Err(BurstError::Full);
        }
        if operation_key.is_some() != operation_fingerprint.is_some() {
            return Err(BurstError::InvalidIdentity);
        }
        let record = JournalRecord {
            seq,
            identity,
            qid_path,
            offset,
            data: data.to_vec(),
            operation_key,
            operation_fingerprint,
        };
        let lba = self.geometry.record_lba(seq);
        let uncommitted = encode_record(&record, 0)?;
        if let Err(err) = self.dev.write_blocks(lba, &uncommitted, false) {
            return Err(err);
        }
        if let Err(err) = self.dev.flush() {
            return Err(err);
        }
        let committed = encode_record(&record, JOURNAL_COMMIT_MARKER)?;
        if let Err(err) = self.dev.write_blocks(lba, &committed, true) {
            return Err(err);
        }
        self.payload_bytes += record.data.len();
        self.next_seq = seq.checked_add(1).ok_or(BurstError::Corrupt)?;
        self.entries.insert(
            seq,
            StoredEntry { record, durable: false, quarantine_error: None },
        );
        Ok(seq)
    }
}

/// Promote a stored entry's durable flag and reclaim the contiguous durable
/// prefix only after persisting the new watermark.
fn persist_and_reclaim(state: &mut JournalState) -> core::result::Result<usize, BurstError> {
    let mut new_watermark = state.watermark;
    for (&seq, entry) in state.entries.iter() {
        if entry.durable {
            new_watermark = seq;
        } else {
            break;
        }
    }
    if new_watermark == state.watermark {
        return Ok(0);
    }
    state.sync_superblock(new_watermark)?;
    let reclaimed: Vec<u64> = state
        .entries
        .range(..=new_watermark)
        .map(|(&seq, _)| seq)
        .collect();
    for seq in &reclaimed {
        if let Some(entry) = state.entries.remove(seq) {
            state.payload_bytes = state.payload_bytes.saturating_sub(entry.record.data.len());
        }
    }
    Ok(reclaimed.len())
}

/// One drain batch of same-identity, same-qid records in journal order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainBatch {
    /// Client/generation identity fenced on every record.
    pub identity: LeaseIdentity,
    /// File qid path.
    pub qid_path: u64,
    /// Ordered records.
    pub records: Vec<JournalRecord>,
}

/// A pending revocation barrier prioritized over normal drain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorityBarrier {
    /// File qid path whose undrained ranges must drain first.
    pub qid_path: u64,
    /// Lease generation being revoked.
    pub identity: LeaseIdentity,
}

/// Bounded journal/worker statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BurstStats {
    /// Active non-reclaimed records (pending + durable holes + quarantined).
    pub records: usize,
    /// Active payload bytes.
    pub bytes: usize,
    /// Pending (drainable) records.
    pub pending_records: usize,
    /// Pending payload bytes.
    pub pending_bytes: usize,
    /// Quarantined records.
    pub quarantined_records: usize,
    /// Effective record bound.
    pub max_records: usize,
    /// Effective byte bound.
    pub max_bytes: usize,
    /// Priority barriers queued.
    pub priority_barriers: usize,
    /// Recovery watermark.
    pub watermark: u64,
    /// Next append sequence.
    pub next_seq: u64,
}

/// Outcome of one deterministic drain step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BurstStepOutcome {
    /// Records sent to the remote.
    pub records_sent: usize,
    /// Records reclaimed after remote durable commit.
    pub records_durable: usize,
    /// Records quarantined by this step.
    pub records_quarantined: usize,
    /// Successful Tsync barriers.
    pub syncs: usize,
    /// Revocation barriers serviced.
    pub barriers: usize,
    /// True when there was no work.
    pub idle: bool,
}

/// The shared bounded burst journal and drain queue.
pub struct BurstBuffer {
    inner: Lock<JournalState>,
}

impl BurstBuffer {
    /// Format a fresh journal on `dev` (wipes the record area).
    pub fn format(dev: Arc<dyn BurstBlockDev>, config: BurstConfig) -> core::result::Result<Arc<BurstBuffer>, BurstError> {
        let geometry = Geometry::from_device(dev.as_ref())?;
        let sb = Superblock {
            total_blocks: geometry.total_blocks,
            slots: geometry.slots,
            super_seq: 1,
            watermark: 0,
        };
        let bytes = encode_superblock(&sb);
        dev.write_blocks(0, &bytes, true)?;
        dev.write_blocks(1, &bytes, true)?;
        let zeros = vec![0u8; JOURNAL_BLOCK_SIZE * 16];
        let mut block = JOURNAL_DATA_START;
        while block < geometry.total_blocks {
            let remaining = (geometry.total_blocks - block).min(16) as usize;
            let len = remaining * JOURNAL_BLOCK_SIZE;
            dev.write_blocks(block, &zeros[..len], false)?;
            block += remaining as u64;
        }
        dev.flush()?;
        let max_records = config.max_records.min(geometry.slots as usize);
        let max_bytes = config
            .max_bytes
            .min((geometry.slots as usize).saturating_mul(MAX_RECORD_PAYLOAD));
        let state = JournalState {
            dev,
            geometry,
            config,
            max_records,
            max_bytes,
            active_slot: 1,
            super_seq: 1,
            watermark: 0,
            next_seq: 1,
            entries: BTreeMap::new(),
            payload_bytes: 0,
            priority: VecDeque::new(),
        };
        Ok(Arc::new(BurstBuffer { inner: Lock::new("burst-journal", state) }))
    }

    /// Re-open a journal, strictly validating metadata and recovering every
    /// committed record above the recovery watermark.
    pub fn open(
        dev: Arc<dyn BurstBlockDev>,
        config: BurstConfig,
    ) -> core::result::Result<(Arc<BurstBuffer>, RecoveryReport), BurstError> {
        let geometry = Geometry::from_device(dev.as_ref())?;
        let mut valid_sbs: Vec<(u64, u64, Superblock)> = Vec::new();
        let mut saw_bad = false;
        for slot in 0..2u64 {
            let mut buf = vec![0u8; JOURNAL_BLOCK_SIZE];
            dev.read_blocks(slot, &mut buf)?;
            match decode_superblock(&buf, &geometry) {
                Ok(Some(sb)) => valid_sbs.push((sb.super_seq, slot, sb)),
                Ok(None) => {}
                Err(_) => saw_bad = true,
            }
        }
        let Some((_, active_slot, sb)) = valid_sbs.into_iter().max_by_key(|(seq, slot, _)| (*seq, *slot)) else {
            return Err(if saw_bad { BurstError::Corrupt } else { BurstError::NotFormatted });
        };
        let watermark = sb.watermark;
        let mut entries: BTreeMap<u64, StoredEntry> = BTreeMap::new();
        let mut ignored_uncommitted = 0usize;
        let mut corrupt_records = 0usize;
        let mut buf = vec![0u8; JOURNAL_RECORD_BYTES];
        for slot in 0..geometry.slots {
            let lba = JOURNAL_DATA_START + slot * u64::from(JOURNAL_RECORD_BLOCKS);
            dev.read_blocks(lba, &mut buf)?;
            match decode_record(&buf) {
                RecordSlot::Empty => {}
                RecordSlot::Uncommitted => ignored_uncommitted += 1,
                RecordSlot::Corrupt => corrupt_records += 1,
                RecordSlot::Valid(record) => {
                    if geometry.slot_for_seq(record.seq) != slot {
                        corrupt_records += 1;
                        continue;
                    }
                    if record.seq <= watermark {
                        continue;
                    }
                    if entries.contains_key(&record.seq) {
                        corrupt_records += 1;
                        continue;
                    }
                    entries.insert(
                        record.seq,
                        StoredEntry { record, durable: false, quarantine_error: None },
                    );
                }
                RecordSlot::Legacy(record) => {
                    if geometry.slot_for_seq(record.seq) != slot {
                        corrupt_records += 1;
                        continue;
                    }
                    if record.seq <= watermark || entries.contains_key(&record.seq) {
                        continue;
                    }
                    entries.insert(
                        record.seq,
                        StoredEntry {
                            record,
                            durable: false,
                            quarantine_error: Some(
                                "burst recovery: legacy record missing operation identity",
                            ),
                        },
                    );
                }
            }
        }
        let max_record_seq = entries.keys().next_back().copied().unwrap_or(watermark);
        let next_seq = max_record_seq.saturating_add(1).max(watermark.saturating_add(1)).max(1);
        let recovered_seqs: Vec<u64> = entries.keys().copied().collect();
        let recovered = recovered_seqs.len();
        let payload_bytes: usize = entries.values().map(|e| e.record.data.len()).sum();
        let max_records = config.max_records.min(geometry.slots as usize);
        let max_bytes = config
            .max_bytes
            .min((geometry.slots as usize).saturating_mul(MAX_RECORD_PAYLOAD));
        let state = JournalState {
            dev,
            geometry,
            config,
            max_records,
            max_bytes,
            active_slot,
            super_seq: sb.super_seq,
            watermark,
            next_seq,
            entries,
            payload_bytes,
            priority: VecDeque::new(),
        };
        let report = RecoveryReport {
            watermark,
            next_seq,
            recovered,
            recovered_seqs,
            ignored_uncommitted,
            corrupt_records,
        };
        Ok((Arc::new(BurstBuffer { inner: Lock::new("burst-journal", state) }), report))
    }

    /// Append and persistently commit one write record.  Returns its sequence
    /// only after the body flush and FUA commit marker both succeed.
    pub fn append_write(
        &self,
        identity: LeaseIdentity,
        qid_path: u64,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u64, BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        state.append(identity, qid_path, offset, data, None, None)
    }

    /// Append one version-2 record carrying the stable operation key and
    /// 32-byte request fingerprint unchanged through recovery/retry.
    pub fn append_write_with_operation(
        &self,
        identity: LeaseIdentity,
        qid_path: u64,
        offset: u64,
        data: &[u8],
        operation_key: crate::operation::OperationKey,
        operation_fingerprint: [u8; 32],
    ) -> core::result::Result<u64, BurstError> {
        if !operation_key.valid() {
            return Err(BurstError::InvalidIdentity);
        }
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        state.append(
            identity,
            qid_path,
            offset,
            data,
            Some(operation_key),
            Some(operation_fingerprint),
        )
    }

    /// Next bounded drain batch in sequence order.  Batches never cross
    /// identities or qids, preserving generation fences and overlap order.
    pub fn next_drain_batch(&self) -> Option<DrainBatch> {
        self.next_drain_batch_inner(None)
    }

    /// Next bounded drain batch restricted to `qid_path` (used by barriers).
    pub fn next_drain_batch_for_qid(&self, qid_path: u64) -> Option<DrainBatch> {
        self.next_drain_batch_inner(Some(qid_path))
    }

    fn next_drain_batch_inner(&self, only_qid: Option<u64>) -> Option<DrainBatch> {
        let node = LockNode::new();
        let state = self.inner.lock(&node);
        let max_records = state.config.batch_records.max(1);
        let max_bytes = state.config.batch_bytes.max(1);
        let mut selected: Option<(LeaseIdentity, u64, Vec<JournalRecord>, usize)> = None;
        for entry in state.entries.values() {
            if entry.durable || entry.quarantine_error.is_some() {
                continue;
            }
            if let Some(qid) = only_qid
                && entry.record.qid_path != qid
            {
                continue;
            }
            let len = entry.record.data.len();
            match &mut selected {
                None => {
                    // A single record always forms a batch: bounded progress.
                    selected = Some((
                        entry.record.identity,
                        entry.record.qid_path,
                        vec![entry.record.clone()],
                        len,
                    ));
                }
                Some((identity, qid, records, bytes)) => {
                    if entry.record.identity != *identity
                        || entry.record.qid_path != *qid
                        || entry.record.operation_key
                            != records.first().and_then(|r| r.operation_key)
                    {
                        break;
                    }
                    if records.len() >= max_records || bytes.saturating_add(len) > max_bytes {
                        break;
                    }
                    records.push(entry.record.clone());
                    *bytes += len;
                }
            }
        }
        selected.map(|(identity, qid_path, records, _)| DrainBatch { identity, qid_path, records })
    }

    /// Mark all non-quarantined records for `qid_path` up to `up_to_seq` as
    /// remotely durable and reclaim the contiguous durable prefix.
    pub fn mark_durable_for_qid(
        &self,
        qid_path: u64,
        up_to_seq: u64,
    ) -> core::result::Result<usize, BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        for entry in state.entries.values_mut() {
            if entry.record.qid_path == qid_path
                && entry.record.seq <= up_to_seq
                && entry.quarantine_error.is_none()
            {
                entry.durable = true;
            }
        }
        persist_and_reclaim(&mut state)
    }

    /// Quarantine every undrained record of `qid_path`.
    pub fn quarantine_qid(
        &self,
        qid_path: u64,
        error: &'static str,
    ) -> core::result::Result<usize, BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        let mut count = 0usize;
        for entry in state.entries.values_mut() {
            if entry.record.qid_path == qid_path
                && !entry.durable
                && entry.quarantine_error.is_none()
            {
                entry.quarantine_error = Some(error);
                count += 1;
            }
        }
        Ok(count)
    }

    /// Quarantine undrained records matching a qid/generation identity.
    pub fn quarantine_generation(
        &self,
        qid_path: u64,
        lease_generation: u64,
        error: &'static str,
    ) -> core::result::Result<usize, BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        let mut count = 0usize;
        for entry in state.entries.values_mut() {
            if entry.record.qid_path == qid_path
                && entry.record.identity.lease_generation == lease_generation
                && !entry.durable
                && entry.quarantine_error.is_none()
            {
                entry.quarantine_error = Some(error);
                count += 1;
            }
        }
        Ok(count)
    }

    /// Snapshot quarantined ranges (identity, generation, range, error).
    pub fn quarantined(&self) -> Vec<QuarantinedRange> {
        let node = LockNode::new();
        let state = self.inner.lock(&node);
        state
            .entries
            .values()
            .filter_map(|entry| {
                entry.quarantine_error.map(|error| QuarantinedRange {
                    seq: entry.record.seq,
                    qid_path: entry.record.qid_path,
                    identity: entry.record.identity,
                    offset: entry.record.offset,
                    len: entry.record.data.len() as u64,
                    error,
                })
            })
            .collect()
    }

    fn replay_quarantined_with(
        &self,
        seq: u64,
        check: impl FnOnce(&QuarantinedRange) -> core::result::Result<(), BurstError>,
    ) -> core::result::Result<(), BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        let Some(entry) = state.entries.get(&seq) else {
            return Err(BurstError::InvalidProof);
        };
        let Some(error) = entry.quarantine_error else {
            return Err(BurstError::InvalidProof);
        };
        let range = QuarantinedRange {
            seq,
            qid_path: entry.record.qid_path,
            identity: entry.record.identity,
            offset: entry.record.offset,
            len: entry.record.data.len() as u64,
            error,
        };
        check(&range)?;
        if let Some(entry) = state.entries.get_mut(&seq) {
            entry.quarantine_error = None;
        }
        Ok(())
    }

    /// Queue a revocation barrier; bounded by `max_priority_barriers`.
    pub fn note_revoke_barrier(
        &self,
        qid_path: u64,
        identity: LeaseIdentity,
    ) -> core::result::Result<(), BurstError> {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        if state.priority.len() >= state.config.max_priority_barriers {
            return Err(BurstError::Full);
        }
        state.priority.push_back(PriorityBarrier { qid_path, identity });
        Ok(())
    }

    /// Pop the oldest revocation barrier.
    pub fn pop_priority_barrier(&self) -> Option<PriorityBarrier> {
        let node = LockNode::new();
        self.inner.lock(&node).priority.pop_front()
    }

    /// Forget a handled revocation barrier.
    pub fn clear_priority_barrier(&self, qid_path: u64, lease_generation: u64) {
        let node = LockNode::new();
        let mut state = self.inner.lock(&node);
        state.priority.retain(|barrier| {
            !(barrier.qid_path == qid_path
                && barrier.identity.lease_generation == lease_generation)
        });
    }

    /// Pending records for one qid in sequence order.
    pub fn pending_for_qid(&self, qid_path: u64) -> Vec<JournalRecord> {
        let node = LockNode::new();
        let state = self.inner.lock(&node);
        state
            .entries
            .values()
            .filter(|entry| {
                entry.record.qid_path == qid_path
                    && !entry.durable
                    && entry.quarantine_error.is_none()
            })
            .map(|entry| entry.record.clone())
            .collect()
    }

    /// Pending sequence numbers in order.
    pub fn pending_seqs(&self) -> Vec<u64> {
        let node = LockNode::new();
        let state = self.inner.lock(&node);
        state
            .entries
            .values()
            .filter(|entry| !entry.durable && entry.quarantine_error.is_none())
            .map(|entry| entry.record.seq)
            .collect()
    }

    /// Current bounded statistics.
    pub fn stats(&self) -> BurstStats {
        let node = LockNode::new();
        let state = self.inner.lock(&node);
        let mut pending_records = 0usize;
        let mut pending_bytes = 0usize;
        let mut quarantined_records = 0usize;
        for entry in state.entries.values() {
            if entry.quarantine_error.is_some() {
                quarantined_records += 1;
            } else if !entry.durable {
                pending_records += 1;
                pending_bytes += entry.record.data.len();
            }
        }
        BurstStats {
            records: state.entries.len(),
            bytes: state.payload_bytes,
            pending_records,
            pending_bytes,
            quarantined_records,
            max_records: state.max_records,
            max_bytes: state.max_bytes,
            priority_barriers: state.priority.len(),
            watermark: state.watermark,
            next_seq: state.next_seq,
        }
    }

    /// The underlying block device.
    pub fn device(&self) -> Arc<dyn BurstBlockDev> {
        let node = LockNode::new();
        Arc::clone(&self.inner.lock(&node).dev)
    }
}

/// Proof presented to replay a quarantined range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayProof {
    /// Authority identifier the recovery policy expects.
    pub authority_id: u32,
    /// Range's file qid path.
    pub qid_path: u64,
    /// Range owner client id.
    pub client_id: u32,
    /// Range lease generation.
    pub lease_generation: u64,
    /// Generation observed as currently authoritative.
    pub observed_generation: u64,
}

/// Caller identity for the privileged recovery interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryCaller {
    /// Caller uid/principal id checked by the policy.
    pub uid: u32,
}

/// Privilege + authority policy for quarantine disclosure and replay.
pub trait RecoveryAuthority: Send + Sync {
    /// Stable authority id expected in proofs.
    fn authority_id(&self) -> u32;
    /// Whether `caller` may list/replay quarantined ranges.
    fn is_privileged(&self, caller: &RecoveryCaller) -> bool;
    /// Explicit proof that the quarantined generation is still authoritative.
    fn prove_current(&self, proof: &ReplayProof) -> bool;
}

/// Privileged recovery interface exposing quarantined ranges and guarded
/// replay.  Replay only requeues a range when both the proof and the policy
/// confirm the generation is still current; otherwise it stays quarantined.
pub struct RecoveryInterface {
    buffer: Arc<BurstBuffer>,
    authority: Arc<dyn RecoveryAuthority>,
    caller: RecoveryCaller,
}

impl RecoveryInterface {
    /// Build a recovery interface tied to one caller and policy.
    pub fn new(
        buffer: Arc<BurstBuffer>,
        authority: Arc<dyn RecoveryAuthority>,
        caller: RecoveryCaller,
    ) -> RecoveryInterface {
        RecoveryInterface { buffer, authority, caller }
    }

    /// List quarantined ranges (privileged only; bounded by journal capacity).
    pub fn list_quarantine(&self) -> core::result::Result<Vec<QuarantinedRange>, BurstError> {
        if !self.authority.is_privileged(&self.caller) {
            return Err(BurstError::Permission);
        }
        Ok(self.buffer.quarantined())
    }

    /// Replay one quarantined range only when explicit proof and authority
    /// confirm the generation is still current.
    pub fn replay(
        &self,
        seq: u64,
        proof: &ReplayProof,
    ) -> core::result::Result<(), BurstError> {
        if !self.authority.is_privileged(&self.caller) {
            return Err(BurstError::Permission);
        }
        if proof.authority_id != self.authority.authority_id() {
            return Err(BurstError::InvalidProof);
        }
        self.buffer.replay_quarantined_with(seq, |range| {
            if proof.qid_path != range.qid_path
                || proof.client_id != range.identity.client_id
                || proof.lease_generation != range.identity.lease_generation
            {
                return Err(BurstError::InvalidProof);
            }
            if proof.observed_generation != proof.lease_generation {
                return Err(BurstError::NoAuthority);
            }
            if !self.authority.prove_current(proof) {
                return Err(BurstError::NoAuthority);
            }
            Ok(())
        })
    }
}

/// A drainable session/transport target registered with the kproc worker.
pub trait BurstDrainTarget: Send + Sync {
    /// Whether there is queued journal/barrier work.
    fn burst_has_work(&self) -> bool;
    /// Perform one deterministic bounded drain step.
    fn burst_drain_step(&self) -> core::result::Result<BurstStepOutcome, &'static str>;
}

static DRAIN_TARGETS: Lock<Vec<Weak<dyn BurstDrainTarget>>> =
    Lock::new("burst-drain-targets", Vec::new());

/// Register a weak drain target; duplicate registrations are ignored.
pub fn register_drain_target(target: &Arc<dyn BurstDrainTarget>) -> bool {
    let node = LockNode::new();
    let mut list = DRAIN_TARGETS.lock(&node);
    list.retain(|weak| weak.upgrade().is_some());
    if list
        .iter()
        .any(|weak| weak.upgrade().is_some_and(|existing| Arc::ptr_eq(&existing, target)))
    {
        return false;
    }
    list.push(Arc::downgrade(target));
    true
}

/// Deterministically step every live drain target once; returns how many
/// targets did work not idle.  Safe to call from host tests and the kproc
/// worker.
pub fn step_drain_targets() -> usize {
    let targets: Vec<Arc<dyn BurstDrainTarget>> = {
        let node = LockNode::new();
        let mut list = DRAIN_TARGETS.lock(&node);
        list.retain(|weak| weak.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    };
    let mut worked = 0usize;
    for target in targets {
        if !target.burst_has_work() {
            continue;
        }
        match target.burst_drain_step() {
            Ok(outcome) if !outcome.idle => worked += 1,
            Ok(_) => {}
            Err(_) => worked += 1,
        }
    }
    worked
}

/// kproc entry point for the asynchronous burst drain worker.
pub fn burst_drain_worker_entry() -> ! {
    loop {
        let worked = step_drain_targets();
        if worked == 0 {
            if crate::kproc::hooks().is_some() {
                let _ = crate::kproc::sleep_ms(10);
            } else {
                core::hint::spin_loop();
            }
        } else {
            let _ = crate::kproc::yield_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::swap_blk::RamSwapDisk;

    #[test]
    fn swap_block_adapter_propagates_explicit_flush_and_fua() {
        let disk = RamSwapDisk::new(16);
        let dev: Arc<dyn BurstBlockDev> = Arc::new(SwapBlockAdapter::new(disk.clone()));
        let buffer = BurstBuffer::format(Arc::clone(&dev), BurstConfig::new()).expect("format");
        assert!(disk.flushes() > 0, "format stages then flushes its data wipe");
        assert!(disk.fua_writes() > 0, "format commits superblocks with FUA");
        let flush0 = disk.flushes();
        let fua0 = disk.fua_writes();
        let id = LeaseIdentity { client_id: 1, lease_generation: 7 };
        assert_eq!(buffer.append_write(id, 9, 0, b"abc").expect("append"), 1);
        assert!(disk.flushes() > flush0, "body flush reaches the block device");
        assert!(disk.fua_writes() > fua0, "commit FUA reaches the block device");
        drop(buffer);
        let (reopened, report) =
            BurstBuffer::open(dev, BurstConfig::new()).expect("reopen through adapter");
        assert_eq!(report.recovered_seqs, vec![1]);
        assert_eq!(reopened.pending_for_qid(9)[0].data, b"abc");
    }
}
