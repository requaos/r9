#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use r9_nixcfg::{StdFsLoader, evaluate_node_config};
use serde_json::Value;

pub const POSITIVE_FIXTURES: &[&str] = &[
    "valid-1a-seed-da.nix",
    "valid-1b-standalone.nix",
    "valid-2-join-gpu.nix",
    "valid-terminal-min.nix",
    "valid-fossil01.nix",
    "valid-venti01.nix",
    "valid-cpu01.nix",
    "valid-dmz-enroll.nix",
    "fleet-acme/da01.nix",
    "fleet-acme/fossil01.nix",
    "fleet-acme/venti01.nix",
    "fleet-acme/cpu01.nix",
    "fleet-acme/enroll01.nix",
];

pub const NEGATIVE_FIXTURES: &[(&str, &str)] = &[
    ("invalid-dmz-leak.nix", "E_DMZ_PRIVILEGE_LEAK"),
    ("invalid-inline-psk.nix", "E_INLINE_SECRET_FORBIDDEN"),
    ("invalid-venti-missing.nix", "E_FOSSIL_MISSING_LOCAL_VENTI"),
    ("invalid-sysname.nix", "E_INVALID_SYSNAME"),
    ("invalid-topology-conflict.nix", "E_TOPOLOGY_CONFLICT"),
    ("invalid-topology-unset.nix", "E_TOPOLOGY_UNSET"),
    ("invalid-ed25519-pub.nix", "E_INVALID_ED25519_PUB_HEX"),
    ("invalid-token-file.nix", "E_MISSING_TOKEN_FILE"),
    ("invalid-venti-partitions.nix", "E_VENTI_MISSING_PARTITIONS"),
    ("invalid-fossil-partition.nix", "E_FOSSIL_MISSING_PARTITION"),
    ("invalid-dmz-mode.nix", "E_DMZ_REQUIRES_SUBORDINATE_MODE"),
    ("invalid-argv-limit.nix", "E_ARGV_LIMIT_128B"),
];

pub const FLEET_NODES: &[&str] = &["cpu01", "da01", "enroll01", "fossil01", "venti01"];

pub const FLEET_NEGATIVE_CASES: &[(&str, &str)] = &[
    ("no-authority", "E_FLEET_NO_AUTHORITY"),
    ("duplicate-sysname", "E_FLEET_DUP_SYSNAME"),
    ("duplicate-ipv4", "E_FLEET_DUP_IPV4"),
    ("domain-mismatch", "E_FLEET_DOMAIN_MISMATCH"),
    ("authority-pin-mismatch", "E_FLEET_CA_PIN_MISMATCH"),
    ("join-pin-mismatch", "E_FLEET_CA_PIN_MISMATCH"),
    ("unknown-group", "E_FLEET_UNKNOWN_GROUP"),
    ("orphan-fossil", "E_FLEET_NO_VENTI_PROVIDER"),
];

const ARCHES: &[&str] = &["x86_64", "aarch64"];

static NIX_GATE: Mutex<()> = Mutex::new(());

fn lock_nix_gate() -> MutexGuard<'static, ()> {
    NIX_GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug)]
pub struct ParityReport {
    pub positive: usize,
    pub negative: usize,
    pub fleet_nodes: usize,
    pub fleet_negative: usize,
    pub matrix_elapsed_ms: u128,
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("tools/nixcfg-parity is two levels below the repo root")
        .to_path_buf()
}

