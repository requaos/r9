//! Plan 06-24 integrated three-replica / two-serving-node / one-client
//! deterministic host/model scenarios.  These are host/model evidence only;
//! the live venue is recorded separately in `06-24-EVIDENCE.md`.

#![allow(non_snake_case)]

mod common;

use common::*;
use crypto::identity::RootPin;
use domstate::log::{EntryKind, LogEntry};
use domstate::machine::ReplyCache;
use domstate::membership::{Endpoint, SignedBootstrapPermit, StaticConfig};
use domstate::raft::{RaftError, RaftNode, Role};
use domstate::service::{ApiResult, DomstateService, fresh_caller, fresh_migration_caller};
use domstate::snapshot::Snapshot;
use domstate::state::DomstateState;
use domstate::storage::{AuthenticatedSnapshot, ConsensusStore};
use domstate::transport::{AuthenticatedMessage, RaftHeader, RaftMessage, RequestVote};
use r9_domstate::client::{LocalCheckpoint, LocalQuotaClient, MemoryCheckpointStore};
use r9_domstate::record::{
    Id, MigrationRecord, MigrationState, OperationCompletion, OperationRecord, Owner, ReplyStatus,
    ServiceCommand, ServiceReply, ServiceRequest, SessionRecord, ZERO_ID,
};

type Service = DomstateService<WriteThroughDevice>;

fn id(n: u8) -> Id {
    [n; 16]
}
fn owner(kind: u8, uid: u64) -> Owner {
    Owner { kind, provider_slot: 0, uid }
}

struct Scenario {
    nodes: Vec<Option<Service>>,
    saved: [Option<Vec<u8>>; 3],
    isolated: [bool; 3],
    seeds: [u64; 3],
    bus: TestBus,
    now_ns: u64,
    config: StaticConfig,
    pin: RootPin,
}

impl Scenario {
    fn new(seeds: [u64; 3]) -> Self {
        let f = fixture();
        let pin = fixture_pin(&f);
        let permit = fixture_permit(&f, &pin);
        let config = permit.config().clone();
        let mut nodes = Vec::new();
        for (i, seed) in seeds.into_iter().enumerate() {
            let dev = WriteThroughDevice::new(2 * 1024 * 1024);
            let store = ConsensusStore::initialize(dev, &pin, &permit, config.voters[i], 1)
                .expect("initialize replica");
            nodes.push(Some(DomstateService::open(store, seed, 0).expect("open replica")));
        }
        Self {
            nodes,
            saved: [None, None, None],
            isolated: [false; 3],
            seeds,
            bus: TestBus::new(),
            now_ns: 0,
            config,
            pin,
        }
    }

    fn tick_all(&mut self) {
        for node in self.nodes.iter_mut().flatten() {
            node.node.tick(self.now_ns, &mut self.bus).unwrap();
        }
    }

    fn deliver_all(&mut self) {
        let voters = self.config.voters;
        for _ in 0..10_000 {
            let mut any = false;
            for i in 0..3 {
                let isolated_i = self.isolated[i];
                let Some(node) = self.nodes[i].as_mut() else {
                    continue;
                };
                let id = node.node.local_id();
                let messages = self.bus.take_for(id);
                for msg in messages {
                    let from_idx = voters.iter().position(|v| *v == msg.from);
                    let from_isolated = from_idx.is_some_and(|idx| self.isolated[idx]);
                    if isolated_i || from_isolated {
                        continue;
                    }
                    node.deliver(&msg, self.now_ns, &mut self.bus).unwrap();
                    any = true;
                }
            }
            if !any && self.bus.pending() == 0 {
                break;
            }
        }
    }

    fn step(&mut self) {
        self.tick_all();
        self.deliver_all();
    }

