//! Upstream's own tests of the std — `library/std/tests` of the pinned
//! nightly — built for r9 (plan 09-13, STD-07).
//!
//! The owner's decision: r9's own suite is a member of the chain image,
//! and these go into a gate image of their own
//! (`xtask/manifests/amd64/suite.toml`: the chain's entries, and
//! `/t/<name>`).  `library/std` is never built in-tree, and its Cargo.toml
//! is not ours to edit: the targets are declared here as that file
//! declares them — twenty-five files cargo finds on its own, one of them
//! by an entry of its own for having no harness, and three more by
//! entries, twenty-eight — and [`write_package`] writes a package holding
//! them all, each with an absolute path into the overlaid copy, where the
//! edits of the tests themselves have been applied (`TEST_EDITS` in
//! `std_overlay`).  An image manifest's `rust` entry names these with
//! `test = "upstream"` ([`PACKAGE`]): the program's name is the target's.
//!
//! The same file keeps what a run of them in a guest said ([`report`]):
//! `cargo xtask std-upstream-report <capture>` writes it into
//! `sys/src/libstd_r9/upstream/RESULTS.md`, between two markers.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// What an image manifest's `test` key names these by.
pub const PACKAGE: &str = "upstream";

/// Where the suite image puts them.
pub const IMAGE_DIR: &str = "/t";

/// The std's own suite as the gate runs it: the chain image's program
/// (the owner's D-07: an r9-built program enters the chain image).
pub const SUITE: (&str, &str) = ("stdsuite", "/amd64/bin/stdsuite");

/// One of upstream's test targets, as `library/std/Cargo.toml` declares it
/// (the twenty-five files of `tests/` are targets by cargo's own
/// discovery; `pipe-subprocess`, `sync`, `floats` and `thread_local` by
/// `[[test]]` entries — the first of them, and no other, with
/// `harness = false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// The target's name — cargo's, a hyphen where the file's name has one.
    pub name: &'static str,
    /// Its root file, under `library/std/`.
    pub path: &'static str,
    /// Whether libtest's harness is built into it.
    pub harness: bool,
}

impl Target {
    /// The program's name in the image: the target's.
    pub fn program(&self) -> &str {
        self.name
    }

    /// Its path in the suite image.
    pub fn image_path(&self) -> String {
        format!("{IMAGE_DIR}/{}", self.name)
    }
}

/// The targets, in cargo's order (by name).
pub const TARGETS: &[Target] = &[
    Target { name: "ambiguous-hash_map", path: "tests/ambiguous-hash_map.rs", harness: true },
    Target { name: "builtin-clone", path: "tests/builtin-clone.rs", harness: true },
    Target { name: "create_dir_all_bare", path: "tests/create_dir_all_bare.rs", harness: true },
    Target { name: "env", path: "tests/env.rs", harness: true },
    Target { name: "env_modify", path: "tests/env_modify.rs", harness: true },
    Target { name: "eq-multidispatch", path: "tests/eq-multidispatch.rs", harness: true },
    Target { name: "error", path: "tests/error.rs", harness: true },
    Target { name: "floats", path: "tests/floats/lib.rs", harness: true },
    Target { name: "istr", path: "tests/istr.rs", harness: true },
    Target {
        name: "log-knows-the-names-of-variants-in-std",
        path: "tests/log-knows-the-names-of-variants-in-std.rs",
        harness: true,
    },
    Target {
        name: "minmax-stability-issue-23687",
        path: "tests/minmax-stability-issue-23687.rs",
        harness: true,
    },
    Target { name: "num", path: "tests/num.rs", harness: true },
    Target { name: "panic", path: "tests/panic.rs", harness: true },
    Target { name: "path", path: "tests/path.rs", harness: true },
    Target { name: "pipe-subprocess", path: "tests/pipe_subprocess.rs", harness: false },
    Target { name: "process_spawning", path: "tests/process_spawning.rs", harness: true },
    Target { name: "run-time-detect", path: "tests/run-time-detect.rs", harness: true },
    Target { name: "seq-compare", path: "tests/seq-compare.rs", harness: true },
    Target {
        name: "slice-from-array-issue-113238",
        path: "tests/slice-from-array-issue-113238.rs",
        harness: true,
    },
    Target { name: "switch-stdout", path: "tests/switch-stdout.rs", harness: true },
    Target { name: "sync", path: "tests/sync/lib.rs", harness: true },
    Target { name: "thread", path: "tests/thread.rs", harness: true },
    Target { name: "thread_local", path: "tests/thread_local/lib.rs", harness: true },
    Target { name: "time", path: "tests/time.rs", harness: true },
    Target { name: "type-name-unsized", path: "tests/type-name-unsized.rs", harness: true },
    Target { name: "volatile-fat-ptr", path: "tests/volatile-fat-ptr.rs", harness: true },
    Target { name: "win_delete_self", path: "tests/win_delete_self.rs", harness: true },
    Target { name: "windows", path: "tests/windows.rs", harness: true },
];

