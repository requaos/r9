//! compress — the compressor seam, the Zstd codec and the consolidation
//! policy (D-20, D-21, D-22).
//!
//! The seam is 13-02's: a tag names the algorithm and the original size, so
//! the codec is replaceable without a format change.  D-20 pins the codec to
//! `structured-zstd` 0.4.4 (pure Rust, `no_std`, `kernel-scalar`); it
//! allocates its own window and entropy state internally, so the one
//! allocation the seam cannot hide is the codec's, not the store's.  The
//! store's compression scratch stays one block, and decompression writes
//! into a buffer sized exactly from the validated `original_size` (T-13-13).
//!
//! D-22 is exact: if the codec's output is not smaller than the plaintext
//! (`compressed_size >= original_size`), the store writes the plaintext and
//! tags `COMPRESS_NONE`.  The score is BLAKE3 over the plaintext, computed
//! before compression, so it cannot move with the codec (D-09).

use alloc::vec::Vec;

use crate::tag::{BLOCK_SIZE, CompressionAlgo};

/// How hard to compress.  The exact mapping is the codec's; `Nine` is the
/// floor of the 9-15 consolidation band (D-21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressLevel {
    /// The cheapest level, reserved for callers that ask for it.
    One,
    /// The ingest level: every `put` asks for it (D-21).
    Three,
    /// The consolidation level: the 9-15 band's floor, never in flight.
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
    /// The codec's output is not smaller than the plaintext; D-22 stores raw.
    NotSmaller,
    /// The destination buffer cannot hold the codec's output.
    BufferTooSmall,
    /// The stored bytes are not a frame that decodes to `original_size`.
    Corrupt,
    /// The tag names an algorithm this build does not carry.
    Unsupported,
}

/// One codec: compress into a caller-provided buffer, decompress into an
/// exactly-sized one.  No scratch allocation beyond the codec's own internal
/// window: the store never hands the codec memory it then resizes.
pub trait Compressor {
    /// The algorithm this codec writes into a tag.
    fn algo(&self) -> CompressionAlgo;

    /// Compress `src` at `level` into `out`; return the stored length.
    ///
    /// [`CompressError::NotSmaller`] is the ordinary "do not store this"
    /// answer for incompressible input (D-22), not a failure.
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

/// The pinned Zstd codec: `structured-zstd` 0.4.4, pure Rust, `no_std`,
/// built with `default-features = false, features = ["kernel-scalar"]`
/// (D-20).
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
        // The dependency allocates the frame; the seam's contract is that
        // the store's own scratch never grows (recorded in 13-05's summary).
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

/// One arena's consolidation policy: re-encode only an arena whose
/// occupancy is below `below_occupancy_pct`, at `target` (D-21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsolidationPolicy {
    /// The occupancy strictly below which an arena is consolidated.
    pub below_occupancy_pct: u8,
    /// The level the re-encode asks for; the 9-15 band's floor by default.
    pub target: CompressLevel,
}

impl Default for ConsolidationPolicy {
    fn default() -> Self {
        ConsolidationPolicy { below_occupancy_pct: 40, target: CompressLevel::Nine }
    }
}

/// An arena: the index of one 64 KiB data super-block.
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
    /// Whether a rewrite under `algo` would re-encode bytes: `false` when
    /// the store carries no codec, so consolidation is a no-op (D-21).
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