pub fn run_parity_gate() -> Result<ParityReport, String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    let flake_dir = root.join("gates/nixcfg");
    let fixtures_dir = flake_dir.join("fixtures");
    let loader = StdFsLoader;

    let matrix_start = Instant::now();
    let parity = nix_eval(&root)?;
    let matrix_elapsed_ms = matrix_start.elapsed().as_millis();

    let matrix = parity.get("matrix").ok_or_else(|| "parity.matrix: missing output".to_owned())?;
    let fleet = parity.get("fleet").ok_or_else(|| "parity.fleet: missing output".to_owned())?;
    let fleet_negative = parity
        .get("fleetNegative")
        .ok_or_else(|| "parity.fleetNegative: missing output".to_owned())?;

    let mut report = ParityReport {
        positive: 0,
        negative: 0,
        fleet_nodes: 0,
        fleet_negative: 0,
        matrix_elapsed_ms,
    };

    for arch in ARCHES {
        let arch_matrix = matrix
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}: missing object"))?;
        let nix_positive = arch_matrix
            .get("positive")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}.positive: missing object"))?;
        let nix_negative = arch_matrix
            .get("negative")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("matrix.{arch}.negative: missing object"))?;

        for name in POSITIVE_FIXTURES {
            let fixture = fixtures_dir.join(name);
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;
            let evaluated = evaluate_node_config(&loader, fixture_str, arch)
                .map_err(|error| format!("[RUST FAIL] {name} ({arch}): {error}"))?;
            let rust_json = evaluated.spec.to_canonical_json();
            let nix_json = nix_positive
                .get(*name)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("matrix.{arch}.positive.{name}: missing string"))?;

            if rust_json != nix_json {
                return Err(parity_diff(name, arch, &rust_json, nix_json));
            }

            let digest = evaluated
                .generation_blake3
                .get(..16)
                .ok_or_else(|| format!("short generation digest for {name} ({arch})"))?;
            println!("  [PARITY GREEN] {name} ({arch}) -> BLAKE3 {digest}");
            report.positive += 1;
        }

        for (name, expected_code) in NEGATIVE_FIXTURES {
            let fixture = fixtures_dir.join(name);
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;

            match evaluate_node_config(&loader, fixture_str, arch) {
                Ok(_) => {
                    return Err(format!(
                        "[RUST FALSE PASS] {name} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                    ));
                }
                Err(error) if error.schema_code() == Some(*expected_code) => {}
                Err(error) => {
                    return Err(format!(
                        "[RUST CODE MISMATCH] {name} ({arch}): expected [{expected_code}], got {error}"
                    ));
                }
            }

            let entry = nix_negative
                .get(*name)
                .and_then(Value::as_object)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}: missing object"))?;
            let success = entry
                .get("success")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}.success: missing bool"))?;
            if success {
                return Err(format!(
                    "[NIX FALSE PASS] {name} ({arch}) unexpectedly succeeded; expected [{expected_code}]"
                ));
            }

            let codes = entry
                .get("codes")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("matrix.{arch}.negative.{name}.codes: missing list"))?;
            let codes: Vec<&str> = codes.iter().filter_map(Value::as_str).collect();
            if codes.len() != 1 || codes[0] != *expected_code {
                return Err(format!(
                    "[NIX CODE MISMATCH] {name} ({arch}): expected [{expected_code}], got {codes:?}"
                ));
            }

            println!("  [TRAP GREEN]   {name} ({arch}) -> rejected with [{expected_code}]");
            report.negative += 1;
        }
    }

    for arch in ARCHES {
        let nix_fleet = fleet
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("fleet.{arch}: missing object"))?;

        for node in FLEET_NODES {
            let fixture = fixtures_dir.join(format!("fleet-acme/{node}.nix"));
            let fixture_str = fixture
                .to_str()
                .ok_or_else(|| format!("fixture path is not UTF-8: {}", fixture.display()))?;
            let evaluated = evaluate_node_config(&loader, fixture_str, arch)
                .map_err(|error| format!("[RUST FAIL] fleet-acme/{node}.nix ({arch}): {error}"))?;
            let rust_json = evaluated.spec.to_canonical_json();
            let nix_json = nix_fleet
                .get(*node)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("fleet.{arch}.{node}: missing string"))?;

            if rust_json != nix_json {
                return Err(parity_diff(
                    &format!("fleet-acme/{node}.nix"),
                    arch,
                    &rust_json,
                    nix_json,
                ));
            }

            println!("  [FLEET GREEN]  fleet-acme/{node}.nix ({arch}) -> evalR9Fleet matches");
            report.fleet_nodes += 1;
        }
    }

    for arch in ARCHES {
        let arch_cases = fleet_negative
            .get(*arch)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("fleetNegative.{arch}: missing object"))?;

        for (case, expected_code) in FLEET_NEGATIVE_CASES {
            let entry = arch_cases
                .get(*case)
                .and_then(Value::as_object)
                .ok_or_else(|| format!("fleetNegative.{arch}.{case}: missing object"))?;
            if entry.get("ok").and_then(Value::as_bool) != Some(false) {
                return Err(format!(
                    "[FLEET FALSE PASS] {case} ({arch}) unexpectedly passed; expected [{expected_code}]"
                ));
            }

            let tag = format!("[{expected_code}]");
            let errors = entry
                .get("errors")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("fleetNegative.{arch}.{case}.errors: missing list"))?;
            if !errors.iter().filter_map(Value::as_str).any(|error| error.starts_with(&tag)) {
                return Err(format!(
                    "[FLEET CODE MISMATCH] {case} ({arch}): expected {tag}, got {errors:?}"
                ));
            }

            println!("  [FLEET TRAP]   {case} ({arch}) -> rejected with {tag}");
            report.fleet_negative += 1;
        }
    }

    Ok(report)
}