/// The targets upstream takes off r9 itself — the file is `#![cfg(...)]`'d
/// to nothing, or its `main` is — with its reason.  Each builds, runs and
/// ends at once with no test in it: recorded, never a failure.
pub const EMPTY_ON_R9: &[(&str, &str)] = &[
    ("pipe-subprocess", "its `main` is `cfg(all(not(miri), any(unix, windows), …))`"),
    ("switch-stdout", "`#![cfg(any(target_family = \"unix\", target_family = \"windows\"))]`"),
    ("win_delete_self", "`#![cfg(windows)]`"),
    ("windows", "`#![cfg(windows)]`"),
];

/// Why a target is empty on r9, where it is.
pub fn empty_on_r9(name: &str) -> Option<&'static str> {
    EMPTY_ON_R9.iter().find(|(target, _)| *target == name).map(|(_, why)| *why)
}

/// The crate attributes a target's build injects (`-Zcrate-attr`): gates
/// the target's file uses and does not declare.  Upstream's own build gives
/// its tests more than the file says — with a plain cargo the file as it
/// ships compiles for no target (measured: `sync` under the host's own
/// toolchain, 103 × E0658) — so here the build names what is missing, and
/// the file is left as upstream wrote it.  A row leaves when the file
/// declares its gate itself (a test holds the two together).
pub const CRATE_ATTRS: &[(&str, &str)] = &[("sync", "feature(sync_poison_mod)")];

/// The crate attributes of the target `name`, as rustc takes them after
/// `-Zcrate-attr=`.
pub fn crate_attrs(name: &str) -> impl Iterator<Item = &'static str> {
    CRATE_ATTRS.iter().filter(move |(target, _)| *target == name).map(|(_, attr)| *attr)
}

/// The target of a name.
pub fn target(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|target| target.name == name)
}

/// The index of a target in `TARGETS`.
pub fn index(name: &str) -> Option<usize> {
    TARGETS.iter().position(|target| target.name == name)
}

/// The generated package's head: the suite's own profile, for the reasons
/// `sys/src/libstd_r9/tests/Cargo.toml` gives (the profile aborts; the
/// ELF64 keeps its symbols), and a workspace of its own, so the checkout's
/// never takes it in.
const PACKAGE_HEAD: &str = concat!(
    "# Generated by `cargo xtask image` / `cargo xtask std` (xtask::std_upstream,\n",
    "# plan 09-13): the package of upstream's own tests of the std, built for r9.\n",
    "# Every target's path is absolute, into the overlaid copy of the toolchain's\n",
    "# library/, where the tests' edits (xtask::std_overlay::TEST_EDITS) were\n",
    "# applied.  Do not edit: it is written again at every build.\n",
    "[package]\n",
    "name = \"std-upstream\"\n",
    "version = \"0.0.0\"\n",
    "edition = \"2024\"\n",
    "publish = false\n",
    "\n",
    "[workspace]\n",
    "\n",
    "[profile.dev]\n",
    "panic = \"abort\"\n",
    "opt-level = 1\n",
    "debug = 0\n",
    "strip = \"none\"\n",
);

/// The package of every target, written under `target/` (`upstream/`),
/// its Cargo.toml the only file: the targets are crates of their own, at
/// `library_std` (the overlaid copy).  The answer is the package's
/// directory.
pub fn write_package(workspace: &Path, library_std: &Path) -> std::io::Result<PathBuf> {
    let dir = workspace.join("target").join(PACKAGE);
    let mut text = String::from(PACKAGE_HEAD);
    for target in TARGETS {
        text.push_str(&format!(
            "\n[[test]]\nname = \"{}\"\npath = \"{}\"\n",
            target.name,
            library_std.join(target.path).display()
        ));
        if !target.harness {
            text.push_str("harness = false\n");
        }
    }
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("Cargo.toml"), text)?;
    Ok(dir)
}

/// The suite image's manifest: `chain`, the chain manifest's own text, and
/// the targets under `/t`, built for the architecture's directory
/// (`std_build::arch_dir`).
///
/// Generated and tracked: `cargo xtask std-upstream-manifest` writes it,
/// and a test holds the file to what this makes of the chain's — so the
/// suite image cannot drift from the chain's entries.
pub fn image_manifest(chain: &str, arch_dir: &str) -> String {
    let image = "image = \"chain\"\n";
    let at =
        chain.find(image).unwrap_or_else(|| panic!("the chain manifest does not say `{image}`"));
    let mut text = String::from(
        "# The amd64 SUITE image (plan 09-13, STD-07): the chain image's entries and\n\
         # upstream's own tests of the std under /t — the guests of the suite gate\n\
         # (gates/x86_64/std-suite.expect).\n\
         #\n\
         # GENERATED from chain.toml by `cargo xtask std-upstream-manifest`\n\
         # (xtask::std_upstream::image_manifest) and held to it by a test: a change\n\
         # to the chain's entries is made there, and this file is written again.\n\
         #\n\
         # ---- chain.toml, from here ----\n",
    );
    text.push_str(&chain[..at]);
    text.push_str("image = \"suite\"\n");
    text.push_str(&chain[at + image.len()..]);
    text.push_str(&format!(
        "\n# ---- plan 09-13 (STD-07): upstream's own tests of the std, the suite gate's guests ----\n\
         # A test target of the generated package (xtask::std_upstream): `test` names\n\
         # that package, the program's name is cargo's own for the target, and the\n\
         # gate runs each as {IMAGE_DIR}/<name>.  sys/src/libstd_r9/upstream/RESULTS.md says\n\
         # what each did in a guest.\n\n\
         [[dir]]\npath = \"{IMAGE_DIR}\"\n"
    ));
    for target in TARGETS {
        text.push_str(&format!(
            "\n[[file]]\npath = \"{}\"\nsource = \"rust\"\nfrom = \"target/std/{arch_dir}/{}.elf\"\ntest = \"{PACKAGE}\"\n",
            target.image_path(),
            target.name
        ));
    }
    text
}

