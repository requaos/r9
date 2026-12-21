//! `std::process`: a child is a fork and an exec, its status
//! is the exit message, and its exit ends its threads.  The
//! fixtures here are this program again, each run by the test named in its
//! `ignore` through libtest's own way (`support::again`).

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::r9::fs::OpenOptionsExt;
use std::os::r9::{self, process::CommandExt};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::support;

// --- the fixtures: run by their tests, never by the gate ----------------

/// A fixture: exits with the code 7.
#[test]
#[ignore = "the child of a_child_exits_with_its_code: that test runs it"]
fn child_exits_with_7() {
    std::process::exit(7);
}

/// A fixture: its main thread panics.
#[test]
#[ignore = "the child of a_child_that_panics_in_its_main_thread_ends_in_an_abort: that test runs it"]
fn child_panics_in_its_main_thread() {
    panic!("the suite's child, panicking on purpose");
}

/// A fixture: a line on each stream.
#[test]
#[ignore = "the child of output_keeps_the_two_streams_apart: that test runs it"]
fn child_prints_to_both_streams() {
    println!("the suite's standard output");
    eprintln!("the suite's standard error");
}

/// A fixture: its variable and its directory, on one line.
#[test]
#[ignore = "the child of a_child_s_variable_and_directory_are_the_ones_its_parent_gave: that test runs it"]
fn child_tells_its_variable_and_its_directory() {
    let variable = std::env::var("STD_SUITE_VARIABLE").unwrap_or_default();
    let directory = std::env::current_dir().unwrap();
    println!("{variable}|{}", directory.display());
}

/// A fixture: one line of its standard input, back on its standard output.
#[test]
#[ignore = "the child of a_pipe_to_the_child_is_its_stdin_and_one_back_its_stdout: that test runs it"]
fn child_echoes_one_line() {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    print!("echo: {line}");
}

/// A fixture: asleep for eight seconds.
#[test]
#[ignore = "the child of kill_ends_a_child_with_the_note_as_its_message: that test runs it"]
fn child_sleeps() {
    thread::sleep(Duration::from_secs(8));
}

/// A fixture: a child of its own that stays, then its return — so the
/// thread that awaits that child is waiting for a child that lives when
/// the exit comes.
#[test]
#[ignore = "the child of a_program_that_leaves_a_grandchild_running_ends_and_its_output_is_whole: that test runs it"]
fn child_leaves_a_grandchild_running() {
    let _grandchild = support::again("thread::child_parks")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the grandchild is spawned");
}

/// A fixture: a thread asleep for eight seconds, and the main thread
/// exits.
#[test]
#[ignore = "the child of a_child_s_exit_ends_its_threads_the_pipes_close_at_once: that test runs it"]
fn child_exits_with_a_thread_asleep() {
    drop(thread::spawn(|| thread::sleep(Duration::from_secs(8))));
    std::process::exit(7);
}

/// A fixture: a thread asleep for eight seconds, and the main thread
/// aborts.
#[test]
#[ignore = "the child of a_child_s_abort_ends_its_threads_too: that test runs it"]
fn child_aborts_with_a_thread_asleep() {
    drop(thread::spawn(|| thread::sleep(Duration::from_secs(8))));
    std::process::abort();
}

/// A fixture's thread: it tells its pid, then parks for good in a channel's
/// receive — where the exit's `kill` does not reach it (the kernel's fact
/// `thread`'s pin names).
fn park_a_thread() -> impl FnOnce() {
    let (tell, told) = std::sync::mpsc::channel();
    // The sender goes WITH the thread: the channel is never disconnected,
    // and the receive is a park for good.
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    drop(thread::spawn(move || {
        tell.send(std::process::id()).unwrap();
        let _sender = tx;
        rx.recv().unwrap();
    }));
    // The thread is parked, not on its way: the kernel's own word for it.
    let pid = told.recv().unwrap();
    move || support::wait_blocked(pid)
}

/// A fixture: a thread parked for good, a last line, and the main thread
/// returns.
#[test]
#[ignore = "the child of a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_exit: that test runs it"]
fn child_leaves_a_thread_parked() {
    let parked = park_a_thread();
    println!("the child's last line");
    parked();
}

