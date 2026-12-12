//! RETIRE-03 and RETIRE-05 — the self-hosting supply is intact and no
//! Harvey tree is required, then Harvey is gone and the README says so.
//!
//! RETIRE-03 checks the vendored APEX runtime, the r9 toolchain harness and
//! the carried bootstrap compilers the manifests stage.  It also records that
//! `vendor/harvey/` is absent, because the requirement begins "with the
//! Harvey tree absent".  RETIRE-05 checks removal, the archive banner and the
//! read-only archival record.

use std::fs;
use std::path::Path;

use crate::manifests::{self, BinaryClass};
use crate::report::{Finding, RequirementReport};
use crate::text;

const RETIRE_03: &str = "RETIRE-03";
const RETIRE_03_TITLE: &str = "Self-hosting supply works with the Harvey tree absent";
const RETIRE_05: &str = "RETIRE-05";
const RETIRE_05_TITLE: &str = "vendor/harvey is removed and the README carries the banner";

const APEX_REQUIRED: [&str; 14] = [
    "README.md",
    "Makefile",
    "flake.nix",
    "include",
    "ld",
    "runtime",
    "sys/r9_sys.h",
    "arch/x86_64/syscall_stubs.S",
    "arch/aarch64/syscall_stubs.S",
    "runtime/apex_r9_runtime.c",
    "runtime/apex_r9_alloc.c",
    "runtime/apex_cxx.cpp",
    "tests/verify.sh",
    "tests/check_elf.sh",
];

const TOOLCHAIN_REQUIRED: [&str; 6] = [
    "README.md",
    "specs/x86_64-unknown-r9.json",
    "specs/aarch64-unknown-r9.json",
    "crates/r9-elfcheck/Cargo.toml",
    "crates/r9-elfcheck/src/lib.rs",
    "tests/cross_check.sh",
];

const BOOTSTRAP_REQUIRED: [&str; 6] = ["6a", "6c", "6l", "7a", "7c", "7l"];

pub fn audit_retire_03(root: &Path) -> RequirementReport {
    let mut report = RequirementReport::new(RETIRE_03, RETIRE_03_TITLE);
    let apex = root.join("vendor/apex");
    let toolchain = root.join("tools/r9-toolchain");
    let harvey = root.join("vendor/harvey");

    let apex_present = apex.is_dir();
    let mut apex_passed = 0u64;
    let mut apex_checks = 0u64;
    if apex_present {
        for relative in APEX_REQUIRED {
            apex_checks += 1;
            let path = apex.join(relative);
            if path.exists() {
                apex_passed += 1;
            } else {
                report = report.finding(
                    Finding::error(format!("vendor/apex is missing {relative}"))
                        .at(text::relative(root, &path), None),
                );
            }
        }
        let headers = count_extension(&apex.join("include"), "h");
        let x86 = file_len(&apex.join("build/x86_64/libapex.a"));
        let arm = file_len(&apex.join("build/aarch64/libapex.a"));
        report = report.detail(format!(
            "vendor/apex: {headers} headers; built libapex.a x86_64={x86} B aarch64={arm} B \
             (build outputs are optional)"
        ));
    } else {
        report = report.finding(Finding::error("vendor/apex is missing").at("vendor/apex", None));
    }

    let toolchain_present = toolchain.is_dir();
    let mut toolchain_passed = 0u64;
    let mut toolchain_checks = 0u64;
    if toolchain_present {
        for relative in TOOLCHAIN_REQUIRED {
            toolchain_checks += 1;
            let path = toolchain.join(relative);
            if path.exists() {
                toolchain_passed += 1;
            } else {
                report = report.finding(
                    Finding::error(format!("tools/r9-toolchain is missing {relative}"))
                        .at(text::relative(root, &path), None),
                );
            }
        }
        for (name, arch) in [
            ("x86_64-unknown-r9.json", "\"arch\": \"x86_64\""),
            ("aarch64-unknown-r9.json", "\"arch\": \"aarch64\""),
        ] {
            let path = toolchain.join("specs").join(name);
            match fs::read_to_string(&path) {
                Ok(source) => {
                    let missing: Vec<&str> = [
                        "\"linker\": \"rust-lld\"",
                        "\"os\": \"r9\"",
                        "\"relocation-model\": \"static\"",
                        arch,
                    ]
                    .into_iter()
                    .filter(|needle| !source.contains(needle))
                    .collect();
                    if missing.is_empty() {
                        report = report.detail(format!("r9-toolchain spec {name}: intact"));
                    } else {
                        report = report.finding(
                            Finding::error(format!(
                                "r9-toolchain spec {name} is missing {}",
                                missing.join(", ")
                            ))
                            .at(text::relative(root, &path), None),
                        );
                    }
                }
                Err(error) => {
                    report = report.finding(
                        Finding::error(format!("cannot read spec {name}: {error}"))
                            .at(text::relative(root, &path), None),
                    );
                }
            }
        }
    } else {
        report = report.finding(
            Finding::error("tools/r9-toolchain is missing").at("tools/r9-toolchain", None),
        );
    }

    let scan = manifests::scan(root);
    let mut bootstrap_present = Vec::new();
    let mut bootstrap_missing = Vec::new();
    let mut ape_entries = 0u64;
    for compiler in BOOTSTRAP_REQUIRED {
        let found = scan.staged().any(|entry| {
            entry.class == BinaryClass::CarriedBootstrap
                && entry.from.rsplit('/').next() == Some(compiler)
        });
        if found {
            bootstrap_present.push(compiler);
        } else {
            bootstrap_missing.push(compiler);
            report = report.finding(Finding::error(format!(
                "bootstrap compiler {compiler} is not staged in any manifest"
            )));
        }
    }
    for entry in scan.staged() {
        if entry.class == BinaryClass::CarriedBootstrap
            && (entry.from.contains("ape/") || entry.path.contains("ape/"))
            && !BOOTSTRAP_REQUIRED.contains(&entry.from.rsplit('/').next().unwrap_or(""))
        {
            ape_entries += 1;
        }
    }

    let harvey_absent = !harvey.exists();
    if !harvey_absent {
        report = report.finding(
            Finding::error("vendor/harvey still exists; RETIRE-03 requires it absent")
                .at("vendor/harvey", None),
        );
    }

    report = report.detail(format!(
        "bootstrap compilers: present [{}], missing [{}]",
        bootstrap_present.join(", "),
        bootstrap_missing.join(", ")
    ));
    report = report
        .detail(format!("vendor/harvey: {}", if harvey_absent { "absent" } else { "present" }));

    let missing = bootstrap_missing.len();
    let summary = format!(
        "vendor/apex {apex_passed}/{apex_checks} intact, r9-toolchain \
         {toolchain_passed}/{toolchain_checks} present, bootstrap {}/{} staged{}",
        BOOTSTRAP_REQUIRED.len() - missing,
        BOOTSTRAP_REQUIRED.len(),
        if harvey_absent {
            ", Harvey tree absent".to_string()
        } else {
            ", Harvey tree still present".to_string()
        }
    );

    report
        .summary(summary)
        .count("apex_checks", apex_checks)
        .count("apex_passed", apex_passed)
        .count("toolchain_checks", toolchain_checks)
        .count("toolchain_passed", toolchain_passed)
        .count("bootstrap_required", BOOTSTRAP_REQUIRED.len() as u64)
        .count("bootstrap_present", (BOOTSTRAP_REQUIRED.len() - missing) as u64)
        .count("classic_ape_entries", ape_entries)
        .count("harvey_tree_absent", u64::from(harvey_absent))
}

