// `deny`, not `forbid`: the activation's hook runner makes the two forks
// that keep a child in this process's name space group, each under an
// `allow` with its argument (`activation.rs`); nothing else is `unsafe`.
#![deny(unsafe_code)]
// `target_os = "r9"` is the std's own target name (as `init` allows it).
#![allow(unexpected_cfgs)]

//! Plan r9's declarative state realizer: the `r9nvram` A/B vault, the atomic
//! `gen-NNNN` generation compiler, the unit-diff supervisor and the
//! activation.
//!
//! The crate is standalone: the pure modules are exercised on any host, and
//! `cargo xtask std` builds the same binary as a native r9 ELF64.  Live
//! activation is delegated to the resident supervisor (`/srv/r9-sup.ctl`);
//! this binary never mutates system files behind the caller's back.

pub mod activation;
pub mod agent;
pub mod bootstrap;
pub mod extents;
pub mod factory;
pub mod generation;
pub mod gpt;
pub mod nvram;
pub mod partition;
pub mod storage;
pub mod supervisor;

use r9_nixcfg::schema::UnlockPolicy;
use r9_nixcfg::{EvaluatedGeneration, StdFsLoader, evaluate_node_config};

use generation::{CompiledGeneration, GenerationRoot, compile_units};
use nvram::{
    DevRandomEntropy, FileBlockStore, KdfParams, VaultKind, commit_vault_record,
    read_latest_vault_record,
};
use supervisor::{
    DEFAULT_WATCHDOG_SECS, HostProcessLauncher, Posted, SessionChange, SessionPending,
    SupervisorError, SupervisorLink, SupervisorState, clamp_watchdog_secs, compute_reconcile_plan,
    reply_field,
};

pub const USAGE: &str = "\
usage: r9-rebuild <command> [options]

  check         [--config <path>] [--arch <x86_64|aarch64|riscv64>]
  build         [--config <path>] [--root <dir>] [--generations <n>] [--arch <arch>]
  switch        [--config <path>] [--root <dir>] [--generations <n>] [--apply] [--arch <arch>]
  install       [--config <path>] [--root <dir>] [--generations <n>] [--yes] [--arch <arch>]
  factory-reset --stage-dir <dir> [--config <path>] [--root <dir>|--target-root <dir>]
                [--disk <device>] [--nvram <device>] [--pkg-pubkey <64hex>]
                [--arch <arch>] --yes [--no-reboot]
  rollback      [--root <dir>] [--to gen-NNNN] [--apply]
  generations   [--root <dir>]
  test          [--config <path>] [--root <dir>] [--generations <n>] [--revert-after <secs>] [--arch <arch>]
  confirm
  status
  boot-activate [--gen gen-NNNN] [--root <dir>] [--nvram <partition>]
  unlock-ca     [--nvram <partition>]
  agent         --watch <path> [--arch <arch>]
  nvram-seal    --device <path> --secret-file <path> --payload <file>
                [--operator] [--policy passphrase|platform-seed|ephemeral|dual-operator]
  nvram-verify  --device <path> --secret-file <path> [--operator]

  factory-reset is the explicit destructive reinstall path, separate from
  the additive install, switch and rollback commands.  It verifies the
  complete stage (configuration.nix, hardware.nix, signed pkgs.idx,
  pkgs.verified, pkgs-store blobs) before any destructive write, erases the
  entire 4 MiB r9nvram, wipes/formats the target disk (preserving 9fat and
  the gen-0000 recovery environment), and seeds an uninstalled root with
  the new configuration but no current generation.  It requires --yes and
  reboots by default; --no-reboot leaves the reboot to the caller.

  --config defaults to /cfg/r9/configuration.nix on check, build, switch,
  install and test; on factory-reset it defaults to
  <stage-dir>/configuration.nix.  build, switch, install and test take
  --allow-stub-blobs: a host test's allowance to stage a text placeholder
  for a package blob the store does not hold.  Never on a system.
";

