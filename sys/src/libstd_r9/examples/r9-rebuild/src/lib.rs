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
use supervisor::{HostProcessLauncher, SupervisorState, compute_reconcile_plan};

pub const USAGE: &str = "\
usage: r9-rebuild <command> [options]

  check       --config <path> [--arch <x86_64|aarch64>]
  build       --config <path> [--root <dir>] [--generations <n>] [--arch <arch>]
  switch      --config <path> [--root <dir>] [--generations <n>] [--apply] [--arch <arch>]
  install     --config <path> [--root <dir>] [--generations <n>] [--yes] [--arch <arch>]
  rollback    [--root <dir>] [--to gen-NNNN]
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
    Rollback { root: String, to: Option<String> },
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
        "rollback" => Ok(CliCommand::Rollback { root, to }),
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

fn units_of(root: &GenerationRoot, gen_num: u32) -> Vec<generation::UnitSpec> {
    root.read_manifest(gen_num).map(|manifest| manifest.units).unwrap_or_default()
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
            Ok(vec![format!(
                "Staged {} digest={} units={}",
                compiled.gen_id,
                compiled.blake3_digest,
                compiled.units.len()
            )])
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
            let mut lines = vec![format!(
                "OK gen={} kept={} stopped={} reloaded={} started={}",
                compiled.gen_id,
                plan.kept.len(),
                plan.stopped.len(),
                plan.reloaded.len(),
                plan.started.len()
            )];
            if apply {
                let launcher = HostProcessLauncher::new(root.root().join("sys/log"));
                let mut supervisor = SupervisorState::new(launcher);
                let report = supervisor
                    .switch(&compiled.gen_id, &compiled.units)
                    .map_err(|e| e.to_string())?;
                lines.push(format!(
                    "APPLIED kept={} stopped={} reloaded={} started={}",
                    report.kept.len(),
                    report.stopped.len(),
                    report.reloaded.len(),
                    report.started.len()
                ));
            }
            Ok(lines)
        }
        CliCommand::Install { config, root, generations, yes, arch } => {
            if !yes {
                return Err("install requires --yes (it promotes the generation to current)".to_owned());
            }
            let evaluated = evaluate(&config, &arch)?;
            let root = root_for(&root);
            let compiled = root
                .write_generation(&evaluated, true, generations)
                .map_err(|e| e.to_string())?;
            bound_check(&compiled)?;
            root.write_current(compiled.gen_num).map_err(|e| e.to_string())?;
            Ok(vec![format!(
                "Installed {} sysname={} digest={} units={}",
                compiled.gen_id,
                evaluated.spec.sysname,
                compiled.blake3_digest,
                compiled.units.len()
            )])
        }
        CliCommand::Rollback { root, to } => {
            let root = root_for(&root);
            let current = root.read_current();
            let target = root.rollback_target(to.as_deref()).map_err(|e| e.to_string())?;
            let active = current.map(|num| units_of(&root, num)).unwrap_or_default();
            let desired = units_of(&root, target);
            let plan = compute_reconcile_plan(&active, &desired).map_err(|e| e.to_string())?;
            root.write_current(target).map_err(|e| e.to_string())?;
            Ok(vec![format!(
                "Rolled back to gen-{target:04} kept={} stopped={} reloaded={} started={}",
                plan.kept.len(),
                plan.stopped.len(),
                plan.reloaded.len(),
                plan.started.len()
            )])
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
                        "{}{} sysname={} arch={} digest={}",
                        if entry.current { "* " } else { "  " },
                        entry.gen_id,
                        entry.manifest.sysname,
                        entry.manifest.arch.as_str(),
                        entry.manifest.digest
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
}
