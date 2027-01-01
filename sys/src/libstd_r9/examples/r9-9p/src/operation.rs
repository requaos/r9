//! Shared userland operation identity, classification and fingerprinting
//! for plan 06-21.  Mirrors the kernel `port::operation` contract and golden
//! vectors.

use crypto::mac::Blake3;

use crate::fcall::Msg;

pub type OperationId = [u8; 16];
pub type ExportId = [u8; 16];
pub type LogicalSessionId = [u8; 16];

pub const FEAT_OPERATION_ID: u32 = crate::fcall::FEAT_OPERATION_ID;
pub const EXT_OPERATION_ID: u16 = 1 << 11;
pub const LEN_OPERATION_ID: usize = 16;
pub const RECORD_OPERATION_ID: usize = 24;
pub const FINGERPRINT_LABEL: &[u8] = b"r9 aead op fingerprint\0";

pub const ERR_REQUIRED: &str = "operation id required";
pub const ERR_UNSUPPORTED: &str = "operation id unsupported";
pub const ERR_CONFLICT: &str = "operation id conflict";
pub const ERR_JOURNAL_FULL: &str = "operation journal full";
pub const ERR_INVALID: &str = "operation id invalid";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationClass {
    None,
    Required,
}

pub fn classify_message(message: &Msg, clunk_can_orclose: bool) -> OperationClass {
    match message {
        Msg::Topen { .. }
        | Msg::Tcreate { .. }
        | Msg::Twrite { .. }
        | Msg::Tremove { .. }
        | Msg::Twstat { .. } => OperationClass::Required,
        Msg::Tclunk { .. } => {
            if clunk_can_orclose {
                OperationClass::Required
            } else {
                OperationClass::None
            }
        }
        Msg::Tstream { flags, data, .. } => {
            if flags & crate::fcall::STREAM_DATA != 0 && !data.is_empty() {
                OperationClass::Required
            } else {
                OperationClass::None
            }
        }
        Msg::Tcompound { .. } => OperationClass::Required,
        _ => OperationClass::None,
    }
}

pub fn classify_compound_ops(ops: &[Msg]) -> OperationClass {
    for msg in ops {
        match msg {
            Msg::Topen { .. }
            | Msg::Tcreate { .. }
            | Msg::Twrite { .. }
            | Msg::Tremove { .. }
            | Msg::Twstat { .. } => return OperationClass::Required,
            Msg::Tclunk { .. } => return OperationClass::Required,
            Msg::Tstream { flags, data, .. }
                if flags & crate::fcall::STREAM_DATA != 0 && !data.is_empty() =>
            {
                return OperationClass::Required;
            }
            _ => {}
        }
    }
    OperationClass::None
}

pub fn validate_operation_record(
    features: u32,
    class: OperationClass,
    record: Option<OperationId>,
) -> Result<Option<OperationId>, &'static str> {
    if let Some(id) = record {
        if id == [0u8; 16] {
            return Err(ERR_INVALID);
        }
        if class == OperationClass::None {
            return Err(ERR_INVALID);
        }
        if features & FEAT_OPERATION_ID == 0 {
            return Err(ERR_UNSUPPORTED);
        }
        return Ok(Some(id));
    }
    if class == OperationClass::Required {
        if features & FEAT_OPERATION_ID == 0 {
            return Err(ERR_UNSUPPORTED);
        }
        return Err(ERR_REQUIRED);
    }
    Ok(None)
}

pub fn fingerprint(opcode: u8, canonical_operation: &[u8]) -> [u8; 32] {
    let mut h = Blake3::new();
    h.update(FINGERPRINT_LABEL);
    h.update(&u16::from(opcode).to_le_bytes());
    h.update(canonical_operation);
    h.finalize()
}

pub fn canonical_write(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: (u32, u32, u64),
    open_mode: u8,
    open_format: u8,
    offset: u64,
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(75 + data.len());
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
    out.extend_from_slice(fid_handle);
    out.extend_from_slice(&object.0.to_le_bytes());
    out.extend_from_slice(&object.1.to_le_bytes());
    out.extend_from_slice(&object.2.to_le_bytes());
    out.push(open_mode);
    out.push(open_format);
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

pub fn canonical_open(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: (u32, u32, u64),
    mode: u8,
    open_format: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(58);
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
    out.extend_from_slice(fid_handle);
    out.extend_from_slice(&object.0.to_le_bytes());
    out.extend_from_slice(&object.1.to_le_bytes());
    out.extend_from_slice(&object.2.to_le_bytes());
    out.push(mode);
    out.push(open_format);
    out
}

pub fn canonical_remove(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: (u32, u32, u64),
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56);
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
    out.extend_from_slice(fid_handle);
    out.extend_from_slice(&object.0.to_le_bytes());
    out.extend_from_slice(&object.1.to_le_bytes());
    out.extend_from_slice(&object.2.to_le_bytes());
    out
}

pub fn canonical_generic(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: (u32, u32, u64),
    extra: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56 + extra.len());
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
    out.extend_from_slice(fid_handle);
    out.extend_from_slice(&object.0.to_le_bytes());
    out.extend_from_slice(&object.1.to_le_bytes());
    out.extend_from_slice(&object.2.to_le_bytes());
    out.extend_from_slice(extra);
    out
}