/// What `test` reads when `--config` is not given.
pub const DEFAULT_CONFIG: &str = "/cfg/r9/configuration.nix";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Check {
        config: String,
        arch: String,
    },
    Build {
        config: String,
        root: String,
        generations: usize,
        arch: String,
        stub_blobs: bool,
    },
    Switch {
        config: String,
        root: String,
        generations: usize,
        apply: bool,
        arch: String,
        stub_blobs: bool,
    },
    Install {
        config: String,
        root: String,
        generations: usize,
        yes: bool,
        arch: String,
        stub_blobs: bool,
    },
    FactoryReset {
        stage_dir: String,
        config: String,
        root: String,
        disk: Option<String>,
        nvram: Option<String>,
        pkg_pubkey: Option<String>,
        yes: bool,
        arch: String,
        reboot: bool,
    },
    Rollback {
        root: String,
        to: Option<String>,
        apply: bool,
    },
    Generations {
        root: String,
    },
    Test {
        config: String,
        root: String,
        generations: usize,
        revert_after: Option<u64>,
        arch: String,
        stub_blobs: bool,
    },
    Confirm,
    Status,
    BootActivate {
        generation: Option<String>,
        root: String,
        nvram: Option<String>,
    },
    UnlockCa {
        nvram: Option<String>,
    },
    Agent {
        watch: String,
        arch: String,
    },
    NvramSeal {
        device: String,
        secret_file: String,
        payload: String,
        operator: bool,
        policy: UnlockPolicy,
    },
    NvramVerify {
        device: String,
        secret_file: String,
        operator: bool,
    },
}

/// The host architecture used when `--arch` is omitted.
pub fn default_arch() -> &'static str {
    if cfg!(target_arch = "riscv64") {
        "riscv64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    }
}

/// Canonical r9 objtype directory for `arch` (`arm64`, `amd64`, `riscv64`).
pub const fn objtype_for(arch: r9_nixcfg::schema::Arch) -> &'static str {
    match arch {
        r9_nixcfg::schema::Arch::Aarch64 => "arm64",
        r9_nixcfg::schema::Arch::X86_64 => "amd64",
        r9_nixcfg::schema::Arch::Riscv64 => "riscv64",
    }
}

/// Maps a `#e/cputype` value to the schema's architecture name.
pub fn arch_from_cputype(cputype: &str) -> Option<&'static str> {
    let value = cputype.trim().to_ascii_lowercase();
    if value.contains("riscv64") || value.contains("riscv") {
        Some("riscv64")
    } else if value.contains("arm64") || value.contains("aarch64") {
        Some("aarch64")
    } else if value.contains("amd64") || value.contains("x86_64") || value.contains("x86-64") {
        Some("x86_64")
    } else {
        None
    }
}

