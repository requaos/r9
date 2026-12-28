//! Mechanical option completeness: Nix declarations, Rust OPTION_ROOT,
//! normalizedSpec projection, service-enable fixture coverage and reference docs.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use r9_nixcfg::schema::LeafType;
use r9_nixcfg::{MemoryLoader, StdFsLoader, evaluate_node_config};

#[path = "support/options_audit.rs"]
mod options_audit;

use options_audit::{
    lookup_pointer, module_files, nix_leaf_options, normalized_pointer, render_option_reference,
    rust_leaf_options,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
}

fn minimal_config() -> String {
    r#"
    { ... }:
    {
      networking = { sysname = "opt01"; domain = "glenda.r9"; };
      mesh.authority = { enable = true; mode = "standalone"; };
      system.stateVersion = "2026.12";
    }
    "#
    .to_owned()
}

fn normalized_json(arch: &str) -> serde_json::Value {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/options.nix", minimal_config());
    let evaluated =
        evaluate_node_config(&loader, "/cfg/r9/options.nix", arch).expect("minimal node evaluates");
    serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON")
}

fn positive_fixtures(root: &Path) -> Vec<PathBuf> {
    let fixtures = root.join("gates/nixcfg/fixtures");
    let mut names: Vec<PathBuf> = fs::read_dir(&fixtures)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("valid-") && name.ends_with(".nix"))
        })
        .collect();
    for node in ["cpu01", "da01", "enroll01", "fossil01", "venti01"] {
        names.push(fixtures.join("fleet-acme").join(format!("{node}.nix")));
    }
    names.sort();
    names
}