/// What one binary's run said of itself, as libtest prints it at its end:
/// `test result: ok. 10 passed; 0 failed; 2 ignored; 0 measured; 0 filtered
/// out; finished in 1.5s`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub passed: u32,
    pub failed: u32,
    pub ignored: u32,
    pub filtered: u32,
}

impl Counts {
    /// The whole of a `test result:` line, or none of one.
    pub fn parse(line: &str) -> Option<(bool, Counts)> {
        let (_, said) = line.split_once("test result: ")?;
        let (ok, rest) = match said.strip_prefix("ok. ") {
            Some(rest) => (true, rest),
            None => (false, said.strip_prefix("FAILED. ")?),
        };
        let mut counts = Counts::default();
        for field in rest.split(';') {
            let Some((number, what)) = field.trim().split_once(' ') else { continue };
            let Ok(number) = number.parse::<u32>() else { continue };
            match what.trim() {
                "passed" => counts.passed = number,
                "failed" => counts.failed = number,
                "ignored" => counts.ignored = number,
                "filtered out" => counts.filtered = number,
                _ => {}
            }
        }
        Some((ok, counts))
    }
}

/// The arguments the gate gives the target `name` after its own: none
/// where it has no harness to read them (`pipe-subprocess`); otherwise
/// two test threads (the suite's venue is two processors).  No test is
/// left out.  Two things the first run stood on are answered in the std:
/// the rendezvous channel's packet is in the heap the family shares (the
/// overlay's edits to `sync/mpmc/zero.rs`), and the exit closes the
/// program's descriptors where the kernel's note leaves a thread parked
/// (`pal/r9/os.rs`).  The kernel's fact stands — a rendezvous sleeper
/// takes no note — and the std's own suite pins it
/// (`thread::limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous`).
pub fn args(name: &str) -> Vec<&'static str> {
    if target(name).is_none_or(|target| !target.harness) {
        return Vec::new();
    }
    vec!["--test-threads", "2"]
}

/// What the suite gate runs, in its order — the std's own suite, then
/// each of upstream's targets — as the lines the gate's script hands its
/// driver (`cargo xtask suite-args`): a binary's name, a tab, its program,
/// a tab, its arguments after its own.
pub fn gate_programs() -> String {
    let mut text = format!("{}\t{}\t--test-threads 2\n", SUITE.0, SUITE.1);
    for target in TARGETS {
        text.push_str(&format!(
            "{}\t{}\t{}\n",
            target.name,
            target.image_path(),
            args(target.name).join(" ")
        ));
    }
    text
}

/// One target's account of a run: its counts, the names of the tests that
/// failed, what rc said of its exit — and, where no `test result:` line
/// came, its last lines.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Run {
    pub counts: Option<(bool, Counts)>,
    /// Whether the capture holds the target's END marker: the driver
    /// writes it only once the program gave the prompt back.
    pub ended: bool,
    /// rc's `$status` after the program, as the END marker carries it.
    pub status: Option<String>,
    pub failed_tests: Vec<String>,
    pub unfinished: Vec<String>,
}

/// The gate's driver marks each binary's run on the wire, a line before and
/// a line after: `R9-SUITE-BEGIN <name>` and `R9-SUITE-END <name>
/// <$status>` — rc's `$status` after the program, which the driver writes
/// into the marker.  A marker is read wherever it stands whole in a line:
/// rc's prompt can stand before the one a driver types, and a kernel line
/// can land beside either.
pub const BEGIN: &str = "R9-SUITE-BEGIN ";
pub const END: &str = "R9-SUITE-END ";

/// Whether `line` carries the marker `text` whole: at its end, or before a
/// space — never as the head of a longer name (`env` is not `env_modify`).
fn carries(line: &str, marker: &str) -> bool {
    line.match_indices(marker).any(|(at, _)| {
        line[at + marker.len()..].trim_start().is_empty()
            || line[at + marker.len()..].starts_with(' ')
    })
}

/// What follows `marker` in the line, to its end, kept short.
fn after(line: &str, marker: &str) -> Option<String> {
    let rest = line.split_once(marker)?.1.trim();
    (!rest.is_empty()).then(|| rest.chars().take(60).collect())
}

