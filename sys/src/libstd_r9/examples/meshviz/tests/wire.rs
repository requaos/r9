#![forbid(unsafe_code)]

use crypto::identity::Uid;
use ds::gcra::{
    CongestionRegime, ReconstructionProvenance, compute_feedback_scales_with, encode_anon_q8,
};
use ds::rate_ring::RateRingSnapshot;
use meshviz::wire::{
    coherent_scales_match as wire_coherent_scales_match, decode_r9cf_page, decode_r9cs,
    decode_r9ms, decode_r9ms_page, decode_r9ms_semantic, encode_anon_q8 as wire_q8,
    encode_r9cf_page, encode_r9cs, encode_r9ms, encode_r9ms_page, format_r9cs_text_with_drops,
    format_r9ms_line, page_record_range, reconstruct_inspector_coherent,
    reconstruct_inspector_r9ms, validate_r9ms_v1_semantics, CoherentExpectation,
    CoherentFeedbackRecord, CoherentFlags, ConnFlags, EdgeFlags, MeshEdgeStatWire, OwnerKind,
    PaginationCursor, RecordFormat, SnapshotToken, WireError, MAX_RECORDS_PER_READ,
    MAX_RESPONSE_BYTES, OWNER_KIND_ANONYMOUS, OWNER_KIND_DOMAIN_MEMBER, OWNER_KIND_FEDERATED,
    SYSTEM_OWNER_TIER,
};

fn hex_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert!(bytes.len() % 2 == 0);
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let nibble = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        other => panic!("bad hex digit {}", other as char),
    };
    for pair in bytes.chunks_exact(2) {
        out.push((nibble(pair[0]) << 4) | nibble(pair[1]));
    }
    out
}

const R9MS_HEX: &str = "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000";

const R9MS_LINE: &str = "7 000102030405060708090a0b0c0d0e0f owner_uid=1000 auth_tier=2 lanes=0x07 flags=0x0010 window_ms=960 hop_count=1 rx_bps=84210400 tx_bps=12582912 total_rx=8941023232 total_tx=312094720 srtt_us=612 rttvar_us=44 min_rtt_us=390 inflight=65536 drops=3 policy_seq=42 scale_q8=38 shaping=1";

const R9CF_HEX: &str = "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300";

const OLD_R9MS_96_HEX: &str = "52394d5307000000000102030405060708090a0b0c0d0e0fe803000002071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a000000";
const OLD_R9CF_144_HEX: &str = "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0fe8030000020700000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300";

const R9CS_HEX: &str = "5239435330303031c00300000700000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c01000000000000";

const R9CS_TEXT: &str = "version 1\nwindow_ms 960\nflags 0x00000007\nrx_bps 1024000\ntx_bps 512000\ntotal_rx 983040\ntotal_tx 491520\nsrtt_us 400\nrttvar_us 50\nmin_rtt_us 380\ninflight_bytes 0\ndrops 0\n";

#[test]
fn r9ms_golden_decodes_reencodes_and_matches_text_parity() {
    let bytes = hex_bytes(R9MS_HEX);
    assert_eq!(bytes.len(), 104);
    let row = decode_r9ms(&bytes).expect("golden R9MS");
    assert_eq!(row.conv_id, 7);
    assert_eq!(
        row.peer_node_id,
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
    );
    assert_eq!(
        row.owner,
        OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() }
    );
    assert_eq!(row.active_lanes, 7);
    assert_eq!(row.state_flags, EdgeFlags::RBAC_SHAPING);
    assert_eq!(row.window_ms, 960);
    assert_eq!(row.hop_count_est, 1);
    assert_eq!(row.feedback_scale_q8, 38);
    assert_eq!(row.rx_bps, 84_210_400);
    assert_eq!(row.tx_bps, 12_582_912);
    assert_eq!(row.total_rx_bytes, 8_941_023_232);
    assert_eq!(row.total_tx_bytes, 312_094_720);
    assert_eq!(row.srtt_us, 612);
    assert_eq!(row.rttvar_us, 44);
    assert_eq!(row.min_rtt_us, 390);
    assert_eq!(row.inflight_bytes, 65536);
    assert_eq!(row.drop_count, 3);
    assert_eq!(row.policy_seq, 42);
    assert_eq!(validate_r9ms_v1_semantics(&row), Ok(()));
    assert_eq!(encode_r9ms(&row).expect("encode"), bytes);
    assert_eq!(format_r9ms_line(&row), R9MS_LINE);
}

