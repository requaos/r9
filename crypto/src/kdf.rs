//! HMAC-SHA256 (RFC 4231 vectors) and HKDF-SHA256 (RFC 5869).

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// The SHA-256 output length in bytes (FIPS 180-4).
pub const SHA256_LEN: usize = 32;

/// One-shot HMAC-SHA256 (RFC 2104 §2 over SHA-256, RFC 4231 vectors).
///
/// Any key length is accepted: RFC 2104 hashes keys longer than the 64-byte
/// block and zero-pads shorter ones.  The 32-byte tag is returned by value so
/// no caller-visible allocation is needed.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; SHA256_LEN] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .expect("HMAC accepts a key of any length (RFC 2104 §3)");
    mac.update(msg);
    mac.finalize().into_bytes().into()
}

/// The largest HKDF-SHA256 output: 255 × 32 bytes, the RFC 5869 §2.3 limit
/// (`L <= 255 * HashLen`).  A longer request is refused, never truncated.
pub const HKDF_MAX_OUTPUT: usize = 255 * SHA256_LEN;

/// HKDF-Extract (RFC 5869 §2.2): `PRK = HMAC-SHA256(salt, IKM)`.
///
/// `salt` is the optional per-protocol salt; an empty slice is the RFC 5869
/// "no salt" case, which HMAC handles as an all-zero key.  The 32-byte PRK
/// is returned by value, and its argument order is part of the contract:
/// `hkdf_extract(salt, ikm)`, never the reverse.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; SHA256_LEN] {
    let (prk, _) = Hkdf::<Sha256>::extract(Some(salt), ikm);
    prk.into()
}

/// HKDF-Expand (RFC 5869 §2.3): fill `okm` from `prk` with `info` as the
/// context string.
///
/// `okm`'s length is the RFC's `L`; more than [`HKDF_MAX_OUTPUT`] bytes is
/// an error and leaves `okm` untouched.  A zero-length `okm` is `Ok`.
pub fn hkdf_expand(
    prk: &[u8; SHA256_LEN],
    info: &[u8],
    okm: &mut [u8],
) -> crate::Result<()> {
    if okm.len() > HKDF_MAX_OUTPUT {
        return Err(crate::Error::OutputTooLong);
    }
    let hkdf = Hkdf::<Sha256>::from_prk(prk)
        .expect("a 32-byte PRK is exactly the SHA-256 HKDF length (RFC 5869 §2.2)");
    hkdf.expand(info, okm)
        .map_err(|_| crate::Error::OutputTooLong)
}
