//! `proctest` — `std::process`, `std::env`, pipes and stdio (plan 09-11,
//! STD-05), the std gate's process leg.
//!
//! Every check is a step in one sequence and names itself:
//! `proctest: ok <name>`.  The first failure ends the program —
//! `proctest: FAIL <name>: <what>`, exit 1 — and `proctest: PASS <n>
//! checks` is the last line.
//!
//! The program is its own child: run as `proctest --child <mode> …` it
//! does one mode's work and exits with that mode's code, and the parent
//! spawns it by the name it was exec'd under.  A Rust process spells its
//! code in its exit message (D-06): the parent reads 7 back where the
//! child said 7.
//!
//! What is checked:
//!
//!   * a child spawned with every stream piped, an environment variable
//!     set and one removed, and a directory of its own: its arguments,
//!     environment and directory are what the parent asked for, its three
//!     streams cross the pipes both ways, its code is 7 — and the parent's
//!     environment and directory are the parent's still;
//!   * a child that inherits the streams writes to the console;
//!   * `env_clear()`: the child's environment is what the parent set and
//!     nothing else;
//!   * two children waited in the order opposite to their exit: each
//!     waiter gets its own child's record — `await(2)` hands over any
//!     child's;
//!   * `try_wait` sees a live child, and a kill ends one that is running
//!     with the note as its exit; the status once read is the one
//!     answered again, and a child that went by itself is nothing to
//!     kill;
//!   * a kill posted at once after the spawn is the child's end every
//!     time (the kernel half of this plan: the exec's note reset before
//!     its close-on-exec sweep);
//!   * a child born with descriptors 0, 1 and 2 alone spawns a child of
//!     its own: what the grandchild wrote comes up through it, and the
//!     code two forks down is its own;
//!   * a status's message reaches a file: a program that prints its
//!     child's status, spawned with each stream a file, leaves the line
//!     in each — for a message that is no code, a killed child's, too;
//!   * a program that is not there, and a directory that is not there,
//!     fail the spawn itself — with the kernel's "does not exist" a
//!     `NotFound`;
//!   * a child keeps no pipe end but its own: one spawned behind another
//!     does not hold that one's output open;
//!   * `output()` drains two pipes at once: 200 KiB on each, written
//!     alternately;
//!   * `io::pipe()` carries its bytes, past the kernel's 4 KiB queue;
//!   * `std::env` is `/env`: a variable set is the file, and removed is
//!     gone; a key with a slash is no variable;
//!   * `current_exe()` is the name the exec took (`argv[0]`).

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The child mode `sleep` lasts: longer than a kill must take.
const SLEEP_MS: u64 = 3000;

/// The kill must answer well inside the sleeper's length.
const KILL_BUDGET: Duration = Duration::from_millis(1500);

/// What the flood child writes on each stream: far past a pipe's 4 KiB.
const FLOOD: usize = 200 * 1024;

/// What the pipe round trip carries through a reading thread.
const THROUGH: usize = 64 * 1024;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--child") {
        let mode = args.get(2).map(String::as_str).unwrap_or("");
        std::process::exit(child(mode, &args[3..]));
    }

    println!("proctest: processes, the environment and pipes");
    let checks: &[(&str, fn() -> R)] = &[
        ("spawn-piped", spawn_piped),
        ("spawn-inherits-stdio", spawn_inherits_stdio),
        ("env-clear", env_clear),
        ("two-children-reverse-order", two_children_reverse_order),
        ("try-wait-and-kill", try_wait_and_kill),
        ("kill-at-once", kill_at_once),
        ("grandchild", grandchild),
        ("status-to-a-file", status_to_a_file),
        ("spawn-missing", spawn_missing),
        ("spawn-bad-dir", spawn_bad_dir),
        ("no-sibling-pipe-leak", no_sibling_pipe_leak),
        ("flood-two-pipes", flood_two_pipes),
        ("pipe-roundtrip", pipe_roundtrip),
        ("env-roundtrip", env_roundtrip),
        ("env-refuses-slash", env_refuses_slash),
        ("current-exe-is-argv0", current_exe_is_argv0),
    ];
    let mut passed = 0;
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("proctest: ok {name}"),
            Err(what) => {
                println!("proctest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
        passed += 1;
    }
    println!("proctest: PASS {passed} checks");
}

// ---------------------------------------------------------------------------
// The child
// ---------------------------------------------------------------------------

