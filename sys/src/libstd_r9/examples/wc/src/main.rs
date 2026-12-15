//! `wc` — Plan 9's word count in Rust for r9: the thin shell over its core
//! (`lib.rs`, which counts, reports and parses — and holds the unit tests
//! the host runs).  Here only the process's own is read: the arguments,
//! the standard input, the files and the two output streams, handed to
//! `wc::run`; the files come through the one [`wc::Files`], since the
//! core opens nothing of its own.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

/// The process's own files.
struct TheFiles;

impl wc::Files for TheFiles {
    fn open(&mut self, name: &str) -> io::Result<Box<dyn BufRead>> {
        Ok(Box::new(io::BufReader::new(std::fs::File::open(name)?)))
    }
}

fn main() -> ExitCode {
    let args: Vec<String> =
        std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let mut stderr = std::io::stderr().lock();
    match wc::run(&args, io::stdin().lock(), &mut TheFiles, io::stdout().lock(), &mut stderr) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            ExitCode::FAILURE
        }
    }
}
