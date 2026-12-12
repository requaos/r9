#![forbid(unsafe_code)]

#[test]
fn fixture_corpus_is_complete() {
    nixcfg_parity::check_fixture_corpus().expect("fixture corpus");
}

#[test]
fn nix_and_rust_evaluators_are_bit_exact() {
    let report = nixcfg_parity::run_parity_gate().expect("nixcfg parity gate");
    println!("{report:?}");
}

#[test]
fn nix_flake_check_no_build_is_green() {
    nixcfg_parity::run_flake_check().expect("nix flake check --no-build");
}