/// A fixture: a thread's thread is left, as upstream's `sync` leaves one —
/// one no kill of the exit's names.  Upstream's shape
/// (`tests/sync/mpsc_sync.rs`, `oneshot_multi_thread_recv_close_stress`):
/// two threads are spawned and the main thread returns at once, so the
/// exit's `kill` finds each in its first steps.  The first forks and then
/// joins what it forked; the second forks a thread to drop the sender.  A
/// spawner the `kill` takes on its fork's return never names what it
/// forked (a slot is reserved before the fork and filled after it
/// answers), and a second spawner taken before its own fork leaves the
/// sender never dropped: the receiver parks for good, in no kill's way.
#[test]
#[ignore = "the child of a_child_that_leaves_a_thread_its_thread_spawned_answers_output_whole_at_its_exit: that test runs it"]
fn child_leaves_a_thread_its_thread_spawned() {
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(0);
    drop(thread::spawn(move || {
        let receiver = thread::spawn(move || {
            let _ = rx.recv();
        });
        let _ = receiver.join();
    }));
    drop(thread::spawn(move || {
        let _dropper = thread::spawn(move || drop(tx));
    }));
    println!("the child's last line");
}

/// A fixture: a thread parked for good, and the main thread aborts.
#[test]
#[ignore = "the child of a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_abort: that test runs it"]
fn child_aborts_with_a_thread_parked() {
    let parked = park_a_thread();
    parked();
    std::process::abort();
}

// --- the tests ----------------------------------------------------------

/// A child's code is its status.
#[test]
fn a_child_exits_with_its_code() {
    let output =
        support::again("process::child_exits_with_7").output().expect("the child is spawned");
    assert_eq!(output.status.code(), Some(7), "{}", output.status);
    assert!(!output.status.success(), "a code of 7 is success");
}

/// A child that panics in its main thread ends in an abort: a message,
/// not a code — and the panic's own lines are on its standard error.
#[test]
fn a_child_that_panics_in_its_main_thread_ends_in_an_abort() {
    let output = support::again("process::child_panics_in_its_main_thread")
        .output()
        .expect("the child is spawned");
    let status = output.status;
    assert!(status.code().is_none(), "a child that panicked exited with {status}");
    assert!(status.to_string().contains("abort"), "{status}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("panicked at") && said.contains("panicking on purpose"), "{said}");
}

/// `output()` keeps the two streams apart.
#[test]
fn output_keeps_the_two_streams_apart() {
    let output = support::again("process::child_prints_to_both_streams")
        .output()
        .expect("the child is spawned");
    assert_eq!(output.status.code(), Some(support::PASSED), "{}", output.status);
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(out.contains("standard output") && !out.contains("standard error"), "{out}");
    assert!(err.contains("standard error") && !err.contains("standard output"), "{err}");
}

/// The variable and the directory a child has are the ones its parent gave
/// it.
#[test]
fn a_child_s_variable_and_directory_are_the_ones_its_parent_gave() {
    let scratch = support::scratch("cwd");
    let output = support::again("process::child_tells_its_variable_and_its_directory")
        .env("STD_SUITE_VARIABLE", "from-the-parent")
        .current_dir(scratch.path())
        .output()
        .expect("the child is spawned");
    assert_eq!(output.status.code(), Some(support::PASSED), "{}", output.status);
    let said = String::from_utf8_lossy(&output.stdout);
    let directory = scratch.path().to_str().unwrap();
    assert!(said.contains("from-the-parent") && said.contains(directory), "{said}");
}

/// A pipe to the child is its standard input, and a pipe from it carries
/// what it wrote.
#[test]
fn a_pipe_to_the_child_is_its_stdin_and_one_back_its_stdout() {
    let mut child = support::again("process::child_echoes_one_line")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the child is spawned");
    child.stdin.take().unwrap().write_all(b"a line through a pipe\n").unwrap();
    let mut said = String::new();
    child.stdout.take().unwrap().read_to_string(&mut said).unwrap();
    assert_eq!(said, "echo: a line through a pipe\n");
    assert_eq!(child.wait().unwrap().code(), Some(support::PASSED));
}

/// A program that is not there is no child: the spawn is refused, and the
/// refusal is the kernel's.
#[test]
fn a_spawn_of_a_program_that_is_not_there_is_refused() {
    let scratch = support::scratch("no-such");
    let err = Command::new(scratch.join("never-a-program")).spawn().err().expect("no such program");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "a program that is not there: {err}");
    println!("a program that is not there: {err}");
}

