//! The `test-user` leg of `cargo xtask test`: the host unit tests of every
//! Rust userland crate's pure core, run before any ELF is built for
//! r9.
//!
//! A Rust program for r9 is a workspace of its own under
//! `sys/src/libstd_r9/examples/` — a std crate is never a member of the
//! kernel's workspace, whose build and clippy sweeps compile every member
//! with the kernel's target spec.  Its core is `src/lib.rs`: ordinary std
//! over the readers and writers it is handed, its unit tests beside it.
//! Its `src/main.rs` is the thin shell that gives the core the process's
//! own.  This leg runs each core's unit tests with the host's std, one
//! command a crate (`cargo test --lib --manifest-path …`): a boot of the
//! guest is minutes, these are milliseconds — the backport plan's
//! Initiative 3 (2026-12-06), the template of the userland ports.  And it
//! builds each shell for the host (`cargo build --bin …`): the shell is
//! not under the unit tests, and one that does not compile was first
//! found by an image build, minutes in (`wc`'s, twice wrong while its 14
//! pins were green).
//!
//! The cores are listed here, not globbed: a crate that lost its core, or
//! its tests, fails the leg by name instead of shrinking it into a silent
//! pass (T-04-51); a failing crate stops the leg, so no crate's status is
//! dropped or masked by a later one (T-04-52); and a crate whose result
//! line reports no passed tests is an error (T-04-39).  A core's tests are
//! also kept fast: more than [`CORE_SECONDS_LIMIT`] by the harness's own
//! clock is an error, where the plan's target is fifty milliseconds.

use std::path::{Path, PathBuf};

use crate::Result;

/// The Rust programs' tree, a workspace of its own for each.
pub const EXAMPLES: &str = "sys/src/libstd_r9/examples";

/// The `tools/r9term/` workspace's crate directory.
pub const TRACK_M_ROOT: &str = "tools/r9term/crates";

/// The first leaf of Phase 11's swap order (plan 11-02): its shell hands
/// the donor's message status to `std::os::r9::exit`, so it is r9-only
/// and `USER_SHELLS` does not build it for the host.
pub const CAT: &str = "cat";

/// The second leaf (plan 11-03): like `cat`, its shell exits through
/// `std::os::r9::exit`, so `USER_SHELLS` does not build it for the host.
pub const ECHO: &str = "echo";

/// The third leaf (plan 11-04): like `cat` and `echo`, its shell reads
/// r9's stat(5) records and exits through `std::os::r9::exit`, so
/// `USER_SHELLS` does not build it for the host.
pub const LS: &str = "ls";

/// The fourth leaf (plan 11-05): its shell answers the core's name-space
/// trait with `std::os::r9::bind`, and exits through
/// `std::os::r9::exit`, so `USER_SHELLS` does not build it for the host.
pub const BIND: &str = "bind";

/// The fifth leaf (plan 11-06): its shell answers the core's mount trait
/// with `std::os::r9::mount` and exits through `std::os::r9::exit`, so
/// `USER_SHELLS` does not build it for the host.
pub const MOUNT: &str = "mount";

/// The sixth leaf and the last (plan 11-12): the shell — an r9-only shell
/// over `std::os::r9` (fork, exec, notes, `/env`), so `USER_SHELLS` does
/// not build it for the host.
pub const RC: &str = "rc";

/// The crates whose pure core the leg tests, one command each.
pub const USER_CORES: &[&str] = &[
    "cmdlib",
    "rhello",
    "wc",
    CAT,
    ECHO,
    LS,
    BIND,
    MOUNT,
    RC,
    "r9-9p",
    "factotum",
    "domctl",
    "beacon",
    "discover",
    "enrollsrv",
    "cpusrv",
    "roadssrv",
];

/// Track M's Rust crates, each in the `tools/r9term/` workspace.
pub const TRACK_M_CORES: &[&str] =
    &["r9term-proto", "r9term-draw", "r9term-vfs", "r9term-android-ffi"];

/// The cores with a portable shell (`src/main.rs`), built for the host:
/// libraries (`cmdlib`, `r9-9p`, the `r9term-*` crates) have none, and
/// r9-only shells (`factotum`, `cat`, which use `std::os::r9`) build for
/// r9 via `cargo xtask std`.
pub const USER_SHELLS: &[&str] =
    &["rhello", "wc", "domctl", "beacon", "discover", "enrollsrv", "cpusrv", "roadssrv"];

/// What one core's unit tests may take by the test harness's own clock,
/// in seconds (compilation is not in it).
pub const CORE_SECONDS_LIMIT: f64 = 1.0;

