//! `rhello`'s core: what the program prints, what it reads and how it
//! exits — over any reader and any two writers.  Ordinary `std`, and
//! nothing of the process's own is read here: no argument vector, stream
//! or pid, which [`run`] takes instead.  So the host's unit tests below
//! run it over in-memory streams (`cargo xtask test`'s test-user leg),
//! and `main.rs` — the thin shell — hands it the process's own, the same
//! code built for r9 by `cargo xtask std`.
//!
//! A tool with a call r9 alone has (a raw syscall, a control file) keeps
//! that call in a `pal_r9.rs` behind `#[cfg(target_os = "r9")]` and a
//! host adapter in `pal_host.rs`, handed to `run` the way the streams are;
//! `rhello` needs neither, the standard streams being the whole of it.
//!
//! Its lines are what the gate requires:
//!
//!   hello from std on r9: <n> argument(s), pid <pid>
//!   heap works: 100 elements, sum 14950
//!   hashmap works: m[answer] = 42
//!   stderr works too
//!
//! A decimal argument is the exit code — one byte, as an exit code is on
//! every std; a larger or a negative one wraps (`ExitCode`), where the
//! process's own `exit` on r9 spells a code of any size.
//!
//! `read` and `readline` are two more modes (2026-12-01, 09-01's second
//! finding): each reads one line of the console — `read` into a stack
//! buffer through `Read::read`, `readline` through `Read::read_line`, the
//! `BufRead` path — and prints its length and bytes.  Until that day the
//! overlay gave the standard input a buffer of no bytes, and every
//! `BufRead` method saw end of file at once.
//!
//! No argument spells `=`: in Plan 9's rc `=` ends a word, and an unquoted
//! `ab=cd` after a command is a syntax error of the shell's own (the same
//! from `9 rc -Y` on a host) — not the console's doing.  Quote it.

use std::collections::HashMap;
use std::io::BufRead;
use std::process::ExitCode;

/// Why [`run`] stopped: a stream would not give or take its bytes.
#[derive(Debug)]
pub struct ToolError(std::io::Error);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "rhello: {}", self.0)
    }
}

impl std::error::Error for ToolError {}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        Self(error)
    }
}

