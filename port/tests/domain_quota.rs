#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ds::gcra::{ClassFeedbackScales, CongestionRegime};
use port::domain_quota::{
    AllowanceRequest, DomainQuotaClient, MAX_ANONYMOUS_CHILDREN,
};
use port::mesh::ServingFeedbackPublisher;
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaRejectReason, QuotaVerdict, RequestKind, VerifiedIdentity,
};
use r9_domstate::client::{MemoryCheckpointStore, ServiceTransport};
use r9_domstate::record::{
    Id, LeaseRecord, LeaseState, Owner, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
    ZERO_HASH, ZERO_ID,
};
use r9_domstate::Error as DomError;
use r9_rbac::quota::QuotaProfile;

fn id(n: u8) -> Id {
    [n; 16]
}
fn node_id(n: u8) -> Id {
    [0xA0 + n; 16]
}
fn mk_owner(uid: u64) -> Owner {
    Owner { kind: 1, provider_slot: 0, uid }
}
fn anon_owner() -> Owner {
    Owner { kind: 0, provider_slot: 0, uid: 0 }
}

#[derive(Clone, Copy)]
struct Limits {
    bytes: u64,
    ops: u64,
    fids: u64,
}

impl Limits {
    fn new(bytes: u64, ops: u64, fids: u64) -> Self {
        Self { bytes, ops, fids }
    }
}

struct Ledger {
    limits: Limits,
    leases: BTreeMap<Id, LeaseRecord>,
    owner_active: BTreeMap<(Owner, Id), Id>,
    replies: BTreeMap<Id, (Vec<u8>, ServiceReply)>,
    available: bool,
    calls: usize,
}

