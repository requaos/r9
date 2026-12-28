//! Mechanical option completeness and r9-rebuild artifact gate.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use r9_nixcfg::{MemoryLoader, NixCfgError, StdFsLoader, emit_configuration_nix, evaluate_node_config};

#[path = "../../../sys/src/lib/r9-nixcfg/tests/support/options_audit.rs"]
mod options_audit;

use options_audit::{
    lookup_pointer, nix_leaf_options, normalized_pointer, render_option_reference,
    rust_leaf_options,
};

fn repo_root() -> PathBuf {
    nixcfg_parity::repo_root()
}

fn normalized_pointer_value<'a>(
    value: &'a serde_json::Value,
    path: &str,
) -> Option<&'a serde_json::Value> {
    lookup_pointer(value, &normalized_pointer(path))
}

#[derive(Clone, Copy, Debug)]
enum Artifact {
    Unit(&'static str),
    File(&'static str),
    FileContains(&'static str, &'static str),
}

fn artifacts_for(path: &str) -> &'static [Artifact] {
    match path {
        "services.venti.enable" => &[Artifact::Unit("venti"), Artifact::File("venti.cfg")],
        "services.venti.beacon.enable" => &[Artifact::Unit("beacon.venti")],
        "services.fossil.enable" => &[Artifact::Unit("fossil"), Artifact::File("fossil.cfg")],
        "services.fossil.beacon.enable" => &[Artifact::Unit("beacon.fossil")],
        "services.cpu.enable" => &[Artifact::Unit("beacon.cpu")],
        "services.cpu.migration.enable" => &[Artifact::Unit("migd")],
        "services.rexec.enable" => &[Artifact::Unit("rexec")],
        "services.gpu.enable" => &[Artifact::Unit("beacon.gpu")],
        "services.gpu.inferDaemon.enable" => &[Artifact::Unit("r9-infer")],
        "services.desktop.enable" => &[Artifact::Unit("rio"), Artifact::File("desktop.cfg")],
        "services.desktop.vdbar.enable" => &[Artifact::File("desktop.cfg")],
        "services.desktop.bar.enable" => &[Artifact::Unit("bar")],
        "services.desktop.plumber.enable" => {
            &[Artifact::Unit("plumber"), Artifact::File("plumbing")]
        }
        "services.desktop.fbcons.enable" => &[Artifact::Unit("fbcons")],
        "services.desktop.effects.dropShadow.enable" => &[Artifact::File("desktop.cfg")],
        "services.desktop.input.scroll.wheel.enable" => &[Artifact::File("desktop.cfg")],
        "services.desktop.theme.window.bevel.enable" => &[Artifact::File("desktop.cfg")],
        "services.desktop.theme.menu.itemBevel.enable" => &[Artifact::File("desktop.cfg")],
        "services.desktop.ornaments.enable" => &[Artifact::File("desktop.cfg")],
        "services.audio.enable" => &[Artifact::Unit("audiomux"), Artifact::Unit("beacon.audio")],
        "services.audio.mux.enable" => &[Artifact::Unit("audiomux")],
        "services.r9sl.enable" => &[Artifact::Unit("r9sl"), Artifact::File("r9sl.cfg")],
        "services.dmz.web.enable" => &[Artifact::Unit("dmz-web"), Artifact::File("dmz-web.cfg")],
        "services.dmz.enroll.enable" => {
            &[Artifact::Unit("dmz-enroll"), Artifact::File("dmz-enroll.cfg")]
        }
        "services.dmz.edge.enable" => &[Artifact::Unit("dmz-edge"), Artifact::File("dmz-edge.cfg")],
        "services.ccAgent.enable" => &[Artifact::Unit("r9-cc"), Artifact::File("ccAgent.auto")],
        "services.roads.enable" => &[Artifact::Unit("roadssrv")],
        "services.enrollsrv.enable" => &[Artifact::Unit("enrollsrv")],
        "services.crlsync.enable" => &[Artifact::Unit("crlsync")],
        "services.webfs.enable" => &[Artifact::Unit("webfs")],
        "services.upas.enable" => &[Artifact::Unit("upas"), Artifact::File("upas.cfg")],
        "services.upas.imap.enable" => &[Artifact::Unit("upas-imap")],
        "services.upas.smtp.enable" => &[Artifact::FileContains("upas.cfg", "smtp.enable=true")],
        "services.chat.enable" => &[Artifact::Unit("chat-rs")],
        _ => &[],
    }
}

fn has_artifact(compiled: &r9_rebuild::generation::CompiledGeneration, artifact: Artifact) -> bool {
    match artifact {
        Artifact::Unit(id) => compiled.units.iter().any(|unit| unit.id == id),
        Artifact::File(name) => compiled.service_files.contains_key(name),
        Artifact::FileContains(name, needle) => {
            compiled.service_files.get(name).is_some_and(|contents| contents.contains(needle))
        }
    }
}

fn is_enabled(path: &str, value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::String(text) if path == "services.ccAgent.enable" => {
            text == "auto" || text == "always"
        }
        _ => false,
    }
}

