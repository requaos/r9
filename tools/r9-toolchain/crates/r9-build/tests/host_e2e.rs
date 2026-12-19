//! End-to-end host tests for r9-build: multi-crate workspace, vendored crate,
//! proc-macro, features, caching and relink.  Offline, zero network.

#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::var_os("R9_BUILD_TEST_TMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join(format!("r9-build-it-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

fn driver() -> &'static str {
    env!("CARGO_BIN_EXE_r9-build")
}

fn rustc() -> String {
    std::env::var("R9_RUSTC")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("RUSTC").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "rustc".to_string())
}

fn run_driver<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(driver()).args(args).output().expect("run r9-build")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

fn make_workspace(root: &Path) {
    write(
        &root.join("Cargo.toml"),
        r#"
[workspace]
resolver = "2"
members = ["core-lib", "optlib", "derive-macro", "app"]

[workspace.dependencies]
core-lib = { path = "core-lib" }

[profile.dev]
opt-level = 1
panic = "abort"
debug = 0
strip = "none"
"#,
    );
    write(
        &root.join("core-lib/Cargo.toml"),
        r#"
[package]
name = "core-lib"
version = "0.1.0"
edition = "2024"

[features]
extra = []
"#,
    );
    write(
        &root.join("core-lib/src/lib.rs"),
        r#"
pub fn core_value() -> &'static str {
    if cfg!(feature = "extra") { "core-extra" } else { "core-base" }
}

pub fn greeting(name: &str) -> String {
    format!("hello {name}")
}
"#,
    );
    write(
        &root.join("optlib/Cargo.toml"),
        r#"
[package]
name = "optlib"
version = "0.1.0"
edition = "2024"
"#,
    );
    write(
        &root.join("optlib/src/lib.rs"),
        r#"
pub fn feature_label() -> &'static str { "feature-on" }
"#,
    );
    write(
        &root.join("derive-macro/Cargo.toml"),
        r#"
[package]
name = "derive-macro"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true
"#,
    );
    write(
        &root.join("derive-macro/src/lib.rs"),
        r#"
extern crate proc_macro;
use proc_macro::TokenStream;

#[proc_macro]
pub fn answer(_input: TokenStream) -> TokenStream {
    "40 + 2".parse().unwrap()
}
"#,
    );
    write(
        &root.join("app/Cargo.toml"),
        r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[features]
default = []
extras = ["optlib", "core-lib/extra"]

[dependencies]
core-lib = { workspace = true }
optlib = { path = "../optlib", optional = true }
derive-macro = { path = "../derive-macro" }
vendored-add = "0.1"
"#,
    );
    write(
        &root.join("app/src/main.rs"),
        r#"
#[cfg(feature = "extras")]
fn opt_label() -> &'static str {
    optlib::feature_label()
}

#[cfg(not(feature = "extras"))]
fn opt_label() -> &'static str {
    "feature-off"
}

fn main() {
    let sum = vendored_add::add(2, 3);
    let expanded = derive_macro::answer!();
    println!(
        "core={} vendor={} macro={} feature={} greet={}",
        core_lib::core_value(),
        sum,
        expanded,
        opt_label(),
        core_lib::greeting("r9"),
    );
}
"#,
    );
    let vendor_crate = root.join("vendor/vendored-add-0.1.0");
    write(
        &vendor_crate.join("Cargo.toml"),
        r#"
[package]
name = "vendored-add"
version = "0.1.0"
edition = "2021"
"#,
    );
    write(
        &vendor_crate.join("src/lib.rs"),
        r#"
pub fn add(a: i32, b: i32) -> i32 { a + b }
"#,
    );
    write(&vendor_crate.join(".cargo-checksum.json"), r#"{"files":{},"package":null}"#);
}

