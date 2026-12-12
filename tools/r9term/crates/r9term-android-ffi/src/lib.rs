//! `r9term`'s Android native core.
//!
//! The JNI and `ANativeWindow` bindings live in the Android build (the only
//! place `unsafe` is permitted); this host crate carries the pure decoder.

#![forbid(unsafe_code)]

pub mod qr_decode;
