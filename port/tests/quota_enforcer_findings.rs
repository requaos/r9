//! The quota enforcer as the review of 2026-12-30 (of `a32aaeb0`) found it:
//! each test here failed there.

#![forbid(unsafe_code)]

use crypto::identity::Uid;
use ds::gcra::ClassFeedbackScales;
use port::quota_enforcer::{PrincipalMeterTable, QuotaVerdict, RequestKind, VerifiedIdentity};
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
    let slow = prof(1000, 1000, 4);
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
/// 2 MiB/s, past `MAX_SERVER_PACE_NS` (25 ms), and is refused where a 32 KiB
/// one is paced.  Whether a wait that long is paced or refused is for the
/// design to say; this holds the review's reading until it does.
#[test]
#[ignore = "open design question of the 2026-12-30 review (T3): pace or refuse past MAX_SERVER_PACE_NS"]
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
    let v = go(&t, &a, &p, data(65536));
    assert!(matches!(v, QuotaVerdict::Pace { .. }), "got {v:?}");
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
