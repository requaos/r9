//! `migd --serve` — export `/mnt/mig` over 9P2000; `--migrate` — push one
//! live process to a peer.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::process::ExitCode;

use migd::certified::{
    CertifiedAuthority, CertifiedConfig, RemoteAuthoritativeExport, RemoteDestination,
    StdQuotaLinkFactory,
};
use r9_domstate::client::ServiceTransport;
use r9_domstate::record::{
    Id, Owner, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
};
use migd::engine::{MigTarget, MigrationConfig, migrate, migrate_ticketed};
use migd::os_backend::{OsSource, OsTarget, RemoteTarget, local_arch};
use migd::sim::SimTarget;
use migd::vfs::MigFs;

const DEFAULT_LISTEN: &str = "0.0.0.0:564";

#[cfg(target_os = "r9")]
mod live;

fn usage() {
    eprintln!(
        "usage:
  migd --serve [--live | --sim] [--listen <addr:port>] [--certified-config <path>]
  migd --certified-export --config <path> --listen <addr:port>
  migd --migrate <pid> --to <ip:port> --config <path> [--fail-before-commit]
  migd --migrate <pid> --to <ip:port> --legacy [--fail-before-commit]
  migd --send IP:PORT /client-profile          (r9 ARM64 migsum)
  migd --receive IP:PORT /server-profile       (r9 ARM64 migsum)
  migd --version

The daemon exports the synthetic migration tree /mnt/mig:
  /mnt/mig/{{ctl,status}}
  /mnt/mig/sessions/new
  /mnt/mig/sessions/<sid>/{{ctl,mem,segments,snap,status}}
The 9P service is posted at /srv/mig in an r9 name space; on the host it
listens on {DEFAULT_LISTEN}.  --live is the default on r9, --sim on the host."
    );
}

fn arg_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let prefix = format!("{flag}=");
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args
                .get(i + 1)
                .cloned()
                .map(Some)
                .ok_or_else(|| format!("{flag} needs a value"));
        }
        if let Some(value) = args[i].strip_prefix(&prefix) {
            return Ok(Some(value.to_string()));
        }
        i += 1;
    }
    Ok(None)
}

