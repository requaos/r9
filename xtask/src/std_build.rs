//! `cargo xtask std` applies the overlay to a copy of the toolchain library and uses
//! `-Zbuild-std` to produce the ELF named by the image manifest. Pass the guest linker
//! script only to the final crate: global flags would also affect host build scripts.
//! The script separates executable text, read-only data and writable data on page
//! boundaries. `_end` marks the end of BSS. Raw programs supply their own `_start` and
//! build against core. Test targets use libtest; Cargo's JSON identifies the hashed
//! executable path.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{Arch, env_or, std_overlay, std_upstream};

/// Where the r9 std lives in the workspace.
pub const LIBSTD_DIR: &str = "sys/src/libstd_r9";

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

/// The ELF64 a build of `program` leaves: `target/std/<arch>/<program>.elf`,
/// the path the manifests' `rust` entries name.
pub fn elf_path(workspace: &Path, arch: Arch, program: &str) -> PathBuf {
    workspace.join("target/std").join(arch_dir(arch)).join(format!("{program}.elf"))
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

/// Remove Cargo's lint cap only for `std`. The overlay compiles inside that dependency,
/// so the default `--cap-lints allow` would silence its unsafe-code lints.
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
/// module's head).  The answer is the ELF64 it leaves.
pub fn build(
    workspace: &Path,
    arch: Arch,
    program: &str,
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let (example, raw) = program_source(workspace, program)?;
    let overlay = prepare_overlay(workspace, arch)?;
    build_program(workspace, arch, program, &example, raw, &overlay, verbose)
}

/// Build an example against an overlay already prepared by `prepare_overlay`.
/// Image assembly uses this to share one overlay across all of its programs.
pub fn build_with_overlay(
    workspace: &Path,
    arch: Arch,
    program: &str,
    overlay: &Path,
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let (example, raw) = program_source(workspace, program)?;
    build_program(workspace, arch, program, &example, raw, overlay, verbose)
}

fn program_source(
    workspace: &Path,
    program: &str,
) -> Result<(PathBuf, bool), Box<dyn std::error::Error>> {
    let example = example_dir(workspace, program);
    if !example.join("Cargo.toml").is_file() {
        return Err(format!(
            "no example program at {} (each is a directory with a Cargo.toml)",
            example.display()
        )
        .into());
    }
    let raw = is_raw(&std::fs::read_to_string(example.join("src").join("main.rs"))?);
    Ok((example, raw))
}

fn build_program(
    workspace: &Path,
    arch: Arch,
    program: &str,
    example: &Path,
    raw: bool,
    overlay: &Path,
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let (mut cmd, elf) = program_command(workspace, arch, program, example, raw, overlay)?;
    if verbose {
        println!("Executing {cmd:?}");
    }
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("cargo build failed: {status}").into());
    }
    if !elf.is_file() {
        return Err(format!("the program was not built where expected: {}", elf.display()).into());
    }

    // The ELF where the manifests name it.
    stage(workspace, arch, program, &elf)
}

fn program_command(
    workspace: &Path,
    arch: Arch,
    program: &str,
    example: &Path,
    raw: bool,
    overlay: &Path,
) -> Result<(Command, PathBuf), Box<dyn std::error::Error>> {
    // std (or core alone, for a raw program) and the program, by build-std
    // against the shared copy.
    let build_std = if raw { "core" } else { "std,panic_abort" };
    let mut cmd = cargo(workspace, arch, example, overlay)?;
    // The one target the arguments after `--` reach.  A program with a pure
    // core (`lib.rs`) and a shell (`main.rs`) is a library and a binary, and
    // cargo refuses extra rustc arguments for a command that builds more
    // than one target; the library is built as the binary's dependency,
    // where it needs no linker script.
    cmd.args([
        "rustc",
        &format!("-Zbuild-std={build_std}"),
        "-Zbuild-std-features=compiler-builtins-mem",
    ])
    .arg("--bin")
    .arg(program)
    .arg("--target")
    .arg(target_spec(workspace, arch))
    .args(final_rustc_args(workspace, arch, false));
    // cargo files a custom target's artifacts under the spec's file stem.
    let stem = target_spec(workspace, arch);
    let stem = stem.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown-r9");
    let elf =
        workspace.join("target/std").join(arch_dir(arch)).join(stem).join("debug").join(program);
    Ok((cmd, elf))
}

