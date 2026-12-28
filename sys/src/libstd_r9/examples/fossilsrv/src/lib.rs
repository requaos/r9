//! `fossilsrv` — the Fossil 9P2000 file server.
//!
//! [`handler`] bridges `r9-9p` onto `fossil::Fs` and its RBAC `*_as`
//! methods, [`policy`] is the signed-policy trust edge, and [`filedev`] is
//! the `BlockDevice` over a file or `#S/sdF0/data`.  Nothing here is
//! `unsafe`.

#![forbid(unsafe_code)]

use ds::tpht::store::BoxedStore;
use fossil::fs::Fs;
use venti::index::WORDS;

pub mod aead;
pub mod filedev;
pub mod handler;
pub mod policy;

/// The filesystem a file-backed daemon serves.
pub type FileFs = Fs<filedev::FileBlockDev, BoxedStore<WORDS>>;
