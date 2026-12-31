//! The quota enforcer as the review of 2026-12-30 (of `a32aaeb0`) found it:
//! the review's three tests here each failed there; the fourth pins the hold's
//! bound beside them.

#![forbid(unsafe_code)]

use crypto::identity::Uid;
use ds::gcra::ClassFeedbackScales;
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaRejectReason, QuotaVerdict, RequestKind, VerifiedIdentity,
};
use r9_rbac::QuotaProfile;

/// The instant every charge of a test is made at.
const T: u64 = 1_000_000_000;

fn id(u: u64) -> VerifiedIdentity {
    let u = Uid::new(u).unwrap();
    VerifiedIdentity::domain_member(0, u, u, 1)
}

fn prof(bps: u64, burst: u32, fids: u16) -> QuotaProfile {
    QuotaProfile {
        sustained_bps: bps,
        burst_bytes: burst,
        max_iops: 100,
        max_stateful_fids: fids,
        qos_class: 1,
        flags: 0,
    }
}

fn go(
    t: &PrincipalMeterTable,
    i: &VerifiedIdentity,
    p: &QuotaProfile,
    k: RequestKind,
) -> QuotaVerdict {
    t.charge_request(i, p, None, &ClassFeedbackScales::nominal(), k, T, 1000, false, None)
}

fn data(bytes: u32) -> RequestKind {
    RequestKind::Data { bytes, is_bulk_stream_open: false }
}

/// Meters are a principal's and profiles a scope's: a scope nothing limits
/// must not forget what a limited one is still owed.
#[test]
fn unlimited_scope_must_not_forgive_debt() {
    let t = PrincipalMeterTable::new();
    let me = id(1000);
    // At 100 B/s a second kilobyte right after the first is ten seconds of
    // pacing: refused at any bound on the hold.
    let slow = prof(100, 1000, 4);
    let open = prof(u64::MAX, u32::MAX, u16::MAX);
    assert!(matches!(go(&t, &me, &slow, data(1000)), QuotaVerdict::Allow { .. }));
    assert!(matches!(go(&t, &me, &slow, data(1000)), QuotaVerdict::Reject { .. }));
    assert!(matches!(
        go(&t, &me, &open, RequestKind::Metadata { mints_stateful_fid: false }),
        QuotaVerdict::Allow { .. }
    ));
    assert!(
        matches!(go(&t, &me, &slow, data(1000)), QuotaVerdict::Reject { .. }),
        "debt was wiped"
    );
}

/// A 64 KiB read on the default anonymous profile is 31 ms of pacing at its
/// 2 MiB/s once the burst is spent: it is held for that, as a 32 KiB one is,
/// where a hold capped at 25 ms refused it.
#[test]
fn anon_64k_after_burst_should_pace() {
    let t = PrincipalMeterTable::new();
    let a = VerifiedIdentity::anonymous(0, 1);
    let p = QuotaProfile {
        sustained_bps: 2_097_152,
        burst_bytes: 262_144,
        max_iops: 120,
        max_stateful_fids: 0,
        qos_class: 3,
        flags: 4,
    };
    for _ in 0..4 {
        assert!(matches!(go(&t, &a, &p, data(65536)), QuotaVerdict::Allow { .. }));
    }
    match go(&t, &a, &p, data(65536)) {
        QuotaVerdict::Pace { wait_ns, .. } => {
            assert_eq!(wait_ns, 31_250_000, "64 KiB at 2 MiB/s");
        }
        other => panic!("expected Pace, got {other:?}"),
    }
}

/// The hold is bounded at `MAX_SERVER_PACE_NS`: the same read on a profile
/// slow enough to need more than a second of pacing is refused, not held.
#[test]
fn anon_64k_needing_more_than_a_second_is_refused() {
    let t = PrincipalMeterTable::new();
    let a = VerifiedIdentity::anonymous(0, 1);
    let p = QuotaProfile {
        sustained_bps: 32_768,
        burst_bytes: 262_144,
        max_iops: 120,
        max_stateful_fids: 0,
        qos_class: 3,
        flags: 4,
    };
    for _ in 0..4 {
        assert!(matches!(go(&t, &a, &p, data(65536)), QuotaVerdict::Allow { .. }));
    }
    let v = go(&t, &a, &p, data(65536));
    assert!(
        matches!(v, QuotaVerdict::Reject { reason: QuotaRejectReason::RateLimitExceeded }),
        "got {v:?}"
    );
}

/// A hole that idle reclamation leaves ahead of a principal is not a second
/// meter for it: its FID count and its debt stay the first slot's.
#[test]
fn reclaim_must_not_duplicate_a_principal() {
    let t = PrincipalMeterTable::new();
    let a = id(1);
    let b = (2u64..)
        .map(id)
        .find(|b| PrincipalMeterTable::home_of(b) == PrincipalMeterTable::home_of(&a))
        .expect("a second principal on the same chain");
    let p = prof(1_000_000, 100_000, 1);
    let open = RequestKind::Metadata { mints_stateful_fid: true };
    assert!(go(&t, &a, &p, data(1)).receipt().is_some());
    assert!(go(&t, &b, &p, open).receipt().is_some());
    assert!(go(&t, &b, &p, open).receipt().is_none());
    assert_eq!(t.active_slots(), 2);
    assert_eq!(t.reclaim_idle(T * 100, 100_000), 1, "only the idle principal's slot goes");
    assert!(go(&t, &b, &p, open).receipt().is_none(), "FID limit reset by a second slot");
    assert_eq!(t.active_slots(), 1, "the principal that stayed keeps the one meter");
}


/// D-25: heavy congestion defers anonymous bulk within the one-second bound
/// instead of rejecting immediately, and still refuses at an expired deadline.
#[test]
fn heavy_congestion_anonymous_bulk_defers_within_bound_then_refuses() {
    use ds::gcra::CongestionRegime;
    let t = PrincipalMeterTable::new();
    let a = VerifiedIdentity::anonymous(0, 1);
    let p = QuotaProfile::default_anon();
    let heavy = ClassFeedbackScales {
        base_fp10: [1024, 665, 256, 51],
        elastic_fp10: [1024, 665, 256, 51],
        heavy_congestion: true,
        regime: CongestionRegime::HeavyCongestion,
    };
    let open = RequestKind::Data { bytes: 4096, is_bulk_stream_open: true };
    match t.charge_request(&a, &p, None, &heavy, open, T, 1000, false, Some(1_200_000_000)) {
        QuotaVerdict::Pace { wait_ns, .. } => {
            assert!(wait_ns > 0);
            assert!(wait_ns <= port::quota_enforcer::MAX_SERVER_PACE_NS);
        }
        other => panic!("expected bounded deferral, got {other:?}"),
    }
    assert_eq!(
        t.charge_request(&a, &p, None, &heavy, open, T, 1000, false, Some(0)),
        QuotaVerdict::Reject { reason: QuotaRejectReason::BulkDeniedOnCongestion }
    );
}
