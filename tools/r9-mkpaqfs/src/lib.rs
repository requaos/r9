//! `r9-mkpaqfs` — a pure-Rust, deterministic writer for Harvey's paqfs v1
//! on-disk format.
//!
//! The format is the one `sys/src/cmd/paqfs/{paqfs.h,mkpaqfs.c}` defines and
//! the readers `port/src/paqfs.rs` and `sys/src/libstd_r9/examples/paqfs`
//! accept: big-endian header, 12-byte block headers, DirBlock/DataBlock/
//! PointerBlock payloads, and a trailer whose SHA-1 covers every preceding
//! byte.  Images are written in the small form only (blocksize <= 65535), so
//! both readers can open them.
//!
//! Every failure is a typed [`Error`] naming the offending path.  In
//! particular, a file larger than the single-pointer ceiling
//! (`blocksize^2 / 4`) is refused before any of its data is written —
//! Harvey's `mkpaqfs` instead warns and silently drops the file with exit 0
//! (`WINDOWS #64`).

#![forbid(unsafe_code)]

pub mod writer;

pub use writer::{Config, Error, Summary, write_archive};
