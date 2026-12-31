use std::collections::{BTreeMap, BTreeSet};

use crate::log::{EntryKind, LogEntry, MAX_LOG_PAYLOAD};
use crate::machine::{ReplyCache, StateMachine, MAX_REPLY_RECORDS};
use crate::snapshot::{Snapshot, MAX_STATE_PAYLOAD};
use crate::storage::{ConsensusStore, DurableBlockDevice};
use crate::transport::{
    AppendEntries, AppendEntriesReply, AuthenticatedMessage, Clock, InstallSnapshot,
    InstallSnapshotReply, RaftHeader, RaftMessage, RequestVote, RequestVoteReply, Transport,
};
use crate::{Error, Id, ZERO_HASH, ZERO_ID};

pub const ELECTION_TIMEOUT_MIN_NS: u64 = 300_000_000;
pub const ELECTION_TIMEOUT_MAX_NS: u64 = 600_000_000;
pub const HEARTBEAT_NS: u64 = 50_000_000;
pub const QUORUM_CONTACT_NS: u64 = 300_000_000;
pub const COMPACTION_ENTRIES: u64 = 1024;
pub const COMPACTION_PAYLOAD_BYTES: usize = 1024 * 1024;
const MAX_APPEND_ENTRIES: usize = 64;

fn normalize_seed(seed: u64) -> u64 {
    if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed }
}

