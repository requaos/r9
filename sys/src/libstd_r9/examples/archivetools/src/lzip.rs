//! lzip — LZMA1 members with the format's fixed lc/lp/pb and CRC-32 trailer,
//! by `lzma-rust2` (pure Rust, `no_std` + `alloc`).
//!
//! [`encode`] writes one member with the default 1 MiB dictionary;
//! [`decode`] reads every member, checking each trailer.

use lzma_rust2::{LzipOptions, LzipReader, LzipWriter, Read as _, Write as _};

/// Compress `data` as one lzip member with the default 1 MiB dictionary.
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut options = LzipOptions::with_preset(6);
    options.lzma_options.dict_size = 1 << 20;
    let mut writer = LzipWriter::new(Vec::new(), options);
    writer.write_all(data).expect("lzip into a Vec cannot fail");
    writer.finish().expect("lzip into a Vec cannot fail")
}

/// Decompress every member of `data`.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = LzipReader::new(data);
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(error) => return Err(format!("lzip: {error:?}")),
        }
    }
}