/// A bare name that is nowhere in `path` or `/bin` is refused NotFound,
/// and the working directory is not searched unless `path` names it.
#[test]
fn a_bare_program_name_that_is_not_found_is_refused() {
    let scratch = support::scratch("bare");
    let err = Command::new("never-a-bare-name")
        .env("path", "/bin")
        .current_dir(scratch.path())
        .spawn()
        .err()
        .expect("a bare name that is not there is not found");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "a bare name: {err}");
}

/// A bare name is searched for in `/bin`, so `Command::new("echo")`
/// runs `/bin/echo`.
#[test]
fn a_bare_program_name_resolves_in_bin() {
    let output = Command::new("echo").arg("bare name found").output().expect("echo is spawned");
    assert_eq!(output.status.code(), Some(0), "{}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "bare name found\n");
}

/// A bare name is searched for in the child's `path` list, and a candidate
/// that fails to exec does not stop the search.
#[test]
fn a_bare_program_name_follows_the_environment_path() {
    let scratch = support::scratch("path-search");
    let tool = scratch.join("stdsuite-bare-tool");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&tool)
        .expect("the script is created");
    writeln!(file, "#!/bin/echo via-path").expect("the script is written");
    drop(file);

    let output = Command::new("stdsuite-bare-tool")
        .env("path", scratch.path())
        .output()
        .expect("the script is spawned");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("via-path"), "{said}");

    fs::create_dir(scratch.join("echo")).expect("a directory named echo");
    let output = Command::new("echo")
        .arg("after the failing candidate")
        .env("path", scratch.path())
        .output()
        .expect("echo is spawned");
    assert_eq!(output.status.code(), Some(0), "{}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "after the failing candidate\n");
}

/// The search reads `path` from the process's own environment (`/env/path`).
#[test]
fn a_bare_program_name_reads_path_from_the_environment_file() {
    let scratch = support::scratch("env-path");
    let tool = scratch.join("stdsuite-env-path-tool");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&tool)
        .expect("the script is created");
    writeln!(file, "#!/bin/echo from-env").expect("the script is written");
    drop(file);

    let before = std::env::var_os("path");
    // SAFETY: this process has one thread, and nothing else reads or
    // writes the environment while it changes.
    unsafe { std::env::set_var("path", scratch.path().as_os_str()) };
    let output = Command::new("stdsuite-env-path-tool").output();
    match before {
        // SAFETY: as above.
        Some(value) => unsafe { std::env::set_var("path", value) },
        // SAFETY: as above.
        None => unsafe { std::env::remove_var("path") },
    }
    let output = output.expect("the script is spawned");
    assert_eq!(output.status.code(), Some(0), "{}", output.status);
    assert!(String::from_utf8_lossy(&output.stdout).contains("from-env"));
}

/// A program with `/` in its name is executed as written, never searched
/// for in `path`.
#[test]
fn a_program_with_a_slash_is_not_searched_in_path() {
    let scratch = support::scratch("direct-path");
    let shadow = scratch.join("echo");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&shadow)
        .expect("the shadow script is created");
    writeln!(file, "#!/bin/echo shadowed").expect("the shadow script is written");
    drop(file);

    let output = Command::new("/bin/echo")
        .arg("direct")
        .env("path", scratch.path())
        .output()
        .expect("the direct program is spawned");
    assert_eq!(output.status.code(), Some(0), "{}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "direct\n");
}

/// A child's id is a pid, it is running until it is not (`try_wait`), and
/// `kill` ends it with the note as its message.
#[test]
fn kill_ends_a_child_with_the_note_as_its_message() {
    let mut child = support::again("process::child_sleeps").spawn().expect("the child is spawned");
    let id = child.id();
    assert!(id > 0, "a child's id is {}", child.id());
    assert_eq!(
        std::fs::read_to_string(format!("/proc/{id}/status")).is_ok(),
        true,
        "pid {id} has no status file"
    );
    assert!(
        child.try_wait().expect("the child is asked").is_none(),
        "the child is gone before its eight seconds"
    );
    child.kill().expect("the child is killed");
    let status = child.wait().expect("the child is waited for");
    assert!(status.code().is_none(), "a killed child exited with a code: {status}");
    assert!(status.to_string().contains("kill"), "{status}");
}

