#![cfg_attr(not(any(test)), no_std)]
#![forbid(unsafe_op_in_unsafe_fn)]

//! `ds/` — data-structure foundations for r9: succinct TPHT, Roaring bitmaps
//! and `ClientSet`.
extern crate alloc;

// Unsafe code is confined to growing TPHT table pointers and SIMD kernels.
// `setops_simd` is a sibling because `forbid` propagates to submodules.
pub mod tpht;
mod setops_simd;
#[forbid(unsafe_code)]
pub mod roaring;
#[forbid(unsafe_code)]
pub mod setops;
#[forbid(unsafe_code)]
pub mod clientset;
#[forbid(unsafe_code)]
pub mod slab;
#[forbid(unsafe_code)]
pub mod lz4;
#[forbid(unsafe_code)]
pub mod aead_pager;
