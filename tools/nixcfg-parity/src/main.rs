#![forbid(unsafe_code)]

fn main() {
    match nixcfg_parity::run_parity_gate() {
        Ok(report) => {
            println!();
            println!(
                "nixcfg parity green: {} positive, {} negative, {} fleet nodes, {} fleet traps",
                report.positive, report.negative, report.fleet_nodes, report.fleet_negative
            );
            println!("  nix eval matrix: {} ms", report.matrix_elapsed_ms);
            match nixcfg_parity::run_flake_check() {
                Ok(()) => println!("  nix flake check --no-build: green"),
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
