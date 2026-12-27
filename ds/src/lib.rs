#![cfg_attr(not(any(test)), no_std)]
#![forbid(unsafe_op_in_unsafe_fn)]

//! `ds/` — data-structure foundations for r9: succinct TPHT, Roaring bitmaps
//! and `ClientSet`.
//!
//! Funnel Hashing is not built here. Any future implementation is limited to
//! write-once ephemeral scratchpads, never the page cache, `FidTable` or a Venti index.
extern crate alloc;

// Unsafe code is confined to growing TPHT table pointers and SIMD kernels.
// `setops_simd` is a sibling because `forbid` propagates to submodules.
pub mod tpht;
mod setops_simd;
#[forbid(unsafe_code)]
pub mod roaring;
pub use roaring::idset64;
#[forbid(unsafe_code)]
pub mod setops;
#[forbid(unsafe_code)]
pub mod clientset;
#[forbid(unsafe_code)]
pub mod waitqueue;
#[forbid(unsafe_code)]
pub mod slab;
#[forbid(unsafe_code)]
pub mod lz4;
#[forbid(unsafe_code)]
pub mod bulk;
#[forbid(unsafe_code)]
pub mod aead_pager;
#[forbid(unsafe_code)]
pub mod rate_ring;
#[forbid(unsafe_code)]
pub mod gcra;
