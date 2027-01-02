use domstate::state::{DomstateState, QuotaLimits};
use r9_domstate::record::{
    Id, LeaseRecord, LeaseState, MigrationRecord, MigrationState, OperationCompletion,
    OperationIntent, OperationRecord, Owner, ReplyStatus, ServiceCommand, ServiceReply,
    ServiceRequest, SessionRecord, ZERO_HASH, ZERO_ID,
};

fn id(n: u8) -> Id {
    [n; 16]
}
fn owner(kind: u8, uid: u64) -> Owner {
    Owner { kind, provider_slot: 0, uid }
}
fn call(state: &mut DomstateState, request_id: Id, now: u64, command: ServiceCommand) -> ServiceReply {
    state.commit_term = 1;
    state.commit_index = state.commit_index.saturating_add(1);
    state.execute_request(&ServiceRequest { request_id, now_unix_ms: now, command })
}
#[allow(clippy::too_many_arguments)]
fn acquire(lease: u8, owner: Owner, node: u8, incarnation: u64, issue: u64, bytes: u64, ops: u64, fids: u64) -> ServiceCommand {
    ServiceCommand::AllowanceAcquire {
        lease_id: id(lease),
        owner,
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
fn session(session_id: u8, export_id: u8, version: u64, detached_at: u64) -> SessionRecord {
    SessionRecord::new_parts(
        id(export_id),
        id(session_id),
        version,
        id(0x31),
        id(0x32),
        owner(1, 42),
        [0x41; 32],
        [0x42; 32],
        id(0x10),
        1,
        [0x43; 32],
        1,
        detached_at,
        7,
        0,
        1,
        b"fid".to_vec(),
        b"stream".to_vec(),
        vec![id(0x21)],
        16,
    )
    .unwrap()
}
fn intent(session_id: u8, export_id: u8, op: u8, version: u64) -> OperationRecord {
    let rec = OperationIntent {
        export_id: id(export_id),
        logical_session_id: id(session_id),
        operation_id: id(op),
        session_version: version,
        request_fingerprint: [0x51; 32],
        opcode: 118,
        dev: 1,
        devno: 2,
        qid_path: 3,
        quota_reservation_id: id(0x55),
        expected_preconditions_digest: [0x56; 32],
        backend_token: id(0x57),
        canonical_operation: b"op".to_vec(),
        digest: ZERO_HASH,
    };
    OperationRecord::decode(&OperationRecord::Intent(rec.clone()).encode()).unwrap()
}
fn completion(session_id: u8, export_id: u8, op: u8, version: u64) -> OperationRecord {
    let rec = OperationCompletion {
        export_id: id(export_id),
        logical_session_id: id(session_id),
        operation_id: id(op),
        session_version: version,
        request_fingerprint: [0x51; 32],
        actual_bytes: 1,
        actual_ops: 1,
        actual_fid_delta: 0,
        quota_reservation_id: id(0x55),
        reply_chunks: vec![b"ok".to_vec()],
        digest: ZERO_HASH,
    };
    OperationRecord::decode(&OperationRecord::Completion(rec).encode()).unwrap()
}
#[allow(clippy::too_many_arguments)]
fn migration_with(
    migration_id: u8,
    prepare_request_id: u8,
    session_id: u8,
    version: u64,
    hwm: u64,
    issued: u64,
    src_node_id: u8,
    dst_node_id: u8,
) -> MigrationRecord {
    let rec = MigrationRecord {
        migration_id: id(migration_id),
        prepare_request_id: id(prepare_request_id),
        commit_request_id: ZERO_ID,
        abort_request_id: ZERO_ID,
        domain: id(0x31),
        cluster_id: id(0x33),
        src_node_id: id(src_node_id),
        src_node_incarnation: 1,
        dst_node_id: id(dst_node_id),
        dst_node_incarnation: 2,
        export_id: id(0x11),
        logical_session_id: id(session_id),
        expected_session_version: version,
        batch_nonce: 9,
        caller_context_digest: [0x71; 32],
        live_swap_request_fingerprint: [0x72; 32],
        fid_stream_state_digest: [0x73; 32],
        required_bytes: 10,
        required_ops: 1,
        required_fids: 1,
        required_streams: 0,
        operation_journal_high_water_mark: hwm,
        issued_unix_ms: issued,
        expires_unix_ms: issued + 30_000,
        state: MigrationState::Prepared,
        digest: ZERO_HASH,
    };
    MigrationRecord::decode(&rec.encode()).unwrap()
}


fn fresh() -> DomstateState {
    DomstateState::with_limits(id(0x31), id(0x33), [0x99; 32], QuotaLimits { bytes: 1_000, ops: 10, fids: 4 })
}

#[test]
fn allowance_owner_incarnation_retries_and_aggregate_bounds() {
    let mut st = fresh();
    let req = ServiceRequest { request_id: id(1), now_unix_ms: 1000, command: acquire(0x81, owner(1, 42), 0x10, 1, 1000, 600, 6, 2) };
    let first = st.execute_request(&req);
    assert_eq_ok(&first);
    let lease = LeaseRecord::decode(&first.payload).unwrap();
    assert_eq!(lease.state, LeaseState::Active);
    // Duplicate request ID returns the exact stored result without another grant.
    let dup = st.execute_request(&req);
    assert_eq!(dup, first);
    assert_eq!(st.leases.len(), 1);
    // Different body with same ID conflicts with no effect.
    let conflict = ServiceRequest { request_id: id(1), now_unix_ms: 1001, command: acquire(0x82, owner(1, 42), 0x10, 1, 1001, 10, 1, 1) };
    assert_eq!(st.execute_request(&conflict).status, ReplyStatus::Conflict);
    // One outstanding lease per owner/node; a new incarnation cannot double-grant.
    let second = call(&mut st, id(2), 1001, acquire(0x82, owner(1, 42), 0x10, 2, 1001, 10, 1, 1));
    assert_eq!(second.status, ReplyStatus::Conflict);
    // Aggregate oversubscription is refused before effect.
    let over = call(&mut st, id(3), 1001, acquire(0x83, owner(1, 43), 0x10, 1, 1001, 500, 1, 1));
    assert_eq!(over.status, ReplyStatus::BoundExceeded);
    // Renew retry extends the existing lease and never mints another.
    let renew_cmd = ServiceCommand::AllowanceRenew {
        lease_id: id(0x81),
        serving_node_id: id(0x10),
        node_incarnation: 1,
        policy_seq: 1,
        meter_generation: 1,
        byte_headroom_grant: 500,
        op_headroom_grant: 5,
        fid_headroom_grant: 2,
        issue_unix_ms: 2000,
        expiry_unix_ms: 32_000,
        remaining_monotonic_budget_ns: 30_000_000_000,
    };
    let renew_req = ServiceRequest { request_id: id(4), now_unix_ms: 2000, command: renew_cmd };
    let r1 = st.execute_request(&renew_req);
    assert_eq!(r1.status, ReplyStatus::Ok);
    let count = st.leases.len();
    let r2 = st.execute_request(&renew_req);
    assert_eq!(r2, r1);
    assert_eq!(st.leases.len(), count);
    // Return is terminal and retry-idempotent.
    let ret = call(&mut st, id(5), 2000, ServiceCommand::AllowanceReturn { lease_id: id(0x81), serving_node_id: id(0x10), node_incarnation: 1 });
    assert_eq!(ret.status, ReplyStatus::Ok);
    let returned = LeaseRecord::decode(&ret.payload).unwrap();
    assert_eq!(returned.state, LeaseState::Expired);
    assert_eq!(call(&mut st, id(4), 2000, ServiceCommand::AllowanceReturn { lease_id: id(0x81), serving_node_id: id(0x10), node_incarnation: 1 }).status, ReplyStatus::Conflict);
}

fn assert_eq_ok(reply: &ServiceReply) {
    assert_eq!(reply.status, ReplyStatus::Ok, "payload: {}", String::from_utf8_lossy(&reply.payload));
}

#[test]
fn expiry_spent_unreported_and_fid_headroom() {
    let mut st = fresh();
    let req = ServiceRequest { request_id: id(1), now_unix_ms: 1000, command: acquire(0x81, owner(1, 42), 0x10, 1, 1000, 100, 10, 3) };
    assert_eq!(st.execute_request(&req).status, ReplyStatus::Ok);
    // Some FIDs are already open; used slots must survive expiry.
    st.open_fids.insert(owner(1, 42), 2);
    let meter = call(&mut st, id(2), 2000, ServiceCommand::MeterSnapshot {
        serving_node_id: id(0x10), node_incarnation: 1, policy_seq: 1, meter_generation: 1,
        gcra_cursor_rel_ns: 5, gcra_debt_rel_ns: 7, spent_bytes: 40, spent_ops: 4, spent_fids: 0,
    });
    assert_eq!(meter.status, ReplyStatus::Ok);
    let lease = *st.leases.values().next().unwrap();
    assert_eq!(lease.byte_headroom_grant, 60);
    assert_eq!(lease.op_headroom_grant, 6);
    // Expire without reporting the rest: remaining bytes/ops become spent; unused FID headroom expires.
    let meter2 = call(&mut st, id(3), 40_000, ServiceCommand::MeterSnapshot {
        serving_node_id: id(0x10), node_incarnation: 1, policy_seq: 1, meter_generation: 1,
        gcra_cursor_rel_ns: 0, gcra_debt_rel_ns: 0, spent_bytes: 0, spent_ops: 0, spent_fids: 0,
    });
    assert_eq!(meter2.status, ReplyStatus::Ok);
    let lease = *st.leases.values().next().unwrap();
    assert_eq!(lease.state, LeaseState::Expired);
    assert_eq!(lease.byte_headroom_grant, 0);
    assert_eq!(lease.fid_headroom_grant, 0);
    assert_eq!(st.open_fids.get(&owner(1, 42)), Some(&2));
}

#[test]
fn anonymous_children_are_bounded_coordinated() {
    let mut st = fresh();
    let mut allocated = Vec::new();
    for i in 0..32u8 {
        let child = st.allocate_anonymous_child().expect("child in 0..31");
        assert_eq!(child, i);
        allocated.push(child);
    }
    assert!(st.allocate_anonymous_child().is_err());
    st.release_anonymous_child(7).unwrap();
    assert_eq!(st.allocate_anonymous_child().unwrap(), 7);
    assert!(allocated.len() == 32);
    assert_eq!(st.allocate_anonymous_child(), Err("anonymous child capacity full"));
}

#[test]
fn detached_capacity_expiry_adoption_and_fencing() {
    let mut st = fresh();
    for i in 0..32u8 {
        let mut s = session(0x60 + i, 0x11, 1, 1000);
        s.logical_session_id = id(0x60 + i);
        assert_eq!(call(&mut st, id(0x80 + i), 1000, ServiceCommand::DetachedPut { session: s }).status, ReplyStatus::Ok);
    }
    let extra = session(0x99, 0x11, 1, 1000);
    assert_eq!(call(&mut st, id(0xaa), 1000, ServiceCommand::DetachedPut { session: extra }).status, ReplyStatus::BoundExceeded);

    // Clock rollback refuses a write request.
    let rollback = call(&mut st, id(0xab), 900, ServiceCommand::DetachedExpire { session_id: id(0x60) });
    assert_eq!(rollback.status, ReplyStatus::Invalid);

    // Low journal high-water blocks adoption; unresolved intent blocks too.
    let adopt = ServiceCommand::DetachedAdopt {
        session_id: id(0x60), expected_session_version: 1, dst_node_id: id(0x20), dst_node_incarnation: 2,
        fencing_generation: 2, required_journal_high_water_mark: 1, selector_digest: [0x77; 32],
    };
    assert_eq!(call(&mut st, id(0xa0), 2000, adopt.clone()).status, ReplyStatus::Conflict);
    let intent_record = intent(0x60, 0x11, 0x01, 1);
    let backup = call(&mut st, id(0xa1), 2000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x60), session_version: 1, start_high_water_mark: 0,
        records: vec![intent_record.clone()],
    });
    assert_eq!(backup.status, ReplyStatus::Ok);
    // High-water advanced for record 1, but unresolved intent still blocks adoption.
    assert_eq!(call(&mut st, id(0xa2), 2000, adopt.clone()).status, ReplyStatus::Conflict);
    let comp = completion(0x60, 0x11, 0x01, 1);
    let backup2 = call(&mut st, id(0xa3), 2000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x60), session_version: 1, start_high_water_mark: 1,
        records: vec![comp],
    });
    assert_eq!(backup2.status, ReplyStatus::Ok);
    // Duplicate backup record is idempotent and does not drop unresolved state.
    let dup_ok = call(&mut st, id(0xa4), 2000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x60), session_version: 1, start_high_water_mark: 1,
        records: vec![intent_record],
    });
    assert_eq!(dup_ok.status, ReplyStatus::Ok);
    let adopted = call(&mut st, id(0xa5), 2000, adopt.clone());
    assert_eq!(adopted.status, ReplyStatus::Ok, "{}", String::from_utf8_lossy(&adopted.payload));
    let session_rec = SessionRecord::decode(&adopted.payload).unwrap();
    assert_eq!(session_rec.serving_node_id, id(0x20));
    assert_eq!(session_rec.session_version, 2);
    assert_eq!(session_rec.fencing_generation, 2);
    assert_eq!(session_rec.selector_generation, 2);
    // Stale fencing/version is refused.
    assert_eq!(call(&mut st, id(0xa6), 2000, ServiceCommand::DetachedAdopt {
        session_id: id(0x60), expected_session_version: 1, dst_node_id: id(0x30), dst_node_incarnation: 3,
        fencing_generation: 2, required_journal_high_water_mark: 2, selector_digest: [0x78; 32],
    }).status, ReplyStatus::Conflict);
    // Absolute 300 s expiry counts downtime; early expire refuses, at expiry removes.
    let early = call(&mut st, id(0xa7), 1000 + 100_000, ServiceCommand::DetachedExpire { session_id: id(0x61) });
    assert_eq!(early.status, ReplyStatus::Conflict);
    let expired = call(&mut st, id(0xa8), 1000 + 300_000, ServiceCommand::DetachedExpire { session_id: id(0x61) });
    assert_eq!(expired.status, ReplyStatus::Ok);
}

