//! `ramfs` — Plan 9's memory file system in safe Rust.
//!
//! The tree is an arena of nodes, as Harvey's `ramfs.c` is an array of
//! `Ram`: every node knows its parent, its name, its mode and its bytes.
//! Fids carry a node number; the 9P conversation is [`r9_9p::serve`].
//!
//! The donor's words are the refusals: `file does not exist`,
//! `permission denied`, `file is a directory`, `directory not empty` and
//! the rest.  Names are bytes, `PATHMAX` is 16 KiB, and a walk is one
//! element at a time, so a path of any depth is just more walks.

#![forbid(unsafe_code)]

pub mod fs;

pub use fs::{PATHMAX, RamFs};
