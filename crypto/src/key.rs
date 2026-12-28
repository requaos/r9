//! Zeroizing keys, Ed25519/X25519 key operations, file and labelled key
//! derivation, and typed capabilities.
//! For direction- and lane-specific derivations see [`crate::session`] and
//! [`crate::lane`].
//!
//! # The read-only guarantee is type-level, not cryptographic
//!
//! Keyed BLAKE3 is symmetric: anyone with the verification key bytes can
//! forge a tag. `KeyCapability<ReadOnly>` keeps those bytes private and
//! exposes verification but no sealing method.

use alloc::vec::Vec;
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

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

/// Strict Ed25519 verification over `domain_sep || msg`.
pub trait Ed25519Verifier {
    /// Verify `signature` under `pubkey`; the implementation must reject
    /// non-canonical `S` and small-order `R`.
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool;
}

/// Ed25519 signing for offline authority tools such as `domctl`.
pub trait Ed25519Signer {
    /// The public key for a 32-byte Ed25519 seed.
    fn pubkey_from_seed(&self, seed: &[u8; 32]) -> [u8; 32];
    /// Sign `domain_sep || msg` under a 32-byte seed.
    fn sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64];
}

/// X25519 operations behind r9's own byte-array API.
pub trait Dh25519 {
    /// The public key for a 32-byte secret scalar.
    fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32];
    /// The shared secret, or `None` for the all-zero low-order point.
    fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>>;
}

/// The pinned `x25519-dalek` backend.
#[derive(Copy, Clone, Debug, Default)]
pub struct X25519;

impl Dh25519 for X25519 {
    fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32] {
        x25519_dalek::x25519(*secret, x25519_dalek::X25519_BASEPOINT_BYTES)
    }

    fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<Zeroizing<[u8; 32]>> {
        let shared = Zeroizing::new(x25519_dalek::x25519(*secret, *peer_pub));
        if crate::mac::ct_eq(&shared[..], &[0u8; 32]) { None } else { Some(shared) }
    }
}

/// Upper bound on `domain_sep || msg` accepted by the canonical Ed25519
/// signing and strict verification path. It covers every canonical signed
/// object, including the maximum 1,168-byte beacon TBS plus its label.
pub const MAX_SIGNED_MESSAGE_LEN: usize = 4096;

struct SignedMessage(Vec<u8>);

impl Drop for SignedMessage {
    fn drop(&mut self) {
        self.0.as_mut_slice().zeroize();
    }
}

fn signed_message(domain_sep: &[u8], msg: &[u8]) -> Option<SignedMessage> {
    let len = domain_sep.len().checked_add(msg.len())?;
    if len > MAX_SIGNED_MESSAGE_LEN {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).ok()?;
    buf.resize(len, 0);
    buf[..domain_sep.len()].copy_from_slice(domain_sep);
    buf[domain_sep.len()..].copy_from_slice(msg);
    Some(SignedMessage(buf))
}

/// The pinned Ed25519 backend: 32-byte seeds, strict verification.
#[derive(Copy, Clone, Debug, Default)]
pub struct DalekEd25519;

impl DalekEd25519 {
    /// Sign `domain_sep || msg` using a checked heap buffer. Returns `None`
    /// on length overflow, allocation failure, or input above
    /// [`MAX_SIGNED_MESSAGE_LEN`].
    pub fn try_sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> Option<[u8; 64]> {
        use ed25519_dalek::Signer as _;
        let key = ed25519_dalek::SigningKey::from_bytes(seed);
        let buf = signed_message(domain_sep, msg)?;
        Some(key.sign(&buf.0).to_bytes())
    }

    /// Strictly verify `signature` over `domain_sep || msg` using a checked
    /// heap buffer. Returns `false` on any failure.
    pub fn verify_strict_checked(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool {
        let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(pubkey) else {
            return false;
        };
        let Some(buf) = signed_message(domain_sep, msg) else {
            return false;
        };
        let signature = ed25519_dalek::Signature::from_bytes(signature);
        key.verify_strict(&buf.0, &signature).is_ok()
    }
}

impl Ed25519Signer for DalekEd25519 {
    fn pubkey_from_seed(&self, seed: &[u8; 32]) -> [u8; 32] {
        ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    fn sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64] {
        self.try_sign(seed, domain_sep, msg).unwrap_or([0u8; 64])
    }
}

impl Ed25519Verifier for DalekEd25519 {
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool {
        self.verify_strict_checked(pubkey, domain_sep, msg, signature)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_signs_and_verifies_variable_tbs_beyond_the_old_stack_limit() {
        let seed = [0x11; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);

        let cert_label = b"r9 mesh cert\0";
        let cert_tbs = [0x33u8; 192];
        let cert_sig = DalekEd25519.sign(&seed, cert_label, &cert_tbs);
        assert_ne!(cert_sig, [0u8; 64]);
        assert!(DalekEd25519.verify_strict(&pubkey, cert_label, &cert_tbs, &cert_sig));

        let beacon_label = b"r9 mesh beacon sig\0";
        let beacon_tbs = alloc::vec![0x5au8; 1168];
        let beacon_sig = DalekEd25519.sign(&seed, beacon_label, &beacon_tbs);
        assert_ne!(beacon_sig, [0u8; 64]);
        assert!(DalekEd25519.verify_strict(&pubkey, beacon_label, &beacon_tbs, &beacon_sig));
        assert!(!DalekEd25519.verify_strict(
            &pubkey,
            b"r9 mesh beacon sig",
            &beacon_tbs,
            &beacon_sig
        ));

        let mut tampered = beacon_tbs.clone();
        tampered[0] ^= 1;
        assert!(!DalekEd25519.verify_strict(&pubkey, beacon_label, &tampered, &beacon_sig));
    }

    #[test]
    fn ed25519_checked_path_rejects_inputs_above_the_bounded_maximum() {
        let seed = [0x22; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let huge = alloc::vec![0u8; MAX_SIGNED_MESSAGE_LEN + 1 - b"r9 mesh cert\0".len()];
        assert_eq!(DalekEd25519.try_sign(&seed, b"r9 mesh cert\0", &huge), None);
        assert_eq!(DalekEd25519.sign(&seed, b"r9 mesh cert\0", &huge), [0u8; 64]);
        assert!(!DalekEd25519.verify_strict(&pubkey, b"r9 mesh cert\0", &huge, &[0u8; 64]));

        let exact = alloc::vec![0u8; MAX_SIGNED_MESSAGE_LEN - b"r9 mesh cert\0".len()];
        let sig = DalekEd25519.try_sign(&seed, b"r9 mesh cert\0", &exact).expect("at limit");
        assert!(DalekEd25519.verify_strict(&pubkey, b"r9 mesh cert\0", &exact, &sig));
    }
}
