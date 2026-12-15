//! Owned and borrowed Plan 9 file descriptors.
//!
//! `raw` and `owned` adapt upstream's fd traits to r9's close and dup
//! wrappers. Sockets implement `AsFd` and `AsRawFd`, but a conversation
//! holds more state than a descriptor, so it cannot round-trip via `OwnedFd`.
//!
//! `forbid(unsafe_code)` would reject upstream's required `unsafe fn`
//! signatures. `deny(unsafe_op_in_unsafe_fn)` and xtask's `overlay_lints`
//! allow those declarations but no unsafe operations in this directory.

#![stable(feature = "os_fd", since = "1.66.0")]
#![deny(unsafe_op_in_unsafe_fn)]

// `RawFd`, `AsRawFd`, etc.
mod raw;

// `OwnedFd`, `AsFd`, etc.
mod owned;

// Export the types and traits for the public API.
#[stable(feature = "os_fd", since = "1.66.0")]
pub use owned::*;
#[stable(feature = "os_fd", since = "1.66.0")]
pub use raw::*;
