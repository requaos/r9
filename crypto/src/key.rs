//! Zeroizing keys, file and labelled key derivation, and typed capabilities.
//! For direction- and lane-specific derivations see [`crate::session`] and
//! [`crate::lane`].
//!
//! # The read-only guarantee is type-level, not cryptographic
//!
//! Keyed BLAKE3 is symmetric: anyone with the verification key bytes can
//! forge a tag. `KeyCapability<ReadOnly>` keeps those bytes private and
//! exposes verification but no sealing method.

use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

/// The key length in bytes: one SHA-256 HKDF output, 256 bits.
pub const KEY_LEN: usize = 32;

/// One 256-bit key held in self-zeroizing storage.
///
/// The public API exposes neither key bytes nor a printable representation.
/// Each clone owns a separate copy and zeroizes it on drop.
#[derive(Clone)]
pub struct Key {
    bytes: Zeroizing<[u8; KEY_LEN]>,
}

impl Key {
    /// Wrap 32 bytes as a key.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Key {
        Key { bytes: Zeroizing::new(bytes) }
    }

    /// Compare all key bytes without exiting on the first mismatch.
    pub fn ct_eq(&self, other: &Key) -> bool {
        let mut acc = 0u8;
        for (a, b) in self.bytes.iter().zip(other.bytes.iter()) {
            acc |= a ^ b;
        }
        acc == 0
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

/// `K_file = HKDF-Expand(K_user, Qid.path || Qid.vers, 32)` (RFC §3.2).
///
/// Fixed-width little-endian fields match 9P wire order and make the
/// boundary between the eight-byte path and four-byte version unambiguous.
pub fn k_file(k_user: &Key, qid_path: u64, qid_vers: u32) -> Key {
    let mut info = [0u8; 12];
    info[..8].copy_from_slice(&qid_path.to_le_bytes());
    info[8..].copy_from_slice(&qid_vers.to_le_bytes());

    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    crate::kdf::hkdf_expand(k_user.bytes(), &info, &mut out[..])
        .expect("a 32-byte HKDF-SHA256 expand is within the 255 x 32 RFC 5869 limit");
    Key { bytes: out }
}

/// Expand `parent` with `label` then `context` as the HKDF `info`.
///
/// The two slices are concatenated with no framing, which is the RFC's
/// `"9P-AEAD-FID" || fid` shape: `("ab", "c")` and `("a", "bc")` give the
/// same key. Use fixed-length labels to avoid ambiguous inputs.
pub fn derive_labelled(parent: &Key, label: &[u8], context: &[u8]) -> Key {
    // Multi-part expansion avoids allocating a concatenation buffer.
    let hkdf = Hkdf::<Sha256>::from_prk(parent.bytes())
        .expect("a 32-byte PRK is exactly the SHA-256 HKDF length (RFC 5869 §2.2)");

    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    hkdf.expand_multi_info(&[label, context], &mut out[..])
        .expect("a 32-byte HKDF-SHA256 expand is within the 255 x 32 RFC 5869 limit");
    Key { bytes: out }
}

// Capability states

/// Read-write capabilities hold separate decryption and MAC keys.
pub struct ReadWrite {
    k_dec: Key,
    k_mac: Key,
}

/// The read-only capability state: the parent's decryption key and the key
/// used to verify tags.
pub struct ReadOnly {
    k_dec: Key,
    blake3_verify: Key,
}

/// A capability over one state.
///
/// `KeyCapability<ReadWrite>` seals and verifies; `KeyCapability<ReadOnly>`
/// verifies and has no sealing method.  Both decrypt.  The state values are
/// private and no accessor returns a key.
pub struct KeyCapability<S> {
    state: S,
}

impl KeyCapability<ReadWrite> {
    /// Build a read-write capability from a decryption key and a MAC key.
    pub fn new(k_dec: Key, k_mac: Key) -> KeyCapability<ReadWrite> {
        KeyCapability { state: ReadWrite { k_dec, k_mac } }
    }

    /// Seal `msg` under the MAC key: the 32-byte keyed BLAKE3 tag.
    pub fn seal(&self, msg: &[u8]) -> [u8; crate::mac::BLAKE3_OUT_LEN] {
        crate::mac::blake3_keyed(self.state.k_mac.bytes(), msg)
    }

    /// Inherit the decryption key and restrict MAC use to verification.
    pub fn read_only(&self) -> KeyCapability<ReadOnly> {
        KeyCapability {
            state: ReadOnly {
                k_dec: self.state.k_dec.clone(),
                blake3_verify: self.state.k_mac.clone(),
            },
        }
    }

    /// Verify a tag over `msg` under the MAC key.
    pub fn verify(&self, msg: &[u8], tag: &[u8]) -> crate::Result<()> {
        crate::mac::verify_keyed(self.state.k_mac.bytes(), msg, tag)
    }

    /// XOR the ChaCha20 keystream under `k_dec` into `buf`, from `counter`
    /// with `nonce`.
    pub fn apply_keystream(
        &self,
        nonce: &[u8; 12],
        counter: u32,
        buf: &mut [u8],
    ) -> crate::Result<()> {
        crate::page::chacha20_xor(self.state.k_dec.bytes(), nonce, counter, buf)
    }
}

/// A read-only holder can verify a tag the read-write parent sealed:
///
/// ```
/// use crypto::key::{Key, KeyCapability};
///
/// let rw = KeyCapability::new(Key::from_bytes([0x11; 32]), Key::from_bytes([0x22; 32]));
/// let tag = rw.seal(b"page");
/// let ro = rw.read_only();
/// assert!(ro.verify(b"page", &tag).is_ok());
/// ```
///
/// The same example with the final call replaced by `seal` does not compile:
///
/// ```compile_fail
/// use crypto::key::{Key, KeyCapability};
///
/// let rw = KeyCapability::new(Key::from_bytes([0x11; 32]), Key::from_bytes([0x22; 32]));
/// let tag = rw.seal(b"page");
/// let ro = rw.read_only();
/// let _ = ro.seal(b"page");
/// ```
impl KeyCapability<ReadOnly> {
    /// Verify a tag over `msg` under the verification key.
    pub fn verify(&self, msg: &[u8], tag: &[u8]) -> crate::Result<()> {
        crate::mac::verify_keyed(self.state.blake3_verify.bytes(), msg, tag)
    }

    /// XOR the ChaCha20 keystream under the inherited `k_dec` into `buf`,
    /// from `counter` with `nonce`.
    pub fn apply_keystream(
        &self,
        nonce: &[u8; 12],
        counter: u32,
        buf: &mut [u8],
    ) -> crate::Result<()> {
        crate::page::chacha20_xor(self.state.k_dec.bytes(), nonce, counter, buf)
    }
}
