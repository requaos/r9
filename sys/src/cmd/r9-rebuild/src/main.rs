#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match r9_rebuild::run_cli(&args, &r9_nixcfg::StdFsLoader) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("r9-rebuild: {message}");
            ExitCode::FAILURE
        }
    }
}
