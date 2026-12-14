//! Synthetic RED → GREEN fixtures for the four mechanical auditors.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use retire_check::{Report, Status, check};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Repo {
    root: PathBuf,
}

impl Repo {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let serial = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir()
            .join(format!("retire-check-{label}-{}-{stamp}-{serial}", std::process::id()));
        fs::create_dir_all(&root).expect("create fixture root");
        Self { root }
    }

    fn write(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(&path, contents).expect("write fixture file");
        path
    }

    fn append(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        let mut source = fs::read_to_string(&path).expect("read fixture file");
        source.push_str(contents);
        fs::write(&path, source).expect("append fixture file");
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const NAMEC: &str = r#"
use crate::dat::Chan;

type Result<T> = core::result::Result<T, &'static str>;

fn registry_attach(rune: char, spec: &[u8]) -> Result<Chan> {
    match rune {
        'c' => Ok(crate::devcons::attach()),
        'd' => Ok(crate::devdup::attach()),
        _ => Err("namec: unknown # device"),
    }
}
"#;

const LIB: &str = r#"
#[forbid(unsafe_code)]
pub mod devcons;
#[forbid(unsafe_code)] pub mod devdup;
"#;

const CLEAN_MANIFEST: &str = r#"
schema = 1
arch = "amd64"
image = "chain"

[[file]]
path = "/arm64/bin/h7a"
source = "harvey"
from = "arm64/bin/7a"
mode = "0755"

[[file]]
path = "/amd64/bin/rhello"
source = "rust"
from = "target/std/x86_64/rhello.elf"
"#;

fn base_repo() -> Repo {
    let repo = Repo::new("base");
    repo.write("port/src/namec.rs", NAMEC);
    repo.write("port/src/lib.rs", LIB);
    repo.write("port/src/devcons.rs", "//! devcons\n#![forbid(unsafe_code)]\n");
    repo.write("port/src/devdup.rs", "//! devdup\n");
    repo.write("xtask/manifests/amd64/chain.toml", CLEAN_MANIFEST);
    repo.write("nix/gates/boot.sh", "#!/usr/bin/env bash\necho boot\n");
    repo.write("flake.nix", "{ outputHash = \"\"; }\n");
    repo.write("xtask/src/lib.rs", "pub fn noop() {}\n");
    repo.write("README.md", "# r9\n\nSafe Rust.\n");
    repo
}

fn status(report: &Report, id: &str) -> Status {
    report.requirement(id).unwrap_or_else_panic(id).status()
}

fn findings(report: &Report, id: &str) -> String {
    let requirement = report.requirement(id).expect("requirement");
    requirement
        .findings
        .iter()
        .map(|finding| finding.message.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

trait RequirementExt {
    fn unwrap_or_else_panic(&self, id: &str) -> &retire_check::RequirementReport;
}

impl RequirementExt for Option<&retire_check::RequirementReport> {
    fn unwrap_or_else_panic(&self, id: &str) -> &retire_check::RequirementReport {
        match self {
            Some(requirement) => requirement,
            None => panic!("missing requirement {id}"),
        }
    }
}

#[test]
fn retire_01_passes_on_a_clean_devtab() {
    let repo = base_repo();
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-01"), Status::Pass, "{}", findings(&report, "RETIRE-01"));
    let requirement = report.requirement("RETIRE-01").expect("RETIRE-01");
    assert_eq!(requirement.counts.get("devices"), 2);
    assert_eq!(requirement.counts.get("open"), 0);
}

#[test]
fn retire_01_fails_when_a_module_drops_the_forbid() {
    let repo = base_repo();
    repo.write("port/src/lib.rs", "pub mod devcons;\npub mod devdup;\n");
    repo.write("port/src/devcons.rs", "//! devcons\n");
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-01"), Status::Open);
    assert!(
        findings(&report, "RETIRE-01").contains("forbid"),
        "{}",
        findings(&report, "RETIRE-01")
    );
}

#[test]
fn retire_01_fails_when_a_device_adds_an_unsafe_block() {
    let repo = base_repo();
    repo.append("port/src/devdup.rs", "pub fn bad() { unsafe { core::hint::black_box(0); } }\n");
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-01"), Status::Open);
    assert!(
        findings(&report, "RETIRE-01").contains("unsafe"),
        "{}",
        findings(&report, "RETIRE-01")
    );
}

#[test]
fn retire_01_ignores_the_named_devip_waker_floor() {
    let repo = base_repo();
    repo.write(
        "port/src/namec.rs",
        "fn registry_attach(rune: char, spec: &[u8]) -> Result<Chan> {\n\
         \x20   match rune {\n\
         \x20       'I' => crate::devip::attach(spec),\n\
         \x20       _ => Err(\"namec: unknown # device\"),\n\
         \x20   }\n}\n",
    );
    repo.write("port/src/lib.rs", "#[forbid(unsafe_code)]\npub mod devip;\n");
    repo.write(
        "port/src/devip.rs",
        "//! devip\n#![forbid(unsafe_code)]\npub fn attach(_spec: &[u8]) -> Result<Chan> { todo!() }\n",
    );
    repo.write(
        "port/src/devip/waker.rs",
        "pub fn bridge() { unsafe { core::hint::black_box(0); } }\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-01"), Status::Pass, "{}", findings(&report, "RETIRE-01"));
}

#[test]
fn retire_01_fails_when_a_named_module_is_missing() {
    let repo = base_repo();
    repo.write(
        "port/src/namec.rs",
        "fn registry_attach(rune: char, spec: &[u8]) -> Result<Chan> {\n\
         \x20   match rune {\n\
         \x20       'x' => crate::devmissing::attach(),\n\
         \x20       _ => Err(\"namec: unknown # device\"),\n\
         \x20   }\n}\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-01"), Status::Open);
    assert!(
        findings(&report, "RETIRE-01").contains("devmissing"),
        "{}",
        findings(&report, "RETIRE-01")
    );
}

#[test]
fn retire_02_passes_with_native_and_bootstrap_members_only() {
    let repo = base_repo();
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Pass, "{}", findings(&report, "RETIRE-02"));
    let requirement = report.requirement("RETIRE-02").expect("RETIRE-02");
    assert_eq!(requirement.counts.get("r9_native_entries"), 1);
    assert_eq!(requirement.counts.get("carried_bootstrap_entries"), 1);
    assert_eq!(requirement.counts.get("harvey_remaining_entries"), 0);
}

