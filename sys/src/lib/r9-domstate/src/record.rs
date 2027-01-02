//! Canonical domstate service records and canonical request/reply framing.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crypto::mac::Blake3;

pub type Id = [u8; 16];
pub type Hash = [u8; 32];

pub const ZERO_ID: Id = [0u8; 16];
pub const ZERO_HASH: Hash = [0u8; 32];

pub const MAX_STATE_PAYLOAD: usize = 16 * 1024 * 1024;
pub const MAX_LIVE_STATE: usize = 64 * 1024 * 1024;
pub const MAX_SERVICE_REPLIES: u32 = 65_536;
pub const MAX_SERVICE_REPLY_BYTES: u32 = 64 * 1024 * 1024;
pub const MAX_SESSION_FID_STATE: usize = 256 * 1024;
pub const MAX_SESSION_STREAM_STATE: usize = 64 * 1024;
pub const MAX_SESSION_REFS: u32 = 4_096;
pub const MAX_SESSION_REFS_BYTES: u32 = 64 * 1024 * 1024;
pub const MAX_JOURNAL_BATCH_RECORDS: usize = 64;
pub const MAX_JOURNAL_BATCH_BYTES: usize = 256 * 1024;
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OP_PAYLOAD: usize = 1024 * 1024;
pub const MAX_OP_REPLY: usize = 16 * 1024 * 1024;
pub const LEASE_MAGIC: &[u8; 8] = b"R9DSLES\0";
pub const SESSION_MAGIC: &[u8; 8] = b"R9DSSES\0";
pub const OPERATION_MAGIC: &[u8; 8] = b"R9DSOPR\0";
pub const MIGRATION_MAGIC: &[u8; 8] = b"R9DSMIG\0";
pub const REQUEST_MAGIC: &[u8; 8] = b"R9DSREQ\0";
pub const REPLY_MAGIC: &[u8; 8] = b"R9DSRSP\0";
pub const REQUEST_VERSION: u16 = 1;
pub const REPLY_VERSION: u16 = 1;
pub const REQUEST_DIGEST_LABEL: &[u8] = b"r9 domstate request\0";
pub const REPLY_DIGEST_LABEL: &[u8] = b"r9 domstate reply\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl Error {
    pub const fn new(message: &'static str) -> Self {
        Self(message)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl core::error::Error for Error {}
pub type Result<T> = core::result::Result<T, Error>;

pub fn nonzero(id: &Id) -> bool {
    *id != ZERO_ID
}
pub fn nonzero_hash(hash: &Hash) -> bool {
    *hash != ZERO_HASH
}
pub fn blake3_label(label: &[u8], data: &[u8]) -> Hash {
    let mut h = Blake3::new();
    h.update(label);
    h.update(data);
    h.finalize()
}
fn u16_at(raw: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(raw[off..off + 2].try_into().unwrap())
}
fn u32_at(raw: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(raw[off..off + 4].try_into().unwrap())
}
fn u64_at(raw: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(raw[off..off + 8].try_into().unwrap())
}
fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn id_at(raw: &[u8], off: usize) -> Id {
    raw[off..off + 16].try_into().unwrap()
}
fn hash_at(raw: &[u8], off: usize) -> Hash {
    raw[off..off + 32].try_into().unwrap()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Owner {
    pub kind: u8,
    pub provider_slot: u16,
    pub uid: u64,
}

impl Owner {
    pub fn validate(&self) -> Result<()> {
        if self.kind > 3 {
            return Err(Error::new("owner: bad kind"));
        }
        match self.kind {
            0 | 3 => {
                if self.uid != 0 {
                    return Err(Error::new("owner: uid must be zero"));
                }
            }
            1 => {
                if self.provider_slot != 0 || self.uid == 0 {
                    return Err(Error::new("owner: domain member fields"));
                }
            }
            _ => {
                if self.provider_slot == 0 || self.uid == 0 {
                    return Err(Error::new("owner: federated fields"));
                }
            }
        }
        Ok(())
    }
    fn encode_into(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        push_u16(out, self.provider_slot);
        push_u64(out, self.uid);
    }
    fn decode_at(raw: &[u8], off: usize) -> Result<Self> {
        if off + 11 > raw.len() {
            return Err(Error::new("owner: truncated"));
        }
        let owner = Owner {
            kind: raw[off],
            provider_slot: u16_at(raw, off + 1),
            uid: u64_at(raw, off + 3),
        };
        owner.validate()?;
        Ok(owner)
    }
}

// ---------------------------------------------------------------------------
// R9DSLES\0 — allowance lease (fixed 268 bytes)
// ---------------------------------------------------------------------------

pub const LEASE_LEN: usize = 268;
pub const LEASE_DIGEST_LABEL: &[u8] = b"r9 domstate lease\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LeaseState {
    Active = 0,
    Renewing = 1,
    Returning = 2,
    Expired = 3,
    Revoked = 4,
}

impl LeaseState {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Active),
            1 => Ok(Self::Renewing),
            2 => Ok(Self::Returning),
            3 => Ok(Self::Expired),
            4 => Ok(Self::Revoked),
            _ => Err(Error::new("R9DSLES: bad state")),
        }
    }
    pub fn valid_transition(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Active, Self::Renewing)
                | (Self::Renewing, Self::Active)
                | (Self::Active | Self::Renewing, Self::Returning)
                | (Self::Active | Self::Renewing, Self::Expired)
                | (Self::Returning, Self::Expired)
                | (Self::Active | Self::Renewing | Self::Returning, Self::Revoked)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseRecord {
    pub domain: Id,
    pub issuer_id: Id,
    pub owner: Owner,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    pub lease_id: Id,
    pub commit_term: u64,
    pub commit_index: u64,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub gcra_cursor_rel_ns: u64,
    pub gcra_debt_rel_ns: u64,
    pub byte_headroom_grant: u64,
    pub op_headroom_grant: u64,
    pub fid_headroom_grant: u64,
    pub issue_unix_ms: u64,
    pub expiry_unix_ms: u64,
    pub remaining_monotonic_budget_ns: u64,
    pub state: LeaseState,
    pub acquire_request_id: Id,
    pub renew_request_id: Id,
    pub return_request_id: Id,
    pub digest: Hash,
}