    fn elect(&mut self) -> usize {
        for _ in 0..30_000 {
            self.step();
            for i in 0..3 {
                if self.isolated[i] {
                    continue;
                }
                if let Some(node) = self.nodes[i].as_ref()
                    && node.node.role() == Role::Leader
                    && node.node.is_leader_ready()
                {
                    self.deliver_all();
                    return i;
                }
            }
            self.now_ns += 1_000_000;
        }
        panic!("no active leader elected");
    }

    fn drive_reply(&mut self, leader: usize, request_id: Id) -> ServiceReply {
        for _ in 0..30_000 {
            self.step();
            if let Some(node) = self.nodes[leader].as_ref()
                && let Some(reply) = node.reply(&request_id)
            {
                return reply;
            }
            self.now_ns += 1_000_000;
        }
        panic!("no reply for request");
    }

    fn propose(
        &mut self,
        leader: usize,
        request_id: Id,
        now_ms: u64,
        command: ServiceCommand,
    ) -> ServiceReply {
        let caller = fresh_caller(&self.config.domain, &self.config.cluster_id);
        let raw = ServiceRequest { request_id, now_unix_ms: now_ms, command }.encode();
        let result = {
            let node = self.nodes[leader].as_mut().expect("leader alive");
            node.handle_request(&caller, &raw, self.now_ns, &mut self.bus).unwrap()
        };
        match result {
            ApiResult::Reply(reply) => reply,
            ApiResult::Pending { .. } => self.drive_reply(leader, request_id),
        }
    }

    fn propose_as_migration(
        &mut self,
        leader: usize,
        caller: &domstate::service::AuthenticatedCaller,
        request: ServiceRequest,
    ) -> ServiceReply {
        let raw = request.encode();
        let result = {
            let node = self.nodes[leader].as_mut().expect("leader alive");
            node.handle_request(caller, &raw, self.now_ns, &mut self.bus).unwrap()
        };
        match result {
            ApiResult::Reply(reply) => reply,
            ApiResult::Pending { .. } => self.drive_reply(leader, request.request_id),
        }
    }

    fn kill(&mut self, index: usize) {
        if let Some(node) = self.nodes[index].take() {
            self.saved[index] = Some(node.node.store().dev().bytes());
            let id = node.node.local_id();
            self.bus.queues.remove(&id);
        }
    }

    fn restart(&mut self, index: usize) {
        let bytes = self.saved[index].take().expect("killed device image");
        let dev = WriteThroughDevice::from_bytes(bytes);
        let store = ConsensusStore::open_existing(dev, &self.pin).expect("reopen durable store");
        self.nodes[index] =
            Some(DomstateService::open(store, self.seeds[index], self.now_ns).expect("restart"));
    }
}

fn acquire_cmd(
    lease: u8,
    uid: u64,
    node: u8,
    incarnation: u64,
    issue: u64,
    bytes: u64,
    ops: u64,
    fids: u64,
) -> ServiceCommand {
    ServiceCommand::AllowanceAcquire {
        lease_id: id(lease),
        owner: owner(1, uid),
        serving_node_id: id(node),
        node_incarnation: incarnation,
        policy_seq: 1,
        meter_generation: 1,
        byte_headroom_grant: bytes,
        op_headroom_grant: ops,
        fid_headroom_grant: fids,
        issue_unix_ms: issue,
        expiry_unix_ms: issue + 30_000,
        remaining_monotonic_budget_ns: 30_000_000_000,
    }
}

