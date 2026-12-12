//! The built binary's dispatch: the tool named first, and its streams.

use std::io::Write;
use std::process::{Command, Stdio};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_coreutils"))
}

#[test]
fn a_tool_runs_from_its_name_after_coreutils() {
    let output = binary().args(["seq", "3"]).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"1\n2\n3\n");
}

#[test]
fn stdin_and_exit_status_flow_through() {
    let mut child =
        binary().args(["grep", "b"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(b"a\nb\nc\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"b\n");

    let output = binary().args(["grep", "zzz"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(output.status.code(), Some(1));

    let output = binary().args(["coreutils", "nope"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn l_lists_every_tool() {
    let output = binary().arg("-l").output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    for tool in coreutils::TOOLS {
        assert!(text.lines().any(|line| line == *tool), "{tool} missing");
    }
}
