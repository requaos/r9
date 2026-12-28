//! `beacon` — the signed canonical `MeshBeacon` broadcaster
//! (`docs/r9-mesh-service-discovery.md` §7).
//!
//! The pure core lives in `lib.rs`; this shell re-checks the local address
//! and `#l0/ifstats` `linkgen` every cycle, signs canonical TBS through
//! factotum and emits bounded frames over multicast and the mesh overlay.

#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beacon::{
    parse_linkgen, parse_meshscale, parse_selftab, BeaconArgs, BeaconConfig, BeaconMachine,
    LocalAddr, MeshBeacon, MeshBeaconExt, Signer, BEACON_FIXED_LEN, BEACON_MAX_TBS_LEN,
    BEACON_MIN_SET_LEN, FACTOTUM_RPC_READ_LEN, IPV4_GROUP, IPV6_LINK_LOCAL_GROUP,
    IPV6_SITE_GROUP,
};

const IFSTATS: [&str; 2] = ["#l0/ifstats", "/net/ether0/ifstats"];
const SELFTAB: &str = "/net/ipselftab";

fn main() {
    if let Err(e) = run() {
        eprintln!("beacon: {e}");
        std::process::exit(1);
    }
}

fn usage() {
    eprintln!(
        "usage: beacon [-r class:instance] [-p port] [-g gid]... [--req-groups hex]\n\
         \x20              [-d domain] [-h hop_limit]\n\
         \x20              [--node hex --issuer hex --serial u64]"
    );
}

fn resolve_identity(
    args: &BeaconArgs,
    ctl: &str,
) -> Result<(beacon::CredentialIdentity, bool), String> {
    let from_ctl = beacon::credential_from_ctl(&args.dom, ctl);
    if let Some(explicit) = args.identity {
        if let Some(cred) = &from_ctl
            && (cred.node_id != explicit.node_id
                || cred.issuer_id() != explicit.issuer_id
                || cred.serial() != explicit.serial)
        {
            return Err("explicit --node/--issuer/--serial do not match the certified credential"
                .to_string());
        }
        let reference = crypto_reference(&args.dom, explicit.issuer_id, explicit.serial)?;
        Ok((
            beacon::CredentialIdentity { node_id: explicit.node_id, reference },
            false,
        ))
    } else if let Some(cred) = from_ctl {
        Ok((cred, true))
    } else {
        Err(format!(
            "no canonical mesh_id credential for dom {} in /mnt/factotum/ctl",
            args.dom
        ))
    }
}

