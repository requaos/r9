//! Host pins for the responder loop: dual framing, staging, background pids.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use r9_cc::CcDaemon;
use r9_cc::proto::{
    CcRequest, HEADER_LEN, OP_RESP, PROTOCOL_MAGIC, encode_mmcc_request, encode_ndjson_request,
};
use r9_cc::runner::{ExecOutput, MockExecutor};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("r9-cc-daemon-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&root).expect("temp root");
    root
}

fn ndjson_line(request: &CcRequest) -> Vec<u8> {
    let mut line = encode_ndjson_request(request).into_bytes();
    line.push(b'\n');
    line
}

#[test]
fn ping_put_get_and_status_serve_over_ndjson() {
    let root = temp_root("basic");
    let mut daemon = CcDaemon::with_executor(root.clone(), MockExecutor::new())
        .with_sysname("cpu01")
        .with_port_path("/dev/virtio-ports/cc");

    let mut stream = Vec::new();
    stream.extend_from_slice(&ndjson_line(&CcRequest::Ping { id: 1 }));
    stream.extend_from_slice(&ndjson_line(&CcRequest::FilePut {
        id: 2,
        path: String::from("mig_check.rc"),
        mode: 0o755,
        data: b"#!/bin/rc\nls /srv\n".to_vec(),
        allow_testbed_abs: false,
    }));
    stream.extend_from_slice(&ndjson_line(&CcRequest::Status { id: 3 }));
    let (handled, out) = daemon.serve_bytes(&stream).expect("serve");
    assert_eq!(handled, 3);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("{\"id\":1,\"code\":0,\"stdout\":\"PONG "));
    assert!(text.contains("cpu01"));
    assert!(text.contains("{\"id\":2,\"code\":0"));
    assert!(text.contains("files/mig_check.rc"));
    assert!(text.contains("r9-cc version=0.1.0"));

    let staged = root.join("files/mig_check.rc");
    assert_eq!(fs::read(&staged).unwrap(), b"#!/bin/rc\nls /srv\n");

    let mut get = Vec::new();
    get.extend_from_slice(&ndjson_line(&CcRequest::FileGet {
        id: 4,
        path: staged.display().to_string(),
    }));
    let (handled, out) = daemon.serve_bytes(&get).expect("get");
    assert_eq!(handled, 1);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("#!/bin/rc\\nls /srv\\n"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn binary_and_ndjson_frames_share_the_loop() {
    let root = temp_root("interleaved");
    let mut daemon =
        CcDaemon::with_executor(root.clone(), MockExecutor::new()).with_sysname("fossil01");
    let mut stream = Vec::new();
    stream.extend_from_slice(&encode_mmcc_request(&CcRequest::Ping { id: 11 }).unwrap());
    stream.extend_from_slice(&ndjson_line(&CcRequest::Ping { id: 12 }));
    let (handled, out) = daemon.serve_bytes(&stream).expect("serve");
    assert_eq!(handled, 2);

    let header = &out[..HEADER_LEN];
    assert_eq!(&header[0..4], &PROTOCOL_MAGIC);
    assert_eq!(header[5], OP_RESP);
    let declared = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
    let payload = &out[HEADER_LEN..HEADER_LEN + declared];
    let stdout_len = u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize;
    let stdout = String::from_utf8_lossy(&payload[12..12 + stdout_len]);
    assert!(stdout.starts_with("PONG "));

    let rest = String::from_utf8_lossy(&out[HEADER_LEN + declared..]);
    assert!(rest.starts_with("{\"id\":12,\"code\":0,\"stdout\":\"PONG "));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn background_exec_reports_the_pid_field_and_keeps_the_spill() {
    let root = temp_root("bg");
    let mut executor = MockExecutor::new();
    executor.queue_pid(4321);
    let mut daemon = CcDaemon::with_executor(root.clone(), executor);
    let cmd = format!("migd --serve --listen 0.0.0.0:564 --tag {}", "x".repeat(80));
    let mut stream = Vec::new();
    stream.extend_from_slice(&ndjson_line(&CcRequest::Exec {
        id: 21,
        cmd: cmd.clone(),
        background: true,
    }));
    let (handled, out) = daemon.serve_bytes(&stream).expect("serve");
    assert_eq!(handled, 1);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\"pid\":4321"));
    assert!(text.contains("\"stdout\":\"4321\\n\""));
    assert_eq_file(&root.join("cmd_21.rc"), cmd.as_bytes());
    let _ = fs::remove_file(root.join("cmd_21.rc"));
    let _ = fs::remove_dir_all(root);
}

fn assert_eq_file(path: &PathBuf, expected: &[u8]) {
    assert_eq!(fs::read(path).unwrap(), expected);
}

#[test]
fn exec_returns_structured_stdout_and_exit_code() {
    let root = temp_root("exec");
    let mut executor = MockExecutor::new();
    executor.queue_output(ExecOutput {
        code: 2,
        stdout: b"partial\n".to_vec(),
        stderr: b"failed\n".to_vec(),
    });
    let mut daemon = CcDaemon::with_executor(root.clone(), executor);
    let mut stream = Vec::new();
    stream.extend_from_slice(&ndjson_line(&CcRequest::Exec {
        id: 31,
        cmd: String::from("false"),
        background: false,
    }));
    let (_, out) = daemon.serve_bytes(&stream).expect("serve");
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\"code\":2"));
    assert!(text.contains("\"stdout\":\"partial\\n\""));
    assert!(text.contains("\"stderr\":\"failed\\n\""));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn traversal_puts_are_refused_without_touching_the_filesystem() {
    let root = temp_root("traversal");
    let mut daemon = CcDaemon::with_executor(root.clone(), MockExecutor::new());
    for (id, path) in [(1u64, "../etc/passwd"), (2, "/bin/rc"), (3, "a/../../b"), (4, "nul\0byte")]
    {
        let stream = ndjson_line(&CcRequest::FilePut {
            id,
            path: String::from(path),
            mode: 0o644,
            data: b"pwn".to_vec(),
            allow_testbed_abs: false,
        });
        let (handled, out) = daemon.serve_bytes(&stream).expect("serve");
        assert_eq!(handled, 1);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\"code\":1"), "{path}: {text}");
        assert!(text.contains("Eperm"), "{path}: {text}");
    }
    assert!(!root.parent().unwrap().join("etc/passwd").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn host_disconnect_at_a_frame_boundary_is_a_clean_eof() {
    let root = temp_root("eof");
    let mut daemon = CcDaemon::with_executor(root.clone(), MockExecutor::new());
    let (handled, out) = daemon.serve_bytes(b"").expect("eof");
    assert_eq!(handled, 0);
    assert!(out.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_garbage_lead_byte_is_a_framing_error() {
    let root = temp_root("garbage");
    let mut daemon = CcDaemon::with_executor(root.clone(), MockExecutor::new());
    let err = daemon.serve_bytes(b"Znot-a-frame\n").expect_err("framing");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn kill_without_a_proc_note_fails_cleanly() {
    let root = temp_root("kill");
    let mut daemon = CcDaemon::with_executor(root.clone(), MockExecutor::new());
    let mut stream = Vec::new();
    stream.extend_from_slice(&ndjson_line(&CcRequest::Kill { id: 41, pid: 999_999 }));
    let (handled, out) = daemon.serve_bytes(&stream).expect("serve");
    assert_eq!(handled, 1);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\"code\":1"), "{text}");
    let _ = fs::remove_dir_all(root);
}
