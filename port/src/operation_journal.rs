//! Versioned durable local operation journal (`R9DSOPR\0`) for plan 06-21.
//!
//! Records are separate from the burst watermark log.  Intent and Completion
//! records each perform one explicit durable barrier (`append` then
//! `barrier`), and unresolved intents are retained until an authoritative
//! backend/operator resolution.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crypto::mac::Blake3;
use venti::blockdev::{BlockDevice, DurableBlockDevice};

use crate::operation::{
    OperationId, OperationKey, ERR_CONFLICT, ERR_JOURNAL_FULL,
};

pub const JOURNAL_MAGIC: &[u8; 8] = b"R9DSOPR\0";
pub const DIGEST_LABEL: &[u8] = b"r9 domstate opr\0";
pub const MAX_RECORDS: usize = 4096;
pub const MAX_REPLY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SINGLE_REPLY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CANONICAL_OP: usize = 1024 * 1024;
pub const MAX_FENCE_DETAIL: usize = 1024;
pub const MAX_REPLY_CHUNKS: usize = 256;
pub const MAX_REPLY_CHUNK: usize = 65_536;

pub const KIND_INTENT: u8 = 1;
pub const KIND_COMPLETION: u8 = 2;
pub const KIND_FENCE: u8 = 3;

pub const FENCE_COMPLETION_BARRIER_FAILED: u8 = 1;
pub const FENCE_BACKEND_INDETERMINATE: u8 = 2;
pub const FENCE_BACKEND_UNSUPPORTED: u8 = 3;
pub const FENCE_OPERATOR_FENCE: u8 = 4;

pub fn is_mutating_opcode(opcode: u16) -> bool {
    matches!(opcode, 112 | 114 | 118 | 120 | 122 | 126 | 130 | 132)
}

fn digest_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Blake3::new();
    h.update(DIGEST_LABEL);
    for part in parts {
        h.update(part);
    }
    h.finalize()
}

fn nonzero(value: &[u8]) -> bool {
    value.iter().any(|&b| b != 0)
}

