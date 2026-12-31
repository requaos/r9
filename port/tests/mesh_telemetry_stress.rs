//! M6.2 host stress and measured evidence for the telemetry primitives:
//! bounded ring/feedback concurrency, meter-table pressure, fixed stats slots,
//! malformed codec floods, and p50/p95/p99 timing.

#![forbid(unsafe_code)]

use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Instant;

use crypto::identity::Uid;
use ds::gcra::{CachedFeedbackCell, ClassFeedbackScales};
use ds::rate_ring::{RateAccumulatorRing, RateRingSnapshot};
use port::mesh::{
    self, MAX_STATS_SLOTS, MeshStatsRegistration,
};
use port::mesh_stats::{
    CoherentFeedbackRecord, ConnFlags, ConnStatWire, EdgeFlags, MeshEdgeStatWire, OwnerKind,
    R9CF_LEN, R9CS_LEN, R9MS_LEN, decode_r9cs, decode_r9ms, encode_r9cs, encode_r9ms,
};
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaRejectReason, QuotaVerdict, RequestKind, TOTAL_SLOTS,
    VerifiedIdentity,
};
use r9_rbac::{QuotaProfile, QuotaProfileId};

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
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
        "mesh-telemetry-stress {label}: n={} p50={p50}ns p95={p95}ns p99={p99}ns max={max}ns",
        samples.len()
    );
}

fn row(conv: u32, peer_tag: u8) -> MeshEdgeStatWire {
    MeshEdgeStatWire {
        conv_id: conv,
        peer_node_id: [peer_tag; 16],
        owner: OwnerKind::DomainMember { uid: 1001 },
        active_lanes: 0x07,
        state_flags: EdgeFlags::RBAC_SHAPING,
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 191,
        rx_bps: 1_024_000,
        tx_bps: 512_000,
        total_rx_bytes: 9_830_400,
        total_tx_bytes: 4_915_200,
        srtt_us: 400,
        rttvar_us: 50,
        min_rtt_us: 380,
        inflight_bytes: 4096,
        drop_count: 3,
        policy_seq: 42,
    }
}

fn conn() -> ConnStatWire {
    ConnStatWire {
        window_ms: 960,
        flags: ConnFlags::CONTROL_ACTIVE | ConnFlags::METADATA_ACTIVE | ConnFlags::BULK_ACTIVE,
        rx_bps: 1_024_000,
        tx_bps: 512_000,
        total_rx_bytes: 9_830_400,
        total_tx_bytes: 4_915_200,
        srtt_us: 400,
        rttvar_us: 50,
        min_rtt_us: 380,
        inflight_bytes: 0,
    }
}

fn slow_profile() -> QuotaProfile {
    QuotaProfile {
        sustained_bps: 10_000_000,
        burst_bytes: 1_000_000,
        max_iops: 100_000,
        max_stateful_fids: 256,
        qos_class: 1,
        flags: 0,
    }
}

#[test]
fn ring_and_feedback_concurrency_pressure_stays_bounded_and_finite() {
    let ring = Arc::new(RateAccumulatorRing::new());
    let feedback = Arc::new(CachedFeedbackCell::new());
    let barrier = Arc::new(Barrier::new(5));
    let mut writers = Vec::new();
    for worker in 0..4u64 {
        let ring = Arc::clone(&ring);
        let feedback = Arc::clone(&feedback);
        let barrier = Arc::clone(&barrier);
        writers.push(thread::spawn(move || {
            barrier.wait();
            for i in 0..2_000u64 {
                let now = 1_000 + i * 2 + worker;
                ring.record_rx(now, 64);
                ring.record_tx(now, 128, true);
                ring.retire_inflight(128);
                ring.record_rtt_us(now, 300 + (i as u32 % 200));
                if i % 17 == 0 {
                    ring.record_auth_drop(now);
                }
                if i % 31 == 0 {
                    ring.record_security_reject(now);
                }
                let cell = Arc::clone(&ring);
                let region = now / 64;
                let scales = feedback.load_or_refresh(now, |_| cell.snapshot(region * 64 + 64));
                assert!(scales.anon_scale_q8() >= 13);
            }
        }));
    }
    barrier.wait();
    let mut last_generation = 0u64;
    for sample in 0..2_000u64 {
        let now = 1_000 + sample * 4;
        let snap: RateRingSnapshot = ring.snapshot(now);
        assert!(snap.inflight_bytes <= u32::MAX);
        let generation = feedback.published_generation();
        assert!(generation >= last_generation || sample % 2 == 0);
        last_generation = generation.max(last_generation);
    }
    for writer in writers {
        writer.join().expect("ring writer completes");
    }
    let final_snap = ring.snapshot(10_000);
    assert!(final_snap.total_rx_bytes >= 4 * 2_000 * 64);
    assert_eq!(final_snap.inflight_bytes, 0, "every tracked send retired");
    assert!(final_snap.security_rejects_total >= 4 * 60);
    assert!(final_snap.auth_drops_total >= 4 * 117);
}

