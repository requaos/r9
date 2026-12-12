//! `gen_syscalls` — render r9's APEX syscall header and stubs.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use r9_apex_gen_syscalls::{check_outputs, default_root, generate, resolve_sys_h, write_outputs};

const USAGE: &str = "\
usage: gen_syscalls [--sys-h PATH] [--root DIR] [--check]

  --sys-h PATH  Harvey's sys/src/libc/9syscall/sys.h
  --root DIR    APEX root to write/check (default: the vendored tree)
  --check       compare checked-in files instead of writing them
";

fn main() -> ExitCode {
    match run(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gen_syscalls: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut sys_h: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut check = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sys-h" => {
                let value = args.next().ok_or_else(|| "--sys-h needs a path".to_string())?;
                sys_h = Some(PathBuf::from(value));
            }
            "--root" => {
                let value = args.next().ok_or_else(|| "--root needs a directory".to_string())?;
                root = Some(PathBuf::from(value));
            }
            "--check" => check = true,
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }

    let root = root
        .or_else(default_root)
        .ok_or_else(|| "cannot locate the APEX root; pass --root".to_string())?;
    let sys_h = resolve_sys_h(sys_h.as_deref(), &root)?;
    let text =
        std::fs::read_to_string(&sys_h).map_err(|error| format!("{}: {error}", sys_h.display()))?;
    let outputs = generate(&text)?;

    if check {
        match check_outputs(&root, &outputs) {
            Ok(()) => {
                println!(
                    "gen_syscalls: check passed ({} files against {})",
                    outputs.files().len(),
                    sys_h.display()
                );
                Ok(())
            }
            Err(drift) => Err(drift.join("\n")),
        }
    } else {
        write_outputs(&root, &outputs)?;
        for (relative, _) in outputs.files() {
            println!("gen_syscalls: wrote {}", root.join(relative).display());
        }
        Ok(())
    }
}
