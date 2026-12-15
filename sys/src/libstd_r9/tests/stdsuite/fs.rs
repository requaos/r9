//! `std::fs`: Plan 9 files (plan 09-07) — a create, an open, `pread` and
//! `pwrite`, the stat(5) record decoded — over the gate's `ramfs` on
//! `/tmp`, a mount.  What every device of the kernel refuses (`wstat`) is
//! pinned here with the reason, and so is what a mount does to a file
//! server's error.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::r9::fs::PermissionsExt;
use std::time::Duration;

use crate::support;

/// The kind the kernel's words decode to, read once for each refusal.
fn refused<T: std::fmt::Debug>(answer: std::io::Result<T>) -> std::io::ErrorKind {
    let err = answer.expect_err("the kernel took what every device refuses");
    println!("{err} (kind {:?})", err.kind());
    err.kind()
}

/// A file is written, read, written shorter and removed.
#[test]
fn a_file_is_written_read_truncated_and_removed() {
    let scratch = support::scratch("file");
    let file = scratch.join("data");
    fs::write(&file, b"the suite's bytes").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"the suite's bytes");
    fs::write(&file, b"short").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"short", "a write does not truncate");
    fs::remove_file(&file).unwrap();
    assert!(!file.exists());
    assert_eq!(fs::read(&file).unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

/// A directory lists its entries — each a name, a path and a stat — and
/// is removed once it is empty, not before.
#[test]
fn a_directory_lists_its_entries_and_is_removed_once_empty() {
    let scratch = support::scratch("dir");
    let dir = scratch.join("inner");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("one"), b"1").unwrap();
    fs::write(dir.join("two"), b"22").unwrap();
    let mut entries: Vec<(String, u64)> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().to_string_lossy().into_owned(), entry.metadata().unwrap().len())
        })
        .collect();
    entries.sort();
    assert_eq!(entries, [("one".to_owned(), 1), ("two".to_owned(), 2)]);
    assert!(fs::remove_dir(&dir).is_err(), "a directory that is not empty was removed");
    assert!(dir.exists(), "a directory that is not empty is gone");
    fs::remove_file(dir.join("one")).unwrap();
    fs::remove_file(dir.join("two")).unwrap();
    fs::remove_dir(&dir).unwrap();
    assert!(!dir.exists());
}

/// A fact of the kernel, pinned as it has it (plan 09-13's record): a file
/// server's error comes back through a mount as the kernel's fixed words,
/// `devmnt: server error`, and the server's own go to the console — so
/// the kind is none the std can read (`directory not empty` would be
/// `DirectoryNotEmpty`).  The donor's mount gives the program the server's
/// words (`devmnt.c`: `error(r->reply.ename)`).  `/tmp` is a mount here;
/// one directory made and refused is one line on the console too.
#[test]
fn limit_through_a_mount_a_file_server_s_error_is_not_its_own_words() {
    let scratch = support::scratch("mounted");
    let dir = scratch.join("inner");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("kept"), b"1").unwrap();
    let err = fs::remove_dir(&dir).unwrap_err();
    assert!(dir.exists(), "a directory that is not empty was removed");
    assert_eq!(err.to_string(), "devmnt: server error (os error 2)", "{err}");
    // `Uncategorized` is unstable to name: its Debug is the word.
    assert_eq!(format!("{:?}", err.kind()), "Uncategorized", "{err}");
}

