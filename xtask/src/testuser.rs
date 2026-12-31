//! `test-user` runs the listed userland and r9term library tests with host std and builds
//! the portable shells. Explicit lists make a missing crate or empty suite a failure. The
//! time limit applies to test execution, not compilation.

use std::path::{Path, PathBuf};

use crate::Result;

/// The Rust programs' tree, a workspace of its own for each.
pub const EXAMPLES: &str = "sys/src/libstd_r9/examples";

/// The `tools/r9term/` workspace's crate directory.
pub const TRACK_M_ROOT: &str = "tools/r9term/crates";

pub const CAT: &str = "cat";

pub const ECHO: &str = "echo";

pub const LS: &str = "ls";

pub const BIND: &str = "bind";

pub const MOUNT: &str = "mount";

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
    "exportfs",
    "factotum",
    "domctl",
    "domstate",
    "beacon",
    "discover",
    "enrollsrv",
    "enroll",
    "meshsetup",
    "meshsession",
    "cpusrv",
    "roadssrv",
    "inst",
    "r9-rebuild",
    "r9-starship",
    "crlsync",
    "r9-plumb",
    "plumber",
    "plumb",
];

/// Standalone userland crates whose integration-test suites are registered deliberately.
pub const USER_INTEGRATION_SUITES: &[&str] = &["meshviz", "r9-infer", "domstate"];

/// Track M's Rust crates, each in the `tools/r9term/` workspace.
pub const TRACK_M_CORES: &[&str] =
    &["r9term-proto", "r9term-draw", "r9term-vfs", "r9term-android-ffi"];

/// The cores with a portable shell (`src/main.rs`), built for the host:
/// libraries (`cmdlib`, `r9-9p`, `meshsession`, `r9-plumb`, the `r9term-*` crates) have
/// none, and
/// r9-only shells (`factotum`, `cat`, which use `std::os::r9`) build for
/// r9 via `cargo xtask std`.
pub const USER_SHELLS: &[&str] = &[
    "rhello",
    "wc",
    "exportfs",
    "domctl",
    "beacon",
    "discover",
    "enrollsrv",
    "enroll",
    "meshsetup",
    "cpusrv",
    "roadssrv",
    "inst",
    "r9-rebuild",
    "r9-starship",
    "crlsync",
    "plumber",
    "plumb",
];

/// What one core's unit tests may take by the test harness's own clock,
/// in seconds (compilation is not in it).
pub const CORE_SECONDS_LIMIT: f64 = 1.0;

/// Measured exceptions for unit-test suites, keyed by core. Discover's exhaustive
/// canonical-frame bit-flip test performs thousands of Ed25519 verifications.
const TEST_SECONDS_OVERRIDES: &[(&str, f64)] = &[("discover", 2.0), ("domstate", 2.0)];
const E2E_SECONDS_LIMIT: f64 = 30.0;

