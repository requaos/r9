//! `cat` supplies real streams and [`cat::Files`] to `cat::run`. `args_os`
//! preserves non-UTF-8 paths; `std::os::r9::exit` preserves the status message.

use std::ffi::OsStr;
use std::io::{self, Read, Write};

/// The process's own files.
struct TheFiles;

impl cat::Files for TheFiles {
    fn open(&mut self, name: &OsStr) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(std::fs::File::open(name)?))
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut files = TheFiles;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let status = match cat::run(&args, io::stdin().lock(), &mut files, &mut stdout) {
        Ok(()) => Vec::new(),
        Err(message) => {
            let _ = stderr.write_all(b"cat: ");
            let _ = stderr.write_all(message.as_bytes());
            let _ = stderr.write_all(b"\n");
            let _ = stderr.flush();
            message.into_bytes()
        }
    };
    let _ = stdout.flush();
    std::os::r9::exit(&status);
}