fn crypto_reference(
    dom: &str,
    issuer_id: [u8; 16],
    serial: u64,
) -> Result<crypto::identity::CertificateRef, String> {
    Ok(crypto::identity::CertificateRef {
        domain: crypto::identity::Domain::from_name(dom),
        issuer_id: crypto::identity::IssuerId::new(issuer_id)
            .map_err(|_| "beacon: issuer ID is zero".to_string())?,
        serial: crypto::identity::Serial::new(serial)
            .map_err(|_| "beacon: serial is zero".to_string())?,
    })
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-?" || a == "--help") {
        usage();
        return Ok(());
    }
    let args = beacon::parse_args(&raw)?;
    let dom = args.dom.clone();
    let meshscale = parse_meshscale(fs::read_to_string("/env/meshscale").ok().as_deref());
    let ctl = read_ctl("/mnt/factotum/ctl");
    let (identity, from_ctl) = resolve_identity(&args, &ctl)?;
    let _ = from_ctl;
    let config = BeaconConfig::from_identity(
        &identity,
        &args.class,
        &args.instance,
        args.req_groups.clone(),
        args.port,
        args.hop_limit,
    )?;
    let signer = FactotumSigner { path: "/mnt/factotum/rpc".to_string(), dom: dom.clone() };
    let seed = now_ms();
    let mut machine = BeaconMachine::new(config, meshscale, seed);
    let set_len = args.req_groups.encoded_len().unwrap_or(0);
    println!(
        "beacon: node={} dom={} issuer={} serial={} hop_limit={} class={} instance={} port={} req_groups={}B meshscale={}",
        beacon::hex16(&identity.node_id),
        dom,
        beacon::hex16(&identity.issuer_id()),
        identity.serial(),
        args.hop_limit,
        args.class,
        args.instance,
        args.port,
        set_len,
        meshscale
    );
    println!(
        "beacon: groups {IPV6_LINK_LOCAL_GROUP} {IPV4_GROUP} {IPV6_SITE_GROUP} every {}ms",
        machine.period_ms()
    );

    let mut local = current_local(None);
    println!("beacon: local ip={} linkgen={}", local.ip, local.linkgen);
    let mut senders = Senders::open()?;
    loop {
        let now = now_ms();
        let next = current_local(Some(local.ip));
        let cycle = machine.poll(now, next, &signer)?;
        if let Some(cycle) = cycle {
            if cycle.endpoint_changed {
                local = next;
                senders = Senders::open()?;
                let b = MeshBeacon::decode_wire(&cycle.wire)
                    .map_err(|e| format!("beacon: own frame: {e}"))?;
                println!(
                    "beacon: endpoint changed epoch={} endpoint={} linkgen={}",
                    cycle.epoch,
                    b.dial_text(),
                    local.linkgen
                );
            }
            senders.send(&cycle.wire);
            let b = MeshBeacon::decode_wire(&cycle.wire)
                .map_err(|e| format!("beacon: own frame: {e}"))?;
            println!(
                "beacon: emitted nonce={} epoch={} endpoint={} serial={} hop_limit={}",
                cycle.nonce,
                cycle.epoch,
                b.dial_text(),
                b.serial,
                b.hop_limit
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_ctl(path: &str) -> String {
    match File::open(path).and_then(beacon::read_ctl_rows) {
        Ok(text) => {
            println!("beacon: {path} {} bytes", text.len());
            text
        }
        Err(e) => {
            eprintln!("beacon: {path}: {e}");
            String::new()
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
}

fn current_local(previous: Option<IpAddr>) -> LocalAddr {
    let linkgen = IFSTATS
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .as_deref()
        .and_then(parse_linkgen)
        .unwrap_or(0);
    let selftab = fs::read_to_string(SELFTAB).unwrap_or_default();
    let ip = parse_selftab(&selftab)
        .or(previous)
        .or_else(|| ips_from_ipifc().into_iter().next())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    LocalAddr::new(ip, linkgen)
}

fn ips_from_ipifc() -> Vec<IpAddr> {
    let mut out = Vec::new();
    for index in 0..8 {
        let status = format!("/net/ipifc/{index}/status");
        let Ok(text) = fs::read_to_string(&status) else { continue };
        for line in text.lines() {
            if let Some(addr) = line.strip_prefix("local: ")
                && let Ok(ip) = addr.trim().parse::<IpAddr>()
            {
                out.push(ip);
            }
        }
    }
    out
}

struct FactotumSigner {
    path: String,
    dom: String,
}

impl Signer for FactotumSigner {
    fn sign(&self, tbs: &[u8]) -> Result<[u8; 64], String> {
        if !(BEACON_FIXED_LEN + BEACON_MIN_SET_LEN..=BEACON_MAX_TBS_LEN).contains(&tbs.len()) {
            return Err(format!("factotum mesh_beacon_sign: TBS length {} out of range", tbs.len()));
        }
        MeshBeacon::decode_tbs(tbs)
            .map_err(|e| format!("factotum mesh_beacon_sign: non-canonical TBS: {e}"))?;
        let write_line = beacon::rpc_write_line(tbs);
        if write_line.len() > FACTOTUM_RPC_READ_LEN {
            return Err("factotum mesh_beacon_sign: TBS exceeds the RPC boundary".to_string());
        }
        let mut rpc = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path))?;
        rpc.write_all(beacon::rpc_start_sign(&self.dom).as_bytes())
            .map_err(|e| format!("factotum start: {e}"))?;
        let mut reply = [0u8; FACTOTUM_RPC_READ_LEN];
        let n = read_once(&mut rpc, &mut reply)?;
        if !beacon::rpc_reply_ok(&reply[..n]) {
            return Err("factotum mesh_beacon_sign refused".to_string());
        }
        rpc.write_all(&write_line).map_err(|e| format!("factotum tbs: {e}"))?;
        let n = read_once(&mut rpc, &mut reply)?;
        if !beacon::rpc_reply_ok(&reply[..n]) {
            return Err("factotum mesh_beacon_sign tbs refused".to_string());
        }
        rpc.write_all(b"read").map_err(|e| format!("factotum read cmd: {e}"))?;
        let n = read_once(&mut rpc, &mut reply)?;
        beacon::rpc_reply_signature(&reply[..n])
            .ok_or_else(|| "factotum mesh_beacon_sign: no done".to_string())
    }
}

fn read_once(file: &mut File, buf: &mut [u8]) -> Result<usize, String> {
    file.read(buf).map_err(|e| format!("factotum read: {e}"))
}

struct Sender {
    data: File,
}

struct Senders {
    groups: Vec<Sender>,
    mesh: Vec<File>,
}

impl Senders {
    fn open() -> Result<Self, String> {
        let mut groups = Vec::new();
        for (target, ttl) in [
            (IPV6_LINK_LOCAL_GROUP, 4u8),
            (IPV4_GROUP, 2),
            (IPV6_SITE_GROUP, 4),
        ] {
            match open_udp_sender(target, ttl) {
                Ok(data) => groups.push(Sender { data }),
                Err(e) => eprintln!("beacon: group {target}: {e}"),
            }
        }
        if groups.is_empty() {
            return Err("beacon: no multicast sender opened".to_string());
        }
        Ok(Self { groups, mesh: mesh_senders() })
    }

    fn send(&mut self, wire: &[u8]) {
        for sender in &mut self.groups {
            let _ = sender.data.write_all(wire);
        }
        for file in &mut self.mesh {
            let _ = file.write_all(wire);
        }
    }
}

fn open_udp_sender(target: &str, ttl: u8) -> Result<File, String> {
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/udp/clone")
        .map_err(|e| format!("/net/udp/clone: {e}"))?;
    let mut id = String::new();
    clone.read_to_string(&mut id).map_err(|e| format!("clone: {e}"))?;
    let id = id.trim();
    let ctl_path = format!("/net/udp/{id}/ctl");
    let mut ctl = OpenOptions::new()
        .write(true)
        .open(&ctl_path)
        .map_err(|e| format!("{ctl_path}: {e}"))?;
    ctl.write_all(format!("connect {target}\n").as_bytes())
        .map_err(|e| format!("connect: {e}"))?;
    let _ = ctl.write_all(format!("ttl {ttl}\n").as_bytes());
    drop(ctl);
    OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{id}/data"))
        .map_err(|e| format!("/net/udp/{id}/data: {e}"))
}

fn mesh_senders() -> Vec<File> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/net/mesh") else { return out };
    for entry in entries.flatten() {
        let data = entry.path().join("data");
        if let Ok(file) = OpenOptions::new().write(true).open(&data) {
            out.push(file);
        }
    }
    out
}