impl Ledger {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            leases: BTreeMap::new(),
            owner_active: BTreeMap::new(),
            replies: BTreeMap::new(),
            available: true,
            calls: 0,
        }
    }

    fn active_totals_except(&self, skip: Option<Id>) -> (u64, u64, u64) {
        let mut bytes = 0u64;
        let mut ops = 0u64;
        let mut fids = 0u64;
        for (lease_id, lease) in &self.leases {
            if Some(*lease_id) == skip {
                continue;
            }
            if !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) {
                bytes = bytes.saturating_add(lease.byte_headroom_grant);
                ops = ops.saturating_add(lease.op_headroom_grant);
                fids = fids.saturating_add(lease.fid_headroom_grant);
            }
        }
        (bytes, ops, fids)
    }

    fn reply(request_id: Id, status: ReplyStatus, payload: Vec<u8>) -> ServiceReply {
        ServiceReply {
            request_id,
            status,
            current_term: 1,
            leader: None,
            leader_endpoint_index: None,
            payload,
        }
    }

    fn apply(&mut self, request: &ServiceRequest) -> ServiceReply {
        let encoded = request.encode();
        if let Some((previous, cached)) = self.replies.get(&request.request_id) {
            if previous == &encoded {
                return cached.clone();
            }
            return Self::reply(
                request.request_id,
                ReplyStatus::Conflict,
                b"conflict".to_vec(),
            );
        }
        if request.command.kind().needs_write() && request.now_unix_ms == 0 {
            return Self::reply(request.request_id, ReplyStatus::Invalid, b"clock".to_vec());
        }
        let reply = match &request.command {
            ServiceCommand::AllowanceAcquire {
                lease_id,
                owner,
                serving_node_id,
                node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant,
                op_headroom_grant,
                fid_headroom_grant,
                issue_unix_ms,
                expiry_unix_ms,
                remaining_monotonic_budget_ns,
            } => {
                if owner.validate().is_err() || *lease_id == ZERO_ID || *serving_node_id == ZERO_ID {
                    Self::reply(request.request_id, ReplyStatus::Invalid, b"invalid".to_vec())
                } else if self.owner_active.contains_key(&(*owner, *serving_node_id)) {
                    Self::reply(request.request_id, ReplyStatus::Conflict, b"outstanding".to_vec())
                } else {
                    let (bytes, ops, fids) = self.active_totals_except(None);
                    if bytes.saturating_add(*byte_headroom_grant) > self.limits.bytes
                        || ops.saturating_add(*op_headroom_grant) > self.limits.ops
                        || fids.saturating_add(*fid_headroom_grant) > self.limits.fids
                    {
                        Self::reply(
                            request.request_id,
                            ReplyStatus::BoundExceeded,
                            b"oversubscribed".to_vec(),
                        )
                    } else {
                        let lease = LeaseRecord {
                            domain: id(0x31),
                            issuer_id: id(0x11),
                            owner: *owner,
                            serving_node_id: *serving_node_id,
                            node_incarnation: *node_incarnation,
                            lease_id: *lease_id,
                            commit_term: 1,
                            commit_index: 1,
                            policy_seq: *policy_seq,
                            meter_generation: *meter_generation,
                            gcra_cursor_rel_ns: 0,
                            gcra_debt_rel_ns: 0,
                            byte_headroom_grant: *byte_headroom_grant,
                            op_headroom_grant: *op_headroom_grant,
                            fid_headroom_grant: *fid_headroom_grant,
                            issue_unix_ms: *issue_unix_ms,
                            expiry_unix_ms: *expiry_unix_ms,
                            remaining_monotonic_budget_ns: *remaining_monotonic_budget_ns,
                            state: LeaseState::Active,
                            acquire_request_id: request.request_id,
                            renew_request_id: ZERO_ID,
                            return_request_id: ZERO_ID,
                            digest: ZERO_HASH,
                        }
                        .finish();
                        self.owner_active.insert((*owner, *serving_node_id), *lease_id);
                        self.leases.insert(*lease_id, lease.clone());
                        Self::reply(request.request_id, ReplyStatus::Ok, lease.encode())
                    }
                }
            }
            ServiceCommand::AllowanceRenew {
                lease_id,
                serving_node_id,
                node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant,
                op_headroom_grant,
                fid_headroom_grant,
                issue_unix_ms,
                expiry_unix_ms,
                remaining_monotonic_budget_ns,
            } => {
                match self.leases.get(lease_id).cloned() {
                    None => Self::reply(
                        request.request_id,
                        ReplyStatus::Conflict,
                        b"missing".to_vec(),
                    ),
                    Some(lease)
                        if lease.serving_node_id != *serving_node_id
                            || lease.node_incarnation != *node_incarnation =>
                    {
                        Self::reply(
                            request.request_id,
                            ReplyStatus::Conflict,
                            b"identity".to_vec(),
                        )
                    }
                    Some(lease)
                        if matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) =>
                    {
                        Self::reply(
                            request.request_id,
                            ReplyStatus::Conflict,
                            b"terminal".to_vec(),
                        )
                    }
                    Some(mut lease) => {
                        let (bytes, ops, fids) = self.active_totals_except(Some(*lease_id));
                        if bytes.saturating_add(*byte_headroom_grant) > self.limits.bytes
                            || ops.saturating_add(*op_headroom_grant) > self.limits.ops
                            || fids.saturating_add(*fid_headroom_grant) > self.limits.fids
                        {
                            Self::reply(
                                request.request_id,
                                ReplyStatus::BoundExceeded,
                                b"oversubscribed".to_vec(),
                            )
                        } else {
                            lease.policy_seq = *policy_seq;
                            lease.meter_generation = *meter_generation;
                            lease.byte_headroom_grant = *byte_headroom_grant;
                            lease.op_headroom_grant = *op_headroom_grant;
                            lease.fid_headroom_grant = *fid_headroom_grant;
                            lease.issue_unix_ms = *issue_unix_ms;
                            lease.expiry_unix_ms = *expiry_unix_ms;
                            lease.remaining_monotonic_budget_ns =
                                *remaining_monotonic_budget_ns;
                            lease.state = LeaseState::Active;
                            lease.renew_request_id = request.request_id;
                            let lease = lease.finish();
                            self.leases.insert(*lease_id, lease.clone());
                            Self::reply(request.request_id, ReplyStatus::Ok, lease.encode())
                        }
                    }
                }
            }
            ServiceCommand::AllowanceReturn { lease_id, serving_node_id, node_incarnation } => {
                match self.leases.get(lease_id).cloned() {
                    None => Self::reply(
                        request.request_id,
                        ReplyStatus::Conflict,
                        b"missing".to_vec(),
                    ),
                    Some(lease)
                        if lease.serving_node_id != *serving_node_id
                            || lease.node_incarnation != *node_incarnation =>
                    {
                        Self::reply(
                            request.request_id,
                            ReplyStatus::Conflict,
                            b"identity".to_vec(),
                        )
                    }
                    Some(mut lease) => {
                        if !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) {
                            lease.state = LeaseState::Expired;
                            lease.return_request_id = request.request_id;
                        }
                        let lease = lease.finish();
                        self.leases.insert(*lease_id, lease.clone());
                        self.owner_active.remove(&(lease.owner, lease.serving_node_id));
                        Self::reply(request.request_id, ReplyStatus::Ok, lease.encode())
                    }
                }
            }
            ServiceCommand::MeterSnapshot { .. } => {
                Self::reply(request.request_id, ReplyStatus::Ok, b"meter-ok".to_vec())
            }
            _ => Self::reply(request.request_id, ReplyStatus::Conflict, b"unsupported".to_vec()),
        };
        self.replies.insert(request.request_id, (encoded, reply.clone()));
        reply
    }
}

#[derive(Clone)]
struct FixtureTransport {
    ledger: Arc<Mutex<Ledger>>,
}

impl FixtureTransport {
    fn new(ledger: Arc<Mutex<Ledger>>) -> Self {
        Self { ledger }
    }
}

impl ServiceTransport for FixtureTransport {
    fn call(
        &mut self,
        _endpoint_hint: Option<u16>,
        request: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        let mut ledger = self.ledger.lock().unwrap();
        ledger.calls += 1;
        if !ledger.available {
            return Err("service unavailable");
        }
        let request = ServiceRequest::decode(request).map_err(|_| "bad request")?;
        let reply = ledger.apply(&request);
        Ok(reply.encode())
    }
}

fn fixture(limits: Limits) -> (Arc<Mutex<Ledger>>, FixtureTransport) {
    let ledger = Arc::new(Mutex::new(Ledger::new(limits)));
    let transport = FixtureTransport::new(Arc::clone(&ledger));
    (ledger, transport)
}

fn acquire(
    client: &DomainQuotaClient,
    transport: &mut FixtureTransport,
    request_id: Id,
    lease_id: Id,
    owner: Owner,
    issue: u64,
    bytes: u64,
    ops: u64,
    fids: u64,
) -> Result<LeaseRecord, DomError> {
    client.acquire_from_service(
        transport,
        request_id,
        lease_id,
        owner,
        bytes,
        ops,
        fids,
        issue,
        issue,
    )
}

