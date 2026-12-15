//! ChaCha20 in the RFC 8439 layout.
//!
//! Callers supply the 96-bit nonce and 32-bit block counter. Reusing a
//! keystream for two messages exposes their plaintext XOR. For transport
//! nonce construction see [`crate::session::DirectionKeys::nonce`].
//!
//! # Limit per key and nonce
//!
//! This module produces block indices 0 to `u32::MAX - 1` and never block
//! index `u32::MAX`, so one key and nonce cover at most 2^32 - 1 blocks,
//! 274,877,906,880 bytes (256 GiB less 64 bytes) from counter 0.  RFC 8439
//! allows one block more (2^32 blocks).  The difference is the pinned
//! `chacha20 =0.10.2` crate, which refuses the last counter value so its
//! counter can never wrap.  A call that would need block index `u32::MAX`
//! returns `Err(Error::CounterOverflow)` and writes nothing.

use chacha20::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};

/// The ChaCha20 key length in bytes (RFC 8439 §2.3: 256 bits).
pub const CHACHA20_KEY_LEN: usize = 32;

/// The ChaCha20 nonce length in bytes (RFC 8439 §2.3: 96 bits).
pub const CHACHA20_NONCE_LEN: usize = 12;

/// The ChaCha20 block (keystream) length in bytes (RFC 8439 §2.3: 512 bits).
pub const CHACHA20_BLOCK_LEN: usize = 64;

/// The number of blocks one key and nonce can produce through this module:
/// 2^32 - 1, covering block indices 0 to `u32::MAX - 1`.  See the module
/// documentation's "Limit per key and nonce" section.
pub const CHACHA20_MAX_BLOCKS: u64 = u32::MAX as u64;

/// The ChaCha20 block function (RFC 8439 §2.3): the 64-byte serialized
/// keystream block for `counter`.
///
/// The caller supplies the 32-bit counter and the 96-bit nonce explicitly.
/// Block index `u32::MAX` is never produced: that call returns
/// `Err(Error::CounterOverflow)` and no block.
pub fn chacha20_block(key: &[u8; 32], nonce: &[u8; 12], counter: u32) -> crate::Result<[u8; 64]> {
    // The block function is the keystream applied to 64 zero bytes
    // (RFC 8439 §2.3: the keystream block is the serialized state).
    let mut block = [0u8; CHACHA20_BLOCK_LEN];
    chacha20_xor(key, nonce, counter, &mut block)?;
    Ok(block)
}

/// XOR the ChaCha20 keystream into `buf` (RFC 8439 §2.4), starting at block
/// `counter`.
///
/// The caller supplies the 32-bit counter and the 96-bit nonce explicitly,
/// and owns the no-reuse duty for `(key, nonce, counter)`.  A zero-length
/// buffer is `Ok` for every counter value.  A buffer that would need block
/// index `u32::MAX` returns `Err(Error::CounterOverflow)` and leaves `buf`
/// untouched.
pub fn chacha20_xor(
    key: &[u8; 32],
    nonce: &[u8; 12],
    counter: u32,
    buf: &mut [u8],
) -> crate::Result<()> {
    if buf.is_empty() {
        return Ok(());
    }

    // Enforce the counter limit before the cipher can modify any bytes.
    let blocks = (buf.len() as u64).div_ceil(CHACHA20_BLOCK_LEN as u64);
    if blocks > CHACHA20_MAX_BLOCKS - u64::from(counter) {
        return Err(crate::Error::CounterOverflow);
    }

    // `counter` counts blocks; `try_seek` counts bytes.
    let mut cipher = chacha20::ChaCha20::new(key.into(), nonce.into());
    cipher
        .try_seek(u64::from(counter) * CHACHA20_BLOCK_LEN as u64)
        .map_err(|_| crate::Error::CounterOverflow)?;
    cipher
        .try_apply_keystream(buf)
        .map_err(|_| crate::Error::CounterOverflow)
}
