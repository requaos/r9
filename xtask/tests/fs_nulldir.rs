//! The r9 `fs` backend's wstat record, read on the host (H24): `rename`
//! and `set_permissions` send the donor's `nulldir` with only the changed
//! field filled in, byte for byte as stat(5) lays it out.
//!
//! Run with `cargo test -p xtask --test fs_nulldir`.

mod vec {
    pub use std::vec::Vec;
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9/nulldir.rs"]
mod nulldir;

use nulldir::wstat_record;

/// stat(5)'s fixed part after `size[2]`, all don't-touch: `type[2] dev[4]
/// qid.type[1] qid.vers[4] qid.path[8]`, then `mode[4]`, `atime[4]
/// mtime[4] length[8]`.
fn untouched(mode: [u8; 4]) -> Vec<u8> {
    let mut b = vec![0xff; 2 + 4 + 1 + 4 + 8];
    b.extend_from_slice(&mode);
    b.extend_from_slice(&[0xff; 4 + 4 + 8]);
    b
}

#[test]
fn a_rename_record_is_nulldir_with_the_name() {
    let mut want = vec![54, 0];
    want.extend(untouched([0xff; 4]));
    want.extend_from_slice(&[7, 0]);
    want.extend_from_slice(b"renamed");
    want.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let got = wstat_record(b"renamed", None).unwrap();
    assert_eq!(got.len(), 41 + 2 + 7 + 6);
    assert_eq!(got, want);
}

#[test]
fn a_mode_record_is_nulldir_with_the_mode_word() {
    let mode: u32 = 0x8000_0000 | 0x2000_0000 | 0o750;
    let mut want = vec![47, 0];
    want.extend(untouched(mode.to_le_bytes()));
    want.extend_from_slice(&[0; 8]);
    assert_eq!(wstat_record(b"", Some(mode)).unwrap(), want);
}

#[test]
fn a_name_past_the_size_word_is_refused() {
    assert!(wstat_record(&vec![b'a'; 65535 - 47], None).is_some());
    assert!(wstat_record(&vec![b'a'; 65535 - 47 + 1], None).is_none());
}
