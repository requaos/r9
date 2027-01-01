//! Operation identity, central mutation classification and request
//! fingerprinting for durable AEAD mutation (plan 06-21).

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crypto::mac::Blake3;

use crate::chan::msg::Msg;
use crate::chan::wire;
use crate::features::{FeatureMask, FEAT_OPERATION_ID};

pub type OperationId = [u8; 16];
pub type ExportId = [u8; 16];
pub type LogicalSessionId = [u8; 16];

pub const EXT_OPERATION_ID: u16 = crate::chan::EXT_OPERATION_ID;
pub const LEN_OPERATION_ID: usize = crate::chan::tlv::LEN_OPERATION_ID;
pub const RECORD_OPERATION_ID: usize = crate::chan::tlv::RECORD_OPERATION_ID;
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

/// One shared mutator classifier for kernel wire validation, admission,
/// journaling and compound planning.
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
            if flags & crate::chan::msg::STREAM_DATA != 0 && !data.is_empty() {
                OperationClass::Required
            } else {
                OperationClass::None
            }
        }
        Msg::Tcompound { .. } => OperationClass::Required,
        _ => OperationClass::None,
    }
}

/// Classify an entire compound script.  A compound needs one outer operation
/// ID when any inner step is a required mutator, an ORCLOSE-capable/unknown
/// clunk, or implicit `FID_CURRENT` cleanup with side effects.
pub fn classify_compound_ops(ops: &[(u16, Msg)]) -> OperationClass {
    for (_, msg) in ops {
        match msg {
            Msg::Topen { .. }
            | Msg::Tcreate { .. }
            | Msg::Twrite { .. }
            | Msg::Tremove { .. }
            | Msg::Twstat { .. } => return OperationClass::Required,
            Msg::Tclunk { fid } => {
                // Inner plain frames carry no mode provenance.  Any clunk in a
                // compound is conservatively treated as capable of ORCLOSE /
                // implicit FID_CURRENT cleanup.
                let _ = fid;
                return OperationClass::Required;
            }
            Msg::Tstream { flags, data, .. }
                if flags & crate::chan::msg::STREAM_DATA != 0 && !data.is_empty() =>
            {
                return OperationClass::Required;
            }
            _ => {}
        }
    }
    OperationClass::None
}

/// Validate whether an operation-ID record is required/present under the
/// negotiated feature mask.
pub fn validate_operation_record(
    features: FeatureMask,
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

fn push_export_session(out: &mut Vec<u8>, export_id: &ExportId, logical_session_id: &LogicalSessionId) {
    out.extend_from_slice(export_id);
    out.extend_from_slice(logical_session_id);
}

fn push_fid_handle(out: &mut Vec<u8>, fid_handle: &[u8; 8]) {
    out.extend_from_slice(fid_handle);
}

fn push_object(out: &mut Vec<u8>, object: crate::exportfs::ExportObjectId) {
    out.extend_from_slice(&object.dev.to_le_bytes());
    out.extend_from_slice(&object.devno.to_le_bytes());
    out.extend_from_slice(&object.qid_path.to_le_bytes());
}

pub fn canonical_write(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: crate::exportfs::ExportObjectId,
    open_mode: u8,
    open_format: u8,
    offset: u64,
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + 8 + 16 + 2 + 8 + 4 + data.len());
    push_export_session(&mut out, export_id, logical_session_id);
    push_fid_handle(&mut out, fid_handle);
    push_object(&mut out, object);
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
    object: crate::exportfs::ExportObjectId,
    mode: u8,
    open_format: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(58);
    push_export_session(&mut out, export_id, logical_session_id);
    push_fid_handle(&mut out, fid_handle);
    push_object(&mut out, object);
    out.push(mode);
    out.push(open_format);
    out
}

pub fn canonical_remove(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: crate::exportfs::ExportObjectId,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56);
    push_export_session(&mut out, export_id, logical_session_id);
    push_fid_handle(&mut out, fid_handle);
    push_object(&mut out, object);
    out
}

pub fn canonical_generic(
    export_id: &ExportId,
    logical_session_id: &LogicalSessionId,
    fid_handle: &[u8; 8],
    object: crate::exportfs::ExportObjectId,
    extra: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(56 + extra.len());
    push_export_session(&mut out, export_id, logical_session_id);
    push_fid_handle(&mut out, fid_handle);
    push_object(&mut out, object);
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
    push_export_session(&mut out, export_id, logical_session_id);
    let num_ops = op_stream
        .chunks(4)
        .count()
        .min(u16::MAX as usize) as u16;
    let _ = num_ops;
    // Count complete plain frames in the script.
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

/// Stable identity scope for one operation record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationKey {
    pub export_id: ExportId,
    pub logical_session_id: LogicalSessionId,
    pub operation_id: OperationId,
}

impl OperationKey {
    pub fn valid(&self) -> bool {
        self.export_id != [0u8; 16]
            && self.logical_session_id != [0u8; 16]
            && self.operation_id != [0u8; 16]
    }
}

/// Handler-side operation record for a decoded message; fused with the outer
/// seal's advisory record in the export dispatcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationEnvelope {
    pub operation_id: OperationId,
    pub opcode: u8,
}

pub fn opcode_is_request(typ: u8) -> bool {
    !matches!(
        typ,
        wire::RVERSION
            | wire::RAUTH
            | wire::RATTACH
            | wire::RERROR
            | wire::RFLUSH
            | wire::RWALK
            | wire::ROPEN
            | wire::RCREATE
            | wire::RREAD
            | wire::RWRITE
            | wire::RCLUNK
            | wire::RREMOVE
            | wire::RSTAT
            | wire::RWSTAT
            | wire::RCOMPOUND
            | wire::RSTREAM
            | wire::RLEASE_ACK
            | wire::RRECLAIM
            | wire::RREKEY
            | wire::RFAULT_ACK
            | wire::RACK
            | wire::RSYNC
    )
}
