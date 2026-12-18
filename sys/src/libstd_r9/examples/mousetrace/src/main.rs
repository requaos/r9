#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> =
        std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let opts = match mousetrace::parse_args(&args) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    let mut file = match std::fs::File::open(&opts.path) {
        Ok(file) => file,
        Err(e) => {
            eprintln!("mousetrace: {}: {e}", opts.path);
            return ExitCode::FAILURE;
        }
    };
    let mut out = io::stdout().lock();
    let result = mousetrace::run(&mut file, &opts, &mut out);
    let _ = out.flush();
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mousetrace: {e}");
            ExitCode::FAILURE
        }
    }
}
