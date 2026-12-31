use crate::{Error, Hash, Id, Result};

pub const HARD_STATE_LEN: usize = 186;
pub const HARD_MAGIC: &[u8; 9] = b"R9DSHARD\0";
pub const HARD_DIGEST_LABEL: &[u8] = b"r9 domstate hard\0";

pub(crate) fn read_u16(raw: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(raw[offset..offset + 2].try_into().expect("u16 bounds"))
}
pub(crate) fn read_u32(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(raw[offset..offset + 4].try_into().expect("u32 bounds"))
}
pub(crate) fn read_u64(raw: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(raw[offset..offset + 8].try_into().expect("u64 bounds"))
}
pub(crate) fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
pub(crate) fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub fn blake3_label(label: &[u8], data: &[u8]) -> Hash {
    let mut hasher = crypto::mac::Blake3::new();
    hasher.update(label);
    hasher.update(data);
    hasher.finalize()
}

pub(crate) fn nonzero_id(id: &Id) -> bool {
    *id != [0u8; 16]
}

pub(crate) fn nonzero_hash(hash: &Hash) -> bool {
    *hash != [0u8; 32]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardState {
    pub current_term: u64,
    pub voted_for: Option<Id>,
    pub config_digest: Hash,
    pub commit_index: u64,
    pub last_applied_index: u64,
    pub snapshot_index: u64,
    pub snapshot_term: u64,
    pub snapshot_hash: Hash,
    pub local_node_id: Id,
    pub local_node_incarnation: u64,
}

impl HardState {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HARD_STATE_LEN);
        out.extend_from_slice(HARD_MAGIC);
        write_u64(&mut out, self.current_term);
        match self.voted_for {
            Some(id) => {
                out.push(1);
                out.extend_from_slice(&id);
            }
            None => {
                out.push(0);
                out.extend_from_slice(&[0u8; 16]);
            }
        }
        out.extend_from_slice(&self.config_digest);
        write_u64(&mut out, self.commit_index);
        write_u64(&mut out, self.last_applied_index);
        write_u64(&mut out, self.snapshot_index);
        write_u64(&mut out, self.snapshot_term);
        out.extend_from_slice(&self.snapshot_hash);
        out.extend_from_slice(&self.local_node_id);
        write_u64(&mut out, self.local_node_incarnation);
        let digest = blake3_label(HARD_DIGEST_LABEL, &out);
        out.extend_from_slice(&digest);
        debug_assert_eq!(out.len(), HARD_STATE_LEN);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() != HARD_STATE_LEN {
            return Err(Error::new("R9DSHARD: expected 186 bytes"));
        }
        if &raw[0..9] != HARD_MAGIC {
            return Err(Error::new("R9DSHARD: bad magic"));
        }
        let current_term = read_u64(raw, 9);
        if current_term == 0 {
            return Err(Error::new("R9DSHARD: current_term must be nonzero"));
        }
        let present = raw[17];
        if present > 1 {
            return Err(Error::new("R9DSHARD: voted_for_present must be 0 or 1"));
        }
        let voted_for_bytes: Id = raw[18..34].try_into().expect("id slice");
        let voted_for = if present == 0 {
            if nonzero_id(&voted_for_bytes) {
                return Err(Error::new("R9DSHARD: voted_for when absent"));
            }
            None
        } else {
            if !nonzero_id(&voted_for_bytes) {
                return Err(Error::new("R9DSHARD: voted_for when present"));
            }
            Some(voted_for_bytes)
        };
        let config_digest: Hash = raw[34..66].try_into().expect("hash slice");
        if !nonzero_hash(&config_digest) {
            return Err(Error::new("R9DSHARD: config_digest"));
        }
        let commit_index = read_u64(raw, 66);
        let last_applied_index = read_u64(raw, 74);
        if last_applied_index > commit_index {
            return Err(Error::new("R9DSHARD: last_applied_index exceeds commit_index"));
        }
        let snapshot_index = read_u64(raw, 82);
        let snapshot_term = read_u64(raw, 90);
        let snapshot_hash: Hash = raw[98..130].try_into().expect("hash slice");
        if snapshot_index == 0 {
            if snapshot_term != 0 {
                return Err(Error::new("R9DSHARD: snapshot_term must be zero when snapshot_index is zero"));
            }
            if nonzero_hash(&snapshot_hash) {
                return Err(Error::new("R9DSHARD: snapshot_hash when snapshot_index is zero"));
            }
        } else {
            if snapshot_term == 0 {
                return Err(Error::new("R9DSHARD: snapshot_term must be nonzero"));
            }
            if !nonzero_hash(&snapshot_hash) {
                return Err(Error::new("R9DSHARD: snapshot_hash"));
            }
            if snapshot_index > commit_index {
                return Err(Error::new("R9DSHARD: snapshot_index exceeds commit_index"));
            }
        }
        let local_node_id: Id = raw[130..146].try_into().expect("id slice");
        if !nonzero_id(&local_node_id) {
            return Err(Error::new("R9DSHARD: local_node_id"));
        }
        let local_node_incarnation = read_u64(raw, 146);
        if local_node_incarnation == 0 {
            return Err(Error::new("R9DSHARD: local_node_incarnation"));
        }
        let expected = blake3_label(HARD_DIGEST_LABEL, &raw[0..154]);
        if raw[154..186] != expected {
            return Err(Error::new("R9DSHARD: trailing digest mismatch"));
        }
        Ok(Self {
            current_term,
            voted_for,
            config_digest,
            commit_index,
            last_applied_index,
            snapshot_index,
            snapshot_term,
            snapshot_hash,
            local_node_id,
            local_node_incarnation,
        })
    }

    pub fn validate(&self) -> Result<()> {
        let encoded = self.encode();
        Self::decode(&encoded).map(|_| ())
    }
}

const _: () = assert!(HARD_MAGIC.len() == 9);
