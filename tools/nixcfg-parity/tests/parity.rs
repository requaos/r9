#![forbid(unsafe_code)]

#[test]
fn fixture_corpus_is_complete() {
    nixcfg_parity::check_fixture_corpus().expect("fixture corpus");
}

#[test]
fn nix_and_rust_registries_match_exactly() {
    nixcfg_parity::check_registry_parity().expect("registry parity");
}

#[test]
fn nix_and_rust_pkg_catalogs_match_exactly() {
    nixcfg_parity::check_pkg_catalog_parity().expect("r9pkgs catalog parity");
}

#[test]
fn wrong_type_and_unknown_key_inputs_fail_natively() {
    let checked = nixcfg_parity::run_isolated_gate().expect("isolated type/unknown-key gate");
    assert_eq!(checked, 2 * nixcfg_parity::ISOLATED_FIXTURES.len());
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