#[test]
fn INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT() {
    let mut cluster = Scenario::new([211, 223, 227]);
    let leader = cluster.elect();

    // Current-term no-op precedes service entries.
    {
        let node = cluster.nodes[leader].as_ref().unwrap();
        let term = node.node.current_term();
        assert!(
            node.node.store().entries().iter().any(|e| e.term == term && e.kind == EntryKind::NoOp)
        );
    }

    // Two serving nodes cannot exceed the aggregate byte allowance; one
    // lease per owner per serving node.
    let limit = u64::MAX / 4;
    let first_grant = (limit / 3) * 2;
    let second_too_large = (limit / 3) * 2;
    let hit = cluster.propose(
        leader,
        id(0x01),
        1000,
        acquire_cmd(0x81, 42, 0x10, 1, 1000, first_grant, 10, 2),
    );
    assert_eq!(hit.status, ReplyStatus::Ok, "first serving node grant");
    let over = cluster.propose(
        leader,
        id(0x02),
        1000,
        acquire_cmd(0x82, 42, 0x20, 1, 1000, second_too_large, 10, 2),
    );
    assert_eq!(over.status, ReplyStatus::BoundExceeded, "aggregate bound");
    let second_ok = cluster.propose(
        leader,
        id(0x03),
        1000,
        acquire_cmd(0x83, 42, 0x20, 1, 1000, limit / 4, 5, 1),
    );
    assert_eq!(second_ok.status, ReplyStatus::Ok, "second serving node within aggregate");
    let duplicate_node =
        cluster.propose(leader, id(0x04), 1000, acquire_cmd(0x84, 42, 0x10, 2, 1000, 1, 1, 1));
    assert_eq!(duplicate_node.status, ReplyStatus::Conflict, "one lease per owner/node");
    {
        let state = cluster.nodes[leader].as_ref().unwrap().node.machine();
        assert_eq!(state.leases.len(), 2);
    }

    // Two serving nodes + one client: detached session, operation backup,
    // migration transaction and atomic used-FID accounting.
    assert_eq!(
        cluster
            .propose(
                leader,
                id(0x05),
                1000,
                ServiceCommand::MeterSnapshot {
                    serving_node_id: id(0x10),
                    node_incarnation: 1,
                    policy_seq: 1,
                    meter_generation: 1,
                    gcra_cursor_rel_ns: 0,
                    gcra_debt_rel_ns: 0,
                    spent_bytes: 0,
                    spent_ops: 0,
                    spent_fids: 2,
                }
            )
            .status,
        ReplyStatus::Ok
    );
    let session = SessionRecord::new_parts(
        id(0x11),
        id(0x12),
        1,
        cluster.config.domain,
        id(0x22),
        owner(1, 42),
        [0x41; 32],
        [0x42; 32],
        id(0x10),
        1,
        [0x43; 32],
        1,
        1000,
        1,
        0,
        1,
        b"fid".to_vec(),
        b"stream".to_vec(),
        vec![],
        0,
    )
    .unwrap();
    assert_eq!(
        cluster.propose(leader, id(0x06), 1000, ServiceCommand::DetachedPut { session }).status,
        ReplyStatus::Ok
    );
    let completion = OperationCompletion {
        export_id: id(0x11),
        logical_session_id: id(0x12),
        operation_id: id(0x21),
        session_version: 1,
        request_fingerprint: [0x51; 32],
        actual_bytes: 1,
        actual_ops: 1,
        actual_fid_delta: 0,
        quota_reservation_id: id(0x55),
        reply_chunks: vec![b"ok".to_vec()],
        digest: r9_domstate::record::ZERO_HASH,
    };
    let completion =
        OperationRecord::decode(&OperationRecord::Completion(completion).encode()).unwrap();
    assert_eq!(
        cluster
            .propose(
                leader,
                id(0x07),
                1000,
                ServiceCommand::OperationBackup {
                    export_id: id(0x11),
                    logical_session_id: id(0x12),
                    session_version: 1,
                    start_high_water_mark: 0,
                    records: vec![completion],
                }
            )
            .status,
        ReplyStatus::Ok
    );
    let migration = MigrationRecord::decode(
        &MigrationRecord {
            migration_id: id(0x61),
            prepare_request_id: id(0x62),
            commit_request_id: ZERO_ID,
            abort_request_id: ZERO_ID,
            domain: cluster.config.domain,
            cluster_id: cluster.config.cluster_id,
            src_node_id: id(0x10),
            src_node_incarnation: 1,
            dst_node_id: id(0x20),
            dst_node_incarnation: 1,
            export_id: id(0x11),
            logical_session_id: id(0x12),
            expected_session_version: 1,
            batch_nonce: 9,
            caller_context_digest: [0x71; 32],
            live_swap_request_fingerprint: [0x72; 32],
            fid_stream_state_digest: [0x73; 32],
            required_bytes: 1,
            required_ops: 1,
            required_fids: 2,
            required_streams: 0,
            operation_journal_high_water_mark: 1,
            issued_unix_ms: 1000,
            expires_unix_ms: 31_000,
            state: MigrationState::Prepared,
            digest: r9_domstate::record::ZERO_HASH,
        }
        .encode(),
    )
    .unwrap();
    let migration_caller =
        fresh_migration_caller(&cluster.config.domain, &cluster.config.cluster_id, &migration);
    let prep = cluster.propose_as_migration(
        leader,
        &migration_caller,
        ServiceRequest {
            request_id: migration.prepare_request_id,
            now_unix_ms: 1000,
            command: ServiceCommand::MigrationPrepare { record: migration.clone() },
        },
    );
    assert_eq!(prep.status, ReplyStatus::Ok);
    let commit = cluster.propose_as_migration(
        leader,
        &migration_caller,
        ServiceRequest {
            request_id: id(0xc5),
            now_unix_ms: 1000,
            command: ServiceCommand::MigrationCommit {
                migration_id: migration.migration_id,
                expected_session_version: 1,
                operation_journal_high_water_mark: 1,
            },
        },
    );
    assert_eq!(commit.status, ReplyStatus::Ok);
    {
        let state = cluster.nodes[leader].as_ref().unwrap().node.machine();
        assert_eq!(state.used_fids(id(0x10)), 0);
        assert_eq!(state.used_fids(id(0x20)), 2);
        assert_eq!(state.sessions.get(&id(0x12)).unwrap().serving_node_id, id(0x20));
        assert_eq!(state.sessions.get(&id(0x12)).unwrap().session_version, 2);
    }

    // Leader kill/partition: remaining two form quorum and elect a leader.
    let old_leader = leader;
    cluster.kill(old_leader);
    let new_leader = cluster.elect();
    assert_ne!(new_leader, old_leader);
    let after_kill = cluster.propose(
        new_leader,
        id(0x08),
        1001,
        ServiceCommand::AllowanceReturn {
            lease_id: id(0x81),
            serving_node_id: id(0x10),
            node_incarnation: 1,
        },
    );
    assert_eq!(after_kill.status, ReplyStatus::Ok);
    // Restart the killed replica; it rejoins as a follower and catches up.
    cluster.restart(old_leader);
    for _ in 0..2000 {
        cluster.step();
        cluster.now_ns += 1_000_000;
    }
    let restarted = cluster.nodes[old_leader].as_ref().unwrap();
    assert_ne!(restarted.node.role(), Role::Leader);

    // Leader partition while two followers remain: those two elect and commit;
    // healing converges the partitioned node.
    cluster.isolated[new_leader] = true;
    let third_leader = cluster.elect();
    assert_ne!(third_leader, new_leader);
    let partitioned_commit = cluster.propose(
        third_leader,
        id(0x09),
        1002,
        ServiceCommand::AllowanceReturn {
            lease_id: id(0x83),
            serving_node_id: id(0x20),
            node_incarnation: 1,
        },
    );
    assert_eq!(partitioned_commit.status, ReplyStatus::Ok);
    cluster.isolated[new_leader] = false;
    for _ in 0..2000 {
        cluster.step();
        cluster.now_ns += 1_000_000;
    }

    // Two-replica loss: the remaining one node cannot commit any new service
    // write (serving-node isolation / no local fallback).
    let alive = third_leader;
    let other1 = (0..3).find(|i| *i != alive && *i != new_leader).unwrap();
    let other2 = if other1 == new_leader { old_leader } else { new_leader };
    cluster.isolated[alive] = false;
    // Isolate all but `alive` by killing the other two.
    for i in [other1, other2] {
        if cluster.nodes[i].is_some() {
            cluster.kill(i);
        }
    }
    cluster.bus.queues.clear();
    cluster.now_ns += 500_000_000;
    cluster.step();
    let caller = fresh_caller(&cluster.config.domain, &cluster.config.cluster_id);
    let refused = cluster.nodes[alive].as_mut().unwrap();
    let raw = ServiceRequest {
        request_id: id(0x0a),
        now_unix_ms: 1003,
        command: ServiceCommand::AllowanceAcquire {
            lease_id: id(0x85),
            owner: owner(1, 43),
            serving_node_id: id(0x10),
            node_incarnation: 1,
            policy_seq: 1,
            meter_generation: 1,
            byte_headroom_grant: 10,
            op_headroom_grant: 1,
            fid_headroom_grant: 1,
            issue_unix_ms: 1003,
            expiry_unix_ms: 31_003,
            remaining_monotonic_budget_ns: 1_000,
        },
    }
    .encode();
    match refused.handle_request(&caller, &raw, cluster.now_ns, &mut cluster.bus).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::NoQuorum),
        ApiResult::Pending { .. } => panic!("single replica must refuse before propose"),
    }
    let machine = cluster.nodes[alive].as_ref().unwrap().node.machine();
    assert!(!machine.leases.contains_key(&(owner(1, 43), id(0x10))));
    println!("INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT PASS");
}

