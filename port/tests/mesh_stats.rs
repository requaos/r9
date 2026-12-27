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

#[test]
fn r9ms_golden_roundtrip_identity_and_text() {
    let raw = hex(include_str!("../../docs/mesh-telemetry/fixtures/r9ms-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("fixture hex"));
    assert_eq!(raw.len(), 96);
    let row = decode_r9ms(&raw).unwrap();
    assert_eq!(row.policy_seq, 42);
    assert_eq!(row.feedback_scale_q8, 38);
    assert_eq!(row.state_flags.bits(), 0x10);
    assert_eq!(row.owner, port::mesh_stats::OwnerKind::DomainMember { uid: 1000 });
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
    let mut raw = vec![0u8; 96];
    raw[..4].copy_from_slice(b"R9MS");
    raw[39] = 1;
    assert_eq!(decode_r9ms(&raw), Err(StatDecodeError::NonZeroReservedPad));
    let mut cs = vec![0u8; 64];
    cs[..8].copy_from_slice(b"R9CS0001");
    cs[8..12].copy_from_slice(&961u32.to_le_bytes());
    assert_eq!(decode_r9cs(&cs), Err(StatDecodeError::InvalidWindow));
    assert!(matches!(decode_r9ms(&raw[..95]), Err(StatDecodeError::Truncated)));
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
    let raw = hex(include_str!("../../docs/mesh-telemetry/fixtures/r9cf-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("fixture hex"));
    assert_eq!(raw.len(), 144);
    let record = CoherentFeedbackRecord::decode(&raw).unwrap();
    assert_eq!(record.policy_seq, 4_294_967_297);
    assert_eq!(record.base_fp10, [1024, 1024, 768, 51]);
    assert_eq!(record.encode().unwrap(), raw.as_slice());
}

#[test]
fn pagination_is_record_aligned_strict_and_distinct_from_eof() {
    assert_eq!(page_record_range(2, 96, 0, 96), Ok(0..1));
    assert_eq!(page_record_range(2, 96, 96, 96), Ok(1..2));
    assert_eq!(page_record_range(2, 96, 192, 96), Ok(2..2));
    assert_eq!(page_record_range(2, 96, 0, 95), Err(PaginationError::ShortBuffer));
    assert_eq!(page_record_range(2, 96, 1, 96), Err(PaginationError::InvalidOffset));
    assert_eq!(page_record_range(2, 96, 0, 191), Ok(0..1));
    assert_eq!(page_record_range(0, 96, 0, 96), Ok(0..0));
    assert_eq!(page_record_range(0, 96, 0, 95), Err(PaginationError::ShortBuffer));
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
    let ms_hex = include_str!("../../docs/mesh-telemetry/fixtures/r9ms-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("r9ms fixture hex");
    let ms = hex(ms_hex);
    let row = decode_r9ms(&ms).unwrap();
    assert_eq!(
        format_r9ms_line(&row),
        "7 000102030405060708090a0b0c0d0e0f owner_uid=1000 auth_tier=2 lanes=0x07 flags=0x0010 window_ms=960 hop_count=1 rx_bps=84210400 tx_bps=12582912 total_rx=8941023232 total_tx=312094720 srtt_us=612 rttvar_us=44 min_rtt_us=390 inflight=65536 drops=3 policy_seq=42 scale_q8=38 shaping=1"
    );
    let mut semantic = ms.clone();
    semantic[38] = 12;
    let decoded = decode_r9ms(&semantic).unwrap();
    assert_eq!(
        validate_r9ms_v1_semantics(&decoded),
        Err(StatDecodeError::InvalidQ8)
    );
    let decode_cases: Vec<(Box<dyn Fn(&mut Vec<u8>)>, StatDecodeError)> = vec![
        (Box::new(|b: &mut Vec<u8>| b[39] = 1), StatDecodeError::NonZeroReservedPad),
        (Box::new(|b: &mut Vec<u8>| b[29] = 0x08), StatDecodeError::ReservedLanes),
        (Box::new(|b: &mut Vec<u8>| b[30] = 0x20), StatDecodeError::ReservedFlags),
        (
            Box::new(|b: &mut Vec<u8>| b[32..36].copy_from_slice(&961u32.to_le_bytes())),
            StatDecodeError::InvalidWindow,
        ),
        (
            Box::new(|b: &mut Vec<u8>| {
                b[24..28].copy_from_slice(&0u32.to_le_bytes());
                b[28] = 3;
            }),
            StatDecodeError::InvalidOwner,
        ),
    ];
    for (mutate, expect) in decode_cases {
        let mut bad = ms.clone();
        mutate(&mut bad);
        assert_eq!(decode_r9ms(&bad), Err(expect));
    }
    assert!(matches!(decode_r9ms(&ms[..95]), Err(StatDecodeError::Truncated)));
    let mut trailing = ms.clone();
    trailing.push(0);
    assert!(matches!(decode_r9ms(&trailing), Err(StatDecodeError::TrailingBytes)));

    // Identity table valid/invalid sentinels.
    use port::mesh_stats::OwnerKind;
    assert_eq!(OwnerKind::from_wire(0xFFFF_FFFF, 0), Ok(OwnerKind::Anonymous));
    assert_eq!(OwnerKind::from_wire(0x8000_0000, 1), Ok(OwnerKind::Federated { uid: 0x8000_0000 }));
    assert_eq!(OwnerKind::from_wire(1000, 2), Ok(OwnerKind::DomainMember { uid: 1000 }));
    assert_eq!(OwnerKind::from_wire(0, 0xFF), Ok(OwnerKind::SystemPool));
    assert!(OwnerKind::from_wire(0, 3).is_err());
    assert!(OwnerKind::from_wire(0xFFFF_FFFF, 2).is_err());
    assert!(OwnerKind::from_wire(1, 0xFF).is_err());
    assert!(OwnerKind::from_wire(42, 1).is_err());
    assert!(OwnerKind::from_wire(0x8000_0000, 2).is_err());

    // R9CF malformed vectors.
    let cf_hex = include_str!("../../docs/mesh-telemetry/fixtures/r9cf-v1-golden.json")
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("\"hex\": \"")
                .and_then(|r| r.strip_suffix("\","))
        })
        .expect("r9cf fixture hex");
    let cf = hex(cf_hex);
    assert_eq!(CoherentFeedbackRecord::decode(&cf[..143]), Err(StatDecodeError::Truncated));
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
    cf_bad[72..80].copy_from_slice(&5000u64.to_le_bytes());
    cf_bad[80..88].copy_from_slice(&4000u64.to_le_bytes());
    assert_eq!(
        CoherentFeedbackRecord::decode(&cf_bad),
        Err(StatDecodeError::InvalidWindow)
    );
}
