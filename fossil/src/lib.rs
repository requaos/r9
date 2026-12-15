#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

//! Fossil, a writable filesystem over Venti.
//!
//! A file is a Merkle tree of 64 KiB Venti blocks: [`tree`] carries the
//! data leaves and the pointer nodes of `SCORES_PER_BLOCK` scores, with a
//! zero score as a hole.  A directory is a file of [`dir`] records — a
//! `R9DIR1` header and an append-only log with in-place tombstones — so a
//! 16,384-byte name and a directory of 10,000 entries are the same format.
//! [`fs`] is the path layer over the [`tree`], the [`dir`] records and the
//! store's `user_root`; [`cache`] is the byte-bounded block cache.
//!
//! [`snapshot`] records historical roots, [`gc`] marks reachable blocks,
//! and [`rbac`] checks permissions for principal-aware path operations.

extern crate alloc;

use core::fmt;

use venti::VentiError;

/// What a filesystem operation can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FossilError {
    /// The store refused the operation.
    Venti(VentiError),
    /// `offset + len` does not fit `u64`, or a block index is past the depth.
    BadOffset,
    /// The store carries no filesystem root.
    Unformatted,
    /// A path component is longer than [`dir::MAX_NAME`].
    NameTooLong,
    /// The path names no live entry (namec's Enotexist).
    NotFound,
    /// The path names an entry that already exists (namec's Eexist).
    Exists,
    /// A path component that must be a directory is not one (namec's Enotdir).
    NotDir,
    /// The entry is a directory where a file was needed (namec's Eisdir).
    IsDir,
    /// A directory still has live entries (namec's Enotempty).
    NotEmpty,
    /// A size or block count outside what this layer accepts.
    TooLarge,
    /// A tree block does not decode: a pointer block of the wrong size, or a
    /// depth that does not match the file's block count.
    Corrupt(&'static str),
    /// A directory record does not decode; `offset` is where the scan stopped.
    CorruptEntry {
        /// The byte offset of the malformed record.
        offset: usize,
    },
    /// A snapshot table row does not decode; the index is the row's.
    CorruptSnapshot(usize),
    /// The snapshot table is at its row bound: one block holds no more.
    TableFull,
    /// A snapshot view refuses every mutation.
    ReadOnly,
    /// The caller lacks the RBAC permission for the operation.
    PermissionDenied,
    /// A policy reload carried an older sequence than the active one.
    StaleRbacPolicy {
        /// The sequence of the refused image.
        incoming: u64,
        /// The sequence already active.
        active: u64,
    },
}

impl From<VentiError> for FossilError {
    fn from(error: VentiError) -> FossilError {
        FossilError::Venti(error)
    }
}

/// The result of a filesystem operation.
pub type Result<T> = core::result::Result<T, FossilError>;

impl fmt::Display for FossilError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FossilError::Venti(error) => write!(f, "venti: {error:?}"),
            FossilError::BadOffset => f.write_str("offset out of range"),
            FossilError::Unformatted => f.write_str("filesystem is not formatted"),
            FossilError::NameTooLong => f.write_str("file name too long"),
            FossilError::NotFound => f.write_str("file does not exist"),
            FossilError::Exists => f.write_str("file already exists"),
            FossilError::NotDir => f.write_str("not a directory"),
            FossilError::IsDir => f.write_str("is a directory"),
            FossilError::NotEmpty => f.write_str("directory not empty"),
            FossilError::TooLarge => f.write_str("file is too large"),
            FossilError::Corrupt(what) => write!(f, "corrupt filesystem: {what}"),
            FossilError::CorruptEntry { offset } => {
                write!(f, "corrupt directory entry at {offset}")
            }
            FossilError::CorruptSnapshot(index) => {
                write!(f, "corrupt snapshot table row {index}")
            }
            FossilError::TableFull => f.write_str("snapshot table is full"),
            FossilError::ReadOnly => f.write_str("snapshot view is read-only"),
            FossilError::PermissionDenied => f.write_str("permission denied"),
            FossilError::StaleRbacPolicy { incoming, active } => {
                write!(f, "stale RBAC policy {incoming} (active {active})")
            }
        }
    }
}

pub mod cache;
pub mod dir;
pub mod fs;
pub mod gc;
pub mod rbac;
pub mod snapshot;
pub mod tree;