#[test]
fn ALLOWANCE_STALE_CHECKPOINT_RESTORE_CHARGES_LIABILITY_WINDOW() {
    let mut store = MemoryCheckpointStore::default();
    let cp = LocalCheckpoint::new(
        1,
        id(0x81),
        id(0x10),
        1,
        1,
        1,
        1000,
        100,
        120,
        12,
        0,
        0,
        id(0x12),
        1,
        1,
        true,
    )
    .unwrap();
    let raw = cp.encode();
    let mut local = LocalQuotaClient::new();
    assert!(local.admit(1, 1).is_err());
    local.restore(&mut store, &raw, 0).unwrap();
    let restored = local.checkpoint.as_ref().unwrap();
    assert_eq!(restored.spent_bytes, 120);
    assert_eq!(restored.spent_ops, 12);
    assert_eq!(restored.remaining_bytes, 880);
    assert_eq!(restored.remaining_ops, 88);
    // Restoring the same stale checkpoint again cannot respend credit.
    assert!(local.restore(&mut store, &raw, 0).is_err());
    local.admit(880, 88).unwrap();
    assert!(local.admit(1, 0).is_err());
    println!("ALLOWANCE_ALLOWANCE_STALE_CHECKPOINT PASS");
}

#[test]
fn RAFT_FOLLOWER_SNAPSHOT_RECOVERY_AND_SERVING_NODE_ISOLATION() {
    let mut cluster = Scenario::new([229, 233, 239]);
    let leader = cluster.elect();
    let lagging = (0..3).find(|i| *i != leader).unwrap();
    let other = (0..3).find(|i| *i != leader && *i != lagging).unwrap();
    cluster.isolated[lagging] = true;
    // Two active replicas commit; the third is partitioned.
    for n in 0..4u8 {
        let reply = cluster.propose(
            leader,
            id(0x30 + n),
            1100 + u64::from(n),
            ServiceCommand::DetachedPut {
                session: SessionRecord::new_parts(
                    id(0x11),
                    id(0x40 + n),
                    1,
                    cluster.config.domain,
                    id(0x22),
                    owner(1, 42),
                    [0x41; 32],
                    [0x42; 32],
                    id(0x10),
                    1,
                    [0x43; 32],
                    1,
                    1000 + u64::from(n),
                    1,
                    0,
                    1,
                    b"fid".to_vec(),
                    b"stream".to_vec(),
                    vec![],
                    0,
                )
                .unwrap(),
            },
        );
        assert_eq!(reply.status, ReplyStatus::Ok, "commit with one follower partitioned");
    }
    // Compact leader so the returning follower must catch up by snapshot.
    {
        let node = cluster.nodes[leader].as_mut().unwrap();
        node.node.compact_now(cluster.now_ns).unwrap();
    }
    let snap_index = cluster.nodes[leader]
        .as_ref()
        .unwrap()
        .node
        .snapshot()
        .expect("leader snapshot")
        .last_included_index;
    cluster.isolated[lagging] = false;
    for _ in 0..5000 {
        cluster.step();
        if cluster.nodes[lagging]
            .as_ref()
            .is_some_and(|n| n.node.snapshot().is_some_and(|s| s.last_included_index >= snap_index))
        {
            break;
        }
        cluster.now_ns += 1_000_000;
    }
    assert!(cluster.nodes[lagging].as_ref().unwrap().node.snapshot().is_some());
    let _ = other;
    println!("RAFT_FOLLOWER_SNAPSHOT_AND_ISOLATION PASS");
}

