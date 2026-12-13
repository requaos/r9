//! The archive-builder resolver for `image`/`initrd` (RETIRE-04): the
//! built-in default is the pure-Rust `tools/r9-mkpaqfs`, built on demand in
//! its own workspace and cached by Cargo at
//! `tools/r9-mkpaqfs/target/release/r9-mkpaqfs`.  No Harvey C `mkpaqfs` and
//! no environment variable are required.
//!
//! An explicit `--mkpaqfs <path>` wins, then the legacy environment override
//! (kept for callers that still name a builder), then the native tool.  A
//! named override that is not a file is a loud error, never a silent
//! fallback.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

/// The legacy override variable, honoured after `--mkpaqfs`.
pub const ENV_OVERRIDE: &str = "R9_MKPAQFS";

/// r9-mkpaqfs's own workspace root, relative to the r9 workspace.
const TOOL_DIR: &str = "tools/r9-mkpaqfs";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(1).unwrap().to_path_buf()
}

fn cargo() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

/// Resolve the archive builder: `--mkpaqfs`, then the legacy environment
/// override, then the native `tools/r9-mkpaqfs` (built here when stale).
pub fn resolve(override_path: Option<&Path>, verbose: bool) -> Result<PathBuf> {
    resolve_with(override_path, env::var_os(ENV_OVERRIDE), verbose)
}

fn resolve_with(
    override_path: Option<&Path>,
    env_value: Option<OsString>,
    verbose: bool,
) -> Result<PathBuf> {
    if let Some(path) = override_path {
        return checked(path, "--mkpaqfs");
    }
    if let Some(value) = env_value.filter(|value| !value.to_string_lossy().trim().is_empty()) {
        return checked(Path::new(&value), ENV_OVERRIDE);
    }
    native_builder(verbose)
}

fn checked(path: &Path, origin: &str) -> Result<PathBuf> {
    if path.is_file() {
        Ok(path.to_path_buf())
    } else {
        Err(format!(
            "{origin} names {} but it is not a file — name the archive builder binary",
            path.display()
        )
        .into())
    }
}

/// Build `tools/r9-mkpaqfs` (release, locked) and return its binary path.
pub fn native_builder(verbose: bool) -> Result<PathBuf> {
    let root = workspace_root();
    native_builder_in(&root, verbose)
}