pub fn canonical_compound(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    op_stream: &[u8],
    final_binding: [u8; 4],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + 2 + op_stream.len() + 4);
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
    let mut count = 0u16;
    let mut pos = 0usize;
    while pos + 7 <= op_stream.len() {
        let size = u32::from_le_bytes(op_stream[pos..pos + 4].try_into().unwrap()) as usize;
        if size < 7 || pos + size > op_stream.len() {
            break;
        }
        count = count.saturating_add(1);
        pos += size;
    }
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(op_stream);
    out.extend_from_slice(&final_binding);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fcall::{Msg, STREAM_DATA, FEAT_OPERATION_ID};
    use crate::tlv::{self, Exts};

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    const OP_ID: [u8; 16] = [
        0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78,
        0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1, 0xf0,
    ];
    const EXPORT_ID: [u8; 16] = [0xe1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    const SESSION_ID: [u8; 16] = [0xe2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

    #[test]
    fn userland_operation_id_tlv_and_feature_match_golden() {
        assert_eq!(FEAT_OPERATION_ID, 0x40);
        assert_eq!(EXT_OPERATION_ID, 1 << 11);
        assert_eq!(LEN_OPERATION_ID, 16);
        assert_eq!(RECORD_OPERATION_ID, 24);
        let exts = Exts { operation_id: Some(OP_ID), ..Exts::default() };
        assert_eq!(exts.mask(), EXT_OPERATION_ID);
        assert_eq!(exts.encoded_len(), 24);
        let mut area = Vec::new();
        tlv::encode(&exts, &mut area);
        assert_eq!(hex(&area), "0b0010000f1e2d3c4b5a69788796a5b4c3d2e1f000000000");
        assert_eq!(tlv::parse(EXT_OPERATION_ID, &area).unwrap(), exts);
        let zero = [0u8; 24];
        assert!(tlv::parse(EXT_OPERATION_ID, &zero).is_err());
        let mut bad = area.clone();
        bad[23] = 1;
        assert_eq!(tlv::parse(EXT_OPERATION_ID, &bad), Err("tlv: nonzero padding byte"));
        let mut bad_len = area.clone();
        bad_len[2] = 15;
        assert_eq!(tlv::parse(EXT_OPERATION_ID, &bad_len), Err("tlv: wrong value length"));
    }

    #[test]
    fn userland_classifier_and_fingerprints_match_golden() {
        let write = canonical_write(&EXPORT_ID, &SESSION_ID, &[1, 0, 0, 0, 0, 0, 0, 0], (3, 4, 0x1122_3344_5566_7788), 2, 0, 0, b"hello");
        assert_eq!(
            hex(&fingerprint(118, &write)),
            "96b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb3"
        );
        let open = canonical_open(&EXPORT_ID, &SESSION_ID, &[2, 0, 0, 0, 0, 0, 0, 0], (3, 4, 0x1122_3344_5566_7788), 1, 0);
        assert_eq!(
            hex(&fingerprint(112, &open)),
            "7a7641dd4c952336a743c3ddfdde7638c526c75cbd10c96152318d1431abcd23"
        );
        let remove = canonical_remove(&EXPORT_ID, &SESSION_ID, &[3, 0, 0, 0, 0, 0, 0, 0], (3, 4, 0x1122_3344_5566_7788));
        assert_eq!(
            hex(&fingerprint(122, &remove)),
            "bee06260e5315fff4850415432e9c3221973b406c79c610367dae441b08b3dea"
        );
        for mode in [0u8, 1, 2, 3, 16, 32, 64] {
            assert_eq!(classify_message(&Msg::Topen { tag: 1, fid: 1, mode }, false), OperationClass::Required);
        }
        assert_eq!(classify_message(&Msg::Twrite { tag: 1, fid: 1, offset: 0, data: Vec::new() }, false), OperationClass::Required);
        assert_eq!(classify_message(&Msg::Tclunk { tag: 1, fid: 1 }, false), OperationClass::None);
        assert_eq!(classify_message(&Msg::Tclunk { tag: 1, fid: 1 }, true), OperationClass::Required);
        assert_eq!(classify_message(&Msg::Tstream { tag: 1, fid_handle: [0; 8], stream_id: 1, flags: STREAM_DATA, offset: 0, count: 1, data: vec![1] }, false), OperationClass::Required);
        assert_eq!(classify_message(&Msg::Tstream { tag: 1, fid_handle: [0; 8], stream_id: 1, flags: STREAM_DATA, offset: 0, count: 0, data: Vec::new() }, false), OperationClass::None);
        assert_eq!(validate_operation_record(FEAT_OPERATION_ID, OperationClass::Required, None), Err(ERR_REQUIRED));
        assert_eq!(validate_operation_record(0, OperationClass::Required, Some(OP_ID)), Err(ERR_UNSUPPORTED));
        assert_eq!(validate_operation_record(FEAT_OPERATION_ID, OperationClass::None, Some(OP_ID)), Err(ERR_INVALID));
    }
}
