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

#[test]
fn read_leaves_the_rest_of_its_input_to_the_next_process() {
    let path = std::env::temp_dir().join(format!("r9-coreutils-read-{}", std::process::id()));
    std::fs::write(&path, b"one\ntwo\nthree\n").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let first = binary().arg("read").stdin(file.try_clone().unwrap()).output().unwrap();
    let second = binary().args(["read", "-n", "2"]).stdin(file).output().unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(first.stdout, b"one\n");
    assert_eq!(second.stdout, b"two\nthree\n");
}

/// A filter's first answer arrives while its input is still open.
fn answers_before_eof(tool: &[&str], input: &[u8], expect: &str) {
    use std::io::BufRead;
    let mut child =
        binary().args(tool).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input).unwrap();
    stdin.flush().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(stdout).read_line(&mut line);
        let _ = send.send(line);
    });
    let line = receive.recv_timeout(std::time::Duration::from_secs(10));
    drop(stdin);
    let _ = child.wait();
    assert_eq!(line.as_deref(), Ok(expect), "{tool:?} waited for EOF");
}

#[test]
fn filters_answer_a_line_at_a_time_over_a_pipe() {
    answers_before_eof(&["grep", "a"], b"a\n", "a\n");
    answers_before_eof(&["sed", "s/a/b/"], b"a\n", "b\n");
    answers_before_eof(&["head", "-1"], b"a\nb\n", "a\n");
    answers_before_eof(&["tr", "a", "b"], b"a\n", "b\n");
    answers_before_eof(&["uniq"], b"a\nb\n", "a\n");
    answers_before_eof(&["bc"], b"1+2\n", "3\n");
    answers_before_eof(&["dc"], b"2 3 + p\n", "5\n");
    answers_before_eof(&["ed"], b"a\nx\n.\np\n", "x\n");
    answers_before_eof(&["awk", "{ print $2 }"], b"a b\n", "b\n");
}

#[cfg(unix)]
#[test]
fn dd_takes_count_blocks_of_an_endless_device() {
    let random = std::fs::File::open("/dev/urandom").unwrap();
    let output =
        binary().args(["dd", "-if", "/dev/urandom", "-bs", "16", "-count", "1"]).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 16);
    let output = binary().args(["dd", "-bs", "16", "-count", "1"]).stdin(random).output().unwrap();
    assert_eq!(output.stdout.len(), 16);
    assert_eq!(output.stderr, b"1+0 records in\n1+0 records out\n");
}
