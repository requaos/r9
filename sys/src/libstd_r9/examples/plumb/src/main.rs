//! `plumb [-p plumbfile] [-a attr] [-s src] [-d dst] [-t type] [-w wdir]
//! -i | data...`: a message for each word, or the input as one, written to
//! the plumber's `send` (or the `-p` file).

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};

#[cfg(target_os = "r9")]
fn exits(msg: &str) -> ! {
    std::os::r9::exit(msg.as_bytes())
}

#[cfg(not(target_os = "r9"))]
fn exits(_msg: &str) -> ! {
    std::process::exit(1)
}

fn open(file: Option<&str>) -> io::Result<Box<dyn Write>> {
    Ok(match file {
        Some(file) => Box::new(std::fs::OpenOptions::new().write(true).open(file)?),
        None => Box::new(r9_plumb::open("send", r9_plumb::OWRITE)?),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let wdir = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
    if let Err(exit) = plumb::run(&args, &wdir, &mut io::stdin(), &mut open) {
        eprintln!("{}", exit.message);
        exits(exit.status);
    }
}
