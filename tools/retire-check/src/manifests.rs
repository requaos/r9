//! RETIRE-02 — the staged root images carry no Harvey C binary beyond the
//! named bootstrap set.
//!
//! Every `xtask/manifests/{amd64,arm64}/*.toml` entry is parsed without a
//! TOML crate and classified as `R9_NATIVE`, `CARRIED_BOOTSTRAP`, or
//! `HARVEY_REMAINING`.  The gate only counts entries that are actually
//! staged (`[[file]]` and `[[tree]]` members); the tier-0 `[[library]]`
//! audit table is classified too but is not an image member.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::report::{Finding, RequirementReport};
use crate::text;

const ID: &str = "RETIRE-02";
const TITLE: &str = "No Harvey C binary beyond the named bootstrap set";

/// The explicit carried-bootstrap allow-list: Plan 9's compilers and classic
/// APE headers and archives.
const BOOTSTRAP_COMPILERS: [&str; 6] = ["6c", "6a", "6l", "7c", "7a", "7l"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryClass {
    R9Native,
    CarriedBootstrap,
    HarveyRemaining,
}

impl BinaryClass {
    pub fn as_str(self) -> &'static str {
        match self {
            BinaryClass::R9Native => "R9_NATIVE",
            BinaryClass::CarriedBootstrap => "CARRIED_BOOTSTRAP",
            BinaryClass::HarveyRemaining => "HARVEY_REMAINING",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BinaryEntry {
    pub manifest: String,
    pub arch: String,
    pub image: String,
    pub path: String,
    pub source: String,
    pub from: String,
    pub mode: Option<String>,
    pub replaces: Option<String>,
    pub class: BinaryClass,
    /// `[[library]]` rows are audit-only until `in_image` (which schema 1
    /// forbids today) makes them image members.
    pub staged: bool,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct LibraryRow {
    pub manifest: String,
    pub name: String,
    pub from: String,
    pub source: String,
    pub in_image: bool,
    pub class: BinaryClass,
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub manifests: Vec<ManifestInfo>,
    pub binaries: Vec<BinaryEntry>,
    pub libraries: Vec<LibraryRow>,
    pub findings: Vec<Finding>,
}

impl Scan {
    pub fn staged(&self) -> impl Iterator<Item = &BinaryEntry> {
        self.binaries.iter().filter(|entry| entry.staged)
    }

    pub fn count(&self, class: BinaryClass) -> u64 {
        self.staged().filter(|entry| entry.class == class).count() as u64
    }

    pub fn unique_from(&self, class: BinaryClass) -> BTreeSet<String> {
        self.staged().filter(|entry| entry.class == class).map(|entry| entry.from.clone()).collect()
    }
}

#[derive(Clone, Debug)]
pub struct ManifestInfo {
    pub path: String,
    pub arch: String,
    pub image: String,
    pub files: u64,
    pub libraries: u64,
}

#[derive(Clone, Debug)]
struct Section {
    kind: String,
    line: usize,
    fields: BTreeMap<String, (String, usize)>,
}

impl Section {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(|(value, _)| value.as_str())
    }

    fn field_line(&self, name: &str) -> usize {
        self.fields.get(name).map(|(_, line)| *line).unwrap_or(self.line)
    }
}

pub fn scan(root: &Path) -> Scan {
    let mut scan = Scan::default();
    let mut paths = Vec::new();
    for arch in ["amd64", "arm64"] {
        let dir = root.join("xtask/manifests").join(arch);
        if !dir.is_dir() {
            scan.findings.push(
                Finding::warning(format!(
                    "manifest directory {} is missing",
                    text::relative(root, &dir)
                ))
                .at(text::relative(root, &dir), None),
            );
            continue;
        }
        collect_toml(&dir, &mut paths);
    }
    paths.sort();

    if paths.is_empty() {
        scan.findings.push(
            Finding::error("no xtask/manifests/{amd64,arm64}/*.toml manifests found")
                .at("xtask/manifests", None),
        );
        return scan;
    }

    for path in paths {
        parse_manifest(root, &path, &mut scan);
    }
    scan
}

fn collect_toml(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "toml") && path.is_file() {
            out.push(path);
        }
    }
}

fn parse_manifest(root: &Path, path: &Path, scan: &mut Scan) {
    let relative = text::relative(root, path);
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            scan.findings
                .push(Finding::error(format!("cannot read manifest: {error}")).at(&relative, None));
            return;
        }
    };

    let mut top: BTreeMap<String, String> = BTreeMap::new();
    let mut sections: Vec<Section> = Vec::new();
    for (index, raw) in source.lines().enumerate() {
        let line = index + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("[[") {
            let kind = trimmed.trim_start_matches("[[").trim_end_matches("]]").trim().to_string();
            sections.push(Section { kind, line, fields: BTreeMap::new() });
            continue;
        }
        if trimmed.starts_with('[') {
            sections.push(Section { kind: "table".to_string(), line, fields: BTreeMap::new() });
            continue;
        }
        let Some((key, value)) = split_key_value(trimmed) else {
            continue;
        };
        if let Some(section) = sections.last_mut() {
            section.fields.insert(key.to_string(), (value, line));
        } else {
            top.insert(key.to_string(), value);
        }
    }

    let arch = top
        .get("arch")
        .cloned()
        .or_else(|| {
            path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let image = top
        .get("image")
        .cloned()
        .or_else(|| path.file_stem().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "unknown".to_string());

    let mut files = 0u64;
    let mut libraries = 0u64;
    for section in &sections {
        match section.kind.as_str() {
            "file" => {
                files += 1;
                let path_value = section.field("path").unwrap_or("").to_string();
                let source_value = section.field("source").unwrap_or("harvey").to_string();
                let from = section.field("from").unwrap_or("").to_string();
                let mode = section.field("mode").map(ToString::to_string);
                let replaces = section.field("replaces").map(ToString::to_string);
                if is_binary_file(&source_value, &path_value, &from, mode.as_deref()) {
                    let class = classify(&source_value, &path_value, &from);
                    scan.binaries.push(BinaryEntry {
                        manifest: relative.clone(),
                        arch: arch.clone(),
                        image: image.clone(),
                        path: path_value,
                        source: source_value,
                        from,
                        mode,
                        replaces,
                        class,
                        staged: true,
                        line: section.field_line("path"),
                    });
                }
            }
            "library" => {
                libraries += 1;
                let name = section.field("name").unwrap_or("").to_string();
                let from = section.field("from").unwrap_or("").to_string();
                let source_value = section.field("source").unwrap_or("harvey").to_string();
                let in_image = section
                    .field("in_image")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true"));
                let class = classify(&source_value, &name, &from);
                scan.libraries.push(LibraryRow {
                    manifest: relative.clone(),
                    name,
                    from,
                    source: source_value,
                    in_image,
                    class,
                });
                if in_image {
                    let class = scan.libraries.last().map(|row| row.class);
                    if let Some(class) = class {
                        scan.binaries.push(BinaryEntry {
                            manifest: relative.clone(),
                            arch: arch.clone(),
                            image: image.clone(),
                            path: section.field("name").unwrap_or("").to_string(),
                            source: section.field("source").unwrap_or("harvey").to_string(),
                            from: section.field("from").unwrap_or("").to_string(),
                            mode: None,
                            replaces: None,
                            class,
                            staged: true,
                            line: section.field_line("name"),
                        });
                    }
                }
            }
            "tree" => {
                files += 1;
                let tree_path = section.field("path").unwrap_or("").to_string();
                let tree_from = section.field("from").unwrap_or("").to_string();
                let members = section.field("members").unwrap_or("");
                let members_path = path.parent().unwrap_or(Path::new(".")).join(members);
                if let Ok(member_source) = fs::read_to_string(&members_path) {
                    for member_line in member_source.lines() {
                        let fields: Vec<&str> = member_line.split_whitespace().collect();
                        if fields.len() < 5 || fields[0] != "f" {
                            continue;
                        }
                        let rel = fields[1];
                        let mode = fields[4];
                        let staged_path = format!("{tree_path}/{rel}");
                        let from = format!("{tree_from}/{rel}");
                        if is_binary_file("harvey", &staged_path, &from, Some(mode)) {
                            let class = classify("harvey", &staged_path, &from);
                            scan.binaries.push(BinaryEntry {
                                manifest: relative.clone(),
                                arch: arch.clone(),
                                image: image.clone(),
                                path: staged_path,
                                source: "harvey".to_string(),
                                from,
                                mode: Some(mode.to_string()),
                                replaces: None,
                                class,
                                staged: true,
                                line: section.field_line("members"),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    scan.manifests.push(ManifestInfo { path: relative.clone(), arch, image, files, libraries });

    if files == 0 && libraries == 0 {
        scan.findings.push(
            Finding::warning("manifest stages no [[file]] or [[tree]] entries").at(relative, None),
        );
    }
}

fn split_key_value(line: &str) -> Option<(&str, String)> {
    let mut in_string = false;
    let mut escaped = false;
    let mut equals = None;
    let mut comment = line.len();
    for (index, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
        } else if ch == '#' {
            comment = index;
            break;
        } else if ch == '=' && equals.is_none() {
            equals = Some(index);
        }
    }
    let equals = equals?;
    let key = line[..equals].trim();
    if key.is_empty() {
        return None;
    }
    let raw = line[equals + 1..comment].trim();
    Some((key, unquote(raw)))
}

fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut value = String::with_capacity(inner.len());
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                match ch {
                    'n' => value.push('\n'),
                    'r' => value.push('\r'),
                    't' => value.push('\t'),
                    '"' => value.push('"'),
                    '\\' => value.push('\\'),
                    other => value.push(other),
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                value.push(ch);
            }
        }
        value
    } else {
        trimmed.to_string()
    }
}

fn is_binary_file(source: &str, path: &str, from: &str, mode: Option<&str>) -> bool {
    let exec = mode.is_some_and(text::is_executable_mode);
    match source {
        "harvey" => {
            if is_text_script(path, from) {
                return false;
            }
            if from.ends_with(".a") || from.ends_with(".o") || from.ends_with(".so") {
                return true;
            }
            if exec {
                return true;
            }
            looks_like_binary_location(path, from)
        }
        "rust" => {
            exec || from.ends_with(".elf")
                || from.ends_with(".a")
                || path.starts_with("/bin/")
                || path.starts_with("/boot/")
        }
        "generated" | "workspace" | "tree" => {
            exec || from.ends_with(".elf") || from.ends_with(".a")
        }
        _ => false,
    }
}

fn is_text_script(path: &str, from: &str) -> bool {
    if path.starts_with("/rc/") || from.contains("/rc/") || from.starts_with("rc/") {
        return true;
    }
    if path.starts_with("/bin/service/") || from.contains("/bin/service/") {
        return true;
    }
    if (path.starts_with("/lib/") || from.contains("/lib/")) && !from.ends_with(".a") {
        return true;
    }
    if from.contains("/sys/include/") || path.starts_with("/sys/include/") {
        return true;
    }
    let base = from.rsplit('/').next().unwrap_or(from);
    let extension = base.rsplit_once('.').map(|(_, ext)| ext);
    matches!(
        extension,
        Some(
            "md" | "txt"
                | "template"
                | "members"
                | "s"
                | "c"
                | "h"
                | "y"
                | "l"
                | "7"
                | "6"
                | "mk"
                | "req"
                | "rc"
        )
    )
}

fn looks_like_binary_location(path: &str, from: &str) -> bool {
    if from.starts_with("amd64/bin/")
        || from.starts_with("arm64/bin/")
        || path.starts_with("/amd64/bin/")
        || path.starts_with("/arm64/bin/")
        || path.starts_with("/bin/")
    {
        return true;
    }
    if from.starts_with("build/") && (from.contains("/out/") || from.contains("/smoke-out/")) {
        return true;
    }
    if from == "amd64/init" || from == "arm64/init" {
        return true;
    }
    path == "/boot/boot"
        || path == "/boot/paqfs"
        || path
            .strip_prefix("/boot/tcp")
            .is_some_and(|rest| rest.chars().all(|ch| ch.is_ascii_digit()))
}

fn classify(source: &str, path: &str, from: &str) -> BinaryClass {
    // Phase 16 vendored the six carried compilers into `sys/bootstrap/`:
    // a workspace entry there is the same carried bootstrap supply, not an
    // r9-native replacement.
    if is_workspace_bootstrap(source, from) {
        return BinaryClass::CarriedBootstrap;
    }
    if source != "harvey" {
        return BinaryClass::R9Native;
    }
    if is_carried_bootstrap(path, from) {
        BinaryClass::CarriedBootstrap
    } else {
        BinaryClass::HarveyRemaining
    }
}

fn is_workspace_bootstrap(source: &str, from: &str) -> bool {
    if source != "workspace" {
        return false;
    }
    let under = from.strip_prefix("./").unwrap_or(from).starts_with("sys/bootstrap/");
    under && BOOTSTRAP_COMPILERS.contains(&from.rsplit('/').next().unwrap_or(from))
}

fn is_carried_bootstrap(path: &str, from: &str) -> bool {
    let base = from.rsplit('/').next().unwrap_or(from);
    let path_base = path.rsplit('/').next().unwrap_or(path);
    if BOOTSTRAP_COMPILERS.contains(&base) || BOOTSTRAP_COMPILERS.contains(&path_base) {
        return true;
    }
    if matches!(
        base,
        "h6c" | "h6a" | "h6l" | "h7c" | "h7a" | "h7l" | "libap.a" | "libape.a" | "libapex.a"
    ) || matches!(path_base, "libap.a" | "libape.a" | "libapex.a")
    {
        return true;
    }
    let ape_component = from
        .split('/')
        .chain(path.split('/'))
        .any(|component| component == "ape" || component == "apex");
    let ape_include = from.contains("sys/include/ape/") || path.contains("sys/include/ape/");
    ape_component || ape_include
}

pub fn audit(root: &Path) -> RequirementReport {
    let scan = scan(root);
    let mut report = RequirementReport::new(ID, TITLE);
    for finding in &scan.findings {
        report = report.finding(finding.clone());
    }

    let staged: Vec<&BinaryEntry> = scan.staged().collect();
    let native = scan.count(BinaryClass::R9Native);
    let bootstrap = scan.count(BinaryClass::CarriedBootstrap);
    let remaining = scan.count(BinaryClass::HarveyRemaining);
    let harvey_source = scan.unique_from(BinaryClass::HarveyRemaining).len() as u64
        + scan.unique_from(BinaryClass::CarriedBootstrap).len() as u64;
    let remaining_unique = scan.unique_from(BinaryClass::HarveyRemaining).len() as u64;
    let bootstrap_unique = scan.unique_from(BinaryClass::CarriedBootstrap).len() as u64;
    let audit_rows = scan.libraries.iter().filter(|row| !row.in_image).count() as u64;
    let audit_harvey = scan
        .libraries
        .iter()
        .filter(|row| !row.in_image && row.class == BinaryClass::HarveyRemaining)
        .count() as u64;

    let manifest_remaining: BTreeMap<String, Vec<&BinaryEntry>> = staged
        .iter()
        .filter(|entry| entry.class == BinaryClass::HarveyRemaining)
        .fold(BTreeMap::new(), |mut map, entry| {
            map.entry(entry.manifest.clone()).or_default().push(entry);
            map
        });

    for (manifest, entries) in &manifest_remaining {
        let names: BTreeSet<&str> = entries.iter().map(|entry| entry.from.as_str()).collect();
        let mut sample: Vec<&str> = names.iter().copied().take(12).collect();
        sample.sort_unstable();
        let more = names.len().saturating_sub(sample.len());
        let suffix = if more > 0 { format!(" (+{more} more)") } else { String::new() };
        report = report.finding(
            Finding::error(format!(
                "{manifest} still stages {} Harvey binaries: {}{}",
                names.len(),
                sample.join(", "),
                suffix
            ))
            .at(manifest, None),
        );
    }

    let remaining_by_from: BTreeMap<&str, BTreeSet<&str>> = staged
        .iter()
        .filter(|entry| entry.class == BinaryClass::HarveyRemaining)
        .fold(BTreeMap::new(), |mut map, entry| {
            map.entry(entry.from.as_str()).or_default().insert(entry.manifest.as_str());
            map
        });
    for (from, manifests) in &remaining_by_from {
        let staged_at: BTreeSet<&str> = staged
            .iter()
            .filter(|entry| entry.from == *from && entry.class == BinaryClass::HarveyRemaining)
            .map(|entry| entry.path.as_str())
            .collect();
        report = report.detail(format!(
            "HARVEY_REMAINING {from} -> {} [{} manifests]",
            staged_at.into_iter().collect::<Vec<_>>().join(", "),
            manifests.len()
        ));
    }

    for entry in staged.iter().filter(|entry| entry.class == BinaryClass::CarriedBootstrap) {
        report = report.detail(format!(
            "CARRIED_BOOTSTRAP {} ({} in {})",
            entry.from, entry.path, entry.manifest
        ));
    }

    for (manifest, entries) in &manifest_remaining {
        report =
            report.detail(format!("{manifest}: {} staged HARVEY_REMAINING entries", entries.len()));
    }

    let summary = format!(
        "{} staged binary entries: {} R9_NATIVE, {} CARRIED_BOOTSTRAP, {} HARVEY_REMAINING \
         ({} Harvey-source binaries; {} still pending Phase 11/12 swap)",
        staged.len(),
        native,
        bootstrap,
        remaining,
        harvey_source,
        remaining_unique
    );

    report = report
        .summary(summary)
        .count("manifests", scan.manifests.len() as u64)
        .count("binary_entries", staged.len() as u64)
        .count("r9_native_entries", native)
        .count("carried_bootstrap_entries", bootstrap)
        .count("harvey_remaining_entries", remaining)
        .count("harvey_source_binaries", harvey_source)
        .count("carried_bootstrap_binaries", bootstrap_unique)
        .count("harvey_remaining_binaries", remaining_unique)
        .count("library_audit_rows", audit_rows)
        .count("library_audit_harvey", audit_harvey);

    if staged.is_empty() {
        report = report.finding(Finding::info("no staged binary entries found"));
    }
    if manifest_remaining.is_empty() && remaining == 0 && !staged.is_empty() {
        report =
            report.finding(Finding::info("every staged binary is R9_NATIVE or CARRIED_BOOTSTRAP"));
    }

    report
}
