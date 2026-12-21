#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let explicit_ui = args.iter().any(|arg| arg == "--tui" || arg == "--gui");
    let noninteractive = args.iter().any(|arg| {
        matches!(arg.as_str(), "--dry-run" | "--non-interactive" | "--help" | "-h")
    });
    if !explicit_ui && !noninteractive {
        if inst::gui::display_available() {
            args.push(String::from("--gui"));
        } else {
            args.push(String::from("--tui"));
        }
    }
    match inst::run(&args) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("inst: {message}");
            ExitCode::from(1)
        }
    }
}
