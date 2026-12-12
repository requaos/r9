#![forbid(unsafe_code)]

fn main() {
    match nixcfg_parity::run_parity_gate() {
        Ok(report) => {
            println!();
            println!(
                "nixcfg parity green: {} positive, {} negative, {} fleet nodes, {} fleet traps",
                report.positive, report.negative, report.fleet_nodes, report.fleet_negative
            );
            println!(
                "  nix eval matrix: {} ms; nix flake check --no-build: {} ms",
                report.matrix_elapsed_ms, report.flake_check_elapsed_ms
            );
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
