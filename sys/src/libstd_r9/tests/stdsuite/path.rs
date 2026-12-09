//! `std::path`: r9's `OsStr` is bytes without restriction, and the path is
//! std's own logic over them — the same on every platform, checked on
//! this one over Plan 9's names.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// A path is joined, named, parented and extended.
#[test]
fn a_path_is_joined_named_parented_and_extended() {
    let path = Path::new("/amd64/bin/stdsuite");
    assert!(path.is_absolute());
    assert_eq!(path.parent(), Some(Path::new("/amd64/bin")));
    assert_eq!(path.file_name(), Some(OsStr::new("stdsuite")));
    assert_eq!(path.file_stem(), Some(OsStr::new("stdsuite")));
    assert_eq!(path.extension(), None);
    assert_eq!(path.join("../etc"), Path::new("/amd64/bin/stdsuite/../etc"));
    assert_eq!(Path::new("/rc").join("lib").with_extension("rc"), PathBuf::from("/rc/lib.rc"));
    assert_eq!(Path::new("relative").is_absolute(), false);
    assert_eq!(Path::new("/").parent(), None);
}

/// A name's spaces and dots are kept: only the last dot makes an
/// extension.
#[test]
fn a_name_s_spaces_and_dots_are_kept() {
    let path = Path::new("/tmp/a name.with.dots");
    assert_eq!(path.file_name(), Some(OsStr::new("a name.with.dots")));
    assert_eq!(path.file_stem(), Some(OsStr::new("a name.with")));
    assert_eq!(path.extension(), Some(OsStr::new("dots")));
    assert_eq!(path.with_file_name("other name"), PathBuf::from("/tmp/other name"));
}

/// Components are lexical: `.` is dropped and `..` stays, and an empty
/// path has none.
#[test]
fn components_are_lexical_and_a_dot_dot_stays() {
    let parts: Vec<Component> = Path::new("/a/./b/../c").components().collect();
    assert_eq!(
        parts,
        [
            Component::RootDir,
            Component::Normal(OsStr::new("a")),
            Component::Normal(OsStr::new("b")),
            Component::ParentDir,
            Component::Normal(OsStr::new("c"))
        ]
    );
    assert_eq!(Path::new("").components().count(), 0);
    assert_eq!(Path::new("a/b/c").components().count(), 3);
}

/// Paths order, compare and answer what they start and end with.
#[test]
fn paths_order_compare_and_answer_their_prefix_and_suffix() {
    let mut sorted = vec![PathBuf::from("/b"), PathBuf::from("/a/c"), PathBuf::from("/a")];
    sorted.sort();
    assert_eq!(sorted, [PathBuf::from("/a"), PathBuf::from("/a/c"), PathBuf::from("/b")]);
    let path = Path::new("/amd64/bin/stdsuite");
    assert!(path.starts_with("/amd64/bin") && path.ends_with("bin/stdsuite"));
    assert!(!path.starts_with("/amd64/bi"));
    assert_eq!(path.strip_prefix("/amd64"), Ok(Path::new("bin/stdsuite")));
}

/// A path is built from an iterator, shown by `display`, and made an
/// `OsString` and back.
#[test]
fn a_path_is_built_from_an_iterator_shown_and_made_an_os_string() {
    let built: PathBuf = ["/tmp", "a", "b"].iter().collect();
    assert_eq!(built, Path::new("/tmp/a/b"));
    let shown = format!("{}", built.display());
    let debugged = format!("{built:?}");
    assert_eq!(shown, "/tmp/a/b");
    assert_eq!(debugged, "\"/tmp/a/b\"");
    let as_string: OsString = built.into_os_string();
    assert_eq!(PathBuf::from(as_string), Path::new("/tmp/a/b"));
    assert_eq!(Path::new("/tmp/a/b").to_string_lossy(), "/tmp/a/b");
    assert_eq!(PathBuf::from(String::from("/etc/init")).to_str(), Some("/etc/init"));
}