#[test]
fn nix_and_rust_option_sets_are_identical() {
    let root = repo_root();
    let rust = rust_leaf_options();
    let rust_paths: Vec<String> = rust.iter().map(|leaf| leaf.path.clone()).collect();
    let nix_paths = nix_leaf_options(&root).expect("parse Nix option declarations");
    let rust_set: BTreeSet<&str> = rust_paths.iter().map(String::as_str).collect();
    let nix_set: BTreeSet<&str> = nix_paths.iter().map(String::as_str).collect();
    let only_rust: Vec<&str> = rust_set.difference(&nix_set).copied().collect();
    let only_nix: Vec<&str> = nix_set.difference(&rust_set).copied().collect();
    assert!(
        only_rust.is_empty() && only_nix.is_empty(),
        "option drift: only rust {only_rust:?}, only nix {only_nix:?}"
    );
    assert_eq!(rust_paths.len(), nix_paths.len());
    println!("verified {} declared leaf options (Nix == Rust)", rust_paths.len());
}

#[test]
fn every_leaf_option_is_projected_into_normalized_spec() {
    let fixtures = repo_root().join("gates/nixcfg/fixtures");
    let leaves = rust_leaf_options();
    for fixture in ["valid-terminal-min.nix", "valid-service-enable-coverage.nix"] {
        let path = fixtures.join(fixture);
        for arch in ["x86_64", "aarch64"] {
            let evaluated =
                evaluate_node_config(&StdFsLoader, path.to_str().expect("fixture path"), arch)
                    .unwrap_or_else(|error| panic!("{fixture} ({arch}): {error}"));
            let value: serde_json::Value =
                serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON");
            let mut missing = Vec::new();
            for leaf in &leaves {
                if normalized_pointer_value(&value, &leaf.path).is_none() {
                    missing.push(leaf.path.clone());
                }
            }
            assert!(
                missing.is_empty(),
                "{fixture} ({arch}) missing normalizedSpec option(s): {missing:?}"
            );
        }
    }
}

#[test]
fn every_services_enable_has_fixture_and_r9_rebuild_artifact() {
    let root = repo_root();
    let fixtures_dir = root.join("gates/nixcfg/fixtures");
    let enable_paths: Vec<String> = rust_leaf_options()
        .into_iter()
        .map(|leaf| leaf.path)
        .filter(|path| path.starts_with("services.") && path.ends_with(".enable"))
        .collect();
    assert!(!enable_paths.is_empty());
    for path in &enable_paths {
        let expected = artifacts_for(path);
        assert!(!expected.is_empty(), "no r9-rebuild artifact mapping for {path}");
    }

    for arch in ["x86_64", "aarch64"] {
        let mut compiled_fixtures = Vec::new();
        for name in nixcfg_parity::POSITIVE_FIXTURES {
            let fixture = fixtures_dir.join(name);
            let evaluated =
                evaluate_node_config(&StdFsLoader, fixture.to_str().expect("fixture path"), arch)
                    .unwrap_or_else(|error| panic!("{name} ({arch}): {error}"));
            let value: serde_json::Value =
                serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON");
            let compiled = r9_rebuild::generation::compile_units(1, &evaluated)
                .unwrap_or_else(|error| panic!("compile {name} ({arch}): {error}"));
            compiled_fixtures.push((*name, value, compiled));
        }
        let mut missing = Vec::new();
        for path in &enable_paths {
            let mut active_fixtures = Vec::new();
            let mut satisfied = false;
            for (name, value, compiled) in &compiled_fixtures {
                let Some(option_value) = normalized_pointer_value(value, path) else {
                    continue;
                };
                if !is_enabled(path, option_value) {
                    continue;
                }
                active_fixtures.push(*name);
                if artifacts_for(path).iter().any(|artifact| has_artifact(compiled, *artifact)) {
                    satisfied = true;
                    break;
                }
            }
            if !satisfied {
                missing.push(format!("{path} (active fixtures: {active_fixtures:?})"));
            }
        }
        assert!(
            missing.is_empty(),
            "services enable option(s) without an exercising positive fixture + r9-rebuild artifact ({arch}): {missing:?}"
        );
    }
}

