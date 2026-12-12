//! Report model shared by the auditors, the human scoreboard and the JSON
//! dashboard feed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

/// PASS / OPEN for one retirement gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Open,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Open => "OPEN",
        }
    }
}

/// How loudly a finding speaks.  An error keeps the gate OPEN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

/// One machine-checkable observation.
#[derive(Clone, Debug)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
    pub path: Option<String>,
    pub line: Option<usize>,
}

impl Finding {
    pub fn error(message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, message: message.into(), path: None, line: None }
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, message: message.into(), path: None, line: None }
    }

    pub fn info(message: impl Into<String>) -> Self {
        Self { severity: Severity::Info, message: message.into(), path: None, line: None }
    }

    pub fn at(mut self, path: impl Into<String>, line: Option<usize>) -> Self {
        self.path = Some(path.into());
        self.line = line;
        self
    }
}

/// Stable, alphabetical key/value counters.
#[derive(Clone, Debug, Default)]
pub struct Counts(BTreeMap<String, u64>);

impl Counts {
    pub fn set(&mut self, key: &str, value: u64) {
        self.0.insert(key.to_string(), value);
    }

    pub fn add(&mut self, key: &str, value: u64) {
        *self.0.entry(key.to_string()).or_insert(0) += value;
    }

    pub fn get(&self, key: &str) -> u64 {
        self.0.get(key).copied().unwrap_or(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.0.iter().map(|(k, v)| (k.as_str(), *v))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// One `RETIRE-0N` result.
#[derive(Clone, Debug)]
pub struct RequirementReport {
    pub id: &'static str,
    pub title: String,
    pub summary: String,
    pub counts: Counts,
    pub findings: Vec<Finding>,
    pub details: Vec<String>,
}

impl RequirementReport {
    pub fn new(id: &'static str, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            summary: String::new(),
            counts: Counts::default(),
            findings: Vec::new(),
            details: Vec::new(),
        }
    }

    /// The gate fails as soon as one error is present; warnings and info do
    /// not close it.
    pub fn status(&self) -> Status {
        if self.findings.iter().any(|finding| finding.severity == Severity::Error) {
            Status::Open
        } else {
            Status::Pass
        }
    }

    pub fn errors(&self) -> usize {
        self.findings.iter().filter(|finding| finding.severity == Severity::Error).count()
    }

    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = summary.into();
        self
    }

    pub fn count(mut self, key: &str, value: u64) -> Self {
        self.counts.set(key, value);
        self
    }

    pub fn finding(mut self, finding: Finding) -> Self {
        self.findings.push(finding);
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.details.push(detail.into());
        self
    }
}

/// The five-gate scoreboard.
#[derive(Clone, Debug)]
pub struct Report {
    pub root: String,
    pub requirements: Vec<RequirementReport>,
}

impl Report {
    pub fn new(root: &Path, requirements: Vec<RequirementReport>) -> Self {
        Self { root: root.display().to_string(), requirements }
    }

    pub fn requirement(&self, id: &str) -> Option<&RequirementReport> {
        let wanted = id.to_ascii_uppercase();
        self.requirements.iter().find(|r| r.id == wanted)
    }

    pub fn pass_count(&self) -> usize {
        self.requirements.iter().filter(|r| r.status() == Status::Pass).count()
    }

    pub fn open_count(&self) -> usize {
        self.requirements.len() - self.pass_count()
    }

    /// Keep only the named gates, preserving the canonical gate order.
    pub fn filtered(&self, ids: &[&str]) -> Self {
        let wanted: Vec<String> = ids.iter().map(|id| id.to_ascii_uppercase()).collect();
        Self {
            root: self.root.clone(),
            requirements: self
                .requirements
                .iter()
                .filter(|r| wanted.iter().any(|id| id == r.id))
                .cloned()
                .collect(),
        }
    }

    /// The human Phase 16 burn-down report.
    pub fn human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Phase 16 Harvey Retirement — burn-down");
        let _ = writeln!(out, "root: {}", self.root);
        let _ = writeln!(
            out,
            "gates: {} PASS / {} OPEN ({} total)",
            self.pass_count(),
            self.open_count(),
            self.requirements.len()
        );
        let _ = writeln!(out, "mode: report (exit 0); use --strict or --check to gate");
        out.push('\n');