pub fn audit_retire_05(root: &Path) -> RequirementReport {
    let mut report = RequirementReport::new(RETIRE_05, RETIRE_05_TITLE);
    let harvey = root.join("vendor/harvey");
    let readme = root.join("README.md");

    let harvey_absent = !harvey.exists();
    if harvey_absent {
        report = report.detail("vendor/harvey: absent");
    } else {
        report =
            report.finding(Finding::error("vendor/harvey still exists").at("vendor/harvey", None));
    }

    let banner = match fs::read_to_string(&readme) {
        Ok(source) => find_banner(&source),
        Err(error) => {
            report = report.finding(
                Finding::error(format!("cannot read README.md: {error}")).at("README.md", None),
            );
            None
        }
    };

    let mut banner_ok = false;
    let mut archive_stated = false;
    if let Some((line, banner_text)) = &banner {
        banner_ok = true;
        let lower = banner_text.to_ascii_lowercase();
        archive_stated =
            lower.contains("archiv") || lower.contains("read-only") || lower.contains("readonly");
        report = report.detail(format!("README banner line {line}: {}", banner_text.trim()));
    } else {
        report = report.finding(
            Finding::error("README.md carries no retirement banner near the top or in a heading")
                .at("README.md", None),
        );
    }

    let archive_marker = root.join("HARVEY-ARCHIVED");
    let marker_ok = archive_marker.is_file();
    if marker_ok {
        report = report.detail("HARVEY-ARCHIVED marker: present");
    }
    // The banner is the local archival record; an explicit marker is the
    // alternative.  A banner that does not spell out read-only is a
    // warning, not a gate failure (the repository's archive state is
    // external to this checkout).
    let archive_recorded = banner_ok || marker_ok;
    if banner_ok && !archive_stated && !marker_ok {
        report = report.finding(
            Finding::warning("README banner does not state that Harvey is archived read-only")
                .at("README.md", None),
        );
    }

    let checks = 3u64;
    let passed = u64::from(harvey_absent) + u64::from(banner_ok) + u64::from(archive_recorded);
    let summary = format!(
        "vendor/harvey {}, README banner {}, archive record {}",
        if harvey_absent { "absent" } else { "present" },
        if banner_ok { "present" } else { "missing" },
        if archive_recorded { "present" } else { "missing" }
    );

    report
        .summary(summary)
        .count("checks", checks)
        .count("passed", passed)
        .count("open", checks - passed)
        .count("vendor_harvey_absent", u64::from(harvey_absent))
        .count("readme_banner", u64::from(banner_ok))
        .count("archive_recorded", u64::from(archive_recorded))
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn count_extension(dir: &Path, extension: &str) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == extension))
        .count() as u64
}

fn find_banner(source: &str) -> Option<(usize, String)> {
    for (index, line) in source.lines().enumerate() {
        if index >= 60 {
            break;
        }
        if let Some(text) = banner_line(line) {
            return Some((index + 1, text.to_string()));
        }
    }
    for (index, line) in source.lines().enumerate() {
        if line.trim_start().starts_with('#')
            && let Some(text) = banner_line(line)
        {
            return Some((index + 1, text.to_string()));
        }
    }
    None
}

fn banner_line(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("harvey") {
        return None;
    }
    let retires =
        ["retired", "retirement", "archived", "archive", "deprecated", "deprecation", "no longer"];
    retires.iter().any(|word| lower.contains(word)).then_some(line)
}