/// Every target's run in a capture, by the markers; a target the capture
/// never began is `None`.
///
/// A failed test is named twice by libtest — on its own line as it ends,
/// and once more under `failures:`, as `---- <name> stdout ----` — and the
/// second is read: it stands on a line of its own, where the first can be
/// cut by a kernel line landing mid-write.  The `test result:` line is the
/// last of a harness's run; a target without the harness prints none, and
/// its END marker is what says it ended.  A run with no result line keeps
/// its last lines, finished or not.
pub fn runs(capture: &str) -> Vec<Option<Run>> {
    let lines: Vec<&str> = capture.lines().map(|line| line.trim_end_matches('\r')).collect();
    TARGETS
        .iter()
        .map(|target| {
            let begin = format!("{BEGIN}{}", target.name);
            let end = format!("{END}{}", target.name);
            let from = lines.iter().position(|line| carries(line, &begin))?;
            let to = lines[from + 1..]
                .iter()
                .position(|line| carries(line, &end))
                .map(|to| from + 1 + to);
            let body = &lines[from + 1..to.unwrap_or(lines.len())];
            let mut run = Run::default();
            for line in body {
                let line = line.trim();
                // `---- <name> stdout ----` or `… stderr ----`: the stream is the last word.
                if let Some((name, _)) = line
                    .strip_prefix("---- ")
                    .and_then(|rest| rest.strip_suffix(" ----"))
                    .and_then(|rest| rest.rsplit_once(' '))
                    && !run.failed_tests.iter().any(|known| known == name)
                {
                    run.failed_tests.push(name.to_owned());
                }
                if let Some(found) = Counts::parse(line) {
                    run.counts = Some(found);
                }
            }
            run.ended = to.is_some();
            if let Some(to) = to {
                run.status = after(lines[to], &end);
            }
            if run.counts.is_none() {
                run.unfinished = body
                    .iter()
                    .rev()
                    .take(3)
                    .rev()
                    .map(|line| line.trim().to_owned())
                    .filter(|line| !line.is_empty())
                    .collect();
            }
            Some(run)
        })
        .collect()
}

/// The table of a capture, as `RESULTS.md` holds it between its markers:
/// one row per target — its size in the image, its counts, and what it
/// came to — and the row of the totals, which count the runs that ended
/// and nobody else's dashes.  `size` answers a target's bytes where it
/// was staged.
pub fn report(capture: &str, size: impl Fn(&str) -> Option<u64>) -> String {
    let mut text = String::from(
        "| target | bytes | passed | failed | ignored | filtered out | what it came to |\n\
         |---|---:|---:|---:|---:|---:|---|\n",
    );
    let dashes = || ("—".to_owned(), "—".to_owned(), "—".to_owned(), "—".to_owned());
    let (mut all, mut bytes, mut ran, mut oks) = (Counts::default(), 0u64, 0u32, 0u32);
    for (target, run) in TARGETS.iter().zip(runs(capture)) {
        let staged = size(target.name);
        let size = staged.map_or(String::from("—"), |n| n.to_string());
        let (passed, failed, ignored, filtered, mut came_to);
        match run {
            None => {
                (passed, failed, ignored, filtered) = dashes();
                came_to = "not run".to_owned();
            }
            Some(run) if !run.ended => {
                (passed, failed, ignored, filtered) = dashes();
                let last = run.unfinished.last().cloned().unwrap_or_default();
                came_to = format!("did not finish (its last line: `{last}`)");
            }
            // A target built without libtest prints no `test result:` line:
            // its ending is the driver's, and its exit status the gate's stage.
            Some(run) if !target.harness => {
                ran += 1;
                bytes += staged.unwrap_or(0);
                (passed, failed, ignored, filtered) = dashes();
                let status = run.status.as_deref().unwrap_or("none on its END marker");
                came_to = match empty_on_r9(target.name) {
                    Some(why) => {
                        format!(
                            "not applicable on r9 — {why}: an empty program, run to its end (`$status` `{status}`)"
                        )
                    }
                    None => format!(
                        "a program without the harness, run to its end (`$status` `{status}`)"
                    ),
                };
            }
            Some(run) => {
                ran += 1;
                bytes += staged.unwrap_or(0);
                let Some((ok, counts)) = run.counts else {
                    (passed, failed, ignored, filtered) = dashes();
                    let last = run.unfinished.last().cloned().unwrap_or_default();
                    let status = run.status.as_deref().unwrap_or("");
                    came_to = format!(
                        "ended without its `test result:` line (its last line: `{last}`; `$status` `{status}`)"
                    );
                    text.push_str(&format!(
                        "| {} | {size} | {passed} | {failed} | {ignored} | {filtered} | {came_to} |\n",
                        target.name
                    ));
                    continue;
                };
                all.passed += counts.passed;
                all.failed += counts.failed;
                all.ignored += counts.ignored;
                all.filtered += counts.filtered;
                if ok {
                    oks += 1;
                }
                came_to = if let Some(why) = empty_on_r9(target.name) {
                    format!("not applicable on r9 — {why}: an empty program")
                } else if ok {
                    "ok".to_owned()
                } else {
                    format!("{} failed ({})", counts.failed, run.failed_tests.join(", "))
                };
                // The gate gives no skip, so a test filtered out is not
                // the gate's doing: the row carries libtest's number.
                if counts.filtered > 0 {
                    came_to.push_str(&format!(
                        "; {} filtered out — the gate gives no skip",
                        counts.filtered
                    ));
                }
                passed = counts.passed.to_string();
                failed = counts.failed.to_string();
                ignored = counts.ignored.to_string();
                filtered = counts.filtered.to_string();
            }
        }
        text.push_str(&format!(
            "| {} | {size} | {passed} | {failed} | {ignored} | {filtered} | {came_to} |\n",
            target.name
        ));
    }
    text.push_str(&format!(
        "| **all {}** | {bytes} | {} | {} | {} | {} | {ran} ran, {oks} with none failed |\n",
        TARGETS.len(),
        all.passed,
        all.failed,
        all.ignored,
        all.filtered
    ));
    text
}