impl LeaseRecord {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(LEASE_LEN);
        out.extend_from_slice(LEASE_MAGIC);
        out.extend_from_slice(&self.domain);
        out.extend_from_slice(&self.issuer_id);
        self.owner.encode_into(&mut out);
        out.extend_from_slice(&self.serving_node_id);
        push_u64(&mut out, self.node_incarnation);
        out.extend_from_slice(&self.lease_id);
        push_u64(&mut out, self.commit_term);
        push_u64(&mut out, self.commit_index);
        push_u64(&mut out, self.policy_seq);
        push_u64(&mut out, self.meter_generation);
        push_u64(&mut out, self.gcra_cursor_rel_ns);
        push_u64(&mut out, self.gcra_debt_rel_ns);
        push_u64(&mut out, self.byte_headroom_grant);
        push_u64(&mut out, self.op_headroom_grant);
        push_u64(&mut out, self.fid_headroom_grant);
        push_u64(&mut out, self.issue_unix_ms);
        push_u64(&mut out, self.expiry_unix_ms);
        push_u64(&mut out, self.remaining_monotonic_budget_ns);
        out.push(self.state as u8);
        out.extend_from_slice(&self.acquire_request_id);
        out.extend_from_slice(&self.renew_request_id);
        out.extend_from_slice(&self.return_request_id);
        let digest = blake3_label(LEASE_DIGEST_LABEL, &out);
        out.extend_from_slice(&digest);
        debug_assert_eq!(out.len(), LEASE_LEN);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() != LEASE_LEN {
            return Err(Error::new("R9DSLES: expected 268 bytes"));
        }
        if &raw[0..8] != LEASE_MAGIC {
            return Err(Error::new("R9DSLES: bad magic"));
        }
        let domain = id_at(raw, 8);
        let issuer_id = id_at(raw, 24);
        if !nonzero(&domain) || !nonzero(&issuer_id) {
            return Err(Error::new("R9DSLES: zero domain or issuer"));
        }
        let owner = Owner::decode_at(raw, 40)?;
        let serving_node_id = id_at(raw, 51);
        if !nonzero(&serving_node_id) {
            return Err(Error::new("R9DSLES: serving_node_id"));
        }
        let node_incarnation = u64_at(raw, 67);
        let lease_id = id_at(raw, 75);
        if node_incarnation == 0 || !nonzero(&lease_id) {
            return Err(Error::new("R9DSLES: zero incarnation or lease_id"));
        }
        let commit_term = u64_at(raw, 91);
        let commit_index = u64_at(raw, 99);
        let policy_seq = u64_at(raw, 107);
        let meter_generation = u64_at(raw, 115);
        if commit_term == 0 || commit_index == 0 || policy_seq == 0 || meter_generation == 0 {
            return Err(Error::new("R9DSLES: zero term/index/policy/meter"));
        }
        let issue_unix_ms = u64_at(raw, 163);
        let expiry_unix_ms = u64_at(raw, 171);
        if issue_unix_ms == 0 || expiry_unix_ms.checked_sub(issue_unix_ms) != Some(30_000) {
            return Err(Error::new("R9DSLES: expiry must equal issue + 30,000 ms"));
        }
        let remaining_monotonic_budget_ns = u64_at(raw, 179);
        if remaining_monotonic_budget_ns > 30_000_000_000 {
            return Err(Error::new("R9DSLES: remaining budget exceeds 30 s"));
        }
        let state = LeaseState::from_u8(raw[187])?;
        let acquire_request_id = id_at(raw, 188);
        let renew_request_id = id_at(raw, 204);
        let return_request_id = id_at(raw, 220);
        if !nonzero(&acquire_request_id) {
            return Err(Error::new("R9DSLES: acquire_request_id"));
        }
        if state == LeaseState::Renewing && !nonzero(&renew_request_id) {
            return Err(Error::new("R9DSLES: renew_request_id for Renewing"));
        }
        if state == LeaseState::Returning && !nonzero(&return_request_id) {
            return Err(Error::new("R9DSLES: return_request_id for Returning"));
        }
        let digest = hash_at(raw, 236);
        if digest != blake3_label(LEASE_DIGEST_LABEL, &raw[..236]) {
            return Err(Error::new("R9DSLES: trailing digest mismatch"));
        }
        Ok(Self {
            domain,
            issuer_id,
            owner,
            serving_node_id,
            node_incarnation,
            lease_id,
            commit_term,
            commit_index,
            policy_seq,
            meter_generation,
            gcra_cursor_rel_ns: u64_at(raw, 123),
            gcra_debt_rel_ns: u64_at(raw, 131),
            byte_headroom_grant: u64_at(raw, 139),
            op_headroom_grant: u64_at(raw, 147),
            fid_headroom_grant: u64_at(raw, 155),
            issue_unix_ms,
            expiry_unix_ms,
            remaining_monotonic_budget_ns,
            state,
            acquire_request_id,
            renew_request_id,
            return_request_id,
            digest,
        })
    }

    pub fn finish(mut self) -> Self {
        let raw = self.encode();
        self.digest = hash_at(&raw, 236);
        self
    }
}

// ---------------------------------------------------------------------------
// R9DSSES\0 — logical session record
// ---------------------------------------------------------------------------

pub const SESSION_FIXED_LEN: usize = 399;
pub const SESSION_DIGEST_LABEL: &[u8] = b"r9 domstate session\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRecord {
    pub export_id: Id,
    pub logical_session_id: Id,
    pub session_version: u64,
    pub domain: Id,
    pub issuer_id: Id,
    pub owner: Owner,
    pub identity_binding_digest: Hash,
    pub policy_binding_digest: Hash,
    pub serving_node_id: Id,
    pub serving_node_incarnation: u64,
    pub quota_gcra_debt_rel_ns: u64,
    pub quota_byte_debt: u64,
    pub quota_op_debt: u64,
    pub selector_digest: Hash,
    pub selector_generation: u64,
    pub detached_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub detached_at_service_generation: u64,
    pub operation_journal_high_water_mark: u64,
    pub fencing_generation: u64,
    pub fid_state: Vec<u8>,
    pub stream_state: Vec<u8>,
    pub dedup_reply_refs: Vec<Id>,
    pub dedup_reply_ref_bytes: u32,
    pub digest: Hash,
}

