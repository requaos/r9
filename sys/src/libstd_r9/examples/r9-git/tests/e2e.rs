mod common;

use std::fs;

#[test]
fn init_add_commit_branch_checkout_diff_log_clone_roundtrip_is_git_fsck_strict_readable() {
    let root = common::tmp_dir("e2e");
    let repo = root.join("repo");
    let clone = root.join("clone");
    fs::create_dir_all(&repo).unwrap();

    common::r9_ok(&repo, &["init", "."]);
    common::write(&repo.join("a.txt"), b"hello\n");
    common::write(&repo.join("dir/b.txt"), b"world\n");
    let st = common::r9_ok(&repo, &["status", "--short"]);
    let st_out = String::from_utf8_lossy(&st.stdout);
    assert!(st_out.contains("a.txt"), "status lists untracked a.txt: {st_out}");

    common::r9_ok(&repo, &["add", "a.txt", "dir/b.txt"]);
    common::r9_ok(&repo, &["commit", "-m", "initial commit"]);
    let log = common::r9_ok(&repo, &["log", "--oneline"]);
    assert!(String::from_utf8_lossy(&log.stdout).contains("initial commit"));

    common::r9_ok(&repo, &["branch", "feature"]);
    common::r9_ok(&repo, &["checkout", "feature"]);
    common::write(&repo.join("a.txt"), b"hello feature\n");
    common::write(&repo.join("feature.txt"), b"from feature\n");
    common::r9_ok(&repo, &["add", "a.txt", "feature.txt"]);
    common::r9_ok(&repo, &["commit", "-m", "feature change"]);

    let diff = common::r9_ok(&repo, &["diff", "HEAD~1", "HEAD"]);
    let diff_out = String::from_utf8_lossy(&diff.stdout);
    assert!(diff_out.contains("hello feature"), "diff output:\n{diff_out}");
    assert!(diff_out.contains("feature.txt"), "diff output:\n{diff_out}");

    let log = common::r9_ok(&repo, &["log", "--oneline"]);
    let log_out = String::from_utf8_lossy(&log.stdout);
    assert!(log_out.contains("feature change"), "log:\n{log_out}");
    assert!(log_out.contains("initial commit"), "log:\n{log_out}");

    common::r9_ok(&repo, &["switch", "main"]);
    assert_eq!(fs::read(repo.join("a.txt")).unwrap(), b"hello\n");
    assert!(!repo.join("feature.txt").exists());

    // Merging a fast-forward branch updates the tree and branch ref.
    common::r9_ok(&repo, &["merge", "feature"]);
    assert_eq!(fs::read(repo.join("a.txt")).unwrap(), b"hello feature\n");
    assert_eq!(fs::read(repo.join("feature.txt")).unwrap(), b"from feature\n");

    common::host_git_ok(&repo, &["fsck", "--strict"]);

    // Local clone roundtrip.
    common::r9_ok(&root, &["clone", repo.to_str().unwrap(), clone.to_str().unwrap()]);
    assert_eq!(fs::read(clone.join("a.txt")).unwrap(), b"hello feature\n");
    assert_eq!(fs::read(clone.join("dir/b.txt")).unwrap(), b"world\n");
    assert_eq!(fs::read(clone.join("feature.txt")).unwrap(), b"from feature\n");
    let clone_log = common::r9_ok(&clone, &["log", "--oneline"]);
    let clone_log_out = String::from_utf8_lossy(&clone_log.stdout);
    assert!(clone_log_out.contains("feature change"), "clone log:\n{clone_log_out}");
    assert!(clone_log_out.contains("initial commit"), "clone log:\n{clone_log_out}");

    common::host_git_ok(&clone, &["fsck", "--strict"]);
    common::host_git_ok(&clone, &["status", "--short"]);
}
