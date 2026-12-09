//! `std::env`: the environment is `/env` (plan 09-11) — a variable is a
//! file — and the working directory is the process's own.  What r9 does
//! not build of the module is pinned here, each with its reason.

use std::env::{self, VarError};
use std::path::{Path, PathBuf};

/// A variable set is read — as `var`, as `var_os` and through `vars` —
/// and gone once removed.
#[test]
fn a_variable_set_is_read_and_gone_once_removed() {
    // SAFETY: this process has the one thread (libtest runs a test on its
    // child's main thread, and nothing is spawned yet), so no other thread
    // reads the environment while it changes.
    unsafe { env::set_var("STD_SUITE_SET", "from the test") };
    assert_eq!(env::var("STD_SUITE_SET").as_deref(), Ok("from the test"));
    assert_eq!(
        env::var_os("STD_SUITE_SET").as_deref(),
        Some(std::ffi::OsStr::new("from the test"))
    );
    let listed = env::vars().find(|(key, _)| key == "STD_SUITE_SET");
    assert_eq!(listed, Some(("STD_SUITE_SET".to_owned(), "from the test".to_owned())));
    // SAFETY: as above — the one thread.
    unsafe { env::remove_var("STD_SUITE_SET") };
    assert_eq!(env::var_os("STD_SUITE_SET"), None, "the variable is still there");
    assert_eq!(env::var("STD_SUITE_SET"), Err(VarError::NotPresent));
}

/// A variable never set is `NotPresent`, and not valid-UTF-8 is its own
/// answer (`NotUnicode`): r9's values are bytes.
#[test]
fn a_variable_never_set_is_not_present() {
    assert_eq!(env::var("STD_SUITE_NEVER_SET"), Err(VarError::NotPresent));
    assert_eq!(env::var_os("STD_SUITE_NEVER_SET"), None);
}

/// The environment lists what this process was given: the variables are
/// files of `/env`, and each has a name and a value.
#[test]
fn vars_list_the_environment_this_process_was_given() {
    // SAFETY: this process has the one thread, and nothing is spawned yet.
    unsafe { env::set_var("STD_SUITE_LISTED", "1") };
    let names: Vec<String> =
        env::vars_os().map(|(key, _)| key.to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|name| name == "STD_SUITE_LISTED"), "{names:?}");
    assert!(names.iter().all(|name| !name.is_empty()), "an empty name among {names:?}");
}

/// The working directory is changed and changed back, and the one this
/// process began in is absolute.
#[test]
fn the_working_directory_is_changed_and_changed_back() {
    let was = env::current_dir().unwrap();
    assert!(was.is_absolute(), "{}", was.display());
    env::set_current_dir("/tmp").unwrap();
    assert_eq!(env::current_dir().unwrap(), Path::new("/tmp"));
    env::set_current_dir(&was).unwrap();
    assert_eq!(env::current_dir().unwrap(), was);
}

/// The temporary directory is `/tmp` — the gate's `ramfs`.
#[test]
fn temp_dir_is_tmp() {
    assert_eq!(env::temp_dir(), PathBuf::from("/tmp"));
    assert!(env::temp_dir().is_dir());
}

/// The arguments are the harness's own: the first is the program as the
/// exec spelled it, and what the gate gave is this process's.
#[test]
fn args_begin_with_the_program_as_the_exec_spelled_it() {
    let args: Vec<std::ffi::OsString> = env::args_os().collect();
    assert!(!args.is_empty(), "no arguments at all");
    assert_eq!(args[0], env::current_exe().unwrap().into_os_string());
    println!("this process's arguments: {args:?}");
}

/// What is not built, pinned (plan 09-13's record): no home is found —
/// there is no `home` nor `user` convention built — and `home_dir`
/// answers `None`.
#[test]
fn not_built_home_dir_is_none() {
    assert_eq!(env::home_dir(), None);
}

/// What is not built, pinned (plan 09-13's record): there is no path
/// variable to split, and `split_paths` says so by its panic.
#[test]
#[should_panic(expected = "unsupported")]
fn not_built_split_paths_panics_unsupported() {
    let _ = env::split_paths("/bin:/usr/bin");
}

/// What is not built, pinned (plan 09-13's record): `join_paths` answers
/// `Err`, its reason in the error's message.
#[test]
fn not_built_join_paths_answers_err() {
    let err = env::join_paths(["/bin", "/usr/bin"]).expect_err("join_paths is not built");
    assert!(err.to_string().contains("not supported"), "{err}");
}