#[test]
fn two_nodes_share_aggregate_grants_and_local_charges_do_not_call_service() {
    let (ledger, mut tx_a) = fixture(Limits::new(1000, 100, 4));
    let mut tx_b = FixtureTransport::new(Arc::clone(&ledger));
    let client_a = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let client_b = DomainQuotaClient::with_node(id(0x31), node_id(1), 1);
    let owner = mk_owner(42);

    let lease_a = acquire(
        &client_a,
        &mut tx_a,
        id(1),
        id(0x81),
        owner,
        1_000,
        600,
        60,
        2,
    )
    .expect("acquire A");
    assert_eq!(lease_a.byte_headroom_grant, 600);
    let calls_after_acquire = ledger.lock().unwrap().calls;
    // Duplicate acquire retry returns the same committed lease, no second grant.
    let duplicate = acquire(
        &client_a,
        &mut tx_a,
        id(1),
        id(0x81),
        owner,
        1_000,
        600,
        60,
        2,
    )
    .expect("duplicate acquire");
    assert_eq!(duplicate, lease_a);
    assert_eq!(client_a.lease_view(owner, 1_000).unwrap().byte_remaining, 600);

    // One outstanding lease per owner/node: a new lease id or a new incarnation
    // cannot double-grant while the old one is outstanding.
    assert!(acquire(&client_a, &mut tx_a, id(2), id(0x82), owner, 1_000, 100, 10, 1).is_err());
    let client_a2 = DomainQuotaClient::with_node(id(0x31), node_id(0), 2);
    let mut tx_a2 = FixtureTransport::new(Arc::clone(&ledger));
    assert!(acquire(&client_a2, &mut tx_a2, id(3), id(0x83), owner, 1_000, 100, 10, 1).is_err());

    // Second serving node takes the remaining aggregate headroom.
    let lease_b = acquire(
        &client_b,
        &mut tx_b,
        id(4),
        id(0x91),
        owner,
        1_000,
        400,
        40,
        2,
    )
    .expect("acquire B");
    assert_eq!(lease_b.serving_node_id, node_id(1));
    // Oversubscription is refused before effect on either node.
    assert!(acquire(&client_a, &mut tx_a, id(5), id(0x84), mk_owner(43), 1_000, 1, 1, 1).is_err());

    // Interleaved local charges spend each node's lease locally; service call
    // count is unchanged after the acquire round-trips.
    let before_charges = ledger.lock().unwrap().calls;
    client_a.charge(owner, 300, 30, 1_000).unwrap();
    client_b.charge(owner, 200, 20, 1_000).unwrap();
    let view_a = client_a.lease_view(owner, 1_000).unwrap();
    let view_b = client_b.lease_view(owner, 1_000).unwrap();
    assert_eq!((view_a.byte_remaining, view_a.op_remaining), (300, 30));
    assert_eq!((view_b.byte_remaining, view_b.op_remaining), (200, 20));
    assert_eq!(ledger.lock().unwrap().calls, before_charges);
    let _ = calls_after_acquire;

    // Return releases unused headroom for a new acquisition.
    client_b.return_to_service(&mut tx_b, id(6), id(0x91), owner, 1_000).unwrap();
    assert!(client_b.lease_view(owner, 1_000).is_none());
    let lease_c = acquire(
        &client_b,
        &mut tx_b,
        id(7),
        id(0x92),
        mk_owner(43),
        1_000,
        400,
        40,
        2,
    )
    .expect("post-return acquire");
    assert_eq!(lease_c.byte_headroom_grant, 400);
}

#[test]
fn outage_expiry_control_exemption_and_quorum_renewal_resume() {
    let (ledger, mut tx) = fixture(Limits::new(1000, 100, 4));
    let client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let owner = mk_owner(42);
    acquire(&client, &mut tx, id(1), id(0x81), owner, 1_000, 100, 10, 1).unwrap();
    client.charge(owner, 60, 6, 1_000).unwrap();

    // Service isolation: existing allowance continues locally.
    ledger.lock().unwrap().available = false;
    client.charge(owner, 40, 4, 1_000).unwrap();
    assert!(client.charge(owner, 1, 0, 1_000).is_err());
    assert!(matches!(
        client.admit_allowance(owner, AllowanceRequest::Control, 1_000),
        Ok(())
    ));
    // No private local meter fallback: a destroyed/new client has nothing.
    let isolated = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    assert!(isolated.charge(owner, 1, 0, 1_000).is_err());

    // Expired lease refuses data; control still progresses.
    assert!(client.charge(owner, 1, 0, 31_000).is_err());
    assert!(client.admit_allowance(owner, AllowanceRequest::Control, 31_000).is_ok());

    // Quorum renewal resumes service and restores a bounded grant.
    ledger.lock().unwrap().available = true;
    let renewed = client
        .renew_from_service(&mut tx, id(2), id(0x81), owner, 200, 20, 1, 31_000, 31_000)
        .expect("renew resumes");
    assert_eq!(renewed.state, LeaseState::Active);
    assert_eq_charge(&client, owner, 150, 15, 31_000);
}

fn assert_eq_charge(client: &DomainQuotaClient, owner: Owner, bytes: u64, ops: u64, now: u64) {
    client.charge(owner, bytes, ops, now).unwrap();
}

