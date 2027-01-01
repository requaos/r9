//! Plan 06-21 operation-ID wire, classification and fingerprint pins.

use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::wire;
use port::features::{
    dependency_closure, CERTIFIED_SERVER_FEATURES_OPERATION_ID, FEAT_KNOWN,
    FEAT_OPERATION_ID,
};
use port::operation::{
    canonical_compound, canonical_open, canonical_remove, canonical_write, classify_compound_ops,
    classify_message, fingerprint, validate_operation_record, OperationClass, ERR_CONFLICT,
    ERR_INVALID, ERR_REQUIRED, ERR_UNSUPPORTED,
};
use port::exportfs::ExportObjectId;

const EXPORT_ID: [u8; 16] = [0xe1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
const SESSION_ID: [u8; 16] = [0xe2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02];
const HANDLE: [u8; 8] = [0x01, 0, 0, 0, 0, 0, 0, 0];
const OBJECT: ExportObjectId = ExportObjectId::new(3, 4, 0x1122_3344_5566_7788);
const OP_ID: [u8; 16] = [
    0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1, 0xf0,
];

fn hex(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[test]
fn operation_id_feature_and_tlv_match_golden_vectors() {
    assert_eq!(FEAT_OPERATION_ID, 1 << 6);
    assert_eq!(FEAT_OPERATION_ID, 0x40);
    assert_eq!(FEAT_KNOWN & FEAT_OPERATION_ID, FEAT_OPERATION_ID);
    assert_eq!(dependency_closure(FEAT_OPERATION_ID), FEAT_OPERATION_ID);
    assert_eq!(CERTIFIED_SERVER_FEATURES_OPERATION_ID, 0x67);
    assert_eq!(port::chan::EXT_OPERATION_ID, 1 << 11);
    assert_eq!(tlv::LEN_OPERATION_ID, 16);
    assert_eq!(tlv::RECORD_OPERATION_ID, 24);

    let exts = Exts { operation_id: Some(&OP_ID), ..Exts::default() };
    assert_eq!(exts.mask(), 1 << 11);
    assert_eq!(exts.encoded_len(), 24);
    let mut area = Vec::new();
    tlv::encode(&exts, &mut area);
    assert_eq!(
        hex(&area),
        "0b0010000f1e2d3c4b5a69788796a5b4c3d2e1f000000000"
    );
    let back = tlv::parse(1 << 11, &area).unwrap();
    assert_eq!(back.operation_id, Some(&OP_ID));

    let zero = [0u8; 24];
    assert!(tlv::parse(1 << 11, &zero).is_err());
    let mut bad_len = area.clone();
    bad_len[2] = 15;
    assert_eq!(tlv::parse(1 << 11, &bad_len), Err("chan: tlv wrong value length"));
    let mut bad_padding = area.clone();
    bad_padding[23] = 1;
    assert_eq!(tlv::parse(1 << 11, &bad_padding), Err("chan: tlv nonzero padding byte"));
    let mut trailing = area.clone();
    trailing.push(0);
    assert!(tlv::parse(1 << 11, &trailing).is_err());

    // Request msize accounting subtracts the 24-byte operation record.
    let without = wire::data_capacity_for_features(8192, wire::TWRITE, false, 0);
    let with = wire::data_capacity_for_features(8192, wire::TWRITE, false, FEAT_OPERATION_ID);
    assert_eq!(without - with, 24);
    let read_with = wire::data_capacity_for_features(8192, wire::TREAD, false, FEAT_OPERATION_ID);
    assert_eq!(read_with, wire::data_capacity_for_features(8192, wire::TREAD, false, 0));
}

#[test]
fn operation_record_validation_enforces_feature_presence_and_role() {
    // Recognized record without negotiated bit 6.
    let err = validate_operation_record(0, OperationClass::Required, Some(OP_ID)).unwrap_err();
    assert_eq!(err, "operation id unsupported");
    // Missing record on required operation.
    let err = validate_operation_record(FEAT_OPERATION_ID, OperationClass::Required, None).unwrap_err();
    assert_eq!(err, "operation id required");
    // Zero record never accepted.
    let err = validate_operation_record(
        FEAT_OPERATION_ID,
        OperationClass::Required,
        Some([0u8; 16]),
    )
    .unwrap_err();
    assert_eq!(err, "operation id invalid");
    // Record on a non-mutator.
    let err = validate_operation_record(
        FEAT_OPERATION_ID,
        OperationClass::None,
        Some(OP_ID),
    )
    .unwrap_err();
    assert_eq!(err, "operation id invalid");
    // Correct required record.
    assert_eq!(
        validate_operation_record(FEAT_OPERATION_ID, OperationClass::Required, Some(OP_ID)),
        Ok(Some(OP_ID))
    );
    assert_eq!(
        validate_operation_record(FEAT_OPERATION_ID, OperationClass::None, None),
        Ok(None)
    );
    assert_eq!(ERR_CONFLICT, "operation id conflict");
    assert_eq!(ERR_REQUIRED, "operation id required");
    assert_eq!(ERR_UNSUPPORTED, "operation id unsupported");
    assert_eq!(ERR_INVALID, "operation id invalid");
}

#[test]
fn central_classifier_covers_every_required_and_nonmutating_shape() {
    fn msg(typ: u8) -> Msg {
        match typ {
            wire::TOPEN => Msg::Topen { fid: 1, mode: 0 },
            wire::TCREATE => Msg::Tcreate { fid: 1, name: vec![b'a'], perm: 0o600, mode: 0 },
            wire::TWRITE => Msg::Twrite { fid: 1, offset: 0, data: Vec::new() },
            wire::TREMOVE => Msg::Tremove { fid: 1 },
            wire::TWSTAT => Msg::Twstat { fid: 1, stat: Vec::new() },
            wire::TCLUNK => Msg::Tclunk { fid: 1 },
            wire::TSTREAM => Msg::Tstream {
                fid_handle: [0; 8],
                stream_id: 1,
                flags: msg::STREAM_DATA,
                offset: 0,
                count: 0,
                data: Vec::new(),
            },
            wire::TREAD => Msg::Tread { fid: 1, offset: 0, count: 1 },
            wire::TWALK => Msg::Twalk { fid: 1, newfid: 2, wname: Vec::new() },
            wire::TSTAT => Msg::Tstat { fid: 1 },
            wire::TFLUSH => Msg::Tflush { oldtag: 1 },
            wire::TATTACH => Msg::Tattach { fid: 1, afid: 0, uname: Vec::new(), aname: Vec::new() },
            wire::TSYNC => Msg::Tsync { lease_generation: 0 },
            _ => unreachable!(),
        }
    }
    for typ in [
        wire::TOPEN,
        wire::TCREATE,
        wire::TWRITE,
        wire::TREMOVE,
        wire::TWSTAT,
        wire::TCLUNK,
        wire::TCOMPOUND,
    ] {
        let m = if typ == wire::TCOMPOUND {
            Msg::Tcompound { num_ops: 0, op_stream: Vec::new() }
        } else {
            msg(typ)
        };
        assert_eq!(classify_message(&m, true), OperationClass::Required, "opcode {typ}");
    }
    // All Topen modes including read-only.
    for mode in [0u8, 1, 2, 3, 16, 32, 64] {
        assert_eq!(
            classify_message(&Msg::Topen { fid: 1, mode }, false),
            OperationClass::Required
        );
    }
    // Zero-length Twrite is still mutating.
    assert_eq!(
        classify_message(&Msg::Twrite { fid: 1, offset: 0, data: Vec::new() }, false),
        OperationClass::Required
    );
    // Nonempty stream DATA write is mutating; all other stream forms are not.
    assert_eq!(
        classify_message(
            &Msg::Tstream {
                fid_handle: [0; 8],
                stream_id: 1,
                flags: msg::STREAM_DATA,
                offset: 0,
                count: 1,
                data: vec![1],
            },
            false,
        ),
        OperationClass::Required
    );
    for flags in [
        0,
        msg::STREAM_OPEN_READ,
        msg::STREAM_OPEN_WRITE,
        msg::STREAM_CREDIT,
        msg::STREAM_FIN,
        msg::STREAM_DATA,
    ] {
        assert_eq!(
            classify_message(
                &Msg::Tstream {
                    fid_handle: [0; 8],
                    stream_id: 1,
                    flags,
                    offset: 0,
                    count: 0,
                    data: Vec::new(),
                },
                false,
            ),
            OperationClass::None,
            "flags {flags:#x}"
        );
    }
    // Ordinary clunk is not mutating; unknown/ORCLOSE-capable provenance is.
    assert_eq!(
        classify_message(&Msg::Tclunk { fid: 1 }, false),
        OperationClass::None
    );
    assert_eq!(
        classify_message(&Msg::Tclunk { fid: 1 }, true),
        OperationClass::Required
    );
    for typ in [
        wire::TREAD,
        wire::TWALK,
        wire::TSTAT,
        wire::TFLUSH,
        wire::TATTACH,
        wire::TSYNC,
    ] {
        assert_eq!(classify_message(&msg(typ), false), OperationClass::None, "opcode {typ}");
    }
    // Compound classification: reads alone need none; mutators, trailing clunk
    // and implicit FID_CURRENT cleanup require one outer ID.
    assert_eq!(
        classify_compound_ops(&[
            (1, Msg::Twalk { fid: 1, newfid: 2, wname: Vec::new() }),
            (2, Msg::Tread { fid: 2, offset: 0, count: 4 }),
        ]),
        OperationClass::None
    );
    for ops in [
        vec![(1, Msg::Twalk { fid: 1, newfid: 2, wname: Vec::new() }), (2, Msg::Topen { fid: 2, mode: 0 })],
        vec![(1, Msg::Twalk { fid: 1, newfid: 2, wname: Vec::new() }), (2, Msg::Tclunk { fid: port::chan::FID_CURRENT })],
        vec![(1, Msg::Tcreate { fid: 1, name: vec![b'a'], perm: 0o600, mode: 0 })],
    ] {
        assert_eq!(classify_compound_ops(&ops), OperationClass::Required);
    }
}

#[test]
fn fingerprints_match_frozen_golden_vectors_and_exclude_transport_variants() {
    let write = canonical_write(&EXPORT_ID, &SESSION_ID, &HANDLE, OBJECT, 2, 0, 0, b"hello");
    assert_eq!(
        hex(&write),
        "e1000000000000000000000000000001e2000000000000000000000000000002010000000000000003000000040000008877665544332211020000000000000000000500000068656c6c6f"
    );
    assert_eq!(
        hex(&fingerprint(wire::TWRITE, &write)),
        "96b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb3"
    );
    let open = canonical_open(&EXPORT_ID, &SESSION_ID, &[2, 0, 0, 0, 0, 0, 0, 0], OBJECT, 1, 0);
    assert_eq!(
        hex(&fingerprint(wire::TOPEN, &open)),
        "7a7641dd4c952336a743c3ddfdde7638c526c75cbd10c96152318d1431abcd23"
    );
    let remove = canonical_remove(&EXPORT_ID, &SESSION_ID, &[3, 0, 0, 0, 0, 0, 0, 0], OBJECT);
    assert_eq!(
        hex(&fingerprint(wire::TREMOVE, &remove)),
        "bee06260e5315fff4850415432e9c3221973b406c79c610367dae441b08b3dea"
    );
    let script = hex_decode(
        "140000006e0100010000000200000001000100611300000072010002000000010062b601000002",
    );
    let compound = canonical_compound(&EXPORT_ID, &SESSION_ID, &script, [3, 0, 0, 0]);
    assert_eq!(
        hex(&fingerprint(wire::TCOMPOUND, &compound)),
        "d58925e74a63f155deb1d0ddfc106dbbe8fb7a6d3bb33f9ec9d0bfc8cb11717d"
    );

    // Excluded transport variants (tag, route, sequence, deadline, handle,
    // session version) are not fingerprint inputs.
    let write_same = canonical_write(&EXPORT_ID, &SESSION_ID, &HANDLE, OBJECT, 2, 0, 0, b"hello");
    assert_eq!(fingerprint(wire::TWRITE, &write), fingerprint(wire::TWRITE, &write_same));
    // Changed body/data/offset/format conflicts.
    let changed = canonical_write(&EXPORT_ID, &SESSION_ID, &HANDLE, OBJECT, 2, 0, 1, b"hello");
    assert_ne!(fingerprint(wire::TWRITE, &write), fingerprint(wire::TWRITE, &changed));
    let changed_format = canonical_write(&EXPORT_ID, &SESSION_ID, &HANDLE, OBJECT, 2, 1, 0, b"hello");
    assert_ne!(fingerprint(wire::TWRITE, &write), fingerprint(wire::TWRITE, &changed_format));
    let changed_object = canonical_write(&EXPORT_ID, &SESSION_ID, &HANDLE, ExportObjectId::new(3, 4, 9), 2, 0, 0, b"hello");
    assert_ne!(fingerprint(wire::TWRITE, &write), fingerprint(wire::TWRITE, &changed_object));
}

fn hex_decode(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
        out.push((hi << 4) | lo);
    }
    out
}
