#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "r9")]
    if args.first().map(String::as_str) == Some("boot-activate") {
        return supervisor(&args);
    }
    match r9_rebuild::run_cli(&args) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("r9-rebuild: {message}");
            ExitCode::from(1)
        }
    }
}

/// `boot-activate`: the resident supervisor itself, which returns only when
/// it is told to quit, or when the activation stops.  Takes the whole argv,
/// as `run_cli` does.  A stopped activation has said its last line itself
/// (`r9-system: FAIL <hook>`): nothing is printed after it.
#[cfg(target_os = "r9")]
fn supervisor(args: &[String]) -> ExitCode {
    match r9_rebuild::boot_activate(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(r9_rebuild::BootActivateError::Said(_)) => ExitCode::from(1),
        Err(r9_rebuild::BootActivateError::Unsaid(message)) => {
            eprintln!("r9-rebuild: boot-activate: {message}");
            ExitCode::from(1)
        }
    }
}
