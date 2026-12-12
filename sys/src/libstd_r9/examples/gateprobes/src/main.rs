//! `gateprobes` — the multi-call entry point.
//!
//! The only `unsafe` in the crate is [`arch_probe`]'s FP/SIMD
//! save/restore; the probe library itself says
//! `#![forbid(unsafe_code)]`.

#![deny(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

mod arch_probe;

use gateprobes::args::{Invocation, parse};

fn main() -> ExitCode {
    let backend = arch_probe::Backend::new();
    let argv: Vec<String> = std::env::args().collect();
    match parse(&argv) {
        Invocation::List => {
            for probe in gateprobes::PROBES {
                println!("{probe}");
            }
            ExitCode::SUCCESS
        }
        Invocation::Run { probe, args } => {
            let mut stdout = io::stdout().lock();
            let result = gateprobes::run(&probe, &args, &mut stdout, &backend, backend.entry());
            let _ = stdout.flush();
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(status) => fail(&status),
            }
        }
        Invocation::Usage => {
            eprintln!("usage: gateprobes <probe> [argument ...]");
            eprintln!("probes: {}", gateprobes::PROBES.join(" "));
            ExitCode::from(2)
        }
        Invocation::Unknown(other) => {
            eprintln!("gateprobes: unknown probe {other}");
            ExitCode::from(2)
        }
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
