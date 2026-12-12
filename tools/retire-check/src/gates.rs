//! RETIRE-04 — every composed gate runs from the r9 repository without a
//! Harvey tree.
//!
//! The scanner looks for the four Harvey supply markers in `flake.nix`,
//! `nix/gates/*.sh` and `xtask/src/**/*.rs`, and classifies each gate script
//! as Harvey-free or still pulling a Harvey artifact.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::report::{Finding, RequirementReport};
use crate::text;

const ID: &str = "RETIRE-04";
const TITLE: &str = "Every composed gate runs without Harvey";

const MARKERS: [&str; 4] = ["R9_HARVEY_DIR", "HARVEY_SRC", "inputs.harvey", "R9_MKPAQFS"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
    Flake,
    Gate,
    Xtask,
}

impl TargetKind {
    fn as_str(self) -> &'static str {
        match self {
            TargetKind::Flake => "flake",
            TargetKind::Gate => "gate",
            TargetKind::Xtask => "xtask",
        }
    }
}

#[derive(Clone, Debug)]
struct Target {
    path: String,
    kind: TargetKind,
    markers: BTreeMap<&'static str, usize>,
    lines: Vec<(usize, &'static str)>,
}

impl Target {
    fn refs(&self) -> usize {
        self.markers.values().sum()
    }
}

pub fn audit(root: &Path) -> RequirementReport {
    let mut report = RequirementReport::new(ID, TITLE);
    let mut targets = Vec::new();

    let flake = root.join("flake.nix");
    if flake.is_file() {
        if let Some(target) = scan_file(root, &flake, TargetKind::Flake) {
            targets.push(target);
        }
    } else {
        report = report.finding(
            Finding::warning("flake.nix is missing; the composed-gate surface is unverifiable")
                .at("flake.nix", None),
        );
    }

    let gates_dir = root.join("nix/gates");
    if gates_dir.is_dir() {
        let mut gate_paths = Vec::new();
        if let Ok(entries) = fs::read_dir(&gates_dir) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "sh") && path.is_file() {
                    gate_paths.push(path);
                }
            }
        }
        gate_paths.sort();
        for path in gate_paths {
            if let Some(target) = scan_file(root, &path, TargetKind::Gate) {
                targets.push(target);
            }
        }
    } else {
        report = report.finding(
            Finding::warning("nix/gates is missing; no gate scripts scanned").at("nix/gates", None),
        );
    }

    let xtask_dir = root.join("xtask/src");
    if xtask_dir.is_dir() {
        let mut xtask_paths = Vec::new();
        collect_rs(&xtask_dir, &mut xtask_paths);
        xtask_paths.sort();
        for path in xtask_paths {
            if let Some(target) = scan_file(root, &path, TargetKind::Xtask) {
                targets.push(target);
            }
        }
    } else {
        report = report.finding(
            Finding::warning("xtask/src is missing; no resolver sources scanned")
                .at("xtask/src", None),
        );
    }

    if targets.is_empty() {
        return report
            .summary("no gate sources found")
            .count("scanned_files", 0)
            .count("harvey_references", 0)
            .count("gate_scripts", 0)
            .count("harvey_free_gates", 0)
            .count("open_gates", 0)
            .finding(Finding::error(
                "no flake.nix, nix/gates/*.sh or xtask/src/**/*.rs found under the root",
            ));
    }

    let mut scanned_files = 0u64;
    let mut gate_scripts = 0u64;
    let mut free_gates = 0u64;
    let mut open_gates = 0u64;
    let mut references = 0u64;
    let mut flake_references = 0u64;
    let mut xtask_references = 0u64;

    for target in &targets {
        scanned_files += 1;
        let refs = target.refs();
        references += refs as u64;
        match target.kind {
            TargetKind::Flake => flake_references += refs as u64,
            TargetKind::Xtask => xtask_references += refs as u64,
            TargetKind::Gate => {
                gate_scripts += 1;
                if refs == 0 {
                    free_gates += 1;
                } else {
                    open_gates += 1;
                }
            }
        }

        if refs > 0 {
            let marker_list = target
                .markers
                .iter()
                .map(|(marker, count)| format!("{marker} x{count}"))
                .collect::<Vec<_>>()
                .join(", ");
            let message = match target.kind {
                TargetKind::Flake => {
                    format!("flake.nix still pulls Harvey artifacts: {marker_list}")
                }
                TargetKind::Gate => {
                    format!("gate {} still pulls Harvey artifacts: {marker_list}", target.path)
                }
                TargetKind::Xtask => {
                    format!("xtask resolver {} still references Harvey: {marker_list}", target.path)
                }
            };
            report = report.finding(Finding::error(message).at(target.path.clone(), None));
        }

        if refs > 0 {
            report = report.detail(format!(
                "OPEN {} [{}] {}",
                target.path,
                target.kind.as_str(),
                target
                    .markers
                    .iter()
                    .map(|(marker, count)| format!("{marker} x{count}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            for (line, marker) in target.lines.iter().take(4) {
                report = report.detail(format!("  {}:{}  {marker}", target.path, line));
            }
        } else if target.kind == TargetKind::Gate {
            report = report.detail(format!("FREE {} [gate]", target.path));
        }
    }

    let summary = format!(
        "{references} Harvey references in {scanned_files} scanned files; \
         {free_gates} of {gate_scripts} gate scripts are Harvey-free"
    );

    report = report
        .summary(summary)
        .count("scanned_files", scanned_files)
        .count("gate_scripts", gate_scripts)
        .count("harvey_free_gates", free_gates)
        .count("open_gates", open_gates)
        .count("harvey_references", references)
        .count("flake_references", flake_references)
        .count("xtask_references", xtask_references);

    report
}

fn scan_file(root: &Path, path: &Path, kind: TargetKind) -> Option<Target> {
    let source = fs::read_to_string(path).ok()?;
    let mut markers: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut lines = Vec::new();
    for (index, line) in source.lines().enumerate() {
        for marker in MARKERS {
            if line.contains(marker) {
                *markers.entry(marker).or_insert(0) += 1;
                lines.push((index + 1, marker));
            }
        }
    }
    Some(Target { path: text::relative(root, path), kind, markers, lines })
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}
