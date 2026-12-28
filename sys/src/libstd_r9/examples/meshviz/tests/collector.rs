#![forbid(unsafe_code)]

use crypto::identity::Uid;
use ds::gcra::encode_anon_q8;
use meshviz::collector::{
    CancellationLog, Collector, CollectorError, CollectorOutcome, FixtureScript, FixtureTransport,
    PeerTarget, TargetKey, TelemetryBudget, CANCEL_ACK_DEADLINE_MS, DEFAULT_PAGE_RECORDS,
    DEFAULT_POLL_INTERVAL_MS, FRAMING_WIRE_BYTES, IDLE_FLOOR_BPS, MAX_CANCEL_LOG, MAX_COMPLETIONS,
    MAX_DENIED_ENTRIES, MAX_HISTORY_SAMPLES, MAX_PEERS, MAX_QUEUED_WORK, MAX_SAMPLES,
    REQUEST_WIRE_BYTES,
};
use meshviz::layout::{EdgeKey, ReconstructionProvenance as LayoutProvenance};
use meshviz::wire::{
    CoherentFeedbackRecord, CoherentFlags, EdgeFlags, MeshEdgeStatWire, OwnerKind, RecordFormat,
};

fn high_budget() -> TelemetryBudget {
    TelemetryBudget::with_active_rate(100_000_000)
}

fn target(reporter: u32, conv: u32, endpoints: (u32, u32)) -> PeerTarget {
    PeerTarget::new(
        reporter,
        conv,
        endpoints,
        format!("/net/mesh/{conv}/stats"),
        format!("tcp!node{reporter}!mesh"),
    )
    .with_identity(1, 1000, 1)
}