#[test]
fn host_workspace_lib_bin_feature_vendor_proc_macro_cached() {
    let temp = TempDir::new("host");
    let root = &temp.path;
    make_workspace(root);
    let out = root.join("out");
    let vendor = root.join("vendor");
    let manifest = root.join("Cargo.toml");
    let rustc = rustc();

    // 1. Dry-run is deterministic, shows dependency ordering and emits no files.
    let dry1 = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--dry-run"),
    ]);
    assert_success(&dry1, "dry-run");
    let plan = stdout(&dry1);
    let dry2 = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--dry-run"),
    ]);
    assert_success(&dry2, "second dry-run");
    assert_eq!(plan, stdout(&dry2), "dry-run plan must be deterministic");
    assert!(!out.exists(), "dry-run must not create the output directory");
    assert!(plan.contains("--crate-type rlib"), "{plan}");
    assert!(plan.contains("--crate-type proc-macro"), "{plan}");
    assert!(plan.contains("--crate-name derive_macro"), "{plan}");
    assert!(plan.contains("--extern") && plan.contains("vendored_add="), "{plan}");
    assert!(plan.contains("derive_macro="), "{plan}");
    assert!(plan.contains("--cap-lints' 'allow") || plan.contains("--cap-lints allow"), "{plan}");
    assert!(plan.contains("-Copt-level=1"), "{plan}");
    assert!(
        plan.contains("feature=\"default\"") || plan.contains("feature=\\\"default\\\""),
        "{plan}"
    );
    let core_pos = plan.find("core-lib@0.1.0 [lib:core_lib]").unwrap();
    let app_pos = plan.find("app@0.1.0 [bin:app]").unwrap();
    assert!(core_pos < app_pos, "dependency must precede dependent:\n{plan}");
    // Optional dependency optlib is not active in the default feature set.
    assert!(!plan.contains("optlib@0.1.0 [lib:optlib]"), "{plan}");
    // Response-file dry-run advertises the @file invocation.
    let rsp_dry = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--dry-run"),
        OsStr::new("--force-response-file"),
    ]);
    assert_success(&rsp_dry, "response-file dry-run");
    assert!(stdout(&rsp_dry).contains("@"), "{}", stdout(&rsp_dry));
    assert!(stdout(&rsp_dry).contains("response file"), "{}", stdout(&rsp_dry));

    // 2. Live build with response files; run the resulting binary.
    let build = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--force-response-file"),
    ]);
    assert_success(&build, "live build default features");
    let binary = out.join("dev/app");
    assert!(binary.is_file(), "missing {}", binary.display());
    assert!(out.join("dev/rsp").is_dir());
    let run = Command::new(&binary).output().unwrap();
    assert_success(&run, "run binary");
    assert_eq!(
        stdout(&run).trim(),
        "core=core-base vendor=5 macro=42 feature=feature-off greet=hello r9"
    );

    // 3. Second build is fully up-to-date.
    let build2 = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
    ]);
    assert_success(&build2, "second live build");
    let log = stderr(&build2);
    assert!(!log.contains("[r9-build] compile"), "unexpected rebuild:\n{log}");
    assert!(log.contains("up-to-date app@0.1.0 [bin:app]"), "{log}");
    assert!(log.contains("0 compiled, 4 up-to-date"), "{log}");

    // 4. Enabling extras activates optlib and core-lib/extra, rebuilding.
    let build_extras = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--features"),
        OsStr::new("extras"),
    ]);
    assert_success(&build_extras, "live build extras");
    let run = Command::new(&binary).output().unwrap();
    assert_success(&run, "run extras binary");
    assert_eq!(
        stdout(&run).trim(),
        "core=core-extra vendor=5 macro=42 feature=feature-on greet=hello r9"
    );

    // 5. Editing a source file rebuilds the changed crate and its dependent.
    write(
        &root.join("core-lib/src/lib.rs"),
        r#"
pub fn core_value() -> &'static str {
    if cfg!(feature = "extra") { "core-changed" } else { "core-base" }
}

