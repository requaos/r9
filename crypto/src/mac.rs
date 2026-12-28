//! BLAKE3 hashing, message authentication, and labelled mesh identity derivation.
//!
//! Packets, pages and capabilities use BLAKE3's native keyed mode. The RFC's
//! “HMAC-BLAKE3” capability tag is a truncated keyed hash, not HMAC.
//!
//! Both one-shot and incremental hashing use tree mode above 1024 bytes.
//! The labelled derivation helpers are independent of any certificate or
//! handshake encoding so canonical identity and Noise code can share them.

use blake3::Hasher;

/// The BLAKE3 output length in bytes (the default-length hash).
pub const BLAKE3_OUT_LEN: usize = 32;

/// The BLAKE3 key length in bytes (keyed mode).
pub const BLAKE3_KEY_LEN: usize = 32;

/// The auth-domain hash domain separator.
pub const AUTHDOM_HASH_DOMAIN: &[u8] = b"r9 mesh authdom";

/// The dual-key authority binding domain separator.
pub const AUTHKEY_BIND_DOMAIN: &[u8] = b"r9 mesh auth key";

/// The node-ID domain separator.
pub const NODE_ID_DOMAIN: &[u8] = b"r9 mesh node id";

/// The one-shot unkeyed BLAKE3 hash of `msg`, 32-byte output.
pub fn blake3_hash(msg: &[u8]) -> [u8; BLAKE3_OUT_LEN] {
    *blake3::hash(msg).as_bytes()
}

/// The one-shot keyed BLAKE3 hash of `msg` under `key`, 32-byte output.
pub fn blake3_keyed(key: &[u8; BLAKE3_KEY_LEN], msg: &[u8]) -> [u8; BLAKE3_OUT_LEN] {
    *blake3::keyed_hash(key, msg).as_bytes()
}

/// An incremental BLAKE3 hasher: unkeyed via [`Blake3::new`], keyed via
/// [`Blake3::new_keyed`].  Feeding the same bytes through any split of
/// `update` calls gives the one-shot result.
pub struct Blake3 {
    hasher: Hasher,
}

impl Blake3 {
    /// A new unkeyed hasher.
    pub fn new() -> Blake3 {
        Blake3 { hasher: Hasher::new() }
    }

    /// A new keyed hasher.
    pub fn new_keyed(key: &[u8; BLAKE3_KEY_LEN]) -> Blake3 {
        Blake3 { hasher: Hasher::new_keyed(key) }
    }

    /// Absorb `data`.
    pub fn update(&mut self, data: &[u8]) {
        self.hasher.update(data);
    }

    /// The 32-byte hash of everything absorbed so far.
    pub fn finalize(&self) -> [u8; BLAKE3_OUT_LEN] {
        *self.hasher.finalize().as_bytes()
    }
}

/// `BLAKE3_128("r9 mesh authdom" || domain)`.
pub fn hash_auth_domain(domain: &str) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(AUTHDOM_HASH_DOMAIN);
    hasher.update(domain.as_bytes());
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// `BLAKE3_128("r9 mesh auth key" || static_x25519_pub || ed25519_sign_pub)`:
/// the 16-byte dual-key commitment an AUTHORITY certificate carries as its
/// NodeId.
pub fn authority_binding_id(static_x25519_pub: &[u8; 32], ed25519_sign_pub: &[u8; 32]) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(AUTHKEY_BIND_DOMAIN);
    hasher.update(static_x25519_pub);
    hasher.update(ed25519_sign_pub);
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// `BLAKE3_128("r9 mesh node id" || pubkey)`.
pub fn node_id_from_pubkey(pubkey: &[u8; 32]) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(NODE_ID_DOMAIN);
    hasher.update(pubkey);
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// Compare equal-length inputs without exiting on the first mismatch.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b) {
        acc |= x ^ y;
    }
    acc == 0
}

/// Verify a keyed BLAKE3 tag over `msg` under `key`.
///
/// Compare the supplied prefix in constant time for a given tag length.
/// Lengths outside 1..=32 return `BadTagLength`. Callers enforce the protocol
/// length, such as 16 bytes for [`crate::session::cap_verify`].
pub fn verify_keyed(key: &[u8; BLAKE3_KEY_LEN], msg: &[u8], tag: &[u8]) -> crate::Result<()> {
    if tag.is_empty() || tag.len() > BLAKE3_OUT_LEN {
        return Err(crate::Error::BadTagLength);
    }

    let computed = blake3::keyed_hash(key, msg);

    if tag.len() == BLAKE3_OUT_LEN {
        // `blake3::Hash` equality is constant-time, unlike slice equality.
        let expected = blake3::Hash::from_bytes(
            tag.try_into()
                .expect("tag length is exactly BLAKE3_OUT_LEN on this path"),
        );
        return if computed == expected { Ok(()) } else { Err(crate::Error::TagMismatch) };
    }

    // Compare the entire prefix without exiting on the first mismatch.
    let mut acc = 0u8;
    for (computed_byte, tag_byte) in computed.as_bytes().iter().zip(tag) {
        acc |= computed_byte ^ tag_byte;
    }
    if acc == 0 { Ok(()) } else { Err(crate::Error::TagMismatch) }
}