fn row(conv: u32, peer_tag: u8, drop_count: u32, policy_seq: u64) -> MeshEdgeStatWire {
    MeshEdgeStatWire {
        conv_id: conv,
        peer_node_id: [peer_tag; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        state_flags: EdgeFlags::RBAC_SHAPING,
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 255,
        rx_bps: 10_000_000,
        tx_bps: 10_000_000,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 2048,
        drop_count,
        policy_seq,
    }
}

fn setup_peer(
    collector: &mut Collector,
    transport: &mut FixtureTransport,
    peer: PeerTarget,
    script: FixtureScript,
    now_ms: u64,
) -> TargetKey {
    let key = peer.key();
    transport.set_script(key.clone(), script);
    collector.add_peer(peer, now_ms).expect("add peer");
    key
}

fn run_until_snapshot(
    collector: &mut Collector,
    transport: &mut FixtureTransport,
    _key: &TargetKey,
    now_ms: u64,
) -> usize {
    let before = collector.stats.snapshots_completed;
    for _ in 0..16 {
        collector.step(transport, now_ms);
        if collector.stats.snapshots_completed > before {
            break;
        }
    }
    assert!(collector.stats.snapshots_completed > before, "snapshot did not complete");
    collector.stats.snapshots_completed as usize
}

#[test]
fn budget_first_probe_reserve_reconcile_idle_rate_and_no_hidden_refill() {
    let mut budget = TelemetryBudget::new();
    assert_eq!(budget.window_ms(), 1000);
    assert_eq!(budget.idle_floor_bps(), IDLE_FLOOR_BPS);
    assert_eq!(budget.allowance_bytes(), 1536);
    assert_eq!(budget.burst_cap_bytes(), 1536 * 8);
    assert_eq!(budget.available_bytes(0), 1536, "starts with one interval allowance");

    // No spendable burst beyond the current interval allowance at start.
    let burst_cap = budget.burst_cap_bytes();
    assert_eq!(budget.reserve(0, burst_cap), None);
    assert_eq!(budget.denials, 1);
    let reservation = budget.reserve(0, 1536).expect("first probe allowance");
    assert_eq!(budget.tokens_bytes(), 0);
    assert_eq!(
        budget.reserve(0, 1),
        None,
        "cannot exceed the current interval allowance"
    );
    // Reconcile downward refunds unused worst-case reservation.
    assert!(budget.reconcile(0, reservation, 1000));
    assert_eq!(budget.tokens_bytes(), 536);
    assert_eq!(budget.total_reserved_bytes(), 1536);
    assert_eq!(budget.total_actual_bytes(), 1000);
    assert_eq!(budget.reserved_outstanding_bytes(), 0);
    // Reconcile upward charges actual excess.
    let reservation = budget.reserve(0, 500).expect("remaining allowance");
    assert!(budget.reconcile(0, reservation, 600));
    assert_eq!(budget.tokens_bytes(), 0, "actual excess consumes remaining tokens");
    assert!(!budget.reconcile(0, reservation, 600), "double reconcile rejected");

    // Integer allowance formula: max(active*0.2%, 1536 B/s) over the window.
    assert_eq!(
        TelemetryBudget::with_config(1000, 64_000_000, 8).allowance_bytes(),
        128_000
    );
    assert_eq!(TelemetryBudget::with_config(500, 0, 8).allowance_bytes(), 768);
    assert_eq!(
        TelemetryBudget::with_config(1, 0, 8).allowance_bytes(),
        1,
        "explicit minimum one byte for tiny windows"
    );
    assert_eq!(
        TelemetryBudget::with_config(2500, 3_000_000, 8).allowance_bytes(),
        15_000
    );

    // Measured rate is sustained across idle time, not frozen until the next probe.
    let mut measured = TelemetryBudget::new();
    measured.record_actual_wire_bytes(0, 1000);
    measured.advance(1000);
    assert_eq!(measured.measured_rate_bps(), 1000);
    measured.advance(2000);
    assert_eq!(measured.measured_rate_bps(), 0, "idle window decays measured rate");

    // Hidden time during pause/resume cannot refill a resume burst.
    let mut hidden = TelemetryBudget::new();
    hidden.pause(0);
    hidden.advance(100_000);
    assert_eq!(hidden.available_bytes(100_000), 1536);
    hidden.resume(100_000);
    assert_eq!(hidden.tokens_bytes(), 1536, "resume keeps at most prior allowance");
    assert_eq!(
        hidden.reserve(100_000, 1536).is_some(),
        true,
        "exactly one interval allowance at resume"
    );
    assert_eq!(hidden.reserve(100_000, 1), None);

    let mut spent_then_pause = TelemetryBudget::new();
    let reservation = spent_then_pause.reserve(0, 1536).unwrap();
    assert!(spent_then_pause.reconcile(0, reservation, 1536));
    spent_then_pause.pause(0);
    spent_then_pause.advance(50_000);
    spent_then_pause.resume(50_000);
    assert_eq!(spent_then_pause.tokens_bytes(), 0, "no hidden refill after spend");
    assert_eq!(spent_then_pause.reserve(50_000, 1), None);
    spent_then_pause.advance(51_000);
    assert_eq!(spent_then_pause.tokens_bytes(), 1536);
    assert!(spent_then_pause.reserve(51_000, 1536).is_some());
}

#[test]
fn collector_first_probe_and_resume_budget_compliance() {
    // Default idle budget: first probe is not free; it must accumulate from
    // fixed-window allowances up to the worst-case reservation.
    let mut collector = Collector::new();
    let mut transport = FixtureTransport::new();
    let peer = target(1, 1, (1, 2));
    setup_peer(
        &mut collector,
        &mut transport,
        peer,
        FixtureScript::r9ms(&[row(1, 2, 0, 1)]),
        0,
    );
    let worst = meshviz::collector::worst_case_probe_bytes(RecordFormat::R9ms, 80);
    assert_eq!(worst, REQUEST_WIRE_BYTES + FRAMING_WIRE_BYTES + 80 * 104);
    for now in [0u64, 1000, 2000, 3000, 4000] {
        collector.step(&mut transport, now);
    }
    assert_eq!(collector.stats.probes_submitted, 0, "first probe waits for allowance");
    assert_eq!(collector.stats.budget_denials, 5);
    assert_eq!(transport.active_ops(), 0);
    assert!(matches!(
        collector.pop_completion().map(|message| message.result),
        Some(CollectorOutcome::BudgetDenied)
    ));
    collector.step(&mut transport, 5000);
    assert_eq!(collector.stats.probes_submitted, 1);
    assert!(collector.budget().reserved_outstanding_bytes() == worst);
    assert_eq!(collector.budget().tokens_bytes(), 9216 - worst);

    // High active-link rate allows the first probe immediately.
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();
    setup_peer(
        &mut collector,
        &mut transport,
        target(2, 1, (2, 3)),
        FixtureScript::r9ms(&[row(1, 3, 0, 1)]),
        0,
    );
    collector.step(&mut transport, 0);
    assert_eq!(collector.stats.probes_submitted, 1);
    assert_eq!(collector.budget().reserved_outstanding_bytes(), worst);

    // Collector-level pause/resume: hidden time cannot refill a burst.
    let budget = TelemetryBudget::with_active_rate(4_314_000);
    assert_eq!(budget.allowance_bytes(), 8628);
    let mut collector = Collector::with_budget(budget);
    let mut transport = FixtureTransport::new();
    let peer = target(3, 1, (3, 4));
    let key = setup_peer(
        &mut collector,
        &mut transport,
        peer,
        FixtureScript::r9ms(&[row(1, 4, 0, 1)]),
        0,
    );
    collector.budget_mut().reserve(0, 8628).expect("reserve whole interval");
    collector.set_manual_pause(&mut transport, 0, true);
    collector.step(&mut transport, 50_000);
    assert_eq!(collector.stats.probes_submitted, 0);
    collector.set_manual_pause(&mut transport, 50_000, false);
    assert_eq!(collector.budget_mut().available_bytes(50_000), 0);
    collector.step(&mut transport, 50_000);
    assert_eq!(collector.stats.probes_submitted, 0, "no hidden refill on resume");
    collector.step(&mut transport, 51_000);
    assert_eq!(collector.stats.probes_submitted, 1, "normal next interval refill");
    assert_eq!(key.reporter_node_id, 3);
}

#[test]
fn single_flight_malformed_timeout_and_denial_paths() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();

    // Single-flight pending operation.
    let mut script = FixtureScript::r9ms(&[row(1, 2, 0, 1)]);
    script.pending_ms = 100;
    let pending_key = setup_peer(&mut collector, &mut transport, target(1, 1, (1, 2)), script, 0);
    collector.step(&mut transport, 0);
    assert_eq!(collector.stats.probes_submitted, 1);
    assert!(collector.in_flight(&pending_key));
    assert_eq!(transport.active_ops(), 1);
    for now in [10u64, 20, 30, 40] {
        collector.step(&mut transport, now);
    }
    assert_eq!(collector.stats.probes_submitted, 1, "single flight blocks overlap");
    assert_eq!(collector.queued_len(), 0);
    assert_eq!(transport.active_ops(), 1);
    // Complete at ready time; pagination still submits at most one op at a time.
    for step_idx in 0..8u64 {
        collector.step(&mut transport, 100 + step_idx * 100);
        assert!(transport.active_ops() <= 1);
        if collector.stats.snapshots_completed == 1 {
            break;
        }
    }
    assert_eq!(collector.stats.snapshots_completed, 1);
    assert!(!collector.in_flight(&pending_key));
    assert_eq!(collector.queued_len(), 0);

    // Malformed response is an error sample, never an empty table and never prunes.
    let good_before = collector.samples_len();
    assert_eq!(good_before, 1);
    {
        let script = transport.script_mut(&pending_key).expect("script");
        script.malformed = true;
        script.pending_ms = 0;
    }
    let due = collector.next_due_ms(&pending_key).unwrap();
    collector.step(&mut transport, due);
    collector.step(&mut transport, due);
    assert_eq!(collector.stats.malformed_responses, 1);
    assert_eq!(collector.samples_len(), 1, "malformed response did not clear table");
    assert!(!collector.in_flight(&pending_key));
    assert!(collector.next_due_ms(&pending_key).unwrap() > due);
    let malformed = collector
        .completions()
        .iter()
        .find(|message| matches!(message.result, CollectorOutcome::Malformed(_)))
        .expect("malformed completion");
    assert!(malformed.actual_wire_bytes > 0);
    transport.script_mut(&pending_key).expect("script").malformed = false;
    let due = collector.next_due_ms(&pending_key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &pending_key, due);
    assert_eq!(collector.samples_len(), 1);

    // Timeout path schedules next due after timeout.
    let mut timeout_script = FixtureScript::r9ms(&[row(1, 3, 0, 1)]);
    timeout_script.timeout = true;
    let timeout_key =
        setup_peer(&mut collector, &mut transport, target(2, 1, (2, 3)), timeout_script, 1000);
    collector.step(&mut transport, 1000);
    collector.step(&mut transport, 1000);
    assert_eq!(collector.stats.timeout_responses, 1);
    assert!(!collector.in_flight(&timeout_key));
    assert!(collector.next_due_ms(&timeout_key).unwrap() > 1000);
    assert!(collector
        .completions()
        .iter()
        .any(|message| matches!(message.result, CollectorOutcome::Timeout)));
    transport.script_mut(&timeout_key).expect("script").timeout = false;
    let due = collector.next_due_ms(&timeout_key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &timeout_key, due);
    assert_eq!(collector.baseline(2, 1).unwrap().last_drop_count, Some(0));

    // Denied path caches denial and creates no empty sample.
    let mut denied_script = FixtureScript::r9ms(&[row(1, 4, 0, 1)]);
    denied_script.deny = true;
    let denied_key =
        setup_peer(&mut collector, &mut transport, target(3, 1, (3, 4)), denied_script, 2000);
    collector.step(&mut transport, 2000);
    collector.step(&mut transport, 2000);
    assert_eq!(collector.stats.denied_responses, 1);
    assert!(collector.is_denied(&denied_key));
    assert!(!collector.in_flight(&denied_key));
    assert!(collector.sample(&EdgeKey::new(3, 1, 3, 4)).is_none());
    for now in [2500u64, 3000, 4000, 10_000] {
        collector.step(&mut transport, now);
        assert!(!collector.in_flight(&denied_key), "denied cache suppresses probes");
    }
    assert_eq!(
        collector.stats.denied_responses, 1,
        "denied target was not re-probed"
    );
}