fn code_literals_in(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = module_files(root);
    let schema_dir = root.join("sys/src/lib/r9-nixcfg/src/schema");
    let mut schema: Vec<PathBuf> = fs::read_dir(&schema_dir)
        .map_err(|error| format!("read {}: {error}", schema_dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    schema.sort();
    files.extend(schema);
    let mut codes = BTreeSet::new();
    for file in files {
        let text = fs::read_to_string(&file)
            .map_err(|error| format!("read {}: {error}", file.display()))?;
        let bytes = text.as_bytes();
        let mut index = 0;
        while index + 3 < bytes.len() {
            if bytes[index] == b'"'
                && bytes[index + 1] == b'E'
                && bytes[index + 2] == b'_'
                && let Some(relative_end) = text[index + 1..].find('"')
            {
                let candidate = &text[index + 1..index + 1 + relative_end];
                if candidate
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
                {
                    codes.insert(candidate.to_owned());
                }
                index += 1 + relative_end + 1;
            } else {
                index += 1;
            }
        }
    }
    Ok(codes)
}

#[test]
fn rust_and_nix_option_sets_are_identical() {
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
    assert!(rust_paths.len() >= 257, "expected all declared leaves, got {}", rust_paths.len());
    println!("verified {} declared leaf options (Nix == Rust)", rust_paths.len());
}

#[test]
fn system_arch_metadata_matches_supported_architectures() {
    let arch = rust_leaf_options()
        .into_iter()
        .find(|leaf| leaf.path == "system.arch")
        .expect("system.arch option");
    let LeafType::Enum(values) = arch.leaf_type else {
        panic!("system.arch must be an enum");
    };
    assert_eq!(values, &["x86_64", "amd64", "aarch64", "arm64", "riscv64"]);
}

#[test]
fn every_leaf_option_is_projected_into_normalized_spec() {
    let leaves = rust_leaf_options();
    for arch in ["x86_64", "amd64", "aarch64", "arm64", "riscv64"] {
        let value = normalized_json(arch);
        let mut missing = Vec::new();
        for leaf in &leaves {
            let pointer = normalized_pointer(&leaf.path);
            if lookup_pointer(&value, &pointer).is_none() {
                missing.push(format!("{} -> {}", leaf.path, pointer.join(".")));
            }
        }
        assert!(missing.is_empty(), "option(s) missing from normalizedSpec ({arch}): {missing:?}");
    }
}

#[test]
fn cross_arch_overrides_resolve_arch_specific_defaults_identically() {
    let cases = [
        ("x86_64", "aarch64", "aarch64", "virt", "virt", "/boot/linux/Image"),
        ("x86_64", "arm64", "aarch64", "virt", "virt", "/boot/linux/Image"),
        ("aarch64", "x86_64", "x86_64", "uefi", "q35", "/boot/linux/bzImage"),
        ("aarch64", "amd64", "x86_64", "uefi", "q35", "/boot/linux/bzImage"),
        ("x86_64", "riscv64", "riscv64", "opensbi", "orangepi_rv2", "/boot/linux/Image"),
    ];
    for (default_arch, explicit_arch, expected_arch, expected_fw, expected_profile, expected_kernel) in
        cases
    {
        let mut loader = MemoryLoader::new();
        loader.insert(
            "/cfg/r9/cross.nix",
            format!(
                r#"
                {{ ... }}:
                {{
                  networking = {{ sysname = "cross01"; domain = "glenda.r9"; }};
                  mesh.authority = {{ enable = true; mode = "standalone"; }};
                  system = {{ arch = "{explicit_arch}"; stateVersion = "2026.12"; }};
                }}
                "#
            ),
        );
        let evaluated = evaluate_node_config(&loader, "/cfg/r9/cross.nix", default_arch)
            .unwrap_or_else(|err| panic!("default={default_arch} explicit={explicit_arch}: {err}"));
        assert_eq!(evaluated.spec.arch.as_str(), expected_arch);
        assert_eq!(evaluated.spec.boot_loader.firmware, expected_fw);
        assert_eq!(evaluated.spec.boot_activation.kernel_profile, expected_profile);
        assert_eq!(evaluated.spec.services.r9sl.kernel, expected_kernel);
    }
}

const INLINE_REXEC_FIXTURE: &str = r#"
{ ... }:
{
  networking = { sysname = "rexec01"; domain = "acme.r9"; };
  mesh.authority = { enable = true; mode = "standalone"; };
  services.rexec = {
    enable = true;
    listenAddr = "tcp!*!17009";
    dom = "acme.r9";
    user = "rexec";
    uid = "18446744073709551615";
    profile = "rexec";
    rpc = "/mnt/factotum/rpc";
    publication = "/n/dom/acme.r9/publication";
    receipt = "/n/dom/acme.r9/publication/current.ack";
    witness = "1111111111111111111111111111111111111111111111111111111111111111";
    nodeDigest = "2222222222222222222222222222222222222222222222222222222222222222";
    epochFloor = 1;
  };
  system.stateVersion = "2026.12";
}
"#;

#[test]
fn every_services_enable_is_exercised_by_a_positive_fixture() {
    let root = repo_root();
    let leaves: Vec<String> = rust_leaf_options()
        .into_iter()
        .map(|leaf| leaf.path)
        .filter(|path| path.starts_with("services.") && path.ends_with(".enable"))
        .collect();
    assert!(!leaves.is_empty());
    let fixtures = positive_fixtures(&root);
    for arch in ["x86_64", "aarch64"] {
        let mut active: BTreeSet<String> = BTreeSet::new();
        let mut evaluated_configs = Vec::new();
        for fixture in &fixtures {
            let evaluated =
                evaluate_node_config(&StdFsLoader, fixture.to_str().expect("fixture path"), arch)
                    .unwrap_or_else(|error| panic!("{} ({arch}): {error}", fixture.display()));
            evaluated_configs.push(evaluated);
        }
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/rexec-inline.nix", INLINE_REXEC_FIXTURE);
        let evaluated =
            evaluate_node_config(&loader, "/cfg/r9/rexec-inline.nix", arch)
                .unwrap_or_else(|error| panic!("inline rexec fixture ({arch}): {error}"));
        evaluated_configs.push(evaluated);
        for evaluated in &evaluated_configs {
            let value: serde_json::Value =
                serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON");
            for path in &leaves {
                let Some(found) = lookup_pointer(&value, &normalized_pointer(path)) else {
                    continue;
                };
                let enabled = match found {
                    serde_json::Value::Bool(flag) => *flag,
                    serde_json::Value::String(text) if path == "services.ccAgent.enable" => {
                        text == "auto" || text == "always"
                    }
                    _ => false,
                };
                if enabled {
                    active.insert(path.clone());
                }
            }
        }
        let uncovered: Vec<&String> =
            leaves.iter().filter(|path| !active.contains(*path)).collect();
        assert!(
            uncovered.is_empty(),
            "services enable option(s) without a positive fixture ({arch}): {uncovered:?}"
        );
    }
}

#[test]
fn option_reference_lists_every_leaf_and_validation_code() {
    let root = repo_root();
    let doc = render_option_reference(&root).expect("render option reference");
    for leaf in rust_leaf_options() {
        let needle = format!("| `{}` |", leaf.path);
        assert_eq!(
            doc.matches(&needle).count(),
            1,
            "reference must list {} exactly once",
            leaf.path
        );
    }
    let codes = code_literals_in(&root).expect("collect [E_*] codes");
    assert!(codes.len() >= 50, "unexpectedly few validation codes: {codes:?}");
    let missing: Vec<&String> =
        codes.iter().filter(|code| !doc.contains(&format!("[{code}]"))).collect();
    assert!(missing.is_empty(), "validation code(s) missing from reference: {missing:?}");
}

#[test]
fn option_reference_matches_generated_markdown() {
    let root = repo_root();
    let generated = render_option_reference(&root).expect("render option reference");
    let path = root.join("docs/r9-nix-options-reference.md");
    if std::env::var_os("R9_UPDATE_OPTION_DOCS").is_some() {
        fs::write(&path, &generated).expect("write generated option reference");
    }
    let checked_in = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("read {}: {error}; run with R9_UPDATE_OPTION_DOCS=1", path.display())
    });
    assert_eq!(
        checked_in, generated,
        "docs/r9-nix-options-reference.md is stale; regenerate with R9_UPDATE_OPTION_DOCS=1"
    );
}
