use std::fs;
use std::path::PathBuf;

use r9_domstate::client::{
    LocalCheckpoint, LocalQuotaClient, MemoryCheckpointStore, ServiceTransport,
};
use r9_domstate::record::{
    Error, Id, LeaseRecord, LeaseState, MigrationRecord, MigrationState, OperationCompletion,
OperationIntent, OperationRecord, Owner, ReplyStatus, ServiceCommand,
    ServiceReply, ServiceRequest, SessionRecord, ZERO_HASH, ZERO_ID,
};

fn nz(byte: u8) -> Id {
    [byte; 16]
}

fn fixture_text() -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../../../../docs/protocols/fixtures/d17-d31-contract-v1.json");
    fs::read_to_string(path).expect("fixture readable")
}

fn decode_hex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert!(bytes.len().is_multiple_of(2));
    let nib = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("hex"),
    };
    bytes
        .chunks_exact(2)
        .map(|p| (nib(p[0]) << 4) | nib(p[1]))
        .collect()
}

fn fixture_record(section: &str) -> Vec<u8> {
    let text = fixture_text();
    let marker = format!("\"{section}\": {{");
    let pos = text.find(&marker).unwrap_or_else(|| panic!("section {section}"));
    let rest = &text[pos + marker.len()..];
    let next = rest.find("\"record_hex\": \"").expect("record_hex in section");
    let start = next + "\"record_hex\": \"".len();
    let end = rest[start..].find('"').unwrap() + start;
    decode_hex(&rest[start..end])
}

fn fixture_operation(kind: &str) -> Vec<u8> {
    let text = fixture_text();
    let pos = text.find("\"operation_journal\":").expect("operation journal");
    let rest = &text[pos..];
    let marker = format!("\"{kind}\": {{");
    let p = rest.find(&marker).expect("op kind");
    let tail = &rest[p + marker.len()..];
    let start = tail.find("\"record_hex\": \"").expect("record_hex") + "\"record_hex\": \"".len();
    let end = tail[start..].find('"').unwrap() + start;
    decode_hex(&tail[start..end])
}

fn fixture_migrations() -> Vec<Vec<u8>> {
    let text = fixture_text();
    let mut out = Vec::new();
    for name in ["prepared", "committed", "aborted"] {
        let marker = format!("\"name\": \"{name}\"");
        let pos = text.find(&marker).unwrap_or_else(|| panic!("migration record {name}"));
        let rest = &text[pos + marker.len()..];
        let start = rest.find("\"record_hex\": \"").expect("record_hex") + "\"record_hex\": \"".len();
        let end = rest[start..].find('"').unwrap() + start;
        out.push(decode_hex(&rest[start..end]));
    }
    out
}

fn sample_owner() -> Owner {
    Owner { kind: 1, provider_slot: 0, uid: 42 }
}

fn sample_session() -> SessionRecord {
    let mut refs = vec![nz(0x21), nz(0x22)];
    refs.sort();
    SessionRecord::new_parts(
        nz(0x11),
        nz(0x12),
        2,
        nz(0x31),
        nz(0x32),
        sample_owner(),
        [0x41; 32],
        [0x42; 32],
        nz(0x13),
        7,
        [0x43; 32],
        3,
        1_800_000_000_000,
        8,
        12,
        4,
        b"fid-state".to_vec(),
        b"stream-state".to_vec(),
        refs,
        64,
    )
    .unwrap()
}

fn sample_intent() -> OperationIntent {
    let mut intent = OperationIntent {
        export_id: nz(0x51),
        logical_session_id: nz(0x52),
        operation_id: nz(0x53),
        session_version: 2,
        request_fingerprint: [0x54; 32],
        opcode: 118,
        dev: 1,
        devno: 2,
        qid_path: 3,
        quota_reservation_id: nz(0x55),
        expected_preconditions_digest: [0x56; 32],
        backend_token: nz(0x57),
        canonical_operation: b"op".to_vec(),
        digest: ZERO_HASH,
    };
    let mut enc = OperationRecord::Intent(intent.clone()).encode();
    enc.truncate(enc.len() - 32);
    intent.digest = r9_domstate::record::blake3_label(b"r9 domstate opr\0", &enc);
    intent
}

