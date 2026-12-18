//! The r9 `fs` backend's wstat record, read on the host (H24, H20.8):
//! `rename`, `set_permissions` and `set_times` send the donor's `nulldir`
//! with only the changed fields filled in, byte for byte as stat(5) lays
//! it out.
//!
//! Run with `cargo test -p xtask --test fs_nulldir`.

mod vec {
    pub use std::vec::Vec;
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9/nulldir.rs"]
mod nulldir;

use nulldir::Nulldir;

fn wstat_record(name: &[u8], mode: Option<u32>) -> Option<Vec<u8>> {
    Nulldir { name, mode, ..Nulldir::default() }.record()
}

/// stat(5)'s fixed part after `size[2]`, all don't-touch: `type[2] dev[4]
/// qid.type[1] qid.vers[4] qid.path[8]`, then `mode[4]`, `atime[4]
/// mtime[4] length[8]`.
fn untouched(mode: [u8; 4]) -> Vec<u8> {
    times(mode, [0xff; 4], [0xff; 4])
}

fn times(mode: [u8; 4], atime: [u8; 4], mtime: [u8; 4]) -> Vec<u8> {
    let mut b = vec![0xff; 2 + 4 + 1 + 4 + 8];
    b.extend_from_slice(&mode);
    b.extend_from_slice(&atime);
    b.extend_from_slice(&mtime);
    b.extend_from_slice(&[0xff; 8]);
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

#[test]
fn a_times_record_is_nulldir_with_only_the_times_given() {
    let mtime: u32 = 1_000_000;
    let mut want = vec![47, 0];
    want.extend(times([0xff; 4], [0xff; 4], mtime.to_le_bytes()));
    want.extend_from_slice(&[0; 8]);
    let touch = Nulldir { mtime: Some(mtime), ..Nulldir::default() };
    assert_eq!(touch.record().unwrap(), want);

    let atime: u32 = 0xfffe_fffe;
    let mut want = vec![47, 0];
    want.extend(times([0xff; 4], atime.to_le_bytes(), [0; 4]));
    want.extend_from_slice(&[0; 8]);
    let both = Nulldir { atime: Some(atime), mtime: Some(0), ..Nulldir::default() };
    assert_eq!(both.record().unwrap(), want);
}

#[test]
fn an_empty_nulldir_touches_nothing() {
    let mut want = vec![47, 0];
    want.extend(untouched([0xff; 4]));
    want.extend_from_slice(&[0; 8]);
    assert_eq!(Nulldir::default().record().unwrap(), want);
}
