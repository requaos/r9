//! Live-repository integration: RETIRE-01 must PASS on today's r9 tree,
//! and the exact live burn-down counts for RETIRE-02..RETIRE-05 are printed.

use std::path::PathBuf;
use std::process::Command;

use retire_check::{Report, Status, check};

fn live_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().and_then(|path| path.parent()).expect("repository root").to_path_buf()
}

fn counts(report: &Report, id: &str) -> String {
    let requirement = report.requirement(id).expect("requirement");
    requirement
        .counts
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn live_retire_01_passes_and_prints_the_burn_down() {
    let root = live_root();
    let report = check(&root);
    let retire_01 = report.requirement("RETIRE-01").expect("RETIRE-01");
    println!(
        "live RETIRE-01: {} ({} devices, {} clean, {} open)",
        retire_01.status().as_str(),
        retire_01.counts.get("devices"),
        retire_01.counts.get("clean"),
        retire_01.counts.get("open")
    );
    for id in ["RETIRE-02", "RETIRE-03", "RETIRE-04", "RETIRE-05"] {
        let requirement = report.requirement(id).expect("requirement");
        println!(
            "live {id}: {} — {} | {}",
            requirement.status().as_str(),
            requirement.summary,
            counts(&report, id)
        );
    }
    assert_eq!(
        retire_01.status(),
        Status::Pass,
        "RETIRE-01 must pass on the live tree: {:#?}",
        retire_01.findings
    );
    assert!(retire_01.counts.get("devices") >= 15);
    assert_eq!(report.requirements.len(), 5);
}

#[test]
fn live_cli_report_mode_is_zero_and_check_retire_01_gates_green() {
    let root = live_root();
    let binary = env!("CARGO_BIN_EXE_retire-check");

    let report = Command::new(binary).arg("--root").arg(&root).output().expect("run retire-check");
    assert!(
        report.status.success(),
        "report mode must exit 0: {}",
        String::from_utf8_lossy(&report.stderr)
    );
    let stdout = String::from_utf8_lossy(&report.stdout);
    assert!(stdout.contains("RETIRE-01  PASS"), "{stdout}");
    assert!(stdout.contains("Phase 16 Harvey Retirement"), "{stdout}");

    let checked = Command::new(binary)
        .arg("--root")
        .arg(&root)
        .arg("--check")
        .arg("retire-01")
        .output()
        .expect("run retire-check --check retire-01");
    assert!(
        checked.status.success(),
        "RETIRE-01 must gate green: {}",
        String::from_utf8_lossy(&checked.stderr)
    );

    let json = Command::new(binary)
        .arg("--root")
        .arg(&root)
        .arg("--json")
        .output()
        .expect("run retire-check --json");
    assert!(json.status.success(), "JSON report mode must exit 0");
    let json_stdout = String::from_utf8_lossy(&json.stdout);
    assert!(json_stdout.contains("\"id\": \"RETIRE-01\""), "{json_stdout}");
    assert!(json_stdout.contains("\"status\": \"PASS\""), "{json_stdout}");
    assert!(json_stdout.contains("\"harvey_remaining_binaries\""), "{json_stdout}");
}
