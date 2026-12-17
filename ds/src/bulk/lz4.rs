//! Opt-in bulk coding for non-sensitive, single-principal data only. Even
//! independent pages reveal compressibility through their stored lengths.
//! Negotiate the layout and authorize this use before calling the codec.

use super::{Error, Layout, MAX_CHUNKS, MAX_LOGICAL, PAGE};
use crate::lz4::{LZ4_HASH_ENTRIES, compress_4k, decompress_4k};
use alloc::vec::Vec;

// A 64-byte saving per block pays for even the largest (32-byte) TLV.
const MIN_GAIN: usize = 64;
static ZERO_PAGE: [u8; PAGE] = [0; PAGE];

fn zeros<T: Default + Clone>(len: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    v.resize(len, T::default());
    Ok(v)
}

/// Reusable heap dictionary and candidate block. No page-sized stack buffers.
pub struct Scratch {
    dict: Vec<u16>,
    block: Vec<u8>,
}

impl Scratch {
    pub fn new() -> Result<Self, Error> {
        Ok(Self { dict: zeros(LZ4_HASH_ENTRIES)?, block: zeros(PAGE - MIN_GAIN)? })
    }

    /// `None` means send the original bytes without a layout. A partial final
    /// page is always raw, including its actual trailing zeros.
    pub fn pack(&mut self, data: &[u8]) -> Result<Option<(Layout, Vec<u8>)>, Error> {
        if !(1..=MAX_LOGICAL).contains(&data.len()) {
            return Err(Error::Invalid);
        }
        if data.len() < PAGE {
            return Ok(None);
        }
        let result = self.encode(data);
        self.dict.fill(0);
        self.block.fill(0);
        result
    }

    fn encode(&mut self, data: &[u8]) -> Result<Option<(Layout, Vec<u8>)>, Error> {
        let dict: &mut [u16; LZ4_HASH_ENTRIES] =
            self.dict.as_mut_slice().try_into().expect("fixed dictionary size");
        let mut lengths = [0u16; MAX_CHUNKS];
        let mut stored = Vec::new();
        let mut raw_start = 0;
        for (i, chunk) in data.chunks(PAGE).enumerate() {
            lengths[i] = chunk.len() as u16;
            let Ok(page) = <&[u8; PAGE]>::try_from(chunk) else { break };
            let n = if page == &ZERO_PAGE {
                0
            } else if let Some(n) = compress_4k(page, &mut self.block, dict) {
                n
            } else {
                continue;
            };
            // Defer both allocation and copying until a page actually saves bytes.
            if stored.is_empty() && (raw_start != i * PAGE || n != 0) {
                stored
                    .try_reserve_exact(data.len() - raw_start - PAGE + n)
                    .map_err(|_| Error::Allocation)?;
            }
            lengths[i] = n as u16;
            stored.extend_from_slice(&data[raw_start..i * PAGE]);
            stored.extend_from_slice(&self.block[..n]);
            raw_start = (i + 1) * PAGE;
        }
        if raw_start == 0 {
            return Ok(None);
        }
        stored.try_reserve_exact(data.len() - raw_start).map_err(|_| Error::Allocation)?;
        stored.extend_from_slice(&data[raw_start..]);
        let layout = Layout::new(data.len(), &lengths[..data.len().div_ceil(PAGE)])?;
        Ok(Some((layout, stored)))
    }
}

/// Expand only authenticated, decrypted bytes after checking the operation's
/// logical count and range. No partial output is returned on error.
pub fn expand(layout: &Layout, stored: &[u8]) -> Result<Vec<u8>, Error> {
    if stored.len() != layout.stored_len() {
        return Err(Error::Invalid);
    }
    let mut out = zeros(layout.logical_len())?;
    let mut rest = stored;
    for (&n, chunk) in layout.lengths().iter().zip(out.chunks_mut(PAGE)) {
        let (block, tail) = rest.split_at_checked(n as usize).ok_or(Error::Invalid)?;
        rest = tail;
        if block.is_empty() {
            continue;
        }
        if block.len() == chunk.len() {
            chunk.copy_from_slice(block);
        } else {
            let page = (&mut *chunk).try_into().map_err(|_| Error::Invalid)?;
            decompress_4k(block, page).map_err(|_| Error::Invalid)?;
        }
        if chunk == ZERO_PAGE {
            return Err(Error::Invalid);
        }
    }
    Ok(out)
}