impl SessionRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn new_parts(
        export_id: Id,
        logical_session_id: Id,
        session_version: u64,
        domain: Id,
        issuer_id: Id,
        owner: Owner,
        identity_binding_digest: Hash,
        policy_binding_digest: Hash,
        serving_node_id: Id,
        serving_node_incarnation: u64,
        selector_digest: Hash,
        selector_generation: u64,
        detached_at_unix_ms: u64,
        detached_at_service_generation: u64,
        operation_journal_high_water_mark: u64,
        fencing_generation: u64,
        fid_state: Vec<u8>,
        stream_state: Vec<u8>,
        dedup_reply_refs: Vec<Id>,
        dedup_reply_ref_bytes: u32,
    ) -> Result<Self> {
        let expires_at_unix_ms = if detached_at_unix_ms == 0 {
            0
        } else {
            detached_at_unix_ms
                .checked_add(300_000)
                .ok_or(Error::new("R9DSSES: detached expiry overflow"))?
        };
        let mut rec = Self {
            export_id,
            logical_session_id,
            session_version,
            domain,
            issuer_id,
            owner,
            identity_binding_digest,
            policy_binding_digest,
            serving_node_id,
            serving_node_incarnation,
            quota_gcra_debt_rel_ns: 0,
            quota_byte_debt: 0,
            quota_op_debt: 0,
            selector_digest,
            selector_generation,
            detached_at_unix_ms,
            expires_at_unix_ms,
            detached_at_service_generation,
            operation_journal_high_water_mark,
            fencing_generation,
            fid_state,
            stream_state,
            dedup_reply_refs,
            dedup_reply_ref_bytes,
            digest: ZERO_HASH,
        };
        rec.validate_fields()?;
        let raw = rec.encode_without_digest();
        rec.digest = blake3_label(SESSION_DIGEST_LABEL, &raw);
        Ok(rec)
    }

    fn validate_fields(&self) -> Result<()> {
        if !nonzero(&self.export_id)
            || !nonzero(&self.logical_session_id)
            || !nonzero(&self.domain)
            || !nonzero(&self.issuer_id)
            || !nonzero(&self.serving_node_id)
        {
            return Err(Error::new("R9DSSES: zero identifier"));
        }
        if self.session_version == 0 || self.serving_node_incarnation == 0 || self.fencing_generation == 0 {
            return Err(Error::new("R9DSSES: zero version or generation"));
        }
        self.owner.validate()?;
        if !nonzero_hash(&self.identity_binding_digest)
            || !nonzero_hash(&self.policy_binding_digest)
            || !nonzero_hash(&self.selector_digest)
        {
            return Err(Error::new("R9DSSES: zero digest"));
        }
        if self.selector_generation == 0 {
            return Err(Error::new("R9DSSES: selector_generation"));
        }
        if self.detached_at_unix_ms == 0 {
            if self.expires_at_unix_ms != 0 || self.detached_at_service_generation != 0 {
                return Err(Error::new("R9DSSES: attached detached fields"));
            }
        } else if self.expires_at_unix_ms != self.detached_at_unix_ms.saturating_add(300_000)
            || self.detached_at_service_generation == 0
        {
            return Err(Error::new("R9DSSES: detached expiry fields"));
        }
        if self.fid_state.len() > MAX_SESSION_FID_STATE {
            return Err(Error::new("R9DSSES: fid_state_len out of bounds"));
        }
        if self.stream_state.len() > MAX_SESSION_STREAM_STATE {
            return Err(Error::new("R9DSSES: stream_state_len out of bounds"));
        }
        if self.dedup_reply_refs.len() > MAX_SESSION_REFS as usize {
            return Err(Error::new("R9DSSES: dedup_reply_ref_count"));
        }
        if self.dedup_reply_ref_bytes > MAX_SESSION_REFS_BYTES {
            return Err(Error::new("R9DSSES: dedup_reply_ref_bytes"));
        }
        for i in 0..self.dedup_reply_refs.len() {
            if !nonzero(&self.dedup_reply_refs[i]) {
                return Err(Error::new("R9DSSES: zero dedup ref"));
            }
            if i > 0 && self.dedup_reply_refs[i - 1] >= self.dedup_reply_refs[i] {
                return Err(Error::new("R9DSSES: dedup refs unsorted or duplicate"));
            }
        }
        Ok(())
    }

    fn encode_without_digest(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SESSION_FIXED_LEN + 32 + self.fid_state.len() + self.stream_state.len() + self.dedup_reply_refs.len() * 16);
        out.extend_from_slice(SESSION_MAGIC);
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        push_u64(&mut out, self.session_version);
        out.extend_from_slice(&self.domain);
        out.extend_from_slice(&self.issuer_id);
        self.owner.encode_into(&mut out);
        out.extend_from_slice(&self.identity_binding_digest);
        out.extend_from_slice(&self.policy_binding_digest);
        out.extend_from_slice(&self.serving_node_id);
        push_u64(&mut out, self.serving_node_incarnation);
        push_u64(&mut out, self.quota_gcra_debt_rel_ns);
        push_u64(&mut out, self.quota_byte_debt);
        push_u64(&mut out, self.quota_op_debt);
        out.extend_from_slice(&self.selector_digest);
        push_u64(&mut out, self.selector_generation);
        push_u64(&mut out, self.detached_at_unix_ms);
        push_u64(&mut out, self.expires_at_unix_ms);
        push_u64(&mut out, self.detached_at_service_generation);
        push_u64(&mut out, self.operation_journal_high_water_mark);
        push_u64(&mut out, self.fencing_generation);
        push_u32(&mut out, self.fid_state.len() as u32);
        out.extend_from_slice(&blake3_label(b"r9 domstate session fids\0", &self.fid_state));
        push_u32(&mut out, self.stream_state.len() as u32);
        out.extend_from_slice(&blake3_label(b"r9 domstate session streams\0", &self.stream_state));
        push_u32(&mut out, self.dedup_reply_refs.len() as u32);
        push_u32(&mut out, self.dedup_reply_ref_bytes);
        push_u32(&mut out, (self.dedup_reply_refs.len() * 16) as u32);
        let mut refs = Vec::with_capacity(self.dedup_reply_refs.len() * 16);
        for r in &self.dedup_reply_refs {
            refs.extend_from_slice(r);
        }
        out.extend_from_slice(&blake3_label(b"r9 domstate session replies\0", &refs));
        out.extend_from_slice(&self.fid_state);
        out.extend_from_slice(&self.stream_state);
        out.extend_from_slice(&refs);
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_without_digest();
        let digest = blake3_label(SESSION_DIGEST_LABEL, &out);
        out.extend_from_slice(&digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < SESSION_FIXED_LEN + 32 {
            return Err(Error::new("R9DSSES: truncated"));
        }
        if &raw[0..8] != SESSION_MAGIC {
            return Err(Error::new("R9DSSES: bad magic"));
        }
        let owner = Owner::decode_at(raw, 80)?;
        let fid_len = u32_at(raw, 283) as usize;
        let stream_len = u32_at(raw, 319) as usize;
        let ref_count = u32_at(raw, 355);
        let ref_bytes = u32_at(raw, 359);
        let refs_len = u32_at(raw, 363) as usize;
        if fid_len > MAX_SESSION_FID_STATE || stream_len > MAX_SESSION_STREAM_STATE {
            return Err(Error::new("R9DSSES: state blob out of bounds"));
        }
        if ref_count > MAX_SESSION_REFS || ref_bytes > MAX_SESSION_REFS_BYTES || refs_len != ref_count as usize * 16 {
            return Err(Error::new("R9DSSES: dedup reply refs out of bounds"));
        }
        let end_fid = SESSION_FIXED_LEN.checked_add(fid_len).ok_or(Error::new("R9DSSES: length overflow"))?;
        let end_stream = end_fid.checked_add(stream_len).ok_or(Error::new("R9DSSES: length overflow"))?;
        let end_refs = end_stream.checked_add(refs_len).ok_or(Error::new("R9DSSES: length overflow"))?;
        if raw.len() != end_refs + 32 {
            return Err(Error::new("R9DSSES: exact length mismatch"));
        }
        let fid_state = raw[SESSION_FIXED_LEN..end_fid].to_vec();
        let stream_state = raw[end_fid..end_stream].to_vec();
        let refs_raw = &raw[end_stream..end_refs];
        if hash_at(raw, 287) != blake3_label(b"r9 domstate session fids\0", &fid_state) {
            return Err(Error::new("R9DSSES: fid_state_digest mismatch"));
        }
        if hash_at(raw, 323) != blake3_label(b"r9 domstate session streams\0", &stream_state) {
            return Err(Error::new("R9DSSES: stream_state_digest mismatch"));
        }
        if hash_at(raw, 367) != blake3_label(b"r9 domstate session replies\0", refs_raw) {
            return Err(Error::new("R9DSSES: dedup_reply_refs_digest mismatch"));
        }
        let mut refs = Vec::with_capacity(ref_count as usize);
        for i in 0..ref_count as usize {
            refs.push(id_at(refs_raw, i * 16));
        }
        let rec = Self {
            export_id: id_at(raw, 8),
            logical_session_id: id_at(raw, 24),
            session_version: u64_at(raw, 40),
            domain: id_at(raw, 48),
            issuer_id: id_at(raw, 64),
            owner,
            identity_binding_digest: hash_at(raw, 91),
            policy_binding_digest: hash_at(raw, 123),
            serving_node_id: id_at(raw, 155),
            serving_node_incarnation: u64_at(raw, 171),
            quota_gcra_debt_rel_ns: u64_at(raw, 179),
            quota_byte_debt: u64_at(raw, 187),
            quota_op_debt: u64_at(raw, 195),
            selector_digest: hash_at(raw, 203),
            selector_generation: u64_at(raw, 235),
            detached_at_unix_ms: u64_at(raw, 243),
            expires_at_unix_ms: u64_at(raw, 251),
            detached_at_service_generation: u64_at(raw, 259),
            operation_journal_high_water_mark: u64_at(raw, 267),
            fencing_generation: u64_at(raw, 275),
            fid_state,
            stream_state,
            dedup_reply_refs: refs,
            dedup_reply_ref_bytes: ref_bytes,
            digest: hash_at(raw, end_refs),
        };
        rec.validate_fields()?;
        if rec.digest != blake3_label(SESSION_DIGEST_LABEL, &raw[..end_refs]) {
            return Err(Error::new("R9DSSES: trailing digest mismatch"));
        }
        Ok(rec)
    }
}

// ---------------------------------------------------------------------------
// R9DSOPR\0 — operation journal records
// ---------------------------------------------------------------------------

