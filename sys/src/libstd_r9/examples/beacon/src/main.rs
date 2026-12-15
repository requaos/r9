//! `beacon` — the signed `MeshBeaconV1` broadcaster (`docs/r9-mesh-service-discovery.md` §7).
//!
//! The pure core lives in `lib.rs`; this shell re-checks the local address
//! and `#l0/ifstats` `linkgen` every cycle, signs through factotum and
//! emits over the two multicast families and the mesh overlay.

#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beacon::{
    addr_from_net, parse_linkgen, parse_meshscale, parse_selftab, BeaconConfig, BeaconMachine,
    LocalAddr, MeshBeaconV1, Signer, DEFAULT_HOP_LIMIT, IPV4_GROUP,
    IPV6_LINK_LOCAL_GROUP, IPV6_SITE_GROUP, MESH_BEACON_LEN,
};
use crypto::cert::MeshCert;

const IFSTATS: [&str; 2] = ["#l0/ifstats", "/net/ether0/ifstats"];
const SELFTAB: &str = "/net/ipselftab";

fn main() {
    if let Err(e) = run() {
        eprintln!("beacon: {e}");
        std::process::exit(1);
    }
}

struct Args {
    class: String,
    instance: String,
    req_group: u64,
    port: u16,
    cert_serial: u32,
    dom: String,
    hop_limit: u8,
}

fn usage() {
    eprintln!(
        "usage: beacon [-r class:instance] [-p port] [-g group_mask] [-s cert_serial]\n\
         \x20              [-d domain] [-h hop_limit]"
    );
}

fn arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn parse_number(text: &str) -> Result<u64, String> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{text}: not a number")),
        None => text.parse().map_err(|_| format!("{text}: not a number")),
    }
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let (class, instance) = match arg(raw, "-r") {
        Some(spec) => match spec.split_once(':') {
            Some((class, instance)) => (class.to_string(), instance.to_string()),
            None => return Err(format!("-r {spec}: want class:instance")),
        },
        None => ("gpu".to_string(), "compute".to_string()),
    };
    let req_group = arg(raw, "-g").map(parse_number).transpose()?.unwrap_or(0);
    let port_raw = arg(raw, "-p").map(parse_number).transpose()?.unwrap_or(564);
    let port = u16::try_from(port_raw).map_err(|_| format!("-p {port_raw}: port out of range"))?;
    let serial_raw = arg(raw, "-s").map(parse_number).transpose()?.unwrap_or(0);
    let cert_serial =
        u32::try_from(serial_raw).map_err(|_| format!("-s {serial_raw}: serial out of range"))?;
    let dom = arg(raw, "-d").unwrap_or("mesh").to_string();
    if dom.is_empty()
        || dom.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'\'' || b == b'"')
    {
        return Err(format!("-d {dom:?}: invalid domain"));
    }
    let hop_raw = arg(raw, "-h")
        .map(parse_number)
        .transpose()?
        .unwrap_or(u64::from(DEFAULT_HOP_LIMIT));
    let hop_limit =
        u8::try_from(hop_raw).map_err(|_| format!("-h {hop_raw}: hop_limit out of range"))?;
    Ok(Args { class, instance, req_group, port, cert_serial, dom, hop_limit })
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-?" || a == "--help") {
        usage();
        return Ok(());
    }
    let args = parse_args(&raw)?;
    let dom = args.dom.clone();
    let meshscale = parse_meshscale(fs::read_to_string("/env/meshscale").ok().as_deref());
    let ctl = read_ctl("/mnt/factotum/ctl");
    let node_id = beacon::node_id_from_ctl(&dom, &ctl)
        .ok_or_else(|| format!("no mesh_id cert for dom {dom} in /mnt/factotum/ctl"))?;
    let config = BeaconConfig::new(
        node_id,
        &dom,
        &args.class,
        &args.instance,
        args.req_group,
        args.cert_serial,
        args.port,
        args.hop_limit,
    )?;
    let signer = FactotumSigner { path: "/mnt/factotum/rpc".to_string(), dom: dom.clone() };
    let seed = now_ms();
    let mut machine = BeaconMachine::new(config.clone(), meshscale, seed);
    println!(
        "beacon: node={} dom={} class={} instance={} port={} req_group=0x{:x} meshscale={}",
        beacon::hex16(&node_id),
        dom,
        args.class,
        args.instance,
        args.port,
        args.req_group,
        meshscale
    );
    println!(
        "beacon: groups {IPV6_LINK_LOCAL_GROUP} {IPV4_GROUP} {IPV6_SITE_GROUP} every {}ms",
        machine.period_ms()
    );

    let mut local = current_local(None);
    println!(
        "beacon: local ip={} linkgen={}",
        local.ip, local.linkgen
    );
    let mut senders = Senders::open()?;
    loop {
        let now = now_ms();
        let next = current_local(Some(local.ip));
        let cycle = machine.poll(now, next, &signer)?;
        if let Some(cycle) = cycle {
            if cycle.endpoint_changed {
                local = next;
                senders = Senders::open()?;
                let b = MeshBeaconV1::decode_wire(&cycle.wire)
                    .map_err(|e| format!("beacon: own frame: {e}"))?;
                println!(
                    "beacon: endpoint changed epoch={} endpoint={} linkgen={}",
                    cycle.epoch,
                    b.dial_text(),
                    local.linkgen
                );
            }
            senders.send(&cycle.wire);
            let b = MeshBeaconV1::decode_wire(&cycle.wire)
                .map_err(|e| format!("beacon: own frame: {e}"))?;
            println!(
                "beacon: emitted nonce={} epoch={} endpoint={}",
                cycle.nonce,
                cycle.epoch,
                b.dial_text()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_ctl(path: &str) -> String {
    match fs::read_to_string(path) {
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
    fn sign(&self, tbs: &[u8; beacon::MESH_BEACON_TBS_LEN]) -> Result<[u8; 64], String> {
        let mut rpc = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path))?;
        rpc.write_all(format!("start proto=mesh_beacon_sign dom={}", self.dom).as_bytes())
            .map_err(|e| format!("factotum start: {e}"))?;
        let mut reply = [0u8; beacon::FACTOTUM_RPC_READ_LEN];
        let n = read_once(&mut rpc, &mut reply)?;
        if !beacon::rpc_reply_ok(&reply[..n]) {
            return Err("factotum mesh_beacon_sign refused".to_string());
        }
        let mut line = Vec::with_capacity(6 + tbs.len());
        line.extend_from_slice(b"write ");
        line.extend_from_slice(tbs);
        rpc.write_all(&line).map_err(|e| format!("factotum tbs: {e}"))?;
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

    fn send(&mut self, wire: &[u8; MESH_BEACON_LEN]) {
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
    let mut ctl = OpenOptions::new().write(true).open(&ctl_path).map_err(|e| format!("{ctl_path}: {e}"))?;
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

/// The address of a peer file's endpoint, for the shell's own diagnostics.
#[allow(dead_code)]
fn endpoint_text(net: &[u8; 16], family: u8, port: u16) -> String {
    match addr_from_net(net, family) {
        Some(ip) => format!("{ip}!{port}"),
        None => String::new(),
    }
}

#[allow(dead_code)]
fn cert_node(path: &Path) -> Option<[u8; 16]> {
    let raw = fs::read(path).ok()?;
    MeshCert::from_bytes(&raw).ok().map(|cert| cert.node_id)
}