fn u16_at(raw: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([raw[at], raw[at + 1]])
}
fn u32_at(raw: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(raw[at..at + 4].try_into().expect("4"))
}
fn u64_at(raw: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(raw[at..at + 8].try_into().expect("8"))
}
fn id_at(raw: &[u8], at: usize) -> [u8; 16] {
    raw[at..at + 16].try_into().expect("16")
}
fn hash_at(raw: &[u8], at: usize) -> [u8; 32] {
    raw[at..at + 32].try_into().expect("32")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationHeader {
    pub kind: u8,
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub operation_id: OperationId,
    pub session_version: u64,
    pub request_fingerprint: [u8; 32],
}

impl OperationHeader {
    fn validate(&self) -> Result<(), &'static str> {
        if !matches!(self.kind, KIND_INTENT | KIND_COMPLETION | KIND_FENCE) {
            return Err("bad kind");
        }
        if !nonzero(&self.operation_id) {
            return Err("operation_id");
        }
        if !nonzero(&self.export_id) || !nonzero(&self.logical_session_id) {
            return Err("scope");
        }
        if self.session_version == 0 {
            return Err("operation journal: session_version");
        }
        if !nonzero(&self.request_fingerprint) {
            return Err("operation journal: request_fingerprint");
        }
        Ok(())
    }

    fn push(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(JOURNAL_MAGIC);
        out.push(self.kind);
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        out.extend_from_slice(&self.operation_id);
        out.extend_from_slice(&self.session_version.to_le_bytes());
        out.extend_from_slice(&self.request_fingerprint);
    }

    fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        if raw.len() < 97 + 32 {
            return Err("operation journal: truncated");
        }
        if &raw[..8] != JOURNAL_MAGIC {
            return Err("bad magic");
        }
        let header = Self {
            kind: raw[8],
            export_id: id_at(raw, 9),
            logical_session_id: id_at(raw, 25),
            operation_id: id_at(raw, 41),
            session_version: u64_at(raw, 57),
            request_fingerprint: hash_at(raw, 65),
        };
        header.validate()?;
        Ok(header)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentRecord {
    pub header: OperationHeader,
    pub opcode: u16,
    pub dev: u32,
    pub devno: u32,
    pub qid_path: u64,
    pub quota_reservation_id: [u8; 16],
    pub expected_preconditions_digest: [u8; 32],
    pub backend_token: [u8; 16],
    pub canonical_operation: Vec<u8>,
    pub digest: [u8; 32],
}

impl IntentRecord {
    pub fn new(
        header: OperationHeader,
        opcode: u16,
        object: (u32, u32, u64),
        quota_reservation_id: [u8; 16],
        expected_preconditions: &[u8],
        backend_token: [u8; 16],
        canonical_operation: Vec<u8>,
    ) -> Result<Self, &'static str> {
        let mut h = header;
        h.kind = KIND_INTENT;
        h.validate()?;
        if !is_mutating_opcode(opcode) {
            return Err("nonmutating opcode");
        }
        if !nonzero(&quota_reservation_id) {
            return Err("quota_reservation_id");
        }
        if !nonzero(&backend_token) {
            return Err("backend_token");
        }
        if canonical_operation.is_empty() || canonical_operation.len() > MAX_CANONICAL_OP {
            return Err("canonical_operation_len");
        }
        let mut ph = Blake3::new();
        ph.update(b"r9 domstate preconditions\0");
        ph.update(expected_preconditions);
        let preconditions = ph.finalize();
        if !nonzero(&preconditions) {
            return Err("operation journal: preconditions");
        }
        let mut rec = Self {
            header: h,
            opcode,
            dev: object.0,
            devno: object.1,
            qid_path: object.2,
            quota_reservation_id,
            expected_preconditions_digest: preconditions,
            backend_token,
            canonical_operation,
            digest: [0u8; 32],
        };
        let raw = rec.encode_without_digest();
        rec.digest = digest_parts(&[&raw]);
        Ok(rec)
    }

    fn encode_without_digest(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(215 + self.canonical_operation.len());
        let mut h = self.header;
        h.kind = KIND_INTENT;
        h.push(&mut out);
        out.extend_from_slice(&self.opcode.to_le_bytes());
        out.extend_from_slice(&self.dev.to_le_bytes());
        out.extend_from_slice(&self.devno.to_le_bytes());
        out.extend_from_slice(&self.qid_path.to_le_bytes());
        out.extend_from_slice(&self.quota_reservation_id);
        out.extend_from_slice(&self.expected_preconditions_digest);
        out.extend_from_slice(&self.backend_token);
        out.extend_from_slice(&(self.canonical_operation.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.canonical_operation);
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_without_digest();
        out.extend_from_slice(&self.digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        let header = OperationHeader::decode(raw)?;
        if header.kind != KIND_INTENT {
            return Err("bad kind");
        }
        if raw.len() < 215 {
            return Err("operation journal: truncated");
        }
        let opcode = u16_at(raw, 97);
        if !is_mutating_opcode(opcode) {
            return Err("nonmutating opcode");
        }
        let quota_reservation_id = id_at(raw, 115);
        if !nonzero(&quota_reservation_id) {
            return Err("quota_reservation_id");
        }
        let preconditions = hash_at(raw, 131);
        if !nonzero(&preconditions) {
            return Err("operation journal: preconditions");
        }
        let backend_token = id_at(raw, 163);
        if !nonzero(&backend_token) {
            return Err("backend_token");
        }
        let op_len = u32_at(raw, 179) as usize;
        if op_len == 0 || op_len > MAX_CANONICAL_OP {
            return Err("canonical_operation_len");
        }
        let end = 183usize.checked_add(op_len).ok_or("canonical_operation_len")?;
        if raw.len() != end + 32 {
            return Err("exact length mismatch");
        }
        let trailing = hash_at(raw, end);
        if trailing != digest_parts(&[&raw[..end]]) {
            return Err("trailing digest mismatch");
        }
        Ok(Self {
            header,
            opcode,
            dev: u32_at(raw, 99),
            devno: u32_at(raw, 103),
            qid_path: u64_at(raw, 107),
            quota_reservation_id,
            expected_preconditions_digest: preconditions,
            backend_token,
            canonical_operation: raw[183..end].to_vec(),
            digest: trailing,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionRecord {
    pub header: OperationHeader,
    pub actual_bytes: u64,
    pub actual_ops: u64,
    pub actual_fid_delta: i32,
    pub quota_reservation_id: [u8; 16],
    pub reply: Vec<u8>,
    pub chunks: Vec<Vec<u8>>,
    pub digest: [u8; 32],
}

impl CompletionRecord {
    pub fn new(
        header: OperationHeader,
        actual_bytes: u64,
        actual_ops: u64,
        actual_fid_delta: i32,
        quota_reservation_id: [u8; 16],
        reply: Vec<u8>,
    ) -> Result<Self, &'static str> {
        let mut h = header;
        h.kind = KIND_COMPLETION;
        h.validate()?;
        if !nonzero(&quota_reservation_id) {
            return Err("quota_reservation_id");
        }
        if reply.len() > MAX_SINGLE_REPLY_BYTES {
            return Err(ERR_JOURNAL_FULL);
        }
        let chunks = split_reply(&reply)?;
        let mut rec = Self {
            header: h,
            actual_bytes,
            actual_ops,
            actual_fid_delta,
            quota_reservation_id,
            reply,
            chunks,
            digest: [0u8; 32],
        };
        let raw = rec.encode_without_digest();
        rec.digest = digest_parts(&[&raw]);
        Ok(rec)
    }

    fn encode_without_digest(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(171 + self.reply.len());
        let mut h = self.header;
        h.kind = KIND_COMPLETION;
        h.push(&mut out);
        out.extend_from_slice(&self.actual_bytes.to_le_bytes());
        out.extend_from_slice(&self.actual_ops.to_le_bytes());
        out.extend_from_slice(&self.actual_fid_delta.to_le_bytes());
        out.extend_from_slice(&self.quota_reservation_id);
        out.extend_from_slice(&(self.reply.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.chunks.len() as u16).to_le_bytes());
        for chunk in &self.chunks {
            out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_without_digest();
        out.extend_from_slice(&self.digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        let header = OperationHeader::decode(raw)?;
        if header.kind != KIND_COMPLETION {
            return Err("bad kind");
        }
        if raw.len() < 139 + 32 {
            return Err("operation journal: truncated");
        }
        let actual_bytes = u64_at(raw, 97);
        let actual_ops = u64_at(raw, 105);
        let actual_fid_delta = i32::from_le_bytes(raw[113..117].try_into().expect("4"));
        let quota_reservation_id = id_at(raw, 117);
        if !nonzero(&quota_reservation_id) {
            return Err("quota_reservation_id");
        }
        let reply_total = u32_at(raw, 133) as usize;
        if reply_total > MAX_SINGLE_REPLY_BYTES {
            return Err(ERR_JOURNAL_FULL);
        }
        let chunk_count = u16_at(raw, 137) as usize;
        if chunk_count > MAX_REPLY_CHUNKS {
            return Err("operation journal: chunk count out of bounds");
        }
        if reply_total == 0 && chunk_count != 0 {
            return Err("operation journal: zero reply requires zero chunks");
        }
        if reply_total != 0 && chunk_count == 0 {
            return Err("operation journal: nonzero reply requires chunks");
        }
        let mut off = 139usize;
        let mut chunks = Vec::with_capacity(chunk_count);
        let mut sum = 0usize;
        for i in 0..chunk_count {
            if raw.len() < off + 4 + 32 {
                return Err("chunk truncated");
            }
            let clen = u32_at(raw, off) as usize;
            off += 4;
            if clen == 0 || clen > MAX_REPLY_CHUNK {
                return Err(if i == 0 {
                    "chunk 0 length out of bounds"
                } else {
                    "chunk length out of bounds"
                });
            }
            if raw.len() < off + clen + 32 {
                return Err("chunk data truncated");
            }
            let _ = i;
            chunks.push(raw[off..off + clen].to_vec());
            off += clen;
            sum = sum.checked_add(clen).ok_or("chunk lengths do not sum")?;
        }
        if sum != reply_total {
            return Err("chunk lengths do not sum");
        }
        if raw.len() != off + 32 {
            return Err("exact length mismatch");
        }
        let trailing = hash_at(raw, off);
        if trailing != digest_parts(&[&raw[..off]]) {
            return Err("trailing digest mismatch");
        }
        let mut reply = Vec::with_capacity(reply_total);
        for chunk in &chunks {
            reply.extend_from_slice(chunk);
        }
        Ok(Self {
            header,
            actual_bytes,
            actual_ops,
            actual_fid_delta,
            quota_reservation_id,
            reply,
            chunks,
            digest: trailing,
        })
    }
}

fn split_reply(reply: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    if reply.is_empty() {
        return Ok(Vec::new());
    }
    let mut chunks = Vec::new();
    for chunk in reply.chunks(MAX_REPLY_CHUNK) {
        chunks.push(chunk.to_vec());
    }
    if chunks.len() > MAX_REPLY_CHUNKS {
        return Err(ERR_JOURNAL_FULL);
    }
    Ok(chunks)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FenceRecord {
    pub header: OperationHeader,
    pub unresolved_intent_digest: [u8; 32],
    pub reason: u8,
    pub detail: String,
    pub digest: [u8; 32],
}

impl FenceRecord {
    pub fn new(
        header: OperationHeader,
        unresolved_intent_digest: [u8; 32],
        reason: u8,
        detail: &str,
    ) -> Result<Self, &'static str> {
        let mut h = header;
        h.kind = KIND_FENCE;
        h.validate()?;
        if !nonzero(&unresolved_intent_digest) {
            return Err("unresolved_intent_digest");
        }
        if !(1..=4).contains(&reason) {
            return Err("bad reason");
        }
        if detail.len() > MAX_FENCE_DETAIL {
            return Err("detail_len");
        }
        let mut rec = Self {
            header: h,
            unresolved_intent_digest,
            reason,
            detail: detail.to_string(),
            digest: [0u8; 32],
        };
        let raw = rec.encode_without_digest();
        rec.digest = digest_parts(&[&raw]);
        Ok(rec)
    }

    fn encode_without_digest(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(166 + self.detail.len());
        let mut h = self.header;
        h.kind = KIND_FENCE;
        h.push(&mut out);
        out.extend_from_slice(&self.unresolved_intent_digest);
        out.push(self.reason);
        out.extend_from_slice(&(self.detail.len() as u32).to_le_bytes());
        out.extend_from_slice(self.detail.as_bytes());
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_without_digest();
        out.extend_from_slice(&self.digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        let header = OperationHeader::decode(raw)?;
        if header.kind != KIND_FENCE {
            return Err("bad kind");
        }
        if raw.len() < 166 {
            return Err("operation journal: truncated");
        }
        let unresolved_intent_digest = hash_at(raw, 97);
        if !nonzero(&unresolved_intent_digest) {
            return Err("unresolved_intent_digest");
        }
        let reason = raw[129];
        if !(1..=4).contains(&reason) {
            return Err("bad reason");
        }
        let detail_len = u32_at(raw, 130) as usize;
        if detail_len > MAX_FENCE_DETAIL {
            return Err("detail_len");
        }
        let end = 134usize.checked_add(detail_len).ok_or("detail_len")?;
        if raw.len() != end + 32 {
            return Err("exact length mismatch");
        }
        let detail = core::str::from_utf8(&raw[134..end])
            .map_err(|_| "operation journal: detail utf8")?
            .to_string();
        let trailing = hash_at(raw, end);
        if trailing != digest_parts(&[&raw[..end]]) {
            return Err("trailing digest mismatch");
        }
        Ok(Self {
            header,
            unresolved_intent_digest,
            reason,
            detail,
            digest: trailing,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationJournalRecord {
    Intent(IntentRecord),
    Completion(CompletionRecord),
    Fence(FenceRecord),
}

impl OperationJournalRecord {
    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        let header = OperationHeader::decode(raw)?;
        match header.kind {
            KIND_INTENT => IntentRecord::decode(raw).map(Self::Intent),
            KIND_COMPLETION => CompletionRecord::decode(raw).map(Self::Completion),
            KIND_FENCE => FenceRecord::decode(raw).map(Self::Fence),
            _ => Err("bad kind"),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Intent(rec) => rec.encode(),
            Self::Completion(rec) => rec.encode(),
            Self::Fence(rec) => rec.encode(),
        }
    }
}

/// Explicit append/barrier seam.  `append` stages one canonical record;
/// `barrier` makes every earlier append durable.
pub trait OperationJournalIo {
    fn append(&mut self, record: &[u8]) -> Result<(), &'static str>;
    fn barrier(&mut self) -> Result<(), &'static str>;
    fn records(&mut self) -> Result<Vec<Vec<u8>>, &'static str>;
}

#[derive(Clone, Debug, Default)]
pub struct MemoryJournalIo {
    pub records: Vec<Vec<u8>>,
    pub barriers: usize,
    pub fail_next_append: bool,
    pub fail_next_barrier: bool,
    /// Simulated crash loses appends after the last completed barrier.
    pub last_barrier_records: usize,
}

impl OperationJournalIo for MemoryJournalIo {
    fn append(&mut self, record: &[u8]) -> Result<(), &'static str> {
        if self.fail_next_append {
            self.fail_next_append = false;
            return Err("operation journal: append failed");
        }
        self.records.push(record.to_vec());
        Ok(())
    }

    fn barrier(&mut self) -> Result<(), &'static str> {
        if self.fail_next_barrier {
            self.fail_next_barrier = false;
            return Err("operation journal: barrier failed");
        }
        self.barriers = self.barriers.saturating_add(1);
        self.last_barrier_records = self.records.len();
        Ok(())
    }

    fn records(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        Ok(self.records.clone())
    }
}

/// Append-only durable journal over the 06-17 `DurableBlockDevice` barrier.
/// Layout: repeated `[len:u32 LE][record bytes]`, zero bytes after the end.
pub struct BlockJournalIo<D: DurableBlockDevice> {
    dev: D,
    end: u64,
}

impl<D: DurableBlockDevice> BlockJournalIo<D> {
    pub fn new(dev: D) -> Result<Self, &'static str> {
        venti::blockdev::require_durable(&dev)
            .map_err(|_| "operation journal: volatile device refused")?;
        if dev.size() < 4 {
            return Err("operation journal: device too small");
        }
        let end = Self::scan_end(&dev)?;
        Ok(Self { dev, end })
    }

    fn scan_records(dev: &D) -> Result<Vec<Vec<u8>>, &'static str> {
        let size = dev.size();
        let mut out = Vec::new();
        let mut off = 0u64;
        while off + 4 <= size {
            let mut len_buf = [0u8; 4];
            BlockDevice::read_at(dev, off, &mut len_buf)
                .map_err(|_| "operation journal: read failed")?;
            let len = u32::from_le_bytes(len_buf) as u64;
            if len == 0 {
                // The remainder must be zero padding.
                let mut pos = off + 4;
                let mut buf = [0u8; 256];
                while pos < size {
                    let n = (size - pos).min(buf.len() as u64) as usize;
                    BlockDevice::read_at(dev, pos, &mut buf[..n])
                        .map_err(|_| "operation journal: read failed")?;
                    if buf[..n].iter().any(|&b| b != 0) {
                        return Err("operation journal: torn record");
                    }
                    pos += n as u64;
                }
                return Ok(out);
            }
            if len > (MAX_SINGLE_REPLY_BYTES as u64 + 4096) || off + 4 + len > size {
                return Err("operation journal: torn record");
            }
            let mut raw = vec![0u8; len as usize];
            BlockDevice::read_at(dev, off + 4, &mut raw)
                .map_err(|_| "operation journal: read failed")?;
            out.push(raw);
            off += 4 + len;
        }
        if off != size {
            return Err("operation journal: torn record");
        }
        Ok(out)
    }

    fn scan_end(dev: &D) -> Result<u64, &'static str> {
        let size = dev.size();
        let mut off = 0u64;
        while off + 4 <= size {
            let mut len_buf = [0u8; 4];
            BlockDevice::read_at(dev, off, &mut len_buf)
                .map_err(|_| "operation journal: read failed")?;
            let len = u32::from_le_bytes(len_buf) as u64;
            if len == 0 {
                return Ok(off);
            }
            if len > (MAX_SINGLE_REPLY_BYTES as u64 + 4096) || off + 4 + len > size {
                return Err("operation journal: torn record");
            }
            off += 4 + len;
        }
        if off != size {
            return Err("operation journal: torn record");
        }
        Ok(off)
    }
}

impl<D: DurableBlockDevice> OperationJournalIo for BlockJournalIo<D> {
    fn append(&mut self, record: &[u8]) -> Result<(), &'static str> {
        let len = u32::try_from(record.len()).map_err(|_| "operation journal: record too large")?;
        if self.end + 4 + record.len() as u64 > self.dev.size() {
            return Err(ERR_JOURNAL_FULL);
        }
        BlockDevice::write_at(&mut self.dev, self.end, &len.to_le_bytes())
            .map_err(|_| "operation journal: append failed")?;
        BlockDevice::write_at(&mut self.dev, self.end + 4, record)
            .map_err(|_| "operation journal: append failed")?;
        self.end += 4 + record.len() as u64;
        Ok(())
    }

    fn barrier(&mut self) -> Result<(), &'static str> {
        DurableBlockDevice::flush(&mut self.dev)
            .map_err(|_| "operation journal: barrier failed")
    }

    fn records(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        Self::scan_records(&self.dev)
    }
}

/// Backend reconciliation outcome.  `Applied` includes terminal errors,
/// short/partial outcomes and session effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileOutcome {
    NotApplied,
    Applied(Vec<u8>),
    RetryLater,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct JournalEntry {
    header: OperationHeader,
    opcode: u16,
    reservation_id: [u8; 16],
    intent_digest: [u8; 32],
    canonical_operation: Vec<u8>,
    reply: Option<Vec<u8>>,
    fenced: bool,
    hwm: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationLookup {
    None,
    InFlight,
    Completed(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeginResult {
    Execute { backend_token: [u8; 16], intent_digest: [u8; 32] },
    Completed(Vec<u8>),
    InFlight,
}

/// Per-session operation journal with single-flight, semantic replay,
/// retention bounds and asynchronous backup high-water tracking.
pub struct OperationJournal {
    entries: BTreeMap<OperationKey, JournalEntry>,
    order: VecDeque<OperationKey>,
    reply_bytes: usize,
    next_token: u64,
    hwm: u64,
    backup_pending: VecDeque<(u64, Vec<u8>)>,
    backup_replicated_hwm: u64,
    fenced: bool,
}

impl Default for OperationJournal {
    fn default() -> Self {
        Self::new()
    }
}

impl OperationJournal {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            order: VecDeque::new(),
            reply_bytes: 0,
            next_token: 1,
            hwm: 0,
            backup_pending: VecDeque::new(),
            backup_replicated_hwm: 0,
            fenced: false,
        }
    }

    /// Reconstruct state from durable records.  Unresolved intents and their
    /// fences are never discarded.  Torn or malformed records fail closed.
    pub fn replay(records: &[Vec<u8>]) -> Result<Self, &'static str> {
        let mut journal = Self::new();
        for raw in records {
            match OperationJournalRecord::decode(raw)? {
                OperationJournalRecord::Intent(intent) => {
                    let key = OperationKey {
                        export_id: intent.header.export_id,
                        logical_session_id: intent.header.logical_session_id,
                        operation_id: intent.header.operation_id,
                    };
                    if journal.entries.contains_key(&key) {
                        return Err("operation journal: duplicate intent");
                    }
                    journal.hwm = journal.hwm.saturating_add(1);
                    journal.order.push_back(key);
                    journal.entries.insert(
                        key,
                        JournalEntry {
                            header: intent.header,
                            opcode: intent.opcode,
                            reservation_id: intent.quota_reservation_id,
                            intent_digest: intent.digest,
                            canonical_operation: intent.canonical_operation.clone(),
                            reply: None,
                            fenced: false,
                            hwm: journal.hwm,
                        },
                    );
                    journal.backup_pending.push_back((journal.hwm, raw.clone()));
                }
                OperationJournalRecord::Completion(completion) => {
                    let key = OperationKey {
                        export_id: completion.header.export_id,
                        logical_session_id: completion.header.logical_session_id,
                        operation_id: completion.header.operation_id,
                    };
                    let Some(entry) = journal.entries.get_mut(&key) else {
                        return Err("operation journal: completion without intent");
                    };
                    if entry.header.request_fingerprint != completion.header.request_fingerprint {
                        return Err("operation journal: completion fingerprint mismatch");
                    }
                    if entry.reservation_id != completion.quota_reservation_id {
                        return Err("operation journal: completion reservation mismatch");
                    }
                    if entry.reply.is_some() {
                        return Err("operation journal: duplicate completion");
                    }
                    journal.reply_bytes = journal.reply_bytes.saturating_add(completion.reply.len());
                    entry.reply = Some(completion.reply.clone());
                    journal.hwm = journal.hwm.saturating_add(1);
                    journal.backup_pending.push_back((journal.hwm, raw.clone()));
                }
                OperationJournalRecord::Fence(fence) => {
                    let key = OperationKey {
                        export_id: fence.header.export_id,
                        logical_session_id: fence.header.logical_session_id,
                        operation_id: fence.header.operation_id,
                    };
                    if let Some(entry) = journal.entries.get_mut(&key) {
                        if entry.intent_digest != fence.unresolved_intent_digest {
                            return Err("operation journal: fence intent mismatch");
                        }
                        entry.fenced = true;
                    } else {
                        return Err("operation journal: fence without intent");
                    }
                    journal.fenced = true;
                    journal.hwm = journal.hwm.saturating_add(1);
                    journal.backup_pending.push_back((journal.hwm, raw.clone()));
                }
            }
        }
        Ok(journal)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn reply_bytes(&self) -> usize {
        self.reply_bytes
    }

    pub fn is_fenced(&self) -> bool {
        self.fenced
    }

    pub fn scope_matches(&self, export_id: [u8; 16], logical_session_id: [u8; 16]) -> bool {
        self.entries
            .keys()
            .all(|key| key.export_id == export_id && key.logical_session_id == logical_session_id)
    }

    pub fn high_water_mark(&self) -> u64 {
        self.hwm
    }

    pub fn backup_replicated_high_water_mark(&self) -> u64 {
        self.backup_replicated_hwm
    }

    pub fn mark_backup_replicated(&mut self, hwm: u64) {
        self.backup_replicated_hwm = self.backup_replicated_hwm.max(hwm);
    }

    /// Drain one bounded asynchronous backup batch.
    pub fn drain_backup_batch(&mut self, max_records: usize, max_bytes: usize) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut bytes = 0usize;
        while out.len() < max_records {
            let Some((hwm, raw)) = self.backup_pending.front() else { break };
            if !out.is_empty() && bytes + raw.len() > max_bytes {
                break;
            }
            bytes += raw.len();
            let hwm = *hwm;
            let raw = raw.clone();
            self.backup_pending.pop_front();
            out.push((hwm, raw));
        }
        out
    }

    pub fn pending_backup_len(&self) -> usize {
        self.backup_pending.len()
    }

    /// Whether this journal can hand off cleanly to a migration transaction
    /// at `required_high_water_mark` (no fence, no unresolved intent, and the
    /// required prefix replicated to the service backup).
    pub fn migration_ready(&self, required_high_water_mark: u64) -> Result<(), &'static str> {
        if self.fenced {
            return Err("operation journal: session fenced");
        }
        if !self.unresolved_intents().is_empty() {
            return Err("operation journal: unresolved intent blocks migration");
        }
        if self.hwm < required_high_water_mark
            || self.backup_replicated_hwm < required_high_water_mark
        {
            return Err("operation journal: backup high-water below requirement");
        }
        Ok(())
    }

    pub fn unresolved_intents(&self) -> Vec<(OperationKey, [u8; 32])> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.reply.is_none())
            .map(|(key, entry)| (*key, entry.intent_digest))
            .collect()
    }

    pub fn lookup(
        &self,
        key: &OperationKey,
        request_fingerprint: [u8; 32],
    ) -> Result<OperationLookup, &'static str> {
        if self.fenced {
            return Err("operation journal: session fenced");
        }
        let Some(entry) = self.entries.get(key) else {
            return Ok(OperationLookup::None);
        };
        if entry.header.request_fingerprint != request_fingerprint {
            return Err(ERR_CONFLICT);
        }
        Ok(match &entry.reply {
            Some(reply) => OperationLookup::Completed(reply.clone()),
            None => OperationLookup::InFlight,
        })
    }

    pub fn remove_unresolved(&mut self, key: &OperationKey) {
        if self.entries.get(key).is_some_and(|entry| entry.reply.is_none()) {
            self.entries.remove(key);
            self.order.retain(|k| k != key);
        }
    }

    pub fn completed_reply(&self, key: &OperationKey) -> Option<&[u8]> {
        self.entries.get(key).and_then(|entry| entry.reply.as_deref())
    }

    pub fn is_fenced_key(&self, key: &OperationKey) -> bool {
        self.entries.get(key).is_some_and(|entry| entry.fenced)
    }

    pub fn begin(
        &mut self,
        io: &mut dyn OperationJournalIo,
        header: OperationHeader,
        opcode: u16,
        object: (u32, u32, u64),
        reservation_id: [u8; 16],
        expected_preconditions: &[u8],
        canonical_operation: &[u8],
        reply_budget: usize,
    ) -> Result<BeginResult, &'static str> {
        if self.fenced {
            return Err("operation journal: session fenced");
        }
        let mut h = header;
        h.kind = KIND_INTENT;
        h.validate()?;
        if reply_budget > MAX_SINGLE_REPLY_BYTES
            || self.reply_bytes.saturating_add(reply_budget) > MAX_REPLY_BYTES
        {
            return Err(ERR_JOURNAL_FULL);
        }
        let key = OperationKey {
            export_id: h.export_id,
            logical_session_id: h.logical_session_id,
            operation_id: h.operation_id,
        };
        if let Some(entry) = self.entries.get(&key) {
            if entry.header.request_fingerprint != h.request_fingerprint {
                return Err(ERR_CONFLICT);
            }
            if let Some(reply) = &entry.reply {
                return Ok(BeginResult::Completed(reply.clone()));
            }
            return Ok(BeginResult::InFlight);
        }
        if self.entries.len() >= MAX_RECORDS {
            return Err(ERR_JOURNAL_FULL);
        }
        let token_word = self.next_token;
        self.next_token = self.next_token.saturating_add(1).max(1);
        let mut token = [0u8; 16];
        let mut hsh = Blake3::new();
        hsh.update(b"r9 operation backend token\0");
        hsh.update(&h.operation_id);
        hsh.update(&token_word.to_le_bytes());
        let digest = hsh.finalize();
        token.copy_from_slice(&digest[..16]);
        if !nonzero(&token) {
            token[0] = 1;
        }
        let intent = IntentRecord::new(
            h,
            opcode,
            object,
            reservation_id,
            expected_preconditions,
            token,
            canonical_operation.to_vec(),
        )?;
        let raw = intent.encode();
        io.append(&raw)?;
        io.barrier()?;
        self.hwm = self.hwm.saturating_add(1);
        self.order.push_back(key);
        self.backup_pending.push_back((self.hwm, raw));
        self.entries.insert(
            key,
            JournalEntry {
                header: h,
                opcode,
                reservation_id,
                intent_digest: intent.digest,
                canonical_operation: canonical_operation.to_vec(),
                reply: None,
                fenced: false,
                hwm: self.hwm,
            },
        );
        Ok(BeginResult::Execute { backend_token: token, intent_digest: intent.digest })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn complete(
        &mut self,
        io: &mut dyn OperationJournalIo,
        key: &OperationKey,
        actual_bytes: u64,
        actual_ops: u64,
        actual_fid_delta: i32,
        reply: &[u8],
    ) -> Result<(), &'static str> {
        let Some(entry) = self.entries.get(key) else {
            return Err("operation journal: unknown intent");
        };
        if entry.reply.is_some() {
            return Err("operation journal: already completed");
        }
        if reply.len() > MAX_SINGLE_REPLY_BYTES
            || self.reply_bytes.saturating_add(reply.len()) > MAX_REPLY_BYTES
        {
            return Err(ERR_JOURNAL_FULL);
        }
        let completion = CompletionRecord::new(
            entry.header,
            actual_bytes,
            actual_ops,
            actual_fid_delta,
            entry.reservation_id,
            reply.to_vec(),
        )?;
        let raw = completion.encode();
        if let Err(err) = io.append(&raw).and_then(|()| io.barrier()) {
            // After-effect reply append failure fences the entry and session;
            // the unresolved intent remains for reconciliation.
            if let Some(entry) = self.entries.get_mut(key) {
                entry.fenced = true;
            }
            self.fenced = true;
            return Err(err);
        }
        self.hwm = self.hwm.saturating_add(1);
        self.backup_pending.push_back((self.hwm, raw));
        self.reply_bytes = self.reply_bytes.saturating_add(reply.len());
        if let Some(entry) = self.entries.get_mut(key) {
            entry.reply = Some(reply.to_vec());
            entry.hwm = self.hwm;
        }
        Ok(())
    }

    /// Mark an entry/session fenced locally after an unrecordable effect.
    pub fn fence_local(&mut self, key: &OperationKey) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.fenced = true;
        }
        self.fenced = true;
    }

    pub fn fence(
        &mut self,
        io: &mut dyn OperationJournalIo,
        key: &OperationKey,
        reason: u8,
        detail: &str,
    ) -> Result<[u8; 32], &'static str> {
        let Some(entry) = self.entries.get(key) else {
            return Err("operation journal: unknown intent");
        };
        let fence = FenceRecord::new(
            entry.header,
            entry.intent_digest,
            reason,
            detail,
        )?;
        let raw = fence.encode();
        io.append(&raw)?;
        io.barrier()?;
        self.hwm = self.hwm.saturating_add(1);
        self.backup_pending.push_back((self.hwm, raw));
        if let Some(entry) = self.entries.get_mut(key) {
            entry.fenced = true;
        }
        self.fenced = true;
        Ok(fence.digest)
    }

    /// Resolve one unresolved intent by consulting the authoritative backend.
    /// `NotApplied` clears the in-flight entry so the same ID can retry;
    /// `Applied` completes it; `RetryLater` fences and keeps it unresolved.
    pub fn reconcile_unresolved(
        &mut self,
        io: &mut dyn OperationJournalIo,
        key: &OperationKey,
        outcome: &ReconcileOutcome,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let Some(entry) = self.entries.get(key) else {
            return Err("operation journal: unknown intent");
        };
        if let Some(reply) = &entry.reply {
            return Ok(Some(reply.clone()));
        }
        match outcome {
            ReconcileOutcome::NotApplied => {
                self.entries.remove(key);
                self.order.retain(|k| k != key);
                Ok(None)
            }
            ReconcileOutcome::Applied(reply) => {
                self.complete(io, key, 0, 0, 0, reply)?;
                Ok(Some(reply.clone()))
            }
            ReconcileOutcome::RetryLater => {
                let _ = self.fence(io, key, FENCE_BACKEND_INDETERMINATE, "retry later");
                Ok(None)
            }
        }
    }
}
