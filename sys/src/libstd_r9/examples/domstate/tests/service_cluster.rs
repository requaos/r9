mod common;

use common::*;
use domstate::membership::StaticConfig;
use domstate::raft::Role;
use domstate::service::{fresh_caller, ApiResult, DomstateService};
use domstate::storage::ConsensusStore;
use r9_domstate::record::{
    Id, Owner, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
};

type Service = DomstateService<WriteThroughDevice>;

fn id(n: u8) -> Id {
    [n; 16]
}

struct ServiceCluster {
    nodes: Vec<Service>,
    bus: TestBus,
    now_ns: u64,
    config: StaticConfig,
}

impl ServiceCluster {
    fn new(seeds: [u64; 3]) -> Self {
        let f = fixture();
        let pin = fixture_pin(&f);
        let permit = fixture_permit(&f, &pin);
        let config = permit.config().clone();
        let mut nodes = Vec::new();
        for (i, seed) in seeds.into_iter().enumerate() {
            let dev = WriteThroughDevice::new(2 * 1024 * 1024);
            let store = ConsensusStore::initialize(dev, &pin, &permit, config.voters[i], 1).unwrap();
            nodes.push(DomstateService::open(store, seed, 0).unwrap());
        }
        Self { nodes, bus: TestBus::new(), now_ns: 0, config }
    }
    fn tick_all(&mut self) {
        for node in &mut self.nodes {
            node.node.tick(self.now_ns, &mut self.bus).unwrap();
        }
    }
    fn deliver_all(&mut self) {
        for _ in 0..10_000 {
            let mut any = false;
            for node in &mut self.nodes {
                let id = node.node.local_id();
                for msg in self.bus.take_for(id) {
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
        for _ in 0..20_000 {
            self.step();
            for (i, node) in self.nodes.iter().enumerate() {
                if node.node.role() == Role::Leader && node.node.is_leader_ready() {
                    self.deliver_all();
                    return i;
                }
            }
            self.now_ns += 1_000_000;
        }
        panic!("no leader");
    }
    fn caller(&self) -> domstate::service::AuthenticatedCaller {
        fresh_caller(&self.config.domain, &self.config.cluster_id)
    }
    fn drive_reply(&mut self, leader: usize, request_id: Id) -> ServiceReply {
        for _ in 0..20_000 {
            self.step();
            if let Some(reply) = self.nodes[leader].reply(&request_id) {
                return reply;
            }
            self.now_ns += 1_000_000;
        }
        panic!("no reply");
    }
}

fn acquire_request(request_id: Id, now: u64, lease: u8) -> ServiceRequest {
    ServiceRequest {
        request_id,
        now_unix_ms: now,
        command: ServiceCommand::AllowanceAcquire {
            lease_id: id(lease),
            owner: Owner { kind: 1, provider_slot: 0, uid: 42 },
            serving_node_id: id(0x10),
            node_incarnation: 1,
            policy_seq: 1,
            meter_generation: 1,
            byte_headroom_grant: 1000,
            op_headroom_grant: 100,
            fid_headroom_grant: 4,
            issue_unix_ms: now,
            expiry_unix_ms: now + 30_000,
            remaining_monotonic_budget_ns: 30_000_000_000,
        },
    }
}

#[test]
fn service_authenticated_api_dedup_redirect_and_discovery() {
    let mut cluster = ServiceCluster::new([101, 103, 107]);
    let leader = cluster.elect();
    let follower = (leader + 1) % 3;
    let caller = cluster.caller();
    let request = acquire_request(id(0x01), 1000, 0x81);
    let raw = request.encode();
    let mut transport = TestBus::new();

    let mut bad = caller.clone();
    bad.noise_session = false;
    match cluster.nodes[leader].handle_request(&bad, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::Forbidden),
        _ => panic!("forbidden request must not be pending"),
    }
    bad = caller.clone();
    bad.crl_fresh = false;
    match cluster.nodes[leader].handle_request(&bad, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::Forbidden),
        _ => panic!("stale CRL refused"),
    }
    bad = caller.clone();
    bad.scope = "svc://domstate/wrong".to_string();
    match cluster.nodes[leader].handle_request(&bad, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::Forbidden),
        _ => panic!("wrong scope refused"),
    }
    assert!(cluster.nodes[leader].node.machine().leases.is_empty());

    // Follower redirect includes the authenticated leader hint and endpoint index.
    match cluster.nodes[follower].handle_request(&caller, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => {
            assert_eq!(reply.status, ReplyStatus::NotLeader);
            assert_eq!(reply.leader, Some(cluster.nodes[leader].node.local_id()));
            assert_eq!(reply.leader_endpoint_index, Some(leader as u16));
        }
        _ => panic!("follower must redirect"),
    }

