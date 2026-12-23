#![forbid(unsafe_code)]

//! Plan r9 installer: one pure `WizardCore`, a `/dev/cons` TUI, and the
//! `r9-gpui` graphical wizard with automatic TUI fallback.  The binary only
//! synthesizes validated `.nix` files and delegates every system mutation to
//! `r9-rebuild`.

pub mod catalog;
pub mod gui;
pub mod installer_route;
pub mod layout_editor;
pub mod model;
pub mod network;
pub mod remote_pkg;
pub mod secret;
pub mod tui;
pub mod widget;
pub mod wizard;

use std::process::Command;

use wizard::{
    DEFAULT_STAGE_DIR, HardwareInventory, TopologyChoice, WizardCore, probe_system_hardware,
};

pub const USAGE: &str = "\
usage: inst [--tui|--gui|--non-interactive] [--dry-run] [--stage-dir <dir>]
            [--root <dir>] [--fossil-root <device>] [--sysname <name>]
            [--domain <domain>] [--topology 1a|1b|2] [--disk <index>|--diskless]
            [--arch <x86_64|aarch64>] [--r9-rebuild <path>] [--yes]
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstOptions {
    pub tui: bool,
    pub gui: bool,
    pub non_interactive: bool,
    pub dry_run: bool,
    pub stage_dir: String,
    pub root: String,
    pub fossil_root: Option<String>,
    pub sysname: Option<String>,
    pub domain: Option<String>,
    pub topology: Option<TopologyChoice>,
    pub disk: Option<usize>,
    pub diskless: bool,
    pub arch: Option<String>,
    pub rebuild_bin: String,
    pub yes: bool,
}

impl Default for InstOptions {
    fn default() -> Self {
        Self {
            tui: false,
            gui: false,
            non_interactive: false,
            dry_run: false,
            stage_dir: DEFAULT_STAGE_DIR.to_owned(),
            root: "/".to_owned(),
            fossil_root: None,
            sysname: None,
            domain: None,
            topology: None,
            disk: None,
            diskless: false,
            arch: None,
            rebuild_bin: "/bin/r9-rebuild".to_owned(),
            yes: false,
        }
    }
}

pub fn parse_args(raw: &[String]) -> Result<InstOptions, String> {
    let mut options = InstOptions::default();
    let mut index = 0;
    while index < raw.len() {
        let flag = raw[index].clone();
        index += 1;
        let mut value = |name: &str| -> Result<String, String> {
            let value =
                raw.get(index).cloned().ok_or_else(|| format!("{name} requires a value"))?;
            index += 1;
            Ok(value)
        };
        match flag.as_str() {
            "--tui" => options.tui = true,
            "--gui" => options.gui = true,
            "--non-interactive" => options.non_interactive = true,
            "--dry-run" => options.dry_run = true,
            "--yes" => options.yes = true,
            "--diskless" => options.diskless = true,
            "--stage-dir" => options.stage_dir = value("--stage-dir")?,
            "--root" => options.root = value("--root")?,
            "--fossil-root" => options.fossil_root = Some(value("--fossil-root")?),
            "--sysname" => options.sysname = Some(value("--sysname")?),
            "--domain" => options.domain = Some(value("--domain")?),
            "--arch" => {
                let arch = value("--arch")?;
                if r9_nixcfg::schema::Arch::parse(&arch).is_none() {
                    return Err(format!("invalid --arch '{arch}'"));
                }
                options.arch = Some(arch);
            }
            "--topology" => {
                let topology = value("--topology")?;
                options.topology = Some(
                    TopologyChoice::parse(&topology)
                        .ok_or_else(|| format!("invalid --topology '{topology}'"))?,
                );
            }
            "--disk" => {
                let disk = value("--disk")?;
                options.disk =
                    Some(disk.parse::<usize>().map_err(|_| format!("invalid --disk '{disk}'"))?);
            }
            "--r9-rebuild" => options.rebuild_bin = value("--r9-rebuild")?,
            "--help" | "-h" => return Err(USAGE.to_owned()),
            other => return Err(format!("unrecognized argument '{other}'\n{USAGE}")),
        }
    }
    Ok(options)
}

