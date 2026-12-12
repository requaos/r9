//! compress — the compressor seam.  13-02 ships `COMPRESS_NONE` only; the
//! tag's `compression_algo` byte already carries the choice, so 13-05's codec
//! adds no format change.

use alloc::vec::Vec;

use crate::VentiError;
use crate::tag::COMPRESS_NONE;

/// How hard to compress.  The exact mapping is the codec's; 13-02's
/// `NoCompressor` ignores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressLevel {
    /// The cheapest level.
    One,
    /// The default level.
    Three,
}

/// One codec: compress into a caller-provided buffer, decompress into an
/// exactly-sized `Vec`.  No scratch allocation beyond the output buffer.
pub trait Compressor {
    /// Compress `input` at `level` into `out`; return the algorithm byte and
    /// the stored length.  `COMPRESS_NONE` means `out[..input.len()]` holds
    /// the input verbatim.
    fn compress(&self, input: &[u8], level: CompressLevel, out: &mut [u8]) -> (u8, usize);

    /// Decompress `input`, tagged `algo`, into exactly `original_size`
    /// bytes.  An algorithm this build does not carry, or a size that
    /// disagrees with the tag, is [`VentiError::Corrupt`].
    fn decompress(
        &self,
        algo: u8,
        input: &[u8],
        original_size: usize,
    ) -> Result<Vec<u8>, VentiError>;
}

/// The pass-through compressor: `COMPRESS_NONE`, the only codec 13-02 ships.
pub struct NoCompressor;

impl Compressor for NoCompressor {
    fn compress(&self, input: &[u8], _level: CompressLevel, out: &mut [u8]) -> (u8, usize) {
        debug_assert!(out.len() >= input.len(), "the store's scratch buffer is one block");
        if out.len() >= input.len() {
            out[..input.len()].copy_from_slice(input);
        }
        (COMPRESS_NONE, input.len())
    }

    fn decompress(
        &self,
        algo: u8,
        input: &[u8],
        original_size: usize,
    ) -> Result<Vec<u8>, VentiError> {
        if algo != COMPRESS_NONE {
            return Err(VentiError::Corrupt("compression algorithm not built"));
        }
        if input.len() != original_size {
            return Err(VentiError::Corrupt("stored size disagrees with the tag"));
        }
        Ok(input.to_vec())
    }
}
