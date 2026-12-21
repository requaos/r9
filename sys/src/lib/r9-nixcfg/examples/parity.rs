//! Host-only differential runner: evaluates every shared fixture through the
//! pure-Rust crate and upstream `nix eval`, then compares canonical JSON
//! byte-for-byte.  It also verifies the documented `[E_*]` rejection codes and
//! the reference fleet's duplicate/missing-service checks.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use r9_nixcfg::{StdFsLoader, evaluate_node_config};

const VALID_FIXTURES: &[&str] = &[
    "valid-1a-seed-da.nix",
    "valid-1b-standalone.nix",
    "valid-2-join-gpu.nix",
    "valid-dmz-enroll.nix",
    "valid-desktop-disabled-custom.nix",
    "valid-desktop-bounds-max.nix",
    "valid-desktop-long-paths.nix",
    "valid-desktop-merge.nix",
    "valid-desktop-startup-windows.nix",
];

const INVALID_FIXTURES: &[(&str, &str)] = &[
    ("invalid-dmz-leak.nix", "E_DMZ_PRIVILEGE_LEAK"),
    ("invalid-inline-psk.nix", "E_INLINE_SECRET_FORBIDDEN"),
    ("invalid-venti-missing.nix", "E_FOSSIL_MISSING_LOCAL_VENTI"),
    ("invalid-desktop-first-all.nix", "E_DESKTOP_PATH"),
    ("invalid-desktop-binding-conflict.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-scroll-zero.nix", "E_DESKTOP_SCROLL"),
    ("invalid-desktop-disabled.nix", "E_DESKTOP_COLOR"),
    ("invalid-desktop-binding-113.nix", "E_DESKTOP_BINDING_CONFLICT"),
    ("invalid-desktop-startup-x-offset.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-count.nix", "E_DESKTOP_STARTUP_WINDOW"),
    ("invalid-desktop-startup-first-order.nix", "E_DESKTOP_BORDER"),
];

