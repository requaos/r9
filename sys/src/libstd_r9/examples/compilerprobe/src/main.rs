//! `compilerprobe` — the guest stress probe and its self-spawned children.
//!
//! Default: run all four checks in order:
//! `argv-stress`, `path-lookup`, `stack-stress`, `heap-pipe-stress`.
//! A check name as the first argument runs that check alone; `--list` prints
//! the check names.  Each check prints
//! `compilerprobe: PASS <name>` or `compilerprobe: FAIL <name>: <reason>`,
//! then a final `compilerprobe: PASS <n> checks` (exit 0) or
//! `compilerprobe: FAIL <failed> of <n> checks` (exit 1).
//!
//! Internal self-spawn modes:
//!   * `argv-child <args...>` compares its arguments to `argv_stress_args()`;
//!   * `worker <id> [heap-mib] [lines]` fills and verifies its heap buffer,
//!     then streams JSON-like diagnostics on stdout and stderr.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;

use compilerprobe::{
    CHECK_NAMES, DIAG_LINES_PER_STREAM, DiagStream, HEAP_MIB_PER_WORKER, HEAP_WORKERS, Invocation,
    PATH_LOOKUP_MARKER, STACK_DEPTH, STACK_LARGE_DEPTH, STACK_LARGE_SIZE_BYTES, STACK_SIZE_BYTES,
    STACK_THREADS, args_summary, argv_child_mismatch_line, argv_child_success_line,
    argv_stress_args, checksum_bytes, compare_args, diag_line, expected_heap_checksum,
    expected_stack_checksum, fill_heap, fill_stack_frame, parse_invocation, resolve_self_path,
    stack_descend, stack_seed, validate_diag_stream, verify_heap, verify_path_lookup_output,
    worker_args,
};

thread_local! {
    static TLS_TOKEN: Cell<u64> = const { Cell::new(0) };
}

const MAIN_TLS_TOKEN: u64 = 0x6d61_696e_5f74_6c73;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_invocation(&args) {
        Invocation::List => {
            for name in CHECK_NAMES {
                println!("{name}");
            }
            ExitCode::SUCCESS
        }
        Invocation::ArgvChild(got) => run_argv_child(&got),
        Invocation::Worker { id, heap_mib, lines } => run_worker(id, heap_mib, lines),
        Invocation::Run(checks) => run_checks(&checks),
        Invocation::Invalid(what) => {
            eprintln!("compilerprobe: {what}");
            eprintln!("usage: compilerprobe [--list | <check> ...]");
            eprintln!("checks: {}", CHECK_NAMES.join(" "));
            ExitCode::from(2)
        }
    }
}

