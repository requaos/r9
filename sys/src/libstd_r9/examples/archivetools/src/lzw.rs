//! `compress` — the LZW `.Z` format (ncompress), by `oxiarc-lzw`.
//!
//! The header is `1f 9d`, a flags byte (block mode in bit 7, the maximum
//! code width in bits 0-4), then codes packed least-significant-bit first
//! in blocks of eight.  `weezl` was evaluated first: its own README says it
//! implements GIF/TIFF LZW and is not compatible with `compress(1)`, so the
//! `.Z` codec here comes from the `z` module of `oxiarc-lzw` instead.

/// Compress `data` to `.Z` at `maxbits` (9-16), always in block mode.
pub fn encode(data: &[u8], maxbits: u32) -> Vec<u8> {
    oxiarc_lzw::z::compress(data, maxbits.clamp(9, 16) as u8)
        .expect("a code width in 9..=16 is valid")
}

/// Decompress a `.Z` stream.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    oxiarc_lzw::z::decompress(data).map_err(|error| format!("compress: {error}"))
}
