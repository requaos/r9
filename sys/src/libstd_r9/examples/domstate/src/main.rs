//! Native `domstate` service and live gate entrypoint (plan 06-19).
#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-v") {
        println!("domstate 0.1.0");
        return;
    }
    let result = match args.first().map(String::as_str) {
        Some("fixture") => {
            match args.iter().position(|arg| arg == "--out").and_then(|i| args.get(i + 1)) {
                Some(out) => {
                    if args.iter().any(|arg| arg == "--loopback") {
                        domstate::live::generate_fixture_loopback(std::path::Path::new(out))
                    } else {
                        domstate::live::generate_fixture(std::path::Path::new(out))
                    }
                }
                None => Err("fixture: --out required".to_string()),
            }
        }
        Some("serve") => domstate::live::run_serve(&args[1..]),
        Some("client-step") => domstate::live::run_client_step(&args[1..]),
        _ => {
            println!("domstate: service core available; use serve, client-step, or fixture");
            Ok(())
        }
    };
    if let Err(error) = result {
        eprintln!("domstate-live: ERROR {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_metadata_is_present() {
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
    }
}