/// `await(2)` answers only the process that forked. Exit must interrupt
/// the spawn thread waiting for the grandchild, or its shared output
/// descriptors will keep the parent waiting for EOF.
#[test]
fn a_program_that_leaves_a_grandchild_running_ends_and_its_output_is_whole() {
    let child = support::again("process::child_leaves_a_grandchild_running")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the child is spawned");
    let output = child.wait_with_output().expect("the child is waited for");
    assert_eq!(output.status.code(), Some(support::PASSED), "{}", output.status);
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "the child left words: {:?} {:?}",
        output.stdout,
        output.stderr
    );
}

/// The sleeping thread must release the pipes `output()` reads at exit,
/// well before its eight-second sleep expires.
#[test]
fn a_child_s_exit_ends_its_threads_the_pipes_close_at_once() {
    let start = Instant::now();
    let output = support::again("process::child_exits_with_a_thread_asleep")
        .output()
        .expect("the child is spawned");
    assert_eq!(output.status.code(), Some(7), "{}", output.status);
    let took = start.elapsed();
    assert!(took < support::ANSWER, "the child took {took:?} to end: its thread outlived its exit");
}

/// An abort ends them too: the main thread's abort is the family's.
#[test]
fn a_child_s_abort_ends_its_threads_too() {
    let start = Instant::now();
    let output = support::again("process::child_aborts_with_a_thread_asleep")
        .output()
        .expect("the child is spawned");
    assert!(output.status.code().is_none(), "{}", output.status);
    assert!(output.status.to_string().contains("abort"), "{}", output.status);
    let took = start.elapsed();
    assert!(
        took < support::ANSWER,
        "the child took {took:?} to end: its thread outlived its abort"
    );
}

/// Exit must close the shared descriptors even if `kill` cannot wake a
/// parked thread, or `output()` will never see EOF.
#[test]
fn a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_exit() {
    let output = support::again("process::child_leaves_a_thread_parked")
        .output()
        .expect("the child is spawned");
    let said = String::from_utf8_lossy(&output.stdout);
    let left = String::from_utf8_lossy(&output.stderr);
    let status = &output.status;
    assert_eq!(status.code(), Some(support::PASSED), "{status}: {left}");
    assert!(said.contains("the child's last line"), "{said}");
    assert!(output.stderr.is_empty(), "the child left words: {left}");
}

/// The same at an abort.
#[test]
fn a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_abort() {
    let output = support::again("process::child_aborts_with_a_thread_parked")
        .output()
        .expect("the child is spawned");
    assert!(output.status.code().is_none(), "{}", output.status);
    assert!(output.status.to_string().contains("abort"), "{}", output.status);
    assert!(output.stdout.is_empty(), "the child left words: {:?}", output.stdout);
}

/// A spawner can die between fork and recording the new thread's pid.
/// Even an unnamed slot must trigger descriptor release so the parent
/// sees EOF. Repeat the race because the interval is only microseconds.
#[test]
fn a_child_that_leaves_a_thread_its_thread_spawned_answers_output_whole_at_its_exit() {
    for _ in 0..8 {
        let output = support::again("process::child_leaves_a_thread_its_thread_spawned")
            .output()
            .expect("the child is spawned");
        let said = String::from_utf8_lossy(&output.stdout);
        let left = String::from_utf8_lossy(&output.stderr);
        let status = &output.status;
        assert_eq!(status.code(), Some(support::PASSED), "{status}: {left}");
        assert!(said.contains("the child's last line"), "{said}");
        assert!(output.stderr.is_empty(), "the child left words: {left}");
    }
}

/// `current_exe` is the name the exec spelled, and it is a file.
#[test]
fn current_exe_is_the_name_the_exec_spelled_and_it_is_a_file() {
    let exe = std::env::current_exe().unwrap();
    assert!(exe.is_absolute() && exe.is_file(), "{}", exe.display());
}

// Exit messages, exec and descriptor inheritance.

/// `os::r9::exit(&[u8])` is the donor's `exits`: the message is the
/// process's status, and a parent's `wait` reads the same bytes back.
#[test]
fn a_message_exit_is_the_child_s_status() {
    // SAFETY: this process has the one thread (libtest runs a test on its
    // process's main thread, and nothing is spawned before the fork); the
    // child exits at once and touches nothing of the parent's.
    let pid = unsafe { r9::fork(|| r9::exit(b"11-01 status")) }.unwrap();
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.pid(), pid);
    assert_eq!(told.message(), b"11-01 status", "the message was not the status");
    assert_eq!(told.code(), None, "a message that is no code");
}

