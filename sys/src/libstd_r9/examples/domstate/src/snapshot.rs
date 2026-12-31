use crate::codec::{blake3_label, nonzero_hash, nonzero_id, read_u32, read_u64, write_u32, write_u64};
use crate::membership::StaticConfig;
use crate::{Error, Hash, Id, Result};

pub const SNAPSHOT_MAGIC: &[u8; 8] = b"R9DSSNP\0";
pub const SNAPSHOT_HEADER_LEN: usize = 200;
pub const SNAPSHOT_TRAILER_LEN: usize = 32;
pub const SNAPSHOT_FIXED_LEN: usize = SNAPSHOT_HEADER_LEN + SNAPSHOT_TRAILER_LEN;
pub const MAX_STATE_PAYLOAD: usize = 16 * 1024 * 1024;
pub const MAX_LIVE_STATE: usize = 64 * 1024 * 1024;
pub const MAX_LIVE_REPLY_COUNT: u32 = 65_536;
pub const MAX_LIVE_REPLY_BYTES: u32 = 64 * 1024 * 1024;
pub const MAX_SNAPSHOT_LEN: usize = SNAPSHOT_FIXED_LEN + MAX_STATE_PAYLOAD + MAX_LIVE_STATE;
pub const STATE_DIGEST_LABEL: &[u8] = b"r9 domstate state\0";
pub const LIVE_DIGEST_LABEL: &[u8] = b"r9 domstate live\0";
pub const SNAPSHOT_DIGEST_LABEL: &[u8] = b"r9 domstate snapshot\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub last_included_index: u64,
    pub last_included_term: u64,
    pub last_included_entry_hash: Hash,
    pub domain: Id,
    pub cluster_id: Id,
    pub config_digest: Hash,
    pub state_payload: Vec<u8>,
    pub live_state: Vec<u8>,
    pub live_dedup_reply_count: u32,
    pub live_dedup_reply_bytes: u32,
    pub digest: Hash,
}

