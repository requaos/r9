//! bzip2 — the block-sorting codec, by the pure-Rust `bzip2` crate.
//!
//! The crate's default backend is `libbz2-rs-sys`, a Rust translation of
//! libbzip2: `bzip2-sys` (the C library) is never enabled.

use std::io::{Read, Write};

use bzip2::Compression;
use bzip2::read::MultiBzDecoder;
use bzip2::write::BzEncoder;

/// Compress `data` as one bzip2 stream.
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut encoder = BzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).expect("bzip2 into a Vec cannot fail");
    encoder.finish().expect("bzip2 into a Vec cannot fail")
}

/// Decompress a bzip2 stream, including concatenated streams.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    MultiBzDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|error| format!("bzip2: {error}"))?;
    Ok(out)
}