/// A name that is not there is `NotFound`, by read, by metadata and by a
/// directory's listing.
#[test]
fn a_missing_file_is_not_found() {
    let scratch = support::scratch("missing");
    assert_eq!(
        fs::read(scratch.join("never-written")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(
        fs::metadata(scratch.join("never-written")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(
        fs::read_dir(scratch.join("never-made")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

/// Metadata tells a file from a directory, its length, the mode word as
/// the file server kept it, and a time past the epoch.
#[test]
fn metadata_tells_a_file_from_a_directory_its_length_and_its_mode() {
    let scratch = support::scratch("meta");
    let file = scratch.join("leaf");
    fs::write(&file, [7u8; 300]).unwrap();
    let meta = fs::metadata(&file).unwrap();
    assert!(meta.is_file() && !meta.is_dir() && !meta.is_symlink());
    assert_eq!(meta.len(), 300);
    let mode = meta.permissions().mode();
    assert!(mode & 0o400 != 0, "a file just written has mode {mode:o}");
    assert!(fs::metadata(scratch.path()).unwrap().is_dir());
    assert_eq!(
        fs::symlink_metadata(&file).unwrap().len(),
        300,
        "Plan 9 has no link: the stat is the file's"
    );
    let modified = meta.modified().unwrap();
    assert!(
        modified.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() > 1_600_000_000,
        "{modified:?}"
    );
}

/// A file seeks from its start, from where it is and from its end, and a
/// write lands where it sought.
#[test]
fn a_file_seeks_from_its_start_its_place_and_its_end() {
    let scratch = support::scratch("seek");
    let mut file = fs::File::create(scratch.join("s")).unwrap();
    file.write_all(b"0123456789").unwrap();
    assert_eq!(file.stream_position().unwrap(), 10);
    assert_eq!(file.seek(SeekFrom::Start(2)).unwrap(), 2);
    assert_eq!(file.seek(SeekFrom::Current(3)).unwrap(), 5);
    let mut three = [0u8; 3];
    file.read_exact(&mut three).unwrap();
    assert_eq!(&three, b"567");
    assert_eq!(file.seek(SeekFrom::End(-1)).unwrap(), 9);
    file.write_all(b"!").unwrap();
    drop(file);
    assert_eq!(fs::read(scratch.join("s")).unwrap(), b"012345678!");
}

/// An append open writes at the end, every time (r9 has no append mode:
/// the handle seeks before each of its writes).
#[test]
fn an_append_open_writes_at_the_end_every_time() {
    let scratch = support::scratch("append");
    let file = scratch.join("log");
    fs::write(&file, b"one ").unwrap();
    let mut log = OpenOptions::new().append(true).open(&file).unwrap();
    log.write_all(b"two ").unwrap();
    log.write_all(b"three").unwrap();
    drop(log);
    assert_eq!(fs::read(&file).unwrap(), b"one two three");
}

/// `OpenOptions` refuse what the kernel refuses, each in its kind: a
/// `create_new` over a file that is there, a directory opened for
/// writing, a file under a father that is not there, and an open with no
/// access at all.
#[test]
fn open_options_refuse_what_the_kernel_refuses() {
    let scratch = support::scratch("open");
    let file = scratch.join("f");
    fs::write(&file, b"was").unwrap();
    let kind = refused(OpenOptions::new().write(true).create_new(true).open(&file));
    assert_eq!(kind, std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&file).unwrap(), b"was", "create_new emptied the file it refused");
    let kind = refused(OpenOptions::new().write(true).open(scratch.path()));
    assert_eq!(kind, std::io::ErrorKind::IsADirectory);
    let kind =
        refused(OpenOptions::new().write(true).create(true).open(scratch.join("no-father/f")));
    assert_eq!(kind, std::io::ErrorKind::NotFound);
    let kind = refused(OpenOptions::new().open(scratch.join("f")));
    assert_eq!(kind, std::io::ErrorKind::InvalidInput);
    let absent = scratch.join("truncate-without-create");
    let kind = refused(OpenOptions::new().write(true).truncate(true).open(&absent));
    assert_eq!(kind, std::io::ErrorKind::NotFound);
    assert!(!absent.exists(), "truncate without create created the file");
}

/// `copy` carries a file's bytes and says how many.
#[test]
fn copy_carries_a_file_s_bytes_and_says_how_many() {
    let scratch = support::scratch("copy");
    let (from, to) = (scratch.join("from"), scratch.join("to"));
    let bytes: Vec<u8> = (0..64 * 1024u32).map(|n| n as u8).collect();
    fs::write(&from, &bytes).unwrap();
    assert_eq!(fs::copy(&from, &to).unwrap(), bytes.len() as u64);
    assert_eq!(fs::read(&to).unwrap(), bytes);
}

/// A chain of directories to a path longer than 2048 characters is made,
/// walked and opened — the owner's scale target (the kernel's longest
/// name is 16 KiB) — and every descriptor a `create_dir` opened is
/// closed: until plan 09-13's suite, one leaked a directory, and this
/// chain filled the table (`create: no free fd`).
#[test]
fn a_path_past_2048_characters_is_made_walked_and_opened() {
    let scratch = support::scratch("long");
    let mut path = scratch.path().to_path_buf();
    let mut made = 0;
    while path.as_os_str().len() < 2300 {
        path.push("d-0123456789");
        fs::create_dir(&path).unwrap();
        made += 1;
    }
    let deep = path.as_os_str().len();
    path.push("leaf");
    fs::write(&path, b"deep").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"deep");
    assert_eq!(fs::metadata(&path).unwrap().len(), 4);
    println!(
        "{made} directories, a path of {deep} characters, {} with its leaf",
        path.as_os_str().len()
    );
}

/// A file that is not UTF-8 is read as bytes and refused as a string.
#[test]
fn read_to_string_refuses_what_is_not_utf8() {
    let scratch = support::scratch("utf8");
    let file = scratch.join("bytes");
    fs::write(&file, [0x66, 0xff, 0xfe]).unwrap();
    assert_eq!(fs::read(&file).unwrap(), [0x66, 0xff, 0xfe]);
    let err = fs::read_to_string(&file).unwrap_err();
    assert!(err.kind() == std::io::ErrorKind::InvalidData, "{err}");
}

/// Not taken by the kernel, pinned (plan 09-07's finding, plan 09-13's
/// record): a rename is `wstat(2)`, and every device of the kernel refuses
/// it today — the file stays where it was, and the kind is `Unsupported`.
#[test]
fn not_taken_by_the_kernel_rename_is_refused_as_wstat() {
    let scratch = support::scratch("rename");
    let (from, to) = (scratch.join("from"), scratch.join("to"));
    fs::write(&from, b"1").unwrap();
    let kind = refused(fs::rename(&from, &to));
    assert_eq!(kind, std::io::ErrorKind::Unsupported);
    assert!(from.exists() && !to.exists(), "the rename moved the file");
}

/// The same refusal for the permissions and the times: `set_permissions`
/// and `set_times` are `wstat` too, and the file is as it was.
#[test]
fn not_taken_by_the_kernel_set_permissions_and_set_times_are_refused_as_wstat() {
    let scratch = support::scratch("wstat");
    let file = scratch.join("f");
    fs::write(&file, b"1").unwrap();
    let was = fs::metadata(&file).unwrap().permissions().mode();
    let mut asked = was;
    asked ^= 0o200;
    let kind = refused(fs::set_permissions(&file, fs::Permissions::from_mode(asked)));
    assert_eq!(kind, std::io::ErrorKind::Unsupported);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode(), was, "the mode was changed");
    let open = OpenOptions::new().write(true).open(&file).unwrap();
    let kind = refused(open.set_times(
        fs::FileTimes::new().set_modified(std::time::SystemTime::now() + Duration::from_secs(1)),
    ));
    assert_eq!(kind, std::io::ErrorKind::Unsupported);
}

/// Plan 9 has no links of either kind: `std::fs::symlink` is unix's and
/// is not compiled here at all, `hard_link` and `read_link` are refused.
#[test]
fn plan_9_has_no_links_hard_link_and_read_link_are_refused() {
    let scratch = support::scratch("links");
    let file = scratch.join("f");
    fs::write(&file, b"1").unwrap();
    let kind = refused(fs::hard_link(&file, scratch.join("hard")));
    assert_eq!(kind, std::io::ErrorKind::Unsupported);
    assert!(!scratch.join("hard").exists(), "a hard link was made");
    let kind = refused(fs::read_link(&file));
    assert_eq!(kind, std::io::ErrorKind::Unsupported);
}

/// `canonicalize` is the name the kernel opened — the resolved name, its
/// `..` resolved where that is the same file.
#[test]
fn canonicalize_is_the_name_the_kernel_opened() {
    let scratch = support::scratch("canon");
    fs::create_dir(scratch.join("inner")).unwrap();
    let file = scratch.join("leaf");
    fs::write(&file, b"1").unwrap();
    let plain = fs::canonicalize(&file).unwrap();
    let through = fs::canonicalize(scratch.join("inner/../leaf")).unwrap();
    println!("canonicalize: {} and through a ..: {}", plain.display(), through.display());
    assert!(plain.is_absolute() && through.is_absolute());
    assert_eq!(through, plain, "a .. that opens the same file is resolved");
    assert_eq!(
        fs::canonicalize(scratch.join("never-written")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

/// A name with a space in it is one name.
#[test]
fn a_name_with_a_space_in_it_is_one_name() {
    let scratch = support::scratch("space");
    let file = scratch.join("a name with spaces");
    fs::write(&file, b"1").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"1");
    let listed: Vec<String> = fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(listed, ["a name with spaces"]);
}