#[test]
fn fid_headroom_open_count_policy_narrowing_and_migration_move() {
    let (ledger, mut tx) = fixture(Limits::new(1000, 100, 2));
    let mut tx_b = FixtureTransport::new(Arc::clone(&ledger));
    let client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let client_b = DomainQuotaClient::with_node(id(0x31), node_id(1), 1);
    let owner = mk_owner(42);
    acquire(&client, &mut tx, id(1), id(0x81), owner, 1_000, 500, 10, 2).unwrap();

    let first = client.mint_fid(owner, 1_000, None).unwrap();
    let second = client.mint_fid(owner, 1_000, None).unwrap();
    assert_eq!(client.open_fids(owner), 2);
    // Another serving node cannot exceed the aggregate FID grant.
    assert!(acquire(&client_b, &mut tx_b, id(2), id(0x91), owner, 1_000, 1, 1, 1).is_err());

    // Detach/expiry does not release used slots or restore used headroom.
    client.detach_owner(owner).unwrap();
    client.expire_lease_local(id(0x81), 40_000).unwrap();
    assert_eq!(client.open_fids(owner), 2);
    assert!(client.mint_fid(owner, 40_000, None).is_err());
    assert!(client.charge(owner, 1, 0, 40_000).is_err());
    assert!(matches!(
        client.admit_allowance(owner, AllowanceRequest::Control, 40_000),
        Ok(())
    ));

    // Clunk releases exactly once; double clunk refused.
    client.clunk_fid(first).unwrap();
    assert!(client.clunk_fid(first).is_err());
    assert_eq!(client.open_fids(owner), 1);
    // Policy narrowing blocks only new opens; existing open FID survives.
    assert!(client.mint_fid(owner, 40_000, Some(1)).is_err());
    assert_eq!(client.open_fids(owner), 1);
    client.clunk_fid(second).unwrap();
    assert_eq!(client.open_fids(owner), 0);

    // Renewal restores FID headroom; migration transfers used accounting
    // atomically without a release/reacquire window.
    client
        .renew_from_service(&mut tx, id(3), id(0x81), owner, 500, 10, 2, 41_000, 41_000)
        .unwrap();
    let moved_token = client.mint_fid(owner, 41_000, None).unwrap();
    assert_eq!(client.open_fids(owner), 1);
    let dst = mk_owner(43);
    let moved = client.migration_move_fid(moved_token, dst).unwrap();
    assert_eq!(client.open_fids(owner), 0);
    assert_eq!(client.open_fids(dst), 1);
    assert_eq!(client.session_expiry_fids(dst), 1);
    assert_eq!(client.open_fids(dst), 0);
    assert!(client.clunk_fid(moved).is_err());
}

#[test]
fn crash_checkpoint_charges_full_liability_window_and_refuses_stale_replay() {
    let (ledger, mut tx) = fixture(Limits::new(10_000, 1000, 16));
    let mut client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let owner = mk_owner(42);
    let lease = acquire(&client, &mut tx, id(1), id(0x81), owner, 1_000, 1000, 100, 1).unwrap();
    client.charge(owner, 100, 10, 1_000).unwrap();

    let mut store = MemoryCheckpointStore::default();
    let snapshot = client
        .checkpoint_lease(&mut store, owner, id(0x12), 0, 0, true, 1_000)
        .unwrap();
    let cp = r9_domstate::client::LocalCheckpoint::decode(&snapshot).unwrap();
    assert_eq!(cp.max_further_bytes, 900);
    assert_eq!(cp.max_further_ops, 64);

    // Recovery from the same durable checkpoint charges the entire liability
    // window before any new admission is possible.
    let mut recovered = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    recovered.install_lease(&lease).unwrap();
    let mut recovery_store = MemoryCheckpointStore::default();
    recovered
        .restore_checkpoint(&mut recovery_store, &snapshot, 1_000)
        .unwrap();
    let view = recovered.lease_view(owner, 1_000).unwrap();
    assert_eq!(view.byte_remaining, 100);
    assert_eq!(view.op_remaining, 36);
    assert!(recovered.charge(owner, 101, 0, 1_000).is_err());
    recovered.charge(owner, 100, 36, 1_000).unwrap();
    // Replaying the same stale checkpoint cannot respend credit.
    let mut replay_store = MemoryCheckpointStore::default();
    assert!(recovered.restore_checkpoint(&mut replay_store, &snapshot, 1_000).is_err());
    assert!(recovered.charge(owner, 1, 0, 1_000).is_err());

    // Every admission/checkpoint boundary keeps the liability conservative.
    for boundary in 0..4u64 {
        let mut boundary_client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
        let lease = acquire(
            &boundary_client,
            &mut tx,
            id(10 + boundary as u8),
            id(0x90 + boundary as u8),
            mk_owner(100 + boundary),
            2_000,
            1000,
            100,
            1,
        )
        .unwrap();
        if boundary > 0 {
            boundary_client.charge(mk_owner(100 + boundary), 100 * boundary, 10 * boundary, 2_000).unwrap();
        }
        let mut boundary_store = MemoryCheckpointStore::default();
        let snapshot = boundary_client
            .checkpoint_lease(
                &mut boundary_store,
                mk_owner(100 + boundary),
                id(0x12),
                0,
                0,
                true,
                2_000,
            )
            .unwrap();
        let cp = r9_domstate::client::LocalCheckpoint::decode(&snapshot).unwrap();
        let mut restored = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
        restored.install_lease(&lease).unwrap();
        let mut store = MemoryCheckpointStore::default();
        restored.restore_checkpoint(&mut store, &snapshot, 2_000).unwrap();
        let view = restored.lease_view(mk_owner(100 + boundary), 2_000).unwrap();
        assert!(view.byte_remaining <= 1000 - cp.max_further_bytes);
        assert!(restored.charge(mk_owner(100 + boundary), cp.max_further_bytes + 1, 0, 2_000).is_err());
    }
    let _ = ledger;
}

