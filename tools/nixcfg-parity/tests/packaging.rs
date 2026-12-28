//! Focused R9PKGS packaging parity for canonical export/rexec deployment.

#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn nix_eval(repo_root: &Path, expr: &str) -> Value {
    let output = Command::new("nix")
        .args([
            "eval",
            "--json",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            "--expr",
            expr,
        ])
        .current_dir(repo_root)
        .output()
        .expect("spawn nix eval");
    assert!(
        output.status.success(),
        "nix eval failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("nix eval JSON")
}

#[test]
fn rexec_package_helpers_match_between_nix_and_rust() {
    let root = nixcfg_parity::repo_root();
    let path = root.join("nix/pkgs/r9pkgs.nix");
    let expr = |call: &str| format!("(import {}).{call}", path.display());

    let nix_enabled = nix_eval(&root, &expr("rexec_system_packages { enable = true; }"));
    assert_eq!(
        nix_enabled,
        serde_json::to_value(r9_nixcfg::pkgs::rexec_system_packages(true)).unwrap()
    );
    assert_eq!(
        nix_enabled,
        serde_json::json!(["nettools", "cpusrv", "factotum"])
    );

    let nix_disabled = nix_eval(&root, &expr("rexec_system_packages { enable = false; }"));
    assert_eq!(
        nix_disabled,
        serde_json::to_value(r9_nixcfg::pkgs::rexec_system_packages(false)).unwrap()
    );
    assert_eq!(nix_disabled, serde_json::json!([]));

    let nix_role_default = nix_eval(&root, &expr("role_system_packages { }"));
    assert_eq!(
        nix_role_default,
        serde_json::to_value(r9_nixcfg::pkgs::role_system_packages(&Default::default())).unwrap()
    );

    let nix_role_rexec = nix_eval(&root, &expr("role_system_packages { rexecEnable = true; }"));
    assert_eq!(
        nix_role_rexec,
        serde_json::to_value(r9_nixcfg::pkgs::role_system_packages_with_rexec(
            &Default::default(),
            true,
        ))
        .unwrap()
    );
    assert_eq!(
        nix_role_rexec,
        serde_json::json!(["nettools", "cpusrv", "factotum"])
    );
}

#[test]
fn rexec_catalog_aliases_and_manifests_remain_staged_without_secrets() {
    let root = nixcfg_parity::repo_root();
    for (package, bin) in [
        ("nettools", "/<objtype>/bin/rx"),
        ("nettools", "/<objtype>/bin/rexexec"),
        ("nettools", "/<objtype>/bin/listen1"),
        ("cpusrv", "/<objtype>/bin/cpusrv"),
        ("factotum", "/<objtype>/bin/factotum"),
    ] {
        let record = r9_nixcfg::pkgs::lookup(package)
            .unwrap_or_else(|| panic!("missing catalog package {package}"));
        assert!(record.bins.contains(&bin), "{package} must keep {bin}");
    }

    for (manifest, arch) in [
        ("xtask/manifests/amd64/chain.toml", "x86_64"),
        ("xtask/manifests/amd64/cpu.toml", "x86_64"),
        ("xtask/manifests/amd64/services.toml", "x86_64"),
        ("xtask/manifests/arm64/bootfs.toml", "aarch64"),
    ] {
        let text = std::fs::read_to_string(root.join(manifest)).unwrap();
        let objtype = if arch == "x86_64" { "amd64" } else { "arm64" };
        for bin in ["rx", "rexexec", "listen", "listen1", "cpusrv"] {
            assert!(
                text.contains(&format!("path = \"/{objtype}/bin/{bin}\"")),
                "{manifest} must stage canonical {bin}"
            );
        }
        assert!(
            text.contains(&format!("from = \"target/std/{arch}/nettools.elf\"")),
            "{manifest} must stage nettools"
        );
        assert!(
            text.contains(&format!("from = \"target/std/{arch}/cpusrv.elf\"")),
            "{manifest} must stage cpusrv"
        );
        assert!(
            text.contains(&format!("from = \"target/std/{arch}/factotum.elf\"")),
            "{manifest} must stage factotum"
        );
        for forbidden in ["secret=", "password=", "psk=", "witness=", "private_key="] {
            assert!(!text.contains(forbidden), "{manifest} embeds {forbidden}");
        }
    }

    let nix = std::fs::read_to_string(root.join("nix/pkgs/r9pkgs.nix")).unwrap();
    for forbidden in ["secret=", "password=", "psk=", "witness=", "private_key="] {
        assert!(!nix.contains(forbidden), "r9pkgs.nix embeds {forbidden}");
    }
}
