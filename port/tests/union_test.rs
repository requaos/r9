//! Union-mount and `MNT_MESH_SOFT` pins (DIST-06; plan 06-11).
//!
//! The coordinator is exercised with an injected `UnionProbe`, so the
//! priority/completion-order rules are pinned without real network threads;
//! the boxed TPHT store keeps the route cache in the same shape as the
//! frame-backed one.

use ds::rate_ring::RateRingSnapshot;
use ds::tpht::store::BoxedStore;
use port::dat::Qid;
use port::union::{
    ProbeAnswer, ROUTE_SCORE_COLD_SRTT_US, ROUTE_SCORE_DEGRADED_US,
    ROUTE_SCORE_DROP_PENALTY_US, ROUTE_SCORE_FLAG_DEGRADED, ROUTE_SCORE_FLAG_SHAPING,
    ROUTE_SCORE_SHAPING_PENALTY_US, UnionError, UnionLayer, UnionProbe, UnionTable,
    UNION_ROUTE_LEN, score_connection_cost_us,
};

type Table = UnionTable<BoxedStore<4>>;

fn qid(path: u64) -> Qid {
    Qid { path, vers: 0, typ: 0 }
}

struct ScriptedProbe {
    answers: Vec<ProbeAnswer>,
    seen: Vec<usize>,
    calls: usize,
}

impl ScriptedProbe {
    fn new(answers: Vec<ProbeAnswer>) -> ScriptedProbe {
        ScriptedProbe { answers, seen: Vec::new(), calls: 0 }
    }
}

impl UnionProbe for ScriptedProbe {
    fn probe(&mut self, _name: &[u8], layers: &[usize], _deadline_ms: u64) -> Vec<ProbeAnswer> {
        self.calls += 1;
        self.seen.extend_from_slice(layers);
        self.answers.clone()
    }
}

#[test]
fn union_route_entry_is_32_bytes_and_ages_out() {
    assert_eq!(core::mem::size_of::<port::union::UnionRouteEntry>(), 32);
    assert_eq!(UNION_ROUTE_LEN, 32);
    let layers = vec![UnionLayer::new(b"static", 1, false, false)];
    let table = Table::new(layers, 64).expect("the route table builds");
    let mut probe = ScriptedProbe::new(vec![ProbeAnswer { layer: 0, result: Ok(qid(42)) }]);
    assert_eq!(table.resolve(7, b"file", &mut probe, 0).expect("resolved").path, 42);
    assert!(table.cached(7, b"file"), "the route is committed");
    let mut evicted = 0;
    for _ in 0..5 {
        evicted += table.advance_clock(4);
    }
    assert_eq!(evicted, 1, "a route older than the 4-bit window leaves");
    assert!(!table.cached(7, b"file"));
}

#[test]
fn roaring_filter_skips_layers_that_cannot_match() {
    let mut a = UnionLayer::new(b"a", 1, false, false);
    a.publish(7, b"only-a");
    let mut b = UnionLayer::new(b"b", 2, false, false);
    b.publish(7, b"only-b");
    let table = Table::new(vec![a, b], 64).expect("table");
    let mut probe = ScriptedProbe::new(vec![ProbeAnswer { layer: 1, result: Ok(qid(99)) }]);
    assert_eq!(table.resolve(7, b"only-b", &mut probe, 0).expect("resolved").path, 99);
    assert_eq!(probe.seen, vec![1], "the non-matching layer is never probed");
}

#[test]
fn highest_priority_answer_wins_even_when_it_arrives_later() {
    let layers = vec![
        UnionLayer::new(b"low", 1, false, false),
        UnionLayer::new(b"high", 5, false, false),
    ];
    let table = Table::new(layers, 64).expect("table");
    let mut probe = ScriptedProbe::new(vec![
        ProbeAnswer { layer: 0, result: Ok(qid(10)) },
        ProbeAnswer { layer: 1, result: Ok(qid(20)) },
    ]);
    assert_eq!(table.resolve(1, b"x", &mut probe, 0).expect("resolved").path, 20);
}

#[test]
fn equal_priority_commits_the_earliest_answer() {
    let layers = vec![
        UnionLayer::new(b"a", 2, false, false),
        UnionLayer::new(b"b", 2, false, false),
        UnionLayer::new(b"c", 2, false, false),
    ];
    let table = Table::new(layers, 64).expect("table");
    let mut probe = ScriptedProbe::new(vec![
        ProbeAnswer { layer: 2, result: Ok(qid(30)) },
        ProbeAnswer { layer: 0, result: Ok(qid(10)) },
        ProbeAnswer { layer: 1, result: Ok(qid(20)) },
    ]);
    assert_eq!(
        table.resolve(1, b"x", &mut probe, 0).expect("resolved").path,
        30,
        "the earliest completion among equal priorities wins (D-11)"
    );
}

