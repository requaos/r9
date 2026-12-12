//! `r9sl` — the r9SL userspace VMM command line.

#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = r9sl::cli::run(args) {
        eprintln!("r9sl: {error}");
        std::process::exit(1);
    }
}