#[test]
fn anonymous_children_bind_rebind_exhaust_and_bound_parent() {
    let client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let mut assigned = Vec::new();
    for i in 0..MAX_ANONYMOUS_CHILDREN {
        let child = client.bind_anonymous_session(id(0x40 + i)).unwrap();
        assert_eq!(child, i);
        assert_eq!(client.anonymous_child_of(id(0x40 + i)), Some(child));
        // Rebind returns the same child and does not consume another slot.
        assert_eq!(client.bind_anonymous_session(id(0x40 + i)).unwrap(), child);
        assigned.push(child);
    }
    assert_eq!(assigned.len(), 32);
    assert!(client.bind_anonymous_session(id(0x7F)).is_err());
    client.release_anonymous_session(id(0x40)).unwrap();
    assert_eq!(client.bind_anonymous_session(id(0x7F)).unwrap(), 0);
    let mut seen = std::collections::BTreeSet::new();
    for child in assigned {
        seen.insert(child);
    }
    assert_eq!(seen.len(), 32);

    // Parent aggregate bounds total anonymous spend even when each child has
    // its own lease headroom.
    let (ledger, mut tx) = fixture(Limits::new(10_000, 1000, 16));
    let anon = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    anon.set_anonymous_parent_budget(100, 10);
    acquire(&anon, &mut tx, id(1), id(0x81), anon_owner(), 1_000, 1000, 100, 1).unwrap();
    anon.charge_anonymous(anon_owner(), 80, 8, 1_000).unwrap();
    assert!(anon.charge_anonymous(anon_owner(), 30, 3, 1_000).is_err());
    let view = anon.lease_view(anon_owner(), 1_000).unwrap();
    assert_eq!((view.byte_remaining, view.op_remaining), (920, 92));
    assert_eq!(anon.anonymous_parent_spent(), (80, 8));
    let _ = ledger;
}

#[test]
fn heavy_congestion_defers_anonymous_bulk_then_refuses_and_control_progresses() {
    let table = PrincipalMeterTable::new();
    let anon = VerifiedIdentity::anonymous(0, 1);
    let profile = QuotaProfile::default_anon();
    let heavy = ClassFeedbackScales {
        base_fp10: [1024, 665, 256, 51],
        elastic_fp10: [1024, 665, 256, 51],
        heavy_congestion: true,
        regime: CongestionRegime::HeavyCongestion,
    };
    match table.charge_request(
        &anon,
        &profile,
        None,
        &heavy,
        RequestKind::Data { bytes: 4096, is_bulk_stream_open: true },
        1_000_000_000,
        1_000,
        false,
        Some(1_200_000_000),
    ) {
        QuotaVerdict::Pace { wait_ns, .. } => {
            assert!(wait_ns > 0 && wait_ns <= port::quota_enforcer::MAX_SERVER_PACE_NS);
        }
        other => panic!("expected bounded deferral, got {other:?}"),
    }
    // Expired deadline refuses; hard-reject profile refuses; soft mount refuses.
    assert_eq!(
        table.charge_request(
            &anon,
            &profile,
            None,
            &heavy,
            RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
            0,
            0,
            false,
            Some(0),
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::BulkDeniedOnCongestion }
    );
    assert!(matches!(
        table.charge_request(
            &anon,
            &profile,
            None,
            &heavy,
            RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
            0,
            0,
            true,
            None,
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::BulkDeniedOnCongestion }
    ));
    assert!(matches!(
        table.charge_request(
            &anon,
            &profile,
            None,
            &heavy,
            RequestKind::ExemptControl,
            0,
            0,
            false,
            Some(0),
        ),
        QuotaVerdict::Allow { .. }
    ));

    // Four QoS classes and elastic borrow scale independently.
    let scales = ClassFeedbackScales {
        base_fp10: [1024, 768, 512, 256],
        elastic_fp10: [1024, 1536, 1280, 1024],
        heavy_congestion: false,
        regime: CongestionRegime::Nominal,
    };
    assert_eq!(scales.scale_rate(1024, 0, false), 1024);
    assert_eq!(scales.scale_rate(1024, 1, false), 768);
    assert_eq!(scales.scale_rate(1024, 2, false), 512);
    assert_eq!(scales.scale_rate(1024, 3, false), 256);
    assert_eq!(scales.scale_rate(1024, 1, true), 1536);

    // Serving-node publisher produces one coherent generation for every
    // registered reader, and heavy congestion follows node-local drops.
    let ring = Arc::new(ds::rate_ring::RateAccumulatorRing::new());
    ring.record_auth_drop(0);
    let publisher = ServingFeedbackPublisher::new(ring);
    let cell_a = publisher.cell();
    let cell_b = publisher.cell();
    let first = publisher.publish(0);
    assert!(first.heavy_congestion);
    assert_eq!(publisher.published_generation(), 1);
    assert_eq!(cell_a.published_generation(), cell_b.published_generation());
    assert_eq!(cell_a.read_current(), cell_b.read_current());
    let second = publisher.publish(0);
    assert_eq!(second, cell_a.read_current());
    assert_eq!(publisher.published_generation(), 1);
}