#[test]
fn r9ms_owner_identity_cases_are_strict() {
    let cases = [
        ("anonymous", OWNER_KIND_ANONYMOUS, 0u64, true),
        ("federated", OWNER_KIND_FEDERATED, 0x8000_0200, true),
        ("domain_member", OWNER_KIND_DOMAIN_MEMBER, 1000, true),
        ("system_pool", SYSTEM_OWNER_TIER, 0, true),
        ("reserved_kind", 3, 0, false),
        ("anon_nonzero_uid", OWNER_KIND_ANONYMOUS, 1, false),
        ("anon_old_sentinel_uid", OWNER_KIND_ANONYMOUS, 0xFFFF_FFFF, false),
        ("system_nonzero_uid", SYSTEM_OWNER_TIER, 1, false),
        ("federated_zero_uid", OWNER_KIND_FEDERATED, 0, false),
        ("member_zero_uid", OWNER_KIND_DOMAIN_MEMBER, 0, false),
        ("federated_high_uid", OWNER_KIND_FEDERATED, (1u64 << 63) + 1, true),
        ("member_high_uid", OWNER_KIND_DOMAIN_MEMBER, 1u64 << 63, true),
        ("federated_max_uid", OWNER_KIND_FEDERATED, u64::MAX, true),
    ];
    for (name, kind, uid, valid) in cases {
        let result = OwnerKind::from_wire(kind, uid);
        assert_eq!(result.is_ok(), valid, "owner identity case {name}");
        if let Ok(owner) = result {
            assert_eq!(owner.to_wire(), (kind, uid), "roundtrip {name}");
        }
    }
    assert_eq!(
        OwnerKind::SystemPool.to_wire(),
        (SYSTEM_OWNER_TIER, 0),
        "system pool kind with UID 0 never aliases anonymous"
    );
    assert_eq!(OwnerKind::Anonymous.to_wire(), (OWNER_KIND_ANONYMOUS, 0));
}

