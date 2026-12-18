#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

//! Venti, a content-addressed block store for `no_std` with `alloc`.
//!
//! [`score::score_of`] hashes the plaintext so compression cannot change
//! a block's address. [`index::VentiTphtIndex`] uses 64-bit hints to find
//! candidates and compares full scores before accepting a match.
//!
//! [`format::Geometry`] assigns one 1 KiB slab of [`tag::TagEntry`] records
//! to each 64 KiB data super-block.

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
pub mod disk_index;
pub mod format;
pub mod gc;
pub mod index;
pub mod plan;
pub mod score;
pub mod store;
pub mod tag;