fn sample_completion() -> OperationCompletion {
    let mut rec = OperationCompletion {
        export_id: nz(0x51),
        logical_session_id: nz(0x52),
        operation_id: nz(0x53),
        session_version: 2,
        request_fingerprint: [0x54; 32],
        actual_bytes: 12,
        actual_ops: 1,
        actual_fid_delta: -1,
        quota_reservation_id: nz(0x55),
        reply_chunks: vec![b"ok".to_vec(), b"!".to_vec()],
        digest: ZERO_HASH,
    };
    let mut enc = OperationRecord::Completion(rec.clone()).encode();
    enc.truncate(enc.len() - 32);
    rec.digest = r9_domstate::record::blake3_label(b"r9 domstate opr\0", &enc);
    rec
}

fn sample_migration(state: MigrationState) -> MigrationRecord {
    let (commit, abort) = match state {
        MigrationState::Prepared => (ZERO_ID, ZERO_ID),
        MigrationState::Committed => (nz(0x63), ZERO_ID),
        MigrationState::Aborted => (ZERO_ID, nz(0x64)),
    };
    let mut rec = MigrationRecord {
        migration_id: nz(0x61),
        prepare_request_id: nz(0x62),
        commit_request_id: commit,
        abort_request_id: abort,
        domain: nz(0x31),
        cluster_id: nz(0x33),
        src_node_id: nz(0x10),
        src_node_incarnation: 1,
        dst_node_id: nz(0x20),
        dst_node_incarnation: 2,
        export_id: nz(0x11),
        logical_session_id: nz(0x12),
        expected_session_version: 2,
        batch_nonce: 9,
        caller_context_digest: [0x71; 32],
        live_swap_request_fingerprint: [0x72; 32],
        fid_stream_state_digest: [0x73; 32],
        required_bytes: 10,
        required_ops: 1,
        required_fids: 2,
        required_streams: 0,
        operation_journal_high_water_mark: 5,
        issued_unix_ms: 1_800_000_000_000,
        expires_unix_ms: 1_800_000_030_000,
        state,
        digest: ZERO_HASH,
    };
    let mut enc = rec.encode();
    enc.truncate(enc.len() - 32);
    rec.digest = r9_domstate::record::blake3_label(b"r9 domstate migration\0", &enc);
    rec
}

