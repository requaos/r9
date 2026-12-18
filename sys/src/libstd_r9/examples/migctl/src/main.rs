//! `migctl` — migrate one process, drain a node, or read live status.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use migctl::discovery::{
    SelectorPolicy, default_discovery_root, default_revoked_path, default_status_dir,
};
use migctl::{Cli, Command, Options, parse, plan_drain, select_target, usage};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("migctl 0.1.0");
        return ExitCode::SUCCESS;
    }
    if args.is_empty() {
        eprintln!("{}", usage());
        return ExitCode::FAILURE;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let cli = match parse(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("migctl: {e}\n{}", usage());
            return ExitCode::FAILURE;
        }
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("migctl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let Cli { command, options } = cli;
    match command {
        Command::Migrate { pid, target } | Command::Move { pid, target } => {
            let target = resolve_target(&options, &target)?;
            if migctl::control::is_live_endpoint(&target) {
                return live_migrate(pid, &target);
            }
            let out = migctl::request_migrate(&PathBuf::from(&options.mig_root), pid, &target)?;
            print!("{out}");
            Ok(())
        }
        Command::Drain { target, dry_run } => drain(&options, target, dry_run),
        Command::Status { sid } => {
            let status = migctl::control_status(&PathBuf::from(&options.mig_root))?;
            match sid {
                Some(sid) => print!("{}", migctl::control::filter_session(&status, &sid)),
                None => print!("{status}"),
            }
            Ok(())
        }
        Command::LsTargets => {
            let peers = load(&options)?;
            for peer in peers {
                println!(
                    "node={} arch={} ram_free_mb={} groups=0x{:x} health={} latency_ms={} venus={} vm={} revoked={}",
                    peer.node_hex,
                    peer.arch,
                    peer.ram_free_mb,
                    peer.groups_mask,
                    peer.health.as_str(),
                    peer.latency_ms,
                    u8::from(peer.venus),
                    u8::from(peer.vm),
                    u8::from(peer.revoked)
                );
            }
            Ok(())
        }
    }
}

fn live_migrate(pid: u32, target: &str) -> Result<(), String> {
    let bin = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("migd"))
        .filter(|path| path.exists())
        .unwrap_or_else(|| PathBuf::from("migd"));
    let status = std::process::Command::new(&bin)
        .args(migctl::control::live_migrate_args(pid, target))
        .status()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    if status.success() { Ok(()) } else { Err(format!("live migration failed: {status}")) }
}

fn drain(options: &Options, target: Option<String>, dry_run: bool) -> Result<(), String> {
    let peers = load(options)?;
    let processes = migctl::scan_proc(&PathBuf::from(&options.proc_root))?;
    let policy = policy(options)?;
    let explicit = target.as_deref().filter(|t| *t != "auto");
    let plan = plan_drain(&peers, &policy, &processes, explicit)?;
    println!(
        "drain target={} arch={} ram_free_mb={} pids={:?}",
        plan.target.node_hex, plan.target.arch, plan.target.ram_free_mb, plan.pids
    );
    if !dry_run {
        let out = migctl::request_drain(
            &PathBuf::from(&options.mig_root),
            &plan.target.node_hex,
            &plan.pids,
        )?;
        print!("{out}");
    }
    Ok(())
}

fn load(options: &Options) -> Result<Vec<migctl::Peer>, String> {
    let discovery = options
        .discovery
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_discovery_root(&options.dom));
    let status_dir =
        options.status_dir.clone().map(PathBuf::from).unwrap_or_else(default_status_dir);
    let revoked = match &options.revoked {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let def = default_revoked_path(&options.dom);
            def.exists().then_some(def)
        }
    };
    migctl::load_peers(&discovery, &status_dir, revoked.as_deref())
}

fn policy(options: &Options) -> Result<SelectorPolicy, String> {
    let revoked_path = match &options.revoked {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let def = default_revoked_path(&options.dom);
            def.exists().then_some(def)
        }
    };
    let revoked = revoked_path
        .map(|path| migctl::read_revoked_serials(&path))
        .transpose()?
        .unwrap_or_default();
    Ok(SelectorPolicy {
        local_arch: normalize_arch(&options.arch),
        required_groups: options.groups,
        min_ram_free_mb: options.min_ram_mb,
        revoked_serials: revoked,
    })
}

fn normalize_arch(arch: &str) -> String {
    match arch {
        "x86-64" => "x86_64".to_string(),
        "arm64" => "aarch64".to_string(),
        other => other.to_string(),
    }
}

fn resolve_target(options: &Options, target: &str) -> Result<String, String> {
    if target != "auto" {
        return Ok(target.to_string());
    }
    let peers = load(options)?;
    let policy = policy(options)?;
    select_target(&peers, &policy)
        .map(|peer| peer.node_hex.clone())
        .ok_or_else(|| "no healthy target matches arch, groups and RAM headroom".to_string())
}
