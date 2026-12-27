//! `cargo xtask gate` runs the full flake app suite (`--full`) or one of the certified
//! mesh gates (`--stream`, `--vmnet`, ...).  The quick x86_64 drawterm check is retired
//! with the mesh-only rescope (2026-12-16): drawterm spoke p9sk1 to `cpu -R`, and the
//! remote-session gate is now `nix run .#boot-r9-cpu-session-x64` (cpusrv over Noise).
//! The full gate records app results under `target/gate/<run-id>/`.

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{Arch, Result, workspace};

/// Flake app names for the full x86_64 gate.
pub const FULL_APPS_X86_64: &[&str] = &[
    "boot-r9-x64",
    "boot-r9-smoke-x64",
    "boot-r9-tier1-x64",
    "boot-r9-net-smoke-x64",
    "boot-r9-services-x64",
    "boot-r9-churn-x64",
    "boot-r9-auth-x64",
    "boot-r9-smp-stress-x64",
    "boot-r9-mem-pressure-x64",
    "boot-r9-ornaments-x64",
];

pub const FULL_APPS_AARCH64: &[&str] = &[
    "boot-r9-smoke",
    "boot-r9-net-smoke",
    "boot-r9-tier1",
    "boot-r9-cpu",
    "boot-r9-smp-stress",
    "boot-r9-mem-pressure",
    "boot-r9-ornaments-a64",
];

/// Map flake attributes to the scripts' `R9_GATE_OUT` defaults. Using the attribute as a
/// directory can silently yield an empty capture.
pub const FULL_APP_OUT_DIRS_X86_64: &[(&str, &str)] = &[
    ("boot-r9-x64", "boot-r9-x64"),
    ("boot-r9-smoke-x64", "smoke-r9-x64"),
    ("boot-r9-tier1-x64", "tier1-r9-x64"),
    ("boot-r9-net-smoke-x64", "smoke-r9-net-x64"),
    ("boot-r9-services-x64", "services-r9-x64"),
    ("boot-r9-churn-x64", "churn-r9-x64"),
    ("boot-r9-auth-x64", "smoke-r9-auth-x64"),
    ("boot-r9-smp-stress-x64", "smp-stress-r9-x64"),
    ("boot-r9-mem-pressure-x64", "mem-pressure-r9-x64"),
    ("boot-r9-ornaments-x64", "rio-living-window-ornaments-x64"),
];

/// The two tap-venue apps are NOT in the full tier (they need the owner's
/// bridge), but equivalence.tsv carries their rows, so `step_equiv` needs
/// the same real path map for them.
pub const TAP_APP_OUT_DIRS_X86_64: &[(&str, &str)] = &[
    ("boot-r9-net-soak-x64", "soak-r9-net-x64"),
    ("boot-r9-stress-x64", "stress-r9-net-x64"),
];

/// Full-tier x86_64 apps that LB-4 Step 1 moved onto `r9-vm`: they have no
/// `nix/gates/<dir>.sh` left to assert.  Their `R9_GATE_OUT` default lives
/// in the flake app (mkSmokeX64App), and the app keeps writing the same
/// `target/gates/<dir>` the map names, so the out-dir entry (and the
/// witness-map equality and the full capture loop) stay untouched.
#[allow(dead_code)]
pub const FULL_APPS_X86_64_NO_SCRIPT: &[&str] = &[
    "boot-r9-x64",
    "boot-r9-smoke-x64",
    "boot-r9-net-smoke-x64",
    "boot-r9-churn-x64",
    "boot-r9-smp-stress-x64",
    "boot-r9-ornaments-x64",
];

/// Tap-venue x86_64 apps moved onto `r9-vm` whose scripts were retired.
#[allow(dead_code)]
pub const TAP_APPS_X86_64_NO_SCRIPT: &[&str] = &[
    "boot-r9-net-soak-x64",
    "boot-r9-stress-x64",
];

/// Full-tier aarch64 apps whose `nix/gates/<dir>.sh` scripts were retired
/// with the `r9-vm` move; their out-dir entries stay.
#[allow(dead_code)]
pub const FULL_APPS_AARCH64_NO_SCRIPT: &[&str] = &[
    "boot-r9-smoke",
    "boot-r9-net-smoke",
    "boot-r9-tier1",
    "boot-r9-cpu",
    "boot-r9-smp-stress",
    "boot-r9-ornaments-a64",
];

