//! Raw DEFLATE (RFC 1951) by `flate2`'s Rust backend: one compression
//! entry and a prefix decompression that says how many input bytes it took,
//! which gzip needs to find the next member.

use std::io::Write;

use flate2::{Compression, Decompress, FlushDecompress, Status};

/// Compress `data` as a raw deflate stream at `level` (0-9).
pub fn compress(data: &[u8], level: u8) -> Vec<u8> {
    let level = u32::from(level.min(9));
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), Compression::new(level));
    encoder.write_all(data).expect("deflate into a Vec cannot fail");
    encoder.finish().expect("deflate into a Vec cannot fail")
}

/// Decompress a raw deflate stream at the start of `input`: the plaintext and
/// the number of input bytes the stream took.
pub fn decompress_prefix(mut input: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut decoder = Decompress::new(false);
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let before_in = decoder.total_in();
        let before_out = decoder.total_out();
        let status = decoder
            .decompress(input, &mut chunk, FlushDecompress::None)
            .map_err(|_| "deflate: invalid stream".to_string())?;
        let consumed = (decoder.total_in() - before_in) as usize;
        let produced = (decoder.total_out() - before_out) as usize;
        out.extend_from_slice(&chunk[..produced]);
        input = &input[consumed..];
        match status {
            Status::StreamEnd => return Ok((out, decoder.total_in() as usize)),
            Status::Ok | Status::BufError => {
                if consumed == 0 && produced == 0 {
                    return Err("deflate: truncated stream".into());
                }
            }
        }
    }
}