pub fn greeting(name: &str) -> String {
    format!("hello {name}")
}
"#,
    );
    let rebuild = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--features"),
        OsStr::new("extras"),
    ]);
    assert_success(&rebuild, "rebuild after edit");
    let log = stderr(&rebuild);
    assert!(log.contains("compile core-lib@0.1.0 [lib:core_lib]"), "{log}");
    assert!(log.contains("compile app@0.1.0 [bin:app]"), "{log}");
    assert!(log.contains("up-to-date derive-macro@0.1.0 [proc-macro:derive_macro]"), "{log}");
    assert!(log.contains("up-to-date vendored-add@0.1.0 [lib:vendored_add]"), "{log}");
    let run = Command::new(&binary).output().unwrap();
    assert_success(&run, "run changed binary");
    assert_eq!(
        stdout(&run).trim(),
        "core=core-changed vendor=5 macro=42 feature=feature-on greet=hello r9"
    );

    // 6. --relink forces relinking the binary but leaves dependencies cached.
    let relink = run_driver([
        OsStr::new("--manifest-path"),
        manifest.as_os_str(),
        OsStr::new("--package"),
        OsStr::new("app"),
        OsStr::new("--vendor-dir"),
        vendor.as_os_str(),
        OsStr::new("--out-dir"),
        out.as_os_str(),
        OsStr::new("--rustc"),
        OsStr::new(&rustc),
        OsStr::new("--features"),
        OsStr::new("extras"),
        OsStr::new("--relink"),
    ]);
    assert_success(&relink, "relink build");
    let log = stderr(&relink);
    assert!(log.contains("compile app@0.1.0 [bin:app]"), "{log}");
    assert!(log.contains("up-to-date core-lib@0.1.0 [lib:core_lib]"), "{log}");
}