#[test]
fn migration_digest_goldens_and_client_request_ids() {
    let caller_input = decode_hex("666978747572652d63616c6c65722d636f6e746578742d7631");
    let fid_input = decode_hex("666978747572652d6669642d73747265616d2d73746174652d7631");
    let swap_input = decode_hex("52395452434c4d310100010001000000070000000000000000000000000000001000000000000000000000000000000120000000000000000000000000000002404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f030000004001000008070605040302010100000000000000");
    let caller_expect: [u8; 32] =
        decode_hex("ad03a8ccebdfc1f961557b5a86a1b133261edb992d1899afd85b5d23247a1e5a")
            .try_into()
            .unwrap();
    let fid_expect: [u8; 32] =
        decode_hex("827fa55e96787b10727325b8eb1c09b103417aead21994b677313404dcf83735")
            .try_into()
            .unwrap();
    let swap_expect: [u8; 32] =
        decode_hex("52af8283c854d8f18f7562e8147a71d8f9c7b6b9dfa2750fe0012d2359323f2e")
            .try_into()
            .unwrap();
    assert_eq!(r9_domstate::record::caller_context_digest(&caller_input), caller_expect);
    assert_eq!(r9_domstate::record::fid_stream_state_digest(&fid_input), fid_expect);
    assert_eq!(r9_domstate::record::live_swap_request_fingerprint(&swap_input), swap_expect);
    let migration = sample_migration(MigrationState::Prepared);
    for state in [MigrationState::Prepared, MigrationState::Committed, MigrationState::Aborted] {
        let rec = sample_migration(state);
        rec.validate_canonical().expect("canonical migration");
        let mut bad = rec.clone();
        bad.digest[0] ^= 1;
        assert!(bad.validate_canonical().is_err());
    }
    let mut client = r9_domstate::client::Client {
        authority: nz(0x31),
        serving_node_id: nz(0x82),
        node_incarnation: 3,
        policy_seq: 1,
        meter_generation: 1,
        next_request_seq: 0,
    };
    let mut transport = CountingTransport {
        calls: 0,
        redirects: 0,
        fail_next: false,
        backup_hwm: 0,
    };
    let reply = client
        .prepare_migration(1_800_000_000_000, migration.clone(), &mut transport)
        .unwrap();
    assert_eq!(reply.status, ReplyStatus::Ok);
    let commit_id = nz(0x63);
    let first = client
        .commit_migration(
            1_800_000_000_000,
            commit_id,
            migration.migration_id,
            migration.expected_session_version,
            migration.operation_journal_high_water_mark,
            &mut transport,
        )
        .unwrap();
    let retry = client
        .commit_migration(
            1_800_000_000_000,
            commit_id,
            migration.migration_id,
            migration.expected_session_version,
            migration.operation_journal_high_water_mark,
            &mut transport,
        )
        .unwrap();
    assert_eq!(first, retry);
    let abort = client
        .abort_migration(1_800_000_000_000, nz(0x64), migration.migration_id, &mut transport)
        .unwrap();
    assert_eq!(abort.status, ReplyStatus::Ok);
    assert!(transport.calls >= 4);
}

#[test]
fn persisted_records_match_frozen_fixture_and_reject_tamper() {
    let lease_raw = fixture_record("lease");
    let lease = LeaseRecord::decode(&lease_raw).expect("golden lease");
    assert_eq!(lease.encode(), lease_raw);
    assert_eq!(lease.state, LeaseState::Renewing);
    let mut bad = lease_raw.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(LeaseRecord::decode(&bad).is_err());
    assert!(LeaseRecord::decode(&lease_raw[..lease_raw.len() - 1]).is_err());
    let mut trailing = lease_raw.clone();
    trailing.push(0);
    assert!(LeaseRecord::decode(&trailing).is_err());
    assert!(!LeaseState::Expired.valid_transition(LeaseState::Active));

    let session_raw = fixture_record("session");
    let session = SessionRecord::decode(&session_raw).expect("golden session");
    assert_eq!(session.encode(), session_raw);
    assert_eq!(session.session_version, 2);
    let mut bad = session_raw.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(SessionRecord::decode(&bad).is_err());
    assert!(SessionRecord::decode(&session_raw[..session_raw.len() - 1]).is_err());

    let intent_raw = fixture_operation("intent");
    let intent = OperationRecord::decode(&intent_raw).expect("golden intent");
    assert_eq!(intent.encode(), intent_raw);
    let completion_raw = fixture_operation("completion");
    let completion = OperationRecord::decode(&completion_raw).expect("golden completion");
    assert_eq!(completion.encode(), completion_raw);
    let fence_raw = fixture_operation("fence");
    let fence = OperationRecord::decode(&fence_raw).expect("golden fence");
    assert_eq!(fence.encode(), fence_raw);
    match (&intent, &fence) {
        (OperationRecord::Intent(i), OperationRecord::Fence(f)) => {
            assert_eq!(f.unresolved_intent_digest, i.digest);
        }
        _ => panic!("kind mismatch"),
    }
    match &completion {
        OperationRecord::Completion(c) => assert_eq!(c.reply_chunks.concat(), b"semantic-reply-ok"),
        _ => panic!("completion"),
    }
    let mut bad = intent_raw.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(OperationRecord::decode(&bad).is_err());
    assert!(OperationRecord::decode(&completion_raw[..completion_raw.len() - 1]).is_err());

    let migrations = fixture_migrations();
    assert!(migrations.len() >= 3);
    for (i, raw) in migrations.iter().enumerate() {
        let rec = MigrationRecord::decode(raw).expect("golden migration");
        assert_eq!(rec.encode(), *raw);
        assert_eq!(rec.state, match i { 0 => MigrationState::Prepared, 1 => MigrationState::Committed, _ => MigrationState::Aborted });
        let mut bad = raw.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(MigrationRecord::decode(&bad).is_err());
    }
    let mut bad = migrations[0].clone();
    bad[352] = 9;
    assert!(MigrationRecord::decode(&bad).is_err());
    assert!(MigrationRecord::decode(&migrations[0][..migrations[0].len() - 1]).is_err());
}