#[test]
fn meter_table_and_stats_slots_pressure_fail_closed_and_reclaim() {
    let table = PrincipalMeterTable::new();
    let profile = slow_profile();
    let scales = ClassFeedbackScales::nominal();
    let now_ns = 1_000_000_000u64;
    let mut claimed = 0usize;
    let mut hit_ceiling = false;
    for value in 1..=TOTAL_SLOTS as u32 + 512 {
        let identity =
            VerifiedIdentity::domain_member(0, uid(u64::from(value)), uid(u64::from(value)), 1);
        let verdict = table.charge_request(
            &identity,
            &profile,
            Some(QuotaProfileId(2)),
            &scales,
            RequestKind::Metadata { mints_stateful_fid: false },
            now_ns,
            now_ns / 1_000_000,
            false,
            None,
        );
        match verdict {
            QuotaVerdict::Allow { .. } => claimed += 1,
            QuotaVerdict::Reject { reason: QuotaRejectReason::TableFull } => {
                hit_ceiling = true;
                break;
            }
            other => panic!("unexpected verdict under pressure: {other:?}"),
        }
    }
    assert!(hit_ceiling, "bounded table refuses further principals at capacity");
    assert!(claimed > TOTAL_SLOTS / 2 && claimed <= TOTAL_SLOTS);
    assert_eq!(table.active_slots(), claimed);
    assert!(table.active_slots() <= TOTAL_SLOTS);
    let reclaimed = table.reclaim_idle(u64::MAX / 2, u64::MAX / 2);
    assert_eq!(reclaimed, claimed, "idle slots reclaim cleanly");
    assert_eq!(table.active_slots(), 0);

    // Repeated fixed-capacity stats slot churn never leaks or exceeds bounds.
    for cycle in 0..256u32 {
        let conv = cycle % (MAX_STATS_SLOTS as u32);
        let mut reg = MeshStatsRegistration::new(
            conv,
            [cycle as u8; 16],
            OwnerKind::DomainMember { uid: 1001 },
            0,
            Some(uid(1001)),
        );
        reg.active_lanes = 0x07;
        mesh::register_stats_connection(reg).expect("slot registers");
        assert!(mesh::unregister_stats_connection(conv));
    }
    for conv in 0..MAX_STATS_SLOTS as u32 {
        let mut reg = MeshStatsRegistration::new(
            conv,
            [0x55; 16],
            OwnerKind::DomainMember { uid: 1001 },
            0,
            Some(uid(1001)),
        );
        reg.active_lanes = 0x07;
        mesh::register_stats_connection(reg).expect("bounded row registers");
    }
    let excess = MeshStatsRegistration::new(
        MAX_STATS_SLOTS as u32,
        [0x66; 16],
        OwnerKind::DomainMember { uid: 1001 },
        0,
        Some(uid(1001)),
    );
    assert_eq!(
        mesh::register_stats_connection(excess),
        Err("mesh: stats table full")
    );
    for conv in 0..MAX_STATS_SLOTS as u32 {
        assert!(mesh::unregister_stats_connection(conv));
    }
}

