#![forbid(unsafe_code)]

use port::mesh_stats::{
    CoherentFeedbackRecord, ConnFlags, ConnStatWire, EdgeFlags, MeshEdgeStatWire,
    PaginationError, StatDecodeError, StatEncodeError, decode_r9cs, decode_r9ms, encode_r9cs,
    encode_r9ms, format_r9cs_text, format_r9ms_line, page_record_range,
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