pub const FULL_APP_OUT_DIRS_AARCH64: &[(&str, &str)] = &[
    ("boot-r9-smoke", "smoke-r9"),
    ("boot-r9-net-smoke", "smoke-r9-net"),
    ("boot-r9-tier1", "tier1-r9"),
    ("boot-r9-cpu", "cpu-r9"),
    ("boot-r9-smp-stress", "smp-stress-r9"),
    ("boot-r9-mem-pressure", "mem-pressure-r9"),
    ("boot-r9-ornaments-a64", "rio-living-window-ornaments-a64"),
];

/// The app's actual `R9_GATE_OUT` directory name for `arch` (`app`
/// itself when unmapped — the apps whose attr name IS the directory).
pub fn app_out_dir(arch: Arch, app: &str) -> &str {
    let tables: [&[(&str, &str)]; 2] = match arch {
        Arch::X86_64 => [FULL_APP_OUT_DIRS_X86_64, TAP_APP_OUT_DIRS_X86_64],
        Arch::Aarch64 => [FULL_APP_OUT_DIRS_AARCH64, &[]],
        Arch::Riscv64 => [&[], &[]],
    };
    tables
        .iter()
        .find_map(|table| table.iter().find(|(name, _)| *name == app).map(|(_, dir)| *dir))
        .unwrap_or(app)
}

/// The full tier's app list for `arch` (empty for riscv64: no moved gate).
pub fn full_apps(arch: Arch) -> &'static [&'static str] {
    match arch {
        Arch::X86_64 => FULL_APPS_X86_64,
        Arch::Aarch64 => FULL_APPS_AARCH64,
        Arch::Riscv64 => &[],
    }
}

/// The full tier's app list for a flake system name.
fn flake_system(arch: Arch) -> Result<&'static str> {
    match arch {
        Arch::X86_64 => Ok("x86_64-linux"),
        Arch::Aarch64 => Ok("aarch64-linux"),
        Arch::Riscv64 => {
            Err("GATE-VENUE riscv64 — no moved gate app exists for riscv64 (D-14)".into())
        }
    }
}

pub struct GateStep {
    arch: Arch,
    full: bool,
    vmnet: bool,
    stream: bool,
    stream_crl: bool,
    stream_rekey: bool,
    three_vm_vde: bool,
    three_vm_vde_star: bool,
    accel: Option<String>,
}

impl GateStep {
    pub fn new(matches: &clap::ArgMatches) -> Self {
        let arch = Arch::from(matches);
        let full = matches.get_flag("full");
        let vmnet = matches.get_flag("vmnet");
        let stream = matches.get_flag("stream");
        let stream_crl = matches.get_flag("stream-crl");
        let stream_rekey = matches.get_flag("stream-rekey");
        let three_vm_vde = matches.get_flag("three-vm-vde");
        let three_vm_vde_star = matches.get_flag("three-vm-vde-star");
        let accel = matches
            .try_get_one::<String>("accel")
            .ok()
            .flatten()
            .cloned()
            .or_else(|| env::var("R9_ACCEL").ok())
            .filter(|value| !value.trim().is_empty());
        Self {
            arch,
            full,
            vmnet,
            stream,
            stream_crl,
            stream_rekey,
            three_vm_vde,
            three_vm_vde_star,
            accel,
        }
    }

    pub fn run(self) -> Result<()> {
        if self.vmnet {
            return self.run_mesh(
                "vmnet",
                "boot-r9-mesh-two-vm-vmnet-a64",
                true,
                "mesh-two-vm-vmnet-a64",
            );
        }
        if self.stream {
            return self.run_mesh(
                "stream",
                "boot-r9-mesh-two-vm-stream-a64",
                false,
                "mesh-two-vm-stream-a64",
            );
        }
        if self.stream_crl {
            return self.run_mesh(
                "stream-crl",
                "boot-r9-mesh-two-vm-stream-crl-a64",
                false,
                "mesh-two-vm-stream-crl-a64",
            );
        }
        if self.stream_rekey {
            return self.run_mesh(
                "stream-rekey",
                "boot-r9-mesh-two-vm-stream-rekey-a64",
                false,
                "mesh-two-vm-stream-rekey-a64",
            );
        }
        if self.three_vm_vde {
            return self.run_mesh(
                "three-vm-vde",
                "boot-r9-mesh-three-vm-vde-a64",
                false,
                "mesh-three-vm-vde-a64",
            );
        }
        if self.three_vm_vde_star {
            return self.run_mesh(
                "three-vm-vde-star",
                "boot-r9-mesh-three-vm-vde-star-a64",
                false,
                "mesh-three-vm-vde-star-a64",
            );
        }
        if self.full {
            return self.run_full();
        }
        Err("GATE-RETIRED quick — the drawterm gate (p9sk1 over `cpu -R`) is retired with the \
             mesh-only rescope; run `--full`, a mesh gate (`--stream`, ...) or \
             `nix run .#boot-r9-cpu-session-x64` (cpusrv over Noise)"
            .into())
    }

