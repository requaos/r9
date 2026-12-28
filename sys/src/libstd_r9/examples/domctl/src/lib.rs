//! `domctl` canonical authority core: invitation rendering, host issuance, and
//! RBAC policy tooling. Legacy certificate, CRL, and user-directory decoders
//! are not part of this crate.

#![forbid(unsafe_code)]

pub mod rbac_cmd;
pub mod rbac_compile;
pub mod rbac_cst;
pub mod rbac_wire;

pub mod invite;
pub mod issue;
pub mod qr_iso18004;
pub mod render_draw;
pub mod render_utf8;

use crypto::key::{Dh25519, X25519};
use crypto::mac::node_id_from_pubkey;

/// Hex encoding.
pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hex decoding.
pub fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad hex: {s}"))?);
    }
    Ok(out)
}

/// A 32-byte hex value.
pub fn hex32(s: &str) -> Result<[u8; 32], String> {
    hex_decode(s)?.try_into().map_err(|_| format!("expected 32 bytes: {s}"))
}

/// The canonical X25519 public key and NodeId for a seed.
pub fn gen_node(seed: &[u8; 32]) -> ([u8; 32], [u8; 16]) {
    let public = X25519.pubkey_from_secret(seed);
    (public, node_id_from_pubkey(&public))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_helpers_round_trip_and_reject_bad_input() {
        let bytes = [0x00u8, 0xab, 0xff, 0x10];
        assert_eq!(hex_encode(&bytes), "00abff10");
        assert_eq!(hex_decode("00abff10").unwrap(), bytes);
        assert!(hex_decode("0").is_err());
        assert!(hex_decode("zz").is_err());
        assert!(hex32(&"11".repeat(31)).is_err());
        assert_eq!(hex32(&"11".repeat(32)).unwrap(), [0x11; 32]);
    }

    #[test]
    fn gen_node_uses_canonical_x25519_and_node_id() {
        let seed = [0x33u8; 32];
        let (public, node) = gen_node(&seed);
        assert_eq!(public, X25519.pubkey_from_secret(&seed));
        assert_eq!(node, node_id_from_pubkey(&public));
    }

    #[test]
    fn canonical_issue_approval_label_is_unversioned() {
        assert_eq!(issue::wire::APPROVAL_LABEL, b"r9 host issuance approval\0");
    }
}
