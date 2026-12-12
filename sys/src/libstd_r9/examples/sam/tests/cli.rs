use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn sam() -> &'static str {
    env!("CARGO_BIN_EXE_sam")
}

fn temp_file(label: &str, text: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-sam-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn dash_c_runs_a_script_against_a_file() {
    let path = temp_file("c", "one\ntwo\n");
    let output = Command::new(sam())
        .args(["-c", "2p"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "two\n");
    fs::remove_file(&path).unwrap();
}

#[test]
fn dash_d_reads_commands_from_stdin_and_writes_files() {
    let path = temp_file("pipe", "one\ntwo\n");
    let mut child = Command::new(sam())
        .arg("-d")
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("1cONE\\n\nw {}\n", path.display()).as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("wrote"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "ONE\ntwo\n");
    fs::remove_file(&path).unwrap();
}

#[test]
fn multiple_files_can_be_walked_with_capital_x() {
    let first = temp_file("first", "alpha\n");
    let second = temp_file("second", "beta\n");
    let output = Command::new(sam())
        .args(["-c", "X/first/p"])
        .arg(&first)
        .arg(&second)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "alpha\n");
    fs::remove_file(&first).unwrap();
    fs::remove_file(&second).unwrap();
}

#[test]
fn errors_report_usage_and_nonzero_status() {
    let output = Command::new(sam()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage:"));

    let output = Command::new(sam()).args(["-c"]).output().unwrap();
    assert!(!output.status.success());

    let output = Command::new(sam()).args(["--nope"]).output().unwrap();
    assert!(!output.status.success());

    let path = temp_file("error", "one\n");
    let output = Command::new(sam()).args(["-c", "99p"]).arg(&path).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("address"));
    fs::remove_file(&path).unwrap();
}