/// Probes the local architecture from `#e/cputype` (the kernel's seed
/// environment; `/dev/cputype` does not exist), falling back to the build
/// target's architecture.
pub fn probe_local_arch() -> String {
    for path in ["#e/cputype", "/env/cputype"] {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(arch) = arch_from_cputype(&text)
        {
            return arch.to_owned();
        }
    }
    default_arch().to_owned()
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
    let mut arch = probe_local_arch();
    let mut generations = 10usize;
    let mut apply = false;
    let mut yes = false;
    let mut to = None;
    let mut revert_after = None;
    let mut generation = None;
    let mut device = None;
    let mut secret_file = None;
    let mut payload = None;
    let mut operator = false;
    let mut policy = UnlockPolicy::PlatformSeed;
    let mut stub_blobs = false;
    let mut watch = None;
    let mut nvram = None;
    let mut stage_dir = None;
    let mut disk = None;
    let mut pkg_pubkey = None;
    let mut reboot = true;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--config" => config = Some(args.value("--config")?),
            "--root" => root = args.value("--root")?,
            "--target-root" => root = args.value("--target-root")?,
            "--stage-dir" | "--stage" => stage_dir = Some(args.value("--stage-dir")?),
            "--disk" => disk = Some(args.value("--disk")?),
            "--pkg-pubkey" => pkg_pubkey = Some(args.value("--pkg-pubkey")?),
            "--no-reboot" => reboot = false,
            "--reboot" => reboot = true,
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
            "--gen" => generation = Some(args.value("--gen")?),
            "--revert-after" => {
                let value = args.value("--revert-after")?;
                revert_after = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --revert-after '{value}'"))?,
                );
            }
            "--watch" => watch = Some(args.value("--watch")?),
            "--nvram" => nvram = Some(args.value("--nvram")?),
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
            "--yes" | "--confirm-reset" => yes = true,
            "--operator" => operator = true,
            "--allow-stub-blobs" => stub_blobs = true,
            other => return Err(format!("unrecognized argument '{other}'\n{USAGE}")),
        }
    }

    if stub_blobs && !matches!(command, "build" | "switch" | "install" | "test") {
        return Err(format!("'{command}' takes no --allow-stub-blobs"));
    }
    let (boot_config, boot_generation, boot_nvram) =
        boot_string_defaults(config.clone(), generation.clone(), nvram.clone(), boot_string_value);
    let config_or_default = || boot_config.clone().unwrap_or_else(|| DEFAULT_CONFIG.to_owned());
    let explicit_config = config.clone();
    let need = |name: &str, value: &Option<String>| {
        value.clone().ok_or_else(|| format!("{name} is required"))
    };

    match command {
        "check" => Ok(CliCommand::Check { config: config_or_default(), arch }),
        "build" => Ok(CliCommand::Build {
            config: config_or_default(),
            root,
            generations,
            arch,
            stub_blobs,
        }),
        "switch" => Ok(CliCommand::Switch {
            config: config_or_default(),
            root,
            generations,
            apply,
            arch,
            stub_blobs,
        }),
        "install" => Ok(CliCommand::Install {
            config: config_or_default(),
            root,
            generations,
            yes,
            arch,
            stub_blobs,
        }),
        "factory-reset" => {
            let stage = stage_dir.or_else(|| {
                explicit_config
                    .as_deref()
                    .and_then(|path| std::path::Path::new(path).parent())
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .map(|parent| parent.to_string_lossy().into_owned())
            }).unwrap_or_else(|| "/tmp/inst-stage".to_owned());
            let config = explicit_config
                .unwrap_or_else(|| format!("{}/configuration.nix", stage.trim_end_matches('/')));
            Ok(CliCommand::FactoryReset {
                stage_dir: stage,
                config,
                root,
                disk,
                nvram: nvram.clone(),
                pkg_pubkey,
                yes,
                arch,
                reboot,
            })
        }
        "rollback" => Ok(CliCommand::Rollback { root, to, apply }),
        "generations" => Ok(CliCommand::Generations { root }),
        "test" => Ok(CliCommand::Test {
            config: config_or_default(),
            root,
            generations,
            revert_after,
            arch,
            stub_blobs,
        }),
        "confirm" => Ok(CliCommand::Confirm),
        "status" => Ok(CliCommand::Status),
        "boot-activate" => Ok(CliCommand::BootActivate {
            generation: boot_generation,
            root,
            nvram: boot_nvram,
        }),
        "unlock-ca" => Ok(CliCommand::UnlockCa { nvram: boot_nvram }),
        "agent" => Ok(CliCommand::Agent {
            watch: watch.ok_or_else(|| {
                "r9-rebuild agent requires --watch /n/dom/<dom>/nodes/<sys>.nix".to_owned()
            })?,
            arch,
        }),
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

fn root_for(root: &str, stub_blobs: bool) -> GenerationRoot {
    let root = GenerationRoot::new(root);
    if stub_blobs { root.with_stub_blobs() } else { root }
}

#[cfg(target_os = "r9")]
fn activate_bin_generation(
    root: &std::path::Path,
    arch: r9_nixcfg::schema::Arch,
    previous: Option<u32>,
    next: u32,
) -> Result<(), String> {
    use std::os::r9::{MountFlags, bind, unmount};

    let objtype = objtype_for(arch);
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
                .filter_map(|line| {
                    if let Some(app) = line.strip_prefix("autolaunch=") {
                        Some(app.to_owned())
                    } else if line.starts_with("startupWindow=") {
                        Some(line.to_owned())
                    } else {
                        None
                    }
                })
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

/// What `test`, `confirm` and `status` say when no resident is posted.
pub const NEEDS_SUPERVISOR: &str =
    "the resident supervisor is not posted: r9-rebuild boot-activate posts /srv/r9-sup.ctl";

/// Runs one CLI command against the resident at `/srv/r9-sup.ctl`, when one
/// is posted, and returns the lines it would print.
pub fn run_cli(raw: &[String]) -> Result<Vec<String>, String> {
    if let Ok(CliCommand::Agent { watch, arch }) = parse_cli(raw) {
        agent::run_fleet_pull_agent(&watch, &arch);
    }
    run_cli_with(raw, &Posted)
}

/// A boot-string pair (`r9_config=`, `r9_nvram=`, `r9_generation=`) as the
/// launcher wrote it: merged into the root environment group's seed.
pub fn boot_string_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Applies boot-string defaults under `--config`/`--nvram`/`--gen` flags:
/// explicit flags win, then the boot string's pairs, then the defaults.
pub fn boot_string_defaults(
    config: Option<String>,
    generation: Option<String>,
    nvram: Option<String>,
    env: impl Fn(&str) -> Option<String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let get = |name: &str| env(name).filter(|value| !value.is_empty());
    (config.or_else(|| get("r9_config")), generation.or_else(|| get("r9_generation")), nvram.or_else(|| get("r9_nvram")))
}


/// Keeps the validated install-complete marker and rollback-menu default in
/// step with `/cfg/r9/current` on installer-image roots.  Factory-reset
/// promotion is owned by boot-activate's activation health check, so a
/// pending reset never writes the marker here.
fn refresh_boot_routing_after_pointer(
    root: &GenerationRoot,
    generations: usize,
) -> Result<(), String> {
    if !root.installer_present()
        || factory::factory_reset_pending(root)
        || !root.root().join("n/9fat").is_dir()
    {
        return Ok(());
    }
    root.refresh_boot_menu_for_current(generations).map_err(|e| e.to_string())
}

/// The counts a resident's answer to `SWITCH` carries.
struct Switched {
    kept: String,
    stopped: String,
    reloaded: String,
    started: String,
    pending: String,
}

impl Switched {
    fn applied(&self) -> String {
        format!(
            "APPLIED kept={} stopped={} reloaded={} started={} session_pending={}",
            self.kept, self.stopped, self.reloaded, self.started, self.pending
        )
    }
}

/// `SWITCH <gen>` to the resident: its counts.  The resident has bound the
/// generation, reconciled its units and moved `/cfg/r9/current`; a refusal
/// leaves the running system as it was.
fn switch_via(link: &dyn SupervisorLink, gen_id: &str) -> Result<Switched, String> {
    let answer = link.rpc(&format!("SWITCH {gen_id}"))?;
    let field = |name: &str| {
        reply_field(&answer, name).map(str::to_owned).ok_or_else(|| {
            format!("the supervisor's answer to SWITCH {gen_id} has no '{name}': '{answer}'")
        })
    };
    Ok(Switched {
        kept: field("kept")?,
        stopped: field("stopped")?,
        reloaded: field("reloaded")?,
        started: field("started")?,
        pending: field("session_pending")?,
    })
}

/// Runs one CLI command, reaching the resident supervisor through `link`,
/// and returns the lines it would print.
pub fn run_cli_with(raw: &[String], link: &dyn SupervisorLink) -> Result<Vec<String>, String> {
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
        CliCommand::Build { config, root, generations, arch, stub_blobs } => {
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root, stub_blobs);
            let compiled =
                root.write_generation(&evaluated, true, generations).map_err(|e| e.to_string())?;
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
        CliCommand::Switch { config, root, generations, apply, arch, stub_blobs } => {
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root, stub_blobs);
            let previous = root.read_current();
            let compiled =
                root.write_generation(&evaluated, true, generations).map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            if link.posted() {
                // The resident does the switch: without `--apply` as with it,
                // since a generation bound here and units left there would
                // be two systems in one name space.
                let mut lines = Vec::new();
                apply_sysname(&evaluated.spec.sysname, &mut lines);
                let switched = switch_via(link, &compiled.gen_id)?;
                lines.push(format!(
                    "OK gen={} kept={} stopped={} reloaded={} started={}",
                    compiled.gen_id,
                    switched.kept,
                    switched.stopped,
                    switched.reloaded,
                    switched.started
                ));
                if compiled.initrd_rebuild_required {
                    lines.push(format!("initrd-rebuild-required {}", compiled.gen_id));
                }
                if switched.pending != "0" {
                    lines.push(format!("desktop: session reload pending ({})", compiled.gen_id));
                }
                lines.push(switched.applied());
                lines.push(format!("STATUS {}", link.rpc("STATUS")?));
                return Ok(lines);
            }
            let active = previous.map(|num| units_of(&root, num)).unwrap_or_default();
            let plan =
                compute_reconcile_plan(&active, &compiled.units).map_err(|e| e.to_string())?;
            root.write_current(compiled.gen_num).map_err(|e| e.to_string())?;
            refresh_boot_routing_after_pointer(&root, generations)?;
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
        CliCommand::Install { config, root, generations, yes, arch, stub_blobs } => {
            if !yes {
                return Err(
                    "install requires --yes (it promotes the generation to current)".to_owned()
                );
            }
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root, stub_blobs);
            let previous = root.read_current();
            let compiled =
                root.write_generation(&evaluated, true, generations).map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            if bootstrap::install_genesis_requested(
                &evaluated.spec,
                root.root(),
                std::env::var("R9_JOIN_SAS").ok().as_deref(),
            ) {
                let mut entropy = DevRandomEntropy;
                if let Err(error) = bootstrap::genesis_on_install(
                    &evaluated.spec,
                    &config,
                    root.root(),
                    &mut entropy,
                ) {
                    let _ = std::fs::remove_dir_all(root.gen_path(compiled.gen_num));
                    return Err(format!("genesis failed: {error}"));
                }
            }
            root.write_current(compiled.gen_num).map_err(|e| e.to_string())?;
            refresh_boot_routing_after_pointer(&root, generations)?;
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
        CliCommand::FactoryReset {
            stage_dir,
            config,
            root,
            disk,
            nvram,
            pkg_pubkey,
            yes,
            arch,
            reboot,
        } => {
            let request = factory::FactoryResetRequest {
                stage_dir: std::path::PathBuf::from(stage_dir),
                config: Some(std::path::PathBuf::from(config)),
                root: std::path::PathBuf::from(root),
                disk,
                nvram,
                pkg_pubkey,
                arch,
                yes,
                reboot,
            };
            let report = factory::run_factory_reset(&request)?;
            Ok(factory::report_lines(&report))
        }
        CliCommand::Rollback { root, to, apply } => {
            let root = root_for(&root, false);
            let current = root.read_current();
            let target = root.rollback_target(to.as_deref()).map_err(|e| e.to_string())?;
            let gen_id = format!("gen-{target:04}");
            if link.posted() {
                // The resident does the rollback, as it does a switch.
                let mut lines = Vec::new();
                let switched = switch_via(link, &gen_id)?;
                lines.push(format!(
                    "Rolled back to {gen_id} kept={} stopped={} reloaded={} started={}",
                    switched.kept, switched.stopped, switched.reloaded, switched.started
                ));
                if switched.pending != "0" {
                    lines.push(format!("desktop: session reload pending ({gen_id})"));
                }
                lines.push(switched.applied());
                lines.push(format!("STATUS {}", link.rpc("STATUS")?));
                return Ok(lines);
            }
            let active = current.map(|num| units_of(&root, num)).unwrap_or_default();
            let desired = units_of(&root, target);
            let target_arch = root.read_manifest(target).map_err(|e| e.to_string())?.arch;
            let plan = compute_reconcile_plan(&active, &desired).map_err(|e| e.to_string())?;
            root.write_current(target).map_err(|e| e.to_string())?;
            refresh_boot_routing_after_pointer(&root, 10)?;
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
        CliCommand::Test { config, root, generations, revert_after, arch, stub_blobs } => {
            if !link.posted() {
                return Err(NEEDS_SUPERVISOR.to_owned());
            }
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root, stub_blobs);
            // Staged and not promoted: neither the pointer nor the boot menu
            // moves for a test; the resident's watchdog is what reverts it.
            let compiled =
                root.write_generation(&evaluated, false, generations).map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            let secs = clamp_watchdog_secs(revert_after.unwrap_or(DEFAULT_WATCHDOG_SECS));
            let answer = link.rpc(&format!("TEST {} {}", compiled.gen_id, secs))?;
            Ok(vec![answer])
        }
        CliCommand::Confirm if link.posted() => link.rpc("CONFIRM").map(|answer| vec![answer]),
        CliCommand::Status if link.posted() => {
            link.rpc("STATUS").map(|status| vec![format!("STATUS {status}")])
        }
        CliCommand::Confirm | CliCommand::Status => Err(NEEDS_SUPERVISOR.to_owned()),
        CliCommand::BootActivate { .. } => {
            Err("boot-activate is the resident supervisor itself: it activates a generation, \
             posts /srv/r9-sup.ctl and does not return"
                .to_owned())
        }
        CliCommand::UnlockCa { nvram } => {
            let part = nvram.unwrap_or_else(|| "/dev/sdC0/r9nvram".to_owned());
            let _ = nvram::harden_process_memory();
            let pass = nvram::prompt_console_passphrase("Operator CA Passphrase: ")?;
            let seq = nvram::unlock_nvram_into_factotum(
                &part,
                VaultKind::OperatorAuthorityKeys,
                &pass,
            )
            .map_err(|e| e.to_string())?;
            Ok(vec![format!(
                "Unlocked Operator Authority Sub-Vault (tx_seq={seq}) into /mnt/factotum/ctl"
            )])
        }
        CliCommand::Agent { .. } => Err(
            "agent is the resident fleet pull daemon: use agent::run_fleet_pull_agent".to_owned(),
        ),
        CliCommand::Generations { root } => {
            let root = root_for(&root, false);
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

/// Names the node in the kernel on a switch (`#c/sysname`, which only the
/// hostowner may write): a refused write is a line of its own, not a failure.
#[cfg(target_os = "r9")]
fn apply_sysname(sysname: &str, lines: &mut Vec<String>) {
    if let Err(error) = std::fs::write("/dev/sysname", sysname.as_bytes()) {
        lines.push(format!("sysname not set: {error}"));
    }
}

#[cfg(not(target_os = "r9"))]
fn apply_sysname(_sysname: &str, _lines: &mut Vec<String>) {}

/// The live system of a resident: the generations under a root,
/// `/cfg/r9/current`, and the `/bin` binding of the name space group this
/// process is in — every shell's, when `termrc`/`cpurc` started it.
#[derive(Clone, Debug)]
pub struct RootedSystem {
    root: GenerationRoot,
}

impl RootedSystem {
    pub fn new(root: GenerationRoot) -> Self {
        Self { root }
    }

    fn number(gen_id: &str) -> Result<u32, SupervisorError> {
        generation::generation_number(gen_id).ok_or_else(|| {
            SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: "not a generation (gen-NNNN)".to_owned(),
            }
        })
    }

    fn arch_of(&self, gen_id: &str) -> Result<r9_nixcfg::schema::Arch, SupervisorError> {
        self.root.read_manifest(Self::number(gen_id)?).map(|manifest| manifest.arch).map_err(
            |error| SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: error.to_string(),
            },
        )
    }
}

impl supervisor::ResidentSystem for RootedSystem {
    fn units(&self, gen_id: &str) -> Result<Vec<generation::UnitSpec>, SupervisorError> {
        self.root.read_manifest(Self::number(gen_id)?).map(|manifest| manifest.units).map_err(
            |error| SupervisorError::GenerationUnavailable {
                gen_id: gen_id.to_owned(),
                message: error.to_string(),
            },
        )
    }

    fn set_current(&mut self, gen_id: &str) -> Result<(), SupervisorError> {
        self.root.write_current(Self::number(gen_id)?).map_err(|error| {
            SupervisorError::PointerFailed { gen_id: gen_id.to_owned(), message: error.to_string() }
        })?;
        refresh_boot_routing_after_pointer(&self.root, 10).map_err(|message| {
            SupervisorError::PointerFailed { gen_id: gen_id.to_owned(), message }
        })
    }

    fn bind_generation(&mut self, from: Option<&str>, to: &str) -> Result<(), SupervisorError> {
        let arch = self.arch_of(to).map_err(|_| SupervisorError::BindFailed {
            gen_id: to.to_owned(),
            message: "no service.manifest".to_owned(),
        })?;
        // The generation that was bound goes first, best effort: it may
        // never have been bound here.
        let previous = from.map(Self::number).transpose().ok().flatten();
        activate_bin_generation(self.root.root(), arch, previous, Self::number(to)?)
            .map_err(|error| SupervisorError::BindFailed { gen_id: to.to_owned(), message: error })
    }
}

/// The generation `boot-activate` activates: `--gen`'s, else the one
/// `/cfg/r9/current` names, else the error that says so.
pub fn activation_generation(
    root: &GenerationRoot,
    generation: Option<&str>,
) -> Result<(u32, String), String> {
    let number = match generation {
        Some(id) => generation::generation_number(id)
            .ok_or_else(|| format!("--gen '{id}' is not a generation (gen-NNNN)"))?,
        None => root
            .read_current()
            .ok_or_else(|| "no active generation found in /cfg/r9/current".to_owned())?,
    };
    Ok((number, format!("gen-{number:04}")))
}

/// How [`boot_activate`] ended before the resident served.  `Unsaid` is an
/// error nothing has printed; `Said` is an activation that stopped, at the
/// hook named: its own `r9-system: FAIL <hook>` was its last line, and the
/// program prints nothing after it.
#[derive(Debug)]
#[cfg(target_os = "r9")]
pub enum BootActivateError {
    Unsaid(String),
    Said(String),
}

/// An error nothing has printed, as [`boot_activate`] returns it.
#[cfg(target_os = "r9")]
fn unsaid<T>(result: Result<T, String>) -> Result<T, BootActivateError> {
    result.map_err(BootActivateError::Unsaid)
}

/// `boot-activate [--gen <id>] [--root <dir>]`: the activation of the
/// generation in this process's name space group, printed as it goes, then
/// the resident supervisor at `/srv/r9-sup.ctl`, until `QUIT`.  `raw` is
/// the program's whole argv, as [`run_cli`] takes it.
#[cfg(target_os = "r9")]
pub fn boot_activate(raw: &[String]) -> Result<(), BootActivateError> {
    use std::io::Write;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::{Rfork, rfork_self};
    use supervisor::run_supervisor_event_loop;

    let CliCommand::BootActivate { generation, root, nvram } = unsaid(parse_cli(raw))? else {
        return Err(BootActivateError::Unsaid("not boot-activate".to_owned()));
    };
    // A note group of the resident's own.  DEL posts `interrupt` to the
    // note groups of the console's readers (`port/src/devcons.rs`), and the
    // rc that started this process is one: without this the first DEL typed
    // at a prompt would end the supervisor.  (rc's `&` gives its jobs one
    // too; a launcher that forgets the `&` must not take the system down.)
    unsaid(
        rfork_self(Rfork::RFNOTEG).map_err(|error| format!("a note group of its own: {error}")),
    )?;
    let root = root_for(&root, false);
    // The boot unsealing runs before the supervisor starts (D-20): the
    // primary vault's transport keys go into factotum's ctl.  The selected
    // generation supplies its own NVRAM partition and unlock policy unless
    // the boot string/flag overrode them.
    unsaid(nvram::harden_process_memory().map_err(|e| format!("harden process memory: {e}")))?;
    let unlock_override = boot_string_value("r9_unlock")
        .or_else(|| boot_string_value("r9.unlock"))
        .and_then(|value| factory::parse_unlock_policy_name(&value));
    let plan = unsaid(factory::boot_activation_plan_with(
        &root,
        generation.as_deref(),
        nvram.as_deref(),
        unlock_override,
    ))?;
    if let Some(partition) = plan.nvram.as_deref()
        && partition != "ram-ephemeral"
    {
        let secret = unsaid(nvram::read_boot_unlock_secret(plan.unlock_policy))?;
        let unlocked = nvram::unlock_nvram_into_factotum(
            partition,
            VaultKind::PrimaryNodeKeys,
            &secret,
        )
        .map_err(|e| format!("unlock r9nvram {partition}: {e}"));
        let _seq = unsaid(unlocked)?;
    }
    let number = plan.generation;
    let gen_id = plan.gen_id;
    let hooks = unsaid(root.read_hooks(number).map_err(|error| format!("{gen_id}: {error}")))?;

    let mut say = |line: &str| {
        println!("{line}");
        let _ = std::io::stdout().flush();
    };
    let mut runner = unsaid(activation::HookProcess::start())?;
    let mut files = activation::RootFiles { root: root.root().to_path_buf() };
    let mut system = RootedSystem::new(root.clone());
    let mut state = SupervisorState::new(HostProcessLauncher::new(root.root().join("sys/log")));
    // The activation's units start at the resident's zero.
    state.set_clock(0);
    // A stop has said its own last line: nothing follows it, not the exit
    // line a program otherwise prints for its error.
    let factory_pending = factory::factory_reset_pending(&root);
    if let Err(stopped) = activation::activate(
        &mut state,
        &mut system,
        &mut files,
        &hooks,
        &mut runner,
        &gen_id,
        &mut say,
    ) {
        if factory_pending {
            let _ = factory::record_factory_reset_activation_failure(&root, &gen_id, &stopped);
        }
        return Err(BootActivateError::Said(stopped));
    }
    let mut promoted = false;
    if factory_pending {
        match factory::promote_factory_reset_after_activation(&root, &gen_id, &state.status(0)) {
            Ok(report) => {
                promoted = report.promoted;
                if promoted {
                    say(&format!(
                        "r9-system: factory-reset promoted {} digest={}",
                        report.gen_id, report.digest
                    ));
                }
            }
            Err(error) => {
                let _ = factory::record_factory_reset_activation_failure(&root, &gen_id, &error);
                say(&format!("r9-system: FAIL factory-reset-activation: {error}"));
                return Err(BootActivateError::Said("factory-reset-activation".to_owned()));
            }
        }
    }
    // The helper ends with its pipe.  It is not awaited: a unit's `Command`
    // has a waiter thread reading `await(2)` records and passing over any
    // that is not its child's, and a second awaiter could take a unit's.
    drop(runner);

    // The control pipe is one `pipe(2)`: `#|/data` and `#|/data1` opened by
    // name are two unrelated pipes.
    let (commands, client) = unsaid(std::io::pipe().map_err(|error| format!("pipe: {error}")))?;
    let client = OwnedFd::from(client);
    let posting = unsaid(post_control(client.as_fd()))?;
    let commands = std::fs::File::from(OwnedFd::from(commands));
    let replies =
        unsaid(commands.try_clone().map_err(|error| format!("dup the control pipe: {error}")))?;
    if promoted
        && let Err(error) = factory::request_system_reboot()
    {
        say(&format!("r9-sup: factory-reset reboot request failed: {error}"));
    }
    let served = run_supervisor_event_loop(state, system, commands, replies);
    drop(posting);
    unsaid(served)
}

/// Posts the client end as `/srv/r9-sup.ctl`; an entry a dead resident left
/// is removed and the post made once more.
#[cfg(target_os = "r9")]
fn post_control(client: std::os::fd::BorrowedFd<'_>) -> Result<std::fs::File, String> {
    use std::os::r9::post_service;

    const NAME: &str = "r9-sup.ctl";
    let stale = |error: &std::io::Error| {
        error.kind() == std::io::ErrorKind::AlreadyExists
            || error.to_string().contains("name exists")
    };
    match post_service(NAME, client) {
        Err(error) if stale(&error) => {
            std::fs::remove_file(format!("/srv/{NAME}"))
                .map_err(|error| format!("remove /srv/{NAME}: {error}"))?;
            post_service(NAME, client).map_err(|error| format!("post /srv/{NAME}: {error}"))
        }
        posted => posted.map_err(|error| format!("post /srv/{NAME}: {error}")),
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
              services.cpu.enable = false;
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
    fn launch_list_includes_startup_window_lines() {
        let tree = Tree::new("startup-list");
        let gens = GenerationRoot::new(tree.root());
        let gen_dir = gens.gen_path(1).join("svc");
        std::fs::create_dir_all(&gen_dir).unwrap();
        std::fs::write(
            gen_dir.join("desktop.cfg"),
            "version=1\nvdbar=true\nworkspaces=4\nautolaunch=acme\n\
             startupWindow=command=rc x=left+0 y=top+0 width=50%25 height=full label=term workspace=2\n\
             startupWindow=command=acme x=right+0 y=bottom+0 width=50%25 height=full workspace=0\n\
             background.fit=cover\n",
        )
        .unwrap();
        let list = launch_list(&gens, 1);
        assert_eq!(list.len(), 3, "{list:?}");
        assert_eq!(list[0], "acme");
        assert!(list[1].starts_with("startupWindow=command=rc "), "{list:?}");
        assert!(list[2].starts_with("startupWindow=command=acme "), "{list:?}");
        let _ = std::fs::remove_dir_all(&tree.dir);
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
