//! `ventisrv` — the Venti content-addressed block protocol daemon.
//!
//! [`proto`] is the framed wire (32-byte BLAKE3 scores), [`server`] is the
//! request loop over a `VentiStore`, and [`filedev`] is the `BlockDevice`
//! over a file or `#S/sdF0/data`.  `main` binds the listener or the
//! standard streams; nothing here is `unsafe`.

#![forbid(unsafe_code)]

pub mod filedev;
pub mod proto;
pub mod server;
