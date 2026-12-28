//! Canonical `R9RBAC\0\0` wire constants, record widths, labels, and limits.
//!
//! This module is the single owner of the canonical unified RBAC layout.
//! Identity primitives (`Uid`, `Gid`, `Principal`, `CertificateRef`, ...)
//! come from `crypto::identity`; set frames come from `ds::idset64`.

use core::ops::Range;

use crypto::identity::{
    CertificateRef, Domain, Gid, IssuerId, NodeId, Principal, Serial, Uid,
};
use crypto::mac::Blake3;
use ds::idset64::Limits;
pub use crypto::identity::GROUP_LIMITS;

/// Canonical policy image magic.
pub const MAGIC: &[u8; 8] = b"R9RBAC\0\0";
/// Canonical signed header length.
pub const HEADER_LEN: usize = 208;
/// Signed prefix of the header (bytes 0..144).
pub const SIGNED_HEADER_LEN: usize = 144;
/// Ed25519 signature length at bytes 144..208.
pub const SIGNATURE_LEN: usize = 64;

/// Header field offsets.
pub const MAGIC_OFFSET: usize = 0;
pub const VERSION_OFFSET: usize = 8;
pub const VERSION_LEN: usize = 2;
pub const ISSUER_KID_OFFSET: usize = 10;
pub const FLAGS_OFFSET: usize = 12;
pub const POLICY_SEQ_OFFSET: usize = 16;
pub const ISSUED_EPOCH_OFFSET: usize = 24;
pub const MIN_VALID_EPOCH_OFFSET: usize = 26;
pub const ANON_PERM_CEILING_OFFSET: usize = 28;
pub const ANON_FLAGS_OFFSET: usize = 30;
pub const DOMAIN_HASH_OFFSET: usize = 32;
pub const PROVIDER_COUNT_OFFSET: usize = 48;
pub const CLAIM_COUNT_OFFSET: usize = 52;
pub const SCOPE_COUNT_OFFSET: usize = 56;
pub const RULE_COUNT_OFFSET: usize = 60;
pub const PRINCIPAL_COUNT_OFFSET: usize = 64;
pub const PROJECTION_COUNT_OFFSET: usize = 68;
pub const QUOTA_PROFILE_COUNT_OFFSET: usize = 72;
pub const QUOTA_BINDING_COUNT_OFFSET: usize = 76;
pub const ARENA_BYTE_LEN_OFFSET: usize = 80;
pub const ANON_ROLE_OFFSET: usize = 84;
pub const HEADER_ZERO_86_OFFSET: usize = 86;
pub const ISSUER_ID_OFFSET: usize = 88;
pub const HEADER_ZERO_104_OFFSET: usize = 104;
pub const BODY_DIGEST_OFFSET: usize = 112;
pub const BODY_DIGEST_LEN: usize = 32;
pub const SIGNATURE_OFFSET: usize = 144;

/// Domain-separated labels (exact bytes including NUL padding).
pub const SIG_LABEL: &[u8] = b"r9 rbac hdr sig\0";
pub const BODY_LABEL: &[u8] = b"r9 rbac body\0";
pub const SCOPE_KEY_LABEL: &[u8] = b"r9 rbac scope\0\0\0";
pub const SCOPE_PATH_LABEL: &[u8] = b"r9 scope tpht";

/// Directory label block magic at arena offset 0.
pub const DIRECTORY_MAGIC: &[u8; 8] = b"R9GROUP\0";
/// Directory prefix: magic, counts, sequence, digest.
pub const DIRECTORY_PREFIX_LEN: usize = 56;
/// Canonical Plan 9 label length bounds.
pub const LABEL_MIN_LEN: usize = 1;
pub const LABEL_MAX_LEN: usize = 27;

/// Fixed record widths.
pub const PROVIDER_REC_LEN: usize = 48;
pub const CLAIM_REC_LEN: usize = 24;
pub const SCOPE_REC_LEN: usize = 24;
pub const RULE_REC_LEN: usize = 8;
pub const PRINCIPAL_REC_LEN: usize = 40;
pub const QUOTA_PROFILE_REC_LEN: usize = 24;
pub const QUOTA_BINDING_REC_LEN: usize = 24;
pub const PROJECTION_REC_LEN: usize = 18;
pub const USER_OVERRIDE_REC_LEN: usize = 8;
pub const SET_REF_LEN: usize = 8;

/// Primitive wire widths.
pub const PRINCIPAL_WIRE_LEN: usize = 40;
pub const CERTIFICATE_REF_LEN: usize = 40;
pub const UID_LEN: usize = 8;
pub const GID_LEN: usize = 8;

