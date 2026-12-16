use std::io::Write;
use std::process::{Command, Stdio};

fn sam(args: &[&str], input: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sam"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn remote_mode_names_the_mesh_and_refuses() {
    let o = sam(&["-r", "cpu"], "");
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("mesh"), "{err}");
    assert!(err.contains("rx"), "{err}");
}

#[test]
fn dash_d_keeps_going_after_an_error() {
    let o = sam(&["-d"], "a/x\\n/\n/zz/\n,p\n");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "x\n");
    assert_eq!(String::from_utf8_lossy(&o.stderr), " -. \n?search\n?changed files\n");
}

#[test]
fn library_run_d_interleaves_streams() {
    assert_eq!(sam::run_d(&[], "a/hi\\n/\n,p\n=\n"), " -. \nhi\n1; #0,#3\n?changed files\n");
}

#[test]
fn unknown_flag_is_usage() {
    let o = sam(&["-z"], "");
    assert!(String::from_utf8_lossy(&o.stderr).contains("usage: sam"));
}