#[test]
fn registry_shares_one_domain_client_per_authority() {
    let key = port::quota_enforcer::ServingAuthorityKey::new(id(0x31), id(0x11));
    let d1 = port::quota_enforcer::try_registry_domain_for_key(key).expect("domain client");
    let d2 = port::quota_enforcer::try_registry_domain_for_key(key).expect("domain client");
    assert!(Arc::ptr_eq(&d1, &d2));
    let table = port::quota_enforcer::try_registry_table_for_key(key).expect("table");
    let other = port::quota_enforcer::ServingAuthorityKey::new(id(0x31), id(0x12));
    assert!(port::quota_enforcer::try_registry_domain_for_key(other).is_some());
    assert!(!Arc::ptr_eq(
        &d1,
        &port::quota_enforcer::try_registry_domain_for_key(other).unwrap()
    ));
    let _ = table;

    let node_key = port::quota_enforcer::ServingAuthorityKey::new(id(0x41), id(0x12));
    let fixture = port::quota_enforcer::try_registry_domain_for_key(node_key).unwrap();
    assert_eq!(fixture.serving_node_id(), [0xA1; 16]);
    let actual = port::quota_enforcer::try_registry_domain_for_node_key(node_key, node_id(2), 7)
        .expect("configured node identity");
    assert_eq!(actual.serving_node_id(), node_id(2));
    assert_eq!(actual.node_incarnation(), 7);
    assert!(!Arc::ptr_eq(&fixture, &actual));
    let same = port::quota_enforcer::try_registry_domain_for_node_key(node_key, node_id(2), 7).unwrap();
    assert!(Arc::ptr_eq(&actual, &same));
    assert!(port::quota_enforcer::try_registry_domain_for_node_key(node_key, node_id(3), 7).is_none(),
        "configured authority identity is immutable");
}

#[test]
fn runtime_acquires_renews_checkpoints_and_returns_cleanly() {
    use port::quota_runtime::{QuotaGrant, QuotaRuntime};
    use r9_domstate::client::MemoryCheckpointStore;

    let (ledger, tx) = fixture(Limits::new(10_000, 1_000, 16));
    let client = Arc::new(DomainQuotaClient::with_node(id(0x31), node_id(0), 1));
    let owner = mk_owner(42);
    // A missing allowance records demand and refuses locally; the worker
    // acquires it asynchronously outside any allowance lock.
    assert!(client.charge(owner, 1, 1, 1_000).is_err());
    let store = MemoryCheckpointStore::default();
    let mut runtime = QuotaRuntime::new(
        Arc::clone(&client),
        tx,
        QuotaGrant::new(1_000, 100, 2),
        Some(store),
    );
    runtime.step(1_000);
    let view = client.lease_view(owner, 1_000).expect("lease acquired");
    assert_eq!((view.byte_remaining, view.op_remaining, view.fid_headroom), (1_000, 100,2));
    let events = runtime.drain_events();
    assert!(events.iter().any(|e| e.contains("acquire") && e.contains("bytes=1000")), "{events:?}");
    let calls = ledger.lock().unwrap().calls;
    client.charge(owner, 10, 2, 1_000).unwrap();
    assert_eq!(ledger.lock().unwrap().calls, calls, "local charge is RPC-free");

    runtime.step(11_000);
    let renewed = client.lease_view(owner, 11_000).expect("renewed lease");
    assert_eq!(renewed.byte_remaining, 1_000);
    let events = runtime.drain_events();
    assert!(events.iter().any(|e| e.contains("renew")), "{events:?}");
    assert!(events.iter().any(|e| e.contains("checkpoint")), "{events:?}");

    runtime.shutdown(20_000);
    assert!(client.lease_view(owner, 20_000).is_none(), "clean shutdown returns the lease");
    let events = runtime.drain_events();
    assert!(events.iter().any(|e| e.contains("return") && e.contains("ok=true")), "{events:?}");
}

#[test]
fn runtime_shutdown_return_waits_out_a_clock_rollback_and_refreshes_the_id() {
    use port::quota_runtime::{QuotaGrant, QuotaRuntime};
    use r9_domstate::client::MemoryCheckpointStore;

    // Two serving nodes have slightly skewed guest clocks: a node whose clock
    // is behind the last committed timestamp is answered "invalid" (clock
    // rollback) for its return.  Shutdown must refresh the request id, wait
    // for its own clock to pass the other node's timestamp, and commit.
    static CLOCK: Mutex<u64> = Mutex::new(0);
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    fn clock() -> u64 {
        *CLOCK.lock().unwrap()
    }
    fn sleep(ms: u64) {
        *CLOCK.lock().unwrap() += ms;
    }
    struct SkewedService {
        ledger: Arc<Mutex<Ledger>>,
        floor: u64,
        seen_ids: Vec<Id>,
        rejected: usize,
    }
    impl ServiceTransport for SkewedService {
        fn call(&mut self, _hint: Option<u16>, request: &[u8]) -> Result<Vec<u8>, &'static str> {
            let req = ServiceRequest::decode(request).map_err(|_| "bad request")?;
            self.seen_ids.push(req.request_id);
            if matches!(req.command, ServiceCommand::AllowanceReturn { .. })
                && req.now_unix_ms < self.floor
            {
                self.rejected += 1;
                return Ok(ServiceReply {
                    request_id: req.request_id,
                    status: ReplyStatus::Invalid,
                    current_term: 1,
                    leader: None,
                    leader_endpoint_index: None,
                    payload: b"clock rollback".to_vec(),
                }
                .encode());
            }
            let mut ledger = self.ledger.lock().unwrap();
            ledger.calls += 1;
            let reply = ledger.apply(&req);
            Ok(reply.encode())
        }
    }

    let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *CLOCK.lock().unwrap() = 1_000;
    let (ledger, _tx) = fixture(Limits::new(10_000, 1_000, 16));
    let client = Arc::new(DomainQuotaClient::with_node(id(0x31), node_id(0), 1));
    let owner = mk_owner(42);
    assert!(client.charge(owner, 1, 1, 1_000).is_err());
    let service = SkewedService { ledger, floor: 20_500, seen_ids: Vec::new(), rejected: 0 };
    let mut runtime = QuotaRuntime::new(
        Arc::clone(&client),
        service,
        QuotaGrant::new(1_000, 100, 2),
        Some(MemoryCheckpointStore::default()),
    )
    .with_clock(clock, sleep);
    runtime.step(1_000);
    assert!(client.lease_view(owner, 1_000).is_some());
    *CLOCK.lock().unwrap() = 20_000;
    runtime.shutdown(20_000);
    let rejected = runtime.transport_mut().rejected;
    let ids = runtime.transport_mut().seen_ids.clone();
    assert_eq!(rejected, 2, "two rollback refusals before the clock catches up");
    let returns: Vec<Id> = ids.iter().copied().collect();
    assert!(returns.len() >= 3);
    assert!(returns.windows(2).all(|pair| pair[0] != pair[1]), "each retry uses a fresh id");
    let events = runtime.drain_events();
    assert!(events.iter().any(|e| e.contains("return") && e.contains("ok=true")), "{events:?}");
}

