#![forbid(unsafe_code)]

use ds::gcra::{
    ClassFeedbackScales, CachedFeedbackCell, CongestionRegime, FP10_MAX_ELASTIC, FP10_MIN_FLOOR,
    FP10_ONE, GcraMeter, RateDecision, compute_feedback_scales, encode_anon_q8,
};
use ds::rate_ring::RateRingSnapshot;

fn snap(srtt: u32, min_rtt: u32, rttvar: u32, inflight: u32) -> RateRingSnapshot {
    RateRingSnapshot {
        window_ms: 960,
        flags: 0,
        rx_bytes_per_sec: 10_000_000,
        tx_bytes_per_sec: 10_000_000,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: srtt,
        rttvar_us: rttvar,
        min_rtt_us: min_rtt,
        inflight_bytes: inflight,
        auth_drops_total: 0,
        recent_auth_drops: 0,
        security_rejects_total: 0,
    }
}

#[test]
fn q8_canonical_vectors_are_nearest_ties_up() {
    assert_eq!(encode_anon_q8(51), 13);
    assert_eq!(encode_anon_q8(154), 38);
    assert_eq!(encode_anon_q8(256), 64);
    assert_eq!(encode_anon_q8(768), 191);
    assert_eq!(encode_anon_q8(1024), 255);
    assert_eq!(encode_anon_q8(665), 166);
}

#[test]
fn feedback_curve_frozen_cases() {
    let unmoved = snap(400, 390, 20, 2048);
    let elastic = compute_feedback_scales(&unmoved, 0);
    assert_eq!(elastic.base_fp10, [1024; 4]);
    assert_eq!(elastic.elastic_fp10, [1024, 2048, 1536, 1024]);
    assert_eq!(elastic.regime, CongestionRegime::ElasticHeadroom);

    // 0.25 < J <= 0.35 must not silently grant elastic borrow.
    let gap = compute_feedback_scales(&snap(400, 390, 120, 2048), 0);
    assert_eq!(gap.elastic_fp10, [1024; 4]);
    assert_eq!(gap.regime, CongestionRegime::Nominal);

    let mild = compute_feedback_scales(&snap(600, 390, 20, 2048), 0);
    assert_eq!(mild.base_fp10[0], FP10_ONE as u16);
    assert_eq!(mild.base_fp10[1], FP10_ONE as u16);
    assert!(mild.base_fp10[2] < 900 && mild.base_fp10[2] >= 768);
    assert!(mild.base_fp10[3] < 400 && mild.base_fp10[3] >= 154);

    let heavy = compute_feedback_scales(&snap(950, 390, 20, 2048), 1);
    assert!(heavy.heavy_congestion);
    assert_eq!(heavy.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(heavy.regime, CongestionRegime::HeavyCongestion);

    // Authenticated drops force heavy even on a cold link.
    let cold_drop = compute_feedback_scales(&snap(0, 0, 0, 0), 1);
    assert!(cold_drop.heavy_congestion);
    assert_eq!(cold_drop.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(FP10_MAX_ELASTIC, 2048);
    assert_eq!(FP10_MIN_FLOOR, 51);
    assert_eq!(ClassFeedbackScales::nominal().base_fp10, [1024; 4]);
}

#[test]
fn gcra_wide_oversize_zero_and_unlimited() {
    let meter = GcraMeter::new();
    let rate = 1_048_576u64;
    let burst = 65_536u64;
    let max_pace = 20_000_000u64;
    assert_eq!(meter.charge(1_000_000_000, 0, rate, burst, max_pace), RateDecision::Allowed);
    assert_eq!(
        meter.charge(1_000_000_000, 65_536, rate, burst, max_pace),
        RateDecision::Allowed
    );
    match meter.charge(1_000_000_000, 16_384, rate, burst, max_pace) {
        RateDecision::Pace { wait_ns } => assert!(wait_ns > 0 && wait_ns <= max_pace),
        other => panic!("expected Pace, got {other:?}"),
    }
    match meter.charge(1_000_000_000, 65_536, rate, burst, max_pace) {
        RateDecision::Throttle { .. } => {}
        other => panic!("expected Throttle, got {other:?}"),
    }

    // Oversize at idle is rejected, never accidentally allowed.
    let big = GcraMeter::new();
    assert!(matches!(
        big.charge(1_000_000_000, 70_000, rate, burst, u64::MAX),
        RateDecision::Throttle { .. }
    ));
    // Zero rate/burst grants no credit.
    assert!(matches!(
        GcraMeter::new().charge(1, 1, 0, 1024, u64::MAX),
        RateDecision::Throttle { .. }
    ));
    assert!(matches!(
        GcraMeter::new().charge(1, 1, rate, 0, u64::MAX),
        RateDecision::Throttle { .. }
    ));
    // Unlimited canonical rate is allowed without changing TAT.
    assert_eq!(
        GcraMeter::new().charge(1, u64::MAX / 2, u64::MAX, 1, 0),
        RateDecision::Allowed
    );
}

#[test]
fn reservation_cancel_and_debt_rebase() {
    let meter = GcraMeter::new();
    let rate = 1_000_000u64;
    let (decision, reservation) = meter.reserve(0, 100_000, rate, 500_000, 1_000_000_000);
    assert_eq_decision_allowed(decision);
    let token = reservation.expect("reservation token");
    // Cancel returns the reserved debt.
    token.cancel(0);
    assert_eq!(meter.peek_tat_ns(), 0);

    let (_, r2) = meter.reserve(0, 500_000, rate, 500_000, 1_000_000_000);
    let token2 = r2.expect("token");
    token2.commit();
    let tat = meter.peek_tat_ns();
    assert_eq!(tat, 500_000_000);
    // Double the rate: time debt should halve while preserving byte debt.
    meter.rebase_debt(0, rate, rate * 2);
    assert_eq!(meter.peek_tat_ns(), 250_000_000);
    // Idle reset refuses while debt is pending.
    assert!(!meter.reset_if_idle(0));
    assert!(meter.reset_if_idle(250_000_000));
    assert_eq!(meter.peek_tat_ns(), 0);
}

fn assert_eq_decision_allowed(d: RateDecision) {
    assert_eq!(d, RateDecision::Allowed);
}

#[test]
fn cached_feedback_publishes_coherent_generations_and_rejects_stale() {
    let cell = CachedFeedbackCell::new();
    assert_eq!(cell.published_generation(), 0);
    assert_eq!(cell.diagnostic_scavenger_scale_q8(), 255);
    let s1 = cell.load_or_refresh(1000 * 64, |_| snap(950, 390, 20, 2048));
    assert!(s1.heavy_congestion);
    assert_eq!(s1.base_fp10[3], 51);
    let generation = cell.published_generation();
    assert!(generation >= 1);
    assert_eq!(cell.diagnostic_scavenger_scale_q8(), 13);

    // A stale tick cannot overwrite the newer publication.
    let stale = cell.load_or_refresh(900 * 64, |_| snap(400, 390, 20, 2048));
    assert_eq!(stale.base_fp10, s1.base_fp10);
    assert_eq!(cell.published_generation(), generation);

    // Nested refresh while a publish is in progress returns the prior coherent state.
    let nested = cell.load_or_refresh(1001 * 64, |now| {
        let inner = cell.load_or_refresh(now + 64, |_| snap(400, 390, 20, 2048));
        assert_eq!(inner.base_fp10, s1.base_fp10);
        snap(400, 390, 20, 2048)
    });
    assert_eq!(nested.base_fp10, [1024; 4]);
    assert!(cell.published_generation() > generation);
}
