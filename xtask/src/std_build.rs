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

use std::{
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

/// Build the example `program` for `arch` with `std`.
pub fn build(workspace: &Path, arch: Arch, program: &str, verbose: bool) -> Result<Built, Box<dyn std::error::Error>> {
    let aout_arch = elf2aout::Arch::from_arch(arch)?;
    let spec = target_spec(workspace, arch);
    let ld = link_script(workspace, arch);
    let example = example_dir(workspace, program);
    if aout_arch != elf2aout::Arch::Amd64 {
        return Err(format!(
            "{arch}: the std target comes with plan 09-14; today the overlay builds for x86-64 only"
        ).into());
    }
    for (what, path) in [("the target spec", &spec), ("the linker script", &ld)] {
        if !path.is_file() {
            return Err(format!("{what} is missing: {}", path.display()).into());
        }
    }
    if !example.join("Cargo.toml").is_file() {
        return Err(format!(
            "no example program at {} (each is a directory with a Cargo.toml)",
            example.display()
        )
        .into());
    }

    // 1. The overlay over a fresh copy of the toolchain's library/.
    let src = std_overlay::library_src(&sysroot()?);
    let overlay = workspace.join("target/std-overlay/library");
    println!("== std: applying the r9 overlay to a copy of {}", src.display());
    std_overlay::apply(&src, &overlay, &libstd(workspace).join("overlay/files"))?;

    // 2. std and the program, by build-std against that copy.
    let target_dir = workspace.join("target/std").join(arch_dir(arch));
    let mut cmd = Command::new(env_or("CARGO", "cargo"));
    cmd.current_dir(&example)
        .env("__CARGO_TESTS_ONLY_SRC_ROOT", &overlay)
        .env("CARGO_TARGET_DIR", &target_dir)
        .args(["rustc", "-Zbuild-std=std,panic_abort", "-Zbuild-std-features=compiler-builtins-mem"])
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

    #[test]
    fn the_overlay_directory_is_where_the_edits_expect_std() {
        let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sys/src/libstd_r9/overlay/files");
        assert!(files.join("std/src/sys").is_dir());
        assert!(!files.join("std/Cargo.toml").exists(), "Cargo.toml is an edit, not a file");
    }
}