#[test]
fn operation_backup_snapshot_restore_and_reply_retention() {
    let mut st = fresh();
    let put = call(&mut st, id(0xb0), 1000, ServiceCommand::DetachedPut { session: session(0x12, 0x11, 2, 1000) });
    assert_eq!(put.status, ReplyStatus::Ok);
    let intent_record = intent(0x12, 0x11, 0x01, 2);
    let backup = call(&mut st, id(0xb1), 1000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x12), session_version: 2, start_high_water_mark: 0,
        records: vec![intent_record.clone()],
    });
    assert_eq!(backup.status, ReplyStatus::Ok);
    let raw = st.snapshot_state();
    let mut restored = fresh();
    restored.restore_state(&raw).unwrap();
    assert_eq!(restored.journal_hwm.get(&id(0x12)), Some(&1));
    assert!(restored.unresolved.get(&id(0x12)).is_some_and(|s| s.contains(&id(0x01))));
    assert!(restored.replies.contains_key(&id(0xb0)), "snapshot retains live replies");
    // Duplicate request after restore returns stored reply without new effect.
    let before = restored.replies.len();
    let req = ServiceRequest { request_id: id(0xb0), now_unix_ms: 1000, command: ServiceCommand::DetachedPut { session: session(0x12, 0x11, 2, 1000) } };
    let dup = restored.execute_request(&req);
    assert_eq!(dup.status, ReplyStatus::Ok);
    assert_eq!(restored.replies.len(), before);
    let wait = restored.execute_request(&ServiceRequest {
        request_id: id(0xb2), now_unix_ms: 1000,
        command: ServiceCommand::OperationWaitHighWater { logical_session_id: id(0x12), required_high_water_mark: 1 },
    });
    assert_eq!(wait.status, ReplyStatus::Ok);
    assert_eq!(wait.payload[0], 1);
}

