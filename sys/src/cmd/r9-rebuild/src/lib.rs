#![forbid(unsafe_code)]

//! Host-only computational core of `r9-rebuild`.
//!
//! The crate implements the pure vault, generation, and supervisor logic that
//! can be exercised deterministically on a build host.  It deliberately has
//! no live entropy, disk, factotum, process, or network backends.

pub mod generation;
pub mod nvram;
pub mod supervisor;

use r9_nixcfg::schema::NodeSpec;
use r9_nixcfg::{EvaluatedGeneration, SourceLoader, evaluate_node_config};

pub const USAGE: &str = "\
usage:
  r9-rebuild check   --config <path> [--arch <x86_64|aarch64>] [--offline]
  r9-rebuild compile --config <path> --generation <N> [--arch <x86_64|aarch64>]
";

/// The host architecture used when `--arch` is omitted.  This is compile-time
/// selection only; it does not inspect `/dev`, `/proc`, or any live system.
pub fn default_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Check { config: String, arch: String, offline: bool },
    Compile { config: String, arch: String, generation: u32 },
}

/// Parses the host-only CLI.  Live activation commands are rejected by name;
/// only `check` and `compile` have side-effect-free implementations.
pub fn parse_cli(args: &[String]) -> Result<CliCommand, String> {
    let mut iter = args.iter();
    let Some(command) = iter.next() else {
        return Err(USAGE.to_owned());
    };

    if command == "--help" || command == "help" {
        return Ok(CliCommand::Help);
    }

    match command.as_str() {
        "check" | "compile" => {}
        "install" | "switch" | "test" | "boot" | "boot-activate" | "agent" | "confirm"
        | "rollback" | "status" => {
            return Err(format!(
                "command '{command}' is not available in the host-only r9-rebuild core"
            ));
        }
        other => {
            return Err(format!("unknown command '{other}'\n{USAGE}"));
        }
    }

    let mut config: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut generation: Option<u32> = None;
    let mut offline = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--config" => {
                let value =
                    iter.next().ok_or_else(|| "--config requires a path argument".to_owned())?;
                if config.replace(value.clone()).is_some() {
                    return Err("--config specified more than once".to_owned());
                }
            }
            "--arch" => {
                let value =
                    iter.next().ok_or_else(|| "--arch requires x86_64 or aarch64".to_owned())?;
                if !matches!(value.as_str(), "x86_64" | "aarch64") {
                    return Err(format!("invalid --arch '{value}'; expected x86_64 or aarch64"));
                }
                if arch.replace(value.clone()).is_some() {
                    return Err("--arch specified more than once".to_owned());
                }
            }
            "--generation" => {
                if command != "compile" {
                    return Err("--generation is only valid for compile".to_owned());
                }
                let value = iter
                    .next()
                    .ok_or_else(|| "--generation requires a non-negative integer".to_owned())?;
                let parsed = value.parse::<u32>().map_err(|_| {
                    format!("invalid --generation '{value}'; expected a u32 generation number")
                })?;
                if generation.replace(parsed).is_some() {
                    return Err("--generation specified more than once".to_owned());
                }
            }
            "--offline" => {
                if command != "check" {
                    return Err("--offline is only valid for check".to_owned());
                }
                offline = true;
            }
            other => {
                return Err(format!("unrecognized argument '{other}' for '{command}'\n{USAGE}"));
            }
        }
    }

    let config = config.ok_or_else(|| format!("'{command}' requires --config <path>"))?;
    let arch = arch.unwrap_or_else(|| default_arch().to_owned());

    match command.as_str() {
        "check" => Ok(CliCommand::Check { config, arch, offline }),
        "compile" => {
            let generation =
                generation.ok_or_else(|| "'compile' requires --generation <N>".to_owned())?;
            Ok(CliCommand::Compile { config, arch, generation })
        }
        _ => unreachable!("command was validated above"),
    }
}

/// Runs the read-only host CLI against a supplied source loader.  The real
/// binary passes [`r9_nixcfg::StdFsLoader`]; tests pass a memory loader.
pub fn run_cli(args: &[String], loader: &dyn SourceLoader) -> Result<String, String> {
    match parse_cli(args)? {
        CliCommand::Help => Ok(format!("{USAGE}\n")),
        CliCommand::Check { config, arch, offline: _ } => {
            let evaluated =
                evaluate_node_config(loader, &config, &arch).map_err(|err| err.to_string())?;
            Ok(format_check_output(&evaluated))
        }
        CliCommand::Compile { config, arch, generation } => {
            let bundle = compile_config(loader, &config, &arch, generation)?;
            Ok(bundle.manifest.clone())
        }
    }
}