#[test]
fn requests_and_replies_roundtrip_bounded_and_reject_corruption() {
    let owner = sample_owner();
    let lease_id = nz(0x81);
    let node = nz(0x82);
    let session = sample_session();
    let migration = sample_migration(MigrationState::Prepared);
    let commands = vec![
        ServiceCommand::AllowanceAcquire {
            lease_id,
            owner,
            serving_node_id: node,
            node_incarnation: 3,
            policy_seq: 4,
            meter_generation: 5,
            byte_headroom_grant: 1000,
            op_headroom_grant: 100,
            fid_headroom_grant: 16,
            issue_unix_ms: 1_800_000_000_000,
            expiry_unix_ms: 1_800_000_030_000,
            remaining_monotonic_budget_ns: 30_000_000_000,
        },
        ServiceCommand::AllowanceRenew {
            lease_id,
            serving_node_id: node,
            node_incarnation: 3,
            policy_seq: 4,
            meter_generation: 5,
            byte_headroom_grant: 1000,
            op_headroom_grant: 100,
            fid_headroom_grant: 16,
            issue_unix_ms: 1_800_000_000_000,
            expiry_unix_ms: 1_800_000_030_000,
            remaining_monotonic_budget_ns: 30_000_000_000,
        },
        ServiceCommand::AllowanceReturn { lease_id, serving_node_id: node, node_incarnation: 3 },
        ServiceCommand::MeterSnapshot {
            serving_node_id: node,
            node_incarnation: 3,
            policy_seq: 4,
            meter_generation: 5,
            gcra_cursor_rel_ns: 1,
            gcra_debt_rel_ns: 2,
            spent_bytes: 3,
            spent_ops: 4,
            spent_fids: 5,
        },
        ServiceCommand::DetachedPut { session: session.clone() },
        ServiceCommand::DetachedAdopt {
            session_id: nz(0x12),
            expected_session_version: 2,
            dst_node_id: nz(0x83),
            dst_node_incarnation: 8,
            fencing_generation: 9,
            required_journal_high_water_mark: 7,
            selector_digest: [0x44; 32],
        },
        ServiceCommand::DetachedExpire { session_id: nz(0x12) },
        ServiceCommand::OperationBackup {
            export_id: nz(0x51),
            logical_session_id: nz(0x52),
            session_version: 2,
            start_high_water_mark: 4,
            records: vec![
                OperationRecord::Intent(sample_intent()),
                OperationRecord::Completion(sample_completion()),
            ],
        },
        ServiceCommand::OperationWaitHighWater {
            logical_session_id: nz(0x52),
            required_high_water_mark: 5,
        },
        ServiceCommand::MigrationPrepare { record: migration.clone() },
        ServiceCommand::MigrationCommit {
            migration_id: nz(0x61),
            expected_session_version: 2,
            operation_journal_high_water_mark: 5,
        },
        ServiceCommand::MigrationAbort { migration_id: nz(0x61) },
    ];
    for (i, command) in commands.into_iter().enumerate() {
        let request = ServiceRequest { request_id: nz(0x90 + i as u8), now_unix_ms: 1_800_000_000_000 + i as u64, command };
        let raw = request.encode();
        let decoded = ServiceRequest::decode(&raw).expect("request roundtrip");
        assert_eq!(decoded, request);
        let mut bad = raw.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(ServiceRequest::decode(&bad).is_err());
        assert!(ServiceRequest::decode(&raw[..raw.len() - 1]).is_err());
        let mut trailing = raw.clone();
        trailing.push(0);
        assert!(ServiceRequest::decode(&trailing).is_err());
        let mut unknown = raw.clone();
        unknown[8] = 2;
        assert!(ServiceRequest::decode(&unknown).is_err());
        let mut reserved = raw.clone();
        reserved[11] = 1;
        assert!(ServiceRequest::decode(&reserved).is_err());
    }
    let reply = ServiceReply {
        request_id: nz(0x99),
        status: ReplyStatus::NotLeader,
        current_term: 7,
        leader: Some(nz(0x82)),
        leader_endpoint_index: Some(2),
        payload: b"leader".to_vec(),
    };
    let raw = reply.encode();
    assert_eq!(ServiceReply::decode(&raw).unwrap(), reply);
    let mut bad = raw.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(ServiceReply::decode(&bad).is_err());
    let mut bad_flag = raw.clone();
    bad_flag[11] = 2;
    assert!(ServiceReply::decode(&bad_flag).is_err());

    let oversized = vec![0u8; r9_domstate::record::MAX_REQUEST_BYTES + 1];
    assert!(ServiceRequest::decode(&oversized).is_err());
    assert_eq!(Owner { kind: 1, provider_slot: 1, uid: 1 }.validate(), Err(Error::new("owner: domain member fields")));
}