/// Directory containing the package's `[[test]]` targets.
pub fn test_package_dir(workspace: &Path, package: &str) -> PathBuf {
    libstd(workspace).join(package)
}

/// Build a guest libtest executable and stage its ELF at the path named by the manifest.
pub fn build_test(
    workspace: &Path,
    arch: Arch,
    package: &str,
    target: &str,
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let overlay = prepare_overlay(workspace, arch)?;
    build_test_with_overlay(workspace, arch, package, target, &overlay, verbose)
}

/// Build a guest libtest executable against an already prepared overlay.
pub fn build_test_with_overlay(
    workspace: &Path,
    arch: Arch,
    package: &str,
    target: &str,
    overlay: &Path,
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    // Upstream targets share a generated package rooted in the patched library copy.
    let dir = if package == std_upstream::PACKAGE {
        std_upstream::write_package(workspace, &overlay.join("std"))?
    } else {
        let dir = test_package_dir(workspace, package);
        if !dir.join("Cargo.toml").is_file() {
            return Err(format!(
                "no package at {} (a test target's package is a directory under sys/src/libstd_r9 with \
                 a Cargo.toml)",
                dir.display()
            )
            .into());
        }
        dir
    };
    let gates: Vec<&str> = if package == std_upstream::PACKAGE {
        std_upstream::crate_attrs(target).collect()
    } else {
        Vec::new()
    };
    build_test_target(workspace, arch, &dir, overlay, target, &gates, verbose)
}

/// Steps 2 and 3 of a test target's build (`build_test`), for a package
/// whose directory and overlaid library are known.  `gates` are the crate
/// attributes the build injects (`std_upstream::CRATE_ATTRS`).
fn build_test_target(
    workspace: &Path,
    arch: Arch,
    dir: &Path,
    overlay: &Path,
    target: &str,
    gates: &[&str],
    verbose: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    // 2. The std, the test crate beside it, and the target, by build-std
    //    against that copy.  A test target has cargo build the `test` crate
    //    on its own; it is named here so the list says what is built.
    //    `-Zpanic-abort-tests` is rustc's, and it chooses the harness: with
    //    it the generated main is libtest's `test_main_static_abort`, which
    //    runs each test in a process of its own — under a profile that
    //    aborts, the only way a test that panics is that test's failure.
    //    Without it the main is `test_main_static` (measured, the suite's
    //    first guest run): every test runs on a thread of the harness's own
    //    process, a test that panics kills its thread and nothing else, and
    //    the harness waits for a result that never comes.  What cargo built
    //    is asked of cargo: the JSON puts every artifact's path on the
    //    standard output.
    let mut cmd = test_command(workspace, arch, dir, overlay, target, gates)?;
    if verbose {
        println!("Executing {cmd:?}");
    }
    let out = cmd.stderr(Stdio::inherit()).output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    print!("{}", diagnostics(&stdout));
    if !out.status.success() {
        return Err(
            format!("cargo build failed for the test target {target:?}: {}", out.status).into()
        );
    }
    let Some(elf) = test_executable(&stdout, target) else {
        return Err(format!(
            "cargo's account of the build names no executable for the test target {target:?} of {}",
            dir.display()
        )
        .into());
    };

    // 3. The ELF where the manifests name it.
    stage(workspace, arch, target, &elf)
}