fn run_checks(checks: &[&'static str]) -> ExitCode {
    let mut passed = 0usize;
    let mut failed = 0usize;
    for &name in checks {
        let result = match name {
            "argv-stress" => check_argv_stress(),
            "path-lookup" => check_path_lookup(),
            "stack-stress" => check_stack_stress(),
            "heap-pipe-stress" => check_heap_pipe_stress(),
            other => Err(format!("unknown check {other}")),
        };
        match result {
            Ok(()) => {
                println!("compilerprobe: PASS {name}");
                passed += 1;
            }
            Err(what) => {
                println!("compilerprobe: FAIL {name}: {what}");
                failed += 1;
            }
        }
    }
    let code = if failed == 0 {
        println!("compilerprobe: PASS {passed} checks");
        ExitCode::SUCCESS
    } else {
        println!("compilerprobe: FAIL {failed} of {} checks", checks.len());
        ExitCode::from(1)
    };
    let _ = io::stdout().flush();
    code
}

// ---------------------------------------------------------------------------
// Child modes
// ---------------------------------------------------------------------------

fn run_argv_child(got: &[String]) -> ExitCode {
    let expected = argv_stress_args();
    match compare_args(&expected, got) {
        Ok(summary) => println!("{}", argv_child_success_line(&summary)),
        Err(what) => {
            println!("{}", argv_child_mismatch_line(&what));
            let _ = io::stdout().flush();
            return ExitCode::from(1);
        }
    }
    let _ = io::stdout().flush();
    ExitCode::SUCCESS
}

fn run_worker(id: usize, heap_mib: usize, lines: usize) -> ExitCode {
    match worker_work(id, heap_mib, lines) {
        Ok(()) => ExitCode::SUCCESS,
        Err(what) => {
            eprintln!("compilerprobe: worker FAIL worker={id}: {what}");
            let _ = io::stderr().flush();
            ExitCode::from(1)
        }
    }
}

fn worker_work(id: usize, heap_mib: usize, lines: usize) -> Result<(), String> {
    let heap_bytes = heap_mib
        .checked_mul(1024 * 1024)
        .ok_or_else(|| format!("heap size overflow: {heap_mib} MiB"))?;
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(heap_bytes)
        .map_err(|error| format!("reserve {heap_bytes} bytes: {error}"))?;
    buffer.resize(heap_bytes, 0u8);
    fill_heap(&mut buffer, id);
    let got = verify_heap(&buffer, id)?;
    let want = expected_heap_checksum(id, heap_bytes);
    if got != want {
        return Err(format!("heap checksum {got:016x}, want {want:016x}"));
    }
    let _hold = buffer;

    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    for seq in 0..lines {
        let out_line = diag_line(id, DiagStream::Stdout, seq);
        let err_line = diag_line(id, DiagStream::Stderr, seq);
        out.write_all(out_line.as_bytes())
            .map_err(|error| format!("stdout line {seq}: {error}"))?;
        out.write_all(b"\n").map_err(|error| format!("stdout line {seq} newline: {error}"))?;
        err.write_all(err_line.as_bytes())
            .map_err(|error| format!("stderr line {seq}: {error}"))?;
        err.write_all(b"\n").map_err(|error| format!("stderr line {seq} newline: {error}"))?;
        out.flush().map_err(|error| format!("stdout flush {seq}: {error}"))?;
        err.flush().map_err(|error| format!("stderr flush {seq}: {error}"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Parent checks
// ---------------------------------------------------------------------------

fn self_path() -> PathBuf {
    let current = env::current_exe().map_err(|error| error.to_string());
    let argv0 = env::args().next();
    resolve_self_path(current, argv0.as_deref())
}

fn check_argv_stress() -> Result<(), String> {
    let exe = self_path();
    let args = argv_stress_args();
    let expected_summary = args_summary(&args);
    let output = Command::new(&exe)
        .arg("argv-child")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("spawn {} argv-child: {error}", exe.display()))?;
    let expected_line = argv_child_success_line(&expected_summary);
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("child stdout is not UTF-8: {error}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(format!(
            "child exited {} with stdout {:?} stderr {:?}",
            output.status,
            stdout.trim_end(),
            stderr.trim_end(),
        ));
    }
    if stdout != format!("{expected_line}\n") {
        return Err(format!("child stdout {:?}, want {:?}", stdout.trim_end(), expected_line,));
    }
    if !stderr.is_empty() {
        return Err(format!("child stderr {:?}, want empty", stderr.trim_end()));
    }
    Ok(())
}

fn check_path_lookup() -> Result<(), String> {
    let output = Command::new("echo")
        .arg(PATH_LOOKUP_MARKER)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("spawn bare `echo`: {error}"))?;
    verify_path_lookup_output(output.status.code(), &output.stdout, &output.stderr)
}

fn check_stack_stress() -> Result<(), String> {
    TLS_TOKEN.with(|cell| cell.set(MAIN_TLS_TOKEN));
    let guard_seed = 0x6d61_696e_6775_6172;
    let mut main_guard = vec![0u8; 64 * 1024];
    fill_stack_frame(&mut main_guard, guard_seed, 0);
    let main_guard_sum = checksum_bytes(&main_guard);

    let mut handles = Vec::new();
    for id in 0..STACK_THREADS {
        let seed = stack_seed(id);
        let expected = expected_stack_checksum(seed, STACK_DEPTH);
        let handle = thread::Builder::new()
            .name(format!("cp-stack-{id}"))
            .stack_size(STACK_SIZE_BYTES)
            .spawn(move || stack_worker(id, seed, STACK_DEPTH, expected))
            .map_err(|error| {
                format!("spawn stack thread {id} with {STACK_SIZE_BYTES} byte stack: {error}")
            })?;
        handles.push((id, handle));
    }
    for (id, handle) in handles {
        let result = handle.join().map_err(|_| format!("stack thread {id} panicked"))?;
        result.map_err(|what| format!("stack thread {id}: {what}"))?;
    }
    check_main_integrity(MAIN_TLS_TOKEN, guard_seed, &main_guard, main_guard_sum)?;

    let seed = stack_seed(STACK_THREADS);
    let expected = expected_stack_checksum(seed, STACK_LARGE_DEPTH);
    let handle = thread::Builder::new()
        .name("cp-stack-16m".to_string())
        .stack_size(STACK_LARGE_SIZE_BYTES)
        .spawn(move || stack_worker(STACK_THREADS, seed, STACK_LARGE_DEPTH, expected))
        .map_err(|error| format!("spawn 16 MiB stack thread: {error}"))?;
    let result = handle.join().map_err(|_| "16 MiB stack thread panicked".to_string())?;
    result.map_err(|what| format!("16 MiB stack thread: {what}"))?;
    check_main_integrity(MAIN_TLS_TOKEN, guard_seed, &main_guard, main_guard_sum)?;
    Ok(())
}

fn stack_worker(id: usize, seed: u64, depth: usize, expected: u64) -> Result<(), String> {
    let token = 0x746c_735f_0000_0000u64 ^ (id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ seed;
    TLS_TOKEN.with(|cell| cell.set(token));
    let mut guard = vec![0u8; 64 * 1024];
    fill_stack_frame(&mut guard, seed ^ 0x6465_6164_6265_6566, 7);
    let guard_sum = checksum_bytes(&guard);
    let got = stack_descend(depth, seed);
    if got != expected {
        return Err(format!("checksum {got:016x}, want {expected:016x}"));
    }
    let tls_after = TLS_TOKEN.with(|cell| cell.get());
    if tls_after != token {
        return Err(format!("TLS token {tls_after:016x}, want {token:016x}"));
    }
    let guard_after = checksum_bytes(&guard);
    if guard_after != guard_sum {
        return Err(format!("heap guard checksum {guard_after:016x}, want {guard_sum:016x}"));
    }
    Ok(())
}

fn check_main_integrity(
    expected_token: u64,
    guard_seed: u64,
    guard: &[u8],
    guard_sum: u64,
) -> Result<(), String> {
    let token = TLS_TOKEN.with(|cell| cell.get());
    if token != expected_token {
        return Err(format!("main TLS token {token:016x}, want {expected_token:016x}"));
    }
    let sum = checksum_bytes(guard);
    if sum != guard_sum {
        return Err(format!("main guard checksum {sum:016x}, want {guard_sum:016x}"));
    }
    let mut expected_guard = vec![0u8; guard.len()];
    fill_stack_frame(&mut expected_guard, guard_seed, 0);
    if expected_guard != guard {
        return Err("main guard pattern changed".to_string());
    }
    Ok(())
}

type ReaderHandle = thread::JoinHandle<Result<Vec<u8>, String>>;

fn spawn_reader<R: Read + Send + 'static>(
    mut reader: R,
    id: usize,
    stream: DiagStream,
) -> Result<ReaderHandle, String> {
    let label = format!("worker {id} {}", stream.as_str());
    thread::Builder::new()
        .name(format!("cp-read-{id}-{}", stream.as_str()))
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).map_err(|error| format!("{label}: read: {error}"))?;
            Ok(bytes)
        })
        .map_err(|error| format!("spawn reader for worker {id} {}: {error}", stream.as_str()))
}

