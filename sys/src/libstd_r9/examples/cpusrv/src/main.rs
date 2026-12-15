//! `cpusrv` — the CPU session daemon's Phase 1 bootstrap listener.
//!
//! This binary authenticates an `r9term` peer through the local factotum and
//! prints the granted identity.  The sealed `/mnt/cpu` clone (`sealed_session`)
//! and the generation-1 `#|` pump (`gen1_bridge`) are library entry points: the
//! session runner hands them the connection and the child's pipe end.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::TcpListener;

use cpusrv::bootstrap_srv::{
    AuthenticatedClientIdentity, FACTOTUM_SERVER_DONE_LEN, FactotumRpc, run_responder_phase1,
};
use crypto::noise_ik::{MSG1_LEN, MSG2_LEN};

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

struct StdFactotum {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
}

impl StdFactotum {
    fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into(), file: None }
    }
}

impl FactotumRpc for StdFactotum {
    fn start_server(&mut self, domain: &str) -> Result<(), String> {
        if domain.is_empty()
            || domain.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'\'' || b == b'"')
        {
            return Err("invalid auth domain".to_string());
        }
        let path = &self.path;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        file.write_all(format!("start proto=noise_ik role=server dom={domain}").as_bytes())
            .map_err(|_| "factotum start write failed".to_string())?;
        let mut status = [0u8; 8];
        let n = file.read(&mut status).map_err(|_| "factotum start read failed".to_string())?;
        if &status[..n] != b"ok" {
            return Err("factotum server role initialization rejected".to_string());
        }
        self.file = Some(file);
        Ok(())
    }

    fn write_msg1(&mut self, msg1: &[u8; MSG1_LEN]) -> Result<[u8; MSG2_LEN], String> {
        let file = self.file.as_mut().ok_or("factotum not started")?;
        let mut command = Vec::with_capacity(6 + MSG1_LEN);
        command.extend_from_slice(b"write ");
        command.extend_from_slice(msg1);
        file.write_all(&command).map_err(|_| "factotum Msg1 write failed".to_string())?;
        let mut reply = [0u8; 6 + MSG2_LEN];
        file.read_exact(&mut reply).map_err(|_| "factotum Msg2 read failed".to_string())?;
        if !reply.starts_with(b"write ") {
            return Err("initiator MeshCert verification failed in factotum".to_string());
        }
        reply[6..].try_into().map_err(|_| "malformed Msg2 length".to_string())
    }

    fn read_done(&mut self) -> Result<([u8; 32], AuthenticatedClientIdentity), String> {
        let mut file = self.file.take().ok_or("factotum not started")?;
        let mut raw = [0u8; FACTOTUM_SERVER_DONE_LEN];
        if file.read_exact(&mut raw).is_err() {
            raw.fill(0);
            core::hint::black_box(&raw);
            return Err("factotum done read failed".to_string());
        }
        if !raw.starts_with(b"done ") {
            raw.fill(0);
            core::hint::black_box(&raw);
            return Err("malformed factotum done grant".to_string());
        }
        let mut session_secret = [0u8; 32];
        session_secret.copy_from_slice(&raw[5..37]);
        let mut cap_token = [0u8; 32];
        cap_token.copy_from_slice(&raw[37..69]);
        let mut peer_node_id = [0u8; 16];
        peer_node_id.copy_from_slice(&raw[69..85]);
        let principal_uid = u32::from_le_bytes([raw[85], raw[86], raw[87], raw[88]]);
        let leaf_serial = u32::from_le_bytes([raw[89], raw[90], raw[91], raw[92]]);
        let delegated_parent_serial = u32::from_le_bytes([raw[93], raw[94], raw[95], raw[96]]);
        let delegated_parent_uid = u32::from_le_bytes([raw[97], raw[98], raw[99], raw[100]]);
        let groups_mask = u64::from_le_bytes([
            raw[101], raw[102], raw[103], raw[104], raw[105], raw[106], raw[107], raw[108],
        ]);
        let server_epoch = u16::from_le_bytes([raw[109], raw[110]]);
        raw.fill(0);
        core::hint::black_box(&raw);
        Ok((
            session_secret,
            AuthenticatedClientIdentity {
                cap_token,
                peer_node_id,
                principal_uid,
                leaf_serial,
                delegated_parent_serial,
                delegated_parent_uid,
                groups_mask,
                server_epoch,
            },
        ))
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
                let mut factotum = StdFactotum::new(factotum_rpc);
                match run_responder_phase1(
                    &mut conn,
                    &mut factotum,
                    domain,
                    max_msize,
                    required_groups,
                    server_epoch,
                ) {
                    Ok(outcome) => println!(
                        "cpusrv: authenticated uid={} serial={} groups=0x{:016x} msize={}",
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
