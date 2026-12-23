//! Installer safety invariants that do not depend on post-install services.
//!
//! These tests run against the pure host `inst` path: dry-run staging writes
//! only configuration Nix, contains no inline secret material, and never
//! invokes `r9-rebuild` even when `--yes` is present.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use inst::wizard::{GIB, HardwareInventory, ProbedDisk, TopologyChoice};
use inst::{InstOptions, run_with};

const SECRET_MARKERS: &[&str] = &[
    "!priv=",
    "!psk=",
    "!password=",
    "dom.psk",
    "signpriv=",
    "wifi_psk",
    "password =",
    "passwd =",
];

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        ..HardwareInventory::default()
    }
}

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "r9-inst-safety-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn assert_no_secret_markers(name: &str, text: &str) {
    for marker in SECRET_MARKERS {
        assert!(
            !text.contains(marker),
            "{name} contains inline secret marker {marker:?}:\n{text}"
        );
    }
}

#[test]
fn dry_run_standalone_stages_nix_with_no_inline_secret_material() {
    let dir = temp_dir("standalone");
    let stage = dir.join("stage");
    let options = InstOptions {
        dry_run: true,
        non_interactive: true,
        stage_dir: stage.to_string_lossy().into_owned(),
        sysname: Some("pi-test".to_owned()),
        domain: Some("glenda.r9".to_owned()),
        topology: Some(TopologyChoice::StandaloneFullNode),
        arch: Some("aarch64".to_owned()),
        diskless: true,
        ..InstOptions::default()
    };

    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines[0].starts_with("OK sysname=pi-test arch=aarch64 digest="), "{lines:?}");
    assert!(lines.iter().any(|line| line.starts_with("dry-run:")), "{lines:?}");

    let hardware = fs::read_to_string(stage.join("hardware.nix")).unwrap();
    let configuration = fs::read_to_string(stage.join("configuration.nix")).unwrap();
    assert!(!hardware.trim().is_empty());
    assert!(!configuration.trim().is_empty());
    assert!(configuration.contains("sysname = \"pi-test\";"), "{configuration}");
    assert!(configuration.contains("domain = \"glenda.r9\";"), "{configuration}");
    assert_no_secret_markers("hardware.nix", &hardware);
    assert_no_secret_markers("configuration.nix", &configuration);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dry_run_join_stages_join_intent_without_secret_material() {
    let dir = temp_dir("join");
    let stage = dir.join("stage");
    let options = InstOptions {
        dry_run: true,
        non_interactive: true,
        stage_dir: stage.to_string_lossy().into_owned(),
        sysname: Some("join-test".to_owned()),
        domain: Some("acme.r9".to_owned()),
        topology: Some(TopologyChoice::JoinExistingDomain),
        arch: Some("aarch64".to_owned()),
        diskless: true,
        ..InstOptions::default()
    };

    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines[0].starts_with("OK sysname=join-test arch=aarch64 digest="), "{lines:?}");

    let hardware = fs::read_to_string(stage.join("hardware.nix")).unwrap();
    let configuration = fs::read_to_string(stage.join("configuration.nix")).unwrap();
    assert!(configuration.contains("domain = \"acme.r9\";"), "{configuration}");
    assert!(configuration.contains("mesh.join"), "{configuration}");
    assert_no_secret_markers("hardware.nix", &hardware);
    assert_no_secret_markers("configuration.nix", &configuration);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dry_run_never_invokes_rebuild_even_when_yes_is_given() {
    let dir = temp_dir("norebuild");
    let stage = dir.join("stage");
    let marker = dir.join("rebuild-ran");
    let script = dir.join("r9-rebuild-fake");
    fs::write(
        &script,
        format!("#!/bin/sh\n: > '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let options = InstOptions {
        dry_run: true,
        non_interactive: true,
        yes: true,
        stage_dir: stage.to_string_lossy().into_owned(),
        sysname: Some("dry-test".to_owned()),
        domain: Some("glenda.r9".to_owned()),
        topology: Some(TopologyChoice::StandaloneFullNode),
        arch: Some("aarch64".to_owned()),
        diskless: true,
        rebuild_bin: script.to_string_lossy().into_owned(),
        ..InstOptions::default()
    };

    let lines = run_with(&options, inventory()).unwrap();
    assert!(lines.iter().any(|line| line.starts_with("dry-run:")), "{lines:?}");
    assert!(!marker.exists(), "dry-run must not spawn r9-rebuild even with --yes");
    fs::remove_dir_all(&dir).unwrap();
}
