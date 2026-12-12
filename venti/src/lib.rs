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
//! `no_std + alloc`, no `unsafe`, and the only dependencies are `crypto` and
//! `ds` (D-08).

extern crate alloc;

pub mod blockdev;
pub mod index;
pub mod score;
pub mod tag;
