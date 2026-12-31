#![forbid(unsafe_code)]

use crypto::identity::Uid;
use ds::gcra::{ClassFeedbackScales, CongestionRegime};
use ds::idset64::IdSet64;
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaRejectReason, QuotaVerdict, RequestKind, TOTAL_SLOTS,
    VerifiedIdentity,
};
use r9_rbac::{QuotaProfile, QuotaProfileId};

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn profile(
    sustained_bps: u64,
    burst_bytes: u32,
    max_iops: u32,
    max_fids: u16,
    qos: u8,
    flags: u8,
) -> QuotaProfile {
    QuotaProfile {
        sustained_bps,
        burst_bytes,
        max_iops,
        max_stateful_fids: max_fids,
        qos_class: qos,
        flags,
    }
}

fn nominal() -> ClassFeedbackScales {
    ClassFeedbackScales::nominal()
}

fn heavy() -> ClassFeedbackScales {
    ClassFeedbackScales {
        base_fp10: [1024, 665, 256, 51],
        elastic_fp10: [1024, 665, 256, 51],
        heavy_congestion: true,
        regime: CongestionRegime::HeavyCongestion,
    }
}

fn allow(v: QuotaVerdict) -> (port::quota_enforcer::ChargeReceipt, QuotaVerdict) {
    match v {
        QuotaVerdict::Allow { receipt } => (receipt, QuotaVerdict::Allow { receipt }),
        other => panic!("expected Allow, got {other:?}"),
    }
}

fn receipt_of(v: &QuotaVerdict) -> port::quota_enforcer::ChargeReceipt {
    v.receipt().expect("receipt")
}

#[test]
fn identity_kinds_and_full_width_values_are_validated() {
    assert_eq!(VerifiedIdentity::domain_member(0, uid(1000), uid(1000), 1).validate(), Ok(()));
    assert_eq!(
        VerifiedIdentity::federated(3, uid(0x8000_0001), uid(0x8000_0001), 1).validate(),
        Ok(())
    );
    assert_eq!(
        VerifiedIdentity::domain_member(0, uid(u64::MAX), uid(u64::MAX), 1).validate(),
        Ok(())
    );
    assert_eq!(VerifiedIdentity::anonymous(7, 1).validate(), Ok(()));
    assert_eq!(VerifiedIdentity::system_pool(1).validate(), Ok(()));

    let bad_tier = VerifiedIdentity {
        auth_tier: 3,
        ..VerifiedIdentity::domain_member(0, uid(1000), uid(1000), 1)
    };
    assert_eq!(bad_tier.validate(), Err(QuotaRejectReason::InvalidIdentity));
    let anon_as_member =
        VerifiedIdentity::domain_member(0, uid(1), uid(1), 1);
    let mut anon_mismatch = anon_as_member;
    anon_mismatch.mapped_uid = Some(uid(5));
    assert_eq!(anon_mismatch.validate(), Err(QuotaRejectReason::InvalidIdentity));
    let member_slot = VerifiedIdentity::domain_member(2, uid(1000), uid(1000), 1);
    assert_eq!(member_slot.validate(), Err(QuotaRejectReason::InvalidIdentity));
    let fed_low = VerifiedIdentity::federated(0, uid(42), uid(0x8000_0001), 1);
    assert_eq!(fed_low.validate(), Err(QuotaRejectReason::InvalidIdentity));
    let fed_valid = VerifiedIdentity::federated(1, uid(42), uid(0x8000_0001), 1);
    assert_eq!(fed_valid.validate(), Ok(()));
    let fed_groups = fed_valid.with_granted_groups(set(&[64]));
    assert_eq!(fed_groups.validate(), Ok(()));
    let anonymous_wrong_uid = VerifiedIdentity {
        principal_uid: Some(uid(1000)),
        ..VerifiedIdentity::anonymous(0, 1)
    };
    assert_eq!(anonymous_wrong_uid.validate(), Err(QuotaRejectReason::InvalidIdentity));
    let system_nonzero = VerifiedIdentity {
        principal_uid: Some(uid(1)),
        ..VerifiedIdentity::system_pool(1)
    };
    assert_eq!(system_nonzero.validate(), Err(QuotaRejectReason::InvalidIdentity));
}

