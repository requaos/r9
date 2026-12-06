//! Building a program with `std` for r9 end to end (Phase 9, STD-01;
//! `cargo xtask std`): the overlay applied to a copy of the toolchain's
//! `library/`, `std` and the program built by `cargo -Zbuild-std` against
//! that copy, and the ELF converted to the Plan 9 `a.out` the kernel loads.
//!
//! What the first slice measured, each step resting on it
//! (`09-RESEARCH.md` §1): the target JSON is strict about its width fields
//! and takes an unknown `os`; `compiler-builtins-mem` supplies the `mem*`
//! symbols a target without a libc needs; the user linker script must reach
//! the final crate only (in `RUSTFLAGS` it fails the host's build scripts);
//! the entry is the text segment's first byte; `_start` calls the C `main`
//! rustc generates.
//!
//! A RAW program — one whose root says `#![no_std]` (plan 09-05's `segtest`) —
//! links no std, so it brings its own `_start` (the overlay's `rt.rs` is std's)
//! and names its syscalls through the overlay's `raw.rs`, included by path; it
//! is built against `core` alone, by the same three steps and to the same
//! `a.out`.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{Arch, elf2aout, env_or, std_overlay};

/// Where the r9 std lives in the workspace.
pub const LIBSTD_DIR: &str = "sys/src/libstd_r9";

/// What a build produced.
#[derive(Debug)]
pub struct Built {
    /// The Plan 9 `a.out`, what the image manifest stages.
    pub aout: PathBuf,
    /// The ELF it was converted from.
    pub elf: PathBuf,
}

/// The target spec's file for `arch` (`x86_64-unknown-r9.json`).
pub fn target_spec(workspace: &Path, arch: Arch) -> PathBuf {
    libstd(workspace).join("targets").join(format!("{}-unknown-r9.json", arch_dir(arch)))
}

/// The user linker script for `arch` (`x86_64-r9-user.ld`).
pub fn link_script(workspace: &Path, arch: Arch) -> PathBuf {
    libstd(workspace).join("ld").join(format!("{}-r9-user.ld", arch_dir(arch)))
}

/// The example program's directory.
pub fn example_dir(workspace: &Path, program: &str) -> PathBuf {
    libstd(workspace).join("examples").join(program)
}

/// The `a.out` a build of `program` leaves: `target/std/<arch>/<program>.aout`,
/// the path the chain manifest's `rust` entries name.
pub fn aout_path(workspace: &Path, arch: Arch, program: &str) -> PathBuf {
    workspace.join("target/std").join(arch_dir(arch)).join(format!("{program}.aout"))
}

fn libstd(workspace: &Path) -> PathBuf {
    workspace.join(LIBSTD_DIR)
}

/// r9's directory and target name for an architecture.
pub fn arch_dir(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "x86_64",
        Arch::Aarch64 => "aarch64",
        Arch::Riscv64 => "riscv64",
    }
}

