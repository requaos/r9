//! gzip — RFC 1952 members over raw DEFLATE (RFC 1951), the stream by
//! `flate2`'s Rust backend and the checksum by `crc32fast`.
//!
//! A member is a ten-byte header, the optional extra, name and comment
//! fields, a header CRC when `FHCRC` is set, the deflate stream, and the
//! trailer's CRC-32 and input size.  [`encode`] writes one member with the
//! original name; [`decode`] reads one or more members back to back and
//! refuses a bad header, a bad CRC, a bad length or a truncated member.

use crate::crc32::crc32;
use crate::deflate;

const ID1: u8 = 0x1f;
const ID2: u8 = 0x8b;
const CM_DEFLATE: u8 = 8;

const FHCRC: u8 = 0x02;
const FEXTRA: u8 = 0x04;
const FNAME: u8 = 0x08;
const FCOMMENT: u8 = 0x10;

/// A gzip member's header fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub mtime: u32,
    pub os: u8,
    pub name: Option<Vec<u8>>,
    pub comment: Option<Vec<u8>>,
    pub extra: Option<Vec<u8>>,
}

/// Compress `data` as one gzip member.
pub fn encode(data: &[u8], name: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 32);
    out.extend_from_slice(&[ID1, ID2, CM_DEFLATE]);
    out.push(if name.is_some() { FNAME } else { 0 });
    out.extend_from_slice(&0u32.to_le_bytes()); // MTIME
    out.push(0); // XFL
    out.push(255); // OS: unknown
    if let Some(name) = name {
        let name = name.split(|&b| b == 0).next().unwrap_or(name);
        out.extend_from_slice(name);
        out.push(0);
    }
    out.extend_from_slice(&deflate::compress(data, 6));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// Decompress every member of `data` to one output.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        if data[at..].iter().all(|&b| b == 0) {
            break;
        }
        let (plain, header, used) = decode_member(&data[at..])?;
        let _ = header;
        out.extend_from_slice(&plain);
        at += used;
    }
    Ok(out)
}

/// Decode one member: its plaintext, its header, and its whole length.
pub fn decode_member(data: &[u8]) -> Result<(Vec<u8>, Header, usize), String> {
    let (body, header, header_len) = read_header(data)?;
    let (plain, stream_len) = deflate::decompress_prefix(body)?;
    let trailer_at = header_len + stream_len;
    if trailer_at + 8 > data.len() {
        return Err("gzip: truncated trailer".into());
    }
    let want_crc = u32::from_le_bytes(data[trailer_at..trailer_at + 4].try_into().unwrap());
    let want_len = u32::from_le_bytes(data[trailer_at + 4..trailer_at + 8].try_into().unwrap());
    if crc32(&plain) != want_crc {
        return Err("gzip: CRC mismatch".into());
    }
    if plain.len() as u32 != want_len {
        return Err("gzip: length mismatch".into());
    }
    Ok((plain, header, trailer_at + 8))
}

/// Read a member header: the deflate bytes, the header fields, and the
/// header's length.
fn read_header(data: &[u8]) -> Result<(&[u8], Header, usize), String> {
    if data.len() < 10 {
        return Err("gzip: truncated header".into());
    }
    if data[0] != ID1 || data[1] != ID2 {
        return Err("gzip: bad magic".into());
    }
    if data[2] != CM_DEFLATE {
        return Err(format!("gzip: unknown method {}", data[2]));
    }
    let flags = data[3];
    if flags & 0xe0 != 0 {
        return Err("gzip: reserved flags set".into());
    }
    let mut header = Header {
        mtime: u32::from_le_bytes(data[4..8].try_into().unwrap()),
        os: data[9],
        ..Header::default()
    };
    let mut at = 10usize;
    if flags & FEXTRA != 0 {
        if at + 2 > data.len() {
            return Err("gzip: truncated extra".into());
        }
        let len = usize::from(u16::from_le_bytes(data[at..at + 2].try_into().unwrap()));
        at += 2;
        if at + len > data.len() {
            return Err("gzip: truncated extra".into());
        }
        header.extra = Some(data[at..at + len].to_vec());
        at += len;
    }
    if flags & FNAME != 0 {
        let end = data[at..].iter().position(|&b| b == 0).ok_or("gzip: unterminated name")?;
        header.name = Some(data[at..at + end].to_vec());
        at += end + 1;
    }
    if flags & FCOMMENT != 0 {
        let end = data[at..].iter().position(|&b| b == 0).ok_or("gzip: unterminated comment")?;
        header.comment = Some(data[at..at + end].to_vec());
        at += end + 1;
    }
    if flags & FHCRC != 0 {
        if at + 2 > data.len() {
            return Err("gzip: truncated header CRC".into());
        }
        let want = u16::from_le_bytes(data[at..at + 2].try_into().unwrap());
        let got = (crc32(&data[..at]) & 0xffff) as u16;
        if want != got {
            return Err("gzip: header CRC mismatch".into());
        }
        at += 2;
    }
    Ok((&data[at..], header, at))
}

/// The member's declared name, if any.
pub fn member_name(data: &[u8]) -> Option<Vec<u8>> {
    read_header(data).ok().and_then(|(_, h, _)| h.name)
}