/// What one command of the leg is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The core's unit tests: judged by their result lines.
    Tests,
    /// Real TCP, witness fsyncs and the production one-second idle poll.
    EndToEnd,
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
    let mut specs =
        Vec::with_capacity(USER_CORES.len() + TRACK_M_CORES.len() + USER_SHELLS.len() + 1);
    let mut leg = |manifest: PathBuf, core: &'static str, args: &[&str], kind| {
        let mut args = args.iter().map(|a| (*a).to_string()).collect::<Vec<_>>();
        args.extend([
            "--manifest-path".to_string(),
            manifest.display().to_string(),
            "--target-dir".to_string(),
            target_dir(workspace).display().to_string(),
        ]);
        if core == "cpusrv" && kind == Kind::Tests {
            let mut integration = args.clone();
            integration.extend(["--".into(), "e2e::".into()]);
            args.extend(["--".into(), "--skip".into(), "e2e::".into()]);
            specs.push(CommandSpec { program: cargo.to_path_buf(), args, core, kind });
            specs.push(CommandSpec {
                program: cargo.to_path_buf(),
                args: integration,
                core,
                kind: Kind::EndToEnd,
            });
        } else {
            specs.push(CommandSpec { program: cargo.to_path_buf(), args, core, kind });
        }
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
    for suite in USER_INTEGRATION_SUITES {
        leg(
            workspace.join(EXAMPLES).join(suite).join("Cargo.toml"),
            suite,
            &["test", "--tests"],
            Kind::Tests,
        );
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

/// Check all manifests, library roots and portable shell entry points before running the
/// first leg.
pub fn preflight(workspace: &Path) -> Result<()> {
    let roots = [
        (EXAMPLES, USER_CORES),
        (EXAMPLES, USER_INTEGRATION_SUITES),
        (TRACK_M_ROOT, TRACK_M_CORES),
    ];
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

/// Require passing tests within the harness time limit.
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
    let limit = match spec.kind {
        Kind::EndToEnd => E2E_SECONDS_LIMIT,
        Kind::Tests => TEST_SECONDS_OVERRIDES
            .iter()
            .find_map(|(core, limit)| (*core == spec.core).then_some(*limit))
            .unwrap_or(CORE_SECONDS_LIMIT),
        Kind::Shell => CORE_SECONDS_LIMIT,
    };
    if report.seconds > limit {
        let core = spec.core;
        let LegReport { passed, seconds } = report;
        return Err(format!(
            "test-user: {core}: {passed} tests in {seconds:.2}s, over the {limit}s limit"
        )
        .into());
    }
    Ok(report)
}

/// Stop at the first failed command, missing result or time limit violation.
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
            Kind::Tests | Kind::EndToEnd => {
                let report = check_leg_output(spec, &outcome.stdout)?;
                let suffix = if spec.kind == Kind::EndToEnd { " e2e" } else { "" };
                println!(
                    "test-user: {}{suffix}: {} tests in {:.2}s",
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
            USER_CORES.len()
                + USER_SHELLS.len()
                + USER_INTEGRATION_SUITES.len()
                + TRACK_M_CORES.len()
                + 1,
            "a command a core and a shell: {specs:?}"
        );
        assert!(specs.len() >= 3, "the two pilots and the port at least: {USER_CORES:?}");
        for spec in &specs {
            assert_eq!(spec.program, PathBuf::from(cargo), "every spec runs the cargo it is given");
            assert!(
                USER_CORES.contains(&spec.core)
                    || USER_INTEGRATION_SUITES.contains(&spec.core)
                    || TRACK_M_CORES.contains(&spec.core),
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
            let manifest = if USER_CORES.contains(&spec.core)
                || USER_INTEGRATION_SUITES.contains(&spec.core)
            {
                ws.join(EXAMPLES).join(spec.core).join("Cargo.toml")
            } else {
                ws.join(TRACK_M_ROOT).join(spec.core).join("Cargo.toml")
            }
            .display()
            .to_string();
            let cargo_args = spec.args.split(|s| s == "--").next().unwrap();
            assert_eq!(
                &cargo_args[cargo_args.len() - 4..],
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
                    ["cmdlib", "r9-9p", "r9-plumb", "factotum", "meshsession", "domstate"].contains(core)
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
                "exportfs",
                "factotum",
                "domctl",
                "domstate",
                "beacon",
                "discover",
                "enrollsrv",
                "enroll",
                "meshsetup",
                "meshsession",
                "cpusrv",
                "roadssrv",
                "inst",
                "r9-rebuild",
                "r9-starship",
                "crlsync",
                "r9-plumb",
                "plumber",
                "plumb"
            ][..]
        );
        assert_eq!(
            USER_SHELLS,
            &[
                "rhello",
                "wc",
                "exportfs",
                "domctl",
                "beacon",
                "discover",
                "enrollsrv",
                "enroll",
                "meshsetup",
                "cpusrv",
                "roadssrv",
                "inst",
                "r9-rebuild",
                "r9-starship",
                "crlsync",
                "plumber",
                "plumb"
            ][..]
        );
        assert_eq!(USER_INTEGRATION_SUITES, &["meshviz", "r9-infer", "domstate"][..]);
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
        for suite in USER_INTEGRATION_SUITES {
            write(&dir, &format!("{EXAMPLES}/{suite}/Cargo.toml"));
            write(&dir, &format!("{EXAMPLES}/{suite}/src/lib.rs"));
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
                stdout: if spec.kind != Kind::Shell {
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
    fn testuser_scopes_discover_time_budget_to_its_unit_suite() {
        let specs = command_specs(Path::new("/usr/bin/cargo"), Path::new("/w"));
        let discover =
            specs.iter().find(|s| s.core == "discover" && s.kind == Kind::Tests).unwrap();
        assert_eq!(check_leg_output(discover, &report(20, "1.52")).unwrap().passed, 20);
        assert!(check_leg_output(discover, &report(20, "2.01")).is_err());

        let other = specs.iter().find(|s| s.core == "cmdlib" && s.kind == Kind::Tests).unwrap();
        assert!(check_leg_output(other, &report(4, "1.00")).is_ok());
        assert!(check_leg_output(other, &report(4, "1.01")).is_err());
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
    fn tcp_and_durable_admission_tests_are_bounded_and_not_skipped() {
        let specs = command_specs(Path::new("cargo"), Path::new("/w"));
        let core = specs.iter().find(|s| s.core == "cpusrv" && s.kind == Kind::Tests).unwrap();
        let e2e = specs.iter().find(|s| s.kind == Kind::EndToEnd).unwrap();
        assert_eq!(e2e.core, "cpusrv");
        assert_eq!(&core.args[core.args.len() - 3..], ["--", "--skip", "e2e::"]);
        assert_eq!(&e2e.args[e2e.args.len() - 2..], ["--", "e2e::"]);
        assert!(check_leg_output(core, &report(5, "2.06")).is_err());
        assert!(check_leg_output(e2e, &report(5, "2.06")).is_ok());
        assert!(check_leg_output(e2e, &report(0, "0.01")).is_err());
        assert!(check_leg_output(e2e, &report(5, "30.01")).is_err());
    }

    #[test]
    fn testuser_uses_the_program_it_is_given() {
        let cargo = PathBuf::from("/nix/store/abc-cargo/bin/cargo");
        let specs = command_specs(&cargo, Path::new("/w"));
        assert_eq!(
            specs.len(),
            USER_CORES.len()
                + USER_SHELLS.len()
                + USER_INTEGRATION_SUITES.len()
                + TRACK_M_CORES.len()
                + 1,
            "a spec a core and a shell: {specs:?}"
        );
        for spec in &specs {
            assert_eq!(spec.program, cargo, "every spec runs the cargo it is given");
        }
    }
}