#[test]
fn r9_target_dry_run_multi_crate_features_and_static_proc_macro() {
    let temp = TempDir::new("r9dry");
    let root = &temp.path;
    write(
        &root.join("Cargo.toml"),
        r#"
[workspace]
resolver = "2"
members = ["base-lib", "mac", "app"]

[profile.dev]
panic = "abort"
opt-level = 1
debug = 0
strip = "none"
"#,
    );
    write(
        &root.join("base-lib/Cargo.toml"),
        r#"
[package]
name = "base-lib"
version = "0.1.0"
edition = "2024"

[features]
extra = []
"#,
    );
    write(
        &root.join("base-lib/src/lib.rs"),
        r#"
pub fn label() -> &'static str {
    if cfg!(feature = "extra") { "extra" } else { "base" }
}
"#,
    );
    write(
        &root.join("mac/Cargo.toml"),
        r#"
[package]
name = "mac"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true
"#,
    );
    write(
        &root.join("mac/src/lib.rs"),
        r#"
#[cfg(not(r9_procmacro_srv))]
extern crate proc_macro;

#[cfg(not(r9_procmacro_srv))]
#[proc_macro]
pub fn answer(_input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    proc_macro::TokenStream::new()
}

#[cfg(r9_procmacro_srv)]
fn main() {}
"#,
    );
    write(
        &root.join("app/Cargo.toml"),
        r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[features]
default = []
extras = ["base-lib/extra"]

[dependencies]
base-lib = { path = "../base-lib" }
mac = { path = "../mac" }
"#,
    );
    write(
        &root.join("app/src/main.rs"),
        r#"
fn main() {
    println!("{} {}", base_lib::label(), mac::answer!());
}
"#,
    );
    let repo = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")).unwrap();
    let ld_script = repo.join("sys/src/libstd_r9/ld/aarch64-r9-user.ld");
    for arch in ["aarch64", "x86_64"] {
        let spec = repo.join(format!("tools/r9-toolchain/specs/{arch}-unknown-r9.json"));
        let out = root.join(format!("out-{arch}"));
        let run = |extra: &[&str]| {
            let mut args: Vec<String> = vec![
                "--manifest-path".into(),
                root.join("Cargo.toml").display().to_string(),
                "--package".into(),
                "app".into(),
                "--features".into(),
                "extras".into(),
                "--target".into(),
                spec.display().to_string(),
                "--sysroot".into(),
                "/fake/r9-sysroot".into(),
                "--linker".into(),
                "rust-lld".into(),
                "--link-script".into(),
                ld_script.display().to_string(),
                "--cfg".into(),
                "custom_cfg".into(),
                "--out-dir".into(),
                out.display().to_string(),
                "--dry-run".into(),
            ];
            args.extend(extra.iter().map(|s| s.to_string()));
            run_driver(args)
        };
        let output = run(&[]);
        assert_success(&output, &format!("r9 dry-run {arch}"));
        let plan = stdout(&output);
        let output2 = run(&[]);
        assert_success(&output2, &format!("r9 second dry-run {arch}"));
        assert_eq!(plan, stdout(&output2), "dry-run plan must be deterministic");
        assert!(!out.exists(), "dry-run wrote files");
        assert!(plan.contains(&format!("--target {}", spec.display())), "{plan}");
        assert!(plan.contains("--sysroot /fake/r9-sysroot"), "{plan}");
        assert!(plan.contains("--cfg custom_cfg"), "{plan}");
        assert!(plan.contains("--crate-type rlib"), "{plan}");
        assert!(plan.contains("--emit=metadata=-,obj"), "{plan}");
        assert!(plan.contains("feature=\"extra\""), "{plan}");
        assert!(plan.contains("--cfg r9_procmacro_srv"), "{plan}");
        assert!(plan.contains("proc-macro/mac.rmeta"), "{plan}");
        assert!(plan.contains("proc-macro/mac.r9pm"), "{plan}");
        assert!(!plan.contains("-Z r9-proc-macro-srv"), "{plan}");
        assert!(plan.contains("-Clinker=rust-lld"), "{plan}");
        assert!(plan.contains("-Clinker-flavor=gnu-lld"), "{plan}");
        assert!(plan.contains(&format!("-Clink-arg=-T{}", ld_script.display())), "{plan}");
        assert!(plan.contains("-Clink-arg=-zmax-page-size=4096"), "{plan}");
        assert!(plan.contains("-Clink-arg=-znoexecstack"), "{plan}");

        let meta_line = plan
            .lines()
            .find(|line| {
                line.starts_with('+')
                    && line.contains("--crate-name mac")
                    && line.contains("--crate-type proc-macro")
            })
            .unwrap_or_else(|| panic!("missing proc-macro metadata invocation:\n{plan}"));
        assert!(meta_line.contains("--emit=metadata"), "{meta_line}");
        assert!(!meta_line.contains("-Clinker"), "metadata step must not link:\n{meta_line}");
        let srv_line = plan
            .lines()
            .find(|line| {
                line.starts_with('+')
                    && line.contains("--crate-name mac")
                    && line.contains("--crate-type bin")
            })
            .unwrap_or_else(|| panic!("missing proc-macro server invocation:\n{plan}"));
        assert!(srv_line.contains("--cfg r9_procmacro_srv"), "{srv_line}");
        assert!(srv_line.contains("-Clinker=rust-lld"), "{srv_line}");
        assert!(plan.contains("proc-macro/mac.rmeta"), "{plan}");
        assert!(plan.contains("proc-macro/mac.r9pm"), "{plan}");
        let app_line = plan
            .lines()
            .find(|line| line.starts_with('+') && line.contains("--crate-name app"))
            .unwrap_or_else(|| panic!("missing app invocation:\n{plan}"));
        assert!(
            app_line.contains("proc-macro/mac.rmeta"),
            "app --extern must point at the proc-macro rmeta:\n{app_line}"
        );
        assert!(!app_line.contains("-Z r9-proc-macro-srv"), "no pseudo -Z flag:\n{app_line}");
        let base_pos = plan.find("base-lib@0.1.0 [lib:base_lib]").unwrap();
        let mac_pos = plan.find("mac@0.1.0 [proc-macro:mac]").unwrap();
        let app_pos = plan.find("app@0.1.0 [bin:app]").unwrap();
        assert!(base_pos < app_pos && mac_pos < app_pos, "{plan}");

        let rsp = run(&["--force-response-file"]);
        assert_success(&rsp, &format!("r9 rsp dry-run {arch}"));
        let rsp_plan = stdout(&rsp);
        assert!(rsp_plan.contains("@"), "{rsp_plan}");
        assert!(rsp_plan.contains("proc-macro/mac.rmeta"), "{rsp_plan}");
        assert!(rsp_plan.contains("proc-macro/mac.r9pm"), "{rsp_plan}");
    }
}