/// What one command of the leg is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The core's unit tests: judged by their result lines.
    Tests,
    /// The shell, built for the host: judged by its status alone.
    Shell,
}

/// The exact command the leg runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// The cargo program the leg was handed.
    pub program: PathBuf,
    /// `test --lib --manifest-path … --target-dir …`, or `build --bin …`.
    pub args: Vec<String>,
    /// The core the command is about, for the leg's report.
    pub core: &'static str,
    /// Which of the leg's two commands it is.
    pub kind: Kind,
}

/// The outcome of one leg: its status and the output used to count tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegOutcome {
    /// Whether the leg's process exited successfully.
    pub status_ok: bool,
    /// The leg's captured standard output.
    pub stdout: String,
}

/// What one leg's output says of its tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegReport {
    /// The tests that passed, every result line together.
    pub passed: u64,
    /// The slowest of its result lines by the harness's own clock.
    pub seconds: f64,
}

/// Where the leg's builds go: the tree's own `target/`, never a crate's
/// directory (nothing untracked is left beside the sources).
pub fn target_dir(workspace: &Path) -> PathBuf {
    workspace.join("target").join("test-user")
}

/// The commands the leg runs (a pure function: no environment, no spawn):
/// a core's tests, then its shell if it has one, a core at a time.
pub fn command_specs(cargo: &Path, workspace: &Path) -> Vec<CommandSpec> {
    let mut specs = Vec::with_capacity(USER_CORES.len() + TRACK_M_CORES.len() + USER_SHELLS.len());
    let mut leg = |manifest: PathBuf, core: &'static str, args: &[&str], kind| {
        let mut args = args.iter().map(|a| (*a).to_string()).collect::<Vec<_>>();
        args.extend([
            "--manifest-path".to_string(),
            manifest.display().to_string(),
            "--target-dir".to_string(),
            target_dir(workspace).display().to_string(),
        ]);
        specs.push(CommandSpec { program: cargo.to_path_buf(), args, core, kind });
    };
    for core in USER_CORES {
        leg(
            workspace.join(EXAMPLES).join(core).join("Cargo.toml"),
            core,
            &["test", "--lib"],
            Kind::Tests,
        );
        if USER_SHELLS.contains(core) {
            leg(
                workspace.join(EXAMPLES).join(core).join("Cargo.toml"),
                core,
                &["build", "--bin", core],
                Kind::Shell,
            );
        }
    }
    for core in TRACK_M_CORES {
        leg(
            workspace.join(TRACK_M_ROOT).join(core).join("Cargo.toml"),
            core,
            &["test", "--lib"],
            Kind::Tests,
        );
    }
    specs
}