/// One mode's work, as the child of a spawn; its exit code.
fn child(mode: &str, args: &[String]) -> i32 {
    match mode {
        // The streams, the arguments, the environment and the directory,
        // each named on the stream it belongs to.
        "echo" => {
            println!("child: stdout: args {}", args.join(" | "));
            println!(
                "child: stdout: env R9TEST={}",
                env::var("R9TEST").unwrap_or_else(|_| "<absent>".into())
            );
            println!(
                "child: stdout: R9GONE {}",
                if env::var_os("R9GONE").is_some() { "present" } else { "absent" }
            );
            println!(
                "child: stdout: cwd {}",
                env::current_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|e| format!("<{e}>"))
            );
            eprintln!("child: stderr: here");
            let mut line = String::new();
            let mut input = std::io::stdin().lock();
            loop {
                line.clear();
                match input.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let text = line.trim_end_matches('\n');
                        println!("child: echo: {text}");
                    }
                    Err(e) => {
                        eprintln!("child: stdin: {e}");
                        return 9;
                    }
                }
            }
            7
        }
        "say" => {
            println!("proctest: the child wrote this on the console it inherited");
            0
        }
        "count" => {
            let vars: Vec<String> = env::vars_os()
                .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
                .collect();
            println!("child: vars {}: {}", vars.len(), vars.join(" "));
            0
        }
        "quick" => args.first().and_then(|a| a.parse::<i32>().ok()).unwrap_or(8),
        "hold" => {
            // It ends when its input does: until then every descriptor it
            // was born to is open.
            let mut sink = Vec::new();
            let _ = std::io::stdin().lock().read_to_end(&mut sink);
            0
        }
        // Says it is asleep first: the parent's kill is posted once that
        // line is read (`try_wait_and_kill`).
        "sleep" => {
            eprintln!("asleep");
            thread::sleep(Duration::from_millis(SLEEP_MS));
            0
        }
        // A child's own child.  This process was born with descriptors 0,
        // 1 and 2 alone; it spawns `--child <mode> …` as the program above
        // it spawns one, waits, passes its child's streams up, writes one
        // line on each of its own — its child's status, as `Display`
        // writes it — and ends with its child's code (a status that is no
        // code ends it with 0).  `of killed` is the sleeper, killed once
        // it says it is asleep.
        "of" => {
            let Some((mode, rest)) = args.split_first() else {
                eprintln!("proctest: `of` wants the mode of the child it spawns");
                return 8;
            };
            let killed = mode == "killed";
            let mut cmd = match child_cmd(if killed { "sleep" } else { mode.as_str() }) {
                Ok(cmd) => cmd,
                Err(e) => {
                    eprintln!("proctest: {e}");
                    return 9;
                }
            };
            let mut child = match cmd
                .args(rest)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(child) => child,
                Err(e) => {
                    eprintln!("proctest: a child of a child did not spawn: {e}");
                    return 9;
                }
            };
            let waited = if killed {
                match asleep_line(child.stderr.take().expect("the sleeper's stderr is piped")) {
                    Ok(()) => child.kill().and_then(|_| child.wait()),
                    Err(what) => {
                        eprintln!("proctest: {what}");
                        std::process::exit(9);
                    }
                }
            } else {
                let stdout = child.stdout.take().expect("the child's stdout is piped");
                let stderr = child.stderr.take().expect("the child's stderr is piped");
                match read_text(stdout) {
                    Ok(text) => print!("{text}"),
                    Err(what) => eprintln!("proctest: {what}"),
                }
                match read_text(stderr) {
                    Ok(text) => eprint!("{text}"),
                    Err(what) => eprintln!("proctest: {what}"),
                }
                child.wait()
            };
            let status = waited.unwrap_or_else(|e| {
                eprintln!("proctest: a child of a child was not waited for: {e}");
                std::process::exit(9);
            });
            println!("status: {status}");
            eprintln!("status on stderr: {status}");
            status.code().unwrap_or(0)
        }
        // Alternating 4 KiB on the two streams: one reader at a time
        // would wait on a full pipe for ever.
        "flood" => {
            let page = [b'f'; 4096];
            let mut out = std::io::stdout().lock();
            for _ in 0..(FLOOD / page.len()) {
                if out.write_all(&page).and_then(|_| out.flush()).is_err() {
                    return 9;
                }
                if std::io::stderr().write_all(&page).is_err() {
                    return 9;
                }
            }
            0
        }
        _ => {
            eprintln!("proctest: no child mode {mode:?}");
            8
        }
    }
}

