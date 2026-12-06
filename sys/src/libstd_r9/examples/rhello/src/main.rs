//! `rhello` — the first program written with ordinary `std` for r9, and
//! the std gate's workload: the thin shell over its core.  The core
//! (`lib.rs`) says what the program prints, reads and how it exits over
//! any streams — and holds the unit tests the host runs; here only the
//! process's own is read, its arguments, its pid and its three streams,
//! and handed to `rhello::run`.

use std::io::{BufRead, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stderr = std::io::stderr().lock();
    match rhello::run(
        &args,
        std::process::id(),
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        &mut stderr,
    ) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            ExitCode::FAILURE
        }
    }
}
