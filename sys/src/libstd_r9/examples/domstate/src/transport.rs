use crate::log::LogEntry;
use crate::snapshot::Snapshot;
use crate::{Hash, Id};

pub trait Clock {
    fn monotonic_ns(&self) -> u64;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaftHeader {
    pub term: u64,
    pub domain: Id,
    pub cluster_id: Id,
    pub config_digest: Hash,
    pub sender: Id,
    pub sender_incarnation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestVote {
    pub header: RaftHeader,
    pub last_log_index: u64,
    pub last_log_term: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestVoteReply {
    pub header: RaftHeader,
    pub vote_granted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendEntries {
    pub header: RaftHeader,
    pub prev_log_index: u64,
    pub prev_log_term: u64,
    pub prev_log_hash: Hash,
    pub entries: Vec<LogEntry>,
    pub leader_commit: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendEntriesReply {
    pub header: RaftHeader,
    pub success: bool,
    pub match_index: u64,
    pub conflict_index: Option<u64>,
    pub conflict_term: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallSnapshot {
    pub header: RaftHeader,
    pub snapshot: Snapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallSnapshotReply {
    pub header: RaftHeader,
    pub success: bool,
    pub last_included_index: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RaftMessage {
    RequestVote(RequestVote),
    RequestVoteReply(RequestVoteReply),
    AppendEntries(AppendEntries),
    AppendEntriesReply(AppendEntriesReply),
    InstallSnapshot(InstallSnapshot),
    InstallSnapshotReply(InstallSnapshotReply),
}

impl RaftMessage {
    pub fn header(&self) -> &RaftHeader {
        match self {
            Self::RequestVote(m) => &m.header,
            Self::RequestVoteReply(m) => &m.header,
            Self::AppendEntries(m) => &m.header,
            Self::AppendEntriesReply(m) => &m.header,
            Self::InstallSnapshot(m) => &m.header,
            Self::InstallSnapshotReply(m) => &m.header,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedMessage {
    pub from: Id,
    pub from_incarnation: u64,
    pub authenticated: bool,
    pub message: RaftMessage,
}

pub trait Transport {
    fn send(&mut self, from: Id, to: Id, message: RaftMessage);
    fn recv(&mut self, to: Id) -> Vec<AuthenticatedMessage>;
}