#[test]
fn migration_prepare_commit_abort_retries_and_fencing() {
    let mut st = fresh();
    st.set_used_fids(id(0x10), 3);
    assert_eq!(call(&mut st, id(0xc0), 1000, ServiceCommand::DetachedPut { session: session(0x12, 0x11, 2, 1000) }).status, ReplyStatus::Ok);
    assert_eq!(call(&mut st, id(0xc1), 1000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x12), session_version: 2, start_high_water_mark: 0,
        records: vec![completion(0x12, 0x11, 0x01, 2)],
    }).status, ReplyStatus::Ok);
    let mig = migration_with(0x61, 0xc2, 0x12, 2, 1, 1000, 0x10, 0x20);
    let prep_req = ServiceRequest { request_id: id(0xc2), now_unix_ms: 1000, command: ServiceCommand::MigrationPrepare { record: mig.clone() } };
    let prep1 = st.execute_request(&prep_req);
    assert_eq!(prep1.status, ReplyStatus::Ok);
    let prep2 = st.execute_request(&prep_req);
    assert_eq!(prep2, prep1);
    // Prepare quorum-commits the source fencing generation and reservation.
    assert_eq!(st.sessions.get(&id(0x12)).unwrap().fencing_generation, 2);
    assert_eq!(st.used_fids(id(0x10)), 3);
    assert_eq!(st.used_fids(id(0x20)), 0);
    // Wrong session version/high-water refuses commit.
    assert_eq!(call(&mut st, id(0xc3), 1000, ServiceCommand::MigrationCommit {
        migration_id: id(0x61), expected_session_version: 3, operation_journal_high_water_mark: 1,
    }).status, ReplyStatus::Conflict);
    assert_eq!(call(&mut st, id(0xc4), 1000, ServiceCommand::MigrationCommit {
        migration_id: id(0x61), expected_session_version: 2, operation_journal_high_water_mark: 0,
    }).status, ReplyStatus::Conflict);
    let commit = call(&mut st, id(0xc5), 1000, ServiceCommand::MigrationCommit {
        migration_id: id(0x61), expected_session_version: 2, operation_journal_high_water_mark: 1,
    });
    assert_eq!(commit.status, ReplyStatus::Ok);
    let record = MigrationRecord::decode(&commit.payload).unwrap();
    assert_eq!(record.state, MigrationState::Committed);
    let sess = st.sessions.get(&id(0x12)).unwrap();
    assert_eq!(sess.serving_node_id, id(0x20));
    assert_eq!(sess.serving_node_incarnation, 2);
    assert_eq!(sess.session_version, 3);
    assert_eq!(sess.fencing_generation, 2);
    // Atomic owner transfer moved used FIDs with no total-count window.
    assert_eq!(st.used_fids(id(0x10)), 2);
    assert_eq!(st.used_fids(id(0x20)), 1);
    assert_eq!(call(&mut st, id(0xc6), 1000, ServiceCommand::MigrationAbort { migration_id: id(0x61) }).status, ReplyStatus::Conflict);
    // Retrying commit with a different request ID returns the stored record
    // without advancing the session version or moving FIDs again.
    let retry = call(&mut st, id(0xca), 1000, ServiceCommand::MigrationCommit {
        migration_id: id(0x61), expected_session_version: 2, operation_journal_high_water_mark: 1,
    });
    assert_eq!(retry.status, ReplyStatus::Ok);
    assert_eq!(MigrationRecord::decode(&retry.payload).unwrap().state, MigrationState::Committed);
    assert_eq!(st.sessions.get(&id(0x12)).unwrap().session_version, 3);
    assert_eq!(st.used_fids(id(0x10)), 2);
    assert_eq!(st.used_fids(id(0x20)), 1);
    // Abort is allowed only while prepared; use a second detached session.
    assert_eq!(call(&mut st, id(0xcb), 1000, ServiceCommand::DetachedPut { session: session(0x13, 0x11, 1, 1000) }).status, ReplyStatus::Ok);
    assert_eq!(call(&mut st, id(0xcc), 1000, ServiceCommand::OperationBackup {
        export_id: id(0x11), logical_session_id: id(0x13), session_version: 1, start_high_water_mark: 0,
        records: vec![completion(0x13, 0x11, 0x02, 1)],
    }).status, ReplyStatus::Ok);
    let mig2 = migration_with(0x62, 0xc7, 0x13, 1, 1, 1000, 0x10, 0x20);
    assert_eq!(call(&mut st, id(0xc7), 1000, ServiceCommand::MigrationPrepare { record: mig2 }).status, ReplyStatus::Ok);
    let abort = call(&mut st, id(0xc8), 1000, ServiceCommand::MigrationAbort { migration_id: id(0x62) });
    assert_eq!(abort.status, ReplyStatus::Ok);
    assert_eq!(MigrationRecord::decode(&abort.payload).unwrap().state, MigrationState::Aborted);
    let abort_retry = call(&mut st, id(0xc8), 1000, ServiceCommand::MigrationAbort { migration_id: id(0x62) });
    assert_eq!(abort_retry, abort);
    assert_eq!(st.used_fids(id(0x10)), 2, "abort leaves source accounting unchanged");
    assert_eq!(st.used_fids(id(0x20)), 1, "abort leaves destination accounting unchanged");
    assert_eq!(call(&mut st, id(0xc9), 1000, ServiceCommand::MigrationCommit {
        migration_id: id(0x62), expected_session_version: 1, operation_journal_high_water_mark: 1,
    }).status, ReplyStatus::Conflict);
}