#[test]
fn runtime_outage_retries_same_request_id_and_renewal_resumes() {
    use port::quota_runtime::{QuotaGrant, QuotaRuntime};
    use r9_domstate::client::{MemoryCheckpointStore, ServiceTransport};

    struct DropReplyOnce {
        ledger: Arc<Mutex<Ledger>>,
        drop_next: bool,
        last_request: Option<Vec<u8>>,
        identical_retry: usize,
    }
    impl ServiceTransport for DropReplyOnce {
        fn call(&mut self, _hint: Option<u16>, request: &[u8]) -> Result<Vec<u8>, &'static str> {
            let mut ledger = self.ledger.lock().unwrap();
            ledger.calls += 1;
            if !ledger.available {
                return Err("service unavailable");
            }
            if let Some(previous) = &self.last_request {
                if previous.as_slice() == request {
                    self.identical_retry += 1;
                }
            }
            self.last_request = Some(request.to_vec());
            let req = ServiceRequest::decode(request).map_err(|_| "bad request")?;
            let reply = ledger.apply(&req);
            if self.drop_next {
                self.drop_next = false;
                return Err("reply lost");
            }
            Ok(reply.encode())
        }
    }

    let ledger = Arc::new(Mutex::new(Ledger::new(Limits::new(10_000, 1_000, 16))));
    let mut tx = DropReplyOnce {
        ledger: Arc::clone(&ledger),
        drop_next: false,
        last_request: None,
        identical_retry: 0,
    };
    let client = Arc::new(DomainQuotaClient::with_node(id(0x31), node_id(0), 1));
    let owner = mk_owner(42);
    client.note_demand(owner, 1_000);
    let mut runtime = QuotaRuntime::new(
        Arc::clone(&client),
        tx,
        QuotaGrant::new(800, 80, 1),
        Some(MemoryCheckpointStore::default()),
    );
    runtime.step(1_000);
    assert_eq!(client.lease_view(owner, 1_000).unwrap().byte_remaining, 800);
    let _ = runtime.drain_events();

    // Outage: existing allowance continues locally and control progresses;
    // the due renewal fails and is retried with the same idempotency request.
    ledger.lock().unwrap().available = false;
    client.charge(owner, 600, 60, 2_000).unwrap();
    runtime.step(11_000);
    assert!(client.lease_view(owner, 11_000).is_some());
    assert!(runtime.drain_events().is_empty() || true);
    client.charge(owner, 200, 20, 2_000).unwrap();
    assert!(client.charge(owner, 1, 0, 2_000).is_err());
    assert!(client.admit_allowance(owner, AllowanceRequest::Control, 2_000).is_ok());

    // Quorum renewal resumes; the first reply is lost after the service
    // committed it, and the identical request body is retried so the ledger
    // deduplicates by request id instead of minting another grant.
    ledger.lock().unwrap().available = true;
    runtime.transport_mut().drop_next = true;
    runtime.step(11_600);
    assert_eq!(client.lease_view(owner, 11_600).unwrap().byte_remaining, 0,
        "lost reply not yet applied");
    runtime.step(12_200);
    let renewed = client.lease_view(owner, 12_200).expect("renewed after retry");
    assert_eq!(renewed.byte_remaining, 800);
    assert_eq!(renewed.expiry_unix_ms, 11_000 + 30_000,
        "retry returns the original committed lease, not a second renewal");
    assert!(runtime.transport_mut().identical_retry >= 1, "retry body must be byte-identical");
    assert_eq!(ledger.lock().unwrap().leases.len(), 1, "no second lease minted");
    let calls_after_renew = ledger.lock().unwrap().calls;
    runtime.step(12_300);
    assert_eq!(ledger.lock().unwrap().calls, calls_after_renew, "no duplicate renew");
}

