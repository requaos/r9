#![forbid(unsafe_code)]

//! Plan r9's declarative state realizer: the `r9nvram` A/B vault, the atomic
//! `gen-NNNN` generation compiler, and the unit-diff supervisor.
//!
//! The crate is standalone: the pure modules are exercised on any host, and
//! `cargo xtask std` builds the same binary as a native r9 ELF64.  Live
//! activation is delegated to the resident supervisor (`/srv/r9-sup.ctl`);
//! this binary never mutates system files behind the caller's back.

pub mod generation;
pub mod nvram;
pub mod supervisor;

use r9_nixcfg::schema::UnlockPolicy;
use r9_nixcfg::{EvaluatedGeneration, StdFsLoader, evaluate_node_config};

use generation::{CompiledGeneration, GenerationRoot, compile_units};
use nvram::{
    DevRandomEntropy, FileBlockStore, KdfParams, VaultKind, commit_vault_record,
    read_latest_vault_record,
};
use supervisor::{
    HostProcessLauncher, SessionChange, SessionPending, SupervisorState, compute_reconcile_plan,
};

pub const USAGE: &str = "\
usage: r9-rebuild <command> [options]

  check       --config <path> [--arch <x86_64|aarch64>]
  build       --config <path> [--root <dir>] [--generations <n>] [--arch <arch>]
  switch      --config <path> [--root <dir>] [--generations <n>] [--apply] [--arch <arch>]
  install     --config <path> [--root <dir>] [--generations <n>] [--yes] [--arch <arch>]
  rollback    [--root <dir>] [--to gen-NNNN] [--apply]
  generations [--root <dir>]
  nvram-seal  --device <path> --secret-file <path> --payload <file>
              [--operator] [--policy passphrase|platform-seed|ephemeral|dual-operator]
  nvram-verify --device <path> --secret-file <path> [--operator]
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Check { config: String, arch: String },
    Build { config: String, root: String, generations: usize, arch: String },
    Switch { config: String, root: String, generations: usize, apply: bool, arch: String },
    Install { config: String, root: String, generations: usize, yes: bool, arch: String },
    Rollback { root: String, to: Option<String>, apply: bool },
    Generations { root: String },
    NvramSeal { device: String, secret_file: String, payload: String, operator: bool, policy: UnlockPolicy },
    NvramVerify { device: String, secret_file: String, operator: bool },
}

/// The host architecture used when `--arch` is omitted.
pub fn default_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" }
}

struct Args {
    items: Vec<String>,
    index: usize,
}

impl Args {
    fn new(items: Vec<String>) -> Self {
        Self { items, index: 0 }
    }

    fn next(&mut self) -> Option<String> {
        let item = self.items.get(self.index)?.clone();
        self.index += 1;
        Some(item)
    }

    fn value(&mut self, flag: &str) -> Result<String, String> {
        self.next().ok_or_else(|| format!("{flag} requires a value"))
    }
}