/// Header flags and role limits.
pub const ANON_FLAG_HAS_ROLE: u16 = 0x0001;
pub const PRIN_FLAG_HAS_EXPLICIT_ROLES: u16 = 0x0001;
pub const PRIN_FLAG_HAS_DROP_ROLES: u16 = 0x0002;
pub const PERM_ALL: u16 = 0x1FFF;
pub const MAX_ROLE_ID: u16 = 0xFFFE;
pub const MAX_SCOPES: usize = 65_535;
pub const MIN_QUOTA_PROFILES: usize = 2;
pub const MAX_QUOTA_PROFILES: usize = 65_535;

/// Canonical image and arena budgets.
pub const MAX_IMAGE_BYTES: usize = 1_048_576;
pub const MAX_ARENA_BYTES: usize = 786_432;
pub const MAX_REFERENCED_BYTES: usize = 2_097_152;

/// Cumulative per-SetRef decode budget = 16 x GROUP_LIMITS.
pub const CUMULATIVE_SET_LIMITS: Limits = Limits {
    bytes: GROUP_LIMITS.bytes * 16,
    buckets: GROUP_LIMITS.buckets * 16,
    containers: GROUP_LIMITS.containers * 16,
    members: GROUP_LIMITS.members * 16,
    charge: GROUP_LIMITS.charge * 16,
};

/// A reference to one canonical `R9IDSET\0` frame in the IndexArena.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SetRef {
    pub offset: u32,
    pub length: u32,
}

impl SetRef {
    pub const ZERO: Self = Self { offset: 0, length: 0 };

    pub const fn new(offset: u32, length: u32) -> Self {
        Self { offset, length }
    }

    pub fn from_bytes(bytes: &[u8; SET_REF_LEN]) -> Self {
        Self {
            offset: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            length: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        }
    }

    pub fn to_bytes(self) -> [u8; SET_REF_LEN] {
        let mut out = [0u8; SET_REF_LEN];
        out[..4].copy_from_slice(&self.offset.to_le_bytes());
        out[4..].copy_from_slice(&self.length.to_le_bytes());
        out
    }

    pub fn is_empty_length(self) -> bool {
        self.length == 0
    }

    pub fn end(self) -> Option<usize> {
        usize::try_from(self.offset)
            .ok()
            .and_then(|start| start.checked_add(usize::try_from(self.length).ok()?))
    }
}

/// Wire errors for primitive helpers.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WireError {
    Unsupported,
    InvalidField,
    ZeroValue,
    Overflow,
}