const ARCHES: &[&str] = &["x86_64", "aarch64"];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let repo_root = locate_repo_root()?;
    let fixtures_dir = locate_fixtures_dir(&repo_root)?;
    let nixpkgs = locate_nixpkgs(&repo_root)?;

    for arch in ARCHES {
        for fixture in VALID_FIXTURES {
            let path = fixtures_dir.join(fixture);
            let generation = evaluate_node_config(&StdFsLoader, path.to_str().unwrap(), arch)
                .map_err(|err| format!("[RUST FAIL] {fixture} ({arch}): {err}"))?;
            let rust_json = generation.spec.to_canonical_json();
            let nix_json = nix_eval_node(&repo_root, &nixpkgs, &path, arch)
                .map_err(|err| format!("[NIX FAIL] {fixture} ({arch}):\n{err}"))?;
            if rust_json != nix_json {
                return Err(format!(
                    "PARITY DRIFT on {fixture} (arch={arch}):\n  r9-nixcfg : {rust_json}\n  nix eval  : {nix_json}{}",
                    first_difference(&rust_json, &nix_json)
                ));
            }
            println!(
                "[PARITY GREEN] {fixture} ({arch}) -> BLAKE3 {}",
                &generation.generation_blake3[..16]
            );
        }

        for (fixture, expected_code) in INVALID_FIXTURES {
            let path = fixtures_dir.join(fixture);
            match evaluate_node_config(&StdFsLoader, path.to_str().unwrap(), arch) {
                Ok(_) => {
                    return Err(format!(
                        "[RUST FALSE PASS] {fixture} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                    ));
                }
                Err(err) if err.schema_code() == Some(expected_code) => {}
                Err(other) => {
                    return Err(format!(
                        "[RUST CODE MISMATCH] {fixture} ({arch}): expected [{expected_code}], got: {other}"
                    ));
                }
            }

            let nix_err = match nix_eval_node(&repo_root, &nixpkgs, &path, arch) {
                Ok(_) => {
                    return Err(format!(
                        "[NIX FALSE PASS] {fixture} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                    ));
                }
                Err(err) => err,
            };
            let expected_tag = format!("[{expected_code}]");
            if !nix_err.contains(&expected_tag) {
                return Err(format!(
                    "[NIX CODE MISMATCH] {fixture} ({arch}): expected {expected_tag} in stderr, got:\n{nix_err}"
                ));
            }
            println!("[TRAP GREEN]   {fixture} ({arch}) -> {expected_tag}");
        }
    }

    check_fleet(&repo_root, &nixpkgs)?;
    Ok(())
}

fn locate_repo_root() -> Result<PathBuf, String> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for ancestor in manifest_dir.ancestors() {
        if ancestor.join("nix/lib/eval-r9-fleet.nix").is_file()
            && ancestor.join("gates/nixcfg/fixtures").is_dir()
        {
            return Ok(ancestor.to_path_buf());
        }
    }
    Err(format!(
        "could not locate the repository root above {} (expected nix/lib/eval-r9-fleet.nix and gates/nixcfg/fixtures)",
        manifest_dir.display()
    ))
}

fn locate_fixtures_dir(repo_root: &Path) -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    let requested = match args.next() {
        None => "gates/nixcfg/fixtures".to_owned(),
        Some(flag) if flag == "--fixtures" => {
            args.next().ok_or_else(|| "--fixtures requires a directory path".to_owned())?
        }
        Some(other) => return Err(format!("unrecognized argument '{other}'")),
    };
    if args.next().is_some() {
        return Err("unrecognized trailing arguments".to_owned());
    }

    let requested = PathBuf::from(requested);
    let candidates = if requested.is_absolute() {
        vec![requested.clone()]
    } else {
        vec![repo_root.join(&requested), requested.clone()]
    };
    for candidate in candidates {
        if candidate.is_dir() {
            return Ok(candidate);
        }
    }
    Err(format!("fixtures directory '{}' does not exist", requested.display()))
}

fn locate_nixpkgs(repo_root: &Path) -> Result<String, String> {
    if Command::new("nix").arg("--version").output().is_err() {
        return Err("nix is required for the differential parity runner but was not found on PATH"
            .to_owned());
    }
    let flake_expr =
        format!("(builtins.getFlake \"path:{}\").inputs.nixpkgs.outPath", repo_root.display());
    if let Ok(path) = nix_eval_raw(repo_root, &flake_expr)
        && !path.is_empty()
    {
        return Ok(path);
    }
    if let Ok(path) = nix_eval_raw(repo_root, "<nixpkgs>")
        && !path.is_empty()
    {
        return Ok(path);
    }
    Err(
        "could not resolve nixpkgs; run `nix flake lock` or set NIX_PATH so `nix eval --impure --expr '<nixpkgs>'` works"
            .to_owned(),
    )
}

fn nix_eval_raw(repo_root: &Path, expr: &str) -> Result<String, String> {
    let output = Command::new("nix")
        .args([
            "eval",
            "--extra-experimental-features",
            "nix-command flakes",
            "--impure",
            "--raw",
            "--expr",
            expr,
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|err| format!("failed to spawn `nix eval`: {err}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn nix_eval_node(
    repo_root: &Path,
    nixpkgs: &str,
    fixture: &Path,
    arch: &str,
) -> Result<String, String> {
    let helper = repo_root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let pkgs = import {} {{}}; fleetLib = import {} {{ lib = pkgs.lib; }}; in (fleetLib.evalR9Node {{ module = {}; arch = \"{}\"; }}).spec",
        nix_path(nixpkgs),
        nix_path(&helper.display().to_string()),
        nix_path(&fixture.display().to_string()),
        arch
    );
    nix_eval_json(repo_root, &expr)
}

fn nix_eval_json(repo_root: &Path, expr: &str) -> Result<String, String> {
    let output = Command::new("nix")
        .args([
            "eval",
            "--extra-experimental-features",
            "nix-command flakes",
            "--impure",
            "--json",
            "--expr",
            expr,
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|err| format!("failed to spawn `nix eval`: {err}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn nix_path(path: &str) -> String {
    path.to_owned()
}

fn first_difference(lhs: &str, rhs: &str) -> String {
    let left: Vec<char> = lhs.chars().collect();
    let right: Vec<char> = rhs.chars().collect();
    for index in 0..left.len().min(right.len()) {
        if left[index] != right[index] {
            let start = index.saturating_sub(60);
            let left_end = (index + 80).min(left.len());
            let right_end = (index + 80).min(right.len());
            let left_context: String = left[start..left_end].iter().collect();
            let right_context: String = right[start..right_end].iter().collect();
            return format!(
                "\n  first difference at character {index}:\n    r9-nixcfg : …{left_context}…\n    nix eval  : …{right_context}…"
            );
        }
    }
    format!("\n  lengths differ: r9-nixcfg {} chars, nix eval {} chars", left.len(), right.len())
}

fn check_fleet(repo_root: &Path, nixpkgs: &str) -> Result<(), String> {
    let helper = repo_root.join("nix/lib/eval-r9-fleet.nix");
    let fixtures = repo_root.join("gates/nixcfg/fixtures");
    for arch in ARCHES {
        let reference = format!(
            r#"
            let
              pkgs = import {} {{}};
              fleetLib = import {} {{ lib = pkgs.lib; }};
            in
              (fleetLib.evalR9Fleet {{
                domain = "acme.r9";
                arch = "{}";
                nodes = {{
                  da01 = {};
                  gpu04 = {};
                  enroll01 = {};
                }};
              }}).specs.gpu04.sysname
            "#,
            nix_path(nixpkgs),
            nix_path(&helper.display().to_string()),
            arch,
            nix_path(&fixtures.join("valid-1a-seed-da.nix").display().to_string()),
            nix_path(&fixtures.join("valid-2-join-gpu.nix").display().to_string()),
            nix_path(&fixtures.join("valid-dmz-enroll.nix").display().to_string()),
        );
        let value = nix_eval_json(repo_root, &reference)
            .map_err(|err| format!("[FLEET FAIL] reference fleet ({arch}):\n{err}"))?;
        if value != "\"gpu04\"" {
            return Err(format!(
                "[FLEET FAIL] reference fleet ({arch}) returned unexpected gpu04 sysname: {value}"
            ));
        }
        println!("[FLEET GREEN] reference acme.r9 fleet ({arch}) -> sysname gpu04");

        let duplicate = r#"
            let
              pkgs = import NIXPKGS {};
              fleetLib = import HELPER { lib = pkgs.lib; };
              node = { ... }: {
                networking = { sysname = "dup"; domain = "dup.r9"; };
                mesh.authority.enable = true;
                system.stateVersion = "2026.12";
              };
            in
              (fleetLib.evalR9Fleet {
                domain = "dup.r9";
                nodes = { a = node; b = node; };
              }).jsonManifest
        "#
        .replace("NIXPKGS", &nix_path(nixpkgs))
        .replace("HELPER", &nix_path(&helper.display().to_string()));
        let err = match nix_eval_json(repo_root, &duplicate) {
            Ok(_) => {
                return Err(format!(
                    "[FLEET FALSE PASS] duplicate sysname fleet ({arch}) unexpectedly succeeded"
                ));
            }
            Err(err) => err,
        };
        if !err.contains("[E_FLEET_DUP_SYSNAME]") {
            return Err(format!(
                "[FLEET CODE MISMATCH] duplicate sysname fleet ({arch}): expected [E_FLEET_DUP_SYSNAME], got:\n{err}"
            ));
        }
        println!("[FLEET GREEN] duplicate sysname ({arch}) -> [E_FLEET_DUP_SYSNAME]");

        let missing_venti = r#"
            let
              pkgs = import NIXPKGS {};
              fleetLib = import HELPER { lib = pkgs.lib; };
              da = { ... }: {
                networking = { sysname = "da01"; domain = "acme.r9"; };
                mesh.authority.enable = true;
                system.stateVersion = "2026.12";
              };
              fossil = { ... }: {
                networking = { sysname = "fossil01"; domain = "acme.r9"; };
                mesh.join.enable = true;
                services.fossil = {
                  enable = true;
                  partition = "/dev/sdC0/fossil";
                  ventiTarget = "discover";
                };
                system.stateVersion = "2026.12";
              };
            in
              (fleetLib.evalR9Fleet {
                domain = "acme.r9";
                nodes = { da01 = da; fossil01 = fossil; };
              }).jsonManifest
        "#
        .replace("NIXPKGS", &nix_path(nixpkgs))
        .replace("HELPER", &nix_path(&helper.display().to_string()));
        let err = match nix_eval_json(repo_root, &missing_venti) {
            Ok(_) => {
                return Err(format!(
                    "[FLEET FALSE PASS] missing-service fleet ({arch}) unexpectedly succeeded"
                ));
            }
            Err(err) => err,
        };
        if !err.contains("[E_FLEET_NO_VENTI_PROVIDER]") {
            return Err(format!(
                "[FLEET CODE MISMATCH] missing-service fleet ({arch}): expected [E_FLEET_NO_VENTI_PROVIDER], got:\n{err}"
            ));
        }
        println!("[FLEET GREEN] missing venti provider ({arch}) -> [E_FLEET_NO_VENTI_PROVIDER]");
    }
    Ok(())
}
