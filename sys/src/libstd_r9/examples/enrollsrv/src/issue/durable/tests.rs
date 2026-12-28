//! Durable claim/expiry identifiers and retired-format rejection.

use super::wire::*;

#[test]
fn rejects_r9claim2_r9expr02_and_old_binding_labels() {
    assert_eq!(CLAIM_MAGIC, b"R9CLAIM\0");
    assert_eq!(EXPR_MAGIC, b"R9EXPR\0\0");
    assert_eq!(CLAIM_BINDING_LABEL, b"r9 enrollment state\0");
    assert_eq!(EXPIRY_SLOT_LABEL, b"r9 expiry slot\0");
    assert_ne!(CLAIM_MAGIC, b"R9CLAIM2");
    assert_ne!(EXPR_MAGIC, b"R9EXPR02");
    assert_ne!(CLAIM_BINDING_LABEL, b"r9 enrollment state v2\0");
    assert_ne!(EXPIRY_SLOT_LABEL, b"r9 expiry slot v2\0");
    assert_eq!(EXPR_HEADER + EXPR_ENTRY + EXPR_TAG, 140);
}