/// Evaluates and validates a configuration without writing anything.
pub fn check_config(
    loader: &dyn SourceLoader,
    config: &str,
    arch: &str,
) -> Result<EvaluatedGeneration, String> {
    evaluate_node_config(loader, config, arch).map_err(|err| err.to_string())
}

/// Evaluates a configuration and compiles its deterministic generation
/// manifest entirely in memory.
pub fn compile_config(
    loader: &dyn SourceLoader,
    config: &str,
    arch: &str,
    generation: u32,
) -> Result<generation::GenerationBundle, String> {
    let evaluated = check_config(loader, config, arch)?;
    generation::compile_generation(generation, &evaluated).map_err(|err| err.to_string())
}

pub fn format_check_output(evaluated: &EvaluatedGeneration) -> String {
    format!(
        "sysname={}\ndomain={}\narch={}\ndigest={}\nroles={}\n",
        evaluated.spec.sysname,
        evaluated.spec.domain,
        evaluated.spec.arch.as_str(),
        evaluated.generation_blake3,
        enabled_roles(&evaluated.spec).join(","),
    )
}

/// Deterministic, documented order of the roles a node enables.
pub fn enabled_roles(spec: &NodeSpec) -> Vec<&'static str> {
    let mut roles = vec!["discover"];
    if spec.authority.enable {
        roles.push("authority");
    }
    if spec.join.enable {
        roles.push("join");
    }
    if spec.auto_upgrade {
        roles.push("auto-upgrade");
    }
    if spec.services.venti.enable {
        roles.push("venti");
    }
    if spec.services.fossil.enable {
        roles.push("fossil");
    }
    if spec.services.cpu.enable {
        roles.push("cpu");
    }
    if spec.services.gpu.enable {
        roles.push("gpu");
    }
    if spec.services.desktop.enable {
        roles.push("desktop");
    }
    if spec.services.audio.enable {
        roles.push("audio");
    }
    if spec.services.r9sl.enable {
        roles.push("r9sl");
    }
    if spec.services.dmz.web_enable {
        roles.push("dmz-web");
    }
    if spec.services.dmz.enroll_enable {
        roles.push("dmz-enroll");
    }
    if spec.services.dmz.edge_enable {
        roles.push("dmz-edge");
    }
    roles
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_nixcfg::MemoryLoader;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn valid_config() -> &'static str {
        r#"
        { ... }:
        {
          networking = { sysname = "node"; domain = "acme.r9"; };
          mesh.authority.enable = true;
          system.stateVersion = "2026.12";
        }
        "#
    }

    fn memory_config() -> MemoryLoader {
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/configuration.nix", valid_config());
        loader
    }

    #[test]
    fn parses_check_with_default_arch() {
        let command =
            parse_cli(&args(&["check", "--config", "/cfg/r9/configuration.nix"])).unwrap();
        assert_eq!(
            command,
            CliCommand::Check {
                config: "/cfg/r9/configuration.nix".to_owned(),
                arch: default_arch().to_owned(),
                offline: false,
            }
        );
    }

    #[test]
    fn parses_check_with_explicit_arch_and_offline() {
        let command =
            parse_cli(&args(&["check", "--config", "node.nix", "--arch", "aarch64", "--offline"]))
                .unwrap();
        assert_eq!(
            command,
            CliCommand::Check {
                config: "node.nix".to_owned(),
                arch: "aarch64".to_owned(),
                offline: true,
            }
        );
    }

    #[test]
    fn parses_compile_with_generation() {
        let command = parse_cli(&args(&[
            "compile",
            "--config",
            "node.nix",
            "--generation",
            "42",
            "--arch",
            "x86_64",
        ]))
        .unwrap();
        assert_eq!(
            command,
            CliCommand::Compile {
                config: "node.nix".to_owned(),
                arch: "x86_64".to_owned(),
                generation: 42,
            }
        );
    }

    #[test]
    fn rejects_unknown_commands_and_live_commands() {
        for command in [
            "install",
            "switch",
            "test",
            "boot",
            "boot-activate",
            "agent",
            "confirm",
            "rollback",
            "status",
        ] {
            let err = parse_cli(&args(&[command])).unwrap_err();
            assert!(err.contains("not available"), "{command}: {err}");
        }
        let err = parse_cli(&args(&["frobnicate"])).unwrap_err();
        assert!(err.contains("unknown command"));
    }

    #[test]
    fn rejects_missing_and_duplicate_arguments() {
        assert!(parse_cli(&[]).is_err());
        assert!(parse_cli(&args(&["check"])).is_err());
        assert!(parse_cli(&args(&["check", "--config"])).is_err());
        assert!(parse_cli(&args(&["check", "--config", "a", "--config", "b"])).is_err());
        assert!(parse_cli(&args(&["compile", "--config", "a"])).is_err());
        assert!(parse_cli(&args(&["check", "--generation", "1"])).is_err());
        assert!(parse_cli(&args(&["compile", "--config", "a", "--offline"])).is_err());
        assert!(parse_cli(&args(&["check", "--config", "a", "--write"])).is_err());
    }

    #[test]
    fn rejects_invalid_arch_and_generation() {
        assert!(parse_cli(&args(&["check", "--config", "a", "--arch", "riscv64"])).is_err());
        assert!(
            parse_cli(&args(&["compile", "--config", "a", "--generation", "not-a-number"]))
                .is_err()
        );
    }

    #[test]
    fn help_is_available_but_does_not_touch_a_loader() {
        let command = parse_cli(&args(&["--help"])).unwrap();
        assert_eq!(command, CliCommand::Help);
        let loader = MemoryLoader::new();
        let output = run_cli(&args(&["help"]), &loader).unwrap();
        assert!(output.contains("r9-rebuild check"));
    }

    #[test]
    fn check_evaluates_a_memory_config_and_reports_roles() {
        let loader = memory_config();
        let output =
            run_cli(&args(&["check", "--config", "/cfg/r9/configuration.nix"]), &loader).unwrap();
        assert!(output.contains("sysname=node"));
        assert!(output.contains("domain=acme.r9"));
        assert!(output.contains("arch="));
        assert!(output.contains("digest="));
        assert!(output.contains("roles=discover,authority"));
    }

    #[test]
    fn check_does_not_require_live_system_paths() {
        let loader = memory_config();
        let evaluated = check_config(&loader, "/cfg/r9/configuration.nix", "x86_64").unwrap();
        assert_eq!(evaluated.spec.sysname, "node");
        assert_eq!(evaluated.spec.domain, "acme.r9");
    }
}