    /// The stream link uses a point-to-point Unix socket; socket_vmnet requires macOS.
    fn run_mesh(
        self,
        venue: &str,
        app: &str,
        macos_only: bool,
        capture: &str,
    ) -> Result<()> {
        if macos_only && !cfg!(target_os = "macos") {
            return Err(format!(
                "GATE-VENUE {venue} — the socket_vmnet bridge is macOS-only (the daemon owns \
                 the vmnet entitlement); run it on the Mac with the daemon started"
            )
            .into());
        }
        if command_in_path("nix").is_none() {
            return Err(format!(
                "GATE-VENUE nix-missing — the {venue} gate drives the flake app with nix"
            )
            .into());
        }
        let mut cmd = Command::new("nix");
        cmd.args(["run", &format!(".#{app}")]).current_dir(workspace());
        if let Some(accel) = &self.accel {
            cmd.env("R9_ACCEL", accel);
        }
        let ok = cmd.status().map(|status| status.success()).unwrap_or(false);
        if !ok {
            return Err(format!(
                "GATE-FAIL {venue} — the gate failed (captures under \
                 target/gates/{capture})"
            )
            .into());
        }
        println!("GATE PASS {venue} aarch64");
        Ok(())
    }

    fn run_full(self) -> Result<()> {
        let system = flake_system(self.arch)?;
        let apps = full_apps(self.arch);
        if apps.is_empty() {
            return Err("GATE-VENUE full — no moved gate app list exists for this architecture".into());
        }
        let run_id = run_id();
        let gate_dir = target_gate_dir(&run_id);
        fs::create_dir_all(&gate_dir)?;
        if command_in_path("nix").is_none() {
            return Err(
                "GATE-VENUE nix-missing — the full tier drives the flake apps with nix; run \
                 inside the Linux devshell (`nix develop`)"
                    .into(),
            );
        }

        let mut missing = Vec::new();
        for app in apps {
            let reference = format!(".#apps.{system}.{app}.program");
            let ok = Command::new("nix")
                .args(["eval", "--raw", &reference])
                .current_dir(workspace())
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);
            if !ok {
                missing.push(*app);
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "GATE-FAIL full-apps-missing — apps.{system} does not provide: {} (plans 01-21, \
                 01-23, 01-24, 01-30 and 01-31 move them)",
                missing.join(", ")
            )
            .into());
        }

        let mut failed = Vec::new();
        let mut tsv = String::from("app\tresult\n");
        for app in apps {
            let capture = app_out_dir(self.arch, app);
            println!("gate: full app {app} (capture target/gates/{capture})");
            let ok = Command::new("nix")
                .args(["run", &format!(".#{app}")])
                .current_dir(workspace())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            tsv.push_str(&format!("{app}\t{}\n", if ok { "PASS" } else { "FAIL" }));
            if !ok {
                failed.push(*app);
            }
        }
        fs::write(gate_dir.join("full.tsv"), tsv)?;
        if !failed.is_empty() {
            return Err(format!(
                "GATE-FAIL full-run — apps failed: {} (results: {})",
                failed.join(", "),
                gate_dir.join("full.tsv").display()
            )
            .into());
        }
        println!("GATE PASS full {system} run={run_id}");
        Ok(())
    }
}