        for requirement in &self.requirements {
            let status = requirement.status();
            let _ = writeln!(
                out,
                "{:<10} {:<4} {}",
                requirement.id,
                status.as_str(),
                requirement.title
            );
            if !requirement.summary.is_empty() {
                let _ = writeln!(out, "  {}", requirement.summary);
            }
            if !requirement.counts.is_empty() {
                out.push_str("  counts:");
                for (key, value) in requirement.counts.iter() {
                    let _ = write!(out, " {key}={value}");
                }
                out.push('\n');
            }
            if !requirement.findings.is_empty() {
                let _ = writeln!(out, "  findings:");
                for finding in &requirement.findings {
                    let location = match (&finding.path, finding.line) {
                        (Some(path), Some(line)) => format!("{path}:{line}"),
                        (Some(path), None) => path.clone(),
                        (None, Some(line)) => format!("line {line}"),
                        (None, None) => String::new(),
                    };
                    if location.is_empty() {
                        let _ = writeln!(
                            out,
                            "    {:<7} {}",
                            finding.severity.as_str(),
                            finding.message
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "    {:<7} {}: {}",
                            finding.severity.as_str(),
                            location,
                            finding.message
                        );
                    }
                }
            }
            if !requirement.details.is_empty() {
                let _ = writeln!(out, "  details:");
                for detail in &requirement.details {
                    let _ = writeln!(out, "    {detail}");
                }
            }
            out.push('\n');
        }
        out
    }

    /// Deterministic JSON for CI dashboards.  No timestamp, so two scans of
    /// the same tree are byte-identical.
    pub fn json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"tool\": \"retire-check\",\n");
        let _ = writeln!(out, "  \"root\": \"{}\",", escape_json(&self.root));
        let _ = writeln!(out, "  \"totals\": {{");
        let _ = writeln!(out, "    \"gates\": {},", self.requirements.len());
        let _ = writeln!(out, "    \"pass\": {},", self.pass_count());
        let _ = writeln!(out, "    \"open\": {}", self.open_count());
        out.push_str("  },\n");
        out.push_str("  \"requirements\": [\n");
        for (index, requirement) in self.requirements.iter().enumerate() {
            let comma = if index + 1 == self.requirements.len() { "" } else { "," };
            out.push_str("    {\n");
            let _ = writeln!(out, "      \"id\": \"{}\",", requirement.id);
            let _ = writeln!(out, "      \"title\": \"{}\",", escape_json(&requirement.title));
            let _ = writeln!(out, "      \"status\": \"{}\",", requirement.status().as_str());
            let _ = writeln!(out, "      \"summary\": \"{}\",", escape_json(&requirement.summary));
            out.push_str("      \"counts\": {\n");
            let counts: Vec<(&str, u64)> = requirement.counts.iter().collect();
            for (count_index, (key, value)) in counts.iter().enumerate() {
                let count_comma = if count_index + 1 == counts.len() { "" } else { "," };
                let _ = writeln!(out, "        \"{}\": {}{}", escape_json(key), value, count_comma);
            }
            out.push_str("      },\n");
            out.push_str("      \"findings\": [\n");
            for (finding_index, finding) in requirement.findings.iter().enumerate() {
                let finding_comma =
                    if finding_index + 1 == requirement.findings.len() { "" } else { "," };
                out.push_str("        {");
                let _ = write!(
                    out,
                    "\"severity\": \"{}\", \"message\": \"{}\"",
                    finding.severity.as_str(),
                    escape_json(&finding.message)
                );
                if let Some(path) = &finding.path {
                    let _ = write!(out, ", \"path\": \"{}\"", escape_json(path));
                }
                if let Some(line) = finding.line {
                    let _ = write!(out, ", \"line\": {line}");
                }
                let _ = writeln!(out, "}}{finding_comma}");
            }
            out.push_str("      ],\n");
            out.push_str("      \"details\": [\n");
            for (detail_index, detail) in requirement.details.iter().enumerate() {
                let detail_comma =
                    if detail_index + 1 == requirement.details.len() { "" } else { "," };
                let _ = writeln!(out, "        \"{}\"{}", escape_json(detail), detail_comma);
            }
            out.push_str("      ]\n");
            let _ = writeln!(out, "    }}{comma}");
        }
        out.push_str("  ]\n");
        out.push_str("}\n");
        out
    }
}

fn escape_json(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c < ' ' => {
                let _ = write!(escaped, "\\u{:04x}", c as u32);
            }
            c => escaped.push(c),
        }
    }
    escaped
}
