//! Command-line front end for `r9-build`.

#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use r9_build::{BuildOptions, run};

const USAGE: &str = "\
usage: r9-build [OPTIONS]

Compact offline Cargo-compatible build driver for r9.

options:
  --manifest-path <PATH>        Cargo.toml to build (default ./Cargo.toml)
  -p, --package <NAME>          Build only the named workspace member (repeatable)
  --bin <NAME>                  Build only the named binary target (repeatable)
  --lib                         Build library targets only
  --target <TRIPLE|JSON>        Rust target triple or target spec JSON
  --sysroot <DIR>               Rust sysroot (or R9_SYSROOT)
  --edition <EDITION>           Override crate edition
  --cfg <CFG>                   Extra --cfg passed to rustc (repeatable)
  --features <LIST>             Comma/space-separated features for root packages
  --no-default-features         Disable default features on root packages
  --vendor-dir <DIR>            Vendored registry crate directory (repeatable)
  --out-dir <DIR>               Output directory (default target/r9-build-<target>)
  --cache-dir <DIR>             Fingerprint cache directory (default <out-dir>/cache)
  --profile <NAME>              Build profile (default dev)
  --release                     Use the release profile
  --rustc <PATH>                rustc executable (or R9_RUSTC / RUSTC)
  --linker <PATH|NAME>          Linker (or R9_LLD / R9_LINKER)
  --linker-flavor <FLAVOR>      rustc linker flavor (gnu-lld for r9)
  --link-arg <ARG>              Extra linker argument (repeatable)
  --link-script <PATH>          Linker script passed as -C link-arg=-T<path>
  --relink                      Force relink/rebuild of binary targets
  --dry-run                     Print the deterministic rustc plan and exit
  --force-response-file         Always pass rustc args via @response file
  --response-file-threshold <N> Argument count threshold for response files
  --verbose                     Print executed commands
  -h, --help                    Show this help
  -V, --version                 Show the version
";

fn main() -> ExitCode {
    match parse_args(env::args().skip(1)) {
        Ok(Some(options)) => match run(&options) {
            Ok(report) => {
                if !options.dry_run {
                    eprintln!(
                        "[r9-build] finished: {} compiled, {} up-to-date, out-dir {}",
                        report.compiled.len(),
                        report.up_to_date.len(),
                        report.out_dir.display()
                    );
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("r9-build: error: {error}");
                ExitCode::from(1)
            }
        },
        Ok(None) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("r9-build: {message}");
            ExitCode::from(2)
        }
    }
}

fn parse_args<I: Iterator<Item = String>>(args: I) -> Result<Option<BuildOptions>, String> {
    let mut options = BuildOptions::default();
    let mut profile_explicit = false;
    let mut release = false;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (arg.clone(), None),
        };
        let value = |args: &mut std::iter::Peekable<I>| -> Result<String, String> {
            if let Some(inline) = inline.clone() {
                return Ok(inline);
            }
            args.next().ok_or_else(|| format!("option `{flag}` needs a value"))
        };
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("r9-build {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--manifest-path" => options.manifest_path = Some(PathBuf::from(value(&mut args)?)),
            "-p" | "--package" => options.packages.push(value(&mut args)?),
            "--bin" => options.bins.push(value(&mut args)?),
            "--lib" => options.lib_only = true,
            "--target" => options.target = Some(value(&mut args)?),
            "--sysroot" => options.sysroot = Some(PathBuf::from(value(&mut args)?)),
            "--edition" => options.edition = Some(value(&mut args)?),
            "--cfg" => options.cfgs.push(value(&mut args)?),
            "--features" => options.features.push(value(&mut args)?),
            "--no-default-features" => options.no_default_features = true,
            "--vendor-dir" => options.vendor_dirs.push(PathBuf::from(value(&mut args)?)),
            "--out-dir" => options.out_dir = Some(PathBuf::from(value(&mut args)?)),
            "--cache-dir" => options.cache_dir = Some(PathBuf::from(value(&mut args)?)),
            "--profile" => {
                options.profile = value(&mut args)?;
                profile_explicit = true;
            }
            "--release" => release = true,
            "--rustc" => options.rustc = Some(value(&mut args)?),
            "--linker" => options.linker = Some(value(&mut args)?),
            "--linker-flavor" => options.linker_flavor = Some(value(&mut args)?),
            "--link-arg" => options.link_args.push(value(&mut args)?),
            "--link-script" => options.link_script = Some(PathBuf::from(value(&mut args)?)),
            "--relink" => options.relink = true,
            "--dry-run" => options.dry_run = true,
            "--force-response-file" => options.force_response_file = true,
            "--response-file-threshold" => {
                let raw = value(&mut args)?;
                options.response_file_threshold = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --response-file-threshold `{raw}`"))?;
            }
            "--verbose" | "-v" => options.verbose = true,
            other => return Err(format!("unknown argument `{other}` (try --help)")),
        }
    }
    if release {
        if profile_explicit && options.profile != "release" {
            return Err("--release conflicts with --profile".to_string());
        }
        options.profile = "release".to_string();
    }
    Ok(Some(options))
}