#[test]
fn migration_prepare_rejects_active_ambiguous_wrong_node_and_partitioned_accounting() {
    let mut st = fresh();
    // Active (non-detached) session cannot migrate.
    let mut active = session(0x14, 0x11, 1, 1000);
    active.logical_session_id = id(0x14);
    active.detached_at_unix_ms = 0;
    active.expires_at_unix_ms = 0;
    active.detached_at_service_generation = 0;
    // SessionRecord was built detached; mutate through public fields then
    // re-encode/decode to preserve canonical validity.
    let active = SessionRecord::decode(&active.encode()).unwrap();
    st.sessions.insert(id(0x14), active);
    let active_mig = migration_with(0x70, 0xd1, 0x14, 1, 0, 1000, 0x10, 0x20);
    assert_eq!(call(&mut st, id(0xd1), 1000, ServiceCommand::MigrationPrepare { record: active_mig }).status, ReplyStatus::Conflict);
    // Wrong source node/incarnation and insufficient source FID usage refuse.
    assert_eq!(call(&mut st, id(0xd2), 1000, ServiceCommand::DetachedPut { session: session(0x12, 0x11, 2, 1000) }).status, ReplyStatus::Ok);
    st.set_used_fids(id(0x10), 0);
    let wrong_node = migration_with(0x71, 0xd3, 0x12, 2, 0, 1000, 0x30, 0x20);
    assert_eq!(call(&mut st, id(0xd3), 1000, ServiceCommand::MigrationPrepare { record: wrong_node }).status, ReplyStatus::Conflict);
    let underflow = migration_with(0x72, 0xd4, 0x12, 2, 0, 1000, 0x10, 0x20);
    assert_eq!(call(&mut st, id(0xd4), 1000, ServiceCommand::MigrationPrepare { record: underflow }).status, ReplyStatus::Conflict);
    st.set_used_fids(id(0x10), 2);
    let prepared = migration_with(0x73, 0xd5, 0x12, 2, 0, 1000, 0x10, 0x20);
    assert_eq!(call(&mut st, id(0xd5), 1000, ServiceCommand::MigrationPrepare { record: prepared }).status, ReplyStatus::Ok);
    // A second prepared migration for the same session is ambiguous.
    let ambiguous = migration_with(0x74, 0xd6, 0x12, 2, 0, 1000, 0x10, 0x20);
    assert_eq!(call(&mut st, id(0xd6), 1000, ServiceCommand::MigrationPrepare { record: ambiguous }).status, ReplyStatus::Conflict);
    assert_eq!(st.sessions.get(&id(0x12)).unwrap().fencing_generation, 2);
}