impl Snapshot {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        last_included_index: u64,
        last_included_term: u64,
        last_included_entry_hash: Hash,
        domain: Id,
        cluster_id: Id,
        config_digest: Hash,
        state_payload: Vec<u8>,
        live_state: Vec<u8>,
        live_dedup_reply_count: u32,
        live_dedup_reply_bytes: u32,
    ) -> Result<Self> {
        if last_included_index == 0 || last_included_term == 0 {
            return Err(Error::new("R9DSSNP: index and term must be nonzero"));
        }
        if !nonzero_hash(&last_included_entry_hash) {
            return Err(Error::new("R9DSSNP: last_included_entry_hash must be nonzero"));
        }
        if !nonzero_id(&domain) || !nonzero_id(&cluster_id) || !nonzero_hash(&config_digest) {
            return Err(Error::new("R9DSSNP: zero domain, cluster, or config digest"));
        }
        if state_payload.is_empty() || state_payload.len() > MAX_STATE_PAYLOAD {
            return Err(Error::new("R9DSSNP: state_payload_len out of bounds"));
        }
        if live_state.is_empty() || live_state.len() > MAX_LIVE_STATE {
            return Err(Error::new("R9DSSNP: live_state_len out of bounds"));
        }
        if live_dedup_reply_count > MAX_LIVE_REPLY_COUNT {
            return Err(Error::new("R9DSSNP: live_dedup_reply_count exceeds 65536"));
        }
        if live_dedup_reply_bytes > MAX_LIVE_REPLY_BYTES {
            return Err(Error::new("R9DSSNP: live_dedup_reply_bytes exceeds 64 MiB"));
        }
        if live_dedup_reply_count == 0 {
            if live_dedup_reply_bytes != 0 {
                return Err(Error::new("R9DSSNP: reply bytes must be zero when count is zero"));
            }
        } else if live_dedup_reply_bytes < live_dedup_reply_count {
            return Err(Error::new("R9DSSNP: reply bytes smaller than reply count"));
        }
        let mut snapshot = Self {
            last_included_index,
            last_included_term,
            last_included_entry_hash,
            domain,
            cluster_id,
            config_digest,
            state_payload,
            live_state,
            live_dedup_reply_count,
            live_dedup_reply_bytes,
            digest: [0u8; 32],
        };
        let body = snapshot.encode_body();
        snapshot.digest = blake3_label(SNAPSHOT_DIGEST_LABEL, &body);
        Ok(snapshot)
    }

    fn encode_body(&self) -> Vec<u8> {
        let state_digest = blake3_label(STATE_DIGEST_LABEL, &self.state_payload);
        let live_digest = blake3_label(LIVE_DIGEST_LABEL, &self.live_state);
        let mut out = Vec::with_capacity(SNAPSHOT_HEADER_LEN + self.state_payload.len() + self.live_state.len());
        out.extend_from_slice(SNAPSHOT_MAGIC);
        write_u64(&mut out, self.last_included_index);
        write_u64(&mut out, self.last_included_term);
        out.extend_from_slice(&self.last_included_entry_hash);
        out.extend_from_slice(&self.domain);
        out.extend_from_slice(&self.cluster_id);
        out.extend_from_slice(&self.config_digest);
        write_u32(&mut out, self.state_payload.len() as u32);
        out.extend_from_slice(&state_digest);
        write_u32(&mut out, self.live_state.len() as u32);
        out.extend_from_slice(&live_digest);
        write_u32(&mut out, self.live_dedup_reply_count);
        write_u32(&mut out, self.live_dedup_reply_bytes);
        debug_assert_eq!(out.len(), SNAPSHOT_HEADER_LEN);
        out.extend_from_slice(&self.state_payload);
        out.extend_from_slice(&self.live_state);
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        let body = self.encode_body();
        let digest = blake3_label(SNAPSHOT_DIGEST_LABEL, &body);
        let mut out = body;
        out.extend_from_slice(&digest);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < SNAPSHOT_FIXED_LEN {
            return Err(Error::new("R9DSSNP: truncated"));
        }
        if &raw[0..8] != SNAPSHOT_MAGIC {
            return Err(Error::new("R9DSSNP: bad magic"));
        }
        let last_included_index = read_u64(raw, 8);
        if last_included_index == 0 {
            return Err(Error::new("R9DSSNP: last_included_index must be nonzero"));
        }
        let last_included_term = read_u64(raw, 16);
        if last_included_term == 0 {
            return Err(Error::new("R9DSSNP: last_included_term must be nonzero"));
        }
        let last_included_entry_hash: Hash = raw[24..56].try_into().expect("entry hash");
        if !nonzero_hash(&last_included_entry_hash) {
            return Err(Error::new("R9DSSNP: last_included_entry_hash"));
        }
        let domain: Id = raw[56..72].try_into().expect("domain");
        let cluster_id: Id = raw[72..88].try_into().expect("cluster");
        let config_digest: Hash = raw[88..120].try_into().expect("config");
        if !nonzero_id(&domain) {
            return Err(Error::new("R9DSSNP: domain"));
        }
        if !nonzero_id(&cluster_id) {
            return Err(Error::new("R9DSSNP: cluster_id"));
        }
        if !nonzero_hash(&config_digest) {
            return Err(Error::new("R9DSSNP: config_digest"));
        }
        let state_len = read_u32(raw, 120) as usize;
        if state_len == 0 || state_len > MAX_STATE_PAYLOAD {
            return Err(Error::new("R9DSSNP: state_payload_len out of bounds"));
        }
        let state_digest: Hash = raw[124..156].try_into().expect("state digest");
        let live_len = read_u32(raw, 156) as usize;
        if live_len == 0 || live_len > MAX_LIVE_STATE {
            return Err(Error::new("R9DSSNP: live_state_len out of bounds"));
        }
        let live_digest: Hash = raw[160..192].try_into().expect("live digest");
        let live_dedup_reply_count = read_u32(raw, 192);
        let live_dedup_reply_bytes = read_u32(raw, 196);
        if live_dedup_reply_count > MAX_LIVE_REPLY_COUNT {
            return Err(Error::new("R9DSSNP: live_dedup_reply_count exceeds 65536"));
        }
        if live_dedup_reply_bytes > MAX_LIVE_REPLY_BYTES {
            return Err(Error::new("R9DSSNP: live_dedup_reply_bytes exceeds 64 MiB"));
        }
        if live_dedup_reply_count == 0 {
            if live_dedup_reply_bytes != 0 {
                return Err(Error::new("R9DSSNP: reply bytes must be zero when count is zero"));
            }
        } else if live_dedup_reply_bytes < live_dedup_reply_count {
            return Err(Error::new("R9DSSNP: reply bytes smaller than reply count"));
        }
        let end_state = SNAPSHOT_HEADER_LEN.checked_add(state_len).ok_or(Error::new("R9DSSNP: length overflow"))?;
        let end_live = end_state.checked_add(live_len).ok_or(Error::new("R9DSSNP: length overflow"))?;
        let expected_len = end_live.checked_add(SNAPSHOT_TRAILER_LEN).ok_or(Error::new("R9DSSNP: length overflow"))?;
        if raw.len() != expected_len {
            return Err(Error::new("R9DSSNP: exact length mismatch"));
        }
        let state_payload = raw[SNAPSHOT_HEADER_LEN..end_state].to_vec();
        let live_state = raw[end_state..end_live].to_vec();
        let state_digest_actual = blake3_label(STATE_DIGEST_LABEL, &state_payload);
        if state_digest_actual != state_digest {
            return Err(Error::new("R9DSSNP: state_payload_digest mismatch"));
        }
        let live_digest_actual = blake3_label(LIVE_DIGEST_LABEL, &live_state);
        if live_digest_actual != live_digest {
            return Err(Error::new("R9DSSNP: live_state_digest mismatch"));
        }
        let digest: Hash = raw[end_live..expected_len].try_into().expect("snapshot digest");
        let expected_digest = blake3_label(SNAPSHOT_DIGEST_LABEL, &raw[0..end_live]);
        if digest != expected_digest {
            return Err(Error::new("R9DSSNP: snapshot digest mismatch"));
        }
        Ok(Self {
            last_included_index,
            last_included_term,
            last_included_entry_hash,
            domain,
            cluster_id,
            config_digest,
            state_payload,
            live_state,
            live_dedup_reply_count,
            live_dedup_reply_bytes,
            digest,
        })
    }

    pub fn verify_against(&self, config: &StaticConfig) -> Result<()> {
        if self.domain != config.domain
            || self.cluster_id != config.cluster_id
            || self.config_digest != config.config_digest
        {
            return Err(Error::new("R9DSSNP: snapshot config mismatch"));
        }
        let encoded = self.encode();
        let decoded = Self::decode(&encoded)?;
        if decoded.digest != self.digest {
            return Err(Error::new("R9DSSNP: snapshot digest mismatch"));
        }
        Ok(())
    }
}
