//! `cat` — Plan 9's catenate in Rust for r9: the thin shell over its core
//! (`lib.rs`, which copies and holds the pins the host runs).  Here only
//! the process's own is read: the arguments as bytes (never `args()`,
//! which a name that is not UTF-8 would panic on), the standard input, the
//! files and the two output streams, handed to `cat::run`; the files come
//! through the one [`cat::Files`], since the core opens nothing of its
//! own.  The donor's status is its message, so the shell flushes and hands
//! it to `std::os::r9::exit` (Phase 11's D-03 seam).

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