#[test]
fn r9ms_malformed_vectors_match_golden_errors() {
    let cases = [
        ("short", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a000000000000", WireError::Truncated),
        ("trailing", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a0000000000000000", WireError::TrailingBytes),
        ("bad_magic", "52394d5407000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::BadMagic),
        ("nonzero_pad_byte43", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002601e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::NonZeroReservedPad),
        ("nonzero_pad_tail", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000001", WireError::NonZeroReservedPad),
        ("reserved_edge_flag", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000073000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::ReservedFlags),
        ("reserved_lane", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000081000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::ReservedLanes),
        ("window_over_960", "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c103000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidWindow),
        ("invalid_owner_kind", "52394d5307000000000102030405060708090a0b0c0d0e0f030000000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidOwner),
        ("anon_old_sentinel_uid", "52394d5307000000000102030405060708090a0b0c0d0e0f00ffffffff00000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidOwner),
        ("system_nonzero_uid", "52394d5307000000000102030405060708090a0b0c0d0e0fff0100000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidOwner),
        ("federated_zero_uid", "52394d5307000000000102030405060708090a0b0c0d0e0f010000000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidOwner),
        ("member_zero_uid", "52394d5307000000000102030405060708090a0b0c0d0e0f020000000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000", WireError::InvalidOwner),
    ];
    for (name, hex, expected) in cases {
        assert_eq!(decode_r9ms(&hex_bytes(hex)), Err(expected), "malformed {name}");
    }
}

#[test]
fn old_narrow_layouts_and_sentinels_are_rejected() {
    let old_r9ms = hex_bytes(OLD_R9MS_96_HEX);
    let old_r9cf = hex_bytes(OLD_R9CF_144_HEX);
    assert_eq!(decode_r9ms(&old_r9ms), Err(WireError::Truncated));
    assert_eq!(CoherentFeedbackRecord::decode(&old_r9cf), Err(WireError::Truncated));
    // Padding an old narrow record to the new width does not make it valid.
    let mut padded_old_r9ms = old_r9ms.clone();
    padded_old_r9ms.extend_from_slice(&[0u8; 8]);
    assert_eq!(decode_r9ms(&padded_old_r9ms), Err(WireError::NonZeroReservedPad));
    let mut padded_old_r9cf = old_r9cf.clone();
    padded_old_r9cf.extend_from_slice(&[0u8; 8]);
    assert!(CoherentFeedbackRecord::decode(&padded_old_r9cf).is_err());
}

#[test]
fn r9cf_golden_decodes_reencodes_and_malformed_vectors_match() {
    let bytes = hex_bytes(R9CF_HEX);
    assert_eq!(bytes.len(), 152);
    let record = CoherentFeedbackRecord::decode(&bytes).expect("golden R9CF");
    assert_eq!(record.version, 1);
    assert_eq!(record.algorithm_version, 1);
    assert_eq!(record.flags, CoherentFlags::HEAVY_CONGESTION | CoherentFlags::SHAPING_ACTIVE);
    assert_eq!(record.conv_id, 7);
    assert_eq!(record.window_ms, 960);
    assert_eq!(
        record.owner,
        OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() }
    );
    assert_eq!(record.active_lanes, 7);
    assert_eq!(record.policy_seq, 4_294_967_297);
    assert_eq!(record.feedback_tick, 1000);
    assert_eq!(record.published_generation, 9);
    assert_eq!(record.window_start_ms, 63_040);
    assert_eq!(record.window_end_ms, 64_000);
    assert_eq!(record.srtt_us, 612);
    assert_eq!(record.rttvar_us, 44);
    assert_eq!(record.min_rtt_us, 390);
    assert_eq!(record.inflight_bytes, 65536);
    assert_eq!(record.prev_drop_count, 2);
    assert_eq!(record.window_drop_count, 1);
    assert_eq!(record.total_auth_drops, 3);
    assert_eq!(record.total_security_rejects, 17);
    assert_eq!(record.base_fp10, [1024, 1024, 768, 51]);
    assert_eq!(record.elastic_fp10, [1024, 1024, 768, 51]);
    assert_eq!(record.encode().expect("encode").as_slice(), bytes.as_slice());

    let malformed = [
        ("short", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c0000008601000000000100020000000100000003000000000000001100000000000000000400040003330000040004000333", WireError::Truncated),
        ("trailing", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c00000086010000000001000200000001000000030000000000000011000000000000000004000400033300000400040003330000", WireError::TrailingBytes),
        ("bad_magic", "5239434630303032010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::BadMagic),
        ("bad_version", "5239434630303031020001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::UnsupportedVersion),
        ("bad_algorithm", "5239434630303031010002000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::UnsupportedAlgorithm),
        ("reserved_flag", "5239434630303031010001000400000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::ReservedFlags),
        ("nonzero_reserved0", "5239434630303031010001000300010007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::NonZeroReserved),
        ("nonzero_reserved50", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070100000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::NonZeroReserved),
        ("window_inverted", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e80300000000000009000000000000008813000000000000a00f000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::InvalidWindow),
        ("invalid_owner_kind", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f030000000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::InvalidOwner),
        ("anon_old_sentinel_uid", "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f00ffffffff00000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300", WireError::InvalidOwner),
    ];
    for (name, hex, expected) in malformed {
        assert_eq!(
            CoherentFeedbackRecord::decode(&hex_bytes(hex)),
            Err(expected),
            "malformed {name}"
        );
    }
    let mut invalid_scale = record.clone();
    invalid_scale.base_fp10[3] = 50;
    assert_eq!(invalid_scale.encode(), Err(WireError::InvalidScale));
}

#[test]
fn r9cs_text_parity_and_typed_flag_translation_are_named_not_positional() {
    let bytes = hex_bytes(R9CS_HEX);
    let row = decode_r9cs(&bytes).expect("golden R9CS");
    assert_eq!(row.window_ms, 960);
    assert_eq!(row.flags, ConnFlags::CONTROL_ACTIVE | ConnFlags::METADATA_ACTIVE | ConnFlags::BULK_ACTIVE);
    assert_eq!(row.rx_bps, 1_024_000);
    assert_eq!(format_r9cs_text_with_drops(&row, 0), R9CS_TEXT);
    assert_eq!(encode_r9cs(&row).expect("encode"), bytes);

    // Connection activity bits have no edge counterpart and are dropped by name.
    assert!(ConnFlags::CONTROL_ACTIVE.to_edge_overlap().is_empty());
    assert!(ConnFlags::METADATA_ACTIVE.to_edge_overlap().is_empty());
    assert!(ConnFlags::BULK_ACTIVE.to_edge_overlap().is_empty());
    assert_eq!(
        ConnFlags::DEGRADED.to_edge_overlap(),
        EdgeFlags::DEGRADED
    );
    assert_eq!(
        ConnFlags::RBAC_SHAPING.to_edge_overlap(),
        EdgeFlags::RBAC_SHAPING
    );
    assert_eq!(
        EdgeFlags::RBAC_SHAPING.to_conn_overlap(),
        ConnFlags::RBAC_SHAPING
    );
    assert_eq!(EdgeFlags::DEGRADED.to_conn_overlap(), ConnFlags::DEGRADED);
    // DEGRADED must never turn into shaping and vice versa.
    assert!(!ConnFlags::DEGRADED.to_edge_overlap().contains(EdgeFlags::RBAC_SHAPING));
    assert!(!EdgeFlags::RBAC_SHAPING.to_conn_overlap().contains(ConnFlags::DEGRADED));
    // Shared named bits round-trip exactly; activity bits are not invented.
    let all_shared = ConnFlags::SOFT_MOUNT
        | ConnFlags::DEGRADED
        | ConnFlags::REKEYING
        | ConnFlags::RELAY_HOP
        | ConnFlags::RBAC_SHAPING;
    assert_eq!(all_shared.to_edge_overlap().to_conn_overlap(), all_shared);
    assert_eq!(
        EdgeFlags::KNOWN_BITS,
        EdgeFlags::SOFT_MOUNT.bits()
            | EdgeFlags::DEGRADED.bits()
            | EdgeFlags::REKEYING.bits()
            | EdgeFlags::RELAY_HOP.bits()
            | EdgeFlags::RBAC_SHAPING.bits()
    );
}

#[test]
fn r9cs_malformed_vectors_match_golden_errors() {
    let cases = [
        ("short", "5239435330303031c00300000700000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c010000000000", WireError::Truncated),
        ("trailing", "5239435330303031c00300000700000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c0100000000000000", WireError::TrailingBytes),
        ("bad_magic", "5239435330303032c00300000700000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c01000000000000", WireError::BadMagic),
        ("reserved_flag", "5239435330303031c00300000001000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c01000000000000", WireError::ReservedFlags),
        ("window_over_960", "5239435330303031c10300000700000000a00f000000000000d007000000000000000f0000000000008007000000000090010000320000007c01000000000000", WireError::InvalidWindow),
    ];
    for (name, hex, expected) in cases {
        assert_eq!(decode_r9cs(&hex_bytes(hex)), Err(expected), "malformed {name}");
    }
    let mut bad_flags = decode_r9cs(&hex_bytes(R9CS_HEX)).unwrap();
    bad_flags.flags = ConnFlags(0x100);
    assert_eq!(encode_r9cs(&bad_flags), Err(WireError::ReservedFlags));
}

#[test]
fn q8_canonical_vectors_and_semantic_range() {
    let vectors = [
        (51u16, 13u8),
        (154, 38),
        (256, 64),
        (665, 166),
        (768, 191),
        (1024, 255),
    ];
    for (fp10, q8) in vectors {
        assert_eq!(encode_anon_q8(fp10), q8);
        assert_eq!(wire_q8(fp10), q8);
    }
    let mut row = decode_r9ms(&hex_bytes(R9MS_HEX)).unwrap();
    for reserved in [0u8, 1, 12] {
        row.feedback_scale_q8 = reserved;
        let encoded = encode_r9ms(&row).expect("structural encode accepts any q8");
        let structural = decode_r9ms(&encoded).expect("structural decode accepts reserved q8");
        assert_eq!(structural.feedback_scale_q8, reserved);
        assert_eq!(validate_r9ms_v1_semantics(&structural), Err(WireError::InvalidQ8));
        assert_eq!(decode_r9ms_semantic(&encoded), Err(WireError::InvalidQ8));
        assert_eq!(decode_r9ms_page(&encoded), Err(WireError::InvalidQ8));
    }
    row.feedback_scale_q8 = 13;
    assert_eq!(validate_r9ms_v1_semantics(&row), Ok(()));
}

fn fixture_snap(
    srtt_us: u32,
    rttvar_us: u32,
    min_rtt_us: u32,
    rx_bps: u64,
    tx_bps: u64,
    inflight_bytes: u32,
) -> RateRingSnapshot {
    RateRingSnapshot {
        window_ms: 960,
        flags: 0,
        rx_bytes_per_sec: rx_bps,
        tx_bytes_per_sec: tx_bps,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us,
        rttvar_us,
        min_rtt_us,
        inflight_bytes,
        auth_drops_total: 0,
        recent_auth_drops: 0,
        security_rejects_total: 0,
    }
}

fn regime_from_name(name: &str) -> CongestionRegime {
    match name {
        "ColdNominal" | "Nominal" => CongestionRegime::Nominal,
        "ElasticHeadroom" => CongestionRegime::ElasticHeadroom,
        "MildQueueing" => CongestionRegime::MildQueueing,
        "HeavyCongestion" => CongestionRegime::HeavyCongestion,
        other => panic!("unknown regime {other}"),
    }
}

#[test]
fn four_class_fixture_sweep_matches_shared_curve_and_security_isolation() {
    struct Case {
        name: &'static str,
        srtt: u32,
        rttvar: u32,
        min_rtt: u32,
        rx: u64,
        tx: u64,
        inflight: u32,
        drops: u32,
        regime: &'static str,
        base: [u16; 4],
        elastic: [u16; 4],
        heavy: bool,
        q8: u8,
    }
    let cases = [
        Case { name: "cold_nominal", srtt: 0, rttvar: 0, min_rtt: 0, rx: 0, tx: 0, inflight: 0, drops: 0, regime: "ColdNominal", base: [1024; 4], elastic: [1024; 4], heavy: false, q8: 255 },
        Case { name: "cold_authenticated_drop_heavy", srtt: 0, rttvar: 0, min_rtt: 0, rx: 0, tx: 0, inflight: 0, drops: 1, regime: "HeavyCongestion", base: [1024, 665, 256, 51], elastic: [1024, 665, 256, 51], heavy: true, q8: 13 },
        Case { name: "elastic_uncongested", srtt: 400, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "ElasticHeadroom", base: [1024; 4], elastic: [1024, 2048, 1536, 1024], heavy: false, q8: 255 },
        Case { name: "elastic_taper_1_20x", srtt: 468, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "ElasticHeadroom", base: [1024; 4], elastic: [1024, 1541, 1283, 1024], heavy: false, q8: 255 },
        Case { name: "nominal_outside_bdp", srtt: 400, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 20000, drops: 0, regime: "Nominal", base: [1024; 4], elastic: [1024; 4], heavy: false, q8: 255 },
        Case { name: "mild_queue_1_50x", srtt: 585, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "MildQueueing", base: [1024, 1024, 841, 402], elastic: [1024, 1024, 841, 402], heavy: false, q8: 100 },
        Case { name: "mild_jitter_0_40", srtt: 400, rttvar: 160, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "MildQueueing", base: [1024, 1024, 988, 901], elastic: [1024, 1024, 988, 901], heavy: false, q8: 224 },
        Case { name: "jitter_gap_0_30_no_elastic", srtt: 400, rttvar: 120, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "Nominal", base: [1024; 4], elastic: [1024; 4], heavy: false, q8: 255 },
        Case { name: "heavy_interp_1_80x", srtt: 702, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "HeavyCongestion", base: [1024, 905, 598, 120], elastic: [1024, 905, 598, 120], heavy: true, q8: 30 },
        Case { name: "heavy_floor_2_20x", srtt: 858, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "HeavyCongestion", base: [1024, 665, 256, 51], elastic: [1024, 665, 256, 51], heavy: true, q8: 13 },
        Case { name: "heavy_drop_at_idle", srtt: 400, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 1, regime: "HeavyCongestion", base: [1024, 665, 256, 51], elastic: [1024, 665, 256, 51], heavy: true, q8: 13 },
        Case { name: "floor_q_2_2_drop", srtt: 900, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 1, regime: "HeavyCongestion", base: [1024, 665, 256, 51], elastic: [1024, 665, 256, 51], heavy: true, q8: 13 },
        // The golden fixture pins server-published (publisher-server-shaping=false)
        // scales; reconciliation with an active server shaping flag is asserted below.
        Case { name: "server_shaping_suppresses_elastic", srtt: 400, rttvar: 20, min_rtt: 390, rx: 10_000_000, tx: 10_000_000, inflight: 2048, drops: 0, regime: "ElasticHeadroom", base: [1024; 4], elastic: [1024, 2048, 1536, 1024], heavy: false, q8: 255 },
    ];
    for case in cases {
        let snap = fixture_snap(case.srtt, case.rttvar, case.min_rtt, case.rx, case.tx, case.inflight);
        let scales = compute_feedback_scales_with(&snap, case.drops, false);
        assert_eq!(scales.regime, regime_from_name(case.regime), "{}", case.name);
        assert_eq!(scales.base_fp10, case.base, "{}", case.name);
        assert_eq!(scales.elastic_fp10, case.elastic, "{}", case.name);
        assert_eq!(scales.heavy_congestion, case.heavy, "{}", case.name);
        assert_eq!(encode_anon_q8(scales.base_fp10[3]), case.q8, "{}", case.name);

        // A security-reject flood is never a curve input.
        let mut flooded = snap.clone();
        flooded.security_rejects_total = u64::MAX / 2;
        let flooded_scales = compute_feedback_scales_with(&flooded, case.drops, false);
        assert_eq!(flooded_scales, scales, "security rejects changed curve in {}", case.name);
    }

    // Server-shaping reconciliation suppresses elastic borrowing.
    let snap = fixture_snap(400, 20, 390, 10_000_000, 10_000_000, 2048);
    let suppressed = compute_feedback_scales_with(&snap, 0, true);
    assert_eq!(suppressed.elastic_fp10, [1024; 4]);
    assert_eq!(suppressed.regime, CongestionRegime::Nominal);
}

fn golden_r9ms() -> MeshEdgeStatWire {
    decode_r9ms(&hex_bytes(R9MS_HEX)).unwrap()
}

#[test]
fn r9ms_reconstruction_provenance_cold_anchor_and_unknown_drops() {
    let base = golden_r9ms();

    // Unknown baseline is explicit, not zero when no authoritative anchor floor applies.
    let mut unanchored = base.clone();
    unanchored.srtt_us = 400;
    unanchored.rttvar_us = 20;
    unanchored.min_rtt_us = 390;
    unanchored.rx_bps = 10_000_000;
    unanchored.tx_bps = 10_000_000;
    unanchored.inflight_bytes = 2048;
    unanchored.drop_count = 0;
    unanchored.feedback_scale_q8 = 255;
    unanchored.state_flags = EdgeFlags(0);
    let unknown = reconstruct_inspector_r9ms(&unanchored, None, false);
    assert_eq!(unknown.provenance, ReconstructionProvenance::UnknownDrops);
    assert_eq!(unknown.wire_feedback_scale_q8, 255);

    // A tighter authoritative server anchor upgrades the conservative claim.
    let anchored_unknown = reconstruct_inspector_r9ms(&base, None, false);
    assert_eq!(anchored_unknown.provenance, ReconstructionProvenance::ConservativeAnchor);
    assert_eq!(anchored_unknown.wire_feedback_scale_q8, 38);

    // Stale sample overrides all other provenance.
    let stale = reconstruct_inspector_r9ms(&base, Some(2), true);
    assert_eq!(stale.provenance, ReconstructionProvenance::Stale);

    // Cold link applies the canonical conservative anchor, never inverts Q8.
    let mut cold = base.clone();
    cold.srtt_us = 0;
    cold.rttvar_us = 0;
    cold.min_rtt_us = 0;
    cold.drop_count = 0;
    cold.feedback_scale_q8 = 13;
    cold.state_flags = EdgeFlags::RBAC_SHAPING;
    let cold_heavy = reconstruct_inspector_r9ms(&cold, Some(0), false);
    assert_eq!(cold_heavy.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(cold_heavy.regime, CongestionRegime::HeavyCongestion);
    assert_eq!(cold_heavy.base_fp10, [1024, 665, 256, 51]);
    assert_eq!(cold_heavy.elastic_fp10, [1024, 665, 256, 51]);

    let mut cold_mild = cold.clone();
    cold_mild.feedback_scale_q8 = 100;
    let mild = reconstruct_inspector_r9ms(&cold_mild, Some(0), false);
    assert_eq!(mild.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(mild.regime, CongestionRegime::MildQueueing);
    assert_eq!(mild.base_fp10, [1024, 1024, 768, 154]);
    // Different Q8 bytes in the same conservative band do not invent exact FP10.
    let mut cold_mild_2 = cold.clone();
    cold_mild_2.feedback_scale_q8 = 190;
    let mild_2 = reconstruct_inspector_r9ms(&cold_mild_2, Some(0), false);
    assert_eq!(mild_2.base_fp10, mild.base_fp10);
    assert_eq!(mild_2.provenance, ReconstructionProvenance::ColdAnchored);

    let mut cold_nominal = cold.clone();
    cold_nominal.feedback_scale_q8 = 255;
    cold_nominal.state_flags = EdgeFlags(0);
    let nominal = reconstruct_inspector_r9ms(&cold_nominal, Some(0), false);
    assert_eq!(nominal.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(nominal.regime, CongestionRegime::Nominal);
    assert_eq!(nominal.base_fp10, [1024; 4]);
}

fn consistent_coherent_record() -> (CoherentFeedbackRecord, CoherentExpectation) {
    let rx = 10_000_000;
    let tx = 10_000_000;
    let snap = fixture_snap(400, 20, 390, rx, tx, 2048);
    let drops = 1u32;
    let prev = 2u32;
    let scales = compute_feedback_scales_with(&snap, drops, false);
    let mut record = CoherentFeedbackRecord {
        conv_id: 7,
        window_ms: 960,
        peer_node_id: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 7,
        policy_seq: 4_294_967_297,
        feedback_tick: 1000,
        published_generation: 9,
        window_start_ms: 63_040,
        window_end_ms: 64_000,
        srtt_us: snap.srtt_us,
        rttvar_us: snap.rttvar_us,
        min_rtt_us: snap.min_rtt_us,
        inflight_bytes: snap.inflight_bytes,
        prev_drop_count: prev,
        window_drop_count: drops,
        total_auth_drops: u64::from(prev) + u64::from(drops),
        total_security_rejects: 17,
        base_fp10: scales.base_fp10,
        elastic_fp10: scales.elastic_fp10,
        ..CoherentFeedbackRecord::default()
    };
    if scales.heavy_congestion {
        record.flags |= CoherentFlags::HEAVY_CONGESTION;
    }
    if scales.shaping_active() {
        record.flags |= CoherentFlags::SHAPING_ACTIVE;
    }
    let expect = CoherentExpectation::new(1000, Some(prev), 63_040, 64_000, rx, tx);
    (record, expect)
}

#[test]
fn coherent_feedback_exact_match_and_conservative_fallbacks() {
    let (record, expect) = consistent_coherent_record();
    let bytes = record.encode().expect("coherent encode");
    let decoded = CoherentFeedbackRecord::decode(&bytes).expect("coherent decode");
    assert_eq!(decoded, record);

    assert!(wire_coherent_scales_match(
        record.srtt_us,
        record.rttvar_us,
        record.min_rtt_us,
        expect.rx_bps,
        expect.tx_bps,
        record.inflight_bytes,
        record.window_drop_count,
        record.base_fp10,
        record.elastic_fp10
    ));
    assert!(meshviz::wire::coherent_feedback_scales_match(&decoded, &expect));
    let synced = reconstruct_inspector_coherent(&decoded, &expect, false);
    assert_eq!(synced.provenance, ReconstructionProvenance::Synchronized);
    assert_eq!(synced.base_fp10, record.base_fp10);
    assert_eq!(synced.elastic_fp10, record.elastic_fp10);
    assert_eq!(synced.wire_feedback_scale_q8, encode_anon_q8(record.base_fp10[3]));
    assert_eq!(synced.member_metadata_fp10, 1024);
    assert!(synced.server_shaping_active);

    // Security reject count is separate telemetry and never breaks exact sync.
    let mut flooded = decoded.clone();
    flooded.total_security_rejects = u64::MAX / 3;
    assert!(meshviz::wire::coherent_feedback_scales_match(&flooded, &expect));
    let flooded_result = reconstruct_inspector_coherent(&flooded, &expect, false);
    assert_eq!(flooded_result.provenance, ReconstructionProvenance::Synchronized);
    assert_eq!(flooded_result.base_fp10, synced.base_fp10);
    assert_eq!(flooded_result.elastic_fp10, synced.elastic_fp10);

    // Tick mismatch: no Synchronized claim.
    let wrong_tick = CoherentExpectation { feedback_tick: 1001, ..expect };
    assert!(!meshviz::wire::coherent_feedback_scales_match(&decoded, &wrong_tick));
    let conservative = reconstruct_inspector_coherent(&decoded, &wrong_tick, false);
    assert_ne!(conservative.provenance, ReconstructionProvenance::Synchronized);
    assert!(matches!(
        conservative.provenance,
        ReconstructionProvenance::ConservativeAnchor | ReconstructionProvenance::UnknownDrops
    ));

    // Baseline mismatch.
    let wrong_baseline = CoherentExpectation { prev_drop_count: Some(1), ..expect };
    assert!(!meshviz::wire::coherent_feedback_scales_match(&decoded, &wrong_baseline));
    assert_ne!(
        reconstruct_inspector_coherent(&decoded, &wrong_baseline, false).provenance,
        ReconstructionProvenance::Synchronized
    );

    // Window mismatch.
    let wrong_window = CoherentExpectation { window_start_ms: 63_039, ..expect };
    assert!(!meshviz::wire::coherent_feedback_scales_match(&decoded, &wrong_window));
    assert_ne!(
        reconstruct_inspector_coherent(&decoded, &wrong_window, false).provenance,
        ReconstructionProvenance::Synchronized
    );

    // Published scale tamper.
    let mut tampered = decoded.clone();
    tampered.base_fp10[2] = tampered.base_fp10[2].saturating_sub(1).max(51);
    assert!(!meshviz::wire::coherent_feedback_scales_match(&tampered, &expect));
    let tampered_result = reconstruct_inspector_coherent(&tampered, &expect, false);
    assert_ne!(tampered_result.provenance, ReconstructionProvenance::Synchronized);

    // Algorithm mismatch.
    let mut wrong_algorithm = decoded.clone();
    wrong_algorithm.algorithm_version = 2;
    assert!(!meshviz::wire::coherent_feedback_scales_match(&wrong_algorithm, &expect));
    assert_ne!(
        reconstruct_inspector_coherent(&wrong_algorithm, &expect, false).provenance,
        ReconstructionProvenance::Synchronized
    );

    // Stale and unknown baseline provenance.
    assert_eq!(
        reconstruct_inspector_coherent(&decoded, &expect, true).provenance,
        ReconstructionProvenance::Stale
    );
    let unknown_baseline = CoherentExpectation { prev_drop_count: None, ..expect };
    assert!(!meshviz::wire::coherent_feedback_scales_match(&decoded, &unknown_baseline));
    assert_eq!(
        reconstruct_inspector_coherent(&decoded, &unknown_baseline, false).provenance,
        ReconstructionProvenance::UnknownDrops
    );

    // Cold coherent record: conservative cold anchor, never Synchronized.
    let mut cold = decoded.clone();
    cold.srtt_us = 0;
    cold.rttvar_us = 0;
    cold.min_rtt_us = 0;
    cold.base_fp10 = [1024, 1024, 768, 154];
    cold.elastic_fp10 = [1024, 1024, 768, 154];
    cold.flags = CoherentFlags::SHAPING_ACTIVE;
    let cold_result = reconstruct_inspector_coherent(&cold, &expect, false);
    assert_eq!(cold_result.provenance, ReconstructionProvenance::ColdAnchored);
    assert_eq!(cold_result.regime, CongestionRegime::MildQueueing);
}

fn sample_r9ms(conv_id: u32, peer_tag: u8, drop_count: u32) -> MeshEdgeStatWire {
    MeshEdgeStatWire {
        conv_id,
        peer_node_id: [peer_tag; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        state_flags: EdgeFlags(0),
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 255,
        rx_bps: 1_000_000,
        tx_bps: 1_000_000,
        total_rx_bytes: 0,
        total_tx_bytes: 0,
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 1024,
        drop_count,
        policy_seq: 42,
    }
}

#[test]
fn pagination_is_whole_record_bounded_and_distinguishes_short_buffer_from_eof() {
    assert_eq!(MAX_RECORDS_PER_READ, 512);
    assert_eq!(MAX_RESPONSE_BYTES, 77_824);
    assert_eq!(RecordFormat::R9ms.record_len(), 104);
    assert_eq!(RecordFormat::R9cf.record_len(), 152);

    // Fixture pagination cases.
    assert_eq!(
        page_record_range(RecordFormat::R9ms, 2, 0, 103),
        Err(WireError::ShortBuffer)
    );
    assert_eq!(
        page_record_range(RecordFormat::R9ms, 2, 1, 104),
        Err(WireError::InvalidOffset)
    );
    assert_eq!(page_record_range(RecordFormat::R9ms, 2, 0, 208), Ok(0..2));
    assert_eq!(page_record_range(RecordFormat::R9ms, 2, 0, 207), Ok(0..1));
    assert_eq!(page_record_range(RecordFormat::R9ms, 1, 104, 104), Ok(1..1));
    assert_eq!(page_record_range(RecordFormat::R9ms, 0, 0, 104), Ok(0..0));
    assert_eq!(
        page_record_range(RecordFormat::R9ms, 1000, 0, 512 * 104),
        Ok(0..512)
    );
    assert_eq!(
        page_record_range(RecordFormat::R9ms, 1000, 0, 999 * 104),
        Ok(0..512)
    );
    assert_eq!(
        page_record_range(RecordFormat::R9cf, 2, 0, 151),
        Err(WireError::ShortBuffer)
    );
    assert_eq!(
        page_record_range(RecordFormat::R9cf, 2, 1, 152),
        Err(WireError::InvalidOffset)
    );
    assert_eq!(page_record_range(RecordFormat::R9cf, 2, 0, 304), Ok(0..2));
    assert_eq!(page_record_range(RecordFormat::R9cf, 1, 152, 152), Ok(1..1));

    // >80-record table encodes and decodes as complete pages.
    let rows: Vec<MeshEdgeStatWire> = (0..90)
        .map(|idx| sample_r9ms(idx, (idx % 251) as u8, idx))
        .collect();
    let table = encode_r9ms_page(&rows).expect("encode table");
    assert_eq!(table.len(), 90 * 104);
    assert_eq!(decode_r9ms_page(&table).expect("decode table"), rows);
    let page = &table[0..80 * 104];
    let decoded_page = decode_r9ms_page(page).expect("decode 80-row page");
    assert_eq!(decoded_page.len(), 80);
    let remaining = &table[80 * 104..];
    assert_eq!(decode_r9ms_page(remaining).expect("decode tail").len(), 10);
    assert!(decode_r9ms_page(&[]).expect("true EOF").is_empty());

    // Sub-record buffer and split record are short buffers, never EOF.
    assert_eq!(decode_r9ms_page(&table[..103]), Err(WireError::ShortBuffer));
    assert_eq!(decode_r9ms_page(&table[..105]), Err(WireError::ShortBuffer));
    assert_eq!(decode_r9ms_page(&table[..table.len() - 1]), Err(WireError::ShortBuffer));
    // Oversized response and too many records are rejected.
    let oversized = vec![0u8; MAX_RESPONSE_BYTES + 1];
    assert_eq!(decode_r9ms_page(&oversized), Err(WireError::ResponseTooLarge));
    let too_many = vec![0u8; 513 * 104];
    assert_eq!(decode_r9ms_page(&too_many), Err(WireError::ResponseTooLarge));
    assert_eq!(
        encode_r9ms_page(&vec![rows[0].clone(); 513]),
        Err(WireError::TooManyRecords)
    );
    let mut r9cf = CoherentFeedbackRecord { ..CoherentFeedbackRecord::default() };
    r9cf.peer_node_id = [7; 16];
    let cf_bytes = r9cf.encode().unwrap();
    assert_eq!(decode_r9cf_page(&cf_bytes).unwrap(), vec![r9cf.clone()]);
    assert_eq!(decode_r9cf_page(&cf_bytes[..151]), Err(WireError::ShortBuffer));
    assert!(decode_r9cf_page(&[]).unwrap().is_empty());
    assert_eq!(
        encode_r9cf_page(&vec![r9cf; 513]),
        Err(WireError::TooManyRecords)
    );
}

#[test]
fn pagination_cursor_is_strict_aligned_and_generation_checked() {
    let token = SnapshotToken::new(7, 11);
    let mut cursor = PaginationCursor::new(RecordFormat::R9ms);
    let count = cursor.next_count(80);
    assert_eq!(count, 80 * 104);
    assert_eq!(
        cursor.advance(0, token, 80 * 104, 80),
        Ok(80)
    );
    assert_eq!(cursor.offset(), 80 * 104);
    assert_eq!(cursor.records_collected(), 80);
    assert!(!cursor.is_finished());
    // Stale generation on offset > 0 resets and reports StaleSnapshot.
    let newer = SnapshotToken::new(8, 12);
    assert_eq!(
        cursor.advance(80 * 104, newer, 10 * 104, 80),
        Err(WireError::StaleSnapshot)
    );
    assert_eq!(cursor.offset(), 0, "stale snapshot resets to offset 0");
    assert_eq!(cursor.token(), None);
    assert_eq!(cursor.records_collected(), 0);
    // Restart at offset 0 with the new generation and finish cleanly.
    assert_eq!(cursor.advance(0, newer, 80 * 104, 80), Ok(80));
    assert_eq!(cursor.advance(80 * 104, newer, 10 * 104, 80), Ok(10));
    assert_eq!(cursor.offset(), 90 * 104);
    assert_eq!(cursor.advance(90 * 104, newer, 0, 80), Ok(0));
    assert!(cursor.is_finished());
    assert_eq!(cursor.records_collected(), 90);
    // Unaligned offset and short page are rejected.
    let mut cursor = PaginationCursor::new(RecordFormat::R9ms);
    assert_eq!(cursor.advance(1, token, 104, 80), Err(WireError::InvalidOffset));
    assert_eq!(cursor.advance(0, token, 103, 80), Err(WireError::ShortBuffer));
    assert_eq!(cursor.advance(0, token, 2 * 104, 80), Ok(2));
}