#[test]
fn pagination_over_80_rows_completes_and_stale_generation_restarts() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();
    let rows: Vec<MeshEdgeStatWire> = (0..90)
        .map(|idx| row(idx, (idx % 251) as u8, idx % 5, 100 + u64::from(idx)))
        .collect();
    let peer = target(1, 1, (1, 2)).with_page_records(DEFAULT_PAGE_RECORDS);
    let key = setup_peer(
        &mut collector,
        &mut transport,
        peer,
        FixtureScript::r9ms(&rows),
        0,
    );
    for _ in 0..8 {
        collector.step(&mut transport, 0);
        if collector.stats.snapshots_completed == 1 {
            break;
        }
    }
    assert_eq!(collector.stats.snapshots_completed, 1);
    assert_eq!(collector.stats.pages_read, 2);
    assert_eq!(collector.stats.probes_submitted, 3, "80-row page, 10-row page, EOF probe");
    assert_eq!(collector.samples_len(), 90);
    assert_eq!(collector.buffered_rows(&key), 0);
    assert_eq!(collector.budget().reserved_outstanding_bytes(), 0);
    let expected_wire = REQUEST_WIRE_BYTES
        + FRAMING_WIRE_BYTES
        + 80 * 104
        + REQUEST_WIRE_BYTES
        + FRAMING_WIRE_BYTES
        + 10 * 104
        + REQUEST_WIRE_BYTES
        + FRAMING_WIRE_BYTES;
    assert_eq!(collector.budget().total_actual_bytes(), expected_wire);
    let message = collector
        .completions()
        .iter()
        .rev()
        .find(|message| matches!(message.result, CollectorOutcome::SnapshotComplete { .. }))
        .expect("snapshot completion");
    match &message.result {
        CollectorOutcome::SnapshotComplete { rows } => assert_eq!(rows.len(), 90),
        other => panic!("unexpected completion {other:?}"),
    }
    assert_eq!(message.actual_wire_bytes, expected_wire);
    assert_eq!(message.generation, collector.peer_generation(&key).unwrap());

    // Stale generation mid-pagination restarts from offset 0 without mixing rows.
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();
    let old_rows: Vec<MeshEdgeStatWire> = (0..90)
        .map(|idx| row(idx, 1, 1, 100))
        .collect();
    let key = setup_peer(
        &mut collector,
        &mut transport,
        target(5, 1, (5, 6)).with_page_records(80),
        FixtureScript::r9ms(&old_rows),
        0,
    );
    transport.bump_generation(&key, 1, 1);
    collector.schedule_due(0);
    assert_eq!(collector.dispatch_queued(&mut transport, 0), 1);
    collector.poll_in_flight(&mut transport, 0);
    assert_eq!(collector.buffered_rows(&key), 80);
    assert_eq!(collector.stats.stale_snapshot_retries, 0);
    // Rows and snapshot token change before the next page is fetched.
    let new_rows: Vec<MeshEdgeStatWire> = (0..85)
        .map(|idx| row(100 + idx, 2, 7, 200))
        .collect();
    transport.set_script(key.clone(), FixtureScript::r9ms(&new_rows));
    transport.bump_generation(&key, 2, 3);
    collector.schedule_due(0);
    assert_eq!(collector.dispatch_queued(&mut transport, 0), 1);
    collector.poll_in_flight(&mut transport, 0);
    assert_eq!(collector.stats.stale_snapshot_retries, 1);
    assert_eq!(collector.buffered_rows(&key), 0, "partial old snapshot discarded");
    assert_eq!(collector.samples_len(), 0);
    for _ in 0..12 {
        collector.step(&mut transport, 0);
        if collector.stats.snapshots_completed == 1 {
            break;
        }
    }
    assert_eq!(collector.stats.snapshots_completed, 1);
    assert_eq!(collector.samples_len(), 85);
    assert!(collector.samples().keys().all(|edge| edge.reporter_node_id == 5 && edge.conv_id >= 100));
    let completion = collector
        .completions()
        .iter()
        .rev()
        .find(|message| matches!(message.result, CollectorOutcome::SnapshotComplete { .. }))
        .expect("restarted completion");
    match &completion.result {
        CollectorOutcome::SnapshotComplete { rows } => {
            assert_eq!(rows.len(), 85);
            assert!(rows.iter().all(|row| row.drop_count == 7 && row.policy_seq == 200));
        }
        other => panic!("unexpected completion {other:?}"),
    }
}

