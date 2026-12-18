//! `vwhois [-p] [-d face_dir] address|user ...`: resolve faces and
//! principal information, or dispatch seeemail messages to the plumber.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

#[cfg(target_os = "r9")]
fn open_plumb() -> io::Result<Box<dyn Write>> {
    Ok(Box::new(r9_plumb::open("send", r9_plumb::OWRITE)?))
}

#[cfg(not(target_os = "r9"))]
fn open_plumb() -> io::Result<Box<dyn Write>> {
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "plumber send port is only available on r9",
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let wdir = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let mut stdout = io::stdout().lock();
    let mut open = || open_plumb();
    match vwhois::run(
        &args,
        &wdir,
        &mut stdout,
        &mut open,
        std::path::Path::new("/adm/users"),
        std::path::Path::new("/n/dom"),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