#[test]
fn dependency_cycle_fails_closed_with_clear_error() {
    let temp = TempDir::new("cycle");
    let root = &temp.path;
    write(&root.join("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\n");
    write(
        &root.join("a/Cargo.toml"),
        r#"
[package]
name = "a"
version = "0.1.0"
edition = "2021"
[dependencies]
b = { path = "../b" }
"#,
    );
    write(&root.join("a/src/lib.rs"), "pub fn a() {}\n");
    write(
        &root.join("b/Cargo.toml"),
        r#"
[package]
name = "b"
version = "0.1.0"
edition = "2021"
[dependencies]
a = { path = "../a" }
"#,
    );
    write(&root.join("b/src/lib.rs"), "pub fn b() {}\n");
    let output = run_driver([
        OsStr::new("--manifest-path"),
        root.join("Cargo.toml").as_os_str(),
        OsStr::new("--dry-run"),
    ]);
    assert!(!output.status.success(), "cycle must fail");
    let err = stderr(&output);
    assert!(err.contains("dependency cycle detected"), "{err}");
    assert!(err.contains("a@0.1.0"), "{err}");
    assert!(err.contains("b@0.1.0"), "{err}");
}

#[test]
fn unknown_vendor_version_fails_closed() {
    let temp = TempDir::new("vendor-missing");
    let root = &temp.path;
    write(
        &root.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nmissing = \"9.9\"\n",
    );
    write(&root.join("src/main.rs"), "fn main() {}\n");
    write(&root.join("vendor/.keep"), "");
    let output = run_driver([
        OsStr::new("--manifest-path"),
        root.join("Cargo.toml").as_os_str(),
        OsStr::new("--vendor-dir"),
        root.join("vendor").as_os_str(),
        OsStr::new("--dry-run"),
    ]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("vendored crate `missing` satisfying `9.9` not found"), "{err}");
}

#[test]
fn r9_proc_macro_dual_outputs_build_and_cache_invalidate() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new("r9fake");
    let root = &temp.path;
    write(
        &root.join("Cargo.toml"),
        r#"
[workspace]
members = ["base-lib", "mac", "app"]

[profile.dev]
panic = "abort"
opt-level = 1
debug = 0
strip = "none"
"#,
    );
    write(
        &root.join("base-lib/Cargo.toml"),
        r#"
[package]
name = "base-lib"
version = "0.1.0"
edition = "2024"
"#,
    );
    write(&root.join("base-lib/src/lib.rs"), "pub fn label() -> &'static str { \"base\" }\n");
    write(
        &root.join("mac/Cargo.toml"),
        r#"
[package]
name = "mac"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true
"#,
    );
    write(&root.join("mac/src/lib.rs"), "// proc macro\n");
    write(
        &root.join("app/Cargo.toml"),
        r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
base-lib = { path = "../base-lib" }
mac = { path = "../mac" }
"#,
    );
    write(&root.join("app/src/main.rs"), "fn main() {}\n");

    let fake = root.join("fake-rustc.sh");
    write(
        &fake,
        r#"#!/bin/sh
set -eu
crate_name=
crate_type=
out_dir=
emit=
for arg in "$@"; do
    case "$arg" in
        --crate-name) crate_name=next ;;
        --crate-type) crate_type=next ;;
        --out-dir) out_dir=next ;;
        --emit=*) emit=${arg#--emit=} ;;
        *)
            if [ "${crate_name:-}" = "next" ]; then crate_name=$arg; continue; fi
            if [ "${crate_type:-}" = "next" ]; then crate_type=$arg; continue; fi
            if [ "${out_dir:-}" = "next" ]; then out_dir=$arg; continue; fi
            ;;
    esac