#[test]
fn independent_drop_histories_multi_conv_reciprocal_reporters_and_pruning() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();

    // One reporter, two conversations/links with independent baselines and policy seq.
    let key = setup_peer(
        &mut collector,
        &mut transport,
        target(1, 7, (1, 2)),
        FixtureScript::r9ms(&[row(10, 21, 1, 100), row(20, 22, 5, 200)]),
        0,
    );
    run_until_snapshot(&mut collector, &mut transport, &key, 0);
    assert_eq!(collector.samples_len(), 2);
    let edge_a = EdgeKey::new(1, 10, 1, 2);
    let edge_b = EdgeKey::new(1, 20, 1, 2);
    assert!(collector.sample(&edge_a).is_some());
    assert!(collector.sample(&edge_b).is_some());
    assert_eq!(collector.sample(&edge_a).unwrap().prev_drop_count, None);
    assert_eq!(collector.sample(&edge_b).unwrap().prev_drop_count, None);
    assert_eq!(collector.baseline(1, 10).unwrap().last_drop_count, Some(1));
    assert_eq!(collector.baseline(1, 10).unwrap().last_policy_seq, Some(100));
    assert_eq!(collector.baseline(1, 20).unwrap().last_drop_count, Some(5));
    assert_eq!(collector.baseline(1, 20).unwrap().last_policy_seq, Some(200));
    assert_eq!(collector.reporter_policy_seq(1), Some(200));
    assert_eq!(collector.history_len(1, 10), 1);
    assert_eq!(collector.history_len(1, 20), 1);

    transport.set_script(
        key.clone(),
        FixtureScript::r9ms(&[row(10, 21, 2, 101), row(20, 22, 9, 201)]),
    );
    let due = collector.next_due_ms(&key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &key, due);
    let sample_a = collector.sample(&edge_a).unwrap();
    let sample_b = collector.sample(&edge_b).unwrap();
    assert_eq!(sample_a.prev_drop_count, Some(1));
    assert_eq!(sample_a.sample.drop_count, 2);
    assert_eq!(sample_b.prev_drop_count, Some(5));
    assert_eq!(sample_b.sample.drop_count, 9);
    assert_ne!(sample_a.prev_drop_count, sample_b.prev_drop_count);
    assert_eq!(collector.baseline(1, 10).unwrap().last_drop_count, Some(2));
    assert_eq!(collector.baseline(1, 20).unwrap().last_drop_count, Some(9));
    assert_eq!(collector.baseline(1, 10).unwrap().last_policy_seq, Some(101));
    assert_eq!(collector.baseline(1, 20).unwrap().last_policy_seq, Some(201));
    assert_eq!(collector.history_len(1, 10), 2);
    assert_eq!(collector.history_len(1, 20), 2);
    assert_eq!(collector.history_point(1, 20).unwrap().drop_count, 9);
    assert_eq!(collector.reporter_policy_seq(1), Some(201));

    // A complete successful table prunes stale reporter samples.
    transport.set_script(key.clone(), FixtureScript::r9ms(&[row(10, 21, 3, 102)]));
    let due = collector.next_due_ms(&key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &key, due);
    assert_eq!(collector.samples_len(), 1);
    assert!(collector.sample(&edge_a).is_some());
    assert!(collector.sample(&edge_b).is_none(), "stale reporter row pruned");

    // Reciprocal reporters on the same endpoints retain distinct edge identities.
    setup_peer(
        &mut collector,
        &mut transport,
        target(2, 1, (1, 2)),
        FixtureScript::r9ms(&[row(1, 1, 4, 300)]),
        1000,
    );
    setup_peer(
        &mut collector,
        &mut transport,
        target(3, 1, (1, 2)),
        FixtureScript::r9ms(&[row(1, 1, 7, 400)]),
        1000,
    );
    for _ in 0..8 {
        collector.step(&mut transport, 1000);
        if collector.baseline(2, 1).is_some() && collector.baseline(3, 1).is_some() {
            break;
        }
    }
    let reciprocal_r2 = EdgeKey::new(2, 1, 1, 2);
    let reciprocal_r3 = EdgeKey::new(3, 1, 1, 2);
    assert_eq!(collector.sample(&reciprocal_r2).unwrap().sample.drop_count, 4);
    assert_eq!(collector.sample(&reciprocal_r3).unwrap().sample.drop_count, 7);
    assert_eq!(collector.baseline(2, 1).unwrap().last_drop_count, Some(4));
    assert_eq!(collector.baseline(3, 1).unwrap().last_drop_count, Some(7));
    assert_eq!(collector.reporter_policy_seq(2), Some(300));
    assert_eq!(collector.reporter_policy_seq(3), Some(400));
    // Reciprocal report did not overwrite the first reporter's sample.
    assert_eq!(collector.sample(&edge_a).unwrap().sample.drop_count, 3);
}

