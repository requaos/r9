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

#[test]
fn reconstruction_provenance_and_conservative_anchor() {
    use ds::gcra::{
        ReconstructionProvenance, R9msReconstructionInputs, coherent_scales_match,
        reconstruct_r9ms_v1,
    };
    let cold_shaped = R9msReconstructionInputs {
        srtt_us: 0,
        rttvar_us: 0,
        min_rtt_us: 0,
        rx_bps: 0,
        tx_bps: 0,
        inflight_bytes: 0,
        drop_count: 0,
        prev_drop_count: None,
        state_flags: 0x0010,
        wire_feedback_scale_q8: 13,
        stale: false,
    };
    let cold = reconstruct_r9ms_v1(&cold_shaped);
    assert_eq!(cold.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(cold.regime, CongestionRegime::HeavyCongestion);
    assert_eq!(cold.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(cold.member_metadata_fp10, 1024);

    let mut cold_nominal = R9msReconstructionInputs {
        state_flags: 0,
        wire_feedback_scale_q8: 255,
        ..cold_shaped
    };
    cold_nominal.srtt_us = 0;
    let cold_ok = reconstruct_r9ms_v1(&cold_nominal);
    assert_eq!(cold_ok.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(cold_ok.base_fp10, [1024; 4]);
    assert!(!cold_ok.server_shaping_active);

    let known = R9msReconstructionInputs {
        srtt_us: 950,
        rttvar_us: 20,
        min_rtt_us: 390,
        rx_bps: 10_000_000,
        tx_bps: 10_000_000,
        inflight_bytes: 2048,
        drop_count: 5,
        prev_drop_count: Some(4),
        state_flags: 0,
        wire_feedback_scale_q8: 13,
        stale: false,
    };
    let known_result = reconstruct_r9ms_v1(&known);
    assert_eq!(known_result.provenance, ReconstructionProvenance::ConservativeAnchor);
    assert_eq!(known_result.regime, CongestionRegime::HeavyCongestion);
    assert_eq!(known_result.base_fp10, [1024, 665, 256, 51]);

    let unknown = reconstruct_r9ms_v1(&R9msReconstructionInputs {
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        drop_count: 0,
        prev_drop_count: None,
        state_flags: 0,
        wire_feedback_scale_q8: 255,
        ..known
    });
    assert_eq!(unknown.provenance, ReconstructionProvenance::UnknownDrops);
    assert_eq!(unknown.base_fp10, [1024; 4]);

    let stale = reconstruct_r9ms_v1(&R9msReconstructionInputs { stale: true, ..known });
    assert_eq!(stale.provenance, ReconstructionProvenance::Stale);

    // Stricter server Q8 anchor selects a conservative canonical floor.
    let anchor_stricter = reconstruct_r9ms_v1(&R9msReconstructionInputs {
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        prev_drop_count: Some(0),
        state_flags: 0x0010,
        wire_feedback_scale_q8: 13,
        ..known
    });
    assert_eq!(anchor_stricter.provenance, ReconstructionProvenance::ConservativeAnchor);
    assert_eq!(anchor_stricter.regime, CongestionRegime::HeavyCongestion);
    assert_eq!(anchor_stricter.base_fp10[3], 51);

    // Coherent record helper verifies exact shared-function equality only.
    let s = compute_feedback_scales(&snap(950, 390, 20, 2048), 1);
    assert!(coherent_scales_match(
        950,
        390,
        20,
        10_000_000,
        10_000_000,
        2048,
        1,
        s.base_fp10,
        s.elastic_fp10,
    ));
    let mut wrong = s.base_fp10;
    wrong[3] = 52;
    assert!(!coherent_scales_match(
        950,
        390,
        20,
        10_000_000,
        10_000_000,
        2048,
        1,
        wrong,
        s.elastic_fp10,
    ));
}

#[test]
fn gcra_debt_rebase_edges_and_overflow() {
    let meter = GcraMeter::new();
    let (_, token) = meter.reserve(0, 1_000_000, 1_000_000, 1_000_000, 1_000_000_000);
    token.expect("token").commit();
    assert_eq!(meter.peek_tat_ns(), 1_000_000_000);
    // Zero rate transitions do not forgive or multiply debt.
    meter.rebase_debt(0, 0, 2_000_000);
    assert_eq!(meter.peek_tat_ns(), 1_000_000_000);
    // Switching to unlimited clamps elapsed debt to now.
    meter.rebase_debt(0, 1_000_000, u64::MAX);
    assert_eq!(meter.peek_tat_ns(), 0);
    // Oversized/overflowing math saturates and throttles without panic.
    let huge = GcraMeter::new();
    assert!(matches!(
        huge.charge(u64::MAX, u64::MAX, 1, u64::MAX, u64::MAX),
        RateDecision::Throttle { .. }
    ));
    assert!(matches!(
        huge.charge(0, 1, 1, 0, 0),
        RateDecision::Throttle { .. }
    ));
}

#[test]
fn cached_feedback_tick_zero_and_baseline_delta() {
    let cell = CachedFeedbackCell::new();
    assert_eq!(cell.published_tick(), None);
    let first = cell.load_or_refresh(0, |_| {
        let mut s = snap(400, 390, 20, 2048);
        s.auth_drops_total = 2;
        s
    });
    assert_eq!(cell.published_tick(), Some(0));
    assert_eq!(first.regime, CongestionRegime::HeavyCongestion);
    let generation = cell.published_generation();
    // Same tick does not republish.
    let same = cell.load_or_refresh(63, |_| snap(400, 390, 20, 2048));
    assert_eq!(same.base_fp10, first.base_fp10);
    assert_eq!(cell.published_generation(), generation);
    // Next tick with no new drops and healthy metrics clears heavy state.
    let next = cell.load_or_refresh(64, |_| {
        let mut s = snap(400, 390, 20, 2048);
        s.auth_drops_total = 2;
        s
    });
    assert_eq!(next.regime, CongestionRegime::ElasticHeadroom);
    assert_eq!(cell.diagnostic_scavenger_scale_q8(), 255);
    assert!(cell.published_generation() > generation);
}