pub fn run_flake_check() -> Result<(), String> {
    let _guard = lock_nix_gate();
    let root = repo_root();
    nix_flake_check(&root.join("gates/nixcfg"), &root)
}

pub fn check_fixture_corpus() -> Result<(), String> {
    let fixtures_dir = repo_root().join("gates/nixcfg/fixtures");

    for name in POSITIVE_FIXTURES {
        let path = fixtures_dir.join(name);
        if !path.is_file() {
            return Err(format!("listed positive fixture is missing: {name}"));
        }
    }
    for (name, _) in NEGATIVE_FIXTURES {
        let path = fixtures_dir.join(name);
        if !path.is_file() {
            return Err(format!("listed negative fixture is missing: {name}"));
        }
    }
    for node in FLEET_NODES {
        let path = fixtures_dir.join(format!("fleet-acme/{node}.nix"));
        if !path.is_file() {
            return Err(format!("listed fleet node fixture is missing: fleet-acme/{node}.nix"));
        }
    }

    let root_positive: BTreeSet<String> = scan_fixtures(&fixtures_dir, "valid-")?;
    let root_negative: BTreeSet<String> = scan_fixtures(&fixtures_dir, "invalid-")?;

    for name in &root_positive {
        if !POSITIVE_FIXTURES.contains(&name.as_str()) {
            return Err(format!("unlisted positive fixture: {name}"));
        }
    }
    for name in &root_negative {
        if !NEGATIVE_FIXTURES.iter().any(|(listed, _)| listed == name) {
            return Err(format!("unlisted negative fixture: {name}"));
        }
    }

    Ok(())
}

fn scan_fixtures(dir: &Path, prefix: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let entries =
        fs::read_dir(dir).map_err(|error| format!("failed to read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read fixture entry: {error}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && name.ends_with(".nix") {
            names.insert(name);
        }
    }
    Ok(names)
}