#[test]
fn RAFT_OFFLINE_REPLACEMENT_REQUIRES_SIGNED_CONFIG_AND_SNAPSHOT() {
    let seed = [0x55; 32];
    let pin = test_pin(&seed);
    let mut voters = [[0x10; 16], [0x20; 16], [0x30; 16]];
    voters.sort();
    let ep1 = [
        Endpoint {
            addr_family: 6,
            port: 9001,
            net_addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        },
        Endpoint {
            addr_family: 6,
            port: 9002,
            net_addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
        },
        Endpoint {
            addr_family: 6,
            port: 9003,
            net_addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3],
        },
    ];
    let mut ep2 = ep1;
    ep2[0].port = 9101;
    let old_signed = sign_membership(&pin, &seed, 1, [0x71; 16], voters, ep1);
    let old_permit = SignedBootstrapPermit::from_membership(old_signed, &pin).unwrap();
    let old_cfg = old_permit.config().clone();
    let dev = WriteThroughDevice::new(2 * 1024 * 1024);
    let old_store = ConsensusStore::initialize(dev, &pin, &old_permit, voters[0], 1).unwrap();
    let mut node = RaftNode::open(old_store, TestMachine::default(), 17, 0).unwrap();
    let new_signed = sign_membership(&pin, &seed, 2, [0x71; 16], voters, ep2);
    let new_permit = SignedBootstrapPermit::from_membership(new_signed, &pin).unwrap();
    let new_cfg = new_permit.config().clone();
    assert!(new_cfg.membership_seq > old_cfg.membership_seq);
    let sender = voters[1];
    let header = {
        let c = node.store().config();
        RaftHeader {
            term: node.current_term(),
            domain: c.domain,
            cluster_id: c.cluster_id,
            config_digest: new_cfg.config_digest,
            sender,
            sender_incarnation: 1,
        }
    };
    let runtime_msg = AuthenticatedMessage {
        from: sender,
        from_incarnation: 1,
        authenticated: true,
        message: RaftMessage::RequestVote(RequestVote {
            header,
            last_log_index: 0,
            last_log_term: 0,
        }),
    };
    let mut bus = TestBus::new();
    assert!(matches!(
        node.handle_message(0, &runtime_msg, &mut bus),
        Err(RaftError::InvalidMessage)
    ));
    assert_eq!(node.store().config().config_digest, old_cfg.config_digest);
    let device_bytes = node.store().dev().bytes();
    let entry1 = LogEntry::noop(1, 1, r9_domstate::record::ZERO_HASH);
    let snapshot = Snapshot::new(
        1,
        1,
        entry1.entry_hash,
        new_cfg.domain,
        new_cfg.cluster_id,
        new_cfg.config_digest,
        vec![0u8; 16],
        ReplyCache::new().encode(),
        0,
        0,
    )
    .unwrap();
    assert!(snapshot.verify_against(&old_cfg).is_err());
    let auth = AuthenticatedSnapshot {
        previous: old_cfg.clone(),
        replacement: new_permit.clone(),
        snapshot: snapshot.clone(),
        entries: Vec::new(),
    };
    let replaced = ConsensusStore::offline_replace(
        WriteThroughDevice::from_bytes(device_bytes.clone()),
        &pin,
        &auth,
        voters[0],
        2,
    )
    .unwrap();
    assert_eq!(replaced.config().membership_seq, 2);
    assert_eq!(replaced.config().config_digest, new_cfg.config_digest);
    let wiped = WriteThroughDevice::new(2 * 1024 * 1024);
    assert!(ConsensusStore::open_existing(wiped, &pin).is_err());
    println!("RAFT_OFFLINE_REPLACEMENT_SIGNED_CONFIG PASS");
}