fn cleanup_workers(
    mut children: Vec<(usize, Child)>,
    readers: Vec<(usize, DiagStream, ReaderHandle)>,
) {
    for (_, child) in &mut children {
        let _ = child.kill();
    }
    for (_, child) in &mut children {
        let _ = child.wait();
    }
    for (_, _, reader) in readers {
        let _ = reader.join();
    }
}

fn check_heap_pipe_stress() -> Result<(), String> {
    let exe = self_path();
    let mut spawned: Vec<(usize, Child)> = Vec::new();
    for id in 0..HEAP_WORKERS {
        let mut cmd = Command::new(&exe);
        cmd.args(worker_args(id, HEAP_MIB_PER_WORKER, DIAG_LINES_PER_STREAM))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match cmd.spawn() {
            Ok(child) => spawned.push((id, child)),
            Err(error) => {
                cleanup_workers(spawned, Vec::new());
                return Err(format!("spawn worker {id}: {error}"));
            }
        }
    }

    let mut children: Vec<(usize, Child)> = Vec::new();
    let mut readers: Vec<(usize, DiagStream, ReaderHandle)> = Vec::new();
    for (id, mut child) in spawned {
        let Some(stdout) = child.stdout.take() else {
            children.push((id, child));
            cleanup_workers(children, readers);
            return Err(format!("worker {id}: no stdout pipe"));
        };
        let Some(stderr) = child.stderr.take() else {
            children.push((id, child));
            cleanup_workers(children, readers);
            return Err(format!("worker {id}: no stderr pipe"));
        };
        let out_reader = match spawn_reader(stdout, id, DiagStream::Stdout) {
            Ok(handle) => handle,
            Err(error) => {
                children.push((id, child));
                cleanup_workers(children, readers);
                return Err(error);
            }
        };
        let err_reader = match spawn_reader(stderr, id, DiagStream::Stderr) {
            Ok(handle) => handle,
            Err(error) => {
                readers.push((id, DiagStream::Stdout, out_reader));
                children.push((id, child));
                cleanup_workers(children, readers);
                return Err(error);
            }
        };
        readers.push((id, DiagStream::Stdout, out_reader));
        readers.push((id, DiagStream::Stderr, err_reader));
        children.push((id, child));
    }

    let mut first_error: Option<String> = None;
    for (id, mut child) in children {
        match child.wait() {
            Ok(status) => {
                if !status.success() && first_error.is_none() {
                    first_error = Some(format!("worker {id} exited {status}"));
                }
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(format!("wait worker {id}: {error}"));
                }
            }
        }
    }
    for (id, stream, handle) in readers {
        let result = match handle.join() {
            Ok(result) => result,
            Err(_) => Err(format!("worker {id} {} reader panicked", stream.as_str())),
        };
        match result {
            Ok(bytes) => {
                if first_error.is_none()
                    && let Err(what) =
                        validate_diag_stream(&bytes, id, stream, DIAG_LINES_PER_STREAM)
                {
                    first_error = Some(format!("worker {id} {}: {what}", stream.as_str()));
                }
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(what) => Err(what),
        None => Ok(()),
    }
}
