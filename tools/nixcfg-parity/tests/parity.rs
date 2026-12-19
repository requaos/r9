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
fn toolchain_packages_declare_bins_and_sysroot_layouts() {
    use r9_nixcfg::pkgs::{allowed_in_layer, lookup};

    let sysroot = [
        "lib/rustlib/<triple>/lib/*.rlib",
        "lib/rustlib/<triple>/ld/<arch>-r9-user.ld",
        "lib/rustlib/<triple>/<triple>.json",
    ];
    for name in [
        "rust-lld",
        "rustc",
        "r9-build",
        "apex-sysroot",
        "clang",
        "rustc-llvm",
        "cargo",
    ] {
        let record = lookup(name).unwrap_or_else(|| panic!("missing toolchain package {name}"));
        assert_eq!(record.allowed_layers, &["system"], "{name} layer");
        assert!(allowed_in_layer(name, "system"), "{name}");
        assert!(!allowed_in_layer(name, "initrd"), "{name} must not be initrd");
        assert!(!allowed_in_layer(name, "source"), "{name} must not be source");
        let path = format!("/<objtype>/bin/{name}");
        let expected_bin = match name {
            "rustc-llvm" => "/<objtype>/bin/rustc".to_owned(),
            "apex-sysroot" => String::new(),
            _ => path,
        };
        if expected_bin.is_empty() {
            assert!(record.bins.is_empty(), "apex-sysroot has no bin");
        } else {
            assert!(
                record.bins.contains(&expected_bin.as_str()),
                "{name} bins {:?} missing {expected_bin}",
                record.bins
            );
        }
        match name {
            "rust-lld" => {
                assert_eq!(record.bins, &["/<objtype>/bin/rust-lld"]);
                assert_eq!(record.sysroot_files, &["lib/rustlib/<triple>/bin/rust-lld"]);
            }
            "rustc" | "rustc-llvm" => assert_eq!(record.sysroot_files, &sysroot, "{name} sysroot"),
            "r9-build" | "clang" | "cargo" => assert!(record.sysroot_files.is_empty(), "{name}"),
            "apex-sysroot" => {
                assert!(
                    record.sysroot_files.iter().any(|f| f.ends_with("libapex.a")),
                    "apex-sysroot needs libapex.a layout: {:?}",
                    record.sysroot_files
                );
                assert!(
                    record.sysroot_files.iter().any(|f| f.ends_with("-r9-user.ld")),
                    "apex-sysroot needs linker script layout: {:?}",
                    record.sysroot_files
                );
            }
            _ => {}
        }
    }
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
