//! Block compression and arena consolidation policy.
//!
//! Each tag identifies the codec and the original size. The store provides
//! one block of compression scratch and sizes the decompression buffer from
//! the validated `original_size`. Codec-internal allocations are separate.
//!
//! The store uses `COMPRESS_NONE` unless compression saves space. Scores
//! cover plaintext, so changing the encoding preserves all references.

use alloc::vec::Vec;

use crate::tag::{BLOCK_SIZE, CompressionAlgo};

/// Compression effort requested from the codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressLevel {
    /// The cheapest level, reserved for callers that ask for it.
    One,
    /// Default ingest level for `put`.
    Three,
    /// Default consolidation level.
    Nine,
}

impl CompressLevel {
    /// The numeric Zstd level this request means.
    pub const fn zstd_level(self) -> i32 {
        match self {
            CompressLevel::One => 1,
            CompressLevel::Three => 3,
            CompressLevel::Nine => 9,
        }
    }
}

/// Why a compressor refused a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressError {
    /// The codec's output is not smaller than the plaintext.
    NotSmaller,
    /// The destination buffer cannot hold the codec's output.
    BufferTooSmall,
    /// The stored bytes are not a frame that decodes to `original_size`.
    Corrupt,
    /// The tag names an algorithm this build does not carry.
    Unsupported,
}

/// A codec that writes into caller-provided buffers.
pub trait Compressor {
    /// The algorithm this codec writes into a tag.
    fn algo(&self) -> CompressionAlgo;

    /// Compress `src` at `level` into `out`; return the stored length.
    ///
    /// [`CompressError::NotSmaller`] requests a plaintext fallback.
    fn compress(
        &self,
        src: &[u8],
        level: CompressLevel,
        out: &mut [u8],
    ) -> Result<usize, CompressError>;

    /// Decompress `src` into `out`, which the caller sized from the tag's
    /// validated `original_size`; return the number of bytes written.
    fn decompress(
        &self,
        src: &[u8],
        original_size: usize,
        out: &mut [u8],
    ) -> Result<usize, CompressError>;
}

/// The pass-through compressor: `COMPRESS_NONE`, the default until a codec
/// is installed.  `put` skips it by algorithm, so the store never copies a
/// block through here on the normal path.
pub struct NoCompressor;

impl Compressor for NoCompressor {
    fn algo(&self) -> CompressionAlgo {
        CompressionAlgo::None
    }

    fn compress(
        &self,
        src: &[u8],
        _level: CompressLevel,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        if out.len() < src.len() {
            return Err(CompressError::BufferTooSmall);
        }
        out[..src.len()].copy_from_slice(src);
        Ok(src.len())
    }

    fn decompress(
        &self,
        src: &[u8],
        original_size: usize,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        if src.len() != original_size {
            return Err(CompressError::Corrupt);
        }
        if out.len() < original_size {
            return Err(CompressError::BufferTooSmall);
        }
        out[..original_size].copy_from_slice(src);
        Ok(original_size)
    }
}

/// Pure Rust Zstandard codec backed by `structured-zstd`.
pub struct ZstdCodec;

impl ZstdCodec {
    fn level_of(level: CompressLevel) -> structured_zstd::encoding::CompressionLevel {
        structured_zstd::encoding::CompressionLevel::Level(level.zstd_level())
    }
}

impl Compressor for ZstdCodec {
    fn algo(&self) -> CompressionAlgo {
        CompressionAlgo::Zstd
    }

    fn compress(
        &self,
        src: &[u8],
        level: CompressLevel,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        // The codec allocates the frame independently of the store's scratch.
        let frame = structured_zstd::encoding::compress_slice_to_vec(src, Self::level_of(level));
        if frame.len() >= src.len() {
            return Err(CompressError::NotSmaller);
        }
        if frame.len() > out.len() {
            return Err(CompressError::BufferTooSmall);
        }
        out[..frame.len()].copy_from_slice(&frame);
        Ok(frame.len())
    }

    fn decompress(
        &self,
        src: &[u8],
        original_size: usize,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        if original_size > BLOCK_SIZE {
            return Err(CompressError::Corrupt);
        }
        if out.len() < original_size {
            return Err(CompressError::BufferTooSmall);
        }
        let mut decoder = structured_zstd::decoding::FrameDecoder::new();
        match decoder.decode_all(src, &mut out[..original_size]) {
            Ok(written) if written == original_size => Ok(written),
            _ => Err(CompressError::Corrupt),
        }
    }
}

/// Re-encode sparsely occupied arenas at the target level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsolidationPolicy {
    /// The occupancy strictly below which an arena is consolidated.
    pub below_occupancy_pct: u8,
    /// Compression level for the rewrite.
    pub target: CompressLevel,
}

impl Default for ConsolidationPolicy {
    fn default() -> Self {
        ConsolidationPolicy { below_occupancy_pct: 40, target: CompressLevel::Nine }
    }
}

/// Arena index: the global super-block number shifted right by `arena_shift`.
/// A full arena spans `2^arena_shift` consecutive 64 KiB super-blocks.
pub type ArenaId = u64;

/// The live blocks of one arena and the level they would be re-encoded at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsolidationPlan {
    /// The arena this plan rewrites.
    pub arena: ArenaId,
    /// The level the rewrite asks for.
    pub target: CompressLevel,
    /// The arena-local indices of the live blocks, in the caller's order.
    pub blocks: Vec<u32>,
}

impl ConsolidationPlan {
    /// Without a codec, consolidation only reports the plan.
    pub fn reencodes_under(&self, algo: CompressionAlgo) -> bool {
        algo != CompressionAlgo::None
    }
}

impl ConsolidationPolicy {
    /// The plan for `arena`, or `None` when it is at or above the threshold
    /// or holds no live block.  Pure: no clock, no device, no allocation
    /// beyond the plan's block list.
    pub fn plan(
        &self,
        arena: ArenaId,
        occupancy_pct: u8,
        live_blocks: &[u32],
    ) -> Option<ConsolidationPlan> {
        if occupancy_pct >= self.below_occupancy_pct || live_blocks.is_empty() {
            return None;
        }
        Some(ConsolidationPlan { arena, target: self.target, blocks: live_blocks.to_vec() })
    }
}
