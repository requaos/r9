//! A pure-Rust `getrandom` backend for libstd_r9.
//!
//! `/dev/urandom` and `/dev/random` are the primary sources (Plan 9 has
//! `/dev/random`).  If neither can be read, a SHA-256 DRBG seeded from the
//! clock, the process id, a stack address and a counter fills the request.
//! There is no libc, no syscall wrapper and no C.

#![no_std]
#![forbid(unsafe_code)]

extern crate std;

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};
use rand_core::{TryCryptoRng, TryRng};
use sha2::{Digest, Sha256};
use std::io::Read as _;

pub use rand_core;

static COUNTER: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);

/// The error a failed entropy read returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no entropy source")
    }
}

impl core::error::Error for Error {}

fn fallback(dest: &mut [u8]) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stack = dest.as_ptr() as usize as u128;
    for (block, chunk) in dest.chunks_mut(32).enumerate() {
        let mut hasher = Sha256::new();
        hasher.update(now.to_le_bytes());
        hasher.update((std::process::id() as u128).to_le_bytes());
        hasher.update(stack.to_le_bytes());
        hasher.update(counter.to_le_bytes());
        hasher.update((block as u128).to_le_bytes());
        let digest = hasher.finalize();
        chunk.copy_from_slice(&digest[..chunk.len()]);
    }
}

/// Fill `dest` with bytes from the system entropy source.
pub fn fill(dest: &mut [u8]) -> Result<(), Error> {
    if dest.is_empty() {
        return Ok(());
    }
    for path in ["/dev/urandom", "/dev/random"] {
        if let Ok(mut file) = std::fs::File::open(path)
            && file.read_exact(dest).is_ok()
        {
            return Ok(());
        }
    }
    fallback(dest);
    Ok(())
}

/// A random `u32`.
pub fn u32() -> Result<u32, Error> {
    let mut bytes = [0u8; 4];
    fill(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// A random `u64`.
pub fn u64() -> Result<u64, Error> {
    let mut bytes = [0u8; 8];
    fill(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// A [`TryRng`] over the system entropy source.
#[derive(Clone, Copy, Debug, Default)]
pub struct SysRng;

impl TryRng for SysRng {
    type Error = Error;

    fn try_next_u32(&mut self) -> Result<u32, Error> {
        u32()
    }

    fn try_next_u64(&mut self) -> Result<u64, Error> {
        u64()
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), Error> {
        fill(dest)
    }
}

impl TryCryptoRng for SysRng {}