fn test_command(
    workspace: &Path,
    arch: Arch,
    dir: &Path,
    overlay: &Path,
    target: &str,
    gates: &[&str],
) -> Result<Command, Box<dyn std::error::Error>> {
    let mut cmd = cargo(workspace, arch, dir, overlay)?;
    cmd.args([
        "rustc",
        "-Zbuild-std=std,test,panic_abort",
        "-Zbuild-std-features=compiler-builtins-mem",
    ])
    .arg("--test")
    .arg(target)
    .arg("--message-format=json")
    .arg("--target")
    .arg(target_spec(workspace, arch));
    cmd.args(final_rustc_args(workspace, arch, true));
    // The gates the file lacks, as crate attributes (`std_upstream::CRATE_ATTRS`).
    for gate in gates {
        cmd.arg(format!("-Zcrate-attr={gate}"));
    }
    Ok(cmd)
}

/// Prepare the overlay and upstream package once. Each target needs its own `cargo rustc`
/// invocation for the final linker arguments, but can reuse the same std build.
pub fn build_upstream_tests(
    workspace: &Path,
    arch: Arch,
    targets: &[String],
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if targets.is_empty() {
        return Ok(());
    }
    validate_upstream_targets(targets)?;
    let overlay = prepare_overlay(workspace, arch)?;
    build_upstream_targets(workspace, arch, targets, &overlay, verbose)
}

/// Build upstream test targets against an already prepared overlay.
pub fn build_upstream_tests_with_overlay(
    workspace: &Path,
    arch: Arch,
    targets: &[String],
    overlay: &Path,
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if targets.is_empty() {
        return Ok(());
    }
    validate_upstream_targets(targets)?;
    build_upstream_targets(workspace, arch, targets, overlay, verbose)
}

fn validate_upstream_targets(targets: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    for target in targets {
        if std_upstream::target(target).is_none() {
            return Err(format!(
                "{target:?} is not one of upstream's test targets (xtask::std_upstream::TARGETS)"
            )
            .into());
        }
    }
    Ok(())
}

fn build_upstream_targets(
    workspace: &Path,
    arch: Arch,
    targets: &[String],
    overlay: &Path,
    verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = std_upstream::write_package(workspace, &overlay.join("std"))?;
    for target in targets {
        let gates: Vec<&str> = std_upstream::crate_attrs(target).collect();
        build_test_target(workspace, arch, &dir, overlay, target, &gates, verbose)?;
    }
    Ok(())
}

/// Prepare the overlay over a fresh copy of the toolchain's `library/`.
/// Image assembly calls this once and passes the result to every program build.
/// The copied files retain their source mtimes so Cargo can reuse unchanged artifacts.
pub fn prepare_overlay(
    workspace: &Path,
    arch: Arch,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let spec = target_spec(workspace, arch);
    let ld = link_script(workspace, arch);
    for (what, path) in [("the target spec", &spec), ("the linker script", &ld)] {
        if !path.is_file() {
            return Err(format!("{what} is missing: {}", path.display()).into());
        }
    }
    let src = std_overlay::library_src(&sysroot()?);
    let overlay = workspace.join("target/std-overlay/library");
    println!("== std: applying the r9 overlay to a copy of {}", src.display());
    std_overlay::apply(&src, &overlay, &libstd(workspace).join("overlay/files"))?;
    Ok(overlay)
}

/// cargo as a build of the std runs it, before a target is named: this
/// binary as cargo's rustc wrapper (the lints of `LINTED_CRATE` read — the
/// cap, `uncapped`), the overlay as the library the std is built from, the
/// artifacts under `target/std/<arch>`, and `dir` as the package the
/// command runs in.
fn cargo(
    workspace: &Path,
    arch: Arch,
    dir: &Path,
    overlay: &Path,
) -> Result<Command, Box<dyn std::error::Error>> {
    let target_dir = workspace.join("target/std").join(arch_dir(arch));
    let mut cmd = Command::new(env_or("CARGO", "cargo"));
    cmd.env("RUSTC_WRAPPER", std::env::current_exe()?)
        .env(WRAPPER_ENV, "1")
        .current_dir(dir)
        .env("__CARGO_TESTS_ONLY_SRC_ROOT", overlay)
        .env("CARGO_TARGET_DIR", target_dir);
    Ok(cmd)
}