#[test]
fn bytes_charge_pace_throttle_rollback_and_short_read() {
    let table = PrincipalMeterTable::new();
    let id = VerifiedIdentity::domain_member(0, uid(1000), uid(1000), 7);
    let prof = profile(1_000_000, 100_000, 100, 10, 1, 0);
    let qid = Some(QuotaProfileId(2));
    let now = 1_000_000_000u64;
    let now_ms = 1_000;

    let verdict = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 100_000, is_bulk_stream_open: false },
        now,
        now_ms,
        false,
        None,
    );
    let (receipt, _) = allow(verdict);
    assert_eq!(receipt.charged_bytes(), 100_000);
    assert_eq!(receipt.byte_delta_ns(), 100_000_000);
    let snap = table.snapshot(&id, &nominal(), now_ms).unwrap();
    assert_eq!(snap.byte_tat_ns, now + 100_000_000);

    let verdict = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 10_000, is_bulk_stream_open: false },
        now,
        now_ms,
        false,
        None,
    );
    let (pace_receipt, _) = match verdict {
        QuotaVerdict::Pace { wait_ns, receipt } => {
            assert_eq!(wait_ns, 10_000_000);
            (receipt, ())
        }
        other => panic!("expected Pace, got {other:?}"),
    };
    assert_eq!(pace_receipt.byte_delta_ns(), 10_000_000);
    // Rollback returns the reserved debt.
    table.rollback_charge(pace_receipt, now);
    assert_eq!(
        table.snapshot(&id, &nominal(), now_ms).unwrap().byte_tat_ns,
        now + 100_000_000
    );

    // The same request again is 100 ms of pacing, past what its own deadline
    // leaves (30 ms less the local execution margin): refused, and counted.
    let verdict = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 100_000, is_bulk_stream_open: false },
        now,
        now_ms,
        false,
        Some(30_000_000),
    );
    assert_eq!(verdict, QuotaVerdict::Reject { reason: QuotaRejectReason::RateLimitExceeded });
    let snap = table.snapshot(&id, &nominal(), now_ms).unwrap();
    assert_eq!(snap.throttle_events_window, 1);
    assert!(snap.shaping_active);

    // Exempt control never charges or throttles, even with saturated meters.
    let before = snap.byte_tat_ns;
    let control = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::ExemptControl,
        now,
        now_ms,
        true,
        Some(1),
    );
    assert!(matches!(control, QuotaVerdict::Allow { receipt } if receipt.byte_delta_ns() == 0));
    assert_eq!(table.snapshot(&id, &nominal(), now_ms).unwrap().byte_tat_ns, before);

    // Oversize, zero rate, zero burst rejected; unlimited allowed.
    let fresh = PrincipalMeterTable::new();
    let big_id = VerifiedIdentity::domain_member(0, uid(2000), uid(2000), 7);
    let big = table.charge_request(
        &big_id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 200_000, is_bulk_stream_open: false },
        1,
        1,
        false,
        None,
    );
    assert_eq!(big, QuotaVerdict::Reject { reason: QuotaRejectReason::RateLimitExceeded });
    let zero_rate = profile(0, 1000, 10, 10, 1, 0);
    assert!(matches!(
        fresh.charge_request(
            &big_id,
            &zero_rate,
            qid,
            &nominal(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
            1,
            1,
            false,
            None
        ),
        QuotaVerdict::Reject { .. }
    ));
    let zero_burst = profile(1_000_000, 0, 10, 10, 1, 0);
    assert!(matches!(
        fresh.charge_request(
            &big_id,
            &zero_burst,
            qid,
            &nominal(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
            1,
            1,
            false,
            None
        ),
        QuotaVerdict::Reject { .. }
    ));
    let unlimited = QuotaProfile::unlimited();
    assert!(matches!(
        fresh.charge_request(
            &big_id,
            &unlimited,
            Some(QuotaProfileId::UNLIMITED),
            &nominal(),
            RequestKind::Data { bytes: u32::MAX, is_bulk_stream_open: false },
            1,
            1,
            false,
            None
        ),
        QuotaVerdict::Allow { .. }
    ));

    // Short read reconciliation refunds unused reserved bytes exactly once.
    let short = PrincipalMeterTable::new();
    let sid = VerifiedIdentity::domain_member(0, uid(3000), uid(3000), 7);
    let (receipt, _) = allow(short.charge_request(
        &sid,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 100_000, is_bulk_stream_open: false },
        now,
        now_ms,
        false,
        None,
    ));
    let receipt = short.reconcile_short_read(receipt, now, 25_000);
    assert_eq!(receipt.charged_bytes(), 25_000);
    assert_eq!(
        short.snapshot(&sid, &nominal(), now_ms).unwrap().byte_tat_ns,
        now + 25_000_000
    );
    // Reconciling again with the same actual bytes is a no-op.
    let receipt = short.reconcile_short_read(receipt, now, 25_000);
    assert_eq!(receipt.charged_bytes(), 25_000);
}

