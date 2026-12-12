//! gzip — RFC 1952 members, compressed and checked by `flate2`.
//!
//! [`encode`] writes one member with the original name; [`decode`] accepts
//! one or more members back to back and refuses a bad header, CRC or length.

use std::io::{Read, Write};

use flate2::bufread::GzDecoder;
use flate2::{Compression, GzBuilder};

/// A gzip member's header fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub mtime: u32,
    pub os: u8,
    pub name: Option<Vec<u8>>,
    pub comment: Option<Vec<u8>>,
    pub extra: Option<Vec<u8>>,
}

impl From<flate2::GzHeader> for Header {
    fn from(header: flate2::GzHeader) -> Header {
        Header {
            mtime: header.mtime(),
            os: header.operating_system(),
            name: header.filename().map(<[u8]>::to_vec),
            comment: header.comment().map(<[u8]>::to_vec),
            extra: header.extra().map(<[u8]>::to_vec),
        }
    }
}

/// Compress `data` as one gzip member.
pub fn encode(data: &[u8], name: Option<&[u8]>) -> Vec<u8> {
    let mut builder = GzBuilder::new().mtime(0).operating_system(255);
    if let Some(name) = name {
        builder = builder.filename(name.split(|&b| b == 0).next().unwrap_or(name));
    }
    let mut encoder = builder.write(Vec::new(), Compression::default());
    encoder.write_all(data).expect("gzip into a Vec cannot fail");
    encoder.finish().expect("gzip into a Vec cannot fail")
}

/// Decompress every member of `data` to one output.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        if data[at..].iter().all(|&b| b == 0) {
            break;
        }
        if data.len() - at < 2 || data[at] != 0x1f || data[at + 1] != 0x8b {
            return Err("gzip: bad magic".into());
        }
        let mut decoder = GzDecoder::new(&data[at..]);
        decoder.read_to_end(&mut out).map_err(|error| {
            if error.to_string().contains("checksum") {
                "gzip: CRC mismatch".to_string()
            } else {
                format!("gzip: {error}")
            }
        })?;
        let rest = decoder.into_inner();
        let used = data.len() - at - rest.len();
        if used == 0 {
            return Err("gzip: decoder made no progress".into());
        }
        at += used;
    }
    Ok(out)
}

/// The member's header fields, read without decompressing the body.
pub fn header(data: &[u8]) -> Result<Header, String> {
    let decoder = GzDecoder::new(data);
    decoder
        .header()
        .cloned()
        .map(Header::from)
        .ok_or_else(|| "gzip: bad header".to_string())
}

/// The member's declared name, if any.
pub fn member_name(data: &[u8]) -> Option<Vec<u8>> {
    header(data).ok().and_then(|header| header.name)
}