struct CountingTransport {
    calls: usize,
    redirects: usize,
    fail_next: bool,
    backup_hwm: u64,
}
impl ServiceTransport for CountingTransport {
    fn call(&mut self, hint: Option<u16>, request: &[u8]) -> Result<Vec<u8>, &'static str> {
        self.calls += 1;
        let req = ServiceRequest::decode(request).map_err(|_| "bad request")?;
        if self.fail_next {
            self.fail_next = false;
            return Err("transport outage");
        }
        if self.redirects > 0 {
            self.redirects -= 1;
            let reply = ServiceReply {
                request_id: req.request_id,
                status: ReplyStatus::NotLeader,
                current_term: 1,
                leader: Some(nz(0x82)),
                leader_endpoint_index: Some(1),
                payload: Vec::new(),
            };
            return Ok(reply.encode());
        }
        let _ = hint;
        let payload = match req.command {
            ServiceCommand::OperationBackup { start_high_water_mark, records, .. } => {
                let hwm = start_high_water_mark + records.len() as u64;
                self.backup_hwm = hwm;
                let mut payload = Vec::with_capacity(12);
                payload.extend_from_slice(&hwm.to_le_bytes());
                payload.extend_from_slice(&(records.len() as u32).to_le_bytes());
                payload
            }
            _ => b"ok".to_vec(),
        };
        let reply = ServiceReply {
            request_id: req.request_id,
            status: ReplyStatus::Ok,
            current_term: 1,
            leader: None,
            leader_endpoint_index: None,
            payload,
        };
        Ok(reply.encode())
    }
}