done
case "$emit" in
    *metadata=-*) printf 'rmeta' ;;
esac
case "$emit" in
    *obj*)
        mkdir -p "$out_dir"
        printf 'object' > "$out_dir/$crate_name.o"
        ;;
    *link*)
        if [ "$crate_type" = "bin" ]; then
            printf 'bin' > "$out_dir/$crate_name"
        fi
        ;;
esac
"#,
    );
    let mut perms = fs::metadata(&fake).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake, perms).unwrap();

    let spec = root.join("fake-target.json");
    write(&spec, "{\"os\":\"r9\",\"arch\":\"aarch64\"}");
    let out = root.join("out");
    let manifest = root.join("Cargo.toml");
    let run = |relink: bool| {
        let mut args: Vec<String> = vec![
            "--manifest-path".into(),
            manifest.display().to_string(),
            "--package".into(),
            "app".into(),
            "--target".into(),
            spec.display().to_string(),
            "--sysroot".into(),
            "/fake/sysroot".into(),
            "--rustc".into(),
            fake.display().to_string(),
            "--out-dir".into(),
            out.display().to_string(),
        ];
        if relink {
            args.push("--relink".into());
        }
        run_driver(args)
    };

    let build = run(false);
    assert_success(&build, "fake r9 build");
    let log = stderr(&build);
    assert!(log.contains("compile mac@0.1.0 [proc-macro:mac]"), "{log}");
    let rlib = out.join("dev/deps/libbase_lib.rlib");
    assert!(rlib.is_file(), "missing {}", rlib.display());
    assert!(fs::read(&rlib).unwrap().starts_with(b"!<arch>\n"));
    let rmeta = out.join("dev/proc-macro/mac.rmeta");
    let r9pm = out.join("dev/proc-macro/mac.r9pm");
    assert!(rmeta.is_file(), "missing {}", rmeta.display());
    assert!(r9pm.is_file(), "missing {}", r9pm.display());
    assert_eq!(fs::read_to_string(&rmeta).unwrap(), "rmeta");
    assert_eq!(fs::read_to_string(&r9pm).unwrap(), "bin");

    let build2 = run(false);
    assert_success(&build2, "fake r9 second build");
    let log2 = stderr(&build2);
    assert!(log2.contains("0 compiled, 3 up-to-date"), "{log2}");

    fs::remove_file(&r9pm).unwrap();
    let build3 = run(false);
    assert_success(&build3, "fake r9 rebuild after r9pm removal");
    let log3 = stderr(&build3);
    assert!(log3.contains("compile mac@0.1.0 [proc-macro:mac]"), "{log3}");
    assert!(r9pm.is_file());

    fs::remove_file(&rmeta).unwrap();
    let build4 = run(false);
    assert_success(&build4, "fake r9 rebuild after rmeta removal");
    let log4 = stderr(&build4);
    assert!(log4.contains("compile mac@0.1.0 [proc-macro:mac]"), "{log4}");
    assert!(rmeta.is_file());

    let relink = run(true);
    assert_success(&relink, "fake r9 relink");
    let log5 = stderr(&relink);
    assert!(log5.contains("compile app@0.1.0 [bin:app]"), "{log5}");
    assert!(log5.contains("up-to-date mac@0.1.0 [proc-macro:mac]"), "{log5}");
}
