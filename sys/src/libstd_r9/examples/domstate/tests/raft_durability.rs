#![allow(clippy::needless_range_loop)]

mod common;

use common::*;
use domstate::log::LogEntry;
use domstate::machine::ReplyCache;
use domstate::raft::{RaftError, RaftNode, Role};
use domstate::snapshot::Snapshot;
use domstate::storage::ConsensusStore;
use domstate::transport::{
    AppendEntries, AuthenticatedMessage, RaftHeader, RaftMessage, RequestVote,
};
use domstate::{ZERO_HASH};

type CrashNode = RaftNode<CrashDevice, TestMachine>;

fn open_crash_node(dev: CrashDevice, pin: &crypto::identity::RootPin, permit: &domstate::membership::SignedBootstrapPermit, voter: usize, seed: u64) -> CrashNode {
    let config = permit.config().clone();
    let store = ConsensusStore::initialize(dev, pin, permit, config.voters[voter], 1).unwrap();
    RaftNode::open(store, TestMachine::default(), seed, 0).unwrap()
}

fn header_for(
    config: &domstate::membership::StaticConfig,
    sender: domstate::Id,
    term: u64,
) -> RaftHeader {
    RaftHeader {
        term,
        domain: config.domain,
        cluster_id: config.cluster_id,
        config_digest: config.config_digest,
        sender,
        sender_incarnation: 1,
    }
}

#[test]
fn raft_append_ack_requires_durable_flush() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();
    let dev = CrashDevice::new(2 * 1024 * 1024);
    let handle = dev.clone();
    let mut node = open_crash_node(dev, &pin, &permit, 0, 3);
    handle.clear_ops();

    let sender = config.voters[1];
    let entry = LogEntry::noop(1, 1, ZERO_HASH);
    let append = AppendEntries {
        header: header_for(&config, sender, 1),
        prev_log_index: 0,
        prev_log_term: 0,
        prev_log_hash: ZERO_HASH,
        entries: vec![entry.clone()],
        leader_commit: 0,
    };
    let msg = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::AppendEntries(append),
    };
    let mut bus = TestBus::new();
    handle.fail_next_flush();
    let err = node.handle_message(0, &msg, &mut bus).unwrap_err();
    assert!(matches!(err, RaftError::Storage(_)), "flush failure is a storage error: {err:?}");
    assert!(bus.take_for(sender).is_empty(), "no acknowledgement before durable flush");
    let recovered = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert!(recovered.entries().is_empty(), "unflushed entry is not durable");

    handle.clear_failures();
    let mut bus = TestBus::new();
    node.handle_message(0, &msg, &mut bus).unwrap();
    let replies = bus.take_for(sender);
    assert_eq!(replies.len(), 1);
    match &replies[0].message {
        RaftMessage::AppendEntriesReply(reply) => {
            assert!(reply.success);
            assert_eq!(reply.match_index, 1);
        }
        _ => panic!("expected AppendEntriesReply"),
    }
    let recovered = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert_eq!(recovered.entries().len(), 1);
    assert_eq!(recovered.entries()[0].entry_hash, entry.entry_hash);
    assert!(matches!(handle.ops().last(), Some(DevOp::Flush)));
}