#[test]
fn retire_02_carries_classic_ape_archives() {
    let repo = base_repo();
    repo.append(
        "xtask/manifests/amd64/chain.toml",
        "\n[[file]]\npath = \"/amd64/lib/libap.a\"\nsource = \"harvey\"\n\
         from = \"amd64/lib/libap.a\"\nmode = \"0644\"\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Pass, "{}", findings(&report, "RETIRE-02"));
    assert_eq!(
        report.requirement("RETIRE-02").expect("RETIRE-02").counts.get("carried_bootstrap_entries"),
        2
    );
}

#[test]
fn retire_02_classifies_the_vendored_workspace_bootstrap_as_carried() {
    let repo = base_repo();
    repo.append(
        "xtask/manifests/amd64/chain.toml",
        "\n[[file]]\npath = \"/amd64/bin/h6c\"\nsource = \"workspace\"\n\
         from = \"sys/bootstrap/amd64/bin/6c\"\nmode = \"0755\"\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Pass, "{}", findings(&report, "RETIRE-02"));
    let requirement = report.requirement("RETIRE-02").expect("RETIRE-02");
    assert_eq!(requirement.counts.get("carried_bootstrap_entries"), 2);
    assert_eq!(requirement.counts.get("r9_native_entries"), 1);
}

#[test]
fn retire_02_fails_loudly_on_a_staged_harvey_cat() {
    let repo = base_repo();
    repo.append(
        "xtask/manifests/amd64/chain.toml",
        "\n[[file]]\npath = \"/amd64/bin/cat\"\nsource = \"harvey\"\n\
         from = \"amd64/bin/cat\"\nmode = \"0755\"\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Open);
    let message = findings(&report, "RETIRE-02");
    assert!(message.contains("amd64/bin/cat"), "{message}");
    assert!(message.contains("chain.toml"), "{message}");
    assert_eq!(
        report.requirement("RETIRE-02").expect("RETIRE-02").counts.get("harvey_remaining_binaries"),
        1
    );
}

#[test]
fn retire_02_fails_loudly_on_a_staged_harvey_ramfs() {
    let repo = base_repo();
    repo.append(
        "xtask/manifests/amd64/chain.toml",
        "\n[[file]]\npath = \"/amd64/bin/ramfs\"\nsource = \"harvey\"\n\
         from = \"amd64/bin/ramfs\"\nmode = \"0755\"\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Open);
    assert!(findings(&report, "RETIRE-02").contains("ramfs"));
}

#[test]
fn retire_02_treats_library_audit_rows_as_non_staged() {
    let repo = base_repo();
    repo.write(
        "xtask/manifests/amd64/libraries.toml",
        "schema = 1\narch = \"amd64\"\nimage = \"libraries\"\n\n\
         [[library]]\nname = \"libc\"\nfrom = \"amd64/lib/libc.a\"\n\
         source = \"harvey\"\nin_image = false\n",
    );
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-02"), Status::Pass, "{}", findings(&report, "RETIRE-02"));
    let requirement = report.requirement("RETIRE-02").expect("RETIRE-02");
    assert_eq!(requirement.counts.get("library_audit_rows"), 1);
    assert_eq!(requirement.counts.get("library_audit_harvey"), 1);
    assert_eq!(requirement.counts.get("harvey_remaining_entries"), 0);
}

#[test]
fn retire_04_fails_on_a_harvey_flake_input() {
    let repo = base_repo();
    repo.write("flake.nix", "{\n  inputs.harvey.url = \"github:requaos/harvey\";\n}\n");
    repo.write("nix/gates/boot.sh", "#!/usr/bin/env bash\nHARVEY=\"${R9_HARVEY_DIR_ARM64:-}\"\n");
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-04"), Status::Open);
    let message = findings(&report, "RETIRE-04");
    assert!(message.contains("inputs.harvey"), "{message}");
    assert!(message.contains("R9_HARVEY_DIR"), "{message}");
}

#[test]
fn retire_04_passes_once_the_harvey_references_are_removed() {
    let repo = base_repo();
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-04"), Status::Pass, "{}", findings(&report, "RETIRE-04"));
    let requirement = report.requirement("RETIRE-04").expect("RETIRE-04");
    assert_eq!(requirement.counts.get("harvey_references"), 0);
    assert_eq!(requirement.counts.get("harvey_free_gates"), 1);
}

#[test]
fn toolchain_gates_pass_on_a_complete_fixture() {
    let repo = base_repo();
    for relative in [
        "vendor/apex/README.md",
        "vendor/apex/Makefile",
        "vendor/apex/flake.nix",
        "vendor/apex/sys/r9_sys.h",
        "vendor/apex/arch/x86_64/syscall_stubs.S",
        "vendor/apex/arch/aarch64/syscall_stubs.S",
        "vendor/apex/runtime/apex_r9_runtime.c",
        "vendor/apex/runtime/apex_r9_alloc.c",
        "vendor/apex/runtime/apex_cxx.cpp",
        "vendor/apex/tests/verify.sh",
        "vendor/apex/tests/check_elf.sh",
    ] {
        repo.write(relative, "fixture\n");
    }
    repo.write("vendor/apex/include/stdio.h", "fixture\n");
    repo.write("vendor/apex/ld/x86_64-r9-user.ld", "fixture\n");
    for relative in [
        "tools/r9-toolchain/README.md",
        "tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml",
        "tools/r9-toolchain/crates/r9-elfcheck/src/lib.rs",
        "tools/r9-toolchain/tests/cross_check.sh",
    ] {
        repo.write(relative, "fixture\n");
    }
    repo.write(
        "tools/r9-toolchain/specs/x86_64-unknown-r9.json",
        "{\"arch\": \"x86_64\", \"linker\": \"rust-lld\", \"os\": \"r9\", \
         \"relocation-model\": \"static\"}\n",
    );
    repo.write(
        "tools/r9-toolchain/specs/aarch64-unknown-r9.json",
        "{\"arch\": \"aarch64\", \"linker\": \"rust-lld\", \"os\": \"r9\", \
         \"relocation-model\": \"static\"}\n",
    );
    let mut manifest = String::from(CLEAN_MANIFEST);
    for compiler in ["6a", "6c", "6l", "7c", "7l"] {
        manifest.push_str(&format!(
            "\n[[file]]\npath = \"/amd64/bin/h{compiler}\"\nsource = \"harvey\"\n\
             from = \"amd64/bin/{compiler}\"\nmode = \"0755\"\n"
        ));
    }
    repo.write("xtask/manifests/amd64/chain.toml", &manifest);
    repo.write("README.md", "# r9\n\nHarvey is retired and archived read-only.\n");

    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-03"), Status::Pass, "{}", findings(&report, "RETIRE-03"));
    assert_eq!(status(&report, "RETIRE-05"), Status::Pass, "{}", findings(&report, "RETIRE-05"));
}

#[test]
fn retire_05_fails_without_a_banner_or_absent_tree() {
    let repo = base_repo();
    repo.write("vendor/harvey/README.md", "legacy tree\n");
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-05"), Status::Open);
    let message = findings(&report, "RETIRE-05");
    assert!(message.contains("vendor/harvey"), "{message}");
    assert!(message.contains("banner"), "{message}");
}

#[test]
fn retire_05_passes_with_the_removal_and_banner() {
    let repo = base_repo();
    repo.write("README.md", "# r9\n\nHarvey is retired; its repository is archived read-only.\n");
    let report = check(repo.path());
    assert_eq!(status(&report, "RETIRE-05"), Status::Pass, "{}", findings(&report, "RETIRE-05"));
}

#[test]
fn cli_report_is_zero_while_strict_and_check_gate() {
    let repo = base_repo();
    let binary = env!("CARGO_BIN_EXE_retire-check");
    let run = |args: &[&str]| {
        Command::new(binary)
            .arg("--root")
            .arg(repo.path())
            .args(args)
            .output()
            .expect("run retire-check")
    };

    assert!(run(&[]).status.success(), "report mode exits 0 even with open gates");
    assert!(!run(&["--strict"]).status.success(), "--strict gates the open RETIRE-05");
    assert!(run(&["--check", "retire-01"]).status.success(), "RETIRE-01 is clean");
    assert!(run(&["--check", "retire-02"]).status.success(), "RETIRE-02 is clean");
    assert!(!run(&["--check", "retire-05"]).status.success(), "RETIRE-05 is open");

    let json = run(&["--json"]);
    assert!(json.status.success(), "JSON report mode exits 0");
    let stdout = String::from_utf8_lossy(&json.stdout);
    assert!(stdout.contains("\"status\": \"OPEN\""), "{stdout}");
    assert!(stdout.contains("\"RETIRE-05\""), "{stdout}");
}