// ---------------------------------------------------------------------------
// The parent's checks
// ---------------------------------------------------------------------------

/// The program as it was exec'd: what a child is spawned by.
fn exe() -> Result<PathBuf, String> {
    env::current_exe().map_err(|e| format!("current_exe: {e}"))
}

/// A command running this program in one child mode.
fn child_cmd(mode: &str) -> Result<Command, String> {
    let mut cmd = Command::new(exe()?);
    cmd.arg("--child").arg(mode);
    Ok(cmd)
}

/// A stream read to its end as text.
fn read_text(mut stream: impl Read) -> Result<String, String> {
    let mut text = String::new();
    stream.read_to_string(&mut text).map_err(|e| format!("reading a stream: {e}"))?;
    Ok(text)
}

/// The sleeper's first line on its stderr, read a byte at a time; `Err`
/// when it is not `asleep`.
fn asleep_line(mut stderr: impl Read) -> R {
    let mut line = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        stderr.read_exact(&mut byte).map_err(|e| format!("the sleeper's first line: {e}"))?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&line).trim().to_string();
    if line != "asleep" {
        return Err(format!("the sleeper said {line:?} first, wanted `asleep`"));
    }
    Ok(())
}

/// A spawn with every stream piped, a variable set and one removed, and a
/// directory of its own; the parent's environment and directory
/// unchanged.
fn spawn_piped() -> R {
    let mut cmd = child_cmd("echo")?;
    // SAFETY: no other thread exists yet — the environment is this
    // thread's alone (the audit the signature asks for).
    unsafe { env::set_var("R9GONE", "the parent's") };
    let before = (env::var_os("R9GONE"), env::var_os("R9TEST"), env::current_dir().ok());
    // What the child's directory is called is the kernel's to say: the
    // parent asks for the same name the same way.
    let tmp = std::fs::canonicalize("/tmp").map_err(|e| format!("canonicalize /tmp: {e}"))?;
    cmd.arg("one")
        .arg("two two")
        .env("R9TEST", "from the parent")
        .env_remove("R9GONE")
        .current_dir("/tmp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
    let mut stdin = child.stdin.take().expect("the child's stdin");
    stdin
        .write_all(b"line one\nline two\n")
        .map_err(|e| format!("writing the child's stdin: {e}"))?;
    drop(stdin);
    // Little enough to sit in two pipes: one stream, then the other.
    let out = read_text(child.stdout.take().expect("the child's stdout"))?;
    let err = read_text(child.stderr.take().expect("the child's stderr"))?;
    let status = child.wait().map_err(|e| format!("wait: {e}"))?;

    let want = format!(
        "child: stdout: args one | two two\n\
         child: stdout: env R9TEST=from the parent\n\
         child: stdout: R9GONE absent\n\
         child: stdout: cwd {}\n\
         child: echo: line one\n\
         child: echo: line two\n",
        tmp.display()
    );
    if out != want {
        return Err(format!("the child's stdout:\n{out}\nwanted:\n{want}"));
    }
    if err != "child: stderr: here\n" {
        return Err(format!("the child's stderr: {err:?}"));
    }
    if status.code() != Some(7) {
        return Err(format!("the child's exit: {status:?}, wanted code 7"));
    }
    let after = (env::var_os("R9GONE"), env::var_os("R9TEST"), env::current_dir().ok());
    if after != before {
        return Err(format!("the parent's own after the spawn: {after:?}, was {before:?}"));
    }
    Ok(())
}

/// A child that inherits the streams: its line is on the console, and
/// its status is a success.
fn spawn_inherits_stdio() -> R {
    let status = child_cmd("say")?.status().map_err(|e| format!("status: {e}"))?;
    if !status.success() {
        return Err(format!("the child's exit: {status:?}"));
    }
    Ok(())
}

/// `env_clear()`: the child has what the parent set, and nothing else.
fn env_clear() -> R {
    let out = child_cmd("count")?
        .env_clear()
        .env("ONLY", "1")
        .output()
        .map_err(|e| format!("output: {e}"))?;
    let out = String::from_utf8(out.stdout).map_err(|e| format!("the child's stdout: {e}"))?;
    let line = out.lines().find(|l| l.starts_with("child: vars ")).unwrap_or("");
    if line != "child: vars 1: ONLY=1" {
        return Err(format!("the child's environment: {line:?}"));
    }
    Ok(())
}

/// Two children, waited in the order opposite to their exit.
fn two_children_reverse_order() -> R {
    let spawn = |code: &str| -> Result<std::process::Child, String> {
        child_cmd("quick")?
            .arg(code)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn {code}: {e}"))
    };
    let mut first = spawn("1")?;
    // The first has gone before the second is asked for: its record is
    // the kernel's to keep until a waiter takes it.
    thread::sleep(Duration::from_millis(200));
    let mut second = spawn("2")?;
    let got_second = second.wait().map_err(|e| format!("wait 2: {e}"))?;
    let got_first = first.wait().map_err(|e| format!("wait 1: {e}"))?;
    if (got_second.code(), got_first.code()) != (Some(2), Some(1)) {
        return Err(format!("waited 2 then 1 and read {got_second:?} then {got_first:?}"));
    }
    Ok(())
}

/// `try_wait` sees a live child, and a kill ends one that is running:
/// the sleeper says so on its stderr before it sleeps, and the kill is
/// posted once that line is read.  It ends with the note's text as its
/// exit, in no time against the sleeper's length; the status once read is
/// the one answered again; a kill after the wait is nothing to do.
///
/// A kill posted at once after the spawn is the next check's
/// (`kill_at_once`): the kernel resets its notes before its close-on-exec
/// sweep, so the note is the new image's or its death.
fn try_wait_and_kill() -> R {
    let mut child = child_cmd("sleep")?
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    asleep_line(child.stderr.take().expect("the sleeper's stderr is piped"))?;
    if let Some(status) = child.try_wait().map_err(|e| format!("try_wait: {e}"))? {
        return Err(format!("the sleeper had gone: {status:?}"));
    }
    child.kill().map_err(|e| format!("kill: {e}"))?;
    let started = Instant::now();
    let status = child.wait().map_err(|e| format!("wait after kill: {e}"))?;
    let took = started.elapsed();
    if took > KILL_BUDGET {
        return Err(format!("the kill took {took:?}, more than the {KILL_BUDGET:?} allowed"));
    }
    if status.success() {
        return Err(format!("a killed child's exit is a success: {status:?}"));
    }
    if format!("{status}") != "exit message: kill" {
        return Err(format!(
            "a killed child's exit does not name the kill: `{status}` ({status:?})"
        ));
    }
    let again = child.try_wait().map_err(|e| format!("try_wait after wait: {e}"))?;
    if again != Some(status) {
        return Err(format!("try_wait after the wait answered {again:?}, the wait {status:?}"));
    }
    child.kill().map_err(|e| format!("kill after the wait: {e}"))?;
    // A child that went by itself is nothing to kill either: one that
    // has exited — its record taken, and not read here — answers so.
    let mut gone = child_cmd("quick")?
        .arg("0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn of the child that goes by itself: {e}"))?;
    thread::sleep(Duration::from_millis(200));
    gone.kill().map_err(|e| format!("kill of a child that went by itself: {e}"))?;
    let its = gone.wait().map_err(|e| format!("wait of the child that went by itself: {e}"))?;
    if its.code() != Some(0) {
        return Err(format!("the child that went by itself exited {its:?}, wanted the code 0"));
    }
    println!(
        "proctest: measured kill to wait {} ms; the killed child's exit {status:?}, `{status}`",
        took.as_millis()
    );
    Ok(())
}

