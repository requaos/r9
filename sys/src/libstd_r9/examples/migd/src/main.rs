//! `migd --serve` — export `/mnt/mig` over 9P2000.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::process::ExitCode;

use migd::migration_wire::MigArch;
use migd::sim::SimTarget;
use migd::vfs::MigFs;

const DEFAULT_LISTEN: &str = "0.0.0.0:564";

#[cfg(target_os = "r9")]
mod live;

fn usage() {
    eprintln!(
        "usage:
  migd --serve [--listen <addr:port>]
  migd --send-v3 IP:PORT /client-profile       (r9 ARM64 migsum)
  migd --receive-v3 IP:PORT /server-profile    (r9 ARM64 migsum)
  migd --version

The daemon exports the synthetic migration tree /mnt/mig:
  /mnt/mig/{{ctl,status}}
  /mnt/mig/sessions/new
  /mnt/mig/sessions/<sid>/{{ctl,mem,snap,status}}
The 9P service is posted at /srv/mig in an r9 name space; on the host it
listens on {DEFAULT_LISTEN}."
    );
}

fn local_arch() -> MigArch {
    if cfg!(target_arch = "aarch64") { MigArch::Aarch64 } else { MigArch::X86_64 }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "r9")]
    if matches!(args.first().map(String::as_str), Some("--send-v3" | "--receive-v3")) {
        return match live::run(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("migd: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.iter().any(|a| a == "--version") {
        println!("migd 0.1.0");
        return ExitCode::SUCCESS;
    }
    if !args.iter().any(|a| a == "--serve") {
        usage();
        return ExitCode::FAILURE;
    }
    let mut listen = DEFAULT_LISTEN.to_string();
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
    let mut fs = MigFs::new(SimTarget::new(local_arch(), 1_048_576));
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
    ExitCode::SUCCESS
}