#[test]
fn malformed_codec_flood_is_strict_bounded_and_never_panics() {
    let valid_r9ms = encode_r9ms(&row(7, 0x22)).expect("valid r9ms");
    let valid_r9cs = encode_r9cs(&conn());
    let valid_r9cf = CoherentFeedbackRecord::default().encode().expect("valid r9cf");
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for iteration in 0..8_000usize {
        let len = (next() as usize) % 220;
        let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if iteration % 4 == 0 && len >= 4 {
            bytes[..4].copy_from_slice(b"R9MS");
        }
        if iteration % 5 == 0 && len >= 8 {
            bytes[..8].copy_from_slice(b"R9CS0001");
        }
        if iteration % 7 == 0 && len >= 8 {
            bytes[..8].copy_from_slice(b"R9CF0001");
        }
        let _ = decode_r9ms(&bytes);
        let _ = decode_r9cs(&bytes);
        let _ = CoherentFeedbackRecord::decode(&bytes);
    }
    for cut in 0..R9MS_LEN {
        let _ = decode_r9ms(&valid_r9ms[..cut]);
    }
    for cut in 0..R9CS_LEN {
        let _ = decode_r9cs(&valid_r9cs[..cut]);
    }
    for cut in 0..R9CF_LEN {
        let _ = CoherentFeedbackRecord::decode(&valid_r9cf[..cut]);
    }
    assert_eq!(decode_r9ms(&valid_r9ms).expect("golden r9ms").conv_id, 7);
    assert_eq!(decode_r9cs(&valid_r9cs).expect("golden r9cs").window_ms, 960);
    assert_eq!(
        CoherentFeedbackRecord::decode(&valid_r9cf).expect("golden r9cf").version,
        1
    );
}

#[test]
fn codec_and_snapshot_p50_p95_p99_measurements() {
    let valid = row(9, 0x33);
    let mut codec_samples = Vec::with_capacity(4_000);
    for _ in 0..4_000 {
        let start = Instant::now();
        let encoded = encode_r9ms(&valid).expect("encode");
        let decoded = decode_r9ms(&encoded).expect("decode");
        assert_eq!(decoded.conv_id, valid.conv_id);
        codec_samples.push(start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
    }
    report("codec_r9ms_roundtrip", &mut codec_samples);
    assert!(percentile(&codec_samples, 99) < 50_000_000, "p99 bounded");

    let ring = RateAccumulatorRing::new();
    ring.record_rx(0, 1024);
    ring.record_tx(0, 2048, true);
    ring.retire_inflight(2048);
    ring.record_rtt_us(10, 400);
    let mut snapshot_samples = Vec::with_capacity(4_000);
    for i in 0..4_000u64 {
        let start = Instant::now();
        let snap = ring.snapshot(i * 2);
        ring.record_rx(i * 2, 512);
        assert!(snap.total_rx_bytes >= 1024 || i > 0);
        snapshot_samples.push(start.elapsed().as_nanos().min(u64::MAX as u128) as u64);
    }
    report("rate_ring_snapshot", &mut snapshot_samples);
    assert!(percentile(&snapshot_samples, 99) < 50_000_000, "p99 bounded");
}


/// D-25: the serving-node publisher samples its own ring and produces one
/// coherent generation observed by every registered session reader.
#[test]
fn serving_feedback_publisher_publishes_coherent_generation() {
    let ring = Arc::new(RateAccumulatorRing::new());
    ring.record_auth_drop(0);
    let publisher = port::mesh::ServingFeedbackPublisher::new(Arc::clone(&ring));
    let a = publisher.cell();
    let b = publisher.cell();
    let first = publisher.publish(0);
    assert!(first.heavy_congestion);
    assert_eq!(publisher.published_generation(), 1);
    assert_eq!(a.published_generation(), b.published_generation());
    assert_eq!(a.read_current(), b.read_current());
    let second = publisher.publish(0);
    assert_eq!(first, second);
    assert_eq!(publisher.published_generation(), 1);
}
