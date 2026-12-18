//! `exportfs` entry point: the conversation is fd 0, read and written
//! (Harvey writes its replies to fd 0 and dups 0 onto 1).

#![deny(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{Read, Write};
use std::process::ExitCode;

fn conversation() -> (Box<dyn Read + Send>, Box<dyn Write + Send>) {
    #[cfg(target_os = "r9")]
    if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open("#d/0")
        && let Ok(w) = f.try_clone()
    {
        return (Box::new(f), Box::new(w));
    }
    (Box::new(std::io::stdin()), Box::new(std::io::stdout()))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stderr = std::io::stderr();
    let opts = match exportfs::parse(&args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(stderr, "exportfs: {e}");
            return ExitCode::from(1);
        }
    };
    let (rd, wr) = conversation();
    match exportfs::run(&opts, rd, wr) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(stderr, "exportfs: {e}");
            ExitCode::from(1)
        }
    }
}
