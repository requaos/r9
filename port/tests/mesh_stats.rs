#![forbid(unsafe_code)]

use port::mesh_stats::{
    CoherentFeedbackRecord, ConnFlags, ConnStatWire, EdgeFlags, MeshEdgeStatWire,
    PaginationError, StatDecodeError, StatEncodeError, decode_r9cs, decode_r9ms, encode_r9cs,
    encode_r9ms, format_r9cs_text, format_r9ms_line, page_record_range,
    validate_r9ms_v1_semantics,
};

fn hex(bytes: &str) -> Vec<u8> {
    let clean: String = bytes.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn r9cs_golden_roundtrip_and_text_parity() {
    let raw = hex(include_str!("../../docs/mesh-telemetry/fixtures/r9cs-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("fixture hex"));
    let decoded: ConnStatWire = decode_r9cs(&raw).unwrap();
    assert_eq!(decoded.window_ms, 960);
    assert_eq!(decoded.flags, ConnFlags::from_bits_truncate(0x07));
    assert_eq!(decoded.rx_bps, 1_024_000);
    assert_eq!(encode_r9cs(&decoded), raw.as_slice());
    assert_eq!(format_r9cs_text(&decoded).as_str(), CONN_TEXT);
}

const CONN_TEXT: &str = "version 1\nwindow_ms 960\nflags 0x00000007\nrx_bps 1024000\ntx_bps 512000\ntotal_rx 983040\ntotal_tx 491520\nsrtt_us 400\nrttvar_us 50\nmin_rtt_us 380\ninflight_bytes 0\ndrops 0\n";

const R9MS_GOLDEN_HEX: &str = "52394d5307000000000102030405060708090a0b0c0d0e0f02e803000000000000071000c003000001002600e0f20405000000000000c000000000000030ed140200000000309a1200000000640200002c0000008601000000000100030000002a00000000000000";
const R9CF_GOLDEN_HEX: &str = "5239434630303031010001000300000007000000c0030000000102030405060708090a0b0c0d0e0f02e803000000000000070000000000000100000001000000e803000000000000090000000000000040f600000000000000fa000000000000640200002c000000860100000000010002000000010000000300000000000000110000000000000000040004000333000004000400033300";

#[test]
fn r9ms_golden_roundtrip_identity_and_text() {
    let raw = hex(R9MS_GOLDEN_HEX);
    assert_eq!(raw.len(), 104);
    let row = decode_r9ms(&raw).unwrap();
    assert_eq!(row.policy_seq, 42);
    assert_eq!(row.feedback_scale_q8, 38);
    assert_eq!(row.state_flags.bits(), 0x10);
    assert_eq!(
        row.owner,
        port::mesh_stats::OwnerKind::DomainMemberUid {
            uid: crypto::identity::Uid::new(1000).unwrap()
        }
    );
    assert_eq!(encode_r9ms(&row).unwrap(), raw.as_slice());
    let line = format_r9ms_line(&row);
    assert!(line.contains("scale_q8=38"));
    assert!(line.contains("shaping=1"));
    assert!(line.contains("drops=3"));
    assert!(line.contains("min_rtt_us=390"));

    // Checked policy sequence encoding never truncates.
    let mut overflow = row.clone();
    overflow.policy_seq = (u32::MAX as u64) + 1;
    assert_eq!(encode_r9ms(&overflow), Err(StatEncodeError::PolicySeqOverflow));
}

#[test]
fn malformed_codecs_reject_strictly() {
    let mut raw = vec![0u8; 104];
    raw[..4].copy_from_slice(b"R9MS");
    raw[43] = 1;
    assert_eq!(decode_r9ms(&raw), Err(StatDecodeError::NonZeroReservedPad));
    let mut cs = vec![0u8; 64];
    cs[..8].copy_from_slice(b"R9CS0001");
    cs[8..12].copy_from_slice(&961u32.to_le_bytes());
    assert_eq!(decode_r9cs(&cs), Err(StatDecodeError::InvalidWindow));
    assert!(matches!(decode_r9ms(&raw[..103]), Err(StatDecodeError::Truncated)));
}

#[test]
fn typed_flag_translation_never_crosses_namespaces() {
    let conn = ConnFlags::DEGRADED | ConnFlags::SOFT_MOUNT | ConnFlags::BULK_ACTIVE;
    let edge = conn.to_edge_overlap();
    assert!(edge.contains(EdgeFlags::DEGRADED));
    assert!(edge.contains(EdgeFlags::SOFT_MOUNT));
    assert!(!edge.contains(EdgeFlags::RBAC_SHAPING));
    let back = EdgeFlags::RBAC_SHAPING.to_conn_overlap();
    assert!(back.contains(ConnFlags::RBAC_SHAPING));
    assert!(!back.contains(ConnFlags::BULK_ACTIVE));
}

#[test]
fn coherent_feedback_record_golden_and_validation() {
    let raw = hex(R9CF_GOLDEN_HEX);
    assert_eq!(raw.len(), 152);
    let record = CoherentFeedbackRecord::decode(&raw).unwrap();
    assert_eq!(record.policy_seq, 4_294_967_297);
    assert_eq!(record.base_fp10, [1024, 1024, 768, 51]);
    assert_eq!(record.encode().unwrap(), raw.as_slice());
}

#[test]
fn pagination_is_record_aligned_strict_and_distinct_from_eof() {
    assert_eq!(page_record_range(2, 104, 0, 104), Ok(0..1));
    assert_eq!(page_record_range(2, 104, 104, 104), Ok(1..2));
    assert_eq!(page_record_range(2, 104, 208, 104), Ok(2..2));
    assert_eq!(page_record_range(2, 104, 0, 103), Err(PaginationError::ShortBuffer));
    assert_eq!(page_record_range(2, 104, 1, 104), Err(PaginationError::InvalidOffset));
    assert_eq!(page_record_range(2, 104, 0, 207), Ok(0..1));
    assert_eq!(page_record_range(0, 104, 0, 104), Ok(0..0));
    assert_eq!(page_record_range(0, 104, 0, 103), Err(PaginationError::ShortBuffer));
}

#[test]
fn decode_fixture_malformed_cases() {
    let text = include_str!("../../docs/mesh-telemetry/fixtures/r9ms-v1-golden.json");
    assert!(text.contains("\"nonzero_pad\""));
    // Full fixture sweep is executed in the implementation oracle once the
    // vector loader lands; this slice fails until the codec module exists.
    let _ = MeshEdgeStatWire::default();
}

#[test]
fn fixture_malformed_identity_and_text_vectors() {
    // R9CS malformed vectors.
    let cs_hex = include_str!("../../docs/mesh-telemetry/fixtures/r9cs-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("r9cs fixture hex");
    let cs = hex(cs_hex);
    let mut short = cs.clone();
    short.pop();
    assert!(matches!(decode_r9cs(&short), Err(StatDecodeError::Truncated)));
    let mut trailing = cs.clone();
    trailing.push(0);
    assert!(matches!(decode_r9cs(&trailing), Err(StatDecodeError::TrailingBytes)));
    let mut bad_magic = cs.clone();
    bad_magic[7] = b'2';
    assert!(matches!(decode_r9cs(&bad_magic), Err(StatDecodeError::BadMagic)));
    let mut reserved_flag = cs.clone();
    reserved_flag[12..16].copy_from_slice(&0x100u32.to_le_bytes());
    assert!(matches!(decode_r9cs(&reserved_flag), Err(StatDecodeError::ReservedFlags)));
    let mut window = cs.clone();
    window[8..12].copy_from_slice(&961u32.to_le_bytes());
    assert!(matches!(decode_r9cs(&window), Err(StatDecodeError::InvalidWindow)));

    // R9MS malformed vectors + exact golden text line.
    let ms = hex(R9MS_GOLDEN_HEX);
    let row = decode_r9ms(&ms).unwrap();
    assert_eq!(
        format_r9ms_line(&row),
        "7 000102030405060708090a0b0c0d0e0f owner_uid=1000 auth_tier=2 lanes=0x07 flags=0x0010 window_ms=960 hop_count=1 rx_bps=84210400 tx_bps=12582912 total_rx=8941023232 total_tx=312094720 srtt_us=612 rttvar_us=44 min_rtt_us=390 inflight=65536 drops=3 policy_seq=42 scale_q8=38 shaping=1"
    );
    let mut semantic = ms.clone();
    semantic[42] = 12;
    let decoded = decode_r9ms(&semantic).unwrap();
    assert_eq!(
        validate_r9ms_v1_semantics(&decoded),
        Err(StatDecodeError::InvalidQ8)
    );
    let decode_cases: Vec<(Box<dyn Fn(&mut Vec<u8>)>, StatDecodeError)> = vec![
        (Box::new(|b: &mut Vec<u8>| b[43] = 1), StatDecodeError::NonZeroReservedPad),
        (Box::new(|b: &mut Vec<u8>| b[104 - 1] = 1), StatDecodeError::NonZeroReservedPad),
        (Box::new(|b: &mut Vec<u8>| b[33] = 0x08), StatDecodeError::ReservedLanes),
        (Box::new(|b: &mut Vec<u8>| b[34] = 0x20), StatDecodeError::ReservedFlags),
        (
            Box::new(|b: &mut Vec<u8>| b[36..40].copy_from_slice(&961u32.to_le_bytes())),
            StatDecodeError::InvalidWindow,
        ),
        (
            Box::new(|b: &mut Vec<u8>| {
                b[24] = 3;
                b[25..33].fill(0);
            }),
            StatDecodeError::InvalidOwner,
        ),
        (
            Box::new(|b: &mut Vec<u8>| {
                b[24] = 2;
                b[25..33].fill(0);
            }),
            StatDecodeError::InvalidOwner,
        ),
    ];
    for (mutate, expect) in decode_cases {
        let mut bad = ms.clone();
        mutate(&mut bad);
        assert_eq!(decode_r9ms(&bad), Err(expect));
    }
    assert!(matches!(decode_r9ms(&ms[..103]), Err(StatDecodeError::Truncated)));
    let mut trailing = ms.clone();
    trailing.push(0);
    assert!(matches!(decode_r9ms(&trailing), Err(StatDecodeError::TrailingBytes)));

    // Full-width explicit owner kinds (no Sentinels or u32 truncation).
    use crypto::identity::Uid;
    use port::mesh_stats::OwnerKind;
    assert_eq!(OwnerKind::from_wire(0, 0), Ok(OwnerKind::Anonymous));
    assert!(OwnerKind::from_wire(0, 0xFFFF_FFFF).is_err());
    assert_eq!(
        OwnerKind::from_wire(1, (1u64 << 63) + 1),
        Ok(OwnerKind::FederatedUid { uid: Uid::new((1u64 << 63) + 1).unwrap() })
    );
    assert_eq!(
        OwnerKind::from_wire(2, 1000),
        Ok(OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() })
    );
    assert_eq!(OwnerKind::from_wire(0xFF, 0), Ok(OwnerKind::SystemPool));
    assert!(OwnerKind::from_wire(0xFF, 1).is_err());
    assert!(OwnerKind::from_wire(1, 0).is_err());
    assert!(OwnerKind::from_wire(2, 0).is_err());
    assert!(OwnerKind::from_wire(3, 0).is_err());

    // R9CF malformed vectors.
    let cf = hex(R9CF_GOLDEN_HEX);
    assert_eq!(CoherentFeedbackRecord::decode(&cf[..151]), Err(StatDecodeError::Truncated));
    let mut cf_bad = cf.clone();
    cf_bad[8..10].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::UnsupportedVersion)
    );
    let mut cf_bad = cf.clone();
    cf_bad[10..12].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::UnsupportedAlgorithm)
    );
    let mut cf_bad = cf.clone();
    cf_bad[12..14].copy_from_slice(&4u16.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::ReservedFlags)
    );
    let mut cf_bad = cf.clone();
    cf_bad[14..16].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::NonZeroReserved)
    );
    let mut cf_bad = cf.clone();
    cf_bad[80..88].copy_from_slice(&5000u64.to_le_bytes());
    cf_bad[88..96].copy_from_slice(&4000u64.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::InvalidWindow)
    );
    let mut cf_bad = cf.clone();
    cf_bad[50] = 1;
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::NonZeroReserved)
    );

    // A full-width UID survives both independent telemetry codecs.
    let mut high = row.clone();
    high.owner = OwnerKind::DomainMemberUid { uid: Uid::new((1 << 53) + 1).unwrap() };
    let encoded = encode_r9ms(&high).unwrap();
    assert_eq!(decode_r9ms(&encoded).unwrap().owner, high.owner);
    let mut fb = CoherentFeedbackRecord::default();
    fb.owner = OwnerKind::FederatedUid { uid: Uid::new(u64::MAX).unwrap() };
    let encoded = fb.encode().unwrap();
    assert_eq!(CoherentFeedbackRecord::decode(&encoded).unwrap().owner, fb.owner);
}