/// Parses the CLI without touching the filesystem.
pub fn parse_cli(raw: &[String]) -> Result<CliCommand, String> {
    let Some(command) = raw.first().map(String::as_str) else {
        return Err(USAGE.to_owned());
    };
    if command == "help" || command == "--help" || command == "-h" {
        return Ok(CliCommand::Help);
    }

    let mut args = Args::new(raw[1..].to_vec());
    let mut config: Option<String> = None;
    let mut root = "/".to_owned();
    let mut arch = default_arch().to_owned();
    let mut generations = 10usize;
    let mut apply = false;
    let mut yes = false;
    let mut to = None;
    let mut device = None;
    let mut secret_file = None;
    let mut payload = None;
    let mut operator = false;
    let mut policy = UnlockPolicy::PlatformSeed;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--config" => config = Some(args.value("--config")?),
            "--root" => root = args.value("--root")?,
            "--arch" => {
                let value = args.value("--arch")?;
                arch = r9_nixcfg::schema::Arch::parse(&value)
                    .ok_or_else(|| format!("invalid --arch '{value}'"))?
                    .as_str()
                    .to_owned();
            }
            "--generations" => {
                let value = args.value("--generations")?;
                generations = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --generations '{value}'"))?
                    .max(1);
            }
            "--to" => to = Some(args.value("--to")?),
            "--device" => device = Some(args.value("--device")?),
            "--secret-file" => secret_file = Some(args.value("--secret-file")?),
            "--payload" => payload = Some(args.value("--payload")?),
            "--policy" => {
                let value = args.value("--policy")?;
                policy = match value.as_str() {
                    "passphrase" => UnlockPolicy::Passphrase,
                    "platform-seed" => UnlockPolicy::PlatformSeed,
                    "ephemeral" => UnlockPolicy::Ephemeral,
                    "dual-operator" => UnlockPolicy::DualOperator,
                    other => return Err(format!("invalid --policy '{other}'")),
                };
            }
            "--apply" => apply = true,
            "--yes" => yes = true,
            "--operator" => operator = true,
            other => return Err(format!("unrecognized argument '{other}'\n{USAGE}")),
        }
    }

    let need_config = |command: &str| {
        config.clone().ok_or_else(|| format!("'{command}' requires --config <path>"))
    };
    let need = |name: &str, value: &Option<String>| {
        value.clone().ok_or_else(|| format!("{name} is required"))
    };

    match command {
        "check" => Ok(CliCommand::Check { config: need_config(command)?, arch }),
        "build" => Ok(CliCommand::Build { config: need_config(command)?, root, generations, arch }),
        "switch" => {
            Ok(CliCommand::Switch { config: need_config(command)?, root, generations, apply, arch })
        }
        "install" => {
            Ok(CliCommand::Install { config: need_config(command)?, root, generations, yes, arch })
        }
        "rollback" => Ok(CliCommand::Rollback { root, to, apply }),
        "generations" => Ok(CliCommand::Generations { root }),
        "nvram-seal" => Ok(CliCommand::NvramSeal {
            device: need("--device", &device)?,
            secret_file: need("--secret-file", &secret_file)?,
            payload: need("--payload", &payload)?,
            operator,
            policy,
        }),
        "nvram-verify" => Ok(CliCommand::NvramVerify {
            device: need("--device", &device)?,
            secret_file: need("--secret-file", &secret_file)?,
            operator,
        }),
        other => Err(format!("unknown command '{other}'\n{USAGE}")),
    }
}

fn evaluate(config: &str, arch: &str) -> Result<EvaluatedGeneration, String> {
    evaluate_node_config(&StdFsLoader, config, arch).map_err(|e| e.to_string())
}

