#![forbid(unsafe_code)]

//! Pure replicated consensus core (`domstate`, plan 06-18).
//!
//! This crate owns the frozen `06-16` record codecs, signed static three-voter
//! membership, durable Raft hard state/log/snapshots, and a deterministic
//! Raft-style state machine. It has no host clock, discovery, network syscall,
//! or production daemon; time, transport, and storage are explicit traits.

use core::fmt;

pub mod codec;
pub mod log;
pub mod machine;
pub mod membership;
pub mod raft;
pub mod snapshot;
pub mod storage;
pub mod transport;
pub mod state;
pub mod service;
pub mod wire;
pub mod live;

pub type Id = [u8; 16];
pub type Hash = [u8; 32];

pub const ZERO_ID: Id = [0u8; 16];
pub const ZERO_HASH: Hash = [0u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub message: &'static str,
}

impl Error {
    pub const fn new(message: &'static str) -> Self {
        Self { message }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;