/// `RESULTS.md` with `table` between its markers: the file's own prose
/// stands around them, and nothing of the old table remains.
pub fn between_markers(results: &str, table: &str) -> String {
    const BEGIN_MARK: &str = "<!-- r9-upstream-results:begin -->";
    const END_MARK: &str = "<!-- r9-upstream-results:end -->";
    if !results.contains(BEGIN_MARK) || !results.contains(END_MARK) {
        panic!("RESULTS.md lacks its two markers");
    }
    let (before, _) = results.split_once(BEGIN_MARK).unwrap();
    let (_, after) = results.split_once(END_MARK).unwrap();
    let before = before.trim_end();
    let lead = if before.is_empty() { "" } else { "\n" };
    format!("{before}{lead}{BEGIN_MARK}\n{table}{END_MARK}{after}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    fn workspace() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-std-upstream-{name}-{}", std::process::id()));
        let _ = remove_dir(&dir);
        dir
    }

    fn remove_dir(dir: &Path) -> std::io::Result<()> {
        match fs::remove_dir_all(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The toolchain's own declaration of its tests, as [`toolchain`]
    /// reads it: the sysroot, and a target's name, path and harness.
    type Declared = (String, Vec<(String, String, bool)>);

    /// The toolchain's own declaration of its tests: `rustc --print
    /// sysroot`'s `library/std/Cargo.toml`, its `[[test]]` entries and the
    /// files of `tests/` no entry names (cargo's discovery).  `None` where
    /// no rustc is on the PATH or no rust-src is installed.
    fn toolchain() -> Option<Declared> {
        let output =
            std::process::Command::new("rustc").arg("--print").arg("sysroot").output().ok()?;
        assert!(output.status.success());
        let sysroot = String::from_utf8(output.stdout).unwrap();
        let std = crate::std_overlay::library_src(Path::new(sysroot.trim())).join("std");
        let text = fs::read_to_string(std.join("Cargo.toml")).ok()?;

        #[derive(Deserialize)]
        struct Package {
            edition: String,
        }
        #[derive(Deserialize)]
        struct Decl {
            name: String,
            path: String,
            harness: Option<bool>,
        }
        #[derive(Deserialize)]
        struct Cargo {
            package: Package,
            #[serde(default)]
            test: Vec<Decl>,
        }
        let cargo: Cargo = toml::from_str(&text).ok()?;
        let mut declared: Vec<(String, String, bool)> =
            cargo.test.into_iter().map(|t| (t.name, t.path, t.harness.unwrap_or(true))).collect();
        for entry in fs::read_dir(std.join("tests")).ok()? {
            let path = entry.ok()?.path();
            if path.extension().is_some_and(|ext| ext == "rs") {
                let rel = format!("tests/{}", path.file_name().unwrap().to_str().unwrap());
                let stem = path.file_stem().unwrap().to_str().unwrap();
                if !declared.iter().any(|(_, path, _)| *path == rel) {
                    declared.push((stem.to_owned(), rel, true));
                }
            }
        }
        declared.sort();
        Some((cargo.package.edition, declared))
    }

    /// The drift guard: the table is the toolchain's own.
    #[test]
    fn the_targets_are_the_toolchains_own() {
        let Some((edition, declared)) = toolchain() else {
            eprintln!("the_targets_are_the_toolchains_own: no rustc or no rust-src; skipped");
            return;
        };
        let ours: Vec<(String, String, bool)> =
            TARGETS.iter().map(|t| (t.name.to_owned(), t.path.to_owned(), t.harness)).collect();
        assert_eq!(ours, declared, "the toolchain's library/std/tests moved under the table");
        assert_eq!(edition, "2024", "the package's edition is the std's");
    }

    /// Every target's name is unique; none is the suite's own program's,
    /// an example program's, or the package's.
    #[test]
    fn the_targets_names_are_their_own() {
        let mut names: Vec<&str> = TARGETS.iter().map(|t| t.name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        assert!(!names.contains(&"stdsuite") && !names.contains(&PACKAGE));
        for (target, _) in EMPTY_ON_R9 {
            assert!(super::target(target).is_some(), "{target} is no target");
        }
        let examples = workspace().join("sys/src/libstd_r9/examples");
        for entry in fs::read_dir(examples).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!names.contains(&name.as_str()), "a target is named like the example {name}");
        }
    }

    /// The package is written whole: every target once, by an absolute
    /// path into the copy, and the one without a harness says so.
    #[test]
    fn the_package_names_every_target_by_an_absolute_path() {
        let dir = scratch("package");
        let package = write_package(&dir, Path::new("/overlaid/library/std")).unwrap();
        let text = fs::read_to_string(package.join("Cargo.toml")).unwrap();
        assert_eq!(text.matches("[[test]]").count(), TARGETS.len());
        assert_eq!(text.matches("harness = false").count(), 1);
        for target in TARGETS {
            let entry = format!(
                "\n[[test]]\nname = \"{}\"\npath = \"/overlaid/library/std/{}\"\n",
                target.name, target.path
            );
            assert!(text.contains(&entry), "{}", target.name);
        }
        assert!(text.contains("\n[workspace]\n"));
        assert!(text.contains("panic = \"abort\""));
        assert_eq!(text.matches("edition = \"2024\"\n").count(), 1);
        remove_dir(&dir).unwrap();
    }

    /// The suite image's manifest is the chain's and the targets': the
    /// tracked file is what this makes of the tracked chain, so the two
    /// cannot drift apart.
    #[test]
    fn the_suite_image_is_the_chain_s_and_the_targets() {
        let manifests = workspace().join("xtask/manifests/amd64");
        let chain = fs::read_to_string(manifests.join("chain.toml")).unwrap();
        let suite = fs::read_to_string(manifests.join("suite.toml")).unwrap();
        assert_eq!(
            image_manifest(&chain, "x86_64"),
            suite,
            "suite.toml is not what chain.toml makes: `cargo xtask std-upstream-manifest` writes it again"
        );
    }

    /// What the image manifest makes of a chain text: the chain's entries
    /// whole behind a header of their own, the image's name changed, and
    /// the targets' entries after them.
    #[test]
    fn the_image_manifest_is_the_chain_s_entries_and_the_targets() {
        let chain = "# the chain\nschema = 1\narch = \"amd64\"\nimage = \"chain\"\n\n[[file]]\npath = \"/init\"\nsource = \"harvey\"\nfrom = \"build/init\"\n";
        let suite = image_manifest(chain, "x86_64");
        let header_end = suite.find("# ---- chain.toml, from here ----\n").unwrap()
            + "# ---- chain.toml, from here ----\n".len();
        assert!(suite[..header_end].contains("GENERATED from chain.toml"));
        let targets_at = suite.find("\n# ---- plan 09-13 (STD-07)").unwrap();
        let body = suite[header_end..targets_at].to_owned();
        assert_eq!(body.replace("image = \"suite\"\n", "image = \"chain\"\n"), chain);
        let targets = &suite[targets_at..];
        assert!(targets.contains(&format!("[[dir]]\npath = \"{IMAGE_DIR}\"\n")));
        assert_eq!(targets.matches("test = \"upstream\"\n").count(), TARGETS.len());
        for target in TARGETS {
            let entry = format!(
                "\n[[file]]\npath = \"{}\"\nsource = \"rust\"\nfrom = \"target/std/x86_64/{}.elf\"\ntest = \"upstream\"\n",
                target.image_path(),
                target.name
            );
            assert!(targets.contains(&entry), "{}", target.name);
        }
    }

    /// The image manifest parses as one of the engine's: the chain's with
    /// the targets' entries, each a test target's of the package.
    #[test]
    fn the_suite_image_parses_and_names_every_target_once() {
        let manifests = workspace().join("xtask/manifests/amd64");
        let chain = fs::read_to_string(manifests.join("chain.toml")).unwrap();
        let suite = image_manifest(&chain, "x86_64");
        let manifest: crate::image::Manifest = toml::from_str(&suite).unwrap();
        assert_eq!(manifest.image, "suite");
        let programs = crate::image::std_programs(&manifest);
        for target in TARGETS {
            assert_eq!(programs.iter().filter(|p| *p == target.name).count(), 1, "{}", target.name);
            assert_eq!(
                crate::image::std_test_package(&manifest, target.name).as_deref(),
                Some(PACKAGE)
            );
        }
        assert!(manifest.dir.iter().any(|d| d.path == IMAGE_DIR));
    }

    /// Every crate attribute is a target's, and each names a gate its own
    /// file does not declare — so a row leaves when upstream adds the gate.
    #[test]
    fn the_crate_attributes_are_gates_their_files_lack() {
        let Ok(output) = std::process::Command::new("rustc").arg("--print").arg("sysroot").output()
        else {
            eprintln!(
                "the_crate_attributes_are_gates_their_files_lack: no rustc on the PATH; skipped"
            );
            return;
        };
        let sysroot = String::from_utf8(output.stdout).unwrap();
        let std = crate::std_overlay::library_src(Path::new(sysroot.trim())).join("std");
        for (name, attr) in CRATE_ATTRS {
            let found = target(name).unwrap_or_else(|| panic!("{name} is not a target"));
            let file = fs::read_to_string(std.join(found.path)).unwrap();
            assert!(
                !file.contains(&format!("#![{attr}]")),
                "{name} declares {attr} itself now: the row leaves"
            );
            assert_eq!(crate_attrs(name).collect::<Vec<_>>(), [*attr]);
        }
        assert_eq!(crate_attrs("env").count(), 0, "a target with no row takes none");
    }

    /// The gate's table of programs is the suite's and the targets': the
    /// std's own suite first, at the chain image's path, then every target
    /// once at its path in the image with the arguments `args` gives it —
    /// name, program and arguments a tab apart, and no argument holding a
    /// tab.
    #[test]
    fn the_gate_runs_the_suite_and_every_target() {
        let programs = gate_programs();
        let lines: Vec<&str> = programs.lines().collect();
        assert_eq!(lines.len(), TARGETS.len() + 1);
        assert_eq!(lines[0], format!("{}\t{}\t--test-threads 2", SUITE.0, SUITE.1));
        let chain =
            fs::read_to_string(workspace().join("xtask/manifests/amd64/chain.toml")).unwrap();
        assert!(
            chain.contains(&format!("\npath = \"{}\"\n", SUITE.1)),
            "the chain image carries the suite"
        );
        for (target, line) in TARGETS.iter().zip(&lines[1..]) {
            let args = args(target.name);
            assert!(!args.contains(&"\t"), "{}: an argument holds a tab", target.name);
            assert!(!args.contains(&"--skip"), "{}: the gate gives a skip", target.name);
            assert_eq!(
                *line,
                format!("{}\t{}\t{}", target.name, target.image_path(), args.join(" "))
            );
        }
    }

    /// A `test result:` line is read whole, an `ok` one and a `FAILED`
    /// one; a line that is not one is none.
    #[test]
    fn a_result_line_is_read() {
        let ok = Counts::parse(
            "test result: ok. 10 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1.50s",
        );
        assert_eq!(ok, Some((true, Counts { passed: 10, failed: 0, ignored: 2, filtered: 0 })));
        let failed = Counts::parse(
            "test result: FAILED. 3 passed; 1 failed; 0 ignored; 4 filtered out; finished in 0.01s",
        );
        assert_eq!(failed, Some((false, Counts { passed: 3, failed: 1, ignored: 0, filtered: 4 })));
        assert_eq!(Counts::parse("test env::tests::foo ... ok"), None);
        assert_eq!(Counts::parse("running 10 tests"), None);
    }

    /// A capture is read by its markers: each target's counts and the
    /// names of its failed tests (from the `failures:` block); a run that
    /// never ended keeps its last lines; one that never began is `None`.
    #[test]
    fn a_capture_is_read_by_its_markers() {
        let capture = concat!(
            "\r\n% R9-SUITE-BEGIN env\r\nrunning 3 tests\r\ntest a ... ok\r\n",
            "test b ... FAILED\r\ntest c ... ignored, why not\r\n\r\nfailures:\r\n\r\n",
            "---- b stdout ----\r\nthe message\r\n\r\n",
            "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\r\n",
            "% R9-SUITE-END env\r\n\r\n",
            "% R9-SUITE-BEGIN sync\r\nrunning 2 tests\r\ntest sync::x ... ok\r\n",
            "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\r\n",
            "% R9-SUITE-END sync\r\n\r\n",
            "% R9-SUITE-BEGIN time\r\nrunning 1 tests\r\ntest time::hang ... \r\n",
            "churngate: heap exit 1 2\r\n"
        );
        let all = runs(capture);
        assert_eq!(all.len(), TARGETS.len());
        assert_eq!(
            all[index("ambiguous-hash_map").unwrap()],
            None,
            "a target the capture never began"
        );

        let env = runs(capture)[index("env").unwrap()].clone().unwrap();
        assert_eq!(
            env.counts,
            Some((false, Counts { passed: 1, failed: 1, ignored: 1, filtered: 0 }))
        );
        assert_eq!(env.failed_tests, ["b"]);
        assert!(env.unfinished.is_empty(), "a run that ended keeps no last lines");

        let sync = runs(capture)[index("sync").unwrap()].clone().unwrap();
        assert_eq!(
            sync.counts,
            Some((true, Counts { passed: 2, failed: 0, ignored: 0, filtered: 0 }))
        );
        assert!(sync.failed_tests.is_empty());

        let time = runs(capture)[index("time").unwrap()].clone().unwrap();
        assert_eq!(time.counts, None, "no `test result:` line ended it");
        assert_eq!(time.unfinished.last().map(String::as_str), Some("churngate: heap exit 1 2"));
    }

    /// The table has a row per target and the totals: a size where it was
    /// staged, the counts, what it came to — an empty program is not
    /// applicable, a run that never ended says its last line.
    #[test]
    fn the_table_names_what_each_came_to() {
        let capture = concat!(
            "R9-SUITE-BEGIN env\nrunning 2 tests\ntest a ... ok\ntest b ... FAILED\n\n",
            "failures:\n\n---- b stdout ----\nthe message\n\n\n",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "R9-SUITE-END env\n\n",
            "R9-SUITE-BEGIN windows\nrunning 0 tests\n",
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
            "R9-SUITE-END windows\n\n",
            "R9-SUITE-BEGIN time\nrunning 1 tests\n",
            "test time::hang ... has been running for over 60 seconds\n"
        );
        let table = report(capture, |name| (name == "env").then_some(1_234));
        assert!(table.contains("| env | 1234 | 1 | 1 | 0 | 0 | 1 failed (b) |\n"), "{table}");
        assert!(
            table.contains("| windows | — | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(windows)]`: an empty program |\n"),
            "{table}"
        );
        assert!(
            table.contains(
                "| time | — | — | — | — | — | did not finish (its last line: `test time::hang ... has been running for over 60 seconds`) |\n"
            ),
            "{table}"
        );
        assert!(table.contains("| path | — | — | — | — | — | not run |\n"), "{table}");
        // The totals count the runs that ended, and only those.
        let totals = format!(
            "| **all {}** | 1234 | 1 | 1 | 0 | 0 | 2 ran, 1 with none failed |\n",
            TARGETS.len()
        );
        assert!(table.ends_with(&totals), "{table}");
        assert_eq!(table.lines().count(), 2 + TARGETS.len() + 1);
        for target in TARGETS {
            assert_eq!(
                table.matches(&format!("\n| {} |", target.name)).count(),
                1,
                "{}",
                target.name
            );
        }
    }

    /// The END marker carries the status as the driver wrote it — the
    /// one word after the name, since this rc refuses an `=` inside any
    /// word but an assignment — and the run keeps it.  The line rc echoes
    /// back — the driver's `echo`, its two quotes still in it — carries no
    /// marker.
    #[test]
    fn the_end_marker_s_status_is_read() {
        let capture = concat!(
            "R9-SUITE-BEGIN pipe-subprocess\nhello\n",
            "% echo R9-SUITE-END'' pipe-subprocess 0\n",
            "R9-SUITE-END pipe-subprocess 0\n",
            "R9-SUITE-BEGIN process_spawning\n",
            "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s\n",
            "R9-SUITE-END process_spawning 101\n",
        );
        let runs = runs(capture);
        let pipe = runs[index("pipe-subprocess").unwrap()].clone().unwrap();
        assert_eq!(pipe.status.as_deref(), Some("0"));
        assert!(pipe.ended, "the echoed line is no END marker");
        let table = report(capture, |_| None);
        let why = crate::std_upstream::empty_on_r9("pipe-subprocess").unwrap();
        let row = format!(
            "| pipe-subprocess | — | — | — | — | — | not applicable on r9 — {why}: an empty program, run to its end (`$status` `0`) |\n"
        );
        assert!(table.contains(&row), "{table}");
        let spawning = runs[index("process_spawning").unwrap()].clone().unwrap();
        assert_eq!(spawning.status.as_deref(), Some("101"));
    }

    /// A target that filtered tests says how many, though the gate gives no
    /// skip: the row carries libtest's number, and one that filtered none
    /// says nothing of it.
    #[test]
    fn a_filtered_target_s_row_says_how_many() {
        let capture = concat!(
            "R9-SUITE-BEGIN sync\nrunning 306 tests\n",
            "test result: ok. 273 passed; 0 failed; 33 ignored; 24 filtered out; finished in 7.29s\n",
            "R9-SUITE-END sync\n\n",
            "R9-SUITE-BEGIN env\nrunning 2 tests\n",
            "test result: ok. 2 passed; 0 failed; 0 ignored; 0 filtered out; finished in 0.01s\n",
            "R9-SUITE-END env\n\n",
        );
        let table = report(capture, |_| None);
        assert!(
            table.contains(
                "| sync | — | 273 | 0 | 33 | 24 | ok; 24 filtered out — the gate gives no skip |\n"
            ),
            "{table}"
        );
        assert!(table.contains("| env | — | 2 | 0 | 0 | 0 | ok |\n"), "{table}");
    }

    /// A table goes between the markers and the old one leaves; a file
    /// without them is refused, never appended to.
    #[test]
    fn a_table_replaces_the_last_between_the_markers() {
        let results = "# Results\n\nprose before.\n\n<!-- r9-upstream-results:begin -->\n| old |\n<!-- r9-upstream-results:end -->\n\nprose after.\n";
        let written = between_markers(results, "| new |\n");
        assert_eq!(
            written,
            "# Results\n\nprose before.\n<!-- r9-upstream-results:begin -->\n| new |\n<!-- r9-upstream-results:end -->\n\nprose after.\n"
        );
        let twice = between_markers(&written, "| newer |\n");
        assert!(
            twice.contains("| newer |\n<!-- r9-upstream-results:end -->")
                && !twice.contains("| new |")
        );
    }

    #[test]
    #[should_panic(expected = "lacks its two markers")]
    fn a_file_without_the_markers_is_refused() {
        let _ = between_markers("# Results\n\nprose.\n", "| new |\n");
    }
}