pub const OP_DIGEST_LABEL: &[u8] = b"r9 domstate opr\0";
pub const OP_FINGERPRINT_LABEL: &[u8] = b"r9 aead op fingerprint\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationIntent {
    pub export_id: Id,
    pub logical_session_id: Id,
    pub operation_id: Id,
    pub session_version: u64,
    pub request_fingerprint: Hash,
    pub opcode: u16,
    pub dev: u32,
    pub devno: u32,
    pub qid_path: u64,
    pub quota_reservation_id: Id,
    pub expected_preconditions_digest: Hash,
    pub backend_token: Id,
    pub canonical_operation: Vec<u8>,
    pub digest: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationCompletion {
    pub export_id: Id,
    pub logical_session_id: Id,
    pub operation_id: Id,
    pub session_version: u64,
    pub request_fingerprint: Hash,
    pub actual_bytes: u64,
    pub actual_ops: u64,
    pub actual_fid_delta: i32,
    pub quota_reservation_id: Id,
    pub reply_chunks: Vec<Vec<u8>>,
    pub digest: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationFence {
    pub export_id: Id,
    pub logical_session_id: Id,
    pub operation_id: Id,
    pub session_version: u64,
    pub request_fingerprint: Hash,
    pub unresolved_intent_digest: Hash,
    pub reason: u8,
    pub detail: String,
    pub digest: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationRecord {
    Intent(OperationIntent),
    Completion(OperationCompletion),
    Fence(OperationFence),
}

impl OperationRecord {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Intent(rec) => {
                let mut out = Vec::new();
                out.extend_from_slice(OPERATION_MAGIC);
                out.push(1);
                out.extend_from_slice(&rec.export_id);
                out.extend_from_slice(&rec.logical_session_id);
                out.extend_from_slice(&rec.operation_id);
                push_u64(&mut out, rec.session_version);
                out.extend_from_slice(&rec.request_fingerprint);
                push_u16(&mut out, rec.opcode);
                push_u32(&mut out, rec.dev);
                push_u32(&mut out, rec.devno);
                push_u64(&mut out, rec.qid_path);
                out.extend_from_slice(&rec.quota_reservation_id);
                out.extend_from_slice(&rec.expected_preconditions_digest);
                out.extend_from_slice(&rec.backend_token);
                push_u32(&mut out, rec.canonical_operation.len() as u32);
                out.extend_from_slice(&rec.canonical_operation);
                out.extend_from_slice(&blake3_label(OP_DIGEST_LABEL, &out));
                out
            }
            Self::Completion(rec) => {
                let mut out = Vec::new();
                out.extend_from_slice(OPERATION_MAGIC);
                out.push(2);
                out.extend_from_slice(&rec.export_id);
                out.extend_from_slice(&rec.logical_session_id);
                out.extend_from_slice(&rec.operation_id);
                push_u64(&mut out, rec.session_version);
                out.extend_from_slice(&rec.request_fingerprint);
                push_u64(&mut out, rec.actual_bytes);
                push_u64(&mut out, rec.actual_ops);
                push_u32(&mut out, rec.actual_fid_delta as u32);
                out.extend_from_slice(&rec.quota_reservation_id);
                let total: usize = rec.reply_chunks.iter().map(Vec::len).sum();
                push_u32(&mut out, total as u32);
                push_u16(&mut out, rec.reply_chunks.len() as u16);
                for chunk in &rec.reply_chunks {
                    push_u32(&mut out, chunk.len() as u32);
                    out.extend_from_slice(chunk);
                }
                out.extend_from_slice(&blake3_label(OP_DIGEST_LABEL, &out));
                out
            }
            Self::Fence(rec) => {
                let mut out = Vec::new();
                out.extend_from_slice(OPERATION_MAGIC);
                out.push(3);
                out.extend_from_slice(&rec.export_id);
                out.extend_from_slice(&rec.logical_session_id);
                out.extend_from_slice(&rec.operation_id);
                push_u64(&mut out, rec.session_version);
                out.extend_from_slice(&rec.request_fingerprint);
                out.extend_from_slice(&rec.unresolved_intent_digest);
                out.push(rec.reason);
                push_u32(&mut out, rec.detail.len() as u32);
                out.extend_from_slice(rec.detail.as_bytes());
                out.extend_from_slice(&blake3_label(OP_DIGEST_LABEL, &out));
                out
            }
        }
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < 97 + 32 {
            return Err(Error::new("R9DSOPR: truncated"));
        }
        if &raw[0..8] != OPERATION_MAGIC {
            return Err(Error::new("R9DSOPR: bad magic"));
        }
        let kind = raw[8];
        if !(1..=3).contains(&kind) {
            return Err(Error::new("R9DSOPR: bad kind"));
        }
        let export_id = id_at(raw, 9);
        let logical_session_id = id_at(raw, 25);
        let operation_id = id_at(raw, 41);
        let session_version = u64_at(raw, 57);
        let request_fingerprint = hash_at(raw, 65);
        if !nonzero(&export_id) || !nonzero(&logical_session_id) || !nonzero(&operation_id)
            || session_version == 0 || !nonzero_hash(&request_fingerprint)
        {
            return Err(Error::new("R9DSOPR: zero scope or fingerprint"));
        }
        match kind {
            1 => {
                if raw.len() < 183 + 32 {
                    return Err(Error::new("R9DSOPR: truncated intent"));
                }
                let opcode = u16_at(raw, 97);
                if opcode == 0 {
                    return Err(Error::new("R9DSOPR: nonmutating opcode"));
                }
                let quota_reservation_id = id_at(raw, 115);
                let expected_preconditions_digest = hash_at(raw, 131);
                let backend_token = id_at(raw, 163);
                let len = u32_at(raw, 179) as usize;
                if len == 0 || len > MAX_OP_PAYLOAD {
                    return Err(Error::new("R9DSOPR: canonical operation length"));
                }
                let end = 183usize.checked_add(len).ok_or(Error::new("R9DSOPR: overflow"))?;
                if raw.len() != end + 32 {
                    return Err(Error::new("R9DSOPR: exact length mismatch"));
                }
                if !nonzero(&quota_reservation_id) || !nonzero_hash(&expected_preconditions_digest) || !nonzero(&backend_token) {
                    return Err(Error::new("R9DSOPR: zero reservation/preconditions/token"));
                }
                let digest = hash_at(raw, end);
                if digest != blake3_label(OP_DIGEST_LABEL, &raw[..end]) {
                    return Err(Error::new("R9DSOPR: trailing digest mismatch"));
                }
                Ok(Self::Intent(OperationIntent {
                    export_id,
                    logical_session_id,
                    operation_id,
                    session_version,
                    request_fingerprint,
                    opcode,
                    dev: u32_at(raw, 99),
                    devno: u32_at(raw, 103),
                    qid_path: u64_at(raw, 107),
                    quota_reservation_id,
                    expected_preconditions_digest,
                    backend_token,
                    canonical_operation: raw[183..end].to_vec(),
                    digest,
                }))
            }
            2 => {
                if raw.len() < 139 + 32 {
                    return Err(Error::new("R9DSOPR: truncated completion"));
                }
                let total_len = u32_at(raw, 133) as usize;
                let chunk_count = u16_at(raw, 137) as usize;
                if total_len > MAX_OP_REPLY {
                    return Err(Error::new("R9DSOPR: reply exceeds 16 MiB"));
                }
                if (total_len == 0) != (chunk_count == 0) || chunk_count > 256 {
                    return Err(Error::new("R9DSOPR: bad chunk count"));
                }
                let quota_reservation_id = id_at(raw, 117);
                if !nonzero(&quota_reservation_id) {
                    return Err(Error::new("R9DSOPR: quota_reservation_id"));
                }
                let mut at = 139usize;
                let mut chunks = Vec::with_capacity(chunk_count);
                let mut sum = 0usize;
                for _ in 0..chunk_count {
                    if at + 4 > raw.len() {
                        return Err(Error::new("R9DSOPR: truncated chunk length"));
                    }
                    let len = u32_at(raw, at) as usize;
                    at += 4;
                    if len == 0 || len > 65_536 || at + len > raw.len() {
                        return Err(Error::new("R9DSOPR: bad chunk length"));
                    }
                    chunks.push(raw[at..at + len].to_vec());
                    at += len;
                    sum = sum.checked_add(len).ok_or(Error::new("R9DSOPR: overflow"))?;
                }
                if sum != total_len {
                    return Err(Error::new("R9DSOPR: chunk sum mismatch"));
                }
                if raw.len() != at + 32 {
                    return Err(Error::new("R9DSOPR: exact length mismatch"));
                }
                let digest = hash_at(raw, at);
                if digest != blake3_label(OP_DIGEST_LABEL, &raw[..at]) {
                    return Err(Error::new("R9DSOPR: trailing digest mismatch"));
                }
                Ok(Self::Completion(OperationCompletion {
                    export_id,
                    logical_session_id,
                    operation_id,
                    session_version,
                    request_fingerprint,
                    actual_bytes: u64_at(raw, 97),
                    actual_ops: u64_at(raw, 105),
                    actual_fid_delta: u32_at(raw, 113) as i32,
                    quota_reservation_id,
                    reply_chunks: chunks,
                    digest,
                }))
            }
            _ => {
                if raw.len() < 166 {
                    return Err(Error::new("R9DSOPR: truncated fence"));
                }
                let unresolved_intent_digest = hash_at(raw, 97);
                if !nonzero_hash(&unresolved_intent_digest) {
                    return Err(Error::new("R9DSOPR: zero unresolved intent digest"));
                }
                let reason = raw[129];
                if !(1..=4).contains(&reason) {
                    return Err(Error::new("R9DSOPR: reason"));
                }
                let len = u32_at(raw, 130) as usize;
                if len > 1024 {
                    return Err(Error::new("R9DSOPR: detail longer than 1024"));
                }
                let end = 134usize.checked_add(len).ok_or(Error::new("R9DSOPR: overflow"))?;
                if raw.len() != end + 32 {
                    return Err(Error::new("R9DSOPR: exact length mismatch"));
                }
                let detail = core::str::from_utf8(&raw[134..end])
                    .map_err(|_| Error::new("R9DSOPR: detail invalid UTF-8"))?
                    .into();
                let digest = hash_at(raw, end);
                if digest != blake3_label(OP_DIGEST_LABEL, &raw[..end]) {
                    return Err(Error::new("R9DSOPR: trailing digest mismatch"));
                }
                Ok(Self::Fence(OperationFence {
                    export_id,
                    logical_session_id,
                    operation_id,
                    session_version,
                    request_fingerprint,
                    unresolved_intent_digest,
                    reason,
                    detail,
                    digest,
                }))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// R9DSMIG\0 — migration transaction record (fixed 385 bytes)
// ---------------------------------------------------------------------------

pub const MIGRATION_LEN: usize = 385;
pub const MIGRATION_DIGEST_LABEL: &[u8] = b"r9 domstate migration\0";
pub const CALLER_CONTEXT_LABEL: &[u8] = b"r9 domstate caller ctx\0";
pub const FID_STREAM_LABEL: &[u8] = b"r9 domstate fid stream\0";
pub const LIVE_SWAP_LABEL: &[u8] = b"r9 domstate live swap\0";

pub fn caller_context_digest(canonical_context: &[u8]) -> Hash {
    blake3_label(CALLER_CONTEXT_LABEL, canonical_context)
}

pub fn fid_stream_state_digest(canonical_state: &[u8]) -> Hash {
    blake3_label(FID_STREAM_LABEL, canonical_state)
}

pub fn live_swap_request_fingerprint(request_bytes: &[u8]) -> Hash {
    blake3_label(LIVE_SWAP_LABEL, request_bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MigrationState {
    Prepared = 0,
    Committed = 1,
    Aborted = 2,
}

impl MigrationState {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Prepared),
            1 => Ok(Self::Committed),
            2 => Ok(Self::Aborted),
            _ => Err(Error::new("R9DSMIG: bad state")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationRecord {
    pub migration_id: Id,
    pub prepare_request_id: Id,
    pub commit_request_id: Id,
    pub abort_request_id: Id,
    pub domain: Id,
    pub cluster_id: Id,
    pub src_node_id: Id,
    pub src_node_incarnation: u64,
    pub dst_node_id: Id,
    pub dst_node_incarnation: u64,
    pub export_id: Id,
    pub logical_session_id: Id,
    pub expected_session_version: u64,
    pub batch_nonce: u64,
    pub caller_context_digest: Hash,
    pub live_swap_request_fingerprint: Hash,
    pub fid_stream_state_digest: Hash,
    pub required_bytes: u64,
    pub required_ops: u64,
    pub required_fids: u64,
    pub required_streams: u64,
    pub operation_journal_high_water_mark: u64,
    pub issued_unix_ms: u64,
    pub expires_unix_ms: u64,
    pub state: MigrationState,
    pub digest: Hash,
}

impl MigrationRecord {
    /// Validate that a parsed ticket binds the exact LIVE_SWAP request bytes.
    pub fn validate_request(&self, request_bytes: &[u8]) -> Result<()> {
        if self.state != MigrationState::Prepared {
            return Err(Error::new("R9DSMIG: ticket not prepared"));
        }
        if live_swap_request_fingerprint(request_bytes) != self.live_swap_request_fingerprint {
            return Err(Error::new("R9DSMIG: request fingerprint mismatch"));
        }
        Ok(())
    }

    /// Validate the stored trailing digest and field invariants against a
    /// freshly encoded canonical record.
    pub fn validate_canonical(&self) -> Result<()> {
        let raw = self.encode();
        if raw.len() != MIGRATION_LEN {
            return Err(Error::new("R9DSMIG: expected 385 bytes"));
        }
        if hash_at(&raw, MIGRATION_LEN - 32) != self.digest {
            return Err(Error::new("R9DSMIG: trailing digest mismatch"));
        }
        Ok(())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MIGRATION_LEN);
        out.extend_from_slice(MIGRATION_MAGIC);
        out.extend_from_slice(&self.migration_id);
        out.extend_from_slice(&self.prepare_request_id);
        out.extend_from_slice(&self.commit_request_id);
        out.extend_from_slice(&self.abort_request_id);
        out.extend_from_slice(&self.domain);
        out.extend_from_slice(&self.cluster_id);
        out.extend_from_slice(&self.src_node_id);
        push_u64(&mut out, self.src_node_incarnation);
        out.extend_from_slice(&self.dst_node_id);
        push_u64(&mut out, self.dst_node_incarnation);
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        push_u64(&mut out, self.expected_session_version);
        push_u64(&mut out, self.batch_nonce);
        out.extend_from_slice(&self.caller_context_digest);
        out.extend_from_slice(&self.live_swap_request_fingerprint);
        out.extend_from_slice(&self.fid_stream_state_digest);
        push_u64(&mut out, self.required_bytes);
        push_u64(&mut out, self.required_ops);
        push_u64(&mut out, self.required_fids);
        push_u64(&mut out, self.required_streams);
        push_u64(&mut out, self.operation_journal_high_water_mark);
        push_u64(&mut out, self.issued_unix_ms);
        push_u64(&mut out, self.expires_unix_ms);
        out.push(self.state as u8);
        out.extend_from_slice(&blake3_label(MIGRATION_DIGEST_LABEL, &out));
        debug_assert_eq!(out.len(), MIGRATION_LEN);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() != MIGRATION_LEN {
            return Err(Error::new("R9DSMIG: expected 385 bytes"));
        }
        if &raw[0..8] != MIGRATION_MAGIC {
            return Err(Error::new("R9DSMIG: bad magic"));
        }
        let ids = [8usize, 24, 72, 88, 104, 128, 152, 168];
        for off in ids {
            if !nonzero(&id_at(raw, off)) {
                return Err(Error::new("R9DSMIG: zero id"));
            }
        }
        if id_at(raw, 104) == id_at(raw, 128) {
            return Err(Error::new("R9DSMIG: source and destination equal"));
        }
        let src_node_incarnation = u64_at(raw, 120);
        let dst_node_incarnation = u64_at(raw, 144);
        let expected_session_version = u64_at(raw, 184);
        let batch_nonce = u64_at(raw, 192);
        if src_node_incarnation == 0 || dst_node_incarnation == 0 || expected_session_version == 0 || batch_nonce == 0 {
            return Err(Error::new("R9DSMIG: zero incarnation/version/nonce"));
        }
        let caller_context_digest = hash_at(raw, 200);
        let live_swap_request_fingerprint = hash_at(raw, 232);
        let fid_stream_state_digest = hash_at(raw, 264);
        if !nonzero_hash(&caller_context_digest)
            || !nonzero_hash(&live_swap_request_fingerprint)
            || !nonzero_hash(&fid_stream_state_digest)
        {
            return Err(Error::new("R9DSMIG: zero digest"));
        }
        let issued_unix_ms = u64_at(raw, 336);
        let expires_unix_ms = u64_at(raw, 344);
        if issued_unix_ms == 0 || expires_unix_ms.checked_sub(issued_unix_ms) != Some(30_000) {
            return Err(Error::new("R9DSMIG: expiry must equal issue + 30,000 ms"));
        }
        let state = MigrationState::from_u8(raw[352])?;
        let commit_id = id_at(raw, 40);
        let abort_id = id_at(raw, 56);
        if state == MigrationState::Committed && (!nonzero(&commit_id) || nonzero(&abort_id)) {
            return Err(Error::new("R9DSMIG: committed ids"));
        }
        if state != MigrationState::Committed && nonzero(&commit_id) {
            return Err(Error::new("R9DSMIG: commit id in non-committed state"));
        }
        if state == MigrationState::Aborted && !nonzero(&abort_id) {
            return Err(Error::new("R9DSMIG: abort id missing"));
        }
        if state != MigrationState::Aborted && nonzero(&abort_id) {
            return Err(Error::new("R9DSMIG: abort id present"));
        }
        let digest = hash_at(raw, 353);
        if digest != blake3_label(MIGRATION_DIGEST_LABEL, &raw[..353]) {
            return Err(Error::new("R9DSMIG: trailing digest mismatch"));
        }
        Ok(Self {
            migration_id: id_at(raw, 8),
            prepare_request_id: id_at(raw, 24),
            commit_request_id: commit_id,
            abort_request_id: abort_id,
            domain: id_at(raw, 72),
            cluster_id: id_at(raw, 88),
            src_node_id: id_at(raw, 104),
            src_node_incarnation,
            dst_node_id: id_at(raw, 128),
            dst_node_incarnation,
            export_id: id_at(raw, 152),
            logical_session_id: id_at(raw, 168),
            expected_session_version,
            batch_nonce,
            caller_context_digest,
            live_swap_request_fingerprint,
            fid_stream_state_digest,
            required_bytes: u64_at(raw, 296),
            required_ops: u64_at(raw, 304),
            required_fids: u64_at(raw, 312),
            required_streams: u64_at(raw, 320),
            operation_journal_high_water_mark: u64_at(raw, 328),
            issued_unix_ms,
            expires_unix_ms,
            state,
            digest,
        })
    }
}

// ---------------------------------------------------------------------------
// Canonical service request / reply framing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ServiceCommandKind {
    AllowanceAcquire = 1,
    AllowanceRenew = 2,
    AllowanceReturn = 3,
    MeterSnapshot = 4,
    DetachedPut = 5,
    DetachedAdopt = 6,
    DetachedExpire = 7,
    OperationBackup = 8,
    OperationWaitHighWater = 9,
    MigrationPrepare = 10,
    MigrationCommit = 11,
    MigrationAbort = 12,
}

impl ServiceCommandKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::AllowanceAcquire),
            2 => Ok(Self::AllowanceRenew),
            3 => Ok(Self::AllowanceReturn),
            4 => Ok(Self::MeterSnapshot),
            5 => Ok(Self::DetachedPut),
            6 => Ok(Self::DetachedAdopt),
            7 => Ok(Self::DetachedExpire),
            8 => Ok(Self::OperationBackup),
            9 => Ok(Self::OperationWaitHighWater),
            10 => Ok(Self::MigrationPrepare),
            11 => Ok(Self::MigrationCommit),
            12 => Ok(Self::MigrationAbort),
            _ => Err(Error::new("request: unknown kind")),
        }
    }
    pub fn needs_write(self) -> bool {
        !matches!(self, Self::MeterSnapshot | Self::OperationWaitHighWater)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceCommand {
    AllowanceAcquire {
        lease_id: Id,
        owner: Owner,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        byte_headroom_grant: u64,
        op_headroom_grant: u64,
        fid_headroom_grant: u64,
        issue_unix_ms: u64,
        expiry_unix_ms: u64,
        remaining_monotonic_budget_ns: u64,
    },
    AllowanceRenew {
        lease_id: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        byte_headroom_grant: u64,
        op_headroom_grant: u64,
        fid_headroom_grant: u64,
        issue_unix_ms: u64,
        expiry_unix_ms: u64,
        remaining_monotonic_budget_ns: u64,
    },
    AllowanceReturn {
        lease_id: Id,
        serving_node_id: Id,
        node_incarnation: u64,
    },
    MeterSnapshot {
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        gcra_cursor_rel_ns: u64,
        gcra_debt_rel_ns: u64,
        spent_bytes: u64,
        spent_ops: u64,
        spent_fids: u64,
    },
    DetachedPut { session: SessionRecord },
    DetachedAdopt {
        session_id: Id,
        expected_session_version: u64,
        dst_node_id: Id,
        dst_node_incarnation: u64,
        fencing_generation: u64,
        required_journal_high_water_mark: u64,
        selector_digest: Hash,
    },
    DetachedExpire { session_id: Id },
    OperationBackup {
        export_id: Id,
        logical_session_id: Id,
        session_version: u64,
        start_high_water_mark: u64,
        records: Vec<OperationRecord>,
    },
    OperationWaitHighWater { logical_session_id: Id, required_high_water_mark: u64 },
    MigrationPrepare { record: MigrationRecord },
    MigrationCommit {
        migration_id: Id,
        expected_session_version: u64,
        operation_journal_high_water_mark: u64,
    },
    MigrationAbort { migration_id: Id },
}

impl ServiceCommand {
    pub fn kind(&self) -> ServiceCommandKind {
        match self {
            Self::AllowanceAcquire { .. } => ServiceCommandKind::AllowanceAcquire,
            Self::AllowanceRenew { .. } => ServiceCommandKind::AllowanceRenew,
            Self::AllowanceReturn { .. } => ServiceCommandKind::AllowanceReturn,
            Self::MeterSnapshot { .. } => ServiceCommandKind::MeterSnapshot,
            Self::DetachedPut { .. } => ServiceCommandKind::DetachedPut,
            Self::DetachedAdopt { .. } => ServiceCommandKind::DetachedAdopt,
            Self::DetachedExpire { .. } => ServiceCommandKind::DetachedExpire,
            Self::OperationBackup { .. } => ServiceCommandKind::OperationBackup,
            Self::OperationWaitHighWater { .. } => ServiceCommandKind::OperationWaitHighWater,
            Self::MigrationPrepare { .. } => ServiceCommandKind::MigrationPrepare,
            Self::MigrationCommit { .. } => ServiceCommandKind::MigrationCommit,
            Self::MigrationAbort { .. } => ServiceCommandKind::MigrationAbort,
        }
    }

    fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::AllowanceAcquire { lease_id, owner, serving_node_id, node_incarnation, policy_seq, meter_generation, byte_headroom_grant, op_headroom_grant, fid_headroom_grant, issue_unix_ms, expiry_unix_ms, remaining_monotonic_budget_ns } => {
                out.extend_from_slice(lease_id);
                owner.encode_into(&mut out);
                out.extend_from_slice(serving_node_id);
                push_u64(&mut out, *node_incarnation);
                push_u64(&mut out, *policy_seq);
                push_u64(&mut out, *meter_generation);
                push_u64(&mut out, *byte_headroom_grant);
                push_u64(&mut out, *op_headroom_grant);
                push_u64(&mut out, *fid_headroom_grant);
                push_u64(&mut out, *issue_unix_ms);
                push_u64(&mut out, *expiry_unix_ms);
                push_u64(&mut out, *remaining_monotonic_budget_ns);
            }
            Self::AllowanceRenew { lease_id, serving_node_id, node_incarnation, policy_seq, meter_generation, byte_headroom_grant, op_headroom_grant, fid_headroom_grant, issue_unix_ms, expiry_unix_ms, remaining_monotonic_budget_ns } => {
                out.extend_from_slice(lease_id);
                out.extend_from_slice(serving_node_id);
                push_u64(&mut out, *node_incarnation);
                push_u64(&mut out, *policy_seq);
                push_u64(&mut out, *meter_generation);
                push_u64(&mut out, *byte_headroom_grant);
                push_u64(&mut out, *op_headroom_grant);
                push_u64(&mut out, *fid_headroom_grant);
                push_u64(&mut out, *issue_unix_ms);
                push_u64(&mut out, *expiry_unix_ms);
                push_u64(&mut out, *remaining_monotonic_budget_ns);
            }
            Self::AllowanceReturn { lease_id, serving_node_id, node_incarnation } => {
                out.extend_from_slice(lease_id);
                out.extend_from_slice(serving_node_id);
                push_u64(&mut out, *node_incarnation);
            }
            Self::MeterSnapshot { serving_node_id, node_incarnation, policy_seq, meter_generation, gcra_cursor_rel_ns, gcra_debt_rel_ns, spent_bytes, spent_ops, spent_fids } => {
                out.extend_from_slice(serving_node_id);
                push_u64(&mut out, *node_incarnation);
                push_u64(&mut out, *policy_seq);
                push_u64(&mut out, *meter_generation);
                push_u64(&mut out, *gcra_cursor_rel_ns);
                push_u64(&mut out, *gcra_debt_rel_ns);
                push_u64(&mut out, *spent_bytes);
                push_u64(&mut out, *spent_ops);
                push_u64(&mut out, *spent_fids);
            }
            Self::DetachedPut { session } => out.extend_from_slice(&session.encode()),
            Self::DetachedAdopt { session_id, expected_session_version, dst_node_id, dst_node_incarnation, fencing_generation, required_journal_high_water_mark, selector_digest } => {
                out.extend_from_slice(session_id);
                push_u64(&mut out, *expected_session_version);
                out.extend_from_slice(dst_node_id);
                push_u64(&mut out, *dst_node_incarnation);
                push_u64(&mut out, *fencing_generation);
                push_u64(&mut out, *required_journal_high_water_mark);
                out.extend_from_slice(selector_digest);
            }
            Self::DetachedExpire { session_id } => out.extend_from_slice(session_id),
            Self::OperationBackup { export_id, logical_session_id, session_version, start_high_water_mark, records } => {
                out.extend_from_slice(export_id);
                out.extend_from_slice(logical_session_id);
                push_u64(&mut out, *session_version);
                push_u64(&mut out, *start_high_water_mark);
                push_u32(&mut out, records.len() as u32);
                for record in records {
                    let raw = record.encode();
                    push_u32(&mut out, raw.len() as u32);
                    out.extend_from_slice(&raw);
                }
            }
            Self::OperationWaitHighWater { logical_session_id, required_high_water_mark } => {
                out.extend_from_slice(logical_session_id);
                push_u64(&mut out, *required_high_water_mark);
            }
            Self::MigrationPrepare { record } => out.extend_from_slice(&record.encode()),
            Self::MigrationCommit { migration_id, expected_session_version, operation_journal_high_water_mark } => {
                out.extend_from_slice(migration_id);
                push_u64(&mut out, *expected_session_version);
                push_u64(&mut out, *operation_journal_high_water_mark);
            }
            Self::MigrationAbort { migration_id } => out.extend_from_slice(migration_id),
        }
        out
    }

    fn decode_body(kind: ServiceCommandKind, body: &[u8]) -> Result<Self> {
        match kind {
            ServiceCommandKind::AllowanceAcquire => {
                if body.len() != 16 + 11 + 16 + 8 + 8 + 8 + 8 + 8 + 8 + 8 + 8 + 8 {
                    return Err(Error::new("request: acquire body length"));
                }
                let owner = Owner::decode_at(body, 16)?;
                let rec = Self::AllowanceAcquire {
                    lease_id: id_at(body, 0),
                    owner,
                    serving_node_id: id_at(body, 27),
                    node_incarnation: u64_at(body, 43),
                    policy_seq: u64_at(body, 51),
                    meter_generation: u64_at(body, 59),
                    byte_headroom_grant: u64_at(body, 67),
                    op_headroom_grant: u64_at(body, 75),
                    fid_headroom_grant: u64_at(body, 83),
                    issue_unix_ms: u64_at(body, 91),
                    expiry_unix_ms: u64_at(body, 99),
                    remaining_monotonic_budget_ns: u64_at(body, 107),
                };
                if let Self::AllowanceAcquire { lease_id, serving_node_id, node_incarnation, policy_seq, meter_generation, issue_unix_ms, expiry_unix_ms, remaining_monotonic_budget_ns, .. } = &rec
                    && (!nonzero(lease_id)
                        || !nonzero(serving_node_id)
                        || *node_incarnation == 0
                        || *policy_seq == 0
                        || *meter_generation == 0
                        || expiry_unix_ms.checked_sub(*issue_unix_ms) != Some(30_000)
                        || *remaining_monotonic_budget_ns > 30_000_000_000)
                {
                    return Err(Error::new("request: invalid acquire fields"));
                }
                Ok(rec)
            }
            ServiceCommandKind::AllowanceRenew => {
                if body.len() != 16 + 16 + 8 * 9 {
                    return Err(Error::new("request: renew body length"));
                }
                let rec = Self::AllowanceRenew {
                    lease_id: id_at(body, 0),
                    serving_node_id: id_at(body, 16),
                    node_incarnation: u64_at(body, 32),
                    policy_seq: u64_at(body, 40),
                    meter_generation: u64_at(body, 48),
                    byte_headroom_grant: u64_at(body, 56),
                    op_headroom_grant: u64_at(body, 64),
                    fid_headroom_grant: u64_at(body, 72),
                    issue_unix_ms: u64_at(body, 80),
                    expiry_unix_ms: u64_at(body, 88),
                    remaining_monotonic_budget_ns: u64_at(body, 96),
                };
                Ok(rec)
            }
            ServiceCommandKind::AllowanceReturn => {
                if body.len() != 40 { return Err(Error::new("request: return body length")); }
                Ok(Self::AllowanceReturn {
                    lease_id: id_at(body, 0),
                    serving_node_id: id_at(body, 16),
                    node_incarnation: u64_at(body, 32),
                })
            }
            ServiceCommandKind::MeterSnapshot => {
                if body.len() != 16 + 8 * 8 { return Err(Error::new("request: meter body length")); }
                Ok(Self::MeterSnapshot {
                    serving_node_id: id_at(body, 0),
                    node_incarnation: u64_at(body, 16),
                    policy_seq: u64_at(body, 24),
                    meter_generation: u64_at(body, 32),
                    gcra_cursor_rel_ns: u64_at(body, 40),
                    gcra_debt_rel_ns: u64_at(body, 48),
                    spent_bytes: u64_at(body, 56),
                    spent_ops: u64_at(body, 64),
                    spent_fids: u64_at(body, 72),
                })
            }
            ServiceCommandKind::DetachedPut => Ok(Self::DetachedPut { session: SessionRecord::decode(body)? }),
            ServiceCommandKind::DetachedAdopt => {
                if body.len() != 16 + 8 + 16 + 8 + 8 + 8 + 32 { return Err(Error::new("request: adopt body length")); }
                Ok(Self::DetachedAdopt {
                    session_id: id_at(body, 0),
                    expected_session_version: u64_at(body, 16),
                    dst_node_id: id_at(body, 24),
                    dst_node_incarnation: u64_at(body, 40),
                    fencing_generation: u64_at(body, 48),
                    required_journal_high_water_mark: u64_at(body, 56),
                    selector_digest: hash_at(body, 64),
                })
            }
            ServiceCommandKind::DetachedExpire => {
                if body.len() != 16 { return Err(Error::new("request: expire body length")); }
                Ok(Self::DetachedExpire { session_id: id_at(body, 0) })
            }
            ServiceCommandKind::OperationBackup => {
                if body.len() < 16 + 16 + 8 + 8 + 4 { return Err(Error::new("request: backup truncated")); }
                let count = u32_at(body, 48) as usize;
                if count > MAX_JOURNAL_BATCH_RECORDS { return Err(Error::new("request: backup batch too large")); }
                let mut at = 52usize;
                let mut records = Vec::with_capacity(count);
                for _ in 0..count {
                    if at + 4 > body.len() { return Err(Error::new("request: backup record truncated")); }
                    let len = u32_at(body, at) as usize;
                    at += 4;
                    if len == 0 || at + len > body.len() { return Err(Error::new("request: backup record length")); }
                    records.push(OperationRecord::decode(&body[at..at + len])?);
                    at += len;
                }
                if at != body.len() { return Err(Error::new("request: backup trailing bytes")); }
                if body.len() > MAX_JOURNAL_BATCH_BYTES + 52 { return Err(Error::new("request: backup exceeds batch bytes")); }
                Ok(Self::OperationBackup {
                    export_id: id_at(body, 0),
                    logical_session_id: id_at(body, 16),
                    session_version: u64_at(body, 32),
                    start_high_water_mark: u64_at(body, 40),
                    records,
                })
            }
            ServiceCommandKind::OperationWaitHighWater => {
                if body.len() != 24 { return Err(Error::new("request: wait-high-water length")); }
                Ok(Self::OperationWaitHighWater {
                    logical_session_id: id_at(body, 0),
                    required_high_water_mark: u64_at(body, 16),
                })
            }
            ServiceCommandKind::MigrationPrepare => Ok(Self::MigrationPrepare { record: MigrationRecord::decode(body)? }),
            ServiceCommandKind::MigrationCommit => {
                if body.len() != 32 { return Err(Error::new("request: migration commit length")); }
                Ok(Self::MigrationCommit {
                    migration_id: id_at(body, 0),
                    expected_session_version: u64_at(body, 16),
                    operation_journal_high_water_mark: u64_at(body, 24),
                })
            }
            ServiceCommandKind::MigrationAbort => {
                if body.len() != 16 { return Err(Error::new("request: migration abort length")); }
                Ok(Self::MigrationAbort { migration_id: id_at(body, 0) })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRequest {
    pub request_id: Id,
    pub now_unix_ms: u64,
    pub command: ServiceCommand,
}

impl ServiceRequest {
    pub fn encode(&self) -> Vec<u8> {
        let body = self.command.encode_body();
        let mut out = Vec::with_capacity(76 + body.len());
        out.extend_from_slice(REQUEST_MAGIC);
        push_u16(&mut out, REQUEST_VERSION);
        out.push(self.command.kind() as u8);
        out.push(0);
        out.extend_from_slice(&self.request_id);
        push_u64(&mut out, self.now_unix_ms);
        push_u32(&mut out, body.len() as u32);
        out.extend_from_slice(&body);
        let digest = blake3_label(REQUEST_DIGEST_LABEL, &out);
        out.extend_from_slice(&digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < 72 {
            return Err(Error::new("request: truncated"));
        }
        if &raw[0..8] != REQUEST_MAGIC { return Err(Error::new("request: bad magic")); }
        if u16_at(raw, 8) != REQUEST_VERSION { return Err(Error::new("request: unknown version")); }
        let kind = ServiceCommandKind::from_u8(raw[10])?;
        if raw[11] != 0 { return Err(Error::new("request: reserved nonzero")); }
        let request_id = id_at(raw, 12);
        if !nonzero(&request_id) { return Err(Error::new("request: zero request id")); }
        let now_unix_ms = u64_at(raw, 28);
        let body_len = u32_at(raw, 36) as usize;
        let end = 40usize.checked_add(body_len).ok_or(Error::new("request: overflow"))?;
        if raw.len() != end + 32 || raw.len() > MAX_REQUEST_BYTES { return Err(Error::new("request: exact length mismatch")); }
        let command = ServiceCommand::decode_body(kind, &raw[40..end])?;
        let digest = hash_at(raw, end);
        if digest != blake3_label(REQUEST_DIGEST_LABEL, &raw[..end]) {
            return Err(Error::new("request: digest mismatch"));
        }
        Ok(Self { request_id, now_unix_ms, command })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReplyStatus {
    Ok = 0,
    NotLeader = 1,
    NoQuorum = 2,
    Conflict = 3,
    Invalid = 4,
    Forbidden = 5,
    JournalFull = 6,
    BoundExceeded = 7,
}

impl ReplyStatus {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Ok),
            1 => Ok(Self::NotLeader),
            2 => Ok(Self::NoQuorum),
            3 => Ok(Self::Conflict),
            4 => Ok(Self::Invalid),
            5 => Ok(Self::Forbidden),
            6 => Ok(Self::JournalFull),
            7 => Ok(Self::BoundExceeded),
            _ => Err(Error::new("reply: bad status")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceReply {
    pub request_id: Id,
    pub status: ReplyStatus,
    pub current_term: u64,
    pub leader: Option<Id>,
    pub leader_endpoint_index: Option<u16>,
    pub payload: Vec<u8>,
}

impl ServiceReply {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(76 + self.payload.len());
        out.extend_from_slice(REPLY_MAGIC);
        push_u16(&mut out, REPLY_VERSION);
        out.push(self.status as u8);
        match &self.leader {
            Some(leader) => {
                out.push(1);
                out.extend_from_slice(leader);
            }
            None => {
                out.push(0);
                out.extend_from_slice(&ZERO_ID);
            }
        }
        out.extend_from_slice(&self.request_id);
        push_u64(&mut out, self.current_term);
        push_u16(&mut out, self.leader_endpoint_index.unwrap_or(u16::MAX));
        push_u16(&mut out, 0);
        push_u32(&mut out, self.payload.len() as u32);
        out.extend_from_slice(&self.payload);
        out.extend_from_slice(&blake3_label(REPLY_DIGEST_LABEL, &out));
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < 92 { return Err(Error::new("reply: truncated")); }
        if &raw[0..8] != REPLY_MAGIC { return Err(Error::new("reply: bad magic")); }
        if u16_at(raw, 8) != REPLY_VERSION { return Err(Error::new("reply: unknown version")); }
        let status = ReplyStatus::from_u8(raw[10])?;
        let leader = match raw[11] {
            0 => {
                if raw[12..28] != ZERO_ID { return Err(Error::new("reply: leader absent with id")); }
                None
            }
            1 => {
                let id = id_at(raw, 12);
                if !nonzero(&id) { return Err(Error::new("reply: zero leader")); }
                Some(id)
            }
            _ => return Err(Error::new("reply: leader present flag")),
        };
        let request_id = id_at(raw, 28);
        let current_term = u64_at(raw, 44);
        let leader_endpoint_index = u16_at(raw, 52);
        let leader_endpoint_index = if leader_endpoint_index == u16::MAX { None } else { Some(leader_endpoint_index) };
        if u16_at(raw, 54) != 0 { return Err(Error::new("reply: reserved nonzero")); }
        let payload_len = u32_at(raw, 56) as usize;
        let end = 60usize.checked_add(payload_len).ok_or(Error::new("reply: overflow"))?;
        if raw.len() != end + 32 || raw.len() > MAX_REPLY_BYTES { return Err(Error::new("reply: exact length mismatch")); }
        let digest = hash_at(raw, end);
        if digest != blake3_label(REPLY_DIGEST_LABEL, &raw[..end]) {
            return Err(Error::new("reply: digest mismatch"));
        }
        Ok(Self {
            request_id,
            status,
            current_term,
            leader,
            leader_endpoint_index,
            payload: raw[60..end].to_vec(),
        })
    }
}