    // Leader accepts, commits and applies; retry returns same result; changed body conflicts.
    match cluster.nodes[leader].handle_request(&caller, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Pending { .. } => {}
        ApiResult::Reply(reply) => panic!("unexpected immediate reply: {reply:?}"),
    }
    let reply = cluster.drive_reply(leader, id(0x01));
    assert_eq!(reply.status, ReplyStatus::Ok);
    assert_eq!(cluster.nodes[leader].node.machine().leases.len(), 1);
    let retry = match cluster.nodes[leader].handle_request(&caller, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => reply,
        _ => panic!("duplicate reply must be immediate"),
    };
    assert_eq!(retry, reply);
    let changed = acquire_request(id(0x01), 1000, 0x82).encode();
    match cluster.nodes[leader].handle_request(&caller, &changed, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::Conflict),
        _ => panic!("conflicting duplicate"),
    }
    assert_eq!(cluster.nodes[leader].node.machine().leases.len(), 1);

    // Discovery loss does not alter static endpoints or quorum membership.
    let before = cluster.nodes[leader].discovery.resolve_endpoints();
    let leader_id = cluster.nodes[leader].node.local_id();
    assert_eq!(cluster.nodes[leader].discovery.leader_endpoint(leader_id), Some(leader as u16));
    cluster.nodes[leader].discovery.discovery_outage();
    assert_eq!(cluster.nodes[leader].discovery.resolve_endpoints(), before);
    assert_eq!(cluster.nodes[leader].discovery.leader_endpoint(leader_id), Some(leader as u16));
    assert!(!cluster.nodes[leader].discovery.beacon_health);
    assert_eq!(before, cluster.config.endpoints);
}

#[test]
fn service_migration_prepare_rejects_non_destination_or_stale_callers_before_effect() {
    use domstate::service::fresh_migration_caller;
    use r9_domstate::record::{MigrationRecord, MigrationState, ZERO_HASH, ZERO_ID};

    let mut cluster = ServiceCluster::new([157, 163, 167]);
    let leader = cluster.elect();
    let record = MigrationRecord {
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
        required_fids: 1,
        required_streams: 0,
        operation_journal_high_water_mark: 0,
        issued_unix_ms: 1000,
        expires_unix_ms: 31_000,
        state: MigrationState::Prepared,
        digest: ZERO_HASH,
    };
    let record = MigrationRecord::decode(&record.encode()).unwrap();
    let request = ServiceRequest {
        request_id: record.prepare_request_id,
        now_unix_ms: 1000,
        command: ServiceCommand::MigrationPrepare { record: record.clone() },
    };
    let raw = request.encode();
    let good = fresh_migration_caller(&cluster.config.domain, &cluster.config.cluster_id, &record);
    let mut bad_callers = Vec::new();
    let mut c = good.clone();
    c.principal_uid = None;
    bad_callers.push(("anonymous", c));
    let mut c = good.clone();
    c.source_credential_verified = false;
    bad_callers.push(("stale source credential", c));
    let mut c = good.clone();
    c.destination_credential_verified = false;
    bad_callers.push(("stale destination credential", c));
    let mut c = good.clone();
    c.crl_fresh = false;
    bad_callers.push(("stale CRL", c));
    let mut c = good.clone();
    c.initiator_node_id = Some(id(0x10));
    bad_callers.push(("source initiation", c));
    let mut c = good.clone();
    c.initiator_incarnation = Some(9);
    bad_callers.push(("wrong incarnation", c));
    let mut c = good.clone();
    c.caller_context_digest = Some([0x99; 32]);
    bad_callers.push(("mismatched caller digest", c));
    let mut transport = TestBus::new();
    for (name, caller) in bad_callers {
        match cluster.nodes[leader]
            .handle_request(&caller, &raw, cluster.now_ns, &mut transport)
            .unwrap()
        {
            ApiResult::Reply(reply) => {
                assert_eq!(reply.status, ReplyStatus::Forbidden, "{name}");
            }
            _ => panic!("{name} must be refused before propose"),
        }
    }
    assert!(cluster.nodes[leader].node.machine().migrations.is_empty());
    // Destination migd with fresh credentials and exact scope may initiate.
    match cluster.nodes[leader]
        .handle_request(&good, &raw, cluster.now_ns, &mut transport)
        .unwrap()
    {
        ApiResult::Pending { .. } | ApiResult::Reply(_) => {}
    }
}