#[test]
fn raft_restart_preserves_vote_and_rejects_double_vote() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();
    let sender = config.voters[1];
    let other = config.voters[2];

    let dev = CrashDevice::new(2 * 1024 * 1024);
    let handle = dev.clone();
    let mut node = open_crash_node(dev, &pin, &permit, 0, 4);
    handle.clear_ops();
    let vote = RequestVote {
        header: header_for(&config, sender, 2),
        last_log_index: 0,
        last_log_term: 0,
    };
    let msg = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(vote),
    };
    let mut bus = TestBus::new();
    node.handle_message(0, &msg, &mut bus).unwrap();
    let replies = bus.take_for(sender);
    match &replies[0].message {
        RaftMessage::RequestVoteReply(reply) => assert!(reply.vote_granted),
        _ => panic!("expected RequestVoteReply"),
    }
    let recovered_store = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert_eq!(recovered_store.hard_state().current_term, 2);
    assert_eq!(recovered_store.hard_state().voted_for, Some(sender));
    let mut recovered = RaftNode::open(recovered_store, TestMachine::default(), 5, 0).unwrap();
    let other_vote = AuthenticatedMessage {
        from: other,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(RequestVote {
            header: header_for(&config, other, 2),
            last_log_index: 0,
            last_log_term: 0,
        }),
    };
    let mut bus = TestBus::new();
    recovered.handle_message(0, &other_vote, &mut bus).unwrap();
    let replies = bus.take_for(other);
    match &replies[0].message {
        RaftMessage::RequestVoteReply(reply) => assert!(!reply.vote_granted, "double vote refused"),
        _ => panic!("expected reply"),
    }
    assert_eq!(recovered.store().hard_state().voted_for, Some(sender));

    // A crash before the vote barrier must not leave a durable vote or reply.
    let dev2 = CrashDevice::new(2 * 1024 * 1024);
    let handle2 = dev2.clone();
    let mut node2 = open_crash_node(dev2, &pin, &permit, 0, 6);
    let msg2 = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(RequestVote {
            header: header_for(&config, sender, 2),
            last_log_index: 0,
            last_log_term: 0,
        }),
    };
    let mut bus = TestBus::new();
    handle2.fail_next_flush();
    assert!(matches!(node2.handle_message(0, &msg2, &mut bus), Err(RaftError::Storage(_))));
    assert!(bus.take_for(sender).is_empty());
    let recovered2 = ConsensusStore::open_existing(handle2.crash_copy(), &pin).unwrap();
    assert_eq!(recovered2.hard_state().current_term, 1);
    assert_eq!(recovered2.hard_state().voted_for, None);
}

struct CrashCluster {
    nodes: Vec<CrashNode>,
    devs: Vec<CrashDevice>,
    bus: TestBus,
    now_ns: u64,
    pin: crypto::identity::RootPin,
}

impl CrashCluster {
    fn new(seeds: [u64; 3]) -> Self {
        let f = fixture();
        let pin = fixture_pin(&f);
        let permit = fixture_permit(&f, &pin);
        let config = permit.config().clone();
        let mut nodes = Vec::new();
        let mut devs = Vec::new();
        for (i, seed) in seeds.into_iter().enumerate() {
            let dev = CrashDevice::new(2 * 1024 * 1024);
            devs.push(dev.clone());
            nodes.push(open_crash_node(dev, &pin, &permit, i, seed));
        }
        let _ = config;
        Self { nodes, devs, bus: TestBus::new(), now_ns: 0, pin }
    }
    fn step(&mut self) {
        for node in &mut self.nodes {
            node.tick(self.now_ns, &mut self.bus).unwrap();
        }
        self.deliver();
    }
    fn deliver(&mut self) {
        for _ in 0..10_000 {
            let mut any = false;
            for node in &mut self.nodes {
                let id = node.local_id();
                let msgs = self.bus.take_for(id);
                for msg in msgs {
                    node.handle_message(self.now_ns, &msg, &mut self.bus).unwrap();
                    any = true;
                }
            }
            if !any && self.bus.pending() == 0 {
                break;
            }
        }
    }
    fn elect(&mut self) -> usize {
        for _ in 0..20_000 {
            self.step();
            for (i, node) in self.nodes.iter().enumerate() {
                if node.role() == Role::Leader && node.is_leader_ready() {
                    self.deliver();
                    return i;
                }
            }
            self.now_ns += 1_000_000;
        }
        panic!("no leader");
    }
    fn commit(&mut self, leader: usize, request_id: domstate::Id, payload: Vec<u8>) {
        self.nodes[leader]
            .propose(self.now_ns, request_id, payload, &mut self.bus)
            .unwrap();
        for _ in 0..20_000 {
            self.step();
            if self.nodes[leader].reply(&request_id).is_some() {
                return;
            }
            self.now_ns += 1_000_000;
        }
        panic!("command not committed");
    }
}

