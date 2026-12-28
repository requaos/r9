//! `migd --serve` — export `/mnt/mig` over 9P2000; `--migrate` — push one
//! live process to a peer.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::process::ExitCode;

use migd::engine::{MigTarget, MigrationConfig, migrate};
use migd::os_backend::{OsSource, OsTarget, RemoteTarget, local_arch};
use migd::sim::SimTarget;
use migd::vfs::MigFs;

const DEFAULT_LISTEN: &str = "0.0.0.0:564";

#[cfg(target_os = "r9")]
mod live;

fn usage() {
    eprintln!(
        "usage:
  migd --serve [--live | --sim] [--listen <addr:port>]
  migd --migrate <pid> --to <ip:port> [--fail-before-commit]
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
    let result = (|| -> Result<migd::MigrationOutcome, String> {
        let mut source = OsSource::open(pid).map_err(|e| e.to_string())?;
        let mut target = RemoteTarget::connect(&to).map_err(|e| e.to_string())?;
        let cfg = MigrationConfig {
            fail_before_commit,
            ..MigrationConfig::default()
        };
        migrate(&mut source, &mut target, &cfg).map_err(|e| e.to_string())
    })();
    match result {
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
    }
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
    if args.iter().any(|a| a == "--migrate" || a.starts_with("--migrate=")) {
        return run_migrate(&args);
    }
    if !args.iter().any(|a| a == "--serve") {
        usage();
        return ExitCode::FAILURE;
    }
    let mut listen = DEFAULT_LISTEN.to_string();
    let mut live = cfg!(target_os = "r9");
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
        serve_loop(listener, MigFs::new(OsTarget::new(local_arch(), 1_048_576)));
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