/// The toolchain's sysroot, as `rustc --print sysroot` answers.
fn sysroot() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let out = Command::new(env_or("RUSTC", "rustc")).args(["--print", "sysroot"]).output()?;
    if !out.status.success() {
        return Err(format!("rustc --print sysroot failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(PathBuf::from(String::from_utf8(out.stdout)?.trim()))
}

/// Whether a program's root makes it a raw program: `#![no_std]` at the
/// head of a line, as an inner attribute is written.
pub fn is_raw(root_source: &str) -> bool {
    root_source.lines().any(|line| line.trim_start().starts_with("#![no_std]"))
}

/// The environment variable that turns this binary into cargo's rustc
/// wrapper: `build` sets it (with `RUSTC_WRAPPER`) on its cargo, cargo
/// re-enters the binary for every crate it compiles, and `main` asks for
/// it before anything else.
pub const WRAPPER_ENV: &str = "R9_XTASK_RUSTC_WRAPPER";

/// The one crate whose lints this build reads.
pub const LINTED_CRATE: &str = "std";

/// cargo hands rustc `--cap-lints allow` for every crate that is not a
/// workspace member — the ones `-Zbuild-std` rebuilds among them — and
/// under that cap no lint fires from any source.  The overlay is compiled
/// inside `std`, so its `#![forbid(unsafe_code)]` and std's own
/// `#![deny(fuzzy_provenance_casts)]` were declarations from plan 09-01
/// until plan 09-07's verification built a deliberate `unsafe` block under
/// the first (`09-07-LINTCAP.log`).  So `build` puts this binary between
/// cargo and rustc, and the wrapper takes the cap off one crate's command
/// — the one the overlay is in; every other command is passed on as cargo
/// wrote it.
///
/// `args` are rustc's, as cargo hands them after rustc's own path.
pub fn uncapped(args: &[OsString]) -> Option<Vec<OsString>> {
    let name = args.windows(2).position(|pair| pair[0] == "--crate-name")? + 1;
    if args[name].to_str() != Some(LINTED_CRATE) {
        return None;
    }
    let mut out = Vec::with_capacity(args.len());
    let mut capped = false;
    for arg in args {
        if capped {
            capped = false;
        } else if arg == "--cap-lints" {
            capped = true;
        } else if !arg.to_string_lossy().starts_with("--cap-lints=") {
            out.push(arg.clone());
        }
    }
    Some(out)
}

/// The wrapper's one step, the process behind `WRAPPER_ENV`: rustc on
/// `args`, and its exit code (101 when rustc itself cannot be run).
pub fn wrap_rustc(args: &[OsString]) -> i32 {
    let Some((rustc, args)) = args.split_first() else {
        return 2;
    };
    let uncapped = uncapped(args);
    let args = uncapped.as_deref().unwrap_or(args);
    match Command::new(rustc).args(args).status() {
        Ok(status) => status.code().unwrap_or(101),
        Err(err) => {
            eprintln!("xtask: cannot run {}: {err}", rustc.to_string_lossy());
            101
        }
    }
}

/// Build the example `program` for `arch`: with `std`, or raw (see the
/// module's head).
pub fn build(workspace: &Path, arch: Arch, program: &str, verbose: bool) -> Result<Built, Box<dyn std::error::Error>> {
    let aout_arch = elf2aout::Arch::from_arch(arch)?;
    let spec = target_spec(workspace, arch);
    let ld = link_script(workspace, arch);
    let example = example_dir(workspace, program);
    if !example.join("Cargo.toml").is_file() {
        return Err(format!(
            "no example program at {} (each is a directory with a Cargo.toml)",
            example.display()
        )
        .into());
    }
    let raw = is_raw(&std::fs::read_to_string(example.join("src").join("main.rs"))?);
    if aout_arch != elf2aout::Arch::Amd64 && !raw {
        return Err(format!(
            "{arch}: the std target comes with plan 09-14; today the overlay builds for x86-64 only"
        ).into());
    }
    for (what, path) in [("the target spec", &spec), ("the linker script", &ld)] {
        if !path.is_file() {
            return Err(format!("{what} is missing: {}", path.display()).into());
        }
    }

    // 1. The overlay over a fresh copy of the toolchain's library/.
    let src = std_overlay::library_src(&sysroot()?);
    let overlay = workspace.join("target/std-overlay/library");
    println!("== std: applying the r9 overlay to a copy of {}", src.display());
    std_overlay::apply(&src, &overlay, &libstd(workspace).join("overlay/files"))?;

    // 2. std (or core alone, for a raw program) and the program, by
    //    build-std against that copy.
    let build_std = if raw { "core" } else { "std,panic_abort" };
    let target_dir = workspace.join("target/std").join(arch_dir(arch));
    let mut cmd = Command::new(env_or("CARGO", "cargo"));
    // This binary as cargo's rustc wrapper: the lints of `LINTED_CRATE`
    // read (the cap, `uncapped`).
    cmd.env("RUSTC_WRAPPER", std::env::current_exe()?)
        .env(WRAPPER_ENV, "1")
        .current_dir(&example)
        .env("__CARGO_TESTS_ONLY_SRC_ROOT", &overlay)
        .env("CARGO_TARGET_DIR", &target_dir)
        .args([
            "rustc",
            &format!("-Zbuild-std={build_std}"),
            "-Zbuild-std-features=compiler-builtins-mem",
        ])
        // The one target the arguments after `--` reach.  A program with
        // a pure core (`lib.rs`) and a shell (`main.rs`) is a library and
        // a binary, and cargo refuses extra rustc arguments for a command
        // that builds more than one target; the library is built as the
        // binary's dependency, where it needs no linker script.
        .arg("--bin")
        .arg(program)
        .arg("--target")
        .arg(&spec)
        .arg("--")
        .arg(format!("-Clink-arg=-T{}", ld.display()));
    if verbose {
        println!("Executing {cmd:?}");
    }
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("cargo build failed: {status}").into());
    }
    // cargo files a custom target's artifacts under the spec's file stem.
    let stem = spec.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown-r9");
    let elf = target_dir.join(stem).join("debug").join(program);
    if !elf.is_file() {
        return Err(format!("the program was not built where expected: {}", elf.display()).into());
    }

    // 3. The a.out.
    let bytes = std::fs::read(&elf)?;
    let aout_bytes = elf2aout::convert(&bytes, aout_arch)?;
    let aout = aout_path(workspace, arch, program);
    if let Some(parent) = aout.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&aout, &aout_bytes)?;
    println!(
        "== std: {} -> {} ({} bytes of ELF, {} of a.out)",
        elf.display(),
        aout.display(),
        bytes.len(),
        aout_bytes.len()
    );
    Ok(Built { aout, elf })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_are_the_trees() {
        let ws = Path::new("/w");
        assert_eq!(
            target_spec(ws, Arch::X86_64),
            PathBuf::from("/w/sys/src/libstd_r9/targets/x86_64-unknown-r9.json")
        );
        assert_eq!(
            link_script(ws, Arch::Aarch64),
            PathBuf::from("/w/sys/src/libstd_r9/ld/aarch64-r9-user.ld")
        );
        assert_eq!(example_dir(ws, "rhello"), PathBuf::from("/w/sys/src/libstd_r9/examples/rhello"));
        // The path the chain manifest's rust entries name.
        assert_eq!(aout_path(ws, Arch::X86_64, "rhello"), PathBuf::from("/w/target/std/x86_64/rhello.aout"));
    }

    /// A program is raw when its root says `#![no_std]`; a std program
    /// (`rhello`) is not, and the words inside a line of prose are not the
    /// attribute.
    #[test]
    fn a_program_is_raw_when_its_root_says_no_std() {
        assert!(is_raw("//! a raw program.\n#![no_std]\n#![no_main]\nfn main() {}\n"));
        assert!(is_raw("#![no_std]\n"));
        assert!(!is_raw("//! It says #![no_std] nowhere that counts.\nfn main() {}\n"));
        assert!(!is_raw(""));
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// cargo's rustc command, shortened to what the wrapper reads: the
    /// crate's name among its flags and the cap in cargo's form (two
    /// arguments).
    fn cargo_command(crate_name: &str) -> Vec<OsString> {
        let mut args = os(&["--edition=2021", "--crate-name"]);
        args.push(crate_name.into());
        args.extend(os(&["--crate-type", "lib", "--cap-lints", "allow", "--emit=metadata,link"]));
        args
    }

    /// The cap comes off the linted crate's command and nothing else
    /// changes; every other crate's command is not the wrapper's to touch.
    #[test]
    fn the_cap_comes_off_the_linted_crates_command_alone() {
        let command = uncapped(&cargo_command(LINTED_CRATE)).expect("the linted crate is uncapped");
        assert_eq!(
            command,
            os(&[
                "--edition=2021",
                "--crate-name",
                "std",
                "--crate-type",
                "lib",
                "--emit=metadata,link"
            ])
        );
        for name in ["core", "alloc", "std_detect", "stdx", "rhello", ""] {
            assert_eq!(uncapped(&cargo_command(name)), None, "`{name}` is not the linted crate");
        }
    }

    /// The cap is found by its flag, never by its value: `allow` is a
    /// word anywhere else, and the one-argument form is cargo's to change to.
    #[test]
    fn the_cap_is_found_by_its_flag() {
        let bare = os(&["--crate-name", "std", "-C", "allow", "--crate-type", "lib"]);
        let mut args =
            os(&["--crate-name", "std", "-C", "allow", "--cap-lints=warn", "--crate-type", "lib"]);
        assert_eq!(uncapped(&args), Some(bare.clone()));
        args.extend(os(&["--cap-lints"]));
        assert_eq!(uncapped(&args), Some(bare));
        assert_eq!(uncapped(&os(&["--crate-type", "lib", "--cap-lints", "allow"])), None);
    }

    #[test]
    fn the_overlay_directory_is_where_the_edits_expect_std() {
        let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sys/src/libstd_r9/overlay/files");
        assert!(files.join("std/src/sys").is_dir());
        assert!(!files.join("std/Cargo.toml").exists(), "Cargo.toml is an edit, not a file");
    }
}