fn native_builder_in(root: &Path, verbose: bool) -> Result<PathBuf> {
    let tool_dir = root.join(TOOL_DIR);
    let manifest = tool_dir.join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!(
            "the built-in archive builder is missing: {} does not exist — restore \
             tools/r9-mkpaqfs or pass --mkpaqfs <path>",
            manifest.display()
        )
        .into());
    }
    let bin = tool_dir.join("target/release/r9-mkpaqfs");
    let mut cmd = Command::new(cargo());
    cmd.arg("build").arg("--release").arg("--locked").arg("--manifest-path").arg(&manifest);
    if verbose {
        println!("xtask: building the archive builder {}", manifest.display());
    } else {
        cmd.arg("--quiet");
    }
    let status = cmd
        .status()
        .map_err(|e| -> crate::DynError { format!("build {}: {e}", manifest.display()).into() })?;
    if !status.success() {
        return Err(format!(
            "building the archive builder {} failed: {status}",
            manifest.display()
        )
        .into());
    }
    if !bin.is_file() {
        return Err(format!(
            "the archive builder build succeeded but {} is not a file — r9-mkpaqfs's \
             release binary must land there",
            bin.display()
        )
        .into());
    }
    Ok(bin)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::{harvey, Arch};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                env::temp_dir().join(format!("r9-mkpaqfs-resolve-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_builder(scratch: &Scratch, name: &str) -> PathBuf {
        let path = scratch.0.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn explicit_then_env_then_native_precedence() {
        let scratch = Scratch::new("precedence");
        let explicit = fake_builder(&scratch, "explicit");
        let env_builder = fake_builder(&scratch, "env");
        let resolved =
            resolve_with(Some(&explicit), Some(env_builder.clone().into()), false).unwrap();
        assert_eq!(resolved, explicit);
        let resolved = resolve_with(None, Some(env_builder.clone().into()), false).unwrap();
        assert_eq!(resolved, env_builder);
        let resolved = resolve_with(None, None, false).unwrap();
        assert_eq!(resolved, workspace_root().join(TOOL_DIR).join("target/release/r9-mkpaqfs"));
        assert!(resolved.is_file(), "the native builder is built on demand");
    }

    #[test]
    fn a_missing_override_is_a_named_error() {
        let scratch = Scratch::new("missing");
        let missing = scratch.0.join("absent");
        let err = resolve_with(Some(&missing), None, false).unwrap_err().to_string();
        assert!(err.contains("--mkpaqfs"), "{err}");
        assert!(err.contains("not a file"), "{err}");
        let err = resolve_with(None, Some(missing.into()), false).unwrap_err().to_string();
        assert!(err.contains(ENV_OVERRIDE), "{err}");
        assert!(err.contains("not a file"), "{err}");
    }

    #[test]
    fn the_native_builder_bakes_a_paq_the_kernel_reader_opens() {
        let scratch = Scratch::new("bake");
        let stage = scratch.0.join("stage");
        fs::create_dir_all(stage.join("sub")).unwrap();
        fs::write(stage.join("hello"), b"hello from r9-mkpaqfs\n").unwrap();
        fs::write(stage.join("sub/file"), b"nested\n").unwrap();
        let builder = resolve_with(None, None, false).unwrap();
        let out = scratch.0.join("out.paq");
        crate::image::bake(&builder, &stage, &out).unwrap();
        let image = fs::read(&out).unwrap();
        assert_eq!(&image[..4], &[0x52, 0x9a, 0xb1, 0x2b], "paqfs header magic");
        check_with_port_reader(&out);
    }

    /// Live end-to-end leg (RETIRE-04 Part 1): the exact `cargo xtask image`
    /// invocation for the chain image, with the legacy builder variable
    /// removed from the child's environment, then a `port::paqfs` read of
    /// the baked image.  Expensive: run with `cargo test -p xtask -- --ignored`.
    #[test]
    #[ignore = "assembles the full chain image; run in nix develop"]
    fn chain_image_assembles_without_the_legacy_builder_env() {
        let ws = workspace_root();
        let cargo = cargo();
        let status = Command::new(cargo)
            .args(["build", "--quiet", "--package", "xtask", "--bin", "xtask"])
            .current_dir(&ws)
            .status()
            .unwrap();
        assert!(status.success(), "build the xtask binary");
        let xtask = ws.join("target/debug/xtask");
        assert!(xtask.is_file(), "{}", xtask.display());
        let status = Command::new(&xtask)
            .args(["image", "--arch", "x86-64", "--image", "chain"])
            .current_dir(&ws)
            .env_remove(ENV_OVERRIDE)
            .status()
            .unwrap();
        assert!(status.success(), "chain image assembly without {ENV_OVERRIDE}");
        let paq = ws.join("target/images/x86_64/chain.paq");
        assert!(paq.is_file(), "{}", paq.display());
        check_with_port_reader(&paq);
    }

    /// RETIRE-04 Part 2A: every fixture-migrated amd64 image assembles with
    /// every Harvey-tree variable and the legacy builder override removed.
    /// Expensive: run with `cargo test -p xtask -- --ignored`.
    #[test]
    #[ignore = "assembles every migrated amd64 image; run in nix develop"]
    fn migrated_amd64_images_assemble_without_a_harvey_tree() {
        let ws = workspace_root();
        let status = Command::new(cargo())
            .args(["build", "--quiet", "--package", "xtask", "--bin", "xtask"])
            .current_dir(&ws)
            .status()
            .unwrap();
        assert!(status.success(), "build the xtask binary");
        let xtask = ws.join("target/debug/xtask");
        for image in [
            "marker", "substrate", "churn", "net", "auth", "cpu", "services", "smpstress",
            "mempressure", "largemem", "suite",
        ] {
            let status = Command::new(&xtask)
                .args(["image", "--arch", "x86-64", "--image", image])
                .current_dir(&ws)
                .env_remove(harvey::OVERRIDE_VAR)
                .env_remove(harvey::per_arch_var(Arch::X86_64).unwrap())
                .env_remove(harvey::per_arch_var(Arch::Aarch64).unwrap())
                .env_remove(harvey::ALIAS_VAR)
                .env_remove(ENV_OVERRIDE)
                .status()
                .unwrap();
            assert!(status.success(), "image {image} must assemble with no Harvey tree");
            let paq = ws.join(format!("target/images/x86_64/{image}.paq"));
            assert!(paq.is_file(), "{}", paq.display());
        }
    }

    /// Compile a tiny reader against the workspace's `port` rlib (the kernel
    /// paqfs reader) and open `image` with it.
    fn check_with_port_reader(image: &Path) {
        let ws = workspace_root();
        let status = Command::new(cargo())
            .args(["build", "--quiet", "--package", "port"])
            .current_dir(&ws)
            .status()
            .unwrap();
        assert!(status.success(), "build port for the host reader");
        let deps = ws.join("target/debug/deps");
        let port = newest_rlib(&deps, "libport-").expect("port rlib under target/debug/deps");
        let scratch = Scratch::new("port-reader");
        let source = scratch.0.join("read.rs");
        let reader = scratch.0.join("read");
        fs::write(
            &source,
            r#"
fn main() {
    let path = std::env::args().nth(1).expect("image path");
    let image = std::fs::read(path).expect("read image");
    let fs = port::paqfs::Paqfs::open_image(&image).expect("open paqfs");
    let root = fs.root_dir().expect("root dir");
    let entries = fs.read_dir(&root).expect("read root");
    assert!(!entries.is_empty(), "empty root");
    if let Ok(hello) = fs.walk("/hello") {
        let mut buf = vec![0u8; hello.length as usize];
        let n = fs.read_at(&hello, 0, &mut buf).expect("read /hello");
        assert_eq!(n, buf.len());
    }
    println!("port paqfs ok: blocksize={} root_entries={}", fs.blocksize(), entries.len());
}
"#,
        )
        .unwrap();
        let status = Command::new("rustc")
            .args(["--edition", "2024", "-C", "panic=abort"])
            .arg("-L")
            .arg(format!("dependency={}", deps.display()))
            .arg("--extern")
            .arg(format!("port={}", port.display()))
            .arg("-o")
            .arg(&reader)
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success(), "compile the port paqfs reader");
        let status = Command::new(&reader).arg(image).status().unwrap();
        assert!(status.success(), "port::paqfs must open {}", image.display());
    }

    fn newest_rlib(dir: &Path, prefix: &str) -> Option<PathBuf> {
        fs::read_dir(dir)
            .ok()?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(prefix) && name.ends_with(".rlib"))
            })
            .max_by_key(|path| fs::metadata(path).and_then(|m| m.modified()).ok())
    }
}