/// What the final crate's rustc takes after `--`, which reach one target:
/// the user linker script; — lld lays an aarch64 image out as if a page
/// were 64 KiB, and keeps that much of the file before the first load for
/// its offset to agree with its address; r9's page is 4 KiB on both
/// architectures — the page size; and, for a test target alone,
/// `-Zpanic-abort-tests`, which chooses the harness (`build_test`).
fn final_rustc_args(workspace: &Path, arch: Arch, test: bool) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--"),
        OsString::from(format!("-Clink-arg=-T{}", link_script(workspace, arch).display())),
    ];
    if arch == Arch::Aarch64 {
        args.push(OsString::from("-Clink-arg=-zmax-page-size=4096"));
    }
    if test {
        args.push(OsString::from("-Zpanic-abort-tests"));
    }
    args
}

/// The ELF where the manifests name it (`elf_path`), from the bytes the
/// build linked.
fn stage(
    workspace: &Path,
    arch: Arch,
    name: &str,
    elf: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(elf)?;
    let out = elf_path(workspace, arch, name);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out, &bytes)?;
    println!("== std: {} -> {} ({} bytes)", elf.display(), out.display(), bytes.len());
    Ok(out)
}

/// The executable a test build leaves for `target`: in cargo's JSON
/// (`--message-format=json`), the `compiler-artifact` message of the test
/// target — its `kind` says `test` and its `executable` is a path (a
/// library's is null).  The tree holds no JSON crate (TESTING.md), and one
/// line is read by its fields.
pub(crate) fn test_executable(stdout: &str, target: &str) -> Option<PathBuf> {
    stdout.lines().find_map(|line| {
        let says = |key: &str, value: &str| json_field(line, key) == Some(value);
        if !says("reason", "\"compiler-artifact\"")
            || !says("name", &format!("\"{target}\""))
            || !json_field(line, "kind")?.contains("test")
        {
            return None;
        }
        let executable = json_field(line, "executable")?;
        if executable == "null" {
            return None;
        }
        json_unquote(executable).map(PathBuf::from)
    })
}

/// What the build's compilers said, rendered.  cargo's JSON carries every
/// diagnostic with its rendered text, and a build that printed nothing but
/// a status would hide a warning of the suite's own.  A line is taken by
/// its rendered text alone: the notes and helps are inside it, and a
/// child's level is not the message's.
fn diagnostics(stdout: &str) -> String {
    let mut out = String::new();
    for line in stdout.lines() {
        if json_field(line, "reason") != Some("\"compiler-message\"") {
            continue;
        }
        if let Some(rendered) = json_field(line, "rendered").and_then(json_unquote)
            && !rendered.trim().is_empty()
        {
            out.push_str(&rendered);
        }
    }
    out
}

/// A JSON field's value as cargo wrote it: the text from after `"key":` to
/// the value's end — a string's closing quote (an escaped one is passed
/// over), an array's bracket, or `null`.
fn json_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &line[start..];
    let bytes = rest.as_bytes();
    let end = match bytes.first()? {
        b'"' => {
            let mut i = 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    return Some(&rest[..i + 1]);
                } else {
                    i += 1;
                }
            }
            return None;
        }
        b'[' => rest.find(']')? + 1,
        b'n' => "null".len(),
        _ => return None,
    };
    Some(&rest[..end])
}