#[test]
fn per_target_denial_immunity_and_authenticated_revalidation() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();

    let target_a = target(1, 1, (1, 2)).with_identity(11, 1001, 5);
    let target_b = target(2, 1, (2, 3)).with_identity(22, 2002, 9);
    let mut deny_a = FixtureScript::r9ms(&[row(1, 2, 0, 5)]);
    deny_a.deny = true;
    let key_a = setup_peer(&mut collector, &mut transport, target_a, deny_a, 0);
    let key_b = setup_peer(
        &mut collector,
        &mut transport,
        target_b,
        FixtureScript::r9ms(&[row(1, 3, 0, 9)]),
        0,
    );
    for _ in 0..8 {
        collector.step(&mut transport, 0);
    }
    assert!(collector.is_denied(&key_a));
    assert!(!collector.is_denied(&key_b));
    assert!(collector.sample(&EdgeKey::new(1, 1, 1, 2)).is_none());
    assert!(collector.sample(&EdgeKey::new(2, 1, 2, 3)).is_some());
    let submitted_after_deny = collector.stats.probes_submitted;

    // Unrelated target's authenticated policy change cannot re-enable A.
    collector
        .on_authenticated_policy_change(&mut transport, &key_b, 2002, 22, 10, 500)
        .expect("authenticated B policy change");
    assert!(collector.is_denied(&key_a), "A stays denied after B policy change");
    for now in [500u64, 1000, 1500] {
        collector.step(&mut transport, now);
    }
    assert!(!collector.in_flight(&key_a));
    // B was revalidated and has a fresh eventual completion; A never submitted.
    assert!(collector.stats.probes_submitted >= submitted_after_deny);

    // Wrong principal/provider notification is rejected fail-closed.
    assert_eq!(
        collector.on_authenticated_policy_change(&mut transport, &key_a, 9999, 11, 6, 2000),
        Err(CollectorError::UnauthenticatedPolicyChange)
    );
    assert!(collector.is_denied(&key_a));

    // A's own authenticated policy change revalidates it.
    transport.script_mut(&key_a).expect("script").deny = false;
    collector
        .on_authenticated_policy_change(&mut transport, &key_a, 1001, 11, 6, 2000)
        .expect("authenticated A policy change");
    assert!(!collector.is_denied(&key_a));
    assert_eq!(collector.next_due_ms(&key_a), Some(2000));
    run_until_snapshot(&mut collector, &mut transport, &key_a, 2000);
    assert!(collector.sample(&EdgeKey::new(1, 1, 1, 2)).is_some());

    // Explicit operator refresh also revalidates a denied target.
    transport.script_mut(&key_a).expect("script").deny = true;
    let due = collector.next_due_ms(&key_a).unwrap();
    collector.step(&mut transport, due);
    collector.step(&mut transport, due);
    assert!(collector.is_denied(&key_a));
    transport.script_mut(&key_a).expect("script").deny = false;
    collector.operator_refresh(&mut transport, &key_a, due + 100).expect("operator refresh");
    assert!(!collector.is_denied(&key_a));
    run_until_snapshot(&mut collector, &mut transport, &key_a, due + 100);
}