fn nix_eval(root: &Path) -> Result<Value, String> {
    let eval_file = root.join("gates/nixcfg/eval-parity.nix");
    let expr = format!("import {} {{ repoRoot = {}; }}", eval_file.display(), root.display());
    let output = Command::new("nix")
        .args([
            "eval",
            "--json",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            "--expr",
            &expr,
        ])
        .current_dir(root)
        .output()
        .map_err(|error| format!("failed to spawn `nix eval`: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "`nix eval --expr` failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    serde_json::from_slice(&output.stdout).map_err(|error| {
        format!(
            "`nix eval --expr` returned invalid JSON: {error}\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn nix_flake_check(flake_dir: &Path, root: &Path) -> Result<(), String> {
    let flake_ref = format!("path:{}", flake_dir.display());
    let output = Command::new("nix")
        .args([
            "flake",
            "check",
            "--no-build",
            "--offline",
            "--impure",
            "--extra-experimental-features",
            "nix-command flakes",
            &flake_ref,
        ])
        .env("R9_NIXCFG_REPO_ROOT", root)
        .current_dir(flake_dir)
        .output()
        .map_err(|error| format!("failed to spawn `nix flake check`: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "`nix flake check --no-build` failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

fn parity_diff(name: &str, arch: &str, rust_json: &str, nix_json: &str) -> String {
    let mut message = format!(
        "PARITY DRIFT on {name} (arch={arch}):\n  r9-nixcfg : {rust_json}\n  nix eval  : {nix_json}\n"
    );

    match (serde_json::from_str::<Value>(rust_json), serde_json::from_str::<Value>(nix_json)) {
        (Ok(rust), Ok(nix)) => {
            let mut diffs = Vec::new();
            diff_value("", &rust, &nix, &mut diffs);
            if diffs.is_empty() {
                message.push_str("  (parsed values are equal; byte-level difference remains)\n");
            } else {
                message.push_str("  key-path diff:\n");
                for diff in diffs.iter().take(40) {
                    message.push_str("    ");
                    message.push_str(diff);
                    message.push('\n');
                }
                if diffs.len() > 40 {
                    message.push_str(&format!("    ... {} more differences\n", diffs.len() - 40));
                }
            }
        }
        _ => message.push_str("  (at least one side is not valid JSON)\n"),
    }

    message
}

fn diff_value(path: &str, rust: &Value, nix: &Value, diffs: &mut Vec<String>) {
    match (rust, nix) {
        (Value::Object(rust_map), Value::Object(nix_map)) => {
            let keys: BTreeSet<&String> = rust_map.keys().chain(nix_map.keys()).collect();
            for key in keys {
                let child = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                match (rust_map.get(key), nix_map.get(key)) {
                    (Some(rust_value), Some(nix_value)) => {
                        diff_value(&child, rust_value, nix_value, diffs);
                    }
                    (Some(rust_value), None) => {
                        diffs.push(format!("{child}: only r9-nixcfg has {rust_value}"));
                    }
                    (None, Some(nix_value)) => {
                        diffs.push(format!("{child}: only nix eval has {nix_value}"));
                    }
                    (None, None) => {}
                }
            }
        }
        (Value::Array(rust_items), Value::Array(nix_items)) => {
            for index in 0..rust_items.len().max(nix_items.len()) {
                let child = format!("{path}[{index}]");
                match (rust_items.get(index), nix_items.get(index)) {
                    (Some(rust_value), Some(nix_value)) => {
                        diff_value(&child, rust_value, nix_value, diffs);
                    }
                    (Some(rust_value), None) => {
                        diffs.push(format!("{child}: only r9-nixcfg has {rust_value}"));
                    }
                    (None, Some(nix_value)) => {
                        diffs.push(format!("{child}: only nix eval has {nix_value}"));
                    }
                    (None, None) => {}
                }
            }
        }
        _ => {
            if rust != nix {
                diffs.push(format!("{path}: r9-nixcfg={rust} nix={nix}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_path_diff_reports_nested_objects_and_arrays() {
        let rust = serde_json::json!({
            "authority": { "activeSigningKid": 2 },
            "kernelParams": [ "console=0", "baud=115200" ],
        });
        let nix = serde_json::json!({
            "authority": { "activeSigningKid": 1 },
            "kernelParams": [ "console=0", "baud=9600" ],
        });

        let mut diffs = Vec::new();
        diff_value("", &rust, &nix, &mut diffs);

        assert!(diffs.iter().any(|diff| diff.starts_with("authority.activeSigningKid:")));
        assert!(diffs.iter().any(|diff| diff.starts_with("kernelParams[1]:")));
    }
}