/// A JSON string as text: the two-character escapes are let back, a
/// `\u` is its code point (a high surrogate takes the low one after it),
/// and a path's separators stay what they are.
fn json_unquote(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            escaped @ ('\\' | '"' | '/') => out.push(escaped),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                let point = u32::from_str_radix(&hex, 16).ok()?;
                let point = if (0xd800..0xdc00).contains(&point) {
                    let low: String = chars.by_ref().take(2).collect();
                    if low != "\\u" {
                        return None;
                    }
                    let low: String = chars.by_ref().take(4).collect();
                    0x10000
                        + ((point - 0xd800) << 10)
                        + (u32::from_str_radix(&low, 16).ok()? - 0xdc00)
                } else {
                    point
                };
                out.push(char::from_u32(point)?);
            }
            _ => return None,
        }
    }
    Some(out)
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
        assert_eq!(
            example_dir(ws, "rhello"),
            PathBuf::from("/w/sys/src/libstd_r9/examples/rhello")
        );
        // The paths the manifests' rust entries name.
        assert_eq!(
            elf_path(ws, Arch::X86_64, "rhello"),
            PathBuf::from("/w/target/std/x86_64/rhello.elf")
        );
        assert_eq!(
            elf_path(ws, Arch::Aarch64, "swapstress"),
            PathBuf::from("/w/target/std/aarch64/swapstress.elf")
        );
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
        let files =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sys/src/libstd_r9/overlay/files");
        assert!(files.join("std/src/sys").is_dir());
        assert!(!files.join("std/Cargo.toml").exists(), "Cargo.toml is an edit, not a file");
    }

    fn env_value<'a>(command: &'a Command, key: &str) -> Option<&'a std::ffi::OsStr> {
        command.get_envs().find(|(name, _)| *name == key).and_then(|(_, value)| value)
    }

    fn args(command: &Command) -> Vec<OsString> {
        command.get_args().map(OsString::from).collect()
    }

    #[test]
    fn image_program_and_test_commands_reuse_one_overlay() {
        let ws = std::env::temp_dir().join(format!("r9-std-build-overlay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        let overlay = ws.join("target/std-overlay/library");
        let arch = Arch::Aarch64;
        let mut commands = Vec::new();
        for (program, main) in [
            ("with_std", "fn main() {}\n"),
            ("raw", "#![no_std]\n#![no_main]\n"),
        ] {
            let example = example_dir(&ws, program);
            std::fs::create_dir_all(example.join("src")).unwrap();
            std::fs::write(example.join("Cargo.toml"), "[package]\n").unwrap();
            std::fs::write(example.join("src/main.rs"), main).unwrap();
            let (example, raw) = program_source(&ws, program).unwrap();
            let (command, elf) =
                program_command(&ws, arch, program, &example, raw, &overlay).unwrap();
            assert_eq!(command.get_current_dir(), Some(example.as_path()));
            assert_eq!(
                elf,
                ws.join(format!(
                    "target/std/aarch64/aarch64-unknown-r9/debug/{program}"
                ))
            );
            let arguments = args(&command);
            let build_std = if raw { "-Zbuild-std=core" } else { "-Zbuild-std=std,panic_abort" };
            assert!(arguments.contains(&OsString::from(build_std)));
            assert!(arguments.windows(2).any(|pair| pair == ["--bin", program]));
            commands.push(command);
        }

        let package = test_package_dir(&ws, "tests");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("Cargo.toml"), "[package]\n").unwrap();
        let test = test_command(
            &ws,
            arch,
            &package,
            &overlay,
            "stdsuite",
            &["feature(sync_poison_mod)"],
        )
        .unwrap();
        let test_args = args(&test);
        assert!(test_args.contains(&OsString::from("-Zbuild-std=std,test,panic_abort")));
        assert!(test_args.windows(2).any(|pair| pair == ["--test", "stdsuite"]));
        assert!(test_args.contains(&OsString::from("-Zpanic-abort-tests")));
        assert!(test_args.contains(&OsString::from("-Zcrate-attr=feature(sync_poison_mod)")));
        commands.push(test);

        assert_eq!(commands.len(), 3);
        for command in &commands {
            assert_eq!(
                env_value(command, "__CARGO_TESTS_ONLY_SRC_ROOT"),
                Some(overlay.as_os_str())
            );
            assert_eq!(
                env_value(command, "CARGO_TARGET_DIR"),
                Some(ws.join("target/std/aarch64").as_os_str())
            );
        }
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn standalone_upstream_builds_validate_targets_before_preparing_an_overlay() {
        let ws = std::env::temp_dir().join("r9-std-build-invalid-upstream");
        let error = build_upstream_tests(&ws, Arch::Aarch64, &["not-a-target".into()], false)
            .unwrap_err();
        assert!(error.to_string().contains("not one of upstream's test targets"));
    }

    /// A test target's package is under the std's directory, as an
    /// example's is.
    #[test]
    fn a_test_targets_package_is_under_the_std() {
        let ws = Path::new("/w");
        assert_eq!(test_package_dir(ws, "tests"), PathBuf::from("/w/sys/src/libstd_r9/tests"));
        assert_eq!(
            test_package_dir(ws, "upstream"),
            PathBuf::from("/w/sys/src/libstd_r9/upstream")
        );
    }

    /// What the final crate takes after `--`: the linker script always, the
    /// page size on aarch64, and the harness choice for a test target alone
    /// — a program built with it would be linked against libtest's abort
    /// entry for nothing, and a test target built without it would run its
    /// tests on threads of its own process.
    #[test]
    fn the_harness_choice_reaches_a_test_target_alone() {
        let ws = Path::new("/w");
        assert_eq!(
            final_rustc_args(ws, Arch::X86_64, false),
            os(&["--", "-Clink-arg=-T/w/sys/src/libstd_r9/ld/x86_64-r9-user.ld"])
        );
        assert_eq!(
            final_rustc_args(ws, Arch::X86_64, true),
            os(&[
                "--",
                "-Clink-arg=-T/w/sys/src/libstd_r9/ld/x86_64-r9-user.ld",
                "-Zpanic-abort-tests",
            ])
        );
        assert_eq!(
            final_rustc_args(ws, Arch::Aarch64, false),
            os(&[
                "--",
                "-Clink-arg=-T/w/sys/src/libstd_r9/ld/aarch64-r9-user.ld",
                "-Clink-arg=-zmax-page-size=4096",
            ])
        );
    }

    /// Sample Cargo artifact record with `/w` standing in for the workspace.
    const ARTIFACT: &str = concat!(
        "{\"reason\":\"compiler-artifact\",",
        "\"package_id\":\"path+file:///w/sys/src/libstd_r9/tests#stdsuite@0.1.0\",",
        "\"manifest_path\":\"/w/sys/src/libstd_r9/tests/Cargo.toml\",",
        "\"target\":{\"kind\":[\"test\"],\"crate_types\":[\"bin\"],\"name\":\"stdsuite\",",
        "\"src_path\":\"/w/sys/src/libstd_r9/tests/stdsuite/main.rs\",\"edition\":\"2024\",",
        "\"doc\":false,\"doctest\":false,\"test\":true},",
        "\"profile\":{\"opt_level\":\"1\",\"debuginfo\":0,\"debug_assertions\":true,",
        "\"overflow_checks\":true,\"test\":true},\"features\":[],",
        "\"filenames\":[\"/w/target/std/x86_64/x86_64-unknown-r9/debug/deps/stdsuite-fa87b240c0b3145e\"],",
        "\"executable\":\"/w/target/std/x86_64/x86_64-unknown-r9/debug/deps/stdsuite-fa87b240c0b3145e\",",
        "\"fresh\":true}",
    );

    /// The test target's executable is read from cargo's own account of the
    /// build: the artifact message whose target is the one named.
    #[test]
    fn the_test_executable_is_cargos_own_account() {
        assert_eq!(
            test_executable(ARTIFACT, "stdsuite").as_deref(),
            Some(Path::new(
                "/w/target/std/x86_64/x86_64-unknown-r9/debug/deps/stdsuite-fa87b240c0b3145e"
            ))
        );
        // Another target's artifact is not this one's, and a library has
        // no executable.
        assert_eq!(test_executable(ARTIFACT, "other"), None);
        assert_eq!(test_executable(ARTIFACT, "uit"), None, "`name` is read whole, not as a part");
        let lib = r#"{"reason":"compiler-artifact","target":{"kind":["lib"],"crate_types":["lib"],"name":"stdsuite"},"executable":null}"#;
        assert_eq!(test_executable(lib, "stdsuite"), None);
        // Of several artifacts, the test's: the lines before and after it
        // are the std's and a build script's.
        let all = format!(
            "{{\"reason\":\"compiler-artifact\",\"target\":{{\"kind\":[\"lib\"],\"name\":\"std\"}},\"executable\":null}}\n\
             {{\"reason\":\"compiler-artifact\",\"target\":{{\"kind\":[\"custom-build\"],\"name\":\"getopts\"}},\"executable\":\"/w/debug/build/getopts/out\"}}\n\
             {ARTIFACT}\n"
        );
        assert!(test_executable(&all, "stdsuite").is_some());
    }

    /// One `compiler-message` line in cargo's shape: the rendered text
    /// first, the children's levels before the message's own.
    const MESSAGE: &str = concat!(
        "{\"reason\":\"compiler-message\",\"package_id\":\"path+file:///w/sys/src/libstd_r9/tests#stdsuite@0.1.0\",",
        "\"message\":{\"rendered\":\"warning: unused variable: `x`\\n --> stdsuite/main.rs:1:9\\n\",",
        "\"children\":[{\"children\":[],\"code\":null,\"level\":\"help\",",
        "\"message\":\"if this is intentional, prefix it with an underscore\"}],",
        "\"code\":{\"code\":\"unused_variables\",\"explanation\":null},\"level\":\"warning\",",
        "\"message\":\"unused variable: `x`\",\"spans\":[]}}",
    );

    /// Every compiler message's rendered text, and nothing else on the
    /// stream: a child's level does not hide the message it belongs to, an
    /// artifact line is no message, and the escapes are let back.
    #[test]
    fn the_diagnostics_are_the_rendered_texts() {
        let stream = format!("{ARTIFACT}\n{MESSAGE}\n{ARTIFACT}\n");
        assert_eq!(
            diagnostics(&stream),
            "warning: unused variable: `x`\n --> stdsuite/main.rs:1:9\n"
        );
        assert_eq!(diagnostics(ARTIFACT), "");
    }

    /// A field is read by its key and to its value's end: a string with an
    /// escaped quote in it, an array, and a null.
    #[test]
    fn a_json_field_is_read_to_its_ends() {
        let line = r#"{"a":"x \"y\" z","b":["test", "x"],"c":null,"d":"after"}"#;
        assert_eq!(json_field(line, "a"), Some(r#""x \"y\" z""#));
        assert_eq!(json_field(line, "b"), Some(r#"["test", "x"]"#));
        assert_eq!(json_field(line, "c"), Some("null"));
        assert_eq!(json_field(line, "e"), None);
        assert_eq!(json_field(r#"{"a":"never closed"#, "a"), None);
        // A key is whole: `name` is not `src_path`.
        assert_eq!(json_field(r#"{"src_path":"x","name":"y"}"#, "name"), Some("\"y\""));
        assert_eq!(json_unquote(r#""x \"y\" z""#).as_deref(), Some("x \"y\" z"));
        assert_eq!(
            json_unquote(r#""a\nb\u2026c\ud83d\ude00d\\e""#).as_deref(),
            Some("a\nb\u{2026}c\u{1f600}d\\e")
        );
        assert_eq!(json_unquote("null"), None);
        assert_eq!(json_unquote(r#""\q""#), None);
    }
}
