//! The wire record `wstat(2)` is given: the donor's `nulldir` (libc
//! 9sys/nulldir.c: every integer field ~0, every string empty) with only
//! the fields being changed filled in, as `dirwstat` sends it.  A file
//! server refuses a record that names its type, dev, qid or muid
//! (lib9p `swstat`), so a stat record sent back as it came is no rename.
//!
//! Plain memory, so it is also compiled on the host, by path, from the
//! ramfs example's protocol test and xtask's `fs_nulldir` test, with
//! `std`'s `crate::vec` answered by one module of each test.

#![forbid(unsafe_code)]

use crate::vec::Vec;

/// `size[2] type[2] dev[4] qid[13] mode[4] atime[4] mtime[4] length[8]`.
const FIXED: usize = 41;
/// Where the mode word and the two times sit in the fixed part.
const MODE: usize = 21;
const ATIME: usize = 25;
const MTIME: usize = 29;

/// A nulldir with the fields a `wstat` changes: an empty `name` and every
/// `None` stay ~0 or empty on the wire, "don't touch".  Built as a struct
/// literal over `Nulldir::default()`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Nulldir<'a> {
    pub(super) name: &'a [u8],
    pub(super) mode: Option<u32>,
    /// Seconds since the epoch; ~0 itself is "don't touch", so a caller
    /// never puts `Some(u32::MAX)` here.
    pub(super) atime: Option<u32>,
    pub(super) mtime: Option<u32>,
}

impl Nulldir<'_> {
    /// The stat(5) record; `None` when the name does not fit one.
    pub(super) fn record(&self) -> Option<Vec<u8>> {
        let whole = FIXED + 2 + self.name.len() + 3 * 2;
        let size = u16::try_from(whole - 2).ok()?;
        let mut out = Vec::with_capacity(whole);
        out.extend_from_slice(&size.to_le_bytes());
        out.resize(FIXED, 0xff);
        for (at, word) in [(MODE, self.mode), (ATIME, self.atime), (MTIME, self.mtime)] {
            if let Some(word) = word {
                out[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        out.extend_from_slice(&(self.name.len() as u16).to_le_bytes());
        out.extend_from_slice(self.name);
        // uid, gid and muid: empty, unchanged.
        out.extend_from_slice(&[0; 6]);
        Some(out)
    }
}
