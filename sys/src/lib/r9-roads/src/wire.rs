//! Independent Roads activation and service namespace constants.
//!
//! These tags are not versions of identity or RBAC. Old `R9RSVC01`,
//! `R9FRST01`, `R9EB1\0\0\0`, and `R9POP01\0` tags are rejected.

/// Canonical signed service record magic.
pub const SERVICE_REC_MAGIC: &[u8; 8] = b"R9RSVC\0\0";
/// Canonical service record signature label.
pub const SERVICE_SIG_LABEL: &[u8] = b"r9 roads svc sig\0";
/// Canonical FROST signing-package magic.
pub const FROST_PACKAGE_MAGIC: &[u8; 8] = b"R9FRST\0\0";
/// Canonical enrollment/activation proof magic and width.
pub const POP_MAGIC: &[u8; 8] = b"R9POP\0\0\0";
pub const POP_LEN: usize = 100;
/// Domain-separated binding used by the Roads namespace activation proof.
pub const POP_PROOF_LABEL: &[u8] = b"r9 roads activation pop\0";

pub const CLAIM_REQ_LEN: usize = 80;
pub const SERVICE_HEADER_LEN: usize = 192;
pub const SERVICE_REC_BASE_LEN: usize = SERVICE_HEADER_LEN + 64;

/// Canonical identity signing labels imported from the central identity wire
/// module; Roads does not redeclare their bytes.
pub use crypto::identity::wire::{
    CERT_LABEL as CERT_SIGN_LABEL, CRL_LABEL as CRL_SIGN_LABEL, GROUP_LABEL as GROUPS_LABEL,
};