/// `rhello` over `args` (the command line without the program's name) and
/// `pid` (what it says of itself): its lines to `stdout` and `stderr`, in
/// a `read` or `readline` mode its one read of `input`, and its exit.
pub fn run<R: BufRead, W: std::io::Write, E: std::io::Write>(
    args: &[String],
    pid: u32,
    mut input: R,
    mut stdout: W,
    mut stderr: E,
) -> Result<ExitCode, ToolError> {
    // The exit code: the last argument that is a decimal.
    let mut code: Option<i32> = None;
    for a in args {
        if let Ok(c) = a.parse::<i32>() {
            code = Some(c);
        }
    }
    writeln!(stdout, "hello from std on r9: {} argument(s), pid {}", args.len() + 1, pid)?;
    let mut v: Vec<u64> = (0..100u64).collect();
    v.iter_mut().for_each(|x| *x = x.wrapping_mul(3).wrapping_add(1));
    let sum: u64 = v.iter().sum();
    writeln!(stdout, "heap works: {} elements, sum {sum}", v.len())?;
    let mut m: HashMap<&str, u32> = HashMap::new();
    m.insert("answer", 42);
    writeln!(stdout, "hashmap works: m[answer] = {}", m["answer"])?;
    writeln!(stderr, "stderr works too")?;
    for mode in ["read", "readline"] {
        if args.iter().any(|a| a == mode) {
            let mut buf = [0u8; 64];
            let mut line = String::new();
            let n =
                if mode == "read" { input.read(&mut buf)? } else { input.read_line(&mut line)? };
            let bytes: &[u8] = if mode == "read" { &buf[..n] } else { line.as_bytes() };
            writeln!(stdout, "{mode}: {n} bytes: {:02x?}", bytes)?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    Ok(code.map(|c| ExitCode::from(c as u8)).unwrap_or(ExitCode::SUCCESS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Write};

    const PID: u32 = 4242;

    /// The first three of the gate's lines, as `run` says them at this pid.
    const GREETING: &str = "hello from std on r9: 1 argument(s), pid 4242\nheap works: 100 elements, sum 14950\nhashmap works: m[answer] = 42\n";

    /// The same with a mode's name for its one argument.
    const GREETING_MODE: &str = "hello from std on r9: 2 argument(s), pid 4242\nheap works: 100 elements, sum 14950\nhashmap works: m[answer] = 42\n";

    /// `run` over in-memory streams: the exit code, stdout and stderr.
    fn call(args: &[&str], input: &str) -> (ExitCode, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run(&args, PID, input.as_bytes(), &mut stdout, &mut stderr)
            .expect("in-memory streams do not fail");
        (code, String::from_utf8(stdout).unwrap(), String::from_utf8(stderr).unwrap())
    }

    /// With no argument: the gate's three lines on stdout, the fourth on
    /// stderr, and success.
    #[test]
    fn no_argument_prints_the_gates_lines_and_exits_zero() {
        let (code, stdout, stderr) = call(&[], "");
        assert_eq!(stdout, GREETING);
        assert_eq!(stderr, "stderr works too\n");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// Every argument is counted, the program's own included — and nothing
    /// else changes.
    #[test]
    fn every_argument_is_counted_with_the_program() {
        let (_, stdout, _) = call(&["extra"], "");
        assert!(stdout.starts_with("hello from std on r9: 2 argument(s), pid 4242\n"), "{stdout}");
        assert!(stdout.ends_with("hashmap works: m[answer] = 42\n"), "{stdout}");
    }

    /// A decimal argument is the exit code; of several, the last.
    #[test]
    fn a_decimal_argument_is_the_exit_code_and_the_last_one_wins() {
        assert_eq!(call(&["7"], "").0, ExitCode::from(7u8));
        assert_eq!(call(&["1", "x", "3"], "").0, ExitCode::from(3u8));
        assert_eq!(call(&["x", "y"], "").0, ExitCode::SUCCESS);
        assert_eq!(call(&["0"], "").0, ExitCode::SUCCESS);
    }

    /// `read` takes what one `Read::read` gives and prints the length and
    /// the bytes.
    #[test]
    fn read_prints_what_one_read_gives() {
        let (code, stdout, _) = call(&["read"], "abc\n");
        assert_eq!(stdout, format!("{GREETING_MODE}read: 4 bytes: [61, 62, 63, 0a]\n"));
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// No more than its buffer holds.
    #[test]
    fn read_takes_no_more_than_its_buffer() {
        let line = format!("{}\n", "x".repeat(70));
        let (_, stdout, _) = call(&["read"], &line);
        assert_eq!(
            stdout,
            format!("{GREETING_MODE}read: 64 bytes: [{}]\n", vec!["78"; 64].join(", "))
        );
    }

    /// `readline` reads one line whole, through `BufRead`.
    #[test]
    fn readline_prints_the_first_line() {
        let (code, stdout, _) = call(&["readline"], "first\nsecond\n");
        assert_eq!(stdout, format!("{GREETING_MODE}readline: 6 bytes: [66, 69, 72, 73, 74, 0a]\n"));
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// Of the two modes named together, `read` goes first.
    #[test]
    fn read_comes_before_readline() {
        let (_, stdout, _) = call(&["readline", "read"], "ab\n");
        assert!(stdout.ends_with("read: 3 bytes: [61, 62, 0a]\n"), "{stdout}");
    }

    /// A stream that fails is the error, not a panic.
    #[test]
    fn a_failed_stream_is_the_error() {
        struct Shut;
        impl Write for Shut {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "shut"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = run(&[], PID, "".as_bytes(), Shut, Vec::new()).expect_err("stdout is shut");
        assert_eq!(error.to_string(), "rhello: shut");
    }
}
