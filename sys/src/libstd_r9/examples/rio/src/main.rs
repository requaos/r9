//! `rio`: serve the synthetic `/dev/wsys` tree on standard input/output.

fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("rio phase-12");
        return;
    }
    if let Err(err) = rio::serve_stdio() {
        eprintln!("rio: {err}");
        std::process::exit(1);
    }
}
