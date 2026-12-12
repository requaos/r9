//! Phase 16 Harvey retirement checklist scanner.
//!
//! One deterministic, machine-verifiable scoreboard for `RETIRE-01` through
//! `RETIRE-05`.  Each auditor is read-only over the repository root; no
//! scanner writes to the tree it inspects.

#![forbid(unsafe_code)]

pub mod devtab;
pub mod gates;
pub mod manifests;
pub mod report;
mod text;
pub mod toolchain;

use std::path::Path;

pub use report::{Counts, Finding, Report, RequirementReport, Severity, Status};

/// Run all five auditors against `root`.
pub fn check(root: &Path) -> Report {
    Report::new(
        root,
        vec![
            devtab::audit(root),
            manifests::audit(root),
            toolchain::audit_retire_03(root),
            gates::audit(root),
            toolchain::audit_retire_05(root),
        ],
    )
}
