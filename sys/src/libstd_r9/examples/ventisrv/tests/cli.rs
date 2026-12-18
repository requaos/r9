//! CLI checks for the daemon's optional disk index.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const MIB: u64 = 1024 * 1024;

fn temp_path(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("ventisrv-cli-{tag}-{}-{nanos}", std::process::id()))
}

fn sized_file(path: &std::path::Path, size: u64) {
    let file = File::create(path).unwrap();
    file.set_len(size).unwrap();
}

fn header(path: &std::path::Path) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    File::open(path).unwrap().read_exact(&mut bytes).unwrap();
    bytes
}

#[test]
fn ventisrv_cli_accepts_index_flag() {
    let dev = temp_path("dev");
    let index = temp_path("index");
    sized_file(&dev, 16 * MIB);
    sized_file(&index, 512 * 1024);

    let output = Command::new(env!("CARGO_BIN_EXE_ventisrv"))
        .args([
            "--dev",
            dev.to_str().unwrap(),
            "--index",
            index.to_str().unwrap(),
            "--format",
            "--stdio",
            "--stats",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("ventisrv runs");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(output.status.success(), "ventisrv failed: {stderr}");
    assert_eq!(&header(&dev), b"R9VENTI1", "the data device formats as Venti");
    assert_eq!(&header(&index), b"R9VIDX01", "the index device formats as R9VIDX01");
    assert!(stderr.contains("disk index"), "the mount report names the disk index: {stderr}");
    assert!(stderr.contains("overflow"), "the report names overflow capacity: {stderr}");
    assert!(stderr.contains("RAM cache"), "the report names the bounded RAM cache: {stderr}");

    let reopen = Command::new(env!("CARGO_BIN_EXE_ventisrv"))
        .args([
            "--dev",
            dev.to_str().unwrap(),
            "--index",
            index.to_str().unwrap(),
            "--stdio",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("ventisrv reopens");
    let reopen_err = String::from_utf8_lossy(&reopen.stderr).to_string();
    assert!(reopen.status.success(), "ventisrv reopen failed: {reopen_err}");
    assert!(reopen_err.contains("disk index"), "the reopen report names the disk index: {reopen_err}");

    let _ = std::fs::remove_file(dev);
    let _ = std::fs::remove_file(index);
}
