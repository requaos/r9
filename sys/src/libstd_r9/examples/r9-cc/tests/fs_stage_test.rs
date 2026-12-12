//! Host pins for the `sanitize_under_root` staging jail.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use r9_cc::fs_stage::{StageError, sanitize_under_root, stage_file, stage_request};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("r9-cc-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&root).expect("temp root");
    root
}

#[test]
fn sanitize_accepts_names_and_nested_relative_paths() {
    let root = temp_root("accept");
    assert_eq!(sanitize_under_root(&root, "test.rc"), Some(root.join("test.rc")));
    assert_eq!(sanitize_under_root(&root, "a/b/c.txt"), Some(root.join("a/b/c.txt")));
    assert_eq!(sanitize_under_root(&root, "./a/b"), Some(root.join("a/b")));
    assert_eq!(sanitize_under_root(&root, "a//b"), Some(root.join("a/b")));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn sanitize_refuses_parent_root_nul_and_empty_targets() {
    let root = temp_root("refuse");
    for bad in [
        "",
        ".",
        "..",
        "../etc/passwd",
        "a/../b",
        "a/../../b",
        "/bin/rc",
        "/etc/passwd",
        "a\0b",
        "..\\etc\\passwd",
        // `..` hidden after a normal component
        "a/b/../../../c",
    ] {
        assert_eq!(sanitize_under_root(&root, bad), None, "{bad:?}");
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn stage_file_writes_atomically_under_the_root() {
    let root = temp_root("stage");
    let dest = stage_file(&root, "scripts/test.rc", b"#!/bin/rc\nls /srv\n").expect("stage");
    assert_eq!(dest, root.join("scripts/test.rc"));
    assert_eq!(fs::read(&dest).unwrap(), b"#!/bin/rc\nls /srv\n");
    let replaced = stage_file(&root, "scripts/test.rc", b"second").expect("replace");
    assert_eq!(replaced, dest);
    assert_eq!(fs::read(&dest).unwrap(), b"second");
    assert!(matches!(stage_file(&root, "../escape", b"x"), Err(StageError::UnsafePath)));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn absolute_testbed_paths_require_the_flag_and_an_allowed_root() {
    let root = temp_root("abs");
    assert!(matches!(
        stage_request(&root, "/etc/passwd", b"x", false),
        Err(StageError::UnsafePath)
    ));
    assert!(matches!(stage_request(&root, "/etc/passwd", b"x", true), Err(StageError::UnsafePath)));
    assert!(matches!(
        stage_request(&root, "/usr/../etc/passwd", b"x", true),
        Err(StageError::UnsafePath)
    ));
    assert!(matches!(
        stage_request(&root, "/tmp/../etc/passwd", b"x", true),
        Err(StageError::UnsafePath)
    ));

    let name = format!("r9-cc-abs-{}-{}", std::process::id(), NEXT.load(Ordering::Relaxed));
    let target = format!("/tmp/{name}/payload.txt");
    let dest = stage_request(&root, &target, b"payload", true).expect("testbed put");
    assert_eq!(fs::read(&dest).unwrap(), b"payload");
    let _ = fs::remove_file(&dest);
    if let Some(parent) = dest.parent() {
        let _ = fs::remove_dir_all(parent);
    }
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn symlinked_prefixes_are_refused() {
    use std::os::unix::fs::symlink;

    let root = temp_root("symlink");
    let outside = temp_root("outside");
    symlink(&outside, root.join("link")).expect("symlink");
    assert_eq!(sanitize_under_root(&root, "link/escape.txt"), None);
    assert!(matches!(stage_file(&root, "link/escape.txt", b"x"), Err(StageError::UnsafePath)));
    assert!(!outside.join("escape.txt").exists());
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(outside);
}

#[test]
fn relative_puts_land_under_the_stage_files_root() {
    let root = temp_root("relative");
    let dest = stage_request(&root, "mig_check.rc", b"#!/bin/rc\n", false).expect("put");
    assert_eq!(dest, root.join("files/mig_check.rc"));
    assert_eq!(fs::read(&dest).unwrap(), b"#!/bin/rc\n");
    let _ = fs::remove_dir_all(root);
}
