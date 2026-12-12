//! `upas`: serve the synthetic `/mail/fs` tree on standard input/output.

fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("upas phase-12");
        return;
    }
    if let Err(err) = upas::serve_stdio() {
        eprintln!("upas: {err}");
        std::process::exit(1);
    }
}