#[test]
fn fid_acquisition_rollback_release_and_metadata_profiles() {
    let table = PrincipalMeterTable::new();
    let id = VerifiedIdentity::domain_member(0, uid(4000), uid(4000), 1);
    let prof = profile(1_000_000, 100_000, 1000, 1, 1, 0);
    let qid = Some(QuotaProfileId(2));
    let now = 1_000_000_000u64;
    let now_ms = 1_000;

    let verdict = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        now,
        now_ms,
        false,
        None,
    );
    let (receipt, _) = allow(verdict);
    let token = receipt.fid_token().expect("fid token");
    assert!(!token.counted_on_anon_parent());
    let iops_before = table.snapshot(&id, &nominal(), now_ms).unwrap().iops_tat_ns;
    assert_eq!(table.snapshot(&id, &nominal(), now_ms).unwrap().open_fids, 1);

    let rejected = table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        50_000_000_000,
        50_000,
        false,
        None,
    );
    assert_eq!(
        rejected,
        QuotaVerdict::Reject { reason: QuotaRejectReason::StatefulFidLimitExceeded }
    );
    let snap = table.snapshot(&id, &nominal(), 50_000).unwrap();
    assert_eq!(snap.open_fids, 1);
    // Failed FID acquisition rolled back its IOPS charge (not left above the
    // previous TAT beyond elapsed time).
    assert!(snap.iops_tat_ns <= iops_before.max(50_000_000_000));

    table.release_fid(token);
    assert_eq!(table.snapshot(&id, &nominal(), 50_000).unwrap().open_fids, 0);

    // Rolling back a metadata receipt releases its FID too.
    let (receipt, _) = allow(table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        50_000_000_000,
        50_000,
        false,
        None,
    ));
    assert_eq!(table.snapshot(&id, &nominal(), 50_000).unwrap().open_fids, 1);
    table.rollback_charge(receipt, 50_000_000_000);
    assert_eq!(table.snapshot(&id, &nominal(), 50_000).unwrap().open_fids, 0);

    // Zero stateful FID profile rejects stateful opens but still allows reads.
    let no_fid = profile(1_000_000, 100_000, 1000, 0, 3, 0);
    assert_eq!(
        table.charge_request(
            &id,
            &no_fid,
            qid,
            &nominal(),
            RequestKind::Metadata { mints_stateful_fid: true },
            51_000_000_000,
            50_001,
            false,
            None
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::StatefulFidLimitExceeded }
    );
    assert!(matches!(
        table.charge_request(
            &id,
            &no_fid,
            qid,
            &nominal(),
            RequestKind::Data { bytes: 10, is_bulk_stream_open: false },
            51_000_000_000,
            50_001,
            false,
            None
        ),
        QuotaVerdict::Allow { .. }
    ));
    // Zero IOPS metadata denies.
    let zero_iops = profile(1_000_000, 100_000, 0, 10, 1, 0);
    assert_eq!(
        table.charge_request(
            &id,
            &zero_iops,
            qid,
            &nominal(),
            RequestKind::Metadata { mints_stateful_fid: false },
            51_000_000_000,
            50_002,
            false,
            None
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::MetadataIopsExceeded }
    );
}