/// A kill posted at once after the spawn ends the child — the kernel
/// half of plan 09-11: the exec resets its note machinery before its
/// close-on-exec sweep, so the note is not dropped with the old image's
/// (after the sweep, 23 of 40 posted at once were).  The child never
/// gets to sleep its length: twenty kills, each the child's end within
/// the kill's budget.
fn kill_at_once() -> R {
    const ROUNDS: u32 = 20;
    let mut longest = Duration::ZERO;
    for _ in 0..ROUNDS {
        let mut child = child_cmd("sleep")?
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn: {e}"))?;
        child.kill().map_err(|e| format!("kill at once: {e}"))?;
        let started = Instant::now();
        let status = child.wait().map_err(|e| format!("wait after the kill at once: {e}"))?;
        let took = started.elapsed();
        if format!("{status}") != "exit message: kill" {
            return Err(format!(
                "a kill posted at once was not the child's end: `{status}` ({status:?}) after {took:?}"
            ));
        }
        longest = longest.max(took);
    }
    if longest > KILL_BUDGET {
        return Err(format!(
            "the longest of {ROUNDS} kills at once took {longest:?}, more than the {KILL_BUDGET:?} allowed"
        ));
    }
    println!(
        "proctest: measured {ROUNDS} kills posted at once, the longest to the wait {} ms",
        longest.as_millis()
    );
    Ok(())
}

