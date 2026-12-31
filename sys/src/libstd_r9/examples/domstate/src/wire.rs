//! Network codec for the live `domstate` gate transport.

use crate::log::LogEntry;
use crate::snapshot::Snapshot;
use crate::transport::{
    AppendEntries, AppendEntriesReply, InstallSnapshot, InstallSnapshotReply, RaftHeader,
    RaftMessage, RequestVote, RequestVoteReply,
};
use crate::{Error, Hash, Id, Result, ZERO_HASH};

const MAX_ENTRIES: usize = 64;
const MAX_SNAPSHOT_WIRE: usize = 16 * 1024 * 1024;

struct Reader<'a> {
    raw: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(raw: &'a [u8]) -> Self {
        Self { raw, at: 0 }
    }
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(len).ok_or(Error::new("wire: length overflow"))?;
        let slice = self.raw.get(self.at..end).ok_or(Error::new("wire: truncated"))?;
        self.at = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("u32")))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("u64")))
    }
    fn id(&mut self) -> Result<Id> {
        Ok(self.take(16)?.try_into().expect("id"))
    }
    fn hash(&mut self) -> Result<Hash> {
        Ok(self.take(32)?.try_into().expect("hash"))
    }
    fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::new("wire: bad bool")),
        }
    }
    fn finish(self) -> Result<()> {
        if self.at == self.raw.len() {
            Ok(())
        } else {
            Err(Error::new("wire: trailing bytes"))
        }
    }
}

fn header(out: &mut Vec<u8>, h: &RaftHeader) {
    out.extend_from_slice(&h.term.to_le_bytes());
    out.extend_from_slice(&h.domain);
    out.extend_from_slice(&h.cluster_id);
    out.extend_from_slice(&h.config_digest);
    out.extend_from_slice(&h.sender);
    out.extend_from_slice(&h.sender_incarnation.to_le_bytes());
}

fn read_header(r: &mut Reader<'_>) -> Result<RaftHeader> {
    let term = r.u64()?;
    let domain = r.id()?;
    let cluster_id = r.id()?;
    let config_digest = r.hash()?;
    let sender = r.id()?;
    let sender_incarnation = r.u64()?;
    if term == 0 || sender_incarnation == 0 || sender == [0u8; 16] {
        return Err(Error::new("wire: zero header field"));
    }
    Ok(RaftHeader { term, domain, cluster_id, config_digest, sender, sender_incarnation })
}

fn bytes(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
}

fn read_bytes(r: &mut Reader<'_>, max: usize) -> Result<Vec<u8>> {
    let len = r.u32()? as usize;
    if len > max {
        return Err(Error::new("wire: field exceeds bound"));
    }
    Ok(r.take(len)?.to_vec())
}

pub fn encode_message(message: &RaftMessage) -> Vec<u8> {
    let mut out = Vec::new();
    match message {
        RaftMessage::RequestVote(m) => {
            out.push(1);
            header(&mut out, &m.header);
            out.extend_from_slice(&m.last_log_index.to_le_bytes());
            out.extend_from_slice(&m.last_log_term.to_le_bytes());
        }
        RaftMessage::RequestVoteReply(m) => {
            out.push(2);
            header(&mut out, &m.header);
            out.push(u8::from(m.vote_granted));
        }
        RaftMessage::AppendEntries(m) => {
            out.push(3);
            header(&mut out, &m.header);
            out.extend_from_slice(&m.prev_log_index.to_le_bytes());
            out.extend_from_slice(&m.prev_log_term.to_le_bytes());
            out.extend_from_slice(&m.prev_log_hash);
            out.extend_from_slice(&(m.entries.len() as u32).to_le_bytes());
            for entry in &m.entries {
                bytes(&mut out, &entry.encode());
            }
            out.extend_from_slice(&m.leader_commit.to_le_bytes());
        }
        RaftMessage::AppendEntriesReply(m) => {
            out.push(4);
            header(&mut out, &m.header);
            out.push(u8::from(m.success));
            out.extend_from_slice(&m.match_index.to_le_bytes());
            match m.conflict_index {
                Some(v) => {
                    out.push(1);
                    out.extend_from_slice(&v.to_le_bytes());
                }
                None => out.push(0),
            }
            match m.conflict_term {
                Some(v) => {
                    out.push(1);
                    out.extend_from_slice(&v.to_le_bytes());
                }
                None => out.push(0),
            }
        }
        RaftMessage::InstallSnapshot(m) => {
            out.push(5);
            header(&mut out, &m.header);
            bytes(&mut out, &m.snapshot.encode());
        }
        RaftMessage::InstallSnapshotReply(m) => {
            out.push(6);
            header(&mut out, &m.header);
            out.push(u8::from(m.success));
            out.extend_from_slice(&m.last_included_index.to_le_bytes());
        }
    }
    out
}