#[test]
fn metadata_member_immunity_and_annotated_scaling() {
    let member = VerifiedIdentity::domain_member(0, uid(5000), uid(5000), 1);
    let roads = VerifiedIdentity::federated(3, uid(0x8000_0002), uid(0x8000_0002), 1);
    let member_prof = profile(1_000_000, 100_000, 1000, 10, 1, 0);
    let roads_prof = profile(1_000_000, 100_000, 1000, 10, 2, 0);
    let qid = Some(QuotaProfileId(2));

    let t1 = PrincipalMeterTable::new();
    let _ = allow(t1.charge_request(
        &member,
        &member_prof,
        qid,
        &heavy(),
        RequestKind::Metadata { mints_stateful_fid: false },
        0,
        0,
        false,
        None,
    ));
    assert_eq!(t1.snapshot(&member, &heavy(), 0).unwrap().iops_tat_ns, 1_000_000);

    let t2 = PrincipalMeterTable::new();
    let _ = allow(t2.charge_request(
        &roads,
        &roads_prof,
        qid,
        &heavy(),
        RequestKind::Metadata { mints_stateful_fid: false },
        0,
        0,
        false,
        None,
    ));
    // Roads iops = 1000 * 256 / 1024 = 250 -> 4 ms increment.
    assert_eq!(t2.snapshot(&roads, &heavy(), 0).unwrap().iops_tat_ns, 4_000_000);

    // Anon bulk stream open is deferred under heavy congestion when profile
    // carries DENY_BULK_ON_CONGESTION, within the one-second bound.
    let anon = VerifiedIdentity::anonymous(0, 1);
    let t3 = PrincipalMeterTable::new();
    match t3.charge_request(
        &anon,
        &QuotaProfile::default_anon(),
        Some(QuotaProfileId::DEFAULT_ANON),
        &heavy(),
        RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
        0,
        0,
        false,
        None,
    ) {
        QuotaVerdict::Pace { wait_ns, .. } => {
            assert!(wait_ns > 0 && wait_ns <= port::quota_enforcer::MAX_SERVER_PACE_NS);
        }
        other => panic!("expected bounded Pace deferral, got {other:?}"),
    }
    // A hard-reject or soft-mount profile refuses immediately under heavy congestion.
    let hard = profile(1_000_000, 1024, 10, 0, 3, 0x02 | 0x04);
    assert_eq!(
        t3.charge_request(
            &anon,
            &hard,
            None,
            &heavy(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
            0,
            0,
            false,
            None,
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::BulkDeniedOnCongestion }
    );
    assert!(matches!(
        t3.charge_request(
            &anon,
            &QuotaProfile::default_anon(),
            None,
            &heavy(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
            0,
            0,
            true,
            None,
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::BulkDeniedOnCongestion }
    ));
    // Non-anonymous bulk without deny flag is not rejected by heavy congestion.
    let member = VerifiedIdentity::domain_member(0, uid(1000), uid(1000), 1);
    let member_profile = profile(1_000_000, 100_000, 100, 4, 1, 0);
    assert!(matches!(
        t3.charge_request(
            &member,
            &member_profile,
            None,
            &heavy(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: true },
            0,
            0,
            false,
            None,
        ),
        QuotaVerdict::Allow { .. } | QuotaVerdict::Pace { .. }
    ));
    assert!(matches!(
        t3.charge_request(
            &anon,
            &QuotaProfile::default_anon(),
            Some(QuotaProfileId::DEFAULT_ANON),
            &heavy(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
            0,
            0,
            false,
            None,
        ),
        QuotaVerdict::Allow { .. }
    ));
}

#[test]
fn anonymous_children_share_one_aggregate_parent() {
    let table = PrincipalMeterTable::new();
    let prof = profile(1_000_000, 100_000, u32::MAX, 2, 3, 0);
    let qid = Some(QuotaProfileId(2));
    let child0 = VerifiedIdentity::anonymous(0, 1);
    let child1 = VerifiedIdentity::anonymous(1, 1);
    let child2 = VerifiedIdentity::anonymous(2, 1);
    let now = 1_000_000_000u64;

    let first = table.charge_request(
        &child0,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 60_000, is_bulk_stream_open: false },
        now,
        1_000,
        false,
        None,
    );
    assert!(matches!(first, QuotaVerdict::Allow { .. }));
    let second = table.charge_request(
        &child1,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 60_000, is_bulk_stream_open: false },
        now,
        1_000,
        false,
        None,
    );
    assert!(matches!(second, QuotaVerdict::Pace { .. }));
    let third = table.charge_request(
        &child2,
        &prof,
        qid,
        &nominal(),
        RequestKind::Data { bytes: 60_000, is_bulk_stream_open: false },
        now,
        1_000,
        false,
        None,
    );
    // The children do not multiply the parent's allowance: the third waits
    // for it (80 ms), inside the hold's bound.
    match third {
        QuotaVerdict::Pace { wait_ns, .. } => assert_eq!(wait_ns, 80_000_000),
        other => panic!("expected Pace, got {other:?}"),
    }

    // Aggregate parent FID ceiling: max 2 across all children.
    let fid_table = PrincipalMeterTable::new();
    let p1 = fid_table.charge_request(
        &child0,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        now,
        1_000,
        false,
        None,
    );
    let token0 = receipt_of(&p1).fid_token().expect("token0");
    assert!(token0.counted_on_anon_parent());
    let p2 = fid_table.charge_request(
        &child1,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        now,
        1_000,
        false,
        None,
    );
    let _token1 = receipt_of(&p2).fid_token().expect("token1");
    let p3 = fid_table.charge_request(
        &child2,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        now,
        1_000,
        false,
        None,
    );
    assert_eq!(
        p3,
        QuotaVerdict::Reject { reason: QuotaRejectReason::StatefulFidLimitExceeded }
    );
    assert_eq!(fid_table.snapshot(&child0, &nominal(), 1_000).unwrap().open_fids, 2);
    fid_table.release_fid(token0);
    assert_eq!(fid_table.snapshot(&child0, &nominal(), 1_000).unwrap().open_fids, 1);

    // Sybil children are bounded to 32 fairness buckets sharing the parent.
    let sybil = PrincipalMeterTable::new();
    for bucket in 0..40u32 {
        let id = VerifiedIdentity::anonymous(bucket, 1);
        let _ = sybil.charge_request(
            &id,
            &prof,
            qid,
            &nominal(),
            RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
            0,
            0,
            false,
            None,
        );
    }
    assert!(sybil.active_slots() <= 32);
}

#[test]
fn debt_persists_and_rebases_across_quota_changes() {
    let table = PrincipalMeterTable::new();
    let id = VerifiedIdentity::domain_member(0, uid(6000), uid(6000), 1);
    let prof_a = profile(1_000_000, 1_000_000, u32::MAX, u16::MAX, 1, 0);
    let prof_b = profile(2_000_000, 1_000_000, u32::MAX, u16::MAX, 1, 0);
    let verdict = table.charge_request(
        &id,
        &prof_a,
        Some(QuotaProfileId(2)),
        &nominal(),
        RequestKind::Data { bytes: 1_000_000, is_bulk_stream_open: false },
        0,
        0,
        false,
        None,
    );
    assert!(matches!(verdict, QuotaVerdict::Allow { .. }));
    let snap = table.snapshot(&id, &nominal(), 0).unwrap();
    assert_eq!(snap.byte_tat_ns, 1_000_000_000);
    assert_eq!(snap.quota_id, Some(QuotaProfileId(2)));

    let paced = table.charge_request(
        &id,
        &prof_b,
        Some(QuotaProfileId(5)),
        &nominal(),
        RequestKind::Data { bytes: 1, is_bulk_stream_open: false },
        0,
        0,
        false,
        None,
    );
    match paced {
        QuotaVerdict::Pace { wait_ns, .. } => assert!(wait_ns > 0),
        other => panic!("expected Pace, got {other:?}"),
    }
    let snap = table.snapshot(&id, &nominal(), 0).unwrap();
    // Debt halved in time while preserving byte debt; not reset to 0.
    assert_eq!(snap.byte_tat_ns, 500_000_500);
    assert_eq!(snap.quota_id, Some(QuotaProfileId(5)));
    assert_eq!(table.active_slots(), 1);
}

#[test]
fn throttle_window_snapshots_and_idle_reclaim() {
    let table = PrincipalMeterTable::new();
    let id = VerifiedIdentity::domain_member(0, uid(7000), uid(7000), 1);
    let prof = profile(1_000_000, 100_000, u32::MAX, u16::MAX, 1, 0);
    let qid = Some(QuotaProfileId(2));
    assert_eq!(
        table.charge_request(
            &id,
            &prof,
            qid,
            &nominal(),
            RequestKind::Data { bytes: 150_000, is_bulk_stream_open: false },
            0,
            640,
            false,
            None,
        ),
        QuotaVerdict::Reject { reason: QuotaRejectReason::RateLimitExceeded }
    );
    let snap = table.snapshot(&id, &nominal(), 640).unwrap();
    assert_eq!(snap.throttle_events_window, 1);
    assert!(snap.shaping_active);
    assert_eq!(snap.last_activity_ms, 640);
    let next_window = table.snapshot(&id, &nominal(), 704).unwrap();
    assert_eq!(next_window.throttle_events_window, 0);
    assert!(!next_window.shaping_active);

    // Open fid prevents reclamation.
    let (receipt, _) = allow(table.charge_request(
        &id,
        &prof,
        qid,
        &nominal(),
        RequestKind::Metadata { mints_stateful_fid: true },
        1,
        1,
        false,
        None,
    ));
    assert_eq!(table.reclaim_idle(u64::MAX, u64::MAX >> 6), 0);
    assert_eq!(table.active_slots(), 1);
    // Rollback releases fid and idle meter, allowing reclaim.
    table.rollback_charge(receipt, 1);
    assert_eq!(table.reclaim_idle(u64::MAX, u64::MAX >> 6), 1);
    assert_eq!(table.active_slots(), 0);

    // Fixed capacity: open FIDs protect slots; release makes them reclaimable.
    let full = PrincipalMeterTable::new();
    let holding = profile(1_000_000, 100_000, u32::MAX, 1, 1, 0);
    let mut tokens = Vec::new();
    let mut hit_full = false;
    for value in 1..=(TOTAL_SLOTS as u32 * 4) {
        let member = VerifiedIdentity::domain_member(0, uid(u64::from(value)), uid(u64::from(value)), 1);
        let verdict = full.charge_request(
            &member,
            &holding,
            Some(QuotaProfileId(2)),
            &nominal(),
            RequestKind::Metadata { mints_stateful_fid: true },
            1,
            1,
            false,
            None,
        );
        if matches!(verdict, QuotaVerdict::Reject { reason: QuotaRejectReason::TableFull }) {
            hit_full = true;
            break;
        }
        let receipt_here = receipt_of(&verdict);
        tokens.push(receipt_here.fid_token().expect("fid token"));
    }
    assert!(hit_full, "fixed table must reject when a shard is exhausted");
    let held = full.active_slots();
    assert!(held > 0 && held <= TOTAL_SLOTS);
    assert_eq!(full.reclaim_idle(u64::MAX, u64::MAX >> 6), 0);
    for token in tokens {
        full.release_fid(token);
    }
    assert_eq!(full.reclaim_idle(u64::MAX, u64::MAX >> 6), held);
    assert_eq!(full.active_slots(), 0);
}