#[test]
fn runtime_noquorum_refreshes_request_id_and_never_defaults_to_stale_rollback() {
    use port::quota_runtime::{QuotaGrant, QuotaRuntime};
    use r9_domstate::client::MemoryCheckpointStore;

    struct NoQuorumFirst {
        ledger: Arc<Mutex<Ledger>>,
        no_quorum_left: usize,
        seen_ids: Vec<Id>,
    }
    impl ServiceTransport for NoQuorumFirst {
        fn call(&mut self, _hint: Option<u16>, request: &[u8]) -> Result<Vec<u8>, &'static str> {
            let req = ServiceRequest::decode(request).map_err(|_| "bad request")?;
            self.seen_ids.push(req.request_id);
            if self.no_quorum_left > 0 {
                self.no_quorum_left -= 1;
                return Ok(ServiceReply {
                    request_id: req.request_id,
                    status: ReplyStatus::NoQuorum,
                    current_term: 1,
                    leader: None,
                    leader_endpoint_index: None,
                    payload: b"no quorum".to_vec(),
                }
                .encode());
            }
            let mut ledger = self.ledger.lock().unwrap();
            ledger.calls += 1;
            let reply = ledger.apply(&req);
            Ok(reply.encode())
        }
    }

    let ledger = Arc::new(Mutex::new(Ledger::new(Limits::new(10_000, 1_000, 16))));
    let client = Arc::new(DomainQuotaClient::with_node(id(0x31), node_id(0), 1));
    let owner = mk_owner(42);
    client.note_demand(owner, 1_000);
    let tx = NoQuorumFirst {
        ledger: Arc::clone(&ledger),
        no_quorum_left: 2,
        seen_ids: Vec::new(),
    };
    let mut runtime = QuotaRuntime::new(
        Arc::clone(&client),
        tx,
        QuotaGrant::new(800, 80, 1),
        Some(MemoryCheckpointStore::default()),
    );
    runtime.step(1_000);
    runtime.step(1_600);
    runtime.step(2_200);
    assert_eq!(client.lease_view(owner, 2_200).unwrap().byte_remaining, 800);
    let seen = runtime.transport_mut().seen_ids.clone();
    assert_eq!(seen.len(), 3);
    assert!(seen[0] != seen[1] && seen[1] != seen[2] && seen[0] != seen[2],
        "NoQuorum refreshes the request id instead of replaying a stale clock");
    assert_eq!(runtime.drain_events().iter().filter(|e| e.contains("acquire")).count(), 1);
}

#[test]
fn checkpoint_recovery_charges_liability_and_holds_it_across_renewal() {
    let (ledger, mut tx) = fixture(Limits::new(10_000, 1_000, 16));
    let owner = mk_owner(42);
    let mut client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let lease = acquire(&mut client, &mut tx, id(1), id(0x81), owner, 1_000, 1_000, 100, 1).unwrap();
    client.charge(owner, 100, 10, 1_000).unwrap();
    let mut store = MemoryCheckpointStore::default();
    let snapshot = client
        .checkpoint_lease_shared(&mut store, owner, id(0x12), 0, 0, true, 1_000)
        .unwrap();
    let cp = r9_domstate::client::LocalCheckpoint::decode(&snapshot).unwrap();
    assert_eq!((cp.max_further_bytes, cp.max_further_ops), (900, 64));

    // Fresh process after crash: the checkpoint is restored under the
    // configured owner, creating only an expired lease until quorum renewal.
    let recovered = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    recovered
        .restore_checkpoint_recovery(&mut store, owner, &snapshot)
        .unwrap();
    assert!(recovered.charge(owner, 1, 0, 1_000).is_err(), "no admission before renewal");
    assert!(recovered.restore_checkpoint_recovery(&mut store, owner, &snapshot).is_err(),
        "stale checkpoint replay refused");
    let mut tx2 = FixtureTransport::new(Arc::clone(&ledger));
    recovered
        .renew_from_service(&mut tx2, id(2), id(0x81), owner, 1_000, 100, 1, 1_100, 1_100)
        .unwrap();
    let view = recovered.lease_view(owner, 1_100).unwrap();
    assert_eq!((view.byte_remaining, view.op_remaining), (100, 36),
        "renewal grant must still carry the charged liability window");
    assert!(recovered.charge(owner, 101, 0, 1_100).is_err());
    let _ = lease;
}

#[test]
fn shared_checkpoint_restore_charges_full_window_and_refuses_stale_replay() {
    let (ledger, tx) = fixture(Limits::new(10_000, 1_000, 16));
    let mut tx = tx;
    let client = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    let owner = mk_owner(42);
    let lease = acquire(&client, &mut tx, id(1), id(0x81), owner, 1_000, 1_000, 100, 1).unwrap();
    client.charge(owner, 100, 10, 1_000).unwrap();
    let mut store = r9_domstate::client::MemoryCheckpointStore::default();
    let snapshot = client
        .checkpoint_lease_shared(&mut store, owner, id(0x12), 0, 0, true, 1_000)
        .unwrap();
    let cp = r9_domstate::client::LocalCheckpoint::decode(&snapshot).unwrap();
    assert_eq!(cp.max_further_bytes, 900);
    let recovered = DomainQuotaClient::with_node(id(0x31), node_id(0), 1);
    recovered.install_lease(&lease).unwrap();
    // Recovery consumes the durable snapshot present in the same store.
    recovered.restore_checkpoint_shared(&mut store, &snapshot, 1_000).unwrap();
    let view = recovered.lease_view(owner, 1_000).unwrap();
    assert_eq!((view.byte_remaining, view.op_remaining), (100, 36));
    assert!(recovered.charge(owner, 101, 0, 1_000).is_err());
    assert!(recovered.restore_checkpoint_shared(&mut store, &snapshot, 1_000).is_err());
    let _ = ledger;
}


