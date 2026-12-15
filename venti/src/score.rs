//! Compression-independent block addresses and index hints.

use crypto::mac::blake3_hash;

/// A block's content address: the 32-byte BLAKE3 digest of its plaintext.
pub type Score = [u8; 32];

/// The score of `plaintext`: BLAKE3 over the uncompressed block.
pub fn score_of(plaintext: &[u8]) -> Score {
    blake3_hash(plaintext)
}

/// The head fold: score bytes 0..8 little-endian.  It chooses the head block;
/// it is a hint, never the key.
pub fn head_fold(score: &Score) -> u64 {
    u64::from_le_bytes(score[0..8].try_into().expect("the first word is eight bytes"))
}

/// The chain fold: score bytes 8..16 little-endian.  It is the chained
/// overflow's key inside the head block.
pub fn chain_fold(score: &Score) -> u64 {
    u64::from_le_bytes(score[8..16].try_into().expect("the second word is eight bytes"))
}

/// The whole score as four little-endian `u64` words: the index's full-score
/// check on every candidate match.
pub fn score_words(score: &Score) -> [u64; 4] {
    core::array::from_fn(|i| {
        u64::from_le_bytes(score[i * 8..i * 8 + 8].try_into().expect("four eight-byte words"))
    })
}