#[test]
fn dynamic_add_remove_queued_invalidation_and_active_cancel_zero_emissions() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();

    // Queued work is generation-checked and invalidated on removal.
    let removed_peer = target(1, 1, (1, 2));
    let removed_key = setup_peer(
        &mut collector,
        &mut transport,
        removed_peer,
        FixtureScript::r9ms(&[row(1, 2, 0, 1)]),
        0,
    );
    collector.schedule_due(0);
    assert_eq!(collector.queued_len(), 1);
    assert_eq!(collector.queued_generations().len(), 1);
    assert!(collector.remove_peer(&mut transport, &removed_key, 0));
    assert_eq!(collector.queued_len(), 0);
    assert!(collector.stats.stale_queue_drops >= 1);
    assert_eq!(collector.dispatch_queued(&mut transport, 0), 0);
    assert_eq!(transport.active_ops(), 0);
    assert!(transport.ledger().is_empty(), "invalidated queued work emits nothing");

    // Quiescence invalidates queued work before dispatch.
    let queued_peer = target(2, 1, (2, 3));
    let queued_key = setup_peer(
        &mut collector,
        &mut transport,
        queued_peer,
        FixtureScript::r9ms(&[row(1, 3, 0, 1)]),
        0,
    );
    collector.schedule_due(0);
    assert_eq!(collector.queued_len(), 1);
    collector.set_quiesced(&mut transport, 0, true);
    assert_eq!(collector.queued_len(), 0);
    assert_eq!(collector.dispatch_queued(&mut transport, 0), 0);
    assert_eq!(transport.active_ops(), 0);
    assert!(collector.queued_generations().is_empty());
    assert_eq!(queued_key.reporter_node_id, 2);
    collector.set_quiesced(&mut transport, 0, false);
    assert!(collector.remove_peer(&mut transport, &queued_key, 0));

    // Active in-flight cancellation on quiescence: ack <=250 ms, separate
    // pre-ack/teardown accounting, zero telemetry emissions from ack onward.
    let mut pending_script = FixtureScript::r9ms(&[row(1, 4, 0, 1)]);
    pending_script.pending_ms = 10_000;
    pending_script.retransmit_every_ms = 100;
    let active_key = setup_peer(
        &mut collector,
        &mut transport,
        target(3, 1, (3, 4)),
        pending_script,
        0,
    );
    collector.step(&mut transport, 0);
    assert!(collector.in_flight(&active_key));
    transport.advance_time(100);
    assert!(
        transport
            .ledger()
            .iter()
            .any(|packet| packet.at_ms == 100 && packet.bytes == 0)
    );
    collector.step(&mut transport, 150);
    assert!(collector.in_flight(&active_key));
    let requests_before_cancel = transport
        .ledger()
        .iter()
        .filter(|packet| packet.kind == meshviz::collector::FixturePacketKind::Request)
        .count();
    collector.set_quiesced(&mut transport, 150, true);
    assert!(!collector.in_flight(&active_key));
    assert_eq!(transport.active_ops(), 0);
    assert_eq!(collector.stats.cancellations, 1);
    let log: CancellationLog = collector.cancellation_log().back().expect("cancel log").clone();
    assert_eq!(log.requested_at_ms, 150);
    assert!(
        log.acknowledged_at_ms.saturating_sub(log.requested_at_ms)
            <= CANCEL_ACK_DEADLINE_MS,
        "ack must complete within 250 ms"
    );
    assert!(log.pre_ack_wire_bytes > 0, "pre-ack packets are logged");
    assert!(log.teardown_close_bytes > 0, "teardown close bytes logged separately");
    assert_eq!(log.emissions_after_ack, 0);
    assert_eq!(log.reason, meshviz::collector::CancelReason::Quiesce);
    assert_eq!(collector.stats.pre_ack_cancel_bytes, log.pre_ack_wire_bytes);
    assert_eq!(collector.stats.teardown_close_bytes, log.teardown_close_bytes);
    let ack_ms = log.acknowledged_at_ms;
    // Advance idle/timer time and run collector steps while quiesced.
    transport.advance_time(1000);
    collector.step(&mut transport, 1000);
    collector.step(&mut transport, 5000);
    assert_eq!(
        transport.telemetry_emissions_after_ms(ack_ms),
        0,
        "zero telemetry requests/replies/retransmissions/timers from ack onward"
    );
    assert_eq!(
        transport.teardown_close_bytes_after_ms(ack_ms),
        log.teardown_close_bytes,
        "teardown close frame is logged separately"
    );
    assert_eq!(
        transport
            .ledger()
            .iter()
            .filter(|packet| packet.kind == meshviz::collector::FixturePacketKind::Request)
            .count(),
        requests_before_cancel,
        "quiescence emits no new requests"
    );
    assert_eq!(collector.queued_len(), 0);

    // Manual pause cancels active work separately and resumes only on demand.
    collector.set_quiesced(&mut transport, 5000, false);
    collector.set_manual_pause(&mut transport, 5000, true);
    assert!(collector.budget().is_paused());
    collector.step(&mut transport, 6000);
    assert_eq!(collector.queued_len(), 0);
    collector.set_manual_pause(&mut transport, 6000, false);
    assert!(!collector.budget().is_paused());
    let due = collector.next_due_ms(&active_key).unwrap();
    assert_eq!(due, 6000);
    collector.step(&mut transport, 6000);
    assert!(collector.in_flight(&active_key));

    // Active removal cancels the in-flight operation with acknowledgement.
    let cancellations_before = collector.stats.cancellations;
    assert!(collector.remove_peer(&mut transport, &active_key, 6100));
    assert_eq!(collector.stats.cancellations, cancellations_before + 1);
    assert_eq!(transport.active_ops(), 0);
    let removal_log = collector.cancellation_log().back().expect("removal log").clone();
    assert_eq!(removal_log.reason, meshviz::collector::CancelReason::Removal);
    assert!(removal_log.acknowledged_at_ms <= 6100 + CANCEL_ACK_DEADLINE_MS);
    transport.advance_time(8000);
    collector.step(&mut transport, 8000);
    assert_eq!(transport.telemetry_emissions_after_ms(removal_log.acknowledged_at_ms), 0);
}