#[test]
fn client_redirect_checkpoint_liability_and_backup_separation() {
    let mut store = MemoryCheckpointStore::default();
    let cp = LocalCheckpoint::new(
        1,
        nz(0x81),
        nz(0x82),
        3,
        4,
        5,
        1000,
        100,
        120,
        12,
        0,
        0,
        nz(0x12),
        7,
        5,
        true,
    )
    .unwrap();
    let raw = cp.encode();
    assert_eq!(LocalCheckpoint::decode(&raw).unwrap(), cp);
    let mut bad = raw.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(LocalCheckpoint::decode(&bad).is_err());

    let mut local = LocalQuotaClient::new();
    assert!(local.admit(1, 1).is_err(), "no allowance before restore");
    local.restore(&mut store, &raw, 1_800_000_000_000).unwrap();
    let restored = local.checkpoint.as_ref().unwrap().clone();
    assert_eq!(restored.spent_bytes, 120);
    assert_eq!(restored.spent_ops, 12);
    assert_eq!(restored.remaining_bytes, 880);
    assert_eq!(restored.remaining_ops, 88);
    // Restoring an older copy again cannot restore spendable credit.
    assert!(local.restore(&mut store, &raw, 1_800_000_000_000).is_err());
    local.admit(80, 8).unwrap();
    let new_cp = local.checkpoint_now(&mut store).unwrap();
    let after = LocalCheckpoint::decode(&new_cp).unwrap();
    assert_eq!(after.remaining_bytes, 800);
    assert_eq!(after.remaining_ops, 80);
    assert!(after.generation > restored.generation);

    // Local admission never enters the backup path; queued batches survive an outage.
    let mut transport = CountingTransport { calls: 0, redirects: 0, fail_next: false, backup_hwm: 0 };
    local.enqueue_backup(vec![OperationRecord::Intent(sample_intent())]).unwrap();
    assert!(local.enqueue_backup(Vec::new()).is_err());
    local.admit(10, 1).unwrap();
    assert_eq!(transport.calls, 0);
    assert_eq!(local.flush_backup(&mut transport).unwrap(), 1);
    assert_eq!(transport.calls, 1);
    assert_eq!(local.checkpoint.as_ref().unwrap().backed_up_hwm, 6);
    assert!(local.pending_backups.is_empty());
    local.enqueue_backup(vec![OperationRecord::Completion(sample_completion())]).unwrap();
    transport.fail_next = true;
    assert!(local.flush_backup(&mut transport).is_err());
    assert_eq!(local.pending_backups.len(), 1, "outage retains the unacknowledged batch");
    assert_eq!(local.backup_sent, 1);
    assert_eq!(local.flush_backup(&mut transport).unwrap(), 1);
    assert_eq!(local.checkpoint.as_ref().unwrap().backed_up_hwm, 7);
    assert_eq!(local.backup_sent, 2);

    // Cross-node adoption requires a present local journal and committed backup hwm.
    assert!(!local.cross_node_adoptable(8));
    let cp_ok = LocalCheckpoint::new(
        5,
        nz(0x81),
        nz(0x82),
        3,
        4,
        5,
        100,
        10,
        0,
        0,
        0,
        0,
        nz(0x12),
        7,
        8,
        true,
    )
    .unwrap();
    let mut store2 = MemoryCheckpointStore::default();
    let mut local2 = LocalQuotaClient::new();
    local2.restore(&mut store2, &cp_ok.encode(), 0).unwrap();
    assert!(local2.cross_node_adoptable(8));
    let cp_lost = LocalCheckpoint::new(
        5,
        nz(0x81),
        nz(0x82),
        3,
        4,
        5,
        100,
        10,
        0,
        0,
        0,
        0,
        nz(0x12),
        7,
        8,
        false,
    )
    .unwrap();
    let mut store3 = MemoryCheckpointStore::default();
    let mut local3 = LocalQuotaClient::new();
    local3.restore(&mut store3, &cp_lost.encode(), 0).unwrap();
    assert!(!local3.cross_node_adoptable(8));

    // Leader redirect retries the same request ID.
    let mut client = r9_domstate::client::Client {
        authority: nz(0x31),
        serving_node_id: nz(0x82),
        node_incarnation: 3,
        policy_seq: 4,
        meter_generation: 5,
        next_request_seq: 0,
    };
    let mut redirect = CountingTransport { calls: 0, redirects: 1, fail_next: false, backup_hwm: 0 };
    let reply = client
        .call(
            1_800_000_000_000,
            ServiceCommand::AllowanceReturn { lease_id: nz(0x81), serving_node_id: nz(0x82), node_incarnation: 3 },
            &mut redirect,
        )
        .unwrap();
    assert_eq!(reply.status, ReplyStatus::Ok);
    assert_eq!(redirect.calls, 2);
}