/// Refuse before anything runs when a listed core is missing.
///
/// A listed-but-absent crate would otherwise shrink the leg into a silent
/// pass, so this names the first missing path and returns before any leg
/// runs (T-04-51).  A core needs its manifest and its `src/lib.rs`; a
/// shell, its `src/main.rs`.
pub fn preflight(workspace: &Path) -> Result<()> {
    let roots = [(EXAMPLES, USER_CORES), (TRACK_M_ROOT, TRACK_M_CORES)];
    for (root, cores) in roots {
        for core in cores {
            let dir = workspace.join(root).join(core);
            let mut wanted = vec!["Cargo.toml", "src/lib.rs"];
            if USER_SHELLS.contains(core) {
                wanted.push("src/main.rs");
            }
            for rel in wanted {
                let path = dir.join(rel);
                if !path.exists() {
                    return Err(format!(
                        "test-user: listed core {core} is missing {rel} at {}",
                        path.display()
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}

/// What a result line says: the tests that passed and the harness's own
/// seconds — `None` for any other line.
fn result_line(line: &str) -> Option<(u64, Option<f64>)> {
    let rest = line.split_once("test result: ok.")?.1;
    let passed = rest.split_whitespace().next()?.parse::<u64>().ok()?;
    let seconds = rest
        .split_once("finished in ")
        .and_then(|(_, tail)| tail.split('s').next())
        .and_then(|time| time.trim().parse::<f64>().ok());
    Some((passed, seconds))
}

/// Check one leg's output: it ran tests, every one of its result lines
/// reports tests passed and none is over [`CORE_SECONDS_LIMIT`].  A leg
/// that ran no tests is a silent pass (T-04-39); a slow one is the
/// property this leg exists to keep.
pub fn check_leg_output(spec: &CommandSpec, stdout: &str) -> Result<LegReport> {
    let leg = format!("test-user: leg {} {}", spec.program.display(), spec.args.join(" "));
    let mut report = LegReport { passed: 0, seconds: 0.0 };
    let mut lines = 0usize;
    for line in stdout.lines() {
        if line.contains("test result:") && !line.contains("test result: ok.") {
            return Err(format!("{leg}: a result line is not ok").into());
        }
        if let Some((passed, seconds)) = result_line(line) {
            if passed == 0 {
                return Err(format!("{leg}: ran no tests").into());
            }
            lines += 1;
            report.passed += passed;
            report.seconds = report.seconds.max(seconds.unwrap_or(0.0));
        }
    }
    if lines == 0 {
        return Err(format!("{leg}: ran no tests").into());
    }
    if report.seconds > CORE_SECONDS_LIMIT {
        let core = spec.core;
        let LegReport { passed, seconds } = report;
        return Err(format!(
            "test-user: {core}: {passed} tests in {seconds:.2}s, over the {CORE_SECONDS_LIMIT}s a \
             core's tests may take"
        )
        .into());
    }
    Ok(report)
}

/// Run every leg through `runner`, stopping at the first spawn error,
/// non-zero status, zero-test leg or slow leg, so no leg's status is
/// dropped or masked by a later one (T-04-52, T-04-39).  Each leg's
/// verdict is said on the way: a core's tests and their time, or its
/// shell built.
pub fn run_specs(
    specs: &[CommandSpec],
    runner: &mut dyn FnMut(&CommandSpec) -> Result<LegOutcome>,
) -> Result<()> {
    for spec in specs {
        let outcome = runner(spec)?;
        if !outcome.status_ok {
            return Err(format!(
                "test-user: leg failed: {} {}",
                spec.program.display(),
                spec.args.join(" ")
            )
            .into());
        }
        match spec.kind {
            Kind::Tests => {
                let report = check_leg_output(spec, &outcome.stdout)?;
                println!(
                    "test-user: {}: {} tests in {:.2}s",
                    spec.core, report.passed, report.seconds
                );
            }
            Kind::Shell => println!("test-user: {}: the shell builds for the host", spec.core),
        }
    }
    Ok(())
}

/// Run every leg in `workspace`, capturing and echoing each leg's output.
pub fn run(workspace: &Path, cargo: &Path) -> Result<()> {
    preflight(workspace)?;
    let specs = command_specs(cargo, workspace);

    run_specs(&specs, &mut |spec| {
        let output = std::process::Command::new(&spec.program)
            .args(&spec.args)
            .current_dir(workspace)
            .output()
            .map_err(|e| format!("test-user: run {}: {e}", spec.program.display()))?;

        use std::io::Write as _;
        let mut out = std::io::stdout();
        let _ = out.write_all(&output.stdout);
        let _ = out.flush();
        let _ = std::io::stderr().write_all(&output.stderr);

        Ok(LegOutcome {
            status_ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("r9-testuser-{name}-{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
    }

    /// The result line of a leg: the tests' count and the harness's time.
    fn report(passed: u64, seconds: &str) -> String {
        format!(
            "running {passed} tests\n\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 \
             measured; 0 filtered out; finished in {seconds}s\n"
        )
    }

    /// Every core the leg names has its own command, with its manifest,
    /// and a shell has the command that builds it.
    #[test]
    fn testuser_specs_name_every_listed_core() {
        let cargo = Path::new("/usr/bin/cargo");
        let ws = Path::new("/w");
        let specs = command_specs(cargo, ws);
        assert_eq!(
            specs.len(),
            USER_CORES.len() + USER_SHELLS.len() + TRACK_M_CORES.len(),
            "a command a core and a shell: {specs:?}"
        );
        assert!(specs.len() >= 3, "the two pilots and the port at least: {USER_CORES:?}");
        for spec in &specs {
            assert_eq!(spec.program, PathBuf::from(cargo), "every spec runs the cargo it is given");
            assert!(
                USER_CORES.contains(&spec.core) || TRACK_M_CORES.contains(&spec.core),
                "{} is a listed core",
                spec.core
            );
            if spec.kind == Kind::Shell {
                assert!(
                    USER_SHELLS.contains(&spec.core),
                    "{}: a shell's command, only for a listed shell",
                    spec.core
                );
            }
            let manifest = if USER_CORES.contains(&spec.core) {
                ws.join(EXAMPLES).join(spec.core).join("Cargo.toml")
            } else {
                ws.join(TRACK_M_ROOT).join(spec.core).join("Cargo.toml")
            }
            .display()
            .to_string();
            assert_eq!(
                &spec.args[spec.args.len() - 4..],
                [
                    "--manifest-path",
                    manifest.as_str(),
                    "--target-dir",
                    target_dir(ws).display().to_string().as_str()
                ],
                "every command is the crate's, under the tree's target"
            );
        }
        // A core's tests: its unit tests alone; its shell: the one binary.
        for core in USER_CORES {
            let tests = specs.iter().find(|s| s.core == *core && s.kind == Kind::Tests).unwrap();
            assert_eq!(&tests.args[..2], ["test", "--lib"], "{core}: the core's unit tests");
            match specs.iter().find(|s| s.core == *core && s.kind == Kind::Shell) {
                Some(shell) => {
                    assert_eq!(&shell.args[..3], ["build", "--bin", core], "{core}: its shell")
                }
                None => assert!(
                    ["cmdlib", "r9-9p", "factotum"].contains(core)
                        || [CAT, ECHO, LS, BIND, MOUNT, RC].contains(core),
                    "{core}: a library alone or r9-only shell has no host shell"
                ),
            }
        }
    }

    /// The list names the two pilots, the first port, the 9P library and
    /// factotum's core, where the tree keeps them.
    #[test]
    fn testuser_lists_the_pilots() {
        assert_eq!(
            USER_CORES,
            &[
                "cmdlib",
                "rhello",
                "wc",
                CAT,
                ECHO,
                LS,
                BIND,
                MOUNT,
                RC,
                "r9-9p",
                "factotum",
                "domctl",
                "beacon",
                "discover",
                "enrollsrv",
                "cpusrv",
                "roadssrv"
            ][..]
        );
        assert_eq!(
            USER_SHELLS,
            &["rhello", "wc", "domctl", "beacon", "discover", "enrollsrv", "cpusrv", "roadssrv"][..]
        );
        assert_eq!(
            TRACK_M_CORES,
            &["r9term-proto", "r9term-draw", "r9term-vfs", "r9term-android-ffi"][..]
        );
        assert_eq!(TRACK_M_ROOT, "tools/r9term/crates");
        assert_eq!(EXAMPLES, "sys/src/libstd_r9/examples");
        assert_eq!(target_dir(Path::new("/w")), PathBuf::from("/w/target/test-user"));
    }

    #[test]
    fn testuser_refuses_when_a_listed_core_is_missing() {
        let dir = scratch("missing");
        for core in USER_CORES {
            write(&dir, &format!("{EXAMPLES}/{core}/Cargo.toml"));
            write(&dir, &format!("{EXAMPLES}/{core}/src/lib.rs"));
            if USER_SHELLS.contains(core) {
                write(&dir, &format!("{EXAMPLES}/{core}/src/main.rs"));
            }
        }
        for core in TRACK_M_CORES {
            write(&dir, &format!("{TRACK_M_ROOT}/{core}/Cargo.toml"));
            write(&dir, &format!("{TRACK_M_ROOT}/{core}/src/lib.rs"));
        }
        preflight(&dir).expect("every listed core present must pass");

        let gone = TRACK_M_CORES[0];
        fs::remove_file(dir.join(TRACK_M_ROOT).join(gone).join("src").join("lib.rs")).unwrap();
        let err = preflight(&dir).expect_err("a core without its core must be refused").to_string();
        assert!(err.starts_with("test-user:"), "carries the test-user prefix: {err}");
        assert!(err.contains(gone), "names the core {gone}: {err}");
        assert!(err.contains("src/lib.rs"), "names what is missing: {err}");
        write(&dir, &format!("{TRACK_M_ROOT}/{gone}/src/lib.rs"));

        // A shell's file: the library alone is never asked for one.
        let shell = USER_SHELLS[0];
        fs::remove_file(dir.join(EXAMPLES).join(shell).join("src").join("main.rs")).unwrap();
        let err =
            preflight(&dir).expect_err("a shell without its file must be refused").to_string();
        assert!(err.contains(shell), "names the core {shell}: {err}");
        assert!(err.contains("src/main.rs"), "names what is missing: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A shell's command is judged by its status alone: cargo's lines are
    /// not result lines, and no test is asked of it.
    #[test]
    fn testuser_a_shell_leg_is_judged_by_its_status_alone() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let tests: Vec<_> = specs.iter().filter(|s| s.kind == Kind::Tests).cloned().collect();
        let built = "   Compiling wc v0.1.0 (…)\n    Finished dev [optimized] profile\n";
        let err = run_specs(&tests, &mut |_| {
            Ok(LegOutcome { status_ok: true, stdout: built.to_string() })
        })
        .expect_err("a tests leg that ran no tests is an error")
        .to_string();
        assert!(err.contains("ran no tests"), "{err}");
        run_specs(&specs, &mut |spec| {
            Ok(LegOutcome {
                status_ok: true,
                stdout: if spec.kind == Kind::Tests {
                    report(3, "0.00")
                } else {
                    built.to_string()
                },
            })
        })
        .expect("a shell that builds is fine with nothing counted");
    }

    #[test]
    fn testuser_treats_zero_tests_as_an_error() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let spec = &specs[0];

        let err = check_leg_output(spec, &report(0, "0.00"))
            .expect_err("a zero-test leg must be an error")
            .to_string();
        assert!(err.starts_with("test-user:"), "carries the test-user prefix: {err}");

        let err = check_leg_output(spec, "running 0 tests\n\nnothing ran here\n")
            .expect_err("a leg with no result line must be an error")
            .to_string();
        assert!(err.starts_with("test-user:"), "carries the test-user prefix: {err}");

        let report =
            check_leg_output(spec, &report(7, "0.00")).expect("a leg that passed tests is fine");
        assert_eq!(report.passed, 7);
    }

    #[test]
    fn testuser_refuses_a_failed_result_line() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let spec = &specs[0];
        let mixed = format!(
            "{}\ntest result: FAILED. 0 passed; 1 failed; finished in 0.00s\n",
            report(3, "0.00")
        );
        let err = check_leg_output(spec, &mixed)
            .expect_err("a failed result line fails the leg")
            .to_string();
        assert!(err.starts_with("test-user:"), "carries the test-user prefix: {err}");
        assert!(err.contains("not ok"), "says why: {err}");
    }

    /// A core's tests are kept fast: over the limit by the harness's own
    /// clock is an error, under it is not, and an untimed line is fine.
    #[test]
    fn testuser_refuses_a_slow_core() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let spec = &specs[0];
        let err = check_leg_output(spec, &report(4, "2.37"))
            .expect_err("a slow core must be an error")
            .to_string();
        assert!(err.starts_with("test-user:"), "carries the test-user prefix: {err}");
        assert!(err.contains(spec.core), "names the core: {err}");
        assert!(err.contains("2.37s"), "says the time: {err}");

        assert_eq!(
            check_leg_output(spec, &report(4, "0.00"))
                .expect("fifty milliseconds and under")
                .passed,
            4
        );
        assert_eq!(
            check_leg_output(spec, &report(4, "0.05")).expect("the plan's target").passed,
            4
        );
        let untimed = "running 1 test\n\ntest result: ok. 1 passed; 0 failed\n";
        let report = check_leg_output(spec, untimed).expect("a line without a time is not judged");
        assert_eq!((report.passed, report.seconds), (1, 0.0));
    }

    #[test]
    fn testuser_reports_the_first_failing_leg() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        assert!(specs.len() >= 2, "need at least two legs to test early stop: {specs:?}");

        let second = specs[1].clone();
        let second_args = second.args.join(" ");
        let mut calls = 0usize;
        let mut runner = |spec: &CommandSpec| {
            calls += 1;
            if *spec == second {
                Ok(LegOutcome { status_ok: false, stdout: String::new() })
            } else {
                Ok(LegOutcome { status_ok: true, stdout: report(5, "0.00") })
            }
        };

        let err = run_specs(&specs, &mut runner).expect_err("a failing leg must error").to_string();
        assert!(err.contains(&second_args), "names the failing leg `{second_args}`: {err}");
        assert_eq!(calls, 2, "no leg after the failing one runs");
    }

    #[test]
    fn testuser_runs_every_leg_when_all_pass() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let mut calls = 0usize;
        let mut runner = |_spec: &CommandSpec| {
            calls += 1;
            Ok(LegOutcome { status_ok: true, stdout: report(1, "0.00") })
        };
        run_specs(&specs, &mut runner).expect("every leg passed");
        assert_eq!(calls, specs.len(), "one call a leg");
    }

    #[test]
    fn testuser_uses_the_program_it_is_given() {
        let cargo = PathBuf::from("/nix/store/abc-cargo/bin/cargo");
        let specs = command_specs(&cargo, Path::new("/w"));
        assert_eq!(
            specs.len(),
            USER_CORES.len() + USER_SHELLS.len() + TRACK_M_CORES.len(),
            "a spec a core and a shell: {specs:?}"
        );
        for spec in &specs {
            assert_eq!(spec.program, cargo, "every spec runs the cargo it is given");
        }
    }
}
