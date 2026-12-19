//! Shared integration-test modules.
//!
//! `mod.rs` is required: without it Cargo would build `aead_link.rs` as its
//! own test target instead of a module of every test that says `mod common;`.
//! The `#G` mock backends include `gpu_aperture.rs` by path alone, so the
//! tests that do not use `aead_link` do not compile it.

pub mod aead_link;
