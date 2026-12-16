//! `cpusrv` — the CPU session daemon's Phase 1 bootstrap listener.
//!
//! This binary authenticates an `r9term` peer through the local factotum and
//! prints the granted identity.  The sealed `/mnt/cpu` clone (`sealed_session`)
//! and the generation-1 `#|` pump (`gen1_bridge`) are library entry points: the
//! session runner hands them the connection and the child's pipe end.

#![forbid(unsafe_code)]

use std::net::TcpListener;

use cpusrv::bootstrap_srv::run_responder_phase1;
use meshsession::{FileRpc, ServerFactotum};

fn usage(program: &str) {
    eprintln!(
        "usage:
  {program} serve addr=<host:port> dom=<name> factotum_rpc=<path>
               [max_msize=<u32>] [required_groups=<0x...|dec>]"
    );
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(&format!("{name}=")))
}

fn parse_number(s: &str) -> Result<u64, String> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{s}: not a number")),
        None => s.parse().map_err(|_| format!("{s}: not a number")),
    }
}

fn main() {
    let mut argv = std::env::args();
    let invoked = argv.next().map(|name| basename(&name).to_string()).unwrap_or_default();
    let program = cpusrv::canonical(&invoked).unwrap_or("cpusrv");
    let args: Vec<String> = argv.collect();
    if args.first().map(String::as_str) != Some("serve") {
        usage(program);
        std::process::exit(1);
    }
    if let Err(e) = serve(&args[1..]) {
        eprintln!("cpusrv: {e}");
        std::process::exit(1);
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    let addr = arg(args, "addr").unwrap_or("0.0.0.0:564");
    let domain = arg(args, "dom").ok_or("missing dom=")?;
    let max_msize = match arg(args, "max_msize") {
        Some(v) => v.parse::<u32>().map_err(|_| "bad max_msize".to_string())?,
        None => 1_048_576,
    };
    let required_groups = match arg(args, "required_groups") {
        Some(v) => parse_number(v)?,
        None => 0,
    };
    let factotum_rpc = arg(args, "factotum_rpc").unwrap_or("/mnt/factotum/rpc");
    let server_epoch = match arg(args, "epoch") {
        Some(value) => value.parse::<u16>().map_err(|_| "bad epoch".to_string())?,
        None => 1,
    };
    println!("cpusrv: factotum rpc {factotum_rpc}");

    let listener = TcpListener::bind(addr).map_err(|e| format!("bind {addr}: {e}"))?;
    println!("cpusrv: bootstrap listener on {addr} for {domain}");
    for stream in listener.incoming() {
        match stream {
            Ok(mut conn) => {
                let mut factotum = match FileRpc::open(factotum_rpc) {
                    Ok(rpc) => ServerFactotum::new(rpc),
                    Err(e) => {
                        eprintln!("cpusrv: {e}");
                        continue;
                    }
                };
                match run_responder_phase1(
                    &mut conn,
                    &mut factotum,
                    domain,
                    max_msize,
                    required_groups,
                    server_epoch,
                ) {
                    Ok(outcome) => println!(
                        "cpusrv: authenticated user={} uid={} serial={} groups=0x{:016x} msize={}",
                        outcome.uname,
                        outcome.identity.principal_uid,
                        outcome.identity.leaf_serial,
                        outcome.identity.groups_mask,
                        outcome.negotiated_msize
                    ),
                    Err(e) => eprintln!("cpusrv: bootstrap: {e}"),
                }
            }
            Err(e) => eprintln!("cpusrv: accept: {e}"),
        }
    }
    Ok(())
}
