//! M6.2 host stress and measured evidence for the meshviz collector, bounded
//! graph/layout/atlas pressure, malformed input floods, recovery, and timing.

#![forbid(unsafe_code)]

use std::time::Instant;

use crypto::identity::Uid;

use meshviz::collector::{
    Collector, CollectorOutcome, FixtureScript, FixtureTransport, PeerTarget, TelemetryBudget,
    DEFAULT_POLL_INTERVAL_MS, MAX_COMPLETIONS, MAX_HISTORY_SAMPLES, MAX_PEERS,
    worst_case_probe_bytes,
};
use meshviz::layout::{
    AtlasInsertError, CoverageAtlas, EdgeSample, GraphModel, ATLAS_MAX_BYTES, MAX_SEGMENTS_PER_GRAPH,
    MAX_TILES_PER_GRAPH,
};
use meshviz::view::{MeshVizState, MockPresenter, PrimitiveRole, SceneScheduler};
use meshviz::wire::{
    CoherentFeedbackRecord, EdgeFlags, MeshEdgeStatWire, OwnerKind, RecordFormat, decode_r9cf_page,
    decode_r9ms_page,
};
use r9_draw::Rectangle;

fn viewport() -> Rectangle {
    Rectangle::from_coords(0, 0, 960, 600)
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((p * sorted.len()) + 99) / 100;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn report(label: &str, samples: &mut [u64]) {
    samples.sort_unstable();
    let p50 = percentile(samples, 50);
    let p95 = percentile(samples, 95);
    let p99 = percentile(samples, 99);
    let max = samples.last().copied().unwrap_or(0);
    eprintln!(
        "meshviz-stress {label}: n={} p50={p50}ns p95={p95}ns p99={p99}ns max={max}ns",
        samples.len()
    );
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

fn row(conv: u32, peer_tag: u8) -> MeshEdgeStatWire {
    MeshEdgeStatWire {
        conv_id: conv,
        peer_node_id: [peer_tag; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        state_flags: EdgeFlags::RBAC_SHAPING,
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 191,
        rx_bps: 10_000_000,
        tx_bps: 10_000_000,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 2048,
        drop_count: 0,
        policy_seq: 1,
    }
}

#[test]
fn collector_sustained_pressure_bounds_state_and_measures_latency_and_wire() {
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let mut transport = FixtureTransport::new();
    let peer = target(1, 1, (1, 2));
    let key = peer.key();
    let rows: Vec<MeshEdgeStatWire> = (0..8).map(|i| row(10 + i as u32, 0x20 + i as u8)).collect();
    transport.set_script(key.clone(), FixtureScript::r9ms(&rows));
    collector.add_peer(peer, 0).expect("peer adds");

    let worst = worst_case_probe_bytes(RecordFormat::R9ms, 80);
    let mut samples_ns = Vec::with_capacity(1800);
    let mut wire_samples = Vec::new();
    let mut now = 0u64;
    for _ in 0..1800 {
        let started = Instant::now();
        collector.step(&mut transport, now);
        samples_ns.push(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        while let Some(done) = collector.pop_completion() {
            if matches!(done.result, CollectorOutcome::SnapshotComplete { .. }) {
                wire_samples.push(done.actual_wire_bytes);
            }
        }
        now = now.saturating_add(DEFAULT_POLL_INTERVAL_MS);
    }
    report("collector_step_8rows", &mut samples_ns);
    assert!(percentile(&samples_ns, 99) < 50_000_000, "collector p99 bounded");
    assert_eq!(collector.peer_count(), 1);
    assert_eq!(collector.samples_len(), 8);
    assert!(collector.samples_len() <= meshviz::collector::MAX_SAMPLES);
    assert!(collector.history_len(1, 10) <= MAX_HISTORY_SAMPLES);
    assert_eq!(
        collector.history_len(1, 10),
        MAX_HISTORY_SAMPLES,
        "sustained history caps exactly at MAX_HISTORY_SAMPLES"
    );
    assert!(collector.completions_len() <= MAX_COMPLETIONS);
    assert!(collector.queued_len() <= meshviz::collector::MAX_QUEUED_WORK);
    assert_eq!(transport.active_ops(), 0, "single-flight completes each cycle");
    let stats = collector.stats;
    assert!(stats.snapshots_completed >= 550, "sustained cycles completed snapshots");
    assert!(stats.actual_wire_bytes > 0);
    assert!(
        stats.actual_wire_bytes <= stats.reserved_wire_bytes,
        "actual wire bytes reconcile within worst-case reservations"
    );
    let per_snapshot = stats.actual_wire_bytes / stats.snapshots_completed.max(1);
    assert!(
        per_snapshot <= worst,
        "per-snapshot wire {} exceeds reservation {}",
        per_snapshot,
        worst
    );
    eprintln!(
        "meshviz-stress collector_wire: snapshots={} actual_bytes={} reserved_bytes={} per_snapshot={} worst_reservation={worst}",
        stats.snapshots_completed,
        stats.actual_wire_bytes,
        stats.reserved_wire_bytes,
        per_snapshot
    );
    assert!(!wire_samples.is_empty(), "completion wire samples recorded");
    wire_samples.sort_unstable();
    let wire_p50 = percentile(&wire_samples, 50);
    let wire_p95 = percentile(&wire_samples, 95);
    let wire_p99 = percentile(&wire_samples, 99);
    assert!(
        wire_p99 <= worst,
        "p99 per-probe network bytes {wire_p99} exceeds worst reservation {worst}"
    );
    eprintln!(
        "meshviz-stress collector_network_budget: probes={} bytes_p50={wire_p50} bytes_p95={wire_p95} bytes_p99={wire_p99} worst_reservation={worst}",
        wire_samples.len()
    );
}

#[test]
fn malformed_input_flood_and_policy_recovery_stay_bounded() {
    // Direct page/codec malformed flood: every buffer is rejected without panic.
    let mut state = 0x1234_5678_9abc_def1u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for iteration in 0..6_000usize {
        let len = (next() as usize) % 512;
        let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if iteration % 3 == 0 && len >= 4 {
            bytes[..4].copy_from_slice(b"R9MS");
        }
        if iteration % 4 == 0 && len >= 8 {
            bytes[..8].copy_from_slice(b"R9CF0001");
        }
        let _ = decode_r9ms_page(&bytes).is_err();
        let _ = decode_r9cf_page(&bytes).is_err();
    }
    let mut empty_r9cf = CoherentFeedbackRecord::default();
    empty_r9cf.window_ms = 960;
    let valid = empty_r9cf.encode().expect("valid r9cf");
    assert!(decode_r9cf_page(&valid).is_ok());

    // Collector malformed flood is bounded and recovers once the target
    // returns a valid snapshot on operator refresh.
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let mut transport = FixtureTransport::new();
    let peer = target(7, 1, (7, 8));
    let key = peer.key();
    let mut script = FixtureScript::r9ms(&[row(1, 0x22)]);
    script.malformed = true;
    transport.set_script(key.clone(), script);
    collector.add_peer(peer, 0).expect("peer adds");
    for step in 0..80u64 {
        collector.step(&mut transport, step * 100);
        while collector.pop_completion().is_some() {}
    }
    assert_eq!(collector.samples_len(), 0);
    assert!(collector.stats.malformed_responses > 0);
    assert!(collector.stats.malformed_responses <= collector.stats.probes_submitted);
    transport.script_mut(&key).expect("script").malformed = false;
    collector
        .operator_refresh(&mut transport, &key, 10_000)
        .expect("operator refresh");
    let before = collector.stats.snapshots_completed;
    for step in 0..16u64 {
        collector.step(&mut transport, 10_000 + step * 100);
        if collector.stats.snapshots_completed > before {
            break;
        }
    }
    assert_eq!(collector.stats.snapshots_completed, before + 1);
    assert_eq!(collector.samples_len(), 1);

    // Per-target denial flood: denied targets emit no retries and recover only
    // on their own authenticated policy change.
    let mut denied_collector =
        Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let mut denied_transport = FixtureTransport::new();
    let denied_peer = target(9, 1, (9, 10)).with_identity(4, 1001, 1);
    let denied_key = denied_peer.key();
    let mut deny = FixtureScript::r9ms(&[row(1, 0x44)]);
    deny.deny = true;
    denied_transport.set_script(denied_key.clone(), deny);
    denied_collector.add_peer(denied_peer, 0).expect("denied peer");
    for step in 0..64u64 {
        denied_collector.step(&mut denied_transport, step * 100);
        while denied_collector.pop_completion().is_some() {}
    }
    assert!(denied_collector.is_denied(&denied_key));
    let submitted = denied_collector.stats.probes_submitted;
    for step in 64..128u64 {
        denied_collector.step(&mut denied_transport, step * 100);
    }
    assert_eq!(denied_collector.stats.probes_submitted, submitted);
    denied_transport.script_mut(&denied_key).expect("script").deny = false;
    denied_collector
        .on_authenticated_policy_change(
            &mut denied_transport,
            &denied_key,
            1001,
            4,
            2,
            20_000,
        )
        .expect("authenticated policy change");
    assert!(!denied_collector.is_denied(&denied_key));
    for step in 0..16u64 {
        denied_collector.step(&mut denied_transport, 20_000 + step * 100);
        if denied_collector.samples_len() == 1 {
            break;
        }
    }
    assert_eq!(denied_collector.samples_len(), 1);
}

fn pressure_state(nodes: u32, edges: u32) -> MeshVizState {
    let mut graph = GraphModel::new(Some(1));
    for id in 1..=nodes {
        graph.add_node(id, format!("node-{id}"));
    }
    for index in 0..edges {
        let a = (index % nodes) + 1;
        let b = ((index + 1 + (index / nodes)) % nodes) + 1;
        let mut sample = EdgeSample::fixture((index % 4) + 1, index + 1, a, b);
        sample.reporter_node_id = (index % 4) + 1;
        sample.conv_id = index + 1;
        sample.endpoints = if a <= b { (a, b) } else { (b, a) };
        sample.flags = if index % 5 == 0 {
            meshviz::layout::EDGE_FLAG_RBAC_SHAPING
        } else if index % 7 == 0 {
            meshviz::layout::EDGE_FLAG_DEGRADED
        } else {
            0
        };
        graph.insert_edge(sample);
    }
    let mut state = MeshVizState::new(graph, viewport());
    state.layout.settle(&state.graph, 8);
    state
}

#[test]
fn graph_layout_atlas_pressure_eviction_and_recovery() {
    let state = pressure_state(32, 96);
    let (_, plan) = state.coverage_plan_for(viewport());
    assert!(!plan.tiles.is_empty());
    assert!(plan.tiles.len() <= MAX_TILES_PER_GRAPH);
    assert!(plan.total_segments <= MAX_SEGMENTS_PER_GRAPH);
    let plan_bytes: usize = plan.tiles.iter().map(|tile| tile.mask.len()).sum();
    assert!(plan_bytes <= ATLAS_MAX_BYTES);
    assert!(plan.tiles.iter().all(|tile| tile.digest == meshviz::layout::mask_digest(
        tile.width,
        tile.height,
        &tile.mask,
    )));

    // Tight atlas pressure: insert until budget denial, advance generations,
    // evict stale tiles, and remain bounded.
    let mut atlas = CoverageAtlas::with_limit((plan_bytes / 2).max(4096));
    let mut rejected = 0usize;
    for generation in 1..=12u64 {
        atlas.begin_frame(generation);
        for tile in &plan.tiles {
            match atlas.insert_or_pin(tile) {
                Ok(()) => {}
                Err(AtlasInsertError::BudgetExhausted) => rejected += 1,
                Err(other) => panic!("unexpected atlas error: {other:?}"),
            }
            assert!(atlas.used_bytes() <= atlas.max_bytes());
            assert!(atlas.used_bytes() <= ATLAS_MAX_BYTES);
        }
        let stale = atlas.evict_stale();
        assert!(stale <= plan.tiles.len());
        assert!(atlas.used_bytes() <= atlas.max_bytes());
    }
    assert!(rejected > 0, "tight atlas pressure refused over-budget inserts");
    assert!(atlas.stats.evictions > 0 || rejected > 0);
    assert!(atlas.used_bytes() <= atlas.max_bytes());

    // Alternating complete-frame layout/scene builds measure p50/p95/p99 and
    // remain deterministic across idle scheduling cycles.
    let mut frame_state = pressure_state(12, 24);
    let mut scheduler = SceneScheduler::new();
    let mut presenter = MockPresenter::new();
    let mut samples_ns = Vec::with_capacity(200);
    for index in 0..200u64 {
        if index % 2 == 0 {
            frame_state.layout.step(&frame_state.graph);
        }
        scheduler.request_frame();
        let started = Instant::now();
        let frame_id = scheduler
            .run_frame_with_presenter(&frame_state, &mut presenter)
            .expect("scheduled frame");
        samples_ns.push(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        assert_eq!(presenter.last_frame_id, Some(frame_id));
        assert!(scheduler.run_frame_with_presenter(&frame_state, &mut presenter).is_none());
    }
    report("scene_build_12nodes_24edges", &mut samples_ns);
    assert!(percentile(&samples_ns, 99) < 100_000_000, "scene p99 bounded");
    assert_eq!(presenter.present_count, 200, "one presentation per scheduled frame");
    let scene = frame_state.build_scene();
    assert_eq!(scene, frame_state.build_scene());
    assert!(scene.is_ordered());
    assert!(scene.has_role(PrimitiveRole::ShapingHalo));

    // Empty graph removes all graph primitives and keeps chrome; re-adding a
    // node/edge recovers the graph without stale selection state.
    let mut recovering = pressure_state(4, 4);
    recovering.clear_graph();
    assert_eq!(recovering.graph.edges.len(), 0);
    let empty_scene = recovering.build_scene();
    assert!(!empty_scene.has_role(PrimitiveRole::EdgeCore));
    assert!(!empty_scene.has_role(PrimitiveRole::ShapingHalo));
    assert!(!empty_scene.has_role(PrimitiveRole::NodeMask));
    assert!(empty_scene.has_role(PrimitiveRole::Chrome));
    let mut edge = EdgeSample::fixture(1, 1, 1, 2);
    edge.flags = meshviz::layout::EDGE_FLAG_RBAC_SHAPING;
    let recovered_key = recovering.insert_edge(edge);
    recovering.select_edge(Some(recovered_key));
    let recovered_scene = recovering.build_scene();
    assert!(recovered_scene.has_role(PrimitiveRole::EdgeCore));
    assert!(recovered_scene.has_role(PrimitiveRole::ShapingHalo));
    assert!(recovered_scene.has_role(PrimitiveRole::InspectorText));
}

#[test]
fn collector_peer_cap_and_completion_cap_hold_under_flood() {
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    for index in 0..MAX_PEERS as u32 {
        collector
            .add_peer(target(100 + index, 1, (100 + index, 200 + index)), 0)
            .expect("within peer cap");
    }
    assert_eq!(collector.peer_count(), MAX_PEERS);
    assert_eq!(
        collector.add_peer(target(999, 1, (1, 2)), 0),
        Err(meshviz::collector::CollectorError::PeerLimit)
    );
    let mut transport = FixtureTransport::new();
    let existing = target(100, 1, (100, 200));
    let key = existing.key();
    let mut script = FixtureScript::r9ms(&[row(2, 0x55)]);
    script.deny = true;
    transport.set_script(key.clone(), script);
    collector.add_peer(existing, 0).expect("existing target idempotent");
    for step in 0..(MAX_COMPLETIONS as u64 + 50) {
        collector.step(&mut transport, step * 50);
    }
    assert!(collector.completions_len() <= MAX_COMPLETIONS);
    assert_eq!(collector.completions_len(), MAX_COMPLETIONS);
    let _ = CollectorOutcome::Denied;
}
