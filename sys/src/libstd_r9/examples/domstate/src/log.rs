use crate::codec::{blake3_label, nonzero_hash, nonzero_id, read_u32, read_u64, write_u32, write_u64};
use crate::{Error, Hash, Id, Result, ZERO_ID};

pub const LOG_MAGIC: &[u8; 8] = b"R9DSLOG\0";
pub const LOG_FIXED_LEN: usize = 77;
pub const LOG_MIN_LEN: usize = 109;
pub const MAX_LOG_PAYLOAD: usize = 4 * 1024 * 1024;
pub const MAX_LOG_ENTRY_LEN: usize = LOG_MIN_LEN + MAX_LOG_PAYLOAD;
pub const ENTRY_DIGEST_LABEL: &[u8] = b"r9 domstate entry\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryKind {
    NoOp = 0,
    Command = 1,
}

impl EntryKind {
    pub fn from_u8(raw: u8) -> Result<Self> {
        match raw {
            0 => Ok(Self::NoOp),
            1 => Ok(Self::Command),
            _ => Err(Error::new("R9DSLOG: bad kind")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub term: u64,
    pub index: u64,
    pub prev_hash: Hash,
    pub kind: EntryKind,
    pub service_request_id: Id,
    pub payload: Vec<u8>,
    pub entry_hash: Hash,
}

impl LogEntry {
    pub fn compute_hash(
        term: u64,
        index: u64,
        prev_hash: &Hash,
        kind: EntryKind,
        service_request_id: &Id,
        payload: &[u8],
    ) -> Hash {
        let mut prefix = Vec::with_capacity(LOG_FIXED_LEN + payload.len());
        prefix.extend_from_slice(LOG_MAGIC);
        write_u64(&mut prefix, term);
        write_u64(&mut prefix, index);
        prefix.extend_from_slice(prev_hash);
        prefix.push(kind as u8);
        prefix.extend_from_slice(service_request_id);
        write_u32(&mut prefix, payload.len() as u32);
        prefix.extend_from_slice(payload);
        blake3_label(ENTRY_DIGEST_LABEL, &prefix)
    }

    pub fn noop(term: u64, index: u64, prev_hash: Hash) -> Self {
        let entry_hash = Self::compute_hash(term, index, &prev_hash, EntryKind::NoOp, &ZERO_ID, &[]);
        Self {
            term,
            index,
            prev_hash,
            kind: EntryKind::NoOp,
            service_request_id: ZERO_ID,
            payload: Vec::new(),
            entry_hash,
        }
    }

    pub fn command(
        term: u64,
        index: u64,
        prev_hash: Hash,
        service_request_id: Id,
        payload: Vec<u8>,
    ) -> Result<Self> {
        if term == 0 || index == 0 {
            return Err(Error::new("R9DSLOG: term and index must be nonzero"));
        }
        if !nonzero_id(&service_request_id) {
            return Err(Error::new("R9DSLOG: service_request_id must be nonzero"));
        }
        if payload.is_empty() || payload.len() > MAX_LOG_PAYLOAD {
            return Err(Error::new("R9DSLOG: payload_len out of bounds"));
        }
        if index == 1 && nonzero_hash(&prev_hash) {
            return Err(Error::new("R9DSLOG: prev_hash at index 1 must be zero"));
        }
        if index > 1 && !nonzero_hash(&prev_hash) {
            return Err(Error::new("R9DSLOG: prev_hash must be nonzero"));
        }
        let entry_hash =
            Self::compute_hash(term, index, &prev_hash, EntryKind::Command, &service_request_id, &payload);
        Ok(Self {
            term,
            index,
            prev_hash,
            kind: EntryKind::Command,
            service_request_id,
            payload,
            entry_hash,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let payload_len = self.payload.len();
        let mut out = Vec::with_capacity(LOG_MIN_LEN + payload_len);
        out.extend_from_slice(LOG_MAGIC);
        write_u64(&mut out, self.term);
        write_u64(&mut out, self.index);
        out.extend_from_slice(&self.prev_hash);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.service_request_id);
        write_u32(&mut out, payload_len as u32);
        out.extend_from_slice(&self.payload);
        let hash = blake3_label(ENTRY_DIGEST_LABEL, &out);
        out.extend_from_slice(&hash);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < LOG_MIN_LEN {
            return Err(Error::new("R9DSLOG: truncated"));
        }
        if &raw[0..8] != LOG_MAGIC {
            return Err(Error::new("R9DSLOG: bad magic"));
        }
        let term = read_u64(raw, 8);
        if term == 0 {
            return Err(Error::new("R9DSLOG: term must be nonzero"));
        }
        let index = read_u64(raw, 16);
        if index == 0 {
            return Err(Error::new("R9DSLOG: index must be nonzero"));
        }
        let prev_hash: Hash = raw[24..56].try_into().expect("prev hash slice");
        if index == 1 {
            if nonzero_hash(&prev_hash) {
                return Err(Error::new("R9DSLOG: prev_hash at index 1 must be zero"));
            }
        } else if !nonzero_hash(&prev_hash) {
            return Err(Error::new("R9DSLOG: prev_hash must be nonzero"));
        }
        let kind = EntryKind::from_u8(raw[56])?;
        let service_request_id: Id = raw[57..73].try_into().expect("request id slice");
        if kind == EntryKind::NoOp {
            if nonzero_id(&service_request_id) {
                return Err(Error::new("R9DSLOG: service_request_id for NoOp must be zero"));
            }
        } else if !nonzero_id(&service_request_id) {
            return Err(Error::new("R9DSLOG: service_request_id for Command must be nonzero"));
        }
        let payload_len = read_u32(raw, 73) as usize;
        if kind == EntryKind::NoOp {
            if payload_len != 0 {
                return Err(Error::new("R9DSLOG: NoOp payload_len must be zero"));
            }
        } else if payload_len == 0 || payload_len > MAX_LOG_PAYLOAD {
            return Err(Error::new("R9DSLOG: payload_len out of bounds"));
        }
        let expected_len = LOG_MIN_LEN.checked_add(payload_len).ok_or(Error::new("R9DSLOG: entry length overflow"))?;
        if raw.len() != expected_len {
            return Err(Error::new("R9DSLOG: exact length mismatch"));
        }
        let payload = raw[77..77 + payload_len].to_vec();
        let entry_hash: Hash = raw[77 + payload_len..109 + payload_len].try_into().expect("entry hash slice");
        let expected_hash = blake3_label(ENTRY_DIGEST_LABEL, &raw[0..77 + payload_len]);
        if entry_hash != expected_hash {
            return Err(Error::new("R9DSLOG: entry_hash mismatch"));
        }
        Ok(Self {
            term,
            index,
            prev_hash,
            kind,
            service_request_id,
            payload,
            entry_hash,
        })
    }
}

/// Validate a contiguous log sequence beginning at `first_index` after
/// `prev_hash` (zero for an empty prefix). Returns the final entry hash.
pub fn validate_log_chain(
    entries: &[LogEntry],
    first_index: u64,
    prev_hash: &Hash,
) -> Result<Hash> {
    let mut expected_index = first_index;
    let mut expected_prev = *prev_hash;
    for entry in entries {
        if entry.index != expected_index {
            return Err(Error::new("R9DSLOG: non-contiguous index"));
        }
        if entry.prev_hash != expected_prev {
            return Err(Error::new("R9DSLOG: prev_hash chain mismatch"));
        }
        let computed = LogEntry::compute_hash(
            entry.term,
            entry.index,
            &entry.prev_hash,
            entry.kind,
            &entry.service_request_id,
            &entry.payload,
        );
        if computed != entry.entry_hash {
            return Err(Error::new("R9DSLOG: entry_hash mismatch"));
        }
        expected_prev = entry.entry_hash;
        expected_index = expected_index.saturating_add(1);
    }
    Ok(expected_prev)
}