fn next_rand(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn timeout_from_random(value: u64) -> u64 {
    let span = ELECTION_TIMEOUT_MAX_NS - ELECTION_TIMEOUT_MIN_NS + 1;
    ELECTION_TIMEOUT_MIN_NS + value % span
}

pub fn initial_election_timeout_ns(seed: u64) -> u64 {
    let mut state = normalize_seed(seed);
    timeout_from_random(next_rand(&mut state))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Follower,
    Candidate,
    Leader,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RaftError {
    NotLeader {
        current_term: u64,
        leader: Option<Id>,
        leader_endpoint_index: Option<usize>,
    },
    NoQuorum,
    JournalFull,
    InvalidCommand,
    InvalidMessage,
    Unauthenticated,
    Storage(&'static str),
}

impl core::fmt::Display for RaftError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for RaftError {}

impl From<RaftError> for Error {
    fn from(err: RaftError) -> Self {
        Error::new(match err {
            RaftError::NotLeader { .. } => "raft: not leader",
            RaftError::NoQuorum => "raft: no quorum",
            RaftError::JournalFull => "raft: journal full",
            RaftError::InvalidCommand => "raft: invalid command",
            RaftError::InvalidMessage => "raft: invalid message",
            RaftError::Unauthenticated => "raft: unauthenticated message",
            RaftError::Storage(message) => message,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalOutcome {
    Pending { index: u64 },
    Applied { index: u64, reply: Vec<u8> },
    Duplicate { reply: Vec<u8> },
}

fn storage_err(error: crate::Error) -> RaftError {
    RaftError::Storage(error.message)
}

pub struct RaftNode<D: DurableBlockDevice, M: StateMachine> {
    store: ConsensusStore<D>,
    machine: M,
    replies: ReplyCache,
    role: Role,
    leader_id: Option<Id>,
    leader_ready: bool,
    votes_received: BTreeSet<Id>,
    next_index: BTreeMap<Id, u64>,
    match_index: BTreeMap<Id, u64>,
    last_ack_ns: BTreeMap<Id, u64>,
    rng_state: u64,
    election_deadline_ns: u64,
    heartbeat_due_ns: u64,
}

impl<D: DurableBlockDevice, M: StateMachine> RaftNode<D, M> {
    pub fn open(
        mut store: ConsensusStore<D>,
        machine: M,
        seed: u64,
        now_ns: u64,
    ) -> core::result::Result<Self, RaftError> {
        let config = store.config().clone();
        let hard = store.hard_state().clone();
        let mut machine = machine;
        let mut replies = ReplyCache::new();
        let snapshot_index = hard.snapshot_index;
        if let Some(snapshot) = store.snapshot() {
            snapshot
                .verify_against(&config)
                .map_err(storage_err)?;
            machine
                .restore(&snapshot.state_payload)
                .map_err(storage_err)?;
            replies = ReplyCache::decode_live(
                &snapshot.live_state,
                snapshot.live_dedup_reply_count,
                snapshot.live_dedup_reply_bytes,
            )
            .map_err(storage_err)?;
        }
        // Rebuild the deterministic machine and reply cache from the snapshot
        // through the durable committed prefix. Entries already recorded applied
        // are rebuilt once; newly committed entries are applied and recorded.
        let mut expected = snapshot_index.saturating_add(1);
        while expected <= hard.commit_index {
            let entry = store
                .entry_at(expected)
                .cloned()
                .ok_or(RaftError::Storage("raft: missing log entry while restoring committed prefix"))?;
            replay_entry(&mut machine, &mut replies, &entry).map_err(storage_err)?;
            if expected > hard.last_applied_index {
                store.persist_applied_index(expected).map_err(storage_err)?;
            }
            expected = expected.saturating_add(1);
        }
        if store.hard_state().last_applied_index > hard.commit_index {
            return Err(RaftError::Storage("raft: applied index beyond commit"));
        }
        let mut rng_state = normalize_seed(seed);
        let timeout = timeout_from_random(next_rand(&mut rng_state));
        Ok(Self {
            store,
            machine,
            replies,
            role: Role::Follower,
            leader_id: None,
            leader_ready: false,
            votes_received: BTreeSet::new(),
            next_index: BTreeMap::new(),
            match_index: BTreeMap::new(),
            last_ack_ns: BTreeMap::new(),
            rng_state,
            election_deadline_ns: now_ns.saturating_add(timeout),
            heartbeat_due_ns: now_ns,
        })
    }

    pub fn local_id(&self) -> Id {
        self.store.hard_state().local_node_id
    }

    pub fn local_incarnation(&self) -> u64 {
        self.store.hard_state().local_node_incarnation
    }

    pub fn store(&self) -> &ConsensusStore<D> {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut ConsensusStore<D> {
        &mut self.store
    }

    pub fn machine(&self) -> &M {
        &self.machine
    }

    pub fn machine_mut(&mut self) -> &mut M {
        &mut self.machine
    }

    pub fn replies(&self) -> &ReplyCache {
        &self.replies
    }

    pub fn reply(&self, request_id: &Id) -> Option<&[u8]> {
        self.replies.get(request_id)
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn current_term(&self) -> u64 {
        self.store.hard_state().current_term
    }

    pub fn leader_id(&self) -> Option<Id> {
        self.leader_id
    }

    pub fn leader_endpoint_index(&self) -> Option<usize> {
        self.leader_id.and_then(|id| self.store.config().voter_index(&id))
    }

    pub fn is_leader_ready(&self) -> bool {
        self.leader_ready
    }

    pub fn election_deadline_ns(&self) -> u64 {
        self.election_deadline_ns
    }

    pub fn hard_state(&self) -> &crate::codec::HardState {
        self.store.hard_state()
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.store.snapshot()
    }

    fn header(&self, term: u64) -> RaftHeader {
        let config = self.store.config();
        RaftHeader {
            term,
            domain: config.domain,
            cluster_id: config.cluster_id,
            config_digest: config.config_digest,
            sender: self.local_id(),
            sender_incarnation: self.local_incarnation(),
        }
    }

    fn quorum(&self) -> usize {
        self.store.config().quorum()
    }

    fn reset_election_deadline(&mut self, now_ns: u64) {
        let timeout = timeout_from_random(next_rand(&mut self.rng_state));
        self.election_deadline_ns = now_ns.saturating_add(timeout);
    }

    fn persist_term_vote(&mut self, term: u64, vote: Option<Id>) -> core::result::Result<(), RaftError> {
        let mut hard = self.store.hard_state().clone();
        hard.current_term = term;
        hard.voted_for = vote;
        self.store.persist_hard_state(hard).map_err(storage_err)
    }

    fn observe_higher_term(&mut self, term: u64, now_ns: u64) -> core::result::Result<(), RaftError> {
        if term > self.store.hard_state().current_term {
            self.persist_term_vote(term, None)?;
            self.become_follower(now_ns);
        }
        Ok(())
    }

    fn become_follower(&mut self, now_ns: u64) {
        self.role = Role::Follower;
        self.leader_id = None;
        self.leader_ready = false;
        self.votes_received.clear();
        self.next_index.clear();
        self.match_index.clear();
        self.last_ack_ns.clear();
        self.reset_election_deadline(now_ns);
    }

    fn validate_header(&self, message: &AuthenticatedMessage) -> core::result::Result<RaftHeader, RaftError> {
        if !message.authenticated {
            return Err(RaftError::Unauthenticated);
        }
        let header = message.message.header().clone();
        let config = self.store.config();
        if header.sender != message.from
            || header.sender_incarnation != message.from_incarnation
            || header.sender_incarnation == 0
            || header.term == 0
            || header.sender == self.local_id()
            || !config.contains(&header.sender)
            || header.domain != config.domain
            || header.cluster_id != config.cluster_id
            || header.config_digest != config.config_digest
        {
            return Err(RaftError::InvalidMessage);
        }
        Ok(header)
    }

    pub fn tick_with_clock<C: Clock>(
        &mut self,
        clock: &C,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        self.tick(clock.monotonic_ns(), transport)
    }

    pub fn tick(
        &mut self,
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        if self.role == Role::Leader {
            if now_ns >= self.heartbeat_due_ns {
                self.replicate_all(now_ns, transport)?;
            }
        } else if now_ns >= self.election_deadline_ns {
            self.start_election(now_ns, transport)?;
        }
        Ok(())
    }

    fn start_election(
        &mut self,
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let term = self.store.hard_state().current_term.saturating_add(1);
        self.persist_term_vote(term, Some(self.local_id()))?;
        self.role = Role::Candidate;
        self.leader_id = None;
        self.leader_ready = false;
        self.votes_received.clear();
        self.votes_received.insert(self.local_id());
        self.reset_election_deadline(now_ns);
        let last_log_index = self.store.last_log_index();
        let last_log_term = self.store.last_log_term();
        for voter in self.store.config().voters {
            if voter != self.local_id() {
                transport.send(
                    self.local_id(),
                    voter,
                    RaftMessage::RequestVote(RequestVote {
                        header: self.header(term),
                        last_log_index,
                        last_log_term,
                    }),
                );
            }
        }
        Ok(())
    }

    fn become_leader(
        &mut self,
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let term = self.store.hard_state().current_term;
        let prev = self.store.last_log_hash();
        let index = self.store.last_log_index().saturating_add(1);
        let noop = LogEntry::noop(term, index, prev);
        self.store.append(noop).map_err(storage_err)?;
        self.role = Role::Leader;
        self.leader_id = Some(self.local_id());
        self.leader_ready = false;
        self.votes_received.clear();
        self.heartbeat_due_ns = now_ns;
        let next = self.store.last_log_index().saturating_add(1);
        self.next_index.clear();
        self.match_index.clear();
        self.last_ack_ns.clear();
        for voter in self.store.config().voters {
            if voter != self.local_id() {
                self.next_index.insert(voter, next);
                self.match_index.insert(voter, 0);
            }
        }
        self.replicate_all(now_ns, transport)?;
        Ok(())
    }

    fn leader_has_recent_quorum(&self, now_ns: u64) -> bool {
        let mut count = 1usize;
        for voter in self.store.config().voters {
            if voter == self.local_id() {
                continue;
            }
            if let Some(ts) = self.last_ack_ns.get(&voter)
                && now_ns.saturating_sub(*ts) <= QUORUM_CONTACT_NS
            {
                count += 1;
            }
        }
        count >= self.quorum()
    }

    fn replicate_all(
        &mut self,
        now_ns: u64,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        if self.role != Role::Leader {
            return Ok(());
        }
        let voters = self.store.config().voters;
        for voter in voters {
            if voter == self.local_id() {
                continue;
            }
            self.replicate_to(voter, transport)?;
        }
        self.heartbeat_due_ns = now_ns.saturating_add(HEARTBEAT_NS);
        Ok(())
    }

    fn replicate_to(
        &mut self,
        peer: Id,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let term = self.store.hard_state().current_term;
        let next = *self.next_index.get(&peer).unwrap_or(&self.store.last_log_index().saturating_add(1));
        if let Some(snapshot) = self.store.snapshot()
            && next <= snapshot.last_included_index
        {
            transport.send(
                self.local_id(),
                peer,
                RaftMessage::InstallSnapshot(InstallSnapshot {
                    header: self.header(term),
                    snapshot: snapshot.clone(),
                }),
            );
            return Ok(());
        }
        let prev_index = next.saturating_sub(1);
        let (prev_term, prev_hash) = if prev_index == 0 {
            (0u64, ZERO_HASH)
        } else if let Some(snapshot) = self.store.snapshot()
            && prev_index == snapshot.last_included_index
        {
            (snapshot.last_included_term, snapshot.last_included_entry_hash)
        } else if let Some(entry) = self.store.entry_at(prev_index) {
            (entry.term, entry.entry_hash)
        } else {
            return Err(RaftError::Storage("raft: leader next_index is not in log or snapshot"));
        };
        let entries: Vec<LogEntry> = self
            .store
            .entries()
            .iter()
            .filter(|entry| entry.index >= next)
            .take(MAX_APPEND_ENTRIES)
            .cloned()
            .collect();
        transport.send(
            self.local_id(),
            peer,
            RaftMessage::AppendEntries(AppendEntries {
                header: self.header(term),
                prev_log_index: prev_index,
                prev_log_term: prev_term,
                prev_log_hash: prev_hash,
                entries,
                leader_commit: self.store.hard_state().commit_index,
            }),
        );
        Ok(())
    }

    fn send_request_vote_reply(
        &mut self,
        peer: Id,
        term: u64,
        granted: bool,
        transport: &mut impl Transport,
    ) {
        transport.send(
            self.local_id(),
            peer,
            RaftMessage::RequestVoteReply(RequestVoteReply {
                header: self.header(term),
                vote_granted: granted,
            }),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn send_append_entries_reply(
        &mut self,
        peer: Id,
        term: u64,
        success: bool,
        match_index: u64,
        conflict_index: Option<u64>,
        conflict_term: Option<u64>,
        transport: &mut impl Transport,
    ) {
        transport.send(
            self.local_id(),
            peer,
            RaftMessage::AppendEntriesReply(AppendEntriesReply {
                header: self.header(term),
                success,
                match_index,
                conflict_index,
                conflict_term,
            }),
        );
    }

    fn send_install_snapshot_reply(
        &mut self,
        peer: Id,
        term: u64,
        success: bool,
        last_included_index: u64,
        transport: &mut impl Transport,
    ) {
        transport.send(
            self.local_id(),
            peer,
            RaftMessage::InstallSnapshotReply(InstallSnapshotReply {
                header: self.header(term),
                success,
                last_included_index,
            }),
        );
    }

    pub fn handle_message(
        &mut self,
        now_ns: u64,
        message: &AuthenticatedMessage,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let header = self.validate_header(message)?;
        let current_term = self.store.hard_state().current_term;
        if header.term < current_term {
            match &message.message {
                RaftMessage::RequestVote(_) => {
                    self.send_request_vote_reply(header.sender, current_term, false, transport);
                }
                RaftMessage::AppendEntries(_) => {
                    self.send_append_entries_reply(
                        header.sender, current_term, false, 0, None, None, transport,
                    );
                }
                RaftMessage::InstallSnapshot(_) => {
                    self.send_install_snapshot_reply(header.sender, current_term, false, 0, transport);
                }
                _ => {}
            }
            return Ok(());
        }
        if header.term > current_term {
            self.observe_higher_term(header.term, now_ns)?;
        }
        match message.message.clone() {
            RaftMessage::RequestVote(vote) => {
                let term = self.store.hard_state().current_term;
                let local_term = self.store.last_log_term();
                let local_index = self.store.last_log_index();
                let up_to_date = (vote.last_log_term, vote.last_log_index) >= (local_term, local_index);
                let voted = self.store.hard_state().voted_for;
                let can_vote = voted.is_none() || voted == Some(header.sender);
                let granted = up_to_date && can_vote;
                if granted {
                    self.persist_term_vote(term, Some(header.sender))?;
                    self.reset_election_deadline(now_ns);
                    if self.role != Role::Follower {
                        self.role = Role::Follower;
                        self.leader_id = None;
                        self.leader_ready = false;
                    }
                }
                self.send_request_vote_reply(header.sender, term, granted, transport);
            }
            RaftMessage::RequestVoteReply(reply) => {
                let term = self.store.hard_state().current_term;
                if reply.header.term != term || !reply.vote_granted {
                    return Ok(());
                }
                if self.role == Role::Candidate && self.votes_received.insert(header.sender)
                    && self.votes_received.len() >= self.quorum()
                {
                    self.become_leader(now_ns, transport)?;
                }
            }
            RaftMessage::AppendEntries(append) => {
                self.handle_append_entries(now_ns, append, header.sender, transport)?;
            }
            RaftMessage::AppendEntriesReply(reply) => {
                let term = self.store.hard_state().current_term;
                if reply.header.term != term {
                    return Ok(());
                }
                if self.role != Role::Leader {
                    return Ok(());
                }
                self.last_ack_ns.insert(header.sender, now_ns);
                if reply.success {
                    let matched = self
                        .match_index
                        .get(&header.sender)
                        .copied()
                        .unwrap_or(0)
                        .max(reply.match_index);
                    self.match_index.insert(header.sender, matched);
                    self.next_index.insert(header.sender, matched.saturating_add(1));
                    let advanced = self.advance_commit(now_ns)?;
                    if advanced {
                        self.replicate_all(now_ns, transport)?;
                    }
                } else {
                    let next = reply
                        .conflict_index
                        .unwrap_or_else(|| {
                            self.next_index
                                .get(&header.sender)
                                .copied()
                                .unwrap_or(1)
                                .saturating_sub(1)
                        })
                        .max(1);
                    let old = self.next_index.get(&header.sender).copied().unwrap_or(u64::MAX);
                    self.next_index.insert(header.sender, next.min(old));
                }
            }
            RaftMessage::InstallSnapshot(install) => {
                self.handle_install_snapshot(now_ns, install, header.sender, transport)?;
            }
            RaftMessage::InstallSnapshotReply(reply) => {
                let term = self.store.hard_state().current_term;
                if reply.header.term != term || self.role != Role::Leader {
                    return Ok(());
                }
                self.last_ack_ns.insert(header.sender, now_ns);
                if reply.success {
                    let matched = self
                        .match_index
                        .get(&header.sender)
                        .copied()
                        .unwrap_or(0)
                        .max(reply.last_included_index);
                    self.match_index.insert(header.sender, matched);
                    self.next_index.insert(header.sender, matched.saturating_add(1));
                    let advanced = self.advance_commit(now_ns)?;
                    if advanced {
                        self.replicate_all(now_ns, transport)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_append_entries(
        &mut self,
        now_ns: u64,
        append: AppendEntries,
        peer: Id,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let term = self.store.hard_state().current_term;
        if append.header.term != term {
            return Ok(());
        }
        if self.role != Role::Follower {
            self.become_follower(now_ns);
        }
        self.leader_id = Some(peer);
        self.reset_election_deadline(now_ns);
        let reply_term = self.store.hard_state().current_term;
        let snapshot = self.store.snapshot().cloned();
        let snapshot_index = snapshot.as_ref().map(|s| s.last_included_index).unwrap_or(0);
        let last_index = self.store.last_log_index();

        if append.prev_log_index > 0 && append.prev_log_index < snapshot_index {
            self.send_append_entries_reply(
                peer, reply_term, false, 0, Some(snapshot_index + 1), snapshot.as_ref().map(|s| s.last_included_term), transport,
            );
            return Ok(());
        }
        if append.prev_log_index > last_index {
            self.send_append_entries_reply(
                peer, reply_term, false, 0, Some(last_index + 1), None, transport,
            );
            return Ok(());
        }
        if append.prev_log_index == 0 {
            if append.prev_log_term != 0 || append.prev_log_hash != ZERO_HASH {
                return Err(RaftError::InvalidMessage);
            }
        } else {
            let (local_term, local_hash) = if let Some(snap) = &snapshot
                && append.prev_log_index == snap.last_included_index
            {
                (snap.last_included_term, snap.last_included_entry_hash)
            } else {
                let Some(entry) = self.store.entry_at(append.prev_log_index) else {
                    return Err(RaftError::InvalidMessage);
                };
                (entry.term, entry.entry_hash)
            };
            if local_term != append.prev_log_term || local_hash != append.prev_log_hash {
                let conflict_index = self
                    .store
                    .entries()
                    .iter()
                    .find(|entry| entry.term == local_term)
                    .map(|entry| entry.index)
                    .unwrap_or(append.prev_log_index);
                self.send_append_entries_reply(
                    peer,
                    reply_term,
                    false,
                    0,
                    Some(conflict_index),
                    Some(local_term),
                    transport,
                );
                return Ok(());
            }
        }
        let mut previous_hash = append.prev_log_hash;
        let mut expected_index = append.prev_log_index.saturating_add(1);
        for entry in &append.entries {
            if entry.index != expected_index || entry.prev_hash != previous_hash {
                self.send_append_entries_reply(
                    peer, reply_term, false, 0, Some(expected_index), None, transport,
                );
                return Ok(());
            }
            let encoded = entry.encode();
            let decoded = LogEntry::decode(&encoded).map_err(|_| RaftError::InvalidMessage)?;
            if decoded != *entry {
                return Err(RaftError::InvalidMessage);
            }
            previous_hash = entry.entry_hash;
            expected_index = expected_index.saturating_add(1);
        }

        let mut appended = false;
        for entry in &append.entries {
            if let Some(existing) = self.store.entry_at(entry.index).cloned() {
                if existing.term == entry.term && existing.entry_hash == entry.entry_hash {
                    continue;
                }
                if entry.index <= self.store.hard_state().commit_index {
                    self.send_append_entries_reply(
                        peer, reply_term, false, 0, Some(entry.index), Some(existing.term), transport,
                    );
                    return Ok(());
                }
                self.store
                    .truncate_uncommitted(entry.index.saturating_sub(1))
                    .map_err(storage_err)?;
            }
            self.store.append(entry.clone()).map_err(storage_err)?;
            appended = true;
        }
        let _ = appended;
        let match_index = append
            .prev_log_index
            .saturating_add(append.entries.len() as u64);
        if append.leader_commit > self.store.hard_state().commit_index {
            let target = append
                .leader_commit
                .min(self.store.last_log_index());
            if target > self.store.hard_state().commit_index {
                self.store.persist_commit_index(target).map_err(storage_err)?;
                self.apply_committed(now_ns)?;
            }
        }
        self.send_append_entries_reply(peer, reply_term, true, match_index, None, None, transport);
        Ok(())
    }

    fn handle_install_snapshot(
        &mut self,
        now_ns: u64,
        install: InstallSnapshot,
        peer: Id,
        transport: &mut impl Transport,
    ) -> core::result::Result<(), RaftError> {
        let term = self.store.hard_state().current_term;
        if install.header.term != term {
            return Ok(());
        }
        if self.role != Role::Follower {
            self.become_follower(now_ns);
        }
        self.leader_id = Some(peer);
        self.reset_election_deadline(now_ns);
        let snapshot = install.snapshot;
        snapshot
            .verify_against(self.store.config())
            .map_err(|_| RaftError::InvalidMessage)?;
        let reply_term = self.store.hard_state().current_term;
        if snapshot.last_included_index <= self.store.hard_state().commit_index {
            self.send_install_snapshot_reply(
                peer,
                reply_term,
                true,
                snapshot.last_included_index,
                transport,
            );
            return Ok(());
        }
        if let Some(existing) = self.store.entry_at(snapshot.last_included_index)
            && (existing.term != snapshot.last_included_term
                || existing.entry_hash != snapshot.last_included_entry_hash)
        {
            return Err(RaftError::InvalidMessage);
        }
        let restored_replies = ReplyCache::decode_live(
            &snapshot.live_state,
            snapshot.live_dedup_reply_count,
            snapshot.live_dedup_reply_bytes,
        )
        .map_err(storage_err)?;
        self.store.write_snapshot(snapshot.clone()).map_err(storage_err)?;
        self.machine
            .restore(&snapshot.state_payload)
            .map_err(storage_err)?;
        let mut hard = self.store.hard_state().clone();
        hard.commit_index = hard.commit_index.max(snapshot.last_included_index);
        hard.last_applied_index = snapshot.last_included_index;
        hard.snapshot_index = snapshot.last_included_index;
        hard.snapshot_term = snapshot.last_included_term;
        hard.snapshot_hash = snapshot.digest;
        self.store.persist_hard_state(hard).map_err(storage_err)?;
        let snapshot_index = snapshot.last_included_index;
        self.store.compact_log(snapshot_index).map_err(storage_err)?;
        self.replies = restored_replies;
        self.send_install_snapshot_reply(
            peer,
            reply_term,
            true,
            snapshot.last_included_index,
            transport,
        );
        Ok(())
    }

    fn advance_commit(&mut self, now_ns: u64) -> core::result::Result<bool, RaftError> {
        if self.role != Role::Leader {
            return Ok(false);
        }
        let current_term = self.store.hard_state().current_term;
        let last_index = self.store.last_log_index();
        let commit = self.store.hard_state().commit_index;
        let mut target = commit;
        let mut index = last_index;
        while index > commit {
            let entry = match self.store.entry_at(index).cloned() {
                Some(entry) => entry,
                None => break,
            };
            if entry.term != current_term {
                break;
            }
            let mut count = 1usize;
            for voter in self.store.config().voters {
                if voter == self.local_id() {
                    continue;
                }
                if self.match_index.get(&voter).copied().unwrap_or(0) >= index {
                    count += 1;
                }
            }
            if count >= self.quorum() {
                target = index;
                break;
            }
            index -= 1;
        }
        if target > commit {
            self.store.persist_commit_index(target).map_err(storage_err)?;
            self.apply_committed(now_ns)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn apply_committed(&mut self, now_ns: u64) -> core::result::Result<(), RaftError> {
        let commit = self.store.hard_state().commit_index;
        let mut applied = self.store.hard_state().last_applied_index;
        while applied < commit {
            let next = applied.saturating_add(1);
            let entry = self
                .store
                .entry_at(next)
                .cloned()
                .ok_or(RaftError::Storage("raft: missing committed log entry"))?;
            apply_entry(&mut self.machine, &mut self.replies, &entry).map_err(storage_err)?;
            self.store.persist_applied_index(next).map_err(storage_err)?;
            applied = next;
            if self.role == Role::Leader && entry.term == self.store.hard_state().current_term
                && entry.kind == EntryKind::NoOp
            {
                self.leader_ready = true;
            }
        }
        self.maybe_compact(now_ns)?;
        Ok(())
    }

    fn maybe_compact(&mut self, now_ns: u64) -> core::result::Result<(), RaftError> {
        let snapshot_index = self.store.snapshot().map(|s| s.last_included_index).unwrap_or(0);
        let mut entries = 0u64;
        let mut payload = 0usize;
        for entry in self.store.entries() {
            if entry.index > snapshot_index {
                entries += 1;
                payload = payload.saturating_add(entry.payload.len());
            }
        }
        if entries >= COMPACTION_ENTRIES || payload >= COMPACTION_PAYLOAD_BYTES {
            let _ = self.compact_now(now_ns)?;
        }
        Ok(())
    }

    pub fn compact_now(&mut self, _now_ns: u64) -> core::result::Result<bool, RaftError> {
        let hard = self.store.hard_state().clone();
        let snapshot_index = hard.snapshot_index;
        if hard.last_applied_index == 0 || hard.last_applied_index <= snapshot_index {
            return Ok(false);
        }
        let entry = self
            .store
            .entry_at(hard.last_applied_index)
            .cloned()
            .ok_or(RaftError::Storage("raft: snapshot entry missing"))?;
        let state_payload = self.machine.snapshot();
        if state_payload.is_empty() || state_payload.len() > MAX_STATE_PAYLOAD {
            return Err(RaftError::Storage("raft: snapshot state payload out of bounds"));
        }
        let live_state = self.replies.encode();
        let count = self.replies.len() as u32;
        let bytes = self.replies.bytes() as u32;
        let snapshot = Snapshot::new(
            hard.last_applied_index,
            entry.term,
            entry.entry_hash,
            self.store.config().domain,
            self.store.config().cluster_id,
            self.store.config().config_digest,
            state_payload,
            live_state,
            count,
            bytes,
        )
        .map_err(storage_err)?;
        let snapshot_digest = snapshot.digest;
        self.store.write_snapshot(snapshot).map_err(storage_err)?;
        let mut hard = self.store.hard_state().clone();
        hard.snapshot_index = hard.last_applied_index;
        hard.snapshot_term = entry.term;
        hard.snapshot_hash = snapshot_digest;
        self.store.persist_hard_state(hard).map_err(storage_err)?;
        let compact_through = self.store.hard_state().snapshot_index;
        self.store.compact_log(compact_through).map_err(storage_err)?;
        Ok(true)
    }

    pub fn authoritative_read<T>(
        &self,
        now_ns: u64,
        read: impl FnOnce(&M) -> T,
    ) -> core::result::Result<T, RaftError> {
        if self.role != Role::Leader || !self.leader_ready {
            return Err(RaftError::NotLeader {
                current_term: self.store.hard_state().current_term,
                leader: self.leader_id,
                leader_endpoint_index: self.leader_endpoint_index(),
            });
        }
        if !self.leader_has_recent_quorum(now_ns) {
            return Err(RaftError::NoQuorum);
        }
        Ok(read(&self.machine))
    }

    pub fn propose(
        &mut self,
        now_ns: u64,
        request_id: Id,
        payload: Vec<u8>,
        transport: &mut impl Transport,
    ) -> core::result::Result<ProposalOutcome, RaftError> {
        if self.role != Role::Leader {
            return Err(RaftError::NotLeader {
                current_term: self.store.hard_state().current_term,
                leader: self.leader_id,
                leader_endpoint_index: self.leader_endpoint_index(),
            });
        }
        if !self.leader_ready {
            return Err(RaftError::NotLeader {
                current_term: self.store.hard_state().current_term,
                leader: None,
                leader_endpoint_index: None,
            });
        }
        if request_id == ZERO_ID || payload.is_empty() || payload.len() > MAX_LOG_PAYLOAD {
            return Err(RaftError::InvalidCommand);
        }
        if let Some(reply) = self.replies.get(&request_id) {
            return Ok(ProposalOutcome::Duplicate { reply: reply.to_vec() });
        }
        if let Some(existing) = self.store.entries().iter().find(|entry| entry.service_request_id == request_id) {
            return Ok(ProposalOutcome::Pending { index: existing.index });
        }
        if self.replies.len() >= MAX_REPLY_RECORDS {
            return Err(RaftError::JournalFull);
        }
        if !self.leader_has_recent_quorum(now_ns) {
            return Err(RaftError::NoQuorum);
        }
        let index = self.store.last_log_index().saturating_add(1);
        let prev = self.store.last_log_hash();
        let entry = LogEntry::command(
            self.store.hard_state().current_term,
            index,
            prev,
            request_id,
            payload,
        )
        .map_err(|_| RaftError::InvalidCommand)?;
        self.store.append(entry).map_err(storage_err)?;
        self.replicate_all(now_ns, transport)?;
        Ok(ProposalOutcome::Pending { index })
    }
}

fn apply_entry<M: StateMachine>(
    machine: &mut M,
    replies: &mut ReplyCache,
    entry: &LogEntry,
) -> crate::Result<()> {
    match entry.kind {
        EntryKind::NoOp => {
            let _ = machine.apply(entry.index, entry.term, ZERO_ID, &[]);
        }
        EntryKind::Command => {
            if replies.get(&entry.service_request_id).is_some() {
                return Ok(());
            }
            let reply = machine.apply(
                entry.index,
                entry.term,
                entry.service_request_id,
                &entry.payload,
            );
            replies.insert(entry.service_request_id, reply)?;
        }
    }
    Ok(())
}

fn replay_entry<M: StateMachine>(
    machine: &mut M,
    replies: &mut ReplyCache,
    entry: &LogEntry,
) -> crate::Result<()> {
    if entry.kind == EntryKind::Command && replies.get(&entry.service_request_id).is_some() {
        return Ok(());
    }
    apply_entry(machine, replies, entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn election_timeout_is_deterministic_and_bounded() {
        for seed in 0..=256u64 {
            let timeout = initial_election_timeout_ns(seed);
            assert!((ELECTION_TIMEOUT_MIN_NS..=ELECTION_TIMEOUT_MAX_NS).contains(&timeout));
            assert_eq!(timeout, initial_election_timeout_ns(seed));
        }
    }

    #[test]
    fn election_timeout_covers_the_frozen_range() {
        let mut seen_min = false;
        let mut seen_max = false;
        for seed in 1..=10_000u64 {
            let timeout = initial_election_timeout_ns(seed);
            assert!((ELECTION_TIMEOUT_MIN_NS..=ELECTION_TIMEOUT_MAX_NS).contains(&timeout));
            seen_min |= timeout < ELECTION_TIMEOUT_MIN_NS + 1_000_000;
            seen_max |= timeout > ELECTION_TIMEOUT_MAX_NS - 1_000_000;
            if seen_min && seen_max {
                return;
            }
        }
        panic!("timeout generator did not cover both ends of 300..=600 ms");
    }
}