fn command_in_path(name: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    env::split_paths(&paths).map(|dir| dir.join(name)).find(|candidate| {
        candidate.is_file()
            && fs::metadata(candidate)
                .map(|meta| meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    })
}

fn run_id() -> String {
    let seconds =
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default();
    format!("{}-{seconds}", std::process::id())
}

fn target_gate_dir(run_id: &str) -> PathBuf {
    workspace().join("target/gate").join(run_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn full_tier_lists_are_complete() {
        let x86_64 = full_apps(Arch::X86_64);
        for app in [
            "boot-r9-x64",
            "boot-r9-smoke-x64",
            "boot-r9-tier1-x64",
            "boot-r9-net-smoke-x64",
            "boot-r9-services-x64",
            "boot-r9-churn-x64",
            "boot-r9-auth-x64",
            "boot-r9-smp-stress-x64",
            "boot-r9-mem-pressure-x64",
            "boot-r9-ornaments-x64",
        ] {
            assert!(x86_64.contains(&app), "x86-64 full tier lacks {app}: {x86_64:?}");
        }
        assert_eq!(x86_64.len(), 10);
        assert!(!x86_64.contains(&"drawterm-gate-x64"), "the drawterm gate is retired (mesh-only)");

        let aarch64 = full_apps(Arch::Aarch64);
        for app in [
            "boot-r9-smoke",
            "boot-r9-net-smoke",
            "boot-r9-tier1",
            "boot-r9-cpu",
            "boot-r9-smp-stress",
            "boot-r9-mem-pressure",
            "boot-r9-ornaments-a64",
        ] {
            assert!(aarch64.contains(&app), "aarch64 full tier lacks {app}: {aarch64:?}");
        }
        assert_eq!(aarch64.len(), 7);

        assert!(full_apps(Arch::Riscv64).is_empty());
    }

    /// Keep the full app list, each script's output directory and the witness map in
    /// sync.
    #[test]
    fn full_tier_output_dirs_match_the_scripts_and_witness_map() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the workspace root above xtask");

        for (arch, apps) in [
            (Arch::X86_64, FULL_APPS_X86_64),
            (Arch::Aarch64, FULL_APPS_AARCH64),
        ] {
            let table = match arch {
                Arch::X86_64 => FULL_APP_OUT_DIRS_X86_64,
                Arch::Aarch64 => FULL_APP_OUT_DIRS_AARCH64,
                Arch::Riscv64 => &[],
            };
            for app in apps {
                assert!(
                    table.iter().any(|(name, _)| name == app),
                    "{}: the full tier lists {app} but the output-dir map does not",
                    if arch == Arch::X86_64 { "x86_64" } else { "aarch64" }
                );
                let dir = app_out_dir(arch, app);
                let no_script = match arch {
                    Arch::X86_64 => FULL_APPS_X86_64_NO_SCRIPT,
                    Arch::Aarch64 => FULL_APPS_AARCH64_NO_SCRIPT,
                    Arch::Riscv64 => &[],
                };
                if no_script.contains(&app) {
                    // LB-4 Step 1: the app runs through r9-vm and its
                    // R9_GATE_OUT default lives in the flake app; only the
                    // script assertions are exempt — the map entry stays.
                    continue;
                }
                let script = root.join(format!("nix/gates/{dir}.sh"));
                let text = fs::read_to_string(&script)
                    .unwrap_or_else(|e| panic!("{}: {e}", script.display()));
                let default = format!("R9_GATE_OUT=\"${{R9_GATE_OUT:-$R9_ROOT/target/gates/{dir}}}\"");
                assert!(
                    text.lines().any(|line| line.trim() == default),
                    "{} must default R9_GATE_OUT to target/gates/{dir} (the map's entry for {app})",
                    script.display()
                );
            }
            for (app, _) in table {
                assert!(
                    apps.contains(app),
                    "{}: the output-dir map carries {app}, which the full tier does not list",
                    if arch == Arch::X86_64 { "x86_64" } else { "aarch64" }
                );
            }
        }

        for (app, _) in TAP_APP_OUT_DIRS_X86_64 {
            assert!(
                !FULL_APPS_X86_64.contains(app),
                "{app}: the tap-venue apps are not full-tier apps"
            );
            if TAP_APPS_X86_64_NO_SCRIPT.contains(app) {
                continue;
            }
            let dir = app_out_dir(Arch::X86_64, app);
            let script = root.join(format!("nix/gates/{dir}.sh"));
            let text =
                fs::read_to_string(&script).unwrap_or_else(|e| panic!("{}: {e}", script.display()));
            let default = format!("R9_GATE_OUT=\"${{R9_GATE_OUT:-$R9_ROOT/target/gates/{dir}}}\"");
            assert!(
                text.lines().any(|line| line.trim() == default),
                "{} must default R9_GATE_OUT to target/gates/{dir} (the map's entry for {app})",
                script.display()
            );
        }

        let witness = root.join(
            ".planning/milestones/v3.0-phases/01-stage-p0-cross-build-harness/witness/run-witness.sh",
        );
        let text =
            fs::read_to_string(&witness).unwrap_or_else(|e| panic!("{}: {e}", witness.display()));
        let start = text
            .find("FULL_APP_OUT_DIRS=(")
            .expect("run-witness.sh carries the FULL_APP_OUT_DIRS map")
            + "FULL_APP_OUT_DIRS=(".len();
        let end = start + text[start..].find("\n)").expect("the map array closes");
        let shell: Vec<(&str, &str)> = text[start..end]
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| line.split_once(':').expect("app:dir"))
            .collect();
        assert_eq!(
            shell.as_slice(),
            [FULL_APP_OUT_DIRS_X86_64, TAP_APP_OUT_DIRS_X86_64].concat().as_slice(),
            "run-witness.sh's FULL_APP_OUT_DIRS must equal the xtask map (full tier + tap rows)"
        );
    }

    /// Stop C2: a green `GATE PASS full` still exited 1 because the
    /// witness capture loop walked the whole app→dir map, which carries
    /// the two tap-venue rows only the separate soak/stress steps
    /// produce.  The copy loop must iterate the EIGHT full-tier apps and
    /// resolve each dir through the map.
    #[test]
    fn full_capture_loop_covers_only_the_full_tier() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the workspace root above xtask");
        let witness = root.join(
            ".planning/milestones/v3.0-phases/01-stage-p0-cross-build-harness/witness/run-witness.sh",
        );
        let text =
            fs::read_to_string(&witness).unwrap_or_else(|e| panic!("{}: {e}", witness.display()));
        let body = text
            .split("step_full() {")
            .nth(1)
            .expect("run-witness.sh carries step_full")
            .split("record full")
            .next()
            .expect("step_full records its verdict");
        assert!(
            body.contains("for app in \"${FULL_APPS[@]}\"; do"),
            "step_full must iterate FULL_APPS (the eight full-tier apps)"
        );
        assert!(
            body.contains("dir=$(app_out_dir \"$app\")"),
            "step_full must resolve each app's actual R9_GATE_OUT dir through app_out_dir"
        );
        assert!(
            !body.contains("FULL_APP_OUT_DIRS"),
            "step_full must not walk the whole app→dir map: its soak/stress rows are separate steps"
        );
    }

    /// Before the first spawn, only `match_max -d` affects future children. A bare
    /// `match_max` needs an existing spawn.
    #[test]
    fn every_driver_sets_its_match_buffer_where_it_reaches_a_spawn() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gates");
        let mut drivers = Vec::new();
        for arch in ["x86_64", "aarch64"] {
            for entry in fs::read_dir(root.join(arch)).expect("the architecture's gates read") {
                let path = entry.expect("an entry reads").path();
                if path.extension().is_some_and(|ext| ext == "expect") {
                    drivers.push(path);
                }
            }
        }
        drivers.sort();
        assert!(drivers.len() >= 26, "the drivers the sweep of 2026-12-06 counted: {drivers:?}");
        for driver in drivers {
            let name = driver.strip_prefix(&root).unwrap().display().to_string();
            let lines: Vec<String> = fs::read_to_string(&driver)
                .unwrap_or_else(|e| panic!("{name}: {e}"))
                .lines()
                .map(str::trim_start)
                .map(str::to_owned)
                .collect();
            let first_spawn = lines
                .iter()
                .position(|line| line.starts_with("spawn "))
                .unwrap_or_else(|| panic!("{name}: no spawn"));
            let buffers: Vec<(usize, &str)> = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| line.starts_with("match_max"))
                .map(|(i, line)| (i, line.as_str()))
                .collect();
            assert!(!buffers.is_empty(), "{name}: no match_max");
            for (i, line) in buffers {
                assert!(
                    line.contains(" -d ") || i > first_spawn,
                    "{name}:{}: a bare match_max before the first spawn reaches no spawn — set \
                     the default with -d, or set it after the spawn",
                    i + 1
                );
            }
        }
    }
}
