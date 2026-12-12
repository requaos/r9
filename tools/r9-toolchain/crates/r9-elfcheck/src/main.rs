//! `r9-elfcheck`: validate static ELF64 images against r9's loader.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use r9_elfcheck::check_file;

const USAGE: &str = "\
usage: r9-elfcheck [OPTIONS] <ELF>...

Check static ELF64 images against r9's kernel loader contract (STD-K06).

options:
  --deny-warnings   fail if any warning is reported
  --quiet           print only failures and their findings
  -h, --help        show this help
  -V, --version     show the version
";

struct Options {
    paths: Vec<PathBuf>,
    deny_warnings: bool,
    quiet: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("r9-elfcheck: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let options = match parse_args(env::args().skip(1))? {
        Some(options) => options,
        None => return Ok(ExitCode::SUCCESS),
    };
    let total = options.paths.len();
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut io_error = false;
    for path in &options.paths {
        let report = match check_file(path) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("r9-elfcheck: {}: {error}", path.display());
                failed += 1;
                io_error = true;
                continue;
            }
        };
        let is_failure = !report.is_ok() || (options.deny_warnings && report.has_warnings());
        if is_failure {
            failed += 1;
        } else {
            passed += 1;
        }
        if !options.quiet || is_failure {
            let machine = report.machine.map_or("unknown", |machine| machine.name());
            let entry =
                report.entry.map_or_else(|| "unknown".to_string(), |entry| format!("{entry:#x}"));
            let verdict = if is_failure { "FAIL" } else { "PASS" };
            println!(
                "{verdict} {}: static ELF64 {machine}, entry {entry}, {} PT_LOAD(s), {} error(s), {} warning(s)",
                path.display(),
                report.loads,
                report.error_count(),
                report.warning_count()
            );
            for finding in &report.findings {
                println!("  {finding}");
            }
        }
    }
    if !options.quiet {
        println!("r9-elfcheck: {passed}/{total} image(s) passed, {failed} failed");
    }
    if io_error {
        Ok(ExitCode::from(2))
    } else if failed == 0 {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut paths = Vec::new();
    let mut deny_warnings = false;
    let mut quiet = false;
    let mut options_done = false;
    for arg in args.by_ref() {
        if options_done {
            paths.push(PathBuf::from(arg));
            continue;
        }
        match arg.as_str() {
            "--" => options_done = true,
            "--deny-warnings" => deny_warnings = true,
            "--quiet" => quiet = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("r9-elfcheck {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}\n\n{USAGE}")),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() {
        return Err(format!("no ELF given\n\n{USAGE}"));
    }
    Ok(Some(Options { paths, deny_warnings, quiet }))
}
