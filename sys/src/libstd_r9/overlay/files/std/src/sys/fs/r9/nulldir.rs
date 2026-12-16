//! The wire record `wstat(2)` is given: the donor's `nulldir` (libc
//! 9sys/nulldir.c: every integer field ~0, every string empty) with only
//! the fields being changed filled in, as `dirwstat` sends it.  A file
//! server refuses a record that names its type, dev, qid or muid
//! (lib9p `swstat`), so a stat record sent back as it came is no rename.
//!
//! Plain memory, so it is also compiled on the host, by path, from the
//! ramfs example's protocol test, with `std`'s `crate::vec` answered by
//! one module of that test.

#![forbid(unsafe_code)]

use crate::vec::Vec;

/// `size[2] type[2] dev[4] qid[13] mode[4] atime[4] mtime[4] length[8]`.
const FIXED: usize = 41;
/// Where the mode word sits in the fixed part.
const MODE: usize = 21;

/// A nulldir record with `name` (empty: unchanged) and `mode` (`None`:
/// unchanged); `None` when the name does not fit a record.
pub(super) fn wstat_record(name: &[u8], mode: Option<u32>) -> Option<Vec<u8>> {
    let whole = FIXED + 2 + name.len() + 3 * 2;
    let size = u16::try_from(whole - 2).ok()?;
    let mut out = Vec::with_capacity(whole);
    out.extend_from_slice(&size.to_le_bytes());
    out.resize(FIXED, 0xff);
    if let Some(mode) = mode {
        out[MODE..MODE + 4].copy_from_slice(&mode.to_le_bytes());
    }
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(name);
    // uid, gid and muid: empty, unchanged.
    out.extend_from_slice(&[0; 6]);
    Some(out)
}
