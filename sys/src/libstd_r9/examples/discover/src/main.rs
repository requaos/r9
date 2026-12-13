//! `discover` — the mesh discovery listener and `/srv` + `/n/dom`
//! projector (`docs/r9-mesh-service-discovery.md` §8).
//!
//! The pure core lives in `lib.rs`; this shell owns the `#I` UDP
//! conversations, factotum's RPC files and `/dev/mnt/ctl`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beacon::{hex16, node_id_from_ctl};
use discover::{
    parse_linkgen, parse_selftab, Action, Auth, Discovery, Endpoint, PeerKey, Policy, Verifier,
    DISCOVERY_PORT,
};

const RPC: &str = "/mnt/factotum/rpc";
const CTL: &str = "/mnt/factotum/ctl";
const MNT_CTL: [&str; 2] = ["/dev/mnt/ctl", "#m/ctl"];
const IFSTATS: [&str; 2] = ["#l0/ifstats", "/net/ether0/ifstats"];
const SELFTAB: &str = "/net/ipselftab";

fn main() {
    if let Err(e) = run() {
        eprintln!("discover: {e}");
        std::process::exit(1);
    }
}

struct Args {
    dom: String,
    mount_id: u32,
    groups: u64,
    port: u16,
    rpc: String,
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
    Ok(Args {
        dom: arg(raw, "-d").unwrap_or("mesh").to_string(),
        mount_id: arg(raw, "-m").map(parse_number).transpose()?.unwrap_or(1) as u32,
        groups: arg(raw, "-g").map(parse_number).transpose()?.unwrap_or(0),
        port: arg(raw, "-p").map(parse_number).transpose()?.unwrap_or(u64::from(DISCOVERY_PORT)) as u16,
        rpc: arg(raw, "-f").unwrap_or(RPC).to_string(),
    })
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&raw)?;
    let meshscale = beacon::parse_meshscale(fs::read_to_string("/env/meshscale").ok().as_deref());
    let ctl = read_ctl(CTL);
    let local_node = node_id_from_ctl(&args.dom, &ctl).unwrap_or([0u8; 16]);
    let policy = Policy::new(&args.dom, local_node, args.groups, meshscale);
    let mut discovery = Discovery::new(policy);
    discovery.set_mount_id(args.mount_id);
    println!(
        "discover: node={} dom={} groups=0x{:x} meshscale={} unhealthy={}ms dead={}ms",
        hex16(&local_node),
        args.dom,
        args.groups,
        meshscale,
        discovery.policy().unhealthy_ms,
        discovery.policy().dead_ms
    );

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    open_listeners(args.port, &tx)?;
    let mut shell = Shell {
        discovery,
        verifier: FactotumVerifier { rpc: args.rpc.clone(), dom: args.dom.clone() },
        channels: BTreeMap::new(),
        grants: BTreeMap::new(),
    };
    let mut next_eval = 0u64;
    let mut last_linkgen = read_linkgen();
    loop {
        while let Ok(frame) = rx.try_recv() {
            let now = now_ms();
            let actions = {
                let Shell { discovery, verifier, .. } = &mut shell;
                discovery.on_datagram(&frame, now, verifier)
            };
            shell.apply(actions, now);
        }
        let now = now_ms();
        if now >= next_eval {
            let actions = shell.discovery.evaluate(now);
            shell.apply(actions, now);
            next_eval = now.saturating_add(100);
        }
        let linkgen = read_linkgen();
        if linkgen != last_linkgen {
            last_linkgen = linkgen;
            println!("discover: linkgen changed to {linkgen}: re-announcing multicast listeners");
            let _ = open_listeners(args.port, &tx);
            let peers: Vec<_> = shell
                .discovery
                .peers()
                .map(|peer| (peer.key.node_id, peer.endpoint))
                .collect();
            for (node, endpoint) in peers {
                println!(
                    "discover: probe node={} route=alternate endpoint={}",
                    hex16(&node),
                    endpoint.dial_text().unwrap_or_default()
                );
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read_ctl(path: &str) -> String {
    let Ok(mut file) = File::open(path) else {
        eprintln!("discover: {path}: open failed");
        return String::new();
    };
    let mut buf = [0u8; 4096];
    match file.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).into_owned(),
        Err(e) => {
            eprintln!("discover: {path}: {e}");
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

fn read_linkgen() -> u64 {
    IFSTATS
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .as_deref()
        .and_then(parse_linkgen)
        .unwrap_or(0)
}

struct FactotumVerifier {
    rpc: String,
    dom: String,
}

impl Verifier for FactotumVerifier {
    fn verify(&mut self, frame: &[u8; 208]) -> Auth {
        let Ok(mut rpc) = OpenOptions::new().read(true).write(true).open(&self.rpc) else {
            return Auth::Bad;
        };
        let node = match beacon::MeshBeaconV1::decode_wire(frame) {
            Ok(b) => hex16(&b.node_id),
            Err(_) => return Auth::Bad,
        };
        let start = format!("start proto=mesh_beacon_verify dom={} node={node}", self.dom);
        if rpc.write_all(start.as_bytes()).is_err() {
            return Auth::Bad;
        }
        let mut buf = [0u8; 256];
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        if &buf[..n] != b"ok" {
            return Auth::Bad;
        }
        let mut line = Vec::with_capacity(6 + frame.len());
        line.extend_from_slice(b"write ");
        line.extend_from_slice(frame);
        if rpc.write_all(&line).is_err() {
            return Auth::Bad;
        }
        let mut ok = [0u8; 2];
        match rpc_read(&mut rpc, &mut ok) {
            Some(2) if &ok == b"ok" => {}
            _ => return Auth::Bad,
        }
        if rpc.write_all(b"read").is_err() {
            return Auth::Bad;
        }
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        match &buf[..n] {
            b"done ok" => Auth::Ok,
            b"done revoked" => Auth::Revoked,
            _ => Auth::Bad,
        }
    }
}

struct Shell {
    discovery: Discovery,
    verifier: FactotumVerifier,
    channels: BTreeMap<PeerKey, File>,
    grants: BTreeMap<PeerKey, [u8; 32]>,
}

impl Shell {
    fn apply(&mut self, actions: Vec<Action>, now: u64) {
        for action in actions {
            match action {
                Action::Dial { key, srv_name, project_path, endpoint, cert_serial } => {
                    println!(
                        "discover: beacon node={} class={} instance={} endpoint={} serial={cert_serial}",
                        hex16(&key.node_id),
                        key.class,
                        key.instance,
                        endpoint.dial_text().unwrap_or_default()
                    );
                    match dial_authenticate(&self.verifier.rpc, &self.verifier.dom, &key, &endpoint)
                    {
                        Ok((file, cap_grant)) => {
                            let fd = file.as_raw_fd();
                            match post_srv(&srv_name, fd) {
                                Ok(()) => println!("discover: srv {srv_name} fd={fd}"),
                                Err(e) => eprintln!("discover: srv {srv_name}: {e}"),
                            }
                            self.channels.insert(key.clone(), file);
                            self.grants.insert(key.clone(), cap_grant);
                            let confirmed = self.discovery.confirm_authenticated(&key, now, cap_grant);
                            self.apply(confirmed, now);
                            println!(
                                "discover: healthy node={} srv={srv_name} project={project_path}",
                                hex16(&key.node_id)
                            );
                        }
                        Err(e) => eprintln!(
                            "discover: dial {} failed: {e}",
                            endpoint.dial_text().unwrap_or_default()
                        ),
                    }
                }
                Action::Rebind { key, mount_id, endpoint, .. } => {
                    println!(
                        "discover: roaming node={} endpoint={}",
                        hex16(&key.node_id),
                        endpoint.dial_text().unwrap_or_default()
                    );
                    match open_tcp(&endpoint) {
                        Ok(file) => {
                            let fd = file.as_raw_fd();
                            match write_mnt_ctl(&format!("rebind {mount_id} {fd}")) {
                                Ok(()) => println!(
                                    "discover: rebound mount={mount_id} node={} fd={fd}",
                                    hex16(&key.node_id)
                                ),
                                Err(e) => eprintln!("discover: rebind mount={mount_id}: {e}"),
                            }
                        }
                        Err(e) => eprintln!(
                            "discover: rebind dial {}: {e}",
                            endpoint.dial_text().unwrap_or_default()
                        ),
                    }
                }
                Action::Status { srv_name, text } => {
                    let word = text.split_whitespace().next().unwrap_or("unknown");
                    println!("discover: status {srv_name} {word}");
                    if let Err(e) = fs::write(format!("/srv/{srv_name}.status"), text) {
                        eprintln!("discover: status {srv_name}: {e}");
                    }
                }
                Action::Project { path, text } => {
                    if let Some(parent) = Path::new(&path).parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if let Err(e) = fs::write(&path, text) {
                        eprintln!("discover: project {path}: {e}");
                    }
                }
                Action::PruneSrv { srv_name } => {
                    let _ = fs::remove_file(format!("#s/{srv_name}"));
                    let _ = fs::remove_file(format!("/srv/{srv_name}.status"));
                    println!("discover: pruned srv {srv_name}");
                }
                Action::PruneProject { path } => {
                    let _ = fs::remove_file(&path);
                    println!("discover: pruned {path}");
                }
                Action::SetHealth { replica, up } => {
                    let mut done = false;
                    for path in MNT_CTL {
                        if let Ok(mut ctl) = OpenOptions::new().write(true).open(path) {
                            let line = format!(
                                "health {replica} {}\n",
                                if up { "up" } else { "down" }
                            );
                            if ctl.write_all(line.as_bytes()).is_ok() {
                                done = true;
                                break;
                            }
                        }
                    }
                    if done {
                        println!("discover: health replica={replica} {}", if up { "up" } else { "down" });
                    } else {
                        eprintln!("discover: health {replica}: no /dev/mnt/ctl");
                    }
                }
                Action::Probe { node_id, endpoint } => {
                    println!(
                        "discover: probe node={} route=alternate endpoint={}",
                        hex16(&node_id),
                        endpoint.dial_text().unwrap_or_default()
                    );
                }
                Action::Relay { wire, hop_left } => {
                    println!("discover: relay hop_left={hop_left}");
                    relay(&wire);
                }
                Action::CloseChannel { node_id } => {
                    let key = self.channels.keys().find(|k| k.node_id == node_id).cloned();
                    if let Some(key) = key {
                        self.channels.remove(&key);
                        println!("discover: closed channel node={}", hex16(&node_id));
                    }
                }
                Action::ZeroizeGrants { node_id } => {
                    for (key, grant) in self.grants.iter_mut() {
                        if key.node_id == node_id {
                            grant.fill(0);
                        }
                    }
                    self.grants.retain(|key, _| key.node_id != node_id);
                    println!("discover: zeroized grants node={}", hex16(&node_id));
                }
            }
        }
    }
}

fn dial_authenticate(
    rpc: &str,
    dom: &str,
    key: &PeerKey,
    endpoint: &Endpoint,
) -> Result<(File, [u8; 32]), String> {
    let mut data = open_tcp(endpoint)?;
    let cap = noise_client(rpc, dom, &hex16(&key.node_id), &mut data)?;
    Ok((data, cap))
}

fn open_tcp(endpoint: &Endpoint) -> Result<File, String> {
    let target = endpoint.dial_text().ok_or("no dial address")?;
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/tcp/clone")
        .map_err(|e| format!("/net/tcp/clone: {e}"))?;
    let mut id = String::new();
    clone.read_to_string(&mut id).map_err(|e| format!("clone: {e}"))?;
    let id = id.trim();
    let ctl_path = format!("/net/tcp/{id}/ctl");
    let mut ctl = OpenOptions::new().write(true).open(&ctl_path).map_err(|e| format!("{ctl_path}: {e}"))?;
    ctl.write_all(format!("connect {target}\n").as_bytes())
        .map_err(|e| format!("connect {target}: {e}"))?;
    drop(ctl);
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/net/tcp/{id}/data"))
        .map_err(|e| format!("/net/tcp/{id}/data: {e}"))
}

fn noise_client(rpc_path: &str, dom: &str, node_hex: &str, data: &mut File) -> Result<[u8; 32], String> {
    let mut rpc = OpenOptions::new()
        .read(true)
        .write(true)
        .open(rpc_path)
        .map_err(|e| format!("{rpc_path}: {e}"))?;
    let start = format!("start proto=noise_ik role=client dom={dom} node={node_hex}");
    rpc.write_all(start.as_bytes()).map_err(|e| format!("noise start: {e}"))?;
    let ok = read_reply(&mut rpc, 16)?;
    if ok != b"ok" {
        return Err(format!("noise start: {}", String::from_utf8_lossy(&ok)));
    }
    rpc.write_all(b"read").map_err(|e| format!("noise read cmd: {e}"))?;
    let msg = read_reply(&mut rpc, 3 + 6 + 296)?;
    if !msg.starts_with(b"ok write ") || msg.len() != 3 + 6 + 296 {
        return Err(format!("noise: Message 1 was not written: {}", String::from_utf8_lossy(&msg)));
    }
    data.write_all(&msg[9..]).map_err(|e| format!("noise msg1: {e}"))?;
    let mut msg2 = [0u8; 112];
    data.read_exact(&mut msg2).map_err(|e| format!("noise msg2: {e}"))?;
    let mut line = Vec::with_capacity(6 + 112);
    line.extend_from_slice(b"write ");
    line.extend_from_slice(&msg2);
    rpc.write_all(&line).map_err(|e| format!("noise write: {e}"))?;
    let ok = read_reply(&mut rpc, 16)?;
    if ok != b"ok" {
        return Err(format!("noise: Message 2 was refused: {}", String::from_utf8_lossy(&ok)));
    }
    rpc.write_all(b"read").map_err(|e| format!("noise read cmd: {e}"))?;
    let done = read_reply(&mut rpc, 3 + 5 + 80)?;
    if !done.starts_with(b"ok done ") || done.len() != 3 + 5 + 80 {
        return Err(format!("noise: done was refused: {}", String::from_utf8_lossy(&done)));
    }
    let mut cap = [0u8; 32];
    cap.copy_from_slice(&done[8 + 32..8 + 64]);
    Ok(cap)
}

fn rpc_read(file: &mut File, buf: &mut [u8]) -> Option<usize> {
    file.read(buf).ok()
}

fn read_reply(file: &mut File, want: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; want.max(256)];
    let n = file.read(&mut buf).map_err(|e| format!("rpc read: {e}"))?;
    buf.truncate(n);
    Ok(buf)
}

fn post_srv(name: &str, fd: i32) -> Result<(), String> {
    let path = format!("#s/{name}");
    let _ = fs::remove_file(&path);
    let mut service = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("{path}: {e}"))?;
    service.write_all(fd.to_string().as_bytes()).map_err(|e| format!("{path}: {e}"))?;
    Ok(())
}

fn write_mnt_ctl(text: &str) -> Result<(), String> {
    for path in MNT_CTL {
        if let Ok(mut ctl) = OpenOptions::new().write(true).open(path) {
            if ctl.write_all(format!("{text}\n").as_bytes()).is_ok() {
                return Ok(());
            }
        }
    }
    Err("no /dev/mnt/ctl".to_string())
}

fn open_listeners(port: u16, tx: &Sender<Vec<u8>>) -> Result<(), String> {
    let selftab = fs::read_to_string(SELFTAB).unwrap_or_default();
    let (v4, v6) = parse_selftab(&selftab);
    let mut opened = 0usize;
    if let Some(ip) = v4
        && let Ok(listener) = open_listener(Some(ip), port, "239.9.9.9", Some(ip))
    {
        spawn_reader(listener, tx.clone());
        opened += 1;
    }
    if let Some(ip) = v6
        && let Ok(listener) = open_listener(Some(ip), port, "ff02::9:9", Some(ip))
    {
        spawn_reader(listener, tx.clone());
        opened += 1;
    }
    if opened == 0
        && let Ok(listener) = open_listener(None, port, "239.9.9.9", None)
    {
        spawn_reader(listener, tx.clone());
        opened += 1;
    }
    if opened == 0 {
        return Err("no discovery listener opened".to_string());
    }
    Ok(())
}

fn open_listener(
    local: Option<IpAddr>,
    port: u16,
    group: &str,
    ifc: Option<IpAddr>,
) -> Result<File, String> {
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
    let announce = match local {
        Some(IpAddr::V6(ip)) => format!("announce [{ip}]!{port}\n"),
        Some(ip) => format!("announce {ip}!{port}\n"),
        None => format!("announce {port}\n"),
    };
    ctl.write_all(announce.as_bytes()).map_err(|e| format!("announce: {e}"))?;
    ctl.write_all(b"headers\n").map_err(|e| format!("headers: {e}"))?;
    if let Some(ifc) = ifc {
        let line = format!("addmulti {ifc} {group}\n");
        match ctl.write_all(line.as_bytes()) {
            Ok(()) => println!("discover: joined {group} on {ifc}"),
            Err(e) => eprintln!("discover: addmulti {group}: {e}"),
        }
    }
    drop(ctl);
    OpenOptions::new()
        .read(true)
        .open(format!("/net/udp/{id}/data"))
        .map_err(|e| format!("/net/udp/{id}/data: {e}"))
}

fn spawn_reader(mut data: File, tx: Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 52 + 512];
        loop {
            match data.read(&mut buf) {
                Ok(n) if n >= 52 + 208 => {
                    let frame = buf[52..52 + 208].to_vec();
                    if tx.send(frame).is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
}


fn open_udp_sender(target: &str) -> Result<File, String> {
    let mut clone = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/net/udp/clone")
        .map_err(|e| format!("/net/udp/clone: {e}"))?;
    let mut id = String::new();
    clone.read_to_string(&mut id).map_err(|e| format!("clone: {e}"))?;
    let id = id.trim();
    let ctl_path = format!("/net/udp/{id}/ctl");
    let mut ctl =
        OpenOptions::new().write(true).open(&ctl_path).map_err(|e| format!("{ctl_path}: {e}"))?;
    ctl.write_all(format!("connect {target}\n").as_bytes())
        .map_err(|e| format!("connect {target}: {e}"))?;
    let _ = ctl.write_all(b"ttl 2\n");
    drop(ctl);
    OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{id}/data"))
        .map_err(|e| format!("/net/udp/{id}/data: {e}"))
}

fn relay(wire: &[u8; 208]) {
    for target in ["ff02::9:9!9999", "239.9.9.9!9999", "ff05::9:9!9999"] {
        if let Ok(mut sender) = open_udp_sender(target) {
            let _ = sender.write_all(wire);
        }
    }
}