#[test]
fn raft_restart_during_commit_never_applies_twice() {
    let mut cluster = CrashCluster::new([3, 6, 9]);
    let leader = cluster.elect();
    for dev in &cluster.devs {
        dev.clear_ops();
    }
    let req1 = [0xa1; 16];
    let req2 = [0xa2; 16];
    cluster.commit(leader, req1, b"first".to_vec());
    cluster.commit(leader, req2, b"second".to_vec());
    let pin = cluster.pin;
    let mut checked = 0usize;
    for dev in &cluster.devs {
        for snapshot_bytes in dev.flush_snapshots() {
            let copy = CrashDevice::from_durable(snapshot_bytes.len(), snapshot_bytes);
            let Ok(store) = ConsensusStore::open_existing(copy, &pin) else {
                panic!("every flush-point durable image must recover");
            };
            let hard = store.hard_state().clone();
            assert!(hard.last_applied_index <= hard.commit_index);
            let node = RaftNode::open(store, TestMachine::default(), 11, 0).unwrap();
            let hard_after = node.hard_state().clone();
            assert_eq!(hard_after.last_applied_index, hard_after.commit_index);
            let committed_commands = node
                .store()
                .entries()
                .iter()
                .filter(|e| e.index <= hard_after.commit_index && e.kind == domstate::log::EntryKind::Command)
                .count();
            assert_eq!(node.machine().commands_applied as usize, committed_commands);
            for count in node.machine().effects.values() {
                assert_eq!(*count, 1, "each committed request applies at most once");
            }
            checked += 1;
        }
    }
    assert!(checked > 10, "cut matrix covered many durable flush points");
}

#[test]
fn raft_snapshot_roundtrip_and_atomic_recovery() {
    let f = fixture();
    let pin = fixture_pin(&f);
    let permit = fixture_permit(&f, &pin);
    let config = permit.config().clone();
    let dev = CrashDevice::new(2 * 1024 * 1024);
    let handle = dev.clone();
    let mut store = ConsensusStore::initialize(dev, &pin, &permit, config.voters[0], 1).unwrap();
    handle.clear_ops();
    let e1 = LogEntry::noop(1, 1, ZERO_HASH);
    store.append(e1.clone()).unwrap();
    let req = [0x91; 16];
    let e2 = LogEntry::command(1, 2, e1.entry_hash, req, b"snap".to_vec()).unwrap();
    store.append(e2.clone()).unwrap();
    store.persist_commit_index(2).unwrap();
    store.persist_applied_index(2).unwrap();
    let snapshot = Snapshot::new(
        2,
        1,
        e2.entry_hash,
        config.domain,
        config.cluster_id,
        config.config_digest,
        b"state-payload".to_vec(),
        ReplyCache::new().encode(),
        0,
        0,
    )
    .unwrap();
    // Round-trip the golden-capable snapshot codec.
    let decoded = Snapshot::decode(&snapshot.encode()).unwrap();
    assert_eq!(decoded, snapshot);
    decoded.verify_against(&config).unwrap();

    handle.clear_ops();
    handle.fail_next_flush();
    assert!(store.write_snapshot(snapshot.clone()).is_err());
    handle.clear_failures();
    let rec = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert!(rec.snapshot().is_none());
    assert_eq!(rec.entries().len(), 2);

    store.write_snapshot(snapshot.clone()).unwrap();
    let mut hard = store.hard_state().clone();
    hard.snapshot_index = 2;
    hard.snapshot_term = 1;
    hard.snapshot_hash = snapshot.digest;
    handle.fail_next_flush();
    assert!(store.persist_hard_state(hard.clone()).is_err());
    handle.clear_failures();
    let rec = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert!(rec.snapshot().is_none(), "unpublished snapshot ignored at recovery");
    assert_eq!(rec.hard_state().snapshot_index, 0);
    assert_eq!(rec.entries().len(), 2);

    store.persist_hard_state(hard).unwrap();
    handle.fail_next_flush();
    assert!(store.compact_log(2).is_err());
    handle.clear_failures();
    let rec = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert_eq!(rec.snapshot().unwrap().last_included_index, 2);
    assert!(rec.entries().is_empty(), "covered entries filtered even before compaction finished");

    store.compact_log(2).unwrap();
    let rec = ConsensusStore::open_existing(handle.crash_copy(), &pin).unwrap();
    assert_eq!(rec.snapshot().unwrap().digest, snapshot.digest);
    assert!(rec.entries().is_empty());
    let ops = handle.ops();
    // Snapshot data or hard-state/covered-log barriers all end in flushes.
    assert!(ops.iter().filter(|op| matches!(op, DevOp::Flush)).count() >= 3);
}
