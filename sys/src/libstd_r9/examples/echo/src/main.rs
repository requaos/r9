//! `echo` accepts non-UTF-8 arguments via `args_os`. Flush line-buffered
//! stdout before `std::os::r9::exit` so `echo -n` reaches the caller.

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
