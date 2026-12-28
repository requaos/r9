//! Canonical enrollment confirmation wire constants.

/// Proof-of-possession confirmation record magic.
pub const POP_MAGIC: &[u8; 8] = b"R9POP\0\0\0";
/// Canonical confirmation record length in bytes.
pub const POP_LEN: usize = 100;
/// Domain separator for the truncated confirmation MAC.
pub const POP_CONFIRM_LABEL: &[u8] = b"r9 pop confirm\0";
