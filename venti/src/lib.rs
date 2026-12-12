#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

//! venti — the content-addressed block store (STOR-01 to STOR-08).
//!
//! The score is BLAKE3 over the uncompressed plaintext ([`score::score_of`]);
//! the tag record is 64 bytes with 64-bit fields ([`tag::TagEntry`]); the
//! on-disk geometry is a 4 KiB header, one 1 KiB tag slab per 64 KiB data
//! super-block and an arena of super-blocks ([`format::Geometry`]); and the
//! index's 64-bit fold is only a hint ([`index::VentiTphtIndex`]).
//!
//! `no_std + alloc`, forbid-held, and the dependencies are `crypto`, `ds`
//! and the owner's pinned Zstd codec (`structured-zstd`, D-20), which stays
//! behind the `compress::Compressor` trait.

extern crate alloc;

use crate::blockdev::DevError;
use crate::index::IndexError;
use crate::plan::PlanError;
use crate::tag::TagError;

/// What a store operation can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VentiError {
    /// The device refused a read, write or flush.
    Device(DevError),
    /// The image's header does not decode or does not fit its device.
    BadHeader(&'static str),
    /// A geometry the caller asked for is outside the format's bounds.
    BadGeometry(&'static str),
    /// The device is smaller than the format's floor.
    TooSmall {
        /// The smallest device the format accepts.
        needed: u64,
        /// The device offered.
        device: u64,
    },
    /// Bytes from the device do not match the tag that names them.
    Corrupt(&'static str),
    /// No block is indexed at this score.
    NotFound,
    /// A block larger than one 64 KiB super-block.
    BlockTooLarge,
    /// Every data super-block is open: the store is full.
    StoreFull,
    /// The index refused the entry.
    Index(IndexError),
    /// A tag slab or record refused the read.
    Tag(TagError),
    /// The sizing plan refused the store size or the budget.
    Plan(PlanError),
}

impl From<DevError> for VentiError {
    fn from(error: DevError) -> VentiError {
        VentiError::Device(error)
    }
}

impl From<IndexError> for VentiError {
    fn from(error: IndexError) -> VentiError {
        VentiError::Index(error)
    }
}

impl From<TagError> for VentiError {
    fn from(error: TagError) -> VentiError {
        VentiError::Tag(error)
    }
}

impl From<PlanError> for VentiError {
    fn from(error: PlanError) -> VentiError {
        VentiError::Plan(error)
    }
}

pub mod blockdev;
pub mod compress;
pub mod format;
pub mod gc;
pub mod index;
pub mod plan;
pub mod score;
pub mod store;
pub mod tag;