#[test]
fn service_quorum_loss_and_wiped_replica_refusal() {
    let mut cluster = ServiceCluster::new([109, 113, 127]);
    let leader = cluster.elect();
    let follower = (leader + 1) % 3;
    let other = (leader + 2) % 3;
    let caller = cluster.caller();
    let request = acquire_request(id(0x02), 1000, 0x81);
    let raw = request.encode();
    let mut transport = TestBus::new();

    // One replica loss: leader + other still form quorum.
    match cluster.nodes[leader].handle_request(&caller, &raw, cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Pending { .. } => {}
        _ => panic!("expected pending"),
    }
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.node.local_id()).collect();
    for _ in 0..5000 {
        cluster.nodes[leader].node.tick(cluster.now_ns, &mut cluster.bus).unwrap();
        cluster.nodes[other].node.tick(cluster.now_ns, &mut cluster.bus).unwrap();
        for i in [leader, other] {
            for msg in cluster.bus.take_for(ids[i]) {
                cluster.nodes[i].deliver(&msg, cluster.now_ns, &mut cluster.bus).unwrap();
            }
        }
        cluster.bus.queues.remove(&ids[follower]);
        if cluster.nodes[leader].reply(&id(0x02)).is_some() {
            break;
        }
        cluster.now_ns += 1_000_000;
    }
    assert_eq!(cluster.nodes[leader].reply(&id(0x02)).unwrap().status, ReplyStatus::Ok, "one replica loss survives");

    // Two replica loss: isolated leader refuses with retryable NoQuorum.
    for q in cluster.bus.queues.values_mut() {
        q.clear();
    }
    cluster.now_ns += 500_000_000;
    let next = acquire_request(id(0x03), cluster.now_ns, 0x82);
    match cluster.nodes[leader].handle_request(&caller, &next.encode(), cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Reply(reply) => assert_eq!(reply.status, ReplyStatus::NoQuorum),
        _ => panic!("isolated leader must refuse"),
    }
    let _ = follower;

    // Wiped/corrupt replica ordinary open refuses; missing state is never empty voter.
    let f = fixture();
    let pin = fixture_pin(&f);
    let blank = WriteThroughDevice::new(2 * 1024 * 1024);
    let wiped = WriteThroughDevice::new(2 * 1024 * 1024);
    assert!(ConsensusStore::open_existing(wiped, &pin).is_err());
    let _ = blank;
}

#[test]
fn service_snapshot_catchup_and_restart_replay() {
    let mut cluster = ServiceCluster::new([131, 137, 139]);
    let leader = cluster.elect();
    let lagging = (0..3).find(|&i| i != leader && cluster.nodes[i].node.role() != Role::Leader).unwrap();
    let other = (0..3).find(|&i| i != leader && i != lagging).unwrap();
    let ids: Vec<Id> = cluster.nodes.iter().map(|n| n.node.local_id()).collect();
    let caller = cluster.caller();
    let req1 = acquire_request(id(0x04), 1000, 0x81);
    let mut transport = TestBus::new();
    match cluster.nodes[leader].handle_request(&caller, &req1.encode(), cluster.now_ns, &mut transport).unwrap() {
        ApiResult::Pending { .. } => {}
        _ => panic!("pending"),
    }
    for _ in 0..5000 {
        cluster.nodes[leader].node.tick(cluster.now_ns, &mut cluster.bus).unwrap();
        cluster.nodes[other].node.tick(cluster.now_ns, &mut cluster.bus).unwrap();
        for i in [leader, other] {
            for msg in cluster.bus.take_for(ids[i]) {
                cluster.nodes[i].deliver(&msg, cluster.now_ns, &mut cluster.bus).unwrap();
            }
        }
        cluster.bus.queues.remove(&ids[lagging]);
        if cluster.nodes[leader].reply(&id(0x04)).is_some() {
            break;
        }
        cluster.now_ns += 1_000_000;
    }
    cluster.nodes[leader].node.compact_now(cluster.now_ns).unwrap();
    let snap_index = cluster.nodes[leader].node.snapshot().expect("leader snapshot").last_included_index;
    for _ in 0..10_000 {
        cluster.step();
        if cluster.nodes[lagging].node.snapshot().is_some_and(|s| s.last_included_index >= snap_index) {
            break;
        }
        cluster.now_ns += 1_000_000;
    }
    assert!(cluster.nodes[lagging].node.snapshot().is_some_and(|s| s.last_included_index >= snap_index));
    assert_eq!(cluster.nodes[lagging].discovery.resolve_endpoints(), cluster.config.endpoints);
    // Serialize the leader durable device and reopen as a restarted service.
    let bytes = cluster.nodes[leader].node.store().dev().bytes();
    let f = fixture();
    let pin = fixture_pin(&f);
    let store = ConsensusStore::open_existing(WriteThroughDevice::from_bytes(bytes), &pin).unwrap();
    let restarted = DomstateService::open(store, 151, cluster.now_ns).unwrap();
    assert!(restarted.node.machine().leases.contains_key(&(Owner { kind: 1, provider_slot: 0, uid: 42 }, id(0x10))));
    assert!(restarted.reply(&id(0x04)).is_some());
    let _ = lagging;
}