#[cfg(test)]
mod cli_compile_tests {
    use super::*;
    use r9_nixcfg::MemoryLoader;

    fn compile_config_source() -> &'static str {
        r#"
        { ... }:
        {
          networking = { sysname = "node"; domain = "acme.r9"; };
          mesh.join.enable = true;
          services.venti = {
            enable = true;
            arenas = [ "/dev/does-not-exist/arenas0" ];
            index = [ "/dev/does-not-exist/isect0" ];
          };
          system.stateVersion = "2026.12";
        }
        "#
    }

    fn loader() -> MemoryLoader {
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/configuration.nix", compile_config_source());
        loader
    }

    #[test]
    fn compile_prints_the_manifest_without_touching_a_disk() {
        let loader = loader();
        let output = run_cli(
            &[
                "compile".to_owned(),
                "--config".to_owned(),
                "/cfg/r9/configuration.nix".to_owned(),
                "--generation".to_owned(),
                "42".to_owned(),
                "--arch".to_owned(),
                "x86_64".to_owned(),
            ],
            &loader,
        )
        .unwrap();
        assert!(output.starts_with("# version=1 gen=42 "));
        assert!(output.contains("UNIT id=discover"));
        assert!(output.contains("UNIT id=venti"));
        assert!(output.contains("UNIT id=beacon.venti"));
        assert!(!output.contains("/dev/does-not-exist/arenas0"));
    }

    #[test]
    fn compile_does_not_require_live_binaries_or_paths() {
        let loader = loader();
        let bundle = compile_config(&loader, "/cfg/r9/configuration.nix", "x86_64", 7).unwrap();
        assert_eq!(bundle.compiled.gen_num, 7);
        assert!(bundle.compiled.units.iter().any(|unit| unit.bin == "/bin/venti/venti"));
        assert!(!bundle.compiled.units.iter().any(|unit| unit.bin.is_empty()));
    }

    #[test]
    fn compile_and_check_fail_on_unknown_configuration_without_mutating() {
        let loader = loader();
        let err = run_cli(
            &[
                "compile".to_owned(),
                "--config".to_owned(),
                "/cfg/r9/missing.nix".to_owned(),
                "--generation".to_owned(),
                "1".to_owned(),
            ],
            &loader,
        )
        .unwrap_err();
        assert!(err.contains("io error") || err.contains("not found"));
        let err = run_cli(
            &["check".to_owned(), "--config".to_owned(), "/cfg/r9/missing.nix".to_owned()],
            &loader,
        )
        .unwrap_err();
        assert!(err.contains("io error") || err.contains("not found"));
    }
}
