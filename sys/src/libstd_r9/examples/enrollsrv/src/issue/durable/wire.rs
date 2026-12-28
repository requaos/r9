//! Canonical durable claim and expiry-route wire constants.

/// Durable claim state file magic.
pub const CLAIM_MAGIC: &[u8; 8] = b"R9CLAIM\0";
/// Binding key label for the claim-state MAC.
pub const CLAIM_BINDING_LABEL: &[u8] = b"r9 enrollment state\0";
/// Expiry route slot binding label.
pub const EXPIRY_SLOT_LABEL: &[u8] = b"r9 expiry slot\0";
/// Expiry batch frame magic.
pub const EXPR_MAGIC: &[u8; 8] = b"R9EXPR\0\0";
/// Expiry batch header size.
pub const EXPR_HEADER: usize = 84;
/// Expiry batch entry size.
pub const EXPR_ENTRY: usize = 24;
/// Expiry batch authentication tag size.
pub const EXPR_TAG: usize = 32;
