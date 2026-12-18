//! Framed out-of-process proc-macro bridge for r9's static ELF64 toolchain.
//!
//! A macro server is an ordinary static ELF64 program speaking
//! length-prefixed frames over stdin/stdout (`#|` pipes). The client spawns
//! it with `std::process::Command` and drives derive, attribute and
//! function-like expansion without loading any shared object.
//!
//! The crate has no dependencies and forbids unsafe code throughout.
#![forbid(unsafe_code)]

pub mod client;
pub mod codec;
pub mod demo;
pub mod error;
pub mod protocol;
pub mod server;

pub use client::{Client, Connection};
pub use error::{ErrorCode, RpcError, ServerError};
pub use protocol::{MacroInfo, MacroKind, PROTOCOL_VERSION, Request, Response, VersionInfo};
pub use server::{MacroServer, ServeOutcome, serve};
