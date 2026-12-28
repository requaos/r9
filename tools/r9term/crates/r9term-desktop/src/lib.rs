//! A native winit + wgpu desktop frontend for the pure-Rust r9 drawterm.

#![forbid(unsafe_code)]

mod canonical;
pub mod cli;
pub mod demo;
pub mod enroll;
pub mod host;
pub mod keys;
pub mod profile;
pub mod session;
pub mod surface;
