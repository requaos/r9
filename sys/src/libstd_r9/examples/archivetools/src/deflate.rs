//! Raw DEFLATE (RFC 1951) by `miniz_oxide`: one compression entry and a
//! prefix decompression that says how many input bytes it took, which gzip
//! and zip need to find the next member.

use miniz_oxide::inflate::stream::inflate;
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

/// Compress `data` as a raw deflate stream at `level` (0-10).
pub fn compress(data: &[u8], level: u8) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec(data, level)
}

/// Decompress a raw deflate stream at the start of `input`: the plaintext and
/// the number of input bytes the stream took.
pub fn decompress_prefix(input: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut state = miniz_oxide::inflate::stream::InflateState::new_boxed(DataFormat::Raw);
    let mut out = Vec::new();
    let mut consumed = 0usize;
    loop {
        let mut chunk = vec![0u8; 64 * 1024];
        let result = inflate(&mut state, &input[consumed..], &mut chunk, MZFlush::None);
        out.extend_from_slice(&chunk[..result.bytes_written]);
        consumed += result.bytes_consumed;
        match result.status {
            Ok(MZStatus::StreamEnd) => return Ok((out, consumed)),
            Ok(MZStatus::Ok) => {
                if result.bytes_consumed == 0 && result.bytes_written == 0 {
                    return Err("deflate: truncated stream".into());
                }
            }
            Ok(_) => return Err("deflate: unexpected status".into()),
            Err(_) => return Err("deflate: invalid stream".into()),
        }
    }
}