/// `CommandExt::exec` replaces the process with the program it names: the
/// child is `/bin/echo`, its one argument on the stream the caller gave it,
/// and its empty exit message is the code 0.
#[test]
fn exec_replaces_the_process_with_the_program_it_names() {
    let (mut reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("/bin/echo");
    command.arg("hi").stdout(writer);
    // SAFETY: one thread; the child execs at once, and the command is
    // built before the fork.
    let _pid = unsafe {
        r9::fork(move || {
            let err = command.exec();
            r9::exit(format!("exec: {err}").as_bytes())
        })
    }
    .unwrap();
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    assert_eq!(said, "hi\n");
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.code(), Some(0), "{:?}", told.message());
}

/// A failed exec is the kernel's reason, and the process is still here to
/// tell it: the root tree's walk has no `/no`, and says so.
#[test]
fn a_failed_exec_returns_the_kernel_s_reason_and_the_child_lives() {
    let (mut reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("/no/such/program");
    command.stdout(writer);
    // SAFETY: one thread; the child writes and exits at once.
    let _pid = unsafe {
        r9::fork(move || {
            let err = command.exec();
            let mut out = io::stdout();
            let _ = writeln!(out, "{err}");
            let _ = out.flush();
            r9::exit(b"exec refused")
        })
    }
    .unwrap();
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    assert!(
        said.contains("'/no'")
            && (said.contains("file does not exist") || said.contains("name not found")),
        "a failed exec said {said:?}"
    );
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.message(), b"exec refused", "the child did not outlive its exec");
}

/// `exec` closes no descriptor the caller opened at 3 or above — a shell's
/// redirections and its `/fd/N` names are the caller's: the child execs
/// `/bin/cat /fd/N` on the file the parent opened before the fork, and the
/// parent reads the file's bytes through the pipe.
#[test]
fn exec_leaves_a_descriptor_at_three_or_above_open() {
    let scratch = support::scratch("exec-fd");
    let file = scratch.join("kept");
    std::fs::write(&file, b"kept through the exec").unwrap();
    let opened = std::fs::File::open(&file).unwrap();
    let fd = opened.as_raw_fd();
    assert!(fd >= 3, "the file's descriptor is {fd}");
    let (mut reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("/bin/cat");
    command.arg(format!("/fd/{fd}")).stdout(writer);
    // SAFETY: one thread; the child execs at once, and the descriptor it
    // names is one the fork copied into it.
    let _pid = unsafe {
        r9::fork(move || {
            let err = command.exec();
            r9::exit(format!("exec: {err}").as_bytes())
        })
    }
    .unwrap();
    let mut said = Vec::new();
    reader.read_to_end(&mut said).unwrap();
    assert_eq!(said, b"kept through the exec", "a descriptor at 3 or above was swept");
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.code(), Some(0), "{:?}", told.message());
    drop(opened);
}

/// A `Command`'s directory is the child's: `exec` applies it in the process
/// the image replaces, and the parent's stays.
#[test]
fn exec_applies_the_command_s_directory_and_leaves_the_parent_s() {
    let before = std::env::current_dir().unwrap();
    let scratch = support::scratch("exec-cwd");
    assert_ne!(scratch.path(), before);
    std::fs::write(scratch.join("hello"), b"in the child's directory").unwrap();
    let (mut reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("/bin/cat");
    command.arg("hello").current_dir(scratch.path()).stdout(writer);
    // SAFETY: one thread; the child execs at once.
    let _pid = unsafe {
        r9::fork(move || {
            let err = command.exec();
            r9::exit(format!("exec: {err}").as_bytes())
        })
    }
    .unwrap();
    let mut said = Vec::new();
    reader.read_to_end(&mut said).unwrap();
    assert_eq!(said, b"in the child's directory", "the child's directory was not applied");
    assert_eq!(std::env::current_dir().unwrap(), before, "the parent's directory moved");
    let told = r9::wait().unwrap().expect("the child's record");
    assert_eq!(told.code(), Some(0), "{:?}", told.message());
}