#[test]
fn toolchain_auto_wiring_pulls_expected_packages() {
    let fixtures = repo_root().join("gates/nixcfg/fixtures");
    for arch in ["x86_64", "aarch64"] {
        let evaluate = |name: &str| {
            let path = fixtures.join(name);
            evaluate_node_config(&StdFsLoader, path.to_str().expect("fixture path"), arch)
                .unwrap_or_else(|error| panic!("{name} ({arch}): {error}"))
        };
        let packages = |name: &str| evaluate(name).spec.environment.system_packages;

        let cranelift = packages("valid-toolchain-cranelift.nix");
        for wanted in ["rustc", "rust-lld", "r9-build"] {
            assert!(cranelift.contains(&wanted.to_owned()), "cranelift missing {wanted}");
        }
        for absent in ["rustc-llvm", "cargo", "clang", "apex-sysroot"] {
            assert!(!cranelift.contains(&absent.to_owned()), "cranelift must not pull {absent}");
        }

        let llvm = packages("valid-toolchain-llvm-clang.nix");
        for wanted in ["rustc-llvm", "rust-lld", "cargo", "clang", "apex-sysroot"] {
            assert!(llvm.contains(&wanted.to_owned()), "llvm/clang missing {wanted}");
        }
        for absent in ["rustc", "r9-build"] {
            assert!(!llvm.contains(&absent.to_owned()), "llvm/clang must not pull {absent}");
        }

        let selected = packages("valid-toolchain-pkgs-select.nix");
        for wanted in [
            "apex-sysroot",
            "cargo",
            "clang",
            "r9-build",
            "rust-lld",
            "rustc",
            "rustc-llvm",
        ] {
            assert!(selected.contains(&wanted.to_owned()), "pkgs select missing {wanted}");
        }
        for auto in ["rustc", "rustc-llvm", "r9-build", "cargo", "clang", "apex-sysroot"] {
            let count = selected.iter().filter(|name| *name == auto).count();
            assert_eq!(count, 1, "pkgs select {auto} must be deduplicated");
        }
    }
}

#[test]
fn option_reference_matches_generated_markdown() {
    let root = repo_root();
    let generated = render_option_reference(&root).expect("render option reference");
    let path = root.join("docs/r9-nix-options-reference.md");
    let checked_in = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    assert_eq!(checked_in, generated, "docs/r9-nix-options-reference.md is stale");
}

#[test]
fn rejects_removed_version_selectors_and_mask_registry() {
    for (binding, attr_path) in [
        (r#"security.factotum.vaultVersion = "v2";"#, "security.factotum.vaultVersion"),
        (r#"security.factotum.noiseIkV2.enable = true;"#, "security.factotum.noiseIkV2"),
        (r#"services.enrollsrv.offlineV2.enable = true;"#, "services.enrollsrv.offlineV2"),
        (
            r#"services.cpu.migration.allowV3Principal = true;"#,
            "services.cpu.migration.allowV3Principal",
        ),
        (r#"mesh.authority.groups = { wheel = 0; };"#, "mesh.authority.groups"),
    ] {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/removed.nix",
            format!(
                r#"
                {{ ... }}:
                {{
                  networking = {{ sysname = "sec01"; domain = "acme.r9"; }};
                  mesh.authority = {{ enable = true; mode = "standalone"; }};
                  system.stateVersion = "2026.12";
                  {binding}
                }}
                "#
            )
            .as_str(),
        );
        let error = evaluate_node_config(&loader, "/cfg/r9/removed.nix", "x86_64")
            .expect_err("removed option must be rejected");
        match error {
            NixCfgError::UnknownOption { attr_path: actual, .. } => {
                assert_eq!(actual, attr_path, "{binding}");
            }
            other => panic!("{binding}: expected UnknownOption, got {other:?}"),
        }
    }
    let fixture = repo_root().join("gates/nixcfg/fixtures/valid-git-toolchain-users.nix");
    let evaluated =
        evaluate_node_config(&StdFsLoader, fixture.to_str().unwrap(), "x86_64").unwrap();
    let emitted = emit_configuration_nix(&evaluated.spec);
    assert!(emitted.contains("uid = \"9007199254740993\";"), "{emitted}");
    assert!(emitted.contains("uid = \"18446744073709551615\";"), "{emitted}");
}