/// A child born with descriptors 0, 1 and 2 alone spawns a child of its
/// own: what the grandchild wrote comes up through it, the line it adds
/// is its child's status as `Display` writes it, and the code two forks
/// down is its own.
fn grandchild() -> R {
    let of = |args: &[&str]| -> Result<std::process::Output, String> {
        child_cmd("of")?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("spawn a child that spawns a child: {e}"))
    };
    let said = of(&["say"])?;
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    let wanted =
        "proctest: the child wrote this on the console it inherited\nstatus: exit status: 0\n";
    if !said.status.success() || text != wanted {
        return Err(format!(
            "a child of a child wrote {text:?}, the child of it exiting {}",
            said.status
        ));
    }
    let said = of(&["quick", "7"])?;
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    if (said.status.code(), text.as_str()) != (Some(7), "status: exit status: 7\n") {
        return Err(format!("a grandchild's 7 came up as `{}` over {text:?}", said.status));
    }
    println!("proctest: measured a grandchild's line and its code come up through its parent");
    Ok(())
}

/// A status's message reaches a file.  A program that prints its child's
/// status is spawned with each of its streams a file of its own, and each
/// file holds its line: for a code, and for a message that is no code —
/// a killed child's.
fn status_to_a_file() -> R {
    const OUT: &str = "/tmp/proctest-status-out";
    const ERR: &str = "/tmp/proctest-status-err";
    // One run: the program with each stream a fresh file, and the files
    // read back.
    let run = |args: &[&str]| -> Result<(ExitStatus, String, String), String> {
        let out = File::create(OUT).map_err(|e| format!("create {OUT}: {e}"))?;
        let err = File::create(ERR).map_err(|e| format!("create {ERR}: {e}"))?;
        let status = child_cmd("of")?
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .status()
            .map_err(|e| format!("spawn with the streams as files: {e}"))?;
        let out = fs::read_to_string(OUT).map_err(|e| format!("read {OUT} back: {e}"))?;
        let err = fs::read_to_string(ERR).map_err(|e| format!("read {ERR} back: {e}"))?;
        Ok((status, out, err))
    };
    let (status, out, err) = run(&["killed"])?;
    let killed = ("status: exit message: kill\n", "status on stderr: exit message: kill\n");
    if !status.success() || (out.as_str(), err.as_str()) != killed {
        return Err(format!(
            "a killed child's status reached the files as {out:?} and {err:?}, the program exiting {status}"
        ));
    }
    let (status, out, err) = run(&["quick", "7"])?;
    let seven = ("status: exit status: 7\n", "status on stderr: exit status: 7\n");
    if (status.code(), out.as_str(), err.as_str()) != (Some(7), seven.0, seven.1) {
        return Err(format!(
            "a child's 7 reached the files as {out:?} and {err:?}, the program exiting {status}"
        ));
    }
    for path in [OUT, ERR] {
        let _ = fs::remove_file(path);
    }
    println!(
        "proctest: measured a status's line in a file: {} and {}",
        killed.0.trim(),
        killed.1.trim()
    );
    Ok(())
}

/// A program that is not there fails the spawn, as `NotFound`.
fn spawn_missing() -> R {
    let err = Command::new("/bin/no-such-progtest")
        .output()
        .err()
        .expect("a program that is not there spawns");
    if err.kind() != ErrorKind::NotFound {
        return Err(format!("the spawn failed as {err:?}, wanted NotFound"));
    }
    println!("proctest: measured a missing program spawns as {err}");
    Ok(())
}

/// A directory that is not there fails the spawn.
fn spawn_bad_dir() -> R {
    let mut cmd = child_cmd("say")?;
    let err = cmd
        .current_dir("/no/such/dir/proctest")
        .output()
        .err()
        .expect("a directory that is not there spawns");
    println!("proctest: measured a missing directory spawns as {err:?}");
    Ok(())
}

