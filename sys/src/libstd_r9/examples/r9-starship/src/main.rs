#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::Write;
use std::process::ExitCode;

use r9_starship::{CliCommand, StdConfigEnv, daemon, modules::StdPromptEnv, parse_cli};

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = r9_9p::postmount::split_child(&raw_args);

    if let Some(child) = child {
        return match daemon::serve_child_daemon(&child, args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("r9-starship: {error}");
                ExitCode::from(1)
            }
        };
    }

    if let Ok(CliCommand::Daemon { .. }) = parse_cli(args) {
        return match daemon::post_daemon(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("r9-starship: {error}");
                ExitCode::from(1)
            }
        };
    }

    match r9_starship::run_cli_with(args, &StdConfigEnv, &StdPromptEnv) {
        Ok(bytes) => {
            let mut stdout = std::io::stdout();
            if stdout.write_all(&bytes).is_ok() && stdout.flush().is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("r9-starship: {error}");
            ExitCode::from(1)
        }
    }
}