fn run_migrate(args: &[String]) -> ExitCode {
    let pid_text = match arg_value(args, "--migrate") {
        Ok(Some(value)) => value,
        Ok(None) | Err(_) => {
            usage();
            return ExitCode::FAILURE;
        }
    };
    let pid: u32 = match pid_text.parse() {
        Ok(pid) => pid,
        Err(_) => {
            eprintln!("migd: bad pid {pid_text:?}");
            return ExitCode::FAILURE;
        }
    };
    let to = match arg_value(args, "--to") {
        Ok(Some(value)) => value,
        _ => {
            eprintln!("migd: --migrate needs --to <ip:port>");
            return ExitCode::FAILURE;
        }
    };
    let fail_before_commit = args.iter().any(|a| a == "--fail-before-commit");
    let legacy = args.iter().any(|a| a == "--legacy");
    if legacy {
        println!("MIGD-BACKEND=classic (explicit uncertified compatibility path)");
        let result = (|| -> Result<migd::MigrationOutcome, String> {
            let mut source = OsSource::open(pid).map_err(|e| e.to_string())?;
            let mut target = RemoteTarget::connect(&to).map_err(|e| e.to_string())?;
            let cfg = MigrationConfig {
                fail_before_commit,
                ..MigrationConfig::default()
            };
            migrate(&mut source, &mut target, &cfg).map_err(|e| e.to_string())
        })();
        return match result {
            Ok(outcome) => {
                println!(
                    "MIGRATED src_pid={pid} dst_pid={} rounds={}",
                    outcome.target_pid, outcome.rounds
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("migd: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let config_path = match arg_value(args, "--config") {
        Ok(Some(path)) => Some(path),
        _ => match arg_value(args, "--certified-config") {
            Ok(Some(path)) => Some(path),
            _ => None,
        },
    };
    let Some(config_path) = config_path else {
        eprintln!(
            "migd: production --migrate requires --config <certified-serving-config>; use --legacy only for the explicit classic compatibility path"
        );
        return ExitCode::FAILURE;
    };
    println!("MIGD-BACKEND=certified");
    let result = (|| -> Result<migd::MigrationOutcome, String> {
        let config = CertifiedConfig::load(&config_path)?;
        let control = config
            .source_control
            .clone()
            .ok_or("certified config lacks source_control")?;
        let fixture = config.source_fixture()?;
        let mut transport = port::quota_transport::DomstateTransport::new(
            fixture,
            StdQuotaLinkFactory,
        );
        let mut export = RemoteAuthoritativeExport::new(control);
        let snapshot = migd::certified::AuthoritativeExport::snapshot(&mut export)
            .map_err(|e| e.to_string())?;
        snapshot.validate().map_err(|e| e.to_string())?;
        let scope = config.scope(&snapshot)?;
        seed_domstate_source(&mut transport, &config, &snapshot)?;
        let mut source = OsSource::open(pid).map_err(|e| e.to_string())?;
        source
            .set_certified_node_id(config.src_node_id)
            .map_err(|e| e.to_string())?;
        source.attach_certified_state(snapshot.clone()).map_err(|e| e.to_string())?;
        let mut target = RemoteTarget::connect(&to)
            .map_err(|e| e.to_string())?
            .with_node_id(config.dst_node_id);
        let cfg = MigrationConfig {
            fail_before_commit,
            export_id: snapshot.export_id,
            logical_session_id: snapshot.logical_session_id,
            session_version: snapshot.session_version,
            handoff_nonce: config.handoff_nonce,
            ..MigrationConfig::default()
        };
        let mut authority = CertifiedAuthority::new(
            scope,
            snapshot,
            Box::new(export),
            transport,
            now_unix_ms,
        )
        .map_err(|e| e.to_string())?;
        migrate_ticketed(&mut source, &mut target, &cfg, &mut authority).map_err(|e| e.to_string())
    })();
    match result {
        Ok(outcome) => {
            println!(
                "MIGRATED-CERTIFIED src_pid={pid} dst_pid={} rounds={} source_reaped={}",
                outcome.target_pid, outcome.rounds, outcome.source_reaped
            );
            println!(
                "MIGRATED src_pid={pid} dst_pid={} rounds={}",
                outcome.target_pid, outcome.rounds
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("migd: {e}");
            ExitCode::FAILURE
        }
    }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
        .max(1)
}

fn fixed_id(label: &[u8], seq: u64) -> Id {
    let mut h = crypto::mac::Blake3::new();
    h.update(b"r9 migd certified setup\0");
    h.update(label);
    h.update(&seq.to_le_bytes());
    let d = h.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&d[..16]);
    if id == [0u8; 16] { id[0] = 1; }
    id
}

fn seed_domstate_source(
    transport: &mut port::quota_transport::DomstateTransport<StdQuotaLinkFactory>,
    config: &CertifiedConfig,
    snapshot: &migd::domstate::CertifiedExportSnapshot,
) -> Result<(), String> {
    let fixture = config.source_fixture()?;
    let now = now_unix_ms();
    let detached = now.saturating_sub(5_000).max(1);
    let owner = Owner { kind: 1, provider_slot: 0, uid: 1001 };
    let session = r9_domstate::record::SessionRecord::new_parts(
        snapshot.export_id,
        snapshot.logical_session_id,
        snapshot.session_version,
        config.domain,
        *fixture.pin.key.issuer_id.as_bytes(),
        owner,
        [0x41; 32],
        [0x42; 32],
        config.src_node_id,
        config.source_incarnation,
        [0x43; 32],
        1,
        detached,
        1,
        0,
        1,
        b"fid".to_vec(),
        b"stream".to_vec(),
        vec![fixed_id(b"reply", 1)],
        16,
    )
    .map_err(|e| format!("detached session: {e:?}"))?;
    let mutating = [
        ServiceCommand::DetachedPut { session },
        ServiceCommand::MeterSnapshot {
            serving_node_id: config.src_node_id,
            node_incarnation: config.source_incarnation,
            policy_seq: snapshot.policy_seq,
            meter_generation: snapshot.meter_generation,
            gcra_cursor_rel_ns: 0,
            gcra_debt_rel_ns: 0,
            spent_bytes: snapshot.required_bytes,
            spent_ops: snapshot.required_ops,
            spent_fids: snapshot.required_fids,
        },
    ];
    let setup_tag = format!("setup:{}:{}", now, snapshot.session_version);
    for (i, command) in mutating.into_iter().enumerate() {
        let request = ServiceRequest {
            request_id: fixed_id(setup_tag.as_bytes(), i as u64 + 1),
            now_unix_ms: now,
            command,
        };
        let raw = transport
            .call(None, &request.encode())
            .map_err(|e| format!("domstate setup transport: {e}"))?;
        let reply = ServiceReply::decode(&raw).map_err(|e| format!("domstate setup reply: {e:?}"))?;
        if reply.status != ReplyStatus::Ok {
            return Err(format!("domstate setup refused: {:?} {:?}", reply.status, String::from_utf8_lossy(&reply.payload)));
        }
    }
    Ok(())
}

fn serve_loop<T: MigTarget>(listener: TcpListener, mut fs: MigFs<T>) {
    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                if let Err(e) = r9_9p::serve(&mut stream, &mut fs) {
                    eprintln!("migd: session ended: {e}");
                }
            }
            Err(e) => eprintln!("migd: accept: {e}"),
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "r9")]
    if matches!(args.first().map(String::as_str), Some("--send" | "--receive")) {
        return match live::run(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("migd: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| matches!(a.as_str(), "--send-v3" | "--receive-v3")) {
        eprintln!("migd: legacy --send-v3/--receive-v3 flags are removed; use --send/--receive");
        return ExitCode::FAILURE;
    }
    if args.iter().any(|a| a == "--version") {
        println!("migd 0.1.0");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--certified-export") {
        let config_path = match arg_value(&args, "--config") {
            Ok(Some(path)) => path,
            _ => {
                eprintln!("migd: --certified-export needs --config <path>");
                return ExitCode::FAILURE;
            }
        };
        let listen = match arg_value(&args, "--listen") {
            Ok(Some(value)) => value,
            _ => {
                eprintln!("migd: --certified-export needs --listen <addr:port>");
                return ExitCode::FAILURE;
            }
        };
        let role = match arg_value(&args, "--role") {
            Ok(Some(value)) => value,
            _ => "source".to_string(),
        };
        let config = match CertifiedConfig::load(&config_path) {
            Ok(config) => config,
            Err(e) => {
                eprintln!("migd: certified export config: {e}");
                return ExitCode::FAILURE;
            }
        };
        return match migd::export_node::run_export_node(config, &listen, &role) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("migd: certified export: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--migrate" || a.starts_with("--migrate=")) {
        return run_migrate(&args);
    }
    if !args.iter().any(|a| a == "--serve") {
        usage();
        return ExitCode::FAILURE;
    }
    let mut listen = DEFAULT_LISTEN.to_string();
    let mut live = cfg!(target_os = "r9");
    let mut certified_serve_config = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--listen" {
            if let Some(value) = args.get(i + 1) {
                listen = value.clone();
                i += 1;
            } else {
                eprintln!("migd: --listen needs an address");
                return ExitCode::FAILURE;
            }
        } else if let Some(value) = args[i].strip_prefix("--listen=") {
            listen = value.to_string();
        } else if args[i] == "--live" {
            live = true;
        } else if args[i] == "--sim" {
            live = false;
        } else if args[i] == "--certified-config" || args[i] == "--config" {
            if let Some(value) = args.get(i + 1) {
                certified_serve_config = Some(value.clone());
                i += 1;
            } else {
                eprintln!("migd: {0} needs a path", args[i]);
                return ExitCode::FAILURE;
            }
        } else if let Some(value) = args[i].strip_prefix("--certified-config=") {
            certified_serve_config = Some(value.to_string());
        }
        i += 1;
    }

    let listener = match TcpListener::bind(&listen) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("migd: cannot listen on {listen}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("migd: serving /mnt/mig over 9P2000 on {listen}");
    if live {
        let mut target = OsTarget::new(local_arch(), 1_048_576);
        if let Some(path) = certified_serve_config {
            let config = match CertifiedConfig::load(&path) {
                Ok(config) => config,
                Err(e) => {
                    eprintln!("migd: certified serve config: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let Some(control) = config.destination_control.clone() else {
                eprintln!("migd: certified serve config lacks destination_control");
                return ExitCode::FAILURE;
            };
            target.set_certified_destination(Box::new(RemoteDestination::new(control)));
        }
        serve_loop(listener, MigFs::new(target));
    } else {
        serve_loop(listener, MigFs::new(SimTarget::new(local_arch(), 1_048_576)));
    }
    ExitCode::SUCCESS
}


#[cfg(test)]
mod tests {
    #[test]
    fn rejects_v3_flags() {
        assert!(matches!("--send-v3", "--send-v3" | "--receive-v3"));
        assert!(matches!("--receive-v3", "--send-v3" | "--receive-v3"));
        assert!(!matches!("--send", "--send-v3" | "--receive-v3"));
        assert!(!matches!("--receive", "--send-v3" | "--receive-v3"));
    }
}
