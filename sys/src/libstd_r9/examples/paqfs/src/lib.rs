//! `paqfs` — Plan 9's compressed read-only file system in safe Rust.
//!
//! [`image::Archive`] parses the big-endian format `mkpaqfs` writes
//! (`HEADER_MAGIC`, `BLOCK_MAGIC`, `TRAILER_MAGIC`, the three block kinds
//! and raw deflate), and [`fs::PaqFs`] serves it over 9P2000 with
//! `r9-9p::serve`.  Every mutation is refused `read only file system`.

#![forbid(unsafe_code)]

pub mod fs;
pub mod image;
pub mod sha1;

pub use fs::PaqFs;
pub use image::{Archive, BlockType, Entry};