#[test]
fn bounded_state_channels_history_and_cancel_log() {
    let mut collector = Collector::with_budget(high_budget());
    // Peer table is capped.
    for idx in 0..MAX_PEERS as u32 {
        collector
            .add_peer(
                target(100 + idx, 1, (100 + idx, 200 + idx)),
                idx as u64,
            )
            .expect("peer within cap");
    }
    assert_eq!(collector.peer_count(), MAX_PEERS);
    assert_eq!(
        collector.add_peer(target(999, 1, (1, 2)), 0),
        Err(CollectorError::PeerLimit)
    );

    // Use a fresh collector for history/completion cap checks.
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();
    let key = setup_peer(
        &mut collector,
        &mut transport,
        target(1, 1, (1, 2)),
        FixtureScript::r9ms(&[row(1, 2, 0, 1)]),
        0,
    );
    let mut now = 0u64;
    for _ in 0..(MAX_COMPLETIONS + 6) {
        run_until_snapshot(&mut collector, &mut transport, &key, now);
        now += DEFAULT_POLL_INTERVAL_MS;
    }
    assert!(collector.completions_len() <= MAX_COMPLETIONS);
    assert_eq!(collector.completions_len(), MAX_COMPLETIONS);
    assert_eq!(collector.history_len(1, 1), MAX_HISTORY_SAMPLES);
    assert!(collector.samples_len() <= MAX_SAMPLES);
    assert!(collector.queued_len() <= MAX_QUEUED_WORK);
    assert!(collector.denied_len() <= MAX_DENIED_ENTRIES);
    assert!(collector.cancellation_log_len() <= MAX_CANCEL_LOG);
    assert!(transport.ledger().len() <= transport.ledger_cap);
    assert_eq!(collector.budget().active_reservations(), 0);
    let _ = key;

    // Cancellation log is bounded as well.
    let mut cancel_collector = Collector::with_budget(high_budget());
    let mut cancel_transport = FixtureTransport::new();
    for idx in 0..(MAX_CANCEL_LOG + 8) {
        let mut script = FixtureScript::r9ms(&[row(1, 2, 0, 1)]);
        script.pending_ms = 10_000;
        let peer = target(50 + idx as u32, 1, (1, 2));
        let key = peer.key();
        cancel_transport.set_script(key.clone(), script);
        cancel_collector.add_peer(peer, 0).expect("add");
        cancel_collector.schedule_due(0);
        cancel_collector.dispatch_queued(&mut cancel_transport, 0);
        assert!(cancel_collector.remove_peer(&mut cancel_transport, &key, 1));
        assert!(cancel_collector.cancellation_log_len() <= MAX_CANCEL_LOG);
    }
    assert_eq!(cancel_collector.cancellation_log_len(), MAX_CANCEL_LOG);
}