pub fn decode_message(raw: &[u8]) -> Result<RaftMessage> {
    let mut r = Reader::new(raw);
    let tag = r.u8()?;
    let message = match tag {
        1 => RaftMessage::RequestVote(RequestVote {
            header: read_header(&mut r)?,
            last_log_index: r.u64()?,
            last_log_term: r.u64()?,
        }),
        2 => RaftMessage::RequestVoteReply(RequestVoteReply {
            header: read_header(&mut r)?,
            vote_granted: r.bool()?,
        }),
        3 => {
            let header = read_header(&mut r)?;
            let prev_log_index = r.u64()?;
            let prev_log_term = r.u64()?;
            let prev_log_hash = r.hash()?;
            if prev_log_index == 0 && (prev_log_term != 0 || prev_log_hash != ZERO_HASH) {
                return Err(Error::new("wire: bad first append prev"));
            }
            if prev_log_index > 0 && prev_log_hash == ZERO_HASH {
                return Err(Error::new("wire: zero append prev hash"));
            }
            let count = r.u32()? as usize;
            if count > MAX_ENTRIES {
                return Err(Error::new("wire: too many append entries"));
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let encoded = read_bytes(&mut r, 8 * 1024 * 1024)?;
                let entry = LogEntry::decode(&encoded)?;
                if entry.encode() != encoded {
                    return Err(Error::new("wire: noncanonical log entry"));
                }
                entries.push(entry);
            }
            let leader_commit = r.u64()?;
            RaftMessage::AppendEntries(AppendEntries {
                header,
                prev_log_index,
                prev_log_term,
                prev_log_hash,
                entries,
                leader_commit,
            })
        }
        4 => {
            let header = read_header(&mut r)?;
            let success = r.bool()?;
            let match_index = r.u64()?;
            let conflict_index = if r.bool()? { Some(r.u64()?) } else { None };
            let conflict_term = if r.bool()? { Some(r.u64()?) } else { None };
            RaftMessage::AppendEntriesReply(AppendEntriesReply {
                header,
                success,
                match_index,
                conflict_index,
                conflict_term,
            })
        }
        5 => {
            let header = read_header(&mut r)?;
            let encoded = read_bytes(&mut r, MAX_SNAPSHOT_WIRE)?;
            let snapshot = Snapshot::decode(&encoded)?;
            if snapshot.encode() != encoded {
                return Err(Error::new("wire: noncanonical snapshot"));
            }
            RaftMessage::InstallSnapshot(InstallSnapshot { header, snapshot })
        }
        6 => RaftMessage::InstallSnapshotReply(InstallSnapshotReply {
            header: read_header(&mut r)?,
            success: r.bool()?,
            last_included_index: r.u64()?,
        }),
        _ => return Err(Error::new("wire: unknown message tag")),
    };
    r.finish()?;
    Ok(message)
}

pub fn encode_envelope(scope: &str, request: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + scope.len() + request.len());
    out.extend_from_slice(&(scope.len() as u32).to_le_bytes());
    out.extend_from_slice(scope.as_bytes());
    out.extend_from_slice(request);
    out
}

pub fn decode_envelope(raw: &[u8]) -> Result<(String, &[u8])> {
    if raw.len() < 4 {
        return Err(Error::new("wire: envelope truncated"));
    }
    let len = u32::from_le_bytes(raw[..4].try_into().expect("len")) as usize;
    if len > 256 || raw.len() < 4 + len {
        return Err(Error::new("wire: envelope scope"));
    }
    let scope = core::str::from_utf8(&raw[4..4 + len])
        .map_err(|_| Error::new("wire: envelope scope utf8"))?
        .to_string();
    Ok((scope, &raw[4 + len..]))
}

pub const RAFT_TAG: u8 = 0;
pub const SERVICE_TAG: u8 = 1;

pub fn encode_tagged(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + body.len());
    out.push(tag);
    out.extend_from_slice(body);
    out
}

pub fn decode_tagged(raw: &[u8]) -> Result<(u8, &[u8])> {
    let (tag, rest) = raw.split_first().ok_or(Error::new("wire: empty frame"))?;
    Ok((*tag, rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::RaftHeader;

    fn header() -> RaftHeader {
        RaftHeader {
            term: 2,
            domain: [1; 16],
            cluster_id: [2; 16],
            config_digest: [3; 32],
            sender: [4; 16],
            sender_incarnation: 1,
        }
    }

    #[test]
    fn raft_wire_roundtrips_and_rejects_trailing() {
        let msg = RaftMessage::RequestVote(RequestVote {
            header: header(),
            last_log_index: 7,
            last_log_term: 2,
        });
        let raw = encode_message(&msg);
        assert_eq!(decode_message(&raw).unwrap(), msg);
        let mut bad = raw.clone();
        bad.push(0);
        assert!(decode_message(&bad).is_err());
        let msg = RaftMessage::AppendEntriesReply(AppendEntriesReply {
            header: header(),
            success: false,
            match_index: 0,
            conflict_index: Some(4),
            conflict_term: Some(1),
        });
        assert_eq!(decode_message(&encode_message(&msg)).unwrap(), msg);
    }

    #[test]
    fn envelope_roundtrips() {
        let raw = encode_envelope("svc://domstate/aa/bb", b"req");
        let (scope, req) = decode_envelope(&raw).unwrap();
        assert_eq!(scope, "svc://domstate/aa/bb");
        assert_eq!(req, b"req");
        assert!(decode_envelope(&raw[..3]).is_err());
    }
}
