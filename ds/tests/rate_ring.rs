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

#[test]
fn independent_rx_tx_fallback_and_inflight_accounting() {
    let ring = RateAccumulatorRing::new();
    // Only active TX in tick 3, snapshot within the same tick.
    ring.record_tx(192, 16_000, true);
    let snap = ring.snapshot(207); // elapsed = 16 ms (min clamp)
    assert_eq!(snap.rx_bytes_per_sec, 0);
    assert_eq!(snap.tx_bytes_per_sec, 1_000_000);
    assert_eq!(snap.inflight_bytes, 16_000);
    assert_eq!(snap.window_ms, 16);

    // Completed RX on tick 5 and active-only TX on tick 6 use independent
    // denominators: completed RX over 64 ms, TX over active elapsed ms.
    let mixed_ring = RateAccumulatorRing::new();
    mixed_ring.record_rx(5 * 64, 64_000);
    mixed_ring.record_tx(6 * 64 + 7, 3_000, false); // elapsed = 8 -> clamped 16 ms
    let mixed = mixed_ring.snapshot(6 * 64 + 7);
    assert_eq!(mixed.rx_bytes_per_sec, 1_000_000);
    assert_eq!(mixed.tx_bytes_per_sec, 3_000 * 1_000 / 16);

    // Retransmission wire bytes count but inflight does not double.
    ring.record_tx(6 * 64 + 7, 16_000, true);
    ring.record_tx(6 * 64 + 7, 16_000, false);
    assert_eq!(ring.snapshot(6 * 64 + 7).inflight_bytes, 32_000);
    ring.retire_inflight(20_000);
    assert_eq!(ring.snapshot(6 * 64 + 7).inflight_bytes, 12_000);
    ring.retire_inflight(u64::MAX as usize);
    assert_eq!(ring.snapshot(6 * 64 + 7).inflight_bytes, 0);
}

#[test]
fn drop_window_is_exactly_960ms_and_flags_roundtrip() {
    let ring = RateAccumulatorRing::new();
    ring.record_auth_drop(0);
    assert_eq!(ring.snapshot(14 * 64).recent_auth_drops, 1);
    assert_eq!(ring.snapshot(15 * 64).recent_auth_drops, 0);
    assert_eq!(ring.snapshot(15 * 64).auth_drops_total, 1);
    ring.set_flags(0x10);
    ring.set_flags(0x40);
    assert_eq!(ring.flags(), 0x50);
    ring.clear_flags(0x10);
    assert_eq!(ring.snapshot(960).flags, 0x40);
    assert_eq!(ring.snapshot(0).window_ms, 0);
}

#[test]
fn concurrent_writers_stay_bounded_and_conserved() {
    use std::sync::Arc;
    let ring = Arc::new(RateAccumulatorRing::new());
    let mut handles = Vec::new();
    for thread in 0..4u64 {
        let ring = Arc::clone(&ring);
        handles.push(std::thread::spawn(move || {
            for i in 0..500u64 {
                let now = (thread * 16 + i % 17) * 64;
                ring.record_rx(now, 100);
                ring.record_tx(now, 50, i % 3 == 0);
                if i % 5 == 0 {
                    ring.record_rtt_us(now, 300 + thread as u32);
                }
                if i % 7 == 0 {
                    ring.record_auth_drop(now);
                }
                let _ = ring.snapshot(now + 64);
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    let snap = ring.snapshot(40 * 64);
    assert_eq!(snap.total_rx_bytes, 4 * 500 * 100);
    assert_eq!(snap.total_tx_bytes, 4 * 500 * 50);
    assert_eq!(snap.auth_drops_total, 4 * ((500 + 6) / 7));
    assert!(snap.inflight_bytes > 0);
}
