#![cfg_attr(not(any(test)), no_std)]
#![forbid(unsafe_code)]

//! Cryptographic primitives, mesh certificates, Noise handshakes and
//! transport keys for r9.
//!
//! The public API hides backend types so known-answer tests exercise the
//! same wrappers as callers.
//!
//! `#![forbid(unsafe_code)]` covers this crate. See `UNSAFE-AUDIT.md` for
//! the separate dependency audit.

extern crate alloc;

pub mod cert;
pub mod crl;
pub mod identity;
pub mod kdf;
pub mod key;
pub mod lane;
pub mod noise_ik;
pub mod mac;
pub mod page;
pub mod session;
pub mod userdir;

/// Errors returned by crypto's fallible operations.
///
/// Kernel callers can reject impossible lengths and stream positions
/// without panicking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// An HKDF expand asked for more than 255 × hash-length bytes
    /// (RFC 5869 §2.3).
    OutputTooLong,
    /// A ChaCha20 seek would pass the RFC 8439 32-bit block counter limit.
    CounterOverflow,
    /// A tag did not verify against the expected value.
    TagMismatch,
    /// A tag had the wrong length for the primitive.
    BadTagLength,
}

/// crypto's result alias.
pub type Result<T> = core::result::Result<T, Error>;
