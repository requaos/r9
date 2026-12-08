//! Owned and borrowed Plan 9 file descriptors.
//!
//! r9's copy of upstream's `os/fd/mod.rs` (plan 09-19): upstream's module
//! is target-independent, and this is it with its two halves as r9's own
//! files — upstream's `raw.rs` and `owned.rs` where they name no other
//! platform, and over r9's floors where upstream names `libc` (a close, a
//! dup) or `std::os::unix::io` (`OwnedFd`'s home there).  Upstream's `net`
//! (the sockets' descriptors, through a socket type r9 has not) and its
//! tests are not taken: the sockets' `AsFd` and `AsRawFd` stand in the two
//! halves, and the conversions from and to `OwnedFd` are not offered for
//! them, a conversation keeping more than its descriptor.
//!
//! The same policy as the rest of the overlay (Phase 9's D-08, D-22): no
//! body holds an unsafe operation.  The two halves declare upstream's
//! `unsafe fn` signatures, and what this module's file says reaches them,
//! so none of the three can say `#![forbid(unsafe_code)]`, which rejects a
//! declaration as well: `std/src/os/fd` is one of the overlay's signature
//! directories.  Each of the three says `#![deny(unsafe_op_in_unsafe_fn)]`,
//! by which rustc fails the build on an operation in a signature's body,
//! and no other `unsafe` construct stands under the directory, by
//! `xtask`'s `overlay_lints`.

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