#[test]
fn r9cf_pagination_generation_discard_and_equivalent_q8_anchor() {
    let mut collector = Collector::with_budget(high_budget());
    let mut transport = FixtureTransport::new();
    let make_record = |generation: u64, drop_total: u64, srtt: u32| CoherentFeedbackRecord {
        conv_id: 1,
        window_ms: 960,
        peer_node_id: [9; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        policy_seq: 4_294_967_300,
        feedback_tick: 1000,
        published_generation: generation,
        window_start_ms: 63_040,
        window_end_ms: 64_000,
        srtt_us: srtt,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 2048,
        prev_drop_count: (drop_total.saturating_sub(1)) as u32,
        window_drop_count: 1,
        total_auth_drops: drop_total,
        total_security_rejects: 0,
        base_fp10: [1024, 665, 256, 51],
        elastic_fp10: [1024, 665, 256, 51],
        flags: CoherentFlags::HEAVY_CONGESTION | CoherentFlags::SHAPING_ACTIVE,
        ..CoherentFeedbackRecord::default()
    };
    let initial = make_record(9, 3, 400);
    let key = setup_peer(
        &mut collector,
        &mut transport,
        target(7, 1, (7, 8)).with_format(RecordFormat::R9cf),
        FixtureScript::r9cf(&[initial.clone()]),
        0,
    );
    run_until_snapshot(&mut collector, &mut transport, &key, 0);
    let edge = EdgeKey::new(7, 1, 7, 8);
    let sample = collector.sample(&edge).expect("coherent sample");
    assert_eq!(sample.sample.feedback_scale_q8, encode_anon_q8(51));
    assert_eq!(sample.policy_seq, 4_294_967_300);
    assert_eq!(sample.sample.drop_count, 3);
    assert!(sample.record_is_r9cf());
    assert_eq!(collector.baseline(7, 1).unwrap().last_feedback_generation, Some(9));

    // Older/duplicate published generation is discarded, never overwriting.
    let older = make_record(9, 99, 900);
    transport.set_script(key.clone(), FixtureScript::r9cf(&[older]));
    let due = collector.next_due_ms(&key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &key, due);
    assert_eq!(
        collector.sample(&edge).unwrap().sample.drop_count,
        3,
        "older generation discarded"
    );
    assert_eq!(collector.baseline(7, 1).unwrap().discarded_stale_generations, 1);
    let newer = make_record(10, 4, 900);
    transport.set_script(key.clone(), FixtureScript::r9cf(&[newer]));
    let due = collector.next_due_ms(&key).unwrap();
    run_until_snapshot(&mut collector, &mut transport, &key, due);
    assert_eq!(collector.sample(&edge).unwrap().sample.drop_count, 4);
    assert_eq!(collector.baseline(7, 1).unwrap().last_feedback_generation, Some(10));
    assert!(matches!(
        collector.sample(&edge).unwrap().provenance,
        LayoutProvenance::Synchronized | LayoutProvenance::ConservativeAnchor
    ));
}

trait RecordIsR9cf {
    fn record_is_r9cf(&self) -> bool;
}

impl RecordIsR9cf for meshviz::collector::CollectedSample {
    fn record_is_r9cf(&self) -> bool {
        matches!(self.record, meshviz::collector::TelemetryRecord::R9cf(_))
    }
}
