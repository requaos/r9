use std::collections::BTreeMap;

use crate::codec::{nonzero_id, read_u32};
use crate::{Error, Id, Result};

pub const MAX_REPLY_RECORDS: usize = 65_536;
pub const MAX_REPLY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyCache {
    replies: BTreeMap<Id, Vec<u8>>,
    bytes: usize,
}

impl ReplyCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.replies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.replies.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn get(&self, id: &Id) -> Option<&[u8]> {
        self.replies.get(id).map(Vec::as_slice)
    }

    pub fn insert(&mut self, id: Id, reply: Vec<u8>) -> Result<()> {
        if !nonzero_id(&id) {
            return Err(Error::new("domstate: zero service request id"));
        }
        if self.replies.contains_key(&id) {
            return Err(Error::new("domstate: duplicate reply id"));
        }
        if self.replies.len() >= MAX_REPLY_RECORDS {
            return Err(Error::new("domstate: reply cache count exhausted"));
        }
        let new_bytes = self.bytes.checked_add(reply.len()).ok_or(Error::new("domstate: reply bytes overflow"))?;
        if new_bytes > MAX_REPLY_BYTES {
            return Err(Error::new("domstate: reply cache bytes exhausted"));
        }
        self.replies.insert(id, reply);
        self.bytes = new_bytes;
        Ok(())
    }

    pub fn can_insert(&self, reply_len: usize) -> bool {
        self.replies.len() < MAX_REPLY_RECORDS
            && self.bytes.checked_add(reply_len).is_some_and(|n| n <= MAX_REPLY_BYTES)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.replies.len() as u32).to_le_bytes());
        for (id, reply) in &self.replies {
            out.extend_from_slice(id);
            out.extend_from_slice(&(reply.len() as u32).to_le_bytes());
            out.extend_from_slice(reply);
        }
        out
    }

    pub fn decode_live(bytes: &[u8], declared_count: u32, declared_bytes: u32) -> Result<Self> {
        if bytes.len() < 4 {
            return Err(Error::new("ReplyCache: truncated live state"));
        }
        let count = read_u32(bytes, 0);
        if count != declared_count {
            return Err(Error::new("ReplyCache: count mismatch"));
        }
        if count as usize > MAX_REPLY_RECORDS {
            return Err(Error::new("ReplyCache: count exceeds 65536"));
        }
        let mut replies = BTreeMap::new();
        let mut at = 4usize;
        let mut total_bytes = 0usize;
        let mut previous: Option<Id> = None;
        for _ in 0..count {
            let end_id = at.checked_add(16).ok_or(Error::new("ReplyCache: length overflow"))?;
            if end_id > bytes.len() {
                return Err(Error::new("ReplyCache: truncated id"));
            }
            let id: Id = bytes[at..end_id].try_into().expect("id slice");
            if !nonzero_id(&id) {
                return Err(Error::new("ReplyCache: zero id"));
            }
            if let Some(prev) = previous
                && id <= prev
            {
                return Err(Error::new("ReplyCache: ids not sorted unique"));
            }
            at = end_id;
            let end_len = at.checked_add(4).ok_or(Error::new("ReplyCache: length overflow"))?;
            if end_len > bytes.len() {
                return Err(Error::new("ReplyCache: truncated reply length"));
            }
            let len = read_u32(bytes, at) as usize;
            at = end_len;
            let end_reply = at.checked_add(len).ok_or(Error::new("ReplyCache: length overflow"))?;
            if end_reply > bytes.len() {
                return Err(Error::new("ReplyCache: truncated reply"));
            }
            total_bytes = total_bytes.checked_add(len).ok_or(Error::new("ReplyCache: bytes overflow"))?;
            if total_bytes > MAX_REPLY_BYTES {
                return Err(Error::new("ReplyCache: reply bytes exceed 64 MiB"));
            }
            replies.insert(id, bytes[at..end_reply].to_vec());
            at = end_reply;
            previous = Some(id);
        }
        if at != bytes.len() {
            return Err(Error::new("ReplyCache: trailing bytes"));
        }
        if total_bytes != declared_bytes as usize {
            return Err(Error::new("ReplyCache: bytes mismatch"));
        }
        Ok(Self { replies, bytes: total_bytes })
    }
}

pub trait StateMachine {
    fn apply(&mut self, index: u64, term: u64, request_id: Id, payload: &[u8]) -> Vec<u8>;
    fn snapshot(&self) -> Vec<u8>;
    fn restore(&mut self, state: &[u8]) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_cache_roundtrip_is_canonical_and_bounded() {
        let mut cache = ReplyCache::new();
        cache.insert([2; 16], b"two".to_vec()).unwrap();
        cache.insert([1; 16], b"one".to_vec()).unwrap();
        let encoded = cache.encode();
        let decoded = ReplyCache::decode_live(&encoded, 2, 6).unwrap();
        assert_eq!(decoded, cache);
        assert_eq!(ReplyCache::decode_live(&encoded, 1, 6).unwrap_err().message, "ReplyCache: count mismatch");
    }
}
