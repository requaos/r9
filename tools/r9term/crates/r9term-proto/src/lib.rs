//! `r9term`'s pure protocol core: QR enrollment and the `r9cpu` bootstrap.

#![forbid(unsafe_code)]

pub mod compound;
pub mod enrollment_v2;
pub mod handshake;
pub mod mux;
pub mod qr_enroll;
