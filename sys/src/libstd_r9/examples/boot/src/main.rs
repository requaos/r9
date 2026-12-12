//! `boot` — mount the bootfs, set the time, and exec init.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match boot::parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("boot: {error}");
            eprintln!("usage: boot [-kmf] [method[!rootspec]]");
            return ExitCode::from(2);
        }
    };
    let mut ops = boot::SystemBoot;
    match boot::boot(&mut ops, &options) {
        Ok(plan) => {
            let _ = plan;
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("boot: {error}");
            ExitCode::FAILURE
        }
    }
}