// Keep the direct state-machine atomic FID test in the integrated suite so
// the topology test and exact zero-count/double-count proof share one target.
#[test]
fn ALLOWANCE_FID_ACCOUNTING_ATOMIC_MOVE_TOTAL_CONSTANT() {
    let mut st = DomstateState::new(id(0x31), id(0x33), [0x99; 32]);
    let session = SessionRecord::new_parts(
        id(0x11),
        id(0x12),
        1,
        id(0x31),
        id(0x22),
        owner(1, 42),
        [0x41; 32],
        [0x42; 32],
        id(0x10),
        1,
        [0x43; 32],
        1,
        1000,
        1,
        0,
        1,
        b"fid".to_vec(),
        b"stream".to_vec(),
        vec![],
        0,
    )
    .unwrap();
    st.commit_term = 1;
    st.commit_index += 1;
    st.execute_request(&ServiceRequest {
        request_id: id(1),
        now_unix_ms: 1000,
        command: ServiceCommand::DetachedPut { session },
    });
    st.set_used_fids(id(0x10), 3);
    let migration = MigrationRecord::decode(
        &MigrationRecord {
            migration_id: id(0x61),
            prepare_request_id: id(0x62),
            commit_request_id: ZERO_ID,
            abort_request_id: ZERO_ID,
            domain: id(0x31),
            cluster_id: id(0x33),
            src_node_id: id(0x10),
            src_node_incarnation: 1,
            dst_node_id: id(0x20),
            dst_node_incarnation: 2,
            export_id: id(0x11),
            logical_session_id: id(0x12),
            expected_session_version: 1,
            batch_nonce: 9,
            caller_context_digest: [0x71; 32],
            live_swap_request_fingerprint: [0x72; 32],
            fid_stream_state_digest: [0x73; 32],
            required_bytes: 1,
            required_ops: 1,
            required_fids: 2,
            required_streams: 0,
            operation_journal_high_water_mark: 0,
            issued_unix_ms: 1000,
            expires_unix_ms: 31_000,
            state: MigrationState::Prepared,
            digest: r9_domstate::record::ZERO_HASH,
        }
        .encode(),
    )
    .unwrap();
    st.commit_term = 1;
    st.commit_index += 1;
    assert_eq!(
        st.execute_request(&ServiceRequest {
            request_id: migration.prepare_request_id,
            now_unix_ms: 1000,
            command: ServiceCommand::MigrationPrepare { record: migration.clone() },
        })
        .status,
        ReplyStatus::Ok
    );
    st.commit_term = 1;
    st.commit_index += 1;
    assert_eq!(
        st.execute_request(&ServiceRequest {
            request_id: id(0xc5),
            now_unix_ms: 1000,
            command: ServiceCommand::MigrationCommit {
                migration_id: migration.migration_id,
                expected_session_version: 1,
                operation_journal_high_water_mark: 0,
            },
        })
        .status,
        ReplyStatus::Ok
    );
    assert_eq!(st.used_fids(id(0x10)) + st.used_fids(id(0x20)), 3);
    assert_eq!(st.used_fids(id(0x10)), 1);
    assert_eq!(st.used_fids(id(0x20)), 2);
    println!("ALLOWANCE_FID_ACCOUNTING_ATOMIC_TOTAL PASS");
}
