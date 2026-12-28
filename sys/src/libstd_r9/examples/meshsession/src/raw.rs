//! Canonical `r9mesh\0\0` raw transport helpers. The canonical exchange lives
//! in [`crate::segmented::raw`]; this module owns the fixed wire helpers used
//! by both ends.
//!
//! ```text
//! C->S  "r9mesh\0\0" aname[u16] uname[u16] Msg1[u32]
//! S->C  0x00 Msg2[u32]          accepted
//! S->C  0x01 reason[u16]        refused
//! ```
//!
//! Names are `u16` length-prefixed UTF-8; message bodies are `u32`
//! length-prefixed canonical Noise/grant messages. Both ends hash every byte
//! in order into `H_0`.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::mac::Blake3;

/// The canonical raw transport magic.
pub const MAGIC: &[u8; 8] = b"r9mesh\0\0";
pub(crate) const MAX_STR: usize = 256;

pub(crate) fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    if s.len() > MAX_STR {
        return Err("hello string too long".into());
    }
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

pub(crate) fn read_exact<R: Read + ?Sized>(
    r: &mut R,
    buf: &mut [u8],
    t: &mut Blake3,
) -> Result<(), String> {
    r.read_exact(buf).map_err(|e| format!("handshake read: {e}"))?;
    t.update(buf);
    Ok(())
}

pub(crate) fn get_str<R: Read + ?Sized>(r: &mut R, t: &mut Blake3) -> Result<String, String> {
    let mut len = [0u8; 2];
    read_exact(r, &mut len, t)?;
    let len = u16::from_le_bytes(len) as usize;
    if len > MAX_STR {
        return Err("hello string too long".into());
    }
    let mut buf = vec![0u8; len];
    read_exact(r, &mut buf, t)?;
    String::from_utf8(buf).map_err(|_| "hello string is not UTF-8".to_string())
}

pub(crate) fn send<W: Write + ?Sized>(
    w: &mut W,
    bytes: &[u8],
    t: &mut Blake3,
) -> Result<(), String> {
    t.update(bytes);
    w.write_all(bytes).and_then(|_| w.flush()).map_err(|e| format!("handshake write: {e}"))
}