/// A child keeps no pipe end but its own: one spawned while another's
/// pipe stood does not hold that one's output open.
fn no_sibling_pipe_leak() -> R {
    let mut quick = child_cmd("quick")?
        .arg("0")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn the quick one: {e}"))?;
    // The holder is born with every descriptor the parent had, the quick
    // one's output among them, and gives up none of its own will.
    let mut holder = child_cmd("hold")?
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn the holder: {e}"))?;
    // Ends at once only if the holder let the quick one's pipe go.
    let mut out = Vec::new();
    quick
        .stdout
        .take()
        .expect("the quick one's stdout")
        .read_to_end(&mut out)
        .map_err(|e| format!("the quick one's output: {e}"))?;
    let status = quick.wait().map_err(|e| format!("wait the quick one: {e}"))?;
    if status.code() != Some(0) {
        return Err(format!("the quick one's exit: {status:?}"));
    }
    drop(holder.stdin.take());
    let status = holder.wait().map_err(|e| format!("wait the holder: {e}"))?;
    if status.code() != Some(0) {
        return Err(format!("the holder's exit: {status:?}"));
    }
    Ok(())
}

/// `output()` drains two pipes at once.
fn flood_two_pipes() -> R {
    let out = child_cmd("flood")?.output().map_err(|e| format!("output: {e}"))?;
    if !out.status.success() {
        return Err(format!("the flood child's exit: {:?}", out.status));
    }
    if out.stdout.len() != FLOOD || out.stderr.len() != FLOOD {
        return Err(format!(
            "read {} of {} on stdout and {} on stderr",
            out.stdout.len(),
            FLOOD,
            out.stderr.len()
        ));
    }
    if out.stdout.iter().any(|&b| b != b'f') || out.stderr.iter().any(|&b| b != b'f') {
        return Err("a byte is not the flood's".into());
    }
    Ok(())
}

/// `io::pipe()`: its bytes both ways, and more than the kernel's queue
/// holds through a reading thread.
fn pipe_roundtrip() -> R {
    let (mut reader, mut writer) = std::io::pipe().map_err(|e| format!("io::pipe: {e}"))?;
    let reader = thread::spawn(move || {
        let mut sink = Vec::new();
        reader.read_to_end(&mut sink).map(|_| sink).map_err(|e| e.to_string())
    });
    let bytes: Vec<u8> = (0..THROUGH).map(|i| (i % 251) as u8).collect();
    writer.write_all(&bytes).map_err(|e| format!("writing the pipe: {e}"))?;
    drop(writer);
    let read = reader
        .join()
        .map_err(|_| "the reader thread panicked".to_string())?
        .map_err(|e| format!("reading the pipe: {e}"))?;
    if read != bytes {
        return Err(format!("read {} of {} bytes back", read.len(), THROUGH));
    }
    Ok(())
}

/// `std::env` is `/env`: a variable set is the file, and removed is gone.
fn env_roundtrip() -> R {
    // SAFETY: no other thread exists — the environment is this thread's
    // alone (the reader of the last check's pipe is joined).
    unsafe { env::set_var("R9TEST", "a b c") };
    let got = env::var_os("R9TEST");
    if got != Some(OsString::from("a b c")) {
        return Err(format!("read {got:?} after the set"));
    }
    let file = std::fs::read("/env/R9TEST").map_err(|e| format!("reading /env/R9TEST: {e}"))?;
    if file != b"a b c" {
        return Err(format!("the file holds {file:?}"));
    }
    let listed =
        env::vars_os().any(|(k, v)| (k, v) == (OsString::from("R9TEST"), OsString::from("a b c")));
    if !listed {
        return Err("vars_os does not list R9TEST".into());
    }
    // SAFETY: as above.
    unsafe { env::remove_var("R9TEST") };
    if env::var_os("R9TEST").is_some() {
        return Err("R9TEST is there after the remove".into());
    }
    if std::fs::read("/env/R9TEST").is_ok() {
        return Err("/env/R9TEST is there after the remove".into());
    }
    Ok(())
}

/// A key with a slash names no variable, and no spawn carries one.
fn env_refuses_slash() -> R {
    if env::var_os("no/such/key").is_some() {
        return Err("a key with a slash is a variable".into());
    }
    let mut cmd = child_cmd("say")?;
    cmd.env("no/such/key", "x");
    if cmd.output().is_ok() {
        return Err("a spawn carried a key with a slash".into());
    }
    Ok(())
}

/// `current_exe()` is the name the exec took.
fn current_exe_is_argv0() -> R {
    let argv0 = env::args().next().expect("argv[0]");
    let got = exe()?;
    if got != PathBuf::from(&argv0) {
        return Err(format!("current_exe is {}, argv[0] is {argv0}", got.display()));
    }
    Ok(())
}
