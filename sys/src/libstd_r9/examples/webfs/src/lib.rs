//! `webfs` — Plan 9 `webfs(4)`'s synthetic HTTP 9P2000 filesystem, in
//! safe Rust.

#![forbid(unsafe_code)]

pub mod http;
pub mod url;
pub mod vfs;

pub use vfs::WebFs;
