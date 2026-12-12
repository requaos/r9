//! `init` — the first process, in safe Rust.
//!
//! As PID 1 it sets its priority, fills `#e`, builds the namespace from
//! `/lib/namespace`, runs `/rc/bin/cpurc` on a cpu, and then starts
//! `/bin/rc` forever.  A trailing command is that first rc's `-c`.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match init::parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("init: {error}");
            eprintln!("usage: init [-cmt] [command]");
            return ExitCode::from(2);
        }
    };
    let mut ops = init::SystemOps;
    let _ = init::init_system(&mut ops, &options);
    init::cpu_start(&mut ops, &options);
    init::serve(&mut ops, &options, usize::MAX);
    ExitCode::SUCCESS
}
