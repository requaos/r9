#![forbid(unsafe_code)]

use core::mem::{align_of, size_of};

use ds::rate_ring::{
    BUCKET_WIDTH_MS, COMPLETED_WINDOW_BUCKETS, RING_BUCKETS, RateAccumulatorRing, RateBucket,
};

#[test]
fn bucket_geometry_is_frozen() {
    assert_eq!(RING_BUCKETS, 16);
    assert_eq!(BUCKET_WIDTH_MS, 64);
    assert_eq!(COMPLETED_WINDOW_BUCKETS, 15);
    assert_eq!(size_of::<RateBucket>(), 64);
    assert_eq!(align_of::<RateBucket>(), 64);
}

#[test]
fn exact_960ms_arithmetic_and_warmup_window() {
    let ring = RateAccumulatorRing::new();
    for step in 1..=15u64 {
        let t = step * BUCKET_WIDTH_MS;
        ring.record_rx(t, 65_536);
        ring.record_tx(t, 32_768, true);
        ring.retire_inflight(32_768);
        ring.record_rtt_us(t, 400);
    }
    let snap = ring.snapshot(16 * BUCKET_WIDTH_MS);
    assert_eq!(snap.window_ms, 960);
    assert_eq!(snap.rx_bytes_per_sec, 1_024_000);
    assert_eq!(snap.tx_bytes_per_sec, 512_000);
    assert_eq!(snap.total_rx_bytes, 15 * 65_536);
    assert_eq!(snap.inflight_bytes, 0);
    assert_eq!(snap.srtt_us, 400);
    assert_eq!(snap.min_rtt_us, 400);

    let warm = RateAccumulatorRing::new();
    warm.record_rx(128, 64_000);
    warm.record_tx(128, 16_000, false);
    let w = warm.snapshot(192); // tick 3; completed tick 2 present -> span 64 ms
    assert_eq!(w.window_ms, 64);
    assert_eq!(w.rx_bytes_per_sec, 1_000_000);
}

#[test]
fn idle_ages_out_and_backward_time_is_safe() {
    let ring = RateAccumulatorRing::new();
    ring.record_rx(128, 1_000_000);
    let idle = ring.snapshot(4_096);
    assert_eq!(idle.rx_bytes_per_sec, 0);
    assert_eq!(idle.total_rx_bytes, 1_000_000);
    let back = ring.snapshot(0);
    assert_eq!(back.rx_bytes_per_sec, 0);
    assert!(back.window_ms <= 960);
    ring.record_rx(64, 10);
    let later = ring.snapshot(4096);
    assert_eq!(later.rx_bytes_per_sec, 0);
}

#[test]
fn stale_writer_cannot_charge_recycled_bucket() {
    let ring = RateAccumulatorRing::new();
    // Fill tick 1, rotate through 16 ticks, then attempt a delayed stale write.
    ring.record_rx(BUCKET_WIDTH_MS, 100);
    for tick in 2..=18u64 {
        ring.record_rx(tick * BUCKET_WIDTH_MS, 1);
    }
    // Stale tick 1 now aliases the same physical bucket as tick 17/18.
    ring.record_rx(BUCKET_WIDTH_MS, 999_999);
    let snap = ring.snapshot(19 * BUCKET_WIDTH_MS);
    assert_eq!(snap.total_rx_bytes, 100 + 17 + 999_999);
    assert!(snap.rx_bytes_per_sec < 100_000);
}

#[test]
fn authenticated_drops_and_security_rejects_are_separate() {
    let ring = RateAccumulatorRing::new();
    ring.record_auth_drop(64);
    ring.record_auth_drop(128);
    ring.record_security_reject(128);
    let snap = ring.snapshot(192);
    assert_eq!(snap.auth_drops_total, 2);
    assert_eq!(snap.recent_auth_drops, 2);
    assert_eq!(snap.security_rejects_total, 1);
    let old = ring.snapshot(192 + 16 * BUCKET_WIDTH_MS);
    assert_eq!(old.recent_auth_drops, 0);
    assert_eq!(old.auth_drops_total, 2);
    assert_eq!(old.security_rejects_total, 1);
}

#[test]
fn min_rtt_epoch_resets_without_assuming_min_le_srtt() {
    let ring = RateAccumulatorRing::new();
    ring.record_rtt_us(64, 200);
    assert_eq!(ring.snapshot(128).min_rtt_us, 200);
    // First sample in the next 16 s epoch is larger than the old minimum.
    let t2 = 256 * BUCKET_WIDTH_MS;
    ring.record_rtt_us(t2, 500);
    let snap = ring.snapshot(t2 + BUCKET_WIDTH_MS);
    assert_eq!(snap.min_rtt_us, 500);
}
