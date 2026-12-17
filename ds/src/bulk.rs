//! Exact-length bulk layout shared by the kernel and userspace stream codecs.

use alloc::vec::Vec;

pub mod lz4;

pub const PAGE: usize = crate::lz4::LZ4_PAGE_SIZE;
pub const MAX_CHUNKS: usize = 8;
pub const MAX_LOGICAL: usize = PAGE * MAX_CHUNKS;
pub const ZERO: u8 = 1;
pub const LZ4: u8 = 2;
const VERSION: u8 = 1;
const HEADER: usize = 8;
static ZERO_PAGE: [u8; PAGE] = [0; PAGE];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unsupported,
    NotSmaller,
    Allocation,
    OutputTooSmall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    logical: u16,
    stored: u16,
    flags: u8,
    count: u8,
    lengths: [u16; MAX_CHUNKS],
}

impl Layout {
    pub fn new(logical_len: usize, stored: &[u16]) -> Result<Self, Error> {
        if !(1..=MAX_LOGICAL).contains(&logical_len) || stored.len() != logical_len.div_ceil(PAGE) {
            return Err(Error::Invalid);
        }
        let mut flags = 0;
        let mut bytes = 0;
        for (i, &n) in stored.iter().enumerate() {
            let full = (logical_len - i * PAGE).min(PAGE);
            let len = usize::from(n);
            if len > full || (full != PAGE && len != full) {
                return Err(Error::Invalid);
            }
            if len == 0 {
                flags |= ZERO;
            } else if len < full {
                flags |= LZ4;
            }
            bytes += len;
        }
        let tlv = (4 + HEADER + stored.len() * 2).next_multiple_of(8);
        if bytes + tlv >= logical_len {
            return Err(Error::NotSmaller);
        }
        let mut lengths = [0; MAX_CHUNKS];
        lengths[..stored.len()].copy_from_slice(stored);
        Ok(Self {
            logical: logical_len as u16,
            stored: bytes as u16,
            flags,
            count: stored.len() as u8,
            lengths,
        })
    }

    pub fn sparse(data: &[u8]) -> Option<Self> {
        if !(PAGE..=MAX_LOGICAL).contains(&data.len()) {
            return None;
        }
        let mut lengths = [0; MAX_CHUNKS];
        for (len, chunk) in lengths.iter_mut().zip(data.chunks(PAGE)) {
            if chunk != ZERO_PAGE {
                *len = chunk.len() as u16;
            }
        }
        Self::new(data.len(), &lengths[..data.len().div_ceil(PAGE)]).ok()
    }

    pub fn logical_len(&self) -> usize {
        usize::from(self.logical)
    }
    pub fn stored_len(&self) -> usize {
        usize::from(self.stored)
    }
    pub fn flags(&self) -> u8 {
        self.flags
    }
    pub fn lengths(&self) -> &[u16] {
        &self.lengths[..usize::from(self.count)]
    }
    pub fn value_len(&self) -> usize {
        HEADER + 2 * usize::from(self.count)
    }

    /// The TLV value only; the enclosing codec handles the record header and padding.
    pub fn write(&self, out: &mut [u8]) -> Result<usize, Error> {
        let out = out.get_mut(..self.value_len()).ok_or(Error::OutputTooSmall)?;
        out[0] = VERSION;
        out[1] = self.flags;
        out[2..4].copy_from_slice(&u16::from(self.count).to_le_bytes());
        out[4..8].copy_from_slice(&u32::from(self.logical).to_le_bytes());
        for (dst, n) in out[HEADER..].chunks_exact_mut(2).zip(self.lengths()) {
            dst.copy_from_slice(&n.to_le_bytes());
        }
        Ok(out.len())
    }

    pub fn parse(value: &[u8]) -> Result<Self, Error> {
        let (header, body) = value.split_at_checked(HEADER).ok_or(Error::Invalid)?;
        if header[0] != VERSION {
            return Err(Error::Unsupported);
        }
        let count = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if count > MAX_CHUNKS || body.len() != count * 2 {
            return Err(Error::Invalid);
        }
        let logical = u32::from_le_bytes(header[4..].try_into().expect("fixed header"));
        let mut lengths = [0; MAX_CHUNKS];
        for (n, pair) in lengths.iter_mut().zip(body.chunks_exact(2)) {
            *n = u16::from_le_bytes([pair[0], pair[1]]);
        }
        let layout = Self::new(logical as usize, &lengths[..count])?;
        if layout.flags != header[1] {
            return Err(Error::Invalid);
        }
        Ok(layout)
    }

    pub fn pack_sparse(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        if self.flags != ZERO {
            return Err(Error::Unsupported);
        }
        if data.len() != self.logical_len() {
            return Err(Error::Invalid);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(self.stored_len()).map_err(|_| Error::Allocation)?;
        for (&len, chunk) in self.lengths().iter().zip(data.chunks(PAGE)) {
            if (len == 0) != (chunk == ZERO_PAGE) {
                return Err(Error::Invalid);
            }
            if len != 0 {
                out.extend_from_slice(chunk);
            }
        }
        Ok(out)
    }

    pub fn expand_sparse(&self, stored: &[u8]) -> Result<Vec<u8>, Error> {
        if self.flags != ZERO {
            return Err(Error::Unsupported);
        }
        if stored.len() != self.stored_len() {
            return Err(Error::Invalid);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(self.logical_len()).map_err(|_| Error::Allocation)?;
        let mut start = 0;
        for &len in self.lengths() {
            if len == 0 {
                out.resize(out.len() + PAGE, 0);
            } else {
                let end = start + usize::from(len);
                let chunk = &stored[start..end];
                if chunk == ZERO_PAGE {
                    return Err(Error::Invalid);
                }
                out.extend_from_slice(chunk);
                start = end;
            }
        }
        Ok(out)
    }
}
