//! `echo` — Plan 9's echo in Rust for r9: the thin shell over its core
//! (`lib.rs`, which joins the operands and holds the pins the host runs).
//! Here only the process's own is read: the arguments as bytes (never
//! `args()`, which a name that is not UTF-8 would panic on) and the
//! standard output, handed to `echo::run`.  The donor's status is its
//! message, so the shell flushes and hands it to `std::os::r9::exit`
//! (Phase 11's D-03 seam); the flush is what keeps `echo -n`'s line from
//! being lost at exit (Pitfall 1 — r9's stdout is a line buffer and the
//! runtime's cleanup is empty).

use std::io::{self, Write};

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut stdout = io::stdout().lock();
    match echo::run(&args, &mut stdout) {
        Ok(()) => {
            let _ = stdout.flush();
            std::os::r9::exit(b"");
        }
        Err(error) => {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "echo: write error: {error}");
            let _ = stderr.flush();
            std::os::r9::exit(b"write error");
        }
    }
}
