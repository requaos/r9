//! `retire-check` — the Phase 16 Harvey retirement burn-down scoreboard.
//!
//! Report mode (the default) always exits 0.  `--strict` gates all five
//! requirements; `--check retire-0N` gates one or more named requirements.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use retire_check::{Report, check};

const USAGE: &str = "\
retire-check — Phase 16 Harvey retirement checklist scanner

USAGE:
    retire-check [--root <repo>] [--json] [--strict] [--check <RETIRE-0N>]...

OPTIONS:
    --root <repo>      repository root to scan (default: .)
    --json             emit machine-readable JSON for CI dashboards
    --strict           exit non-zero if any RETIRE-01..RETIRE-05 gate is OPEN
    --check <id>       exit non-zero only for the named gate(s); repeatable
    -h, --help         show this help
    -V, --version      show the version

EXIT CODES:
    0  report mode, or every selected gate PASSes
    1  a selected gate is OPEN
    2  usage or I/O error
";

#[derive(Clone, Debug)]
struct Args {
    root: PathBuf,
    json: bool,
    strict: bool,
    checks: Vec<&'static str>,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("retire-check: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let Some(args) = parse_args()? else {
        return Ok(ExitCode::SUCCESS);
    };
    if !args.root.is_dir() {
        return Err(format!("--root {} is not a directory", args.root.display()));
    }

    let report = check(&args.root);
    let selected = if args.checks.is_empty() {
        report.requirements.iter().map(|r| r.id).collect::<Vec<_>>()
    } else {
        args.checks.clone()
    };
    let shown: Report =
        if args.checks.is_empty() { report.clone() } else { report.filtered(&args.checks) };

    if args.json {
        print!("{}", shown.json());
    } else {
        print!("{}", shown.human());
    }

    if args.strict || !args.checks.is_empty() {
        let mut failed = false;
        for id in &selected {
            if report
                .requirement(id)
                .is_some_and(|requirement| requirement.status() == retire_check::Status::Open)
            {
                failed = true;
                if !args.json {
                    eprintln!("retire-check: {id} is OPEN");
                }
            }
        }
        if failed {
            return Ok(ExitCode::from(1));
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args =
        Args { root: PathBuf::from("."), json: false, strict: false, checks: Vec::new() };
    let mut iter = std::env::args().skip(1);
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("retire-check {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--json" => args.json = true,
            "--strict" => args.strict = true,
            "--root" => {
                let value =
                    iter.next().ok_or_else(|| "--root needs a directory argument".to_string())?;
                args.root = PathBuf::from(value);
            }
            "--check" => {
                let value =
                    iter.next().ok_or_else(|| "--check needs a RETIRE-0N argument".to_string())?;
                args.checks.push(normalize_check(&value)?);
            }
            value if value.starts_with("--root=") => {
                args.root = PathBuf::from(&value["--root=".len()..]);
            }
            value if value.starts_with("--check=") => {
                args.checks.push(normalize_check(&value["--check=".len()..])?);
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option {value}\n\n{USAGE}"));
            }
            value => {
                return Err(format!("unexpected argument {value}\n\n{USAGE}"));
            }
        }
    }
    args.checks.sort_unstable();
    args.checks.dedup();
    Ok(Some(args))
}

fn normalize_check(value: &str) -> Result<&'static str, String> {
    let normalized = value.trim().to_ascii_lowercase().replace('_', "-");
    let number = normalized
        .strip_prefix("retire-")
        .or_else(|| normalized.strip_prefix("retire"))
        .unwrap_or(&normalized);
    match number {
        "1" | "01" => Ok("RETIRE-01"),
        "2" | "02" => Ok("RETIRE-02"),
        "3" | "03" => Ok("RETIRE-03"),
        "4" | "04" => Ok("RETIRE-04"),
        "5" | "05" => Ok("RETIRE-05"),
        _ => Err(format!("unknown requirement {value:?}; expected RETIRE-01..RETIRE-05")),
    }
}
