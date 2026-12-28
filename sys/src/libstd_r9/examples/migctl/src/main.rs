//! `migctl` — migrate one process, drain a node, or read live status.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::beacon::IdSet64;
use migctl::discovery::{
    SelectorPolicy, default_discovery_root, default_keys_path, default_revoked_path,
    default_status_dir,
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
            let (peers, _) = load_targets(&options)?;
            for peer in peers {
                let parent_issuer = peer
                    .parent_issuer
                    .map(|issuer| issuer.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let parent_serial = peer
                    .parent_serial
                    .map(|serial| serial.get().to_string())
                    .unwrap_or_else(|| "-".to_string());
                let req_groups = migctl::req_groups_hex(&peer.req_groups)?;
                println!(
                    "node={} domain={} issuer={} serial={} parent_issuer={} parent_serial={} arch={} ram_free_mb={} req_groups={} health={} latency_ms={} venus={} vm={} revoked={}",
                    peer.node_hex(),
                    peer.domain,
                    peer.issuer,
                    peer.serial.get(),
                    parent_issuer,
                    parent_serial,
                    peer.arch,
                    peer.ram_free_mb,
                    req_groups,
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
    let (peers, policy) = load_targets(options)?;
    let processes = migctl::scan_proc(&PathBuf::from(&options.proc_root))?;
    let explicit = target.as_deref().filter(|t| *t != "auto");
    let plan = plan_drain(&peers, &policy, &processes, explicit)?;
    println!(
        "drain target={} arch={} ram_free_mb={} pids={:?}",
        plan.target.node_hex(),
        plan.target.arch,
        plan.target.ram_free_mb,
        plan.pids
    );
    if !dry_run {
        let out = migctl::request_drain(
            &PathBuf::from(&options.mig_root),
            &plan.target.node_hex(),
            &plan.pids,
        )?;
        print!("{out}");
    }
    Ok(())
}

fn now_unix() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .map_err(|_| "system clock is before the Unix epoch".to_string())
}

fn load_targets(options: &Options) -> Result<(Vec<migctl::Peer>, SelectorPolicy), String> {
    let now = now_unix()?;
    let keys_path = options.keys.clone().map(PathBuf::from).unwrap_or_else(default_keys_path);
    let keys =
        fs::read_to_string(&keys_path).map_err(|e| format!("{}: {e}", keys_path.display()))?;
    let pin = migctl::root_pin_from_ctl(&keys, &options.dom)?;
    let revoked_path = options
        .revoked
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_revoked_path(&options.dom));
    let crl = migctl::load_verified_crl(&revoked_path, &pin, now)?;
    let discovery = options
        .discovery
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_discovery_root(&options.dom));
    let status_dir =
        options.status_dir.clone().map(PathBuf::from).unwrap_or_else(default_status_dir);
    let peers = migctl::load_peers(&discovery, &status_dir, &crl, now)?;
    let mut local_groups = IdSet64::new();
    for gid in &options.groups {
        local_groups.insert(*gid);
    }
    let mut policy = SelectorPolicy::new(&options.arch);
    policy.local_groups = local_groups;
    policy.min_ram_free_mb = options.min_ram_mb;
    policy.set_crl(crl, now);
    Ok((peers, policy))
}

fn resolve_target(options: &Options, target: &str) -> Result<String, String> {
    if target != "auto" {
        return Ok(target.to_string());
    }
    let (peers, policy) = load_targets(options)?;
    select_target(&peers, &policy)
        .map(|peer| peer.node_hex())
        .ok_or_else(|| "no healthy target matches arch, groups and RAM headroom".to_string())
}
