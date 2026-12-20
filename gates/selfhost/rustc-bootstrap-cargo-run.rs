//! Run cargo with its stderr captured to a log file and watch for the
//! terminal `Finished`/`error:` lines.  r9's native cargo jobserver helper
//! thread (a Condvar wait) can stay parked in `Client::acquire` when the
//! `--jobs 1` build ends: cargo never returns from helper join after it has
//! already printed the final verdict.  Once the verdict is on stderr, all
//! compilation/linking is complete, so kill the stuck warehouse and any
//! leftover cargo threads and report the verdict.  A natural exit is
//! reported with its real status.
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn write_log_line(out: &mut dyn Write, line: &[u8]) {
    let _ = out.write_all(line);
    let _ = out.flush();
}

fn check_line(line: &[u8], seen_success: &mut bool, seen_error: &mut bool) {
    let text = String::from_utf8_lossy(line);
    let clean = text.trim_end_matches(|c| c == '\r' || c == '\n');
    let trimmed = clean.trim_start();
    if trimmed.starts_with("Finished ")
        && clean.contains(" profile ")
        && clean.contains("target(s) in ")
    {
        *seen_success = true;
    }
    if trimmed.starts_with("error:") || trimmed.starts_with("error[") {
        *seen_error = true;
    }
}

fn drain_log(
    file: &mut File,
    pending: &mut Vec<u8>,
    out: &mut dyn Write,
    seen_success: &mut bool,
    seen_error: &mut bool,
) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                pending.extend_from_slice(&buf[..n]);
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    check_line(&line, seen_success, seen_error);
                    write_log_line(out, &line);
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn flush_pending(pending: &mut Vec<u8>, out: &mut dyn Write) {
    if !pending.is_empty() {
        write_log_line(out, pending);
        pending.clear();
    }
}

fn wait_brief(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => return None,
        }
        if start.elapsed() >= timeout {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn write_ctl(pid: u32, verb: &[u8]) -> bool {
    let path = format!("/proc/{}/ctl", pid);
    match OpenOptions::new().write(true).open(&path) {
        Ok(mut f) => f.write_all(verb).is_ok(),
        Err(_) => false,
    }
}

fn proc_status_name(pid: u32) -> Option<String> {
    let path = format!("/proc/{}/status", pid);
    let text = fs::read_to_string(&path).ok()?;
    let mut parts = text.split_whitespace();
    let name = parts.next()?.to_owned();
    if name.is_empty() { None } else { Some(name) }
}

fn proc_args_empty(pid: u32) -> bool {
    let path = format!("/proc/{}/args", pid);
    match fs::read(&path) {
        Ok(bytes) => bytes.is_empty(),
        Err(_) => false,
    }
}

fn leftover_cargo_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else { continue };
        let Ok(pid) = text.parse::<u32>() else { continue };
        if proc_status_name(pid).as_deref() == Some("cargo") && proc_args_empty(pid) {
            pids.push(pid);
        }
    }
    pids
}

fn cleanup_leftovers() {
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        let pids = leftover_cargo_pids();
        if pids.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        for pid in pids {
            let _ = write_ctl(pid, b"kill");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: r9-bootstrap-cargo-run <log> <program> [args...]");
        std::process::exit(2);
    }
    let log_path = Path::new(&args[0]);
    let program = &args[1];
    let child_args = &args[2..];

    let log_file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(log_path)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cargo-run: open {}: {e}", log_path.display());
            std::process::exit(2);
        }
    };
    let mut cmd = Command::new(program);
    cmd.args(child_args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::inherit());
    cmd.stderr(Stdio::from(log_file));

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cargo-run: spawn {program}: {e}");
            std::process::exit(2);
        }
    };
    let child_pid = child.id();
    let mut reader = match File::open(log_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cargo-run: reopen {}: {e}", log_path.display());
            let _ = write_ctl(child_pid, b"kill");
            std::process::exit(2);
        }
    };

    let mut pending = Vec::new();
    let mut seen_success = false;
    let mut seen_error = false;
    let mut out = io::stdout();
    let mut error_deadline: Option<Instant> = None;

    loop {
        if let Err(e) = drain_log(
            &mut reader,
            &mut pending,
            &mut out,
            &mut seen_success,
            &mut seen_error,
        ) {
            eprintln!("cargo-run: read {}: {e}", log_path.display());
            seen_error = true;
        }

        if seen_success && !seen_error {
            // Let cargo return on its own if it can; otherwise wake its
            // stuck jobserver helper thread so the main thread exits cleanly
            // (killing cargo itself would tear down shared mounts mid-exit).
            let status = wait_brief(&mut child, Duration::from_millis(800));
            let _ = drain_log(
                &mut reader,
                &mut pending,
                &mut out,
                &mut seen_success,
                &mut seen_error,
            );
            flush_pending(&mut pending, &mut out);
            if let Some(status) = status {
                cleanup_leftovers();
                std::process::exit(status.code().unwrap_or(101));
            }
            cleanup_leftovers();
            let status = wait_brief(&mut child, Duration::from_secs(10));
            let _ = drain_log(
                &mut reader,
                &mut pending,
                &mut out,
                &mut seen_success,
                &mut seen_error,
            );
            flush_pending(&mut pending, &mut out);
            if let Some(status) = status {
                cleanup_leftovers();
                std::process::exit(status.code().unwrap_or(101));
            }
            let _ = write_ctl(child_pid, b"kill");
            let _ = wait_brief(&mut child, Duration::from_millis(1500));
            cleanup_leftovers();
            std::process::exit(0);
        }

        if seen_error {
            let start = *error_deadline.get_or_insert_with(Instant::now);
            let status = wait_brief(&mut child, Duration::from_millis(250));
            let _ = drain_log(
                &mut reader,
                &mut pending,
                &mut out,
                &mut seen_success,
                &mut seen_error,
            );
            flush_pending(&mut pending, &mut out);
            if let Some(status) = status {
                cleanup_leftovers();
                std::process::exit(status.code().unwrap_or(101));
            }
            if start.elapsed() >= Duration::from_millis(250) {
                cleanup_leftovers();
                let status = wait_brief(&mut child, Duration::from_secs(5));
                let _ = drain_log(
                    &mut reader,
                    &mut pending,
                    &mut out,
                    &mut seen_success,
                    &mut seen_error,
                );
                flush_pending(&mut pending, &mut out);
                if let Some(status) = status {
                    cleanup_leftovers();
                    std::process::exit(status.code().unwrap_or(101));
                }
                let _ = write_ctl(child_pid, b"kill");
                let _ = wait_brief(&mut child, Duration::from_millis(1500));
                cleanup_leftovers();
                std::process::exit(101);
            }
            continue;
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = drain_log(
                    &mut reader,
                    &mut pending,
                    &mut out,
                    &mut seen_success,
                    &mut seen_error,
                );
                flush_pending(&mut pending, &mut out);
                cleanup_leftovers();
                std::process::exit(status.code().unwrap_or(101));
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("cargo-run: wait {program}: {e}");
                let _ = write_ctl(child_pid, b"kill");
                cleanup_leftovers();
                std::process::exit(101);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}
