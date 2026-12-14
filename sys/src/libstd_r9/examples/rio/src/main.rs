//! `rio`: a native graphical console, with the wsys server behind `--stdio`.

#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("rio phase-12 native-desktop");
        return;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("usage: rio [--stdio] [--version]");
        return;
    }
    let result = match args.as_slice() {
        [] => rio::desktop::serve_native(),
        [flag] if flag == "--stdio" => rio::serve_stdio(),
        _ => {
            eprintln!("usage: rio [--stdio] [--version]");
            std::process::exit(2);
        }
    };
    if let Err(err) = result {
        eprintln!("rio: {err}");
        std::process::exit(1);
    }
}
