//! `acme`: serve the synthetic `/mnt/acme` tree on standard input/output.

fn main() {
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("acme phase-12");
        return;
    }
    if let Err(err) = acme::serve_stdio() {
        eprintln!("acme: {err}");
        std::process::exit(1);
    }
}
