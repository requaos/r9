//! `/amd64/init` for the substrate image: the process's own entry, its
//! streams and its exit; the probe is `substrateinit::run`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = io::stdout().lock();
    let result = substrateinit::run(&args, &mut stdout);
    let _ = stdout.flush();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(status) => fail(&status),
    }
}

#[cfg(target_os = "r9")]
fn fail(status: &str) -> ExitCode {
    std::os::r9::exit(status.as_bytes())
}

#[cfg(not(target_os = "r9"))]
fn fail(_status: &str) -> ExitCode {
    ExitCode::FAILURE
}
