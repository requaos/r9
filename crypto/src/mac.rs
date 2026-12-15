//! BLAKE3 hashing and message authentication.
//!
//! Packets, pages and capabilities use BLAKE3's native keyed mode. The RFC's
//! “HMAC-BLAKE3” capability tag is a truncated keyed hash, not HMAC.
//!
//! Both one-shot and incremental hashing use tree mode above 1024 bytes.

use blake3::Hasher;

/// The BLAKE3 output length in bytes (the default-length hash).
pub const BLAKE3_OUT_LEN: usize = 32;

/// The BLAKE3 key length in bytes (keyed mode).
pub const BLAKE3_KEY_LEN: usize = 32;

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
