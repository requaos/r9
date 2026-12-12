//! `compress` — the LZW `.Z` format (ncompress), by `oxiarc-lzw`'s `z`
//! module.
//!
//! The `1f 9d` header, block mode, 9-16 bit codes and the eight-code group
//! padding all live in the upstream codec.  `weezl` was evaluated first and
//! rejected: its LZW is the GIF/TIFF variant (12-bit ceiling, mandatory
//! leading CLEAR), which cannot read or write `compress(1)` streams.

/// Compress `data` to `.Z` at `maxbits` (9-16), always in block mode.
pub fn encode(data: &[u8], maxbits: u32) -> Vec<u8> {
    oxiarc_lzw::z::compress(data, maxbits.clamp(9, 16) as u8)
        .expect("a code width in 9..=16 is valid")
}

/// Decompress a `.Z` stream.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    oxiarc_lzw::z::decompress(data).map_err(|error| format!("compress: {error}"))
}
