//! The synthetic `/mnt/term` 9P server core.
//!
//! The handler is synchronous and transport-free; the Android session feeds
//! it the sealed 9P messages through the lane mux.

#![forbid(unsafe_code)]

pub mod devs;
pub mod server;
pub mod session;