/// Canonical little-endian scope path hash:
/// `Keyed_BLAKE3(domain_hash || "r9 rbac scope\0\0\0", "r9 scope tpht" || path)[0..8]`.
pub fn scope_path_hash64(domain_hash: &[u8; 16], canon_path: &str) -> u64 {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(domain_hash);
    key[16..].copy_from_slice(SCOPE_KEY_LABEL);
    let mut hasher = Blake3::new_keyed(&key);
    hasher.update(SCOPE_PATH_LABEL);
    hasher.update(canon_path.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

pub fn encode_uid(uid: Uid) -> [u8; UID_LEN] {
    uid.get().to_le_bytes()
}

pub fn decode_uid(bytes: &[u8]) -> Result<Uid, WireError> {
    let bytes: &[u8; UID_LEN] = bytes.try_into().map_err(|_| WireError::InvalidField)?;
    Uid::new(u64::from_le_bytes(*bytes)).map_err(|_| WireError::ZeroValue)
}

pub fn encode_gid(gid: Gid) -> [u8; GID_LEN] {
    gid.0.to_le_bytes()
}

pub fn decode_gid(bytes: &[u8]) -> Result<Gid, WireError> {
    let bytes: &[u8; GID_LEN] = bytes.try_into().map_err(|_| WireError::InvalidField)?;
    Ok(Gid(u64::from_le_bytes(*bytes)))
}

/// Primitive 40-byte `Principal` encoding.
pub fn encode_principal(principal: &Principal) -> [u8; PRINCIPAL_WIRE_LEN] {
    let mut out = [0u8; PRINCIPAL_WIRE_LEN];
    match principal {
        Principal::Anonymous => out[0] = 0,
        Principal::Node(domain, node) => {
            out[0] = 1;
            out[8..24].copy_from_slice(&domain.0);
            out[24..40].copy_from_slice(&node.0);
        }
        Principal::User(domain, uid) => {
            out[0] = 2;
            out[8..24].copy_from_slice(&domain.0);
            out[24..32].copy_from_slice(&uid.get().to_le_bytes());
        }
    }
    out
}

/// Decode a primitive 40-byte `Principal`.
pub fn decode_principal(bytes: &[u8]) -> Result<Principal, WireError> {
    if bytes.len() != PRINCIPAL_WIRE_LEN {
        return Err(WireError::InvalidField);
    }
    if bytes[1..8] != [0; 7] {
        return Err(WireError::InvalidField);
    }
    let domain = Domain(bytes[8..24].try_into().map_err(|_| WireError::InvalidField)?);
    let body: [u8; 16] = bytes[24..40].try_into().map_err(|_| WireError::InvalidField)?;
    match bytes[0] {
        0 => {
            if domain.0 != [0; 16] || body != [0; 16] {
                return Err(WireError::InvalidField);
            }
            Ok(Principal::Anonymous)
        }
        1 => Ok(Principal::Node(domain, NodeId(body))),
        2 => {
            if body[8..16] != [0; 8] {
                return Err(WireError::InvalidField);
            }
            let raw = u64::from_le_bytes(body[..8].try_into().map_err(|_| WireError::InvalidField)?);
            let uid = Uid::new(raw).map_err(|_| WireError::ZeroValue)?;
            Ok(Principal::User(domain, uid))
        }
        _ => Err(WireError::Unsupported),
    }
}

/// Primitive 40-byte `CertificateRef` encoding.
pub fn encode_certificate_ref(reference: &CertificateRef) -> [u8; CERTIFICATE_REF_LEN] {
    let mut out = [0u8; CERTIFICATE_REF_LEN];
    out[..16].copy_from_slice(&reference.domain.0);
    out[16..32].copy_from_slice(reference.issuer_id.as_bytes());
    out[32..40].copy_from_slice(&reference.serial.get().to_le_bytes());
    out
}

/// Decode a primitive 40-byte `CertificateRef`.
pub fn decode_certificate_ref(bytes: &[u8]) -> Result<CertificateRef, WireError> {
    if bytes.len() != CERTIFICATE_REF_LEN {
        return Err(WireError::InvalidField);
    }
    let domain = Domain(bytes[..16].try_into().map_err(|_| WireError::InvalidField)?);
    let issuer_bytes: [u8; 16] = bytes[16..32].try_into().map_err(|_| WireError::InvalidField)?;
    let issuer_id = IssuerId::new(issuer_bytes).map_err(|_| WireError::ZeroValue)?;
    let serial_raw = u64::from_le_bytes(bytes[32..40].try_into().map_err(|_| WireError::InvalidField)?);
    let serial = Serial::new(serial_raw).map_err(|_| WireError::ZeroValue)?;
    Ok(CertificateRef { domain, issuer_id, serial })
}

/// Checked layout of all body sections beginning at [`HEADER_LEN`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionLayout {
    pub providers: Range<usize>,
    pub claims: Range<usize>,
    pub scopes: Range<usize>,
    pub rules: Range<usize>,
    pub principals: Range<usize>,
    pub quota_profiles: Range<usize>,
    pub quota_bindings: Range<usize>,
    pub projections: Range<usize>,
    pub arena: Range<usize>,
    pub end: usize,
}

/// Compute section ranges with checked arithmetic. Returns `None` on overflow.
pub fn section_layout(
    provider_count: u32,
    claim_count: u32,
    scope_count: u32,
    rule_count: u32,
    principal_count: u32,
    projection_count: u32,
    quota_profile_count: u32,
    quota_binding_count: u32,
    arena_byte_len: u32,
) -> Option<SectionLayout> {
    let width = |count: u32, w: usize| -> Option<usize> {
        usize::try_from(count).ok()?.checked_mul(w)
    };
    let mut at = HEADER_LEN;
    let s0 = at;
    at = at.checked_add(width(provider_count, PROVIDER_REC_LEN)?)?;
    let s1 = at;
    at = at.checked_add(width(claim_count, CLAIM_REC_LEN)?)?;
    let s2 = at;
    at = at.checked_add(width(scope_count, SCOPE_REC_LEN)?)?;
    let s3 = at;
    at = at.checked_add(width(rule_count, RULE_REC_LEN)?)?;
    let s4 = at;
    at = at.checked_add(width(principal_count, PRINCIPAL_REC_LEN)?)?;
    let s5 = at;
    at = at.checked_add(width(quota_profile_count, QUOTA_PROFILE_REC_LEN)?)?;
    let s6 = at;
    at = at.checked_add(width(quota_binding_count, QUOTA_BINDING_REC_LEN)?)?;
    let s7 = at;
    at = at.checked_add(width(projection_count, PROJECTION_REC_LEN)?)?;
    let arena_start = at;
    let arena_len = usize::try_from(arena_byte_len).ok()?;
    let end = arena_start.checked_add(arena_len)?;
    Some(SectionLayout {
        providers: s0..s1,
        claims: s1..s2,
        scopes: s2..s3,
        rules: s3..s4,
        principals: s4..s5,
        quota_profiles: s5..s6,
        quota_bindings: s6..s7,
        projections: s7..arena_start,
        arena: arena_start..end,
        end,
    })
}
