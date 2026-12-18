#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use crate::error::RpcError;

/// Strict upper bound on a frame payload, in bytes.
pub const MAX_FRAME_LEN: usize = 1 << 20;

/// Write one length-prefixed frame and flush it.
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), RpcError> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(RpcError::FrameTooLarge { len: payload.len(), max: MAX_FRAME_LEN });
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| RpcError::FrameTooLarge { len: payload.len(), max: MAX_FRAME_LEN })?;
    writer.write_all(&len.to_be_bytes()).map_err(RpcError::Io)?;
    writer.write_all(payload).map_err(RpcError::Io)?;
    writer.flush().map_err(RpcError::Io)?;
    Ok(())
}

/// Read one length-prefixed frame, rejecting lengths over [`MAX_FRAME_LEN`]
/// before allocating the payload buffer.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, RpcError> {
    let mut header = [0u8; 4];
    let mut got = 0usize;
    while got < header.len() {
        let dst = &mut header[got..];
        match reader.read(dst) {
            Ok(0) => {
                if got == 0 {
                    return Err(RpcError::Eof);
                }
                return Err(RpcError::TruncatedFrame { expected: header.len(), actual: got });
            }
            Ok(n) => {
                if n > dst.len() {
                    return Err(RpcError::Protocol(String::from(
                        "reader returned more bytes than requested",
                    )));
                }
                got = got.checked_add(n).ok_or_else(|| {
                    RpcError::Protocol(String::from("frame header length overflow"))
                })?;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(RpcError::Io(err)),
        }
    }

    let declared = u32::from_be_bytes(header);
    let len = usize::try_from(declared)
        .map_err(|_| RpcError::FrameTooLarge { len: usize::MAX, max: MAX_FRAME_LEN })?;
    if len > MAX_FRAME_LEN {
        return Err(RpcError::FrameTooLarge { len, max: MAX_FRAME_LEN });
    }

    let mut payload = vec![0u8; len];
    let mut got = 0usize;
    while got < len {
        let dst = &mut payload[got..];
        match reader.read(dst) {
            Ok(0) => return Err(RpcError::TruncatedFrame { expected: len, actual: got }),
            Ok(n) => {
                if n > dst.len() {
                    return Err(RpcError::Protocol(String::from(
                        "reader returned more bytes than requested",
                    )));
                }
                got = got.checked_add(n).ok_or_else(|| {
                    RpcError::Protocol(String::from("frame body length overflow"))
                })?;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(RpcError::Io(err)),
        }
    }
    Ok(payload)
}

pub(crate) struct Encoder {
    buf: Vec<u8>,
}

impl Encoder {
    pub(crate) fn new() -> Self {
        Encoder { buf: Vec::new() }
    }

    fn ensure(&self, extra: usize) -> Result<(), RpcError> {
        let total = self
            .buf
            .len()
            .checked_add(extra)
            .ok_or(RpcError::FrameTooLarge { len: usize::MAX, max: MAX_FRAME_LEN })?;
        if total > MAX_FRAME_LEN {
            return Err(RpcError::FrameTooLarge { len: total, max: MAX_FRAME_LEN });
        }
        Ok(())
    }

    pub(crate) fn u8(&mut self, value: u8) -> Result<(), RpcError> {
        self.ensure(1)?;
        self.buf.push(value);
        Ok(())
    }

    pub(crate) fn u16(&mut self, value: u16) -> Result<(), RpcError> {
        self.ensure(2)?;
        self.buf.extend_from_slice(&value.to_be_bytes());
        Ok(())
    }

    pub(crate) fn u32(&mut self, value: u32) -> Result<(), RpcError> {
        self.ensure(4)?;
        self.buf.extend_from_slice(&value.to_be_bytes());
        Ok(())
    }

    pub(crate) fn string(&mut self, value: &str) -> Result<(), RpcError> {
        let bytes = value.as_bytes();
        if bytes.len() > MAX_FRAME_LEN {
            return Err(RpcError::FrameTooLarge { len: bytes.len(), max: MAX_FRAME_LEN });
        }
        let len = u32::try_from(bytes.len())
            .map_err(|_| RpcError::FrameTooLarge { len: bytes.len(), max: MAX_FRAME_LEN })?;
        let needed = bytes
            .len()
            .checked_add(4)
            .ok_or(RpcError::FrameTooLarge { len: usize::MAX, max: MAX_FRAME_LEN })?;
        self.ensure(needed)?;
        self.buf.extend_from_slice(&len.to_be_bytes());
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

pub(crate) struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Decoder { buf, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], RpcError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| RpcError::Protocol(String::from("payload length overflow")))?;
        let bytes = self
            .buf
            .get(self.pos..end)
            .ok_or_else(|| RpcError::Protocol(String::from("truncated payload")))?;
        self.pos = end;
        Ok(bytes)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, RpcError> {
        let byte = self
            .buf
            .get(self.pos)
            .copied()
            .ok_or_else(|| RpcError::Protocol(String::from("truncated payload")))?;
        let next = self
            .pos
            .checked_add(1)
            .ok_or_else(|| RpcError::Protocol(String::from("payload position overflow")))?;
        self.pos = next;
        Ok(byte)
    }

    pub(crate) fn u16(&mut self) -> Result<u16, RpcError> {
        let bytes = self.take(2)?;
        let array: [u8; 2] = bytes
            .try_into()
            .map_err(|_| RpcError::Protocol(String::from("truncated u16 field")))?;
        Ok(u16::from_be_bytes(array))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, RpcError> {
        let bytes = self.take(4)?;
        let array: [u8; 4] = bytes
            .try_into()
            .map_err(|_| RpcError::Protocol(String::from("truncated u32 field")))?;
        Ok(u32::from_be_bytes(array))
    }

    pub(crate) fn string(&mut self) -> Result<String, RpcError> {
        let raw_len = self.u32()?;
        let len = usize::try_from(raw_len)
            .map_err(|_| RpcError::Protocol(String::from("string length out of range")))?;
        let bytes = self.take(len)?;
        let text = std::str::from_utf8(bytes)
            .map_err(|_| RpcError::Protocol(String::from("invalid utf-8 in string")))?;
        Ok(String::from(text))
    }

    pub(crate) fn finish(self) -> Result<(), RpcError> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(RpcError::Protocol(format!(
                "trailing bytes after message: {}",
                self.buf.len().saturating_sub(self.pos)
            )))
        }
    }
}
