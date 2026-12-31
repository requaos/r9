//! Native `domstate` service staging entrypoint (plan 06-19).
#![forbid(unsafe_code)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-v") {
        println!("domstate 0.1.0");
        return;
    }
    println!("domstate: service core available; static member config required via host integration");
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_metadata_is_present() {
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
    }
}