fn bound_check(compiled: &CompiledGeneration) -> Result<(), String> {
    for unit in &compiled.units {
        supervisor::validate_argv_bound(unit).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn root_for(root: &str) -> GenerationRoot {
    GenerationRoot::new(root)
}

#[cfg(target_os = "r9")]
fn activate_bin_generation(
    root: &std::path::Path,
    arch: r9_nixcfg::schema::Arch,
    previous: Option<u32>,
    next: u32,
) -> Result<(), String> {
    use std::os::r9::{MountFlags, bind, unmount};

    let objtype = match arch {
        r9_nixcfg::schema::Arch::Aarch64 => "arm64",
        r9_nixcfg::schema::Arch::X86_64 => "amd64",
    };
    let bin_target = root.join("bin");
    let gen_bin = |num: u32| {
        root.join("cfg/r9/generations")
            .join(format!("gen-{num:04}"))
            .join("sw")
            .join(objtype)
            .join("bin")
    };
    let new = gen_bin(next);
    if !new.is_dir() {
        return Ok(());
    }
    if let Some(prev) = previous {
        let old = gen_bin(prev);
        let _ = unmount(Some(old.as_path()), bin_target.as_path());
    }
    bind(new.as_path(), bin_target.as_path(), MountFlags::MBEFORE)
        .map_err(|e| format!("bind {} {}: {e}", new.display(), bin_target.display()))
}

#[cfg(not(target_os = "r9"))]
fn activate_bin_generation(
    _root: &std::path::Path,
    _arch: r9_nixcfg::schema::Arch,
    _previous: Option<u32>,
    _next: u32,
) -> Result<(), String> {
    Ok(())
}

fn units_of(root: &GenerationRoot, gen_num: u32) -> Vec<generation::UnitSpec> {
    root.read_manifest(gen_num).map(|manifest| manifest.units).unwrap_or_default()
}

fn launch_list(root: &GenerationRoot, gen_num: u32) -> Vec<String> {
    std::fs::read_to_string(root.gen_path(gen_num).join("svc/desktop.cfg"))
        .map(|text| {
            text.lines()
                .filter_map(|line| line.strip_prefix("autolaunch="))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Describes how the logged-in desktop session picks up generation `to`; the
/// supervisor never kills or spawns `rio` for these.
fn desktop_notes(
    root: &GenerationRoot,
    from: Option<u32>,
    to: u32,
    pending: &[SessionPending],
) -> Vec<String> {
    let gen_id = format!("gen-{to:04}");
    let reload = format!("desktop: session reload pending ({gen_id})");
    let mut lines = Vec::new();
    for entry in pending {
        match entry.change {
            SessionChange::Added => {
                lines.push(format!("desktop: enable takes effect at next login ({gen_id})"));
            }
            SessionChange::Removed => {
                lines.push(reload.clone());
                lines.push(format!("desktop: disable takes effect at next login ({gen_id})"));
            }
            SessionChange::Changed => {
                lines.push(reload.clone());
                if from.is_some_and(|from| launch_list(root, from) != launch_list(root, to)) {
                    lines.push(format!(
                        "desktop: launch-list change takes effect at next login ({gen_id})"
                    ));
                }
            }
        }
    }
    lines
}

/// Runs one CLI command and returns the lines it would print.
pub fn run_cli(raw: &[String]) -> Result<Vec<String>, String> {
    let command = parse_cli(raw)?;
    match command {
        CliCommand::Help => Ok(USAGE.lines().map(ToOwned::to_owned).collect()),
        CliCommand::Check { config, arch } => {
            let evaluated = evaluate(&config, &arch)?;
            let compiled = compile_units(0, &evaluated).map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            Ok(vec![format!(
                "OK sysname={} domain={} arch={} digest={} units={}",
                evaluated.spec.sysname,
                evaluated.spec.domain,
                evaluated.spec.arch.as_str(),
                evaluated.generation_blake3,
                compiled.units.len()
            )])
        }
        CliCommand::Build { config, root, generations, arch } => {
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root);
            let compiled = root
                .write_generation(&evaluated, true, generations)
                .map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            let mut lines = vec![format!(
                "Staged {} digest={} units={}",
                compiled.gen_id,
                compiled.blake3_digest,
                compiled.units.len()
            )];
            if compiled.initrd_rebuild_required {
                lines.push(format!("initrd-rebuild-required {}", compiled.gen_id));
            }
            Ok(lines)
        }
        CliCommand::Switch { config, root, generations, apply, arch } => {
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root);
            let previous = root.read_current();
            let compiled = root
                .write_generation(&evaluated, true, generations)
                .map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            let active = previous.map(|num| units_of(&root, num)).unwrap_or_default();
            let plan = compute_reconcile_plan(&active, &compiled.units).map_err(|e| e.to_string())?;
            root.write_current(compiled.gen_num).map_err(|e| e.to_string())?;
            activate_bin_generation(root.root(), evaluated.spec.arch, previous, compiled.gen_num)?;
            let mut lines = vec![format!(
                "OK gen={} kept={} stopped={} reloaded={} started={}",
                compiled.gen_id,
                plan.kept.len(),
                plan.stopped.len(),
                plan.reloaded.len(),
                plan.started.len()
            )];
            if compiled.initrd_rebuild_required {
                lines.push(format!("initrd-rebuild-required {}", compiled.gen_id));
            }
            lines.extend(desktop_notes(&root, previous, compiled.gen_num, &plan.session_pending));
            if apply {
                let launcher = HostProcessLauncher::new(root.root().join("sys/log"));
                // Adopt the previous generation as already running so unchanged units stay put.
                let mut supervisor = match previous {
                    Some(num) => {
                        SupervisorState::seeded(launcher, &format!("gen-{num:04}"), &active)
                    }
                    None => SupervisorState::new(launcher),
                };
                let report = supervisor
                    .switch(&compiled.gen_id, &compiled.units)
                    .map_err(|e| e.to_string())?;
                lines.push(format!(
                    "APPLIED kept={} stopped={} reloaded={} started={} session_pending={}",
                    report.kept.len(),
                    report.stopped.len(),
                    report.reloaded.len(),
                    report.started.len(),
                    report.session_pending.len()
                ));
                lines.push(format!("STATUS {}", supervisor.status(0)));
            }
            Ok(lines)
        }
        CliCommand::Install { config, root, generations, yes, arch } => {
            if !yes {
                return Err("install requires --yes (it promotes the generation to current)".to_owned());
            }
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root);
            let previous = root.read_current();
            let compiled = root
                .write_generation(&evaluated, true, generations)
                .map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            root.write_current(compiled.gen_num).map_err(|e| e.to_string())?;
            activate_bin_generation(root.root(), evaluated.spec.arch, previous, compiled.gen_num)?;
            let mut lines = vec![format!(
                "Installed {} sysname={} digest={} units={}",
                compiled.gen_id,
                evaluated.spec.sysname,
                compiled.blake3_digest,
                compiled.units.len()
            )];
            if compiled.initrd_rebuild_required {
                lines.push(format!("initrd-rebuild-required {}", compiled.gen_id));
            }
            Ok(lines)
        }
        CliCommand::Rollback { root, to, apply } => {
            let root = root_for(&root);
            let current = root.read_current();
            let target = root.rollback_target(to.as_deref()).map_err(|e| e.to_string())?;
            let active = current.map(|num| units_of(&root, num)).unwrap_or_default();
            let desired = units_of(&root, target);
            let target_arch = root.read_manifest(target).map_err(|e| e.to_string())?.arch;
            let plan = compute_reconcile_plan(&active, &desired).map_err(|e| e.to_string())?;
            root.write_current(target).map_err(|e| e.to_string())?;
            activate_bin_generation(root.root(), target_arch, current, target)?;
            let mut lines = vec![format!(
                "Rolled back to gen-{target:04} kept={} stopped={} reloaded={} started={}",
                plan.kept.len(),
                plan.stopped.len(),
                plan.reloaded.len(),
                plan.started.len()
            )];
            lines.extend(desktop_notes(&root, current, target, &plan.session_pending));
            if apply {
                let launcher = HostProcessLauncher::new(root.root().join("sys/log"));
                let mut supervisor = match current {
                    Some(num) => {
                        SupervisorState::seeded(launcher, &format!("gen-{num:04}"), &active)
                    }
                    None => SupervisorState::new(launcher),
                };
                let report = supervisor
                    .switch(&format!("gen-{target:04}"), &desired)
                    .map_err(|e| e.to_string())?;
                lines.push(format!(
                    "APPLIED kept={} stopped={} reloaded={} started={} session_pending={}",
                    report.kept.len(),
                    report.stopped.len(),
                    report.reloaded.len(),
                    report.started.len(),
                    report.session_pending.len()
                ));
                lines.push(format!("STATUS {}", supervisor.status(0)));
            }
            Ok(lines)
        }
        CliCommand::Generations { root } => {
            let root = root_for(&root);
            let info = root.info();
            if info.is_empty() {
                return Ok(vec!["no generations".to_owned()]);
            }
            Ok(info
                .into_iter()
                .map(|entry| {
                    format!(
                        "{}{} sysname={} arch={} digest={} packages={} initrd={}",
                        if entry.current { "* " } else { "  " },
                        entry.gen_id,
                        entry.manifest.sysname,
                        entry.manifest.arch.as_str(),
                        entry.manifest.digest,
                        entry.package_count,
                        entry.initrd_digest.as_deref().unwrap_or("none")
                    )
                })
                .collect())
        }
        CliCommand::NvramSeal { device, secret_file, payload, operator, policy } => {
            let secret = std::fs::read(&secret_file)
                .map_err(|e| format!("read {secret_file}: {e}"))?;
            let plaintext =
                std::fs::read(&payload).map_err(|e| format!("read {payload}: {e}"))?;
            let mut store = FileBlockStore::open(&device).map_err(|e| e.to_string())?;
            let mut entropy = DevRandomEntropy;
            let params = KdfParams::production_for(policy);
            let seq = commit_vault_record(
                &mut store,
                vault_kind(operator),
                policy,
                &secret,
                &plaintext,
                &mut entropy,
                &params,
            )
            .map_err(|e| e.to_string())?;
            Ok(vec![format!(
                "Sealed {} tx_seq={seq} bytes={}",
                if operator { "operator sub-vault" } else { "primary vault" },
                plaintext.len()
            )])
        }
        CliCommand::NvramVerify { device, secret_file, operator } => {
            let secret = std::fs::read(&secret_file)
                .map_err(|e| format!("read {secret_file}: {e}"))?;
            let mut store = FileBlockStore::open(&device).map_err(|e| e.to_string())?;
            let (seq, plaintext) =
                read_latest_vault_record(&mut store, vault_kind(operator), &secret)
                    .map_err(|e| e.to_string())?;
            let lines = plaintext.iter().filter(|byte| **byte == b'\n').count();
            Ok(vec![format!("OK tx_seq={seq} bytes={} lines={lines}", plaintext.len())])
        }
    }
}

fn vault_kind(operator: bool) -> VaultKind {
    if operator { VaultKind::OperatorAuthorityKeys } else { VaultKind::PrimaryNodeKeys }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::{MAX_SAFE_ARGV_LEN, UnitKind, UnitSpec};
    use crate::supervisor::{compute_reconcile_plan, validate_argv_bound};

    #[test]
    fn cli_help_and_unknown_command_smoke() {
        let help = parse_cli(&["--help".to_owned()]).expect("--help parses");
        assert!(matches!(help, CliCommand::Help));
        assert!(parse_cli(&["bogus-subcommand".to_owned()]).is_err());
    }

    #[test]
    fn vault_kind_selects_primary_or_operator_region() {
        assert_eq!(vault_kind(false), VaultKind::PrimaryNodeKeys);
        assert_eq!(vault_kind(true), VaultKind::OperatorAuthorityKeys);
        assert_eq!(VaultKind::PrimaryNodeKeys.relative_offset(), 0);
        assert_eq!(VaultKind::OperatorAuthorityKeys.relative_offset(), 0x0010_0000);
    }

    #[test]
    fn reconcile_and_argv_bound_enforce_invariants() {
        let unit = UnitSpec {
            id: "discover".to_owned(),
            kind: UnitKind::Daemon,
            unit_hash: "a".repeat(32),
            bin: "/bin/discover".to_owned(),
            args: vec!["-c".to_owned(), "/cfg/discover.cfg".to_owned()],
        };
        validate_argv_bound(&unit).expect("within bound");
        let plan = compute_reconcile_plan(&[], &[unit]).expect("plan");
        assert_eq!(plan.started.len(), 1);
        assert!(plan.stopped.is_empty());

        let oversized = UnitSpec {
            id: "bad".to_owned(),
            kind: UnitKind::Daemon,
            unit_hash: "b".repeat(32),
            bin: "/bin/bad".to_owned(),
            args: vec!["z".repeat(MAX_SAFE_ARGV_LEN + 1)],
        };
        assert!(validate_argv_bound(&oversized).is_err());
    }

    fn desktop_config(desktop: Option<(u32, &str)>) -> String {
        // Keep the pure desktop session-toggle test focused on session-owned rio:
        // the companion desktop daemons are disabled so --apply spawns nothing.
        let block = desktop
            .map(|(workspaces, launch)| {
                format!(
                    "services.desktop = {{ enable = true; vdbar.localWorkspaces = {workspaces}; \
                     autoLaunch = [ {launch} ]; }};\n\
                     services.desktop.plumber.enable = false; \
                     services.webfs.enable = false; \
                     services.audio.mux.enable = false;"
                )
            })
            .unwrap_or_default();
        format!(
            r#"{{ ... }}:
            {{
              networking = {{ sysname = "desk01"; domain = "acme.r9"; }};
              mesh.join = {{
                enable = true;
                authorityEndpoints = [ "10.20.0.2:564" ];
                rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a4b6c8d0e1f2a3b4c5d6e7f8091";
                enrollmentMethod = "interactive-sas";
              }};
              services.venti = {{
                enable = true;
                arenas = [ "/dev/sd0/arenas" ];
                index = [ "/dev/sd0/isect" ];
              }};
              services.cpu.enable = true;
              {block}
              system.stateVersion = "2026.12";
            }}"#
        )
    }

    struct Tree {
        dir: std::path::PathBuf,
    }

    impl Tree {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("r9-rebuild-lib-{label}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(dir.join("root")).unwrap();
            Self { dir }
        }

        fn root(&self) -> String {
            self.dir.join("root").to_str().unwrap().to_owned()
        }

        fn run(&self, command: &str, desktop: Option<(u32, &str)>, apply: bool) -> Vec<String> {
            let config = self.dir.join("configuration.nix");
            std::fs::write(&config, desktop_config(desktop)).unwrap();
            let mut argv: Vec<String> = [command, "--config", config.to_str().unwrap()]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            argv.extend(["--root".to_owned(), self.root()]);
            if apply {
                argv.push("--apply".to_owned());
            }
            run_cli(&argv).unwrap()
        }

        fn current(&self) -> Option<u32> {
            GenerationRoot::new(self.root()).read_current()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn has(lines: &[String], needle: &str) -> bool {
        lines.iter().any(|line| line.contains(needle))
    }

    #[test]
    fn apply_desktop_only_change_is_session_pending_and_spawns_nothing() {
        let tree = Tree::new("payload");
        tree.run("switch", Some((4, "\"acme\"")), false);
        let out = tree.run("switch", Some((6, "\"acme\"")), true);
        assert!(has(&out, "desktop: session reload pending (gen-0002)"), "{out:?}");
        assert!(has(&out, "stopped=0 reloaded=0 started=0 session_pending=1"), "{out:?}");
        assert!(has(&out, "desired=gen-0002"), "{out:?}");
        assert!(!has(&out, "next login"), "{out:?}");
    }

    #[test]
    fn apply_desktop_toggle_defers_to_next_login_without_spawning_rio() {
        let tree = Tree::new("toggle");
        tree.run("switch", None, false);
        let enabled = tree.run("switch", Some((4, "\"acme\"")), true);
        assert!(has(&enabled, "desktop: enable takes effect at next login (gen-0002)"));
        let disabled = tree.run("switch", None, true);
        assert!(has(&disabled, "desktop: session reload pending (gen-0003)"), "{disabled:?}");
        assert!(has(&disabled, "desktop: disable takes effect at next login (gen-0003)"));
    }

    #[test]
    fn rollback_reports_pending_reload_and_build_never_activates() {
        let tree = Tree::new("rollback");
        tree.run("switch", Some((4, "\"acme\"")), false);
        let built = tree.run("build", Some((6, "\"acme\" \"stats\"")), false);
        assert!(built[0].starts_with("Staged gen-0002"));
        assert_eq!(tree.current(), Some(1));
        let switched = tree.run("switch", Some((6, "\"acme\" \"stats\"")), false);
        assert!(has(&switched, "launch-list change takes effect at next login (gen-0003)"));
        assert_eq!(tree.current(), Some(3));
        let rolled = run_cli(&[
            "rollback".to_owned(),
            "--root".to_owned(),
            tree.root(),
            "--to".to_owned(),
            "gen-0001".to_owned(),
        ])
        .unwrap();
        assert!(has(&rolled, "desktop: session reload pending (gen-0001)"), "{rolled:?}");
        assert_eq!(tree.current(), Some(1));
    }
}