#[test]
fn soft_mount_timeout_degrades_then_keepalive_restores_it() {
    let layers = vec![
        UnionLayer::new(b"local", 2, false, false),
        UnionLayer::new(b"remote", 3, false, true),
    ];
    let table = Table::new(layers, 64).expect("table");
    let mut probe = ScriptedProbe::new(vec![
        ProbeAnswer { layer: 1, result: Err(UnionError::TimedOut) },
        ProbeAnswer { layer: 0, result: Ok(qid(1)) },
    ]);
    assert_eq!(table.resolve(1, b"x", &mut probe, 0).expect("local wins").path, 1);
    assert!(table.is_degraded(1), "the slow soft layer is marked degraded");

    let mut probe = ScriptedProbe::new(vec![ProbeAnswer { layer: 0, result: Ok(qid(1)) }]);
    assert_eq!(table.resolve(1, b"y", &mut probe, 0).expect("resolved").path, 1);
    assert_eq!(probe.seen, vec![0], "the degraded peer is bypassed");

    table.mark_healthy(1);
    assert!(!table.is_degraded(1), "keepalive recovery clears the mark");
}

#[test]
fn an_isolated_soft_mount_returns_a_clean_timeout_not_a_wedge() {
    let layers = vec![UnionLayer::new(b"remote", 3, false, true)];
    let table = Table::new(layers, 64).expect("table");
    let mut probe =
        ScriptedProbe::new(vec![ProbeAnswer { layer: 0, result: Err(UnionError::TimedOut) }]);
    assert_eq!(table.resolve(1, b"x", &mut probe, 0).err(), Some(UnionError::TimedOut));
    let mut probe = ScriptedProbe::new(Vec::new());
    assert_eq!(
        table.resolve(1, b"y", &mut probe, 0).err(),
        Some(UnionError::TimedOut),
        "a degraded-only union fails fast instead of probing"
    );
    assert_eq!(probe.calls, 0, "no probe reaches a fully degraded union");
}

#[test]
fn dynamic_layers_probe_without_a_published_filter() {
    let layers = vec![UnionLayer::new(b"/net", 1, true, false)];
    let table = Table::new(layers, 64).expect("table");
    let mut probe = ScriptedProbe::new(vec![ProbeAnswer { layer: 0, result: Ok(qid(5)) }]);
    assert_eq!(table.resolve(1, b"tcp", &mut probe, 0).expect("resolved").path, 5);
    assert_eq!(probe.seen, vec![0]);
}

#[test]
fn a_cached_route_avoids_the_probe_entirely() {
    let layers = vec![UnionLayer::new(b"a", 1, false, false)];
    let table = Table::new(layers, 64).expect("table");
    let mut first = ScriptedProbe::new(vec![ProbeAnswer { layer: 0, result: Ok(qid(8)) }]);
    table.resolve(1, b"x", &mut first, 0).expect("first");
    let mut second = ScriptedProbe::new(Vec::new());
    assert_eq!(table.resolve(1, b"x", &mut second, 0).expect("cached").path, 8);
    assert_eq!(second.calls, 0, "the route cache answers without a probe");
}


#[test]
fn route_cost_uses_cold_prior_headroom_recent_drops_and_normalized_flags() {
    let cold = RateRingSnapshot::default();
    assert_eq!(
        score_connection_cost_us(&cold, 512, 12_500_000),
        ROUTE_SCORE_COLD_SRTT_US + 40,
        "cold prior 1 ms plus 512 B at 12.5 Mbps"
    );

    let mut sampled = RateRingSnapshot {
        srtt_us: 2_000,
        rttvar_us: 250,
        rx_bytes_per_sec: 100_000_000,
        ..RateRingSnapshot::default()
    };
    let baseline = score_connection_cost_us(&sampled, 65_536, 12_500_000);
    sampled.inflight_bytes = 65_536;
    let loaded = score_connection_cost_us(&sampled, 65_536, 12_500_000);
    assert!(loaded > baseline, "inflight headroom increases serialization cost");

    let mut dropped = RateRingSnapshot { recent_auth_drops: 2, ..baseline_snapshot() };
    let penalized = score_connection_cost_us(&dropped, 512, 12_500_000);
    assert_eq!(
        penalized,
        baseline_of(512) + 2 * ROUTE_SCORE_DROP_PENALTY_US,
        "recent authenticated drops add a bounded penalty"
    );
    dropped.recent_auth_drops = 0;
    assert_eq!(
        score_connection_cost_us(&dropped, 512, 12_500_000),
        baseline_of(512),
        "old drops age out of the recent window and stop poisoning the route"
    );

    let shaped = RateRingSnapshot {
        flags: ROUTE_SCORE_FLAG_SHAPING,
        ..RateRingSnapshot::default()
    };
    assert_eq!(
        score_connection_cost_us(&shaped, 512, 12_500_000),
        ROUTE_SCORE_COLD_SRTT_US + 40 + ROUTE_SCORE_SHAPING_PENALTY_US
    );
    let degraded = RateRingSnapshot {
        flags: ROUTE_SCORE_FLAG_DEGRADED,
        ..RateRingSnapshot::default()
    };
    assert_eq!(score_connection_cost_us(&degraded, 512, 12_500_000), ROUTE_SCORE_DEGRADED_US);
}

fn baseline_snapshot() -> RateRingSnapshot {
    RateRingSnapshot::default()
}

fn baseline_of(bytes: u64) -> u64 {
    score_connection_cost_us(&RateRingSnapshot::default(), bytes, 12_500_000)
}