/// Applies CLI choices to a fresh core and returns it.
pub fn build_core(
    options: &InstOptions,
    mut inventory: HardwareInventory,
) -> Result<WizardCore, String> {
    if let Some(arch) = &options.arch {
        inventory.arch = arch.clone();
    }
    let mut core = WizardCore::new(inventory, options.stage_dir.clone());
    if let Some(topology) = options.topology {
        core.apply_topology_preset(topology);
    }
    if let Some(sysname) = &options.sysname {
        core.sysname = sysname.clone();
    }
    if let Some(domain) = &options.domain {
        core.domain = domain.clone();
    }
    if let Some(device) = &options.fossil_root {
        core.fossil_root_device = Some(device.clone());
        core.ephemeral_diskless = true;
        core.roles.venti = false;
        core.roles.fossil = false;
        core.roles.cpu = false;
    } else if options.diskless {
        core.ephemeral_diskless = true;
        core.roles.venti = false;
        core.roles.fossil = false;
    } else if let Some(disk) = options.disk {
        if disk >= core.hw.disks.len() {
            return Err(format!(
                "--disk {disk} is out of range; {} disk(s) probed",
                core.hw.disks.len()
            ));
        }
        core.selected_disk_idx = Some(disk);
        core.ephemeral_diskless = false;
    }
    core.user_customized_nix = false;
    core.regenerate_or_patch_nix();
    Ok(core)
}

/// Runs the installer with an explicit inventory (host tests use this).
pub fn run_with(
    options: &InstOptions,
    inventory: HardwareInventory,
) -> Result<Vec<String>, String> {
    let mut core = build_core(options, inventory)?;
    let mut lines = Vec::new();

    if options.tui {
        let _raw = tui::enter_raw_console();
        let mut console = tui::FileConsole::open()?;
        match tui::run_tui(&mut core, &mut console)? {
            tui::TuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
            tui::TuiOutcome::Committed => {}
        }
    } else if options.gui {
        if gui::display_available() {
            match gui::run_gui(&mut core)? {
                gui::GuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
                gui::GuiOutcome::Committed => {}
            }
        } else {
            lines.push(gui::GUI_UNAVAILABLE.to_owned());
            let _raw = tui::enter_raw_console();
            let mut console = tui::FileConsole::open()?;
            match tui::run_tui(&mut core, &mut console)? {
                tui::TuiOutcome::Quit => return Ok(vec!["aborted: installer quit".to_owned()]),
                tui::TuiOutcome::Committed => {}
            }
        }
    }

    let generation = core.write_stage_files()?;
    lines.push(format!(
        "OK sysname={} arch={} digest={} stage={}",
        core.sysname,
        core.hw.arch,
        generation.generation_blake3,
        core.stage_dir.display()
    ));
    for warning in core.role_warnings() {
        lines.push(format!("warning: {warning}"));
    }

    if options.dry_run {
        lines.push(format!(
            "dry-run: staged {} and {}; r9-rebuild not invoked",
            core.stage_dir.join("hardware.nix").display(),
            core.stage_dir.join("configuration.nix").display()
        ));
        return Ok(lines);
    }

    if !options.yes {
        return Err("refusing to install without --yes".to_owned());
    }
    let argv = core.install_argv_for_root(&options.rebuild_bin, &options.root)?;
    lines.push(format!("invoking {} install", options.rebuild_bin));
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|e| format!("spawn {}: {e}", argv[0]))?;
    if !status.success() {
        return Err(format!("{} install exited with {status:?}", options.rebuild_bin));
    }
    lines.push(format!("installed generation {}", generation.generation_blake3));
    Ok(lines)
}

/// The binary's entry point.
pub fn run(raw: &[String]) -> Result<Vec<String>, String> {
    let options = parse_args(raw)?;
    run_with(&options, probe_system_hardware())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_target_the_documented_stage_dir() {
        let options = parse_args(&[]).unwrap();
        assert_eq!(options.stage_dir, "/tmp/inst-stage");
        assert_eq!(options.rebuild_bin, "/bin/r9-rebuild");
        assert!(!options.dry_run);
    }
}
