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

use beacon::{certified_identity_from_ctl, hex16};
use discover::{
    encode_relay_datagram, parse_linkgen, parse_selftab, parse_selftab_all, status_path, Action,
    Auth, Discovery, Endpoint, PeerKey, Policy, Verifier, DISCOVERY_PORT,
};
use r9_9p::{read_message, write_message, Msg, NOTAG};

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
    let dom = arg(raw, "-d").unwrap_or("mesh").to_string();
    if dom.is_empty()
        || dom == "."
        || dom == ".."
        || dom.bytes().any(|b| {
            b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'/' | b'\'' | b'"')
        })
    {
        return Err(format!("-d {dom:?}: invalid domain"));
    }
    let mount_raw = arg(raw, "-m").map(parse_number).transpose()?.unwrap_or(1);
    let mount_id =
        u32::try_from(mount_raw).map_err(|_| format!("-m {mount_raw}: mount_id out of range"))?;
    let port_raw = arg(raw, "-p")
        .map(parse_number)
        .transpose()?
        .unwrap_or(u64::from(DISCOVERY_PORT));
    let port = u16::try_from(port_raw).map_err(|_| format!("-p {port_raw}: port out of range"))?;
    Ok(Args {
        dom,
        mount_id,
        groups: arg(raw, "-g").map(parse_number).transpose()?.unwrap_or(0),
        port,
        rpc: arg(raw, "-f").unwrap_or(RPC).to_string(),
    })
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&raw)?;
    let meshscale = beacon::parse_meshscale(fs::read_to_string("/env/meshscale").ok().as_deref());
    let ctl = read_ctl(CTL);
    let (local_node, local_serial) = certified_identity_from_ctl(&args.dom, &ctl)
        .ok_or_else(|| format!("no certified mesh_id for dom {} in {CTL}", args.dom))?;
    let policy = Policy::new(&args.dom, local_node, args.groups, meshscale);
    let mut discovery = Discovery::new(policy);
    discovery.set_mount_id(args.mount_id);
    println!(
        "discover: node={} dom={} serial={} groups=0x{:x} meshscale={} unhealthy={}ms dead={}ms",
        hex16(&local_node),
        args.dom,
        local_serial,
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
            let before = shell.discovery.relay_counters();
            let actions = {
                let Shell { discovery, verifier, .. } = &mut shell;
                discovery.on_datagram(&frame, now, verifier)
            };
            let after = shell.discovery.relay_counters();
            let drop_peer = shell.discovery.last_drop_peer();
            let peer_text = drop_peer
                .map(|(node, nonce)| format!(" peer={} nonce={nonce}", hex16(&node)))
                .unwrap_or_default();
            if after.duplicate > before.duplicate {
                println!(
                    "discover: drop reason=duplicate node={}{} count={}",
                    hex16(&local_node),
                    peer_text,
                    after.duplicate
                );
            }
            if after.hop_limit > before.hop_limit {
                println!(
                    "discover: drop reason=hop_limit node={}{} count={}",
                    hex16(&local_node),
                    peer_text,
                    after.hop_limit
                );
            }
            if after.malformed_shim > before.malformed_shim {
                println!(
                    "discover: drop reason=malformed_shim node={}{} count={}",
                    hex16(&local_node),
                    peer_text,
                    after.malformed_shim
                );
            }
            if after.replay > before.replay {
                println!(
                    "discover: drop reason=replay node={}{} count={}",
                    hex16(&local_node),
                    peer_text,
                    after.replay
                );
            }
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
    match fs::File::open(path).and_then(beacon::read_ctl_rows) {
        Ok(text) => text,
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
        let mut buf = [0u8; discover::FACTOTUM_RPC_READ_LEN];
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        if !discover::rpc_reply_ok(&buf[..n]) {
            return Auth::Bad;
        }
        let mut line = Vec::with_capacity(6 + frame.len());
        line.extend_from_slice(b"write ");
        line.extend_from_slice(frame);
        if rpc.write_all(&line).is_err() {
            return Auth::Bad;
        }
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        if !discover::rpc_reply_ok(&buf[..n]) {
            return Auth::Bad;
        }
        if rpc.write_all(b"read").is_err() {
            return Auth::Bad;
        }
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        discover::rpc_auth_reply(&buf[..n])
    }
}

struct Shell {
    discovery: Discovery,
    verifier: FactotumVerifier,
    channels: BTreeMap<PeerKey, File>,
    grants: BTreeMap<PeerKey, [u8; 32]>,
}

impl Drop for Shell {
    fn drop(&mut self) {
        for grant in self.grants.values_mut() {
            grant.fill(0);
            core::hint::black_box(&*grant);
        }
    }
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
                Action::Status { srv_name, path, text } => {
                    let word = text.split_whitespace().next().unwrap_or("unknown");
                    println!("discover: status {srv_name} {word}");
                    if let Some(parent) = Path::new(&path).parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if let Err(e) = fs::write(&path, text) {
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
                    println!("discover: pruned srv {srv_name}");
                }
                Action::PruneProject { path } => {
                    let _ = fs::remove_file(&path);
                    let _ = fs::remove_file(status_path(&path));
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
                Action::Relay {
                    wire,
                    src_node,
                    dst_node,
                    path_epoch,
                    lane,
                    hop_left,
                } => {
                    let datagram = encode_relay_datagram(
                        src_node,
                        dst_node,
                        path_epoch,
                        lane,
                        hop_left,
                        &wire,
                    );
                    let (origin, nonce) = match beacon::MeshBeaconV1::decode_wire(&wire) {
                        Ok(b) => (hex16(&b.node_id), b.nonce),
                        Err(_) => ("bad".to_string(), 0),
                    };
                    println!(
                        "discover: relay node={} nonce={} src={} dst={} lane={} hop_left={} bytes={} body_hop={}",
                        origin,
                        nonce,
                        hex16(&src_node),
                        hex16(&dst_node),
                        lane,
                        hop_left,
                        datagram.len(),
                        wire[94]
                    );
                    relay(&datagram);
                }
                Action::CloseChannel { node_id } => {
                    let before = self.channels.len();
                    self.channels.retain(|k, _| k.node_id != node_id);
                    if self.channels.len() < before {
                        println!("discover: closed channel node={}", hex16(&node_id));
                    }
                }
                Action::ZeroizeGrants { node_id } => {
                    for (key, grant) in self.grants.iter_mut() {
                        if key.node_id == node_id {
                            grant.fill(0);
                            core::hint::black_box(&*grant);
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

const MSIZE: u32 = 8192;
const VERSION_AEAD: &[u8] = b"9P2000.aead";
const AFID: u32 = 7;

/// One plain 9P bootstrap round: the server's cleartext half runs
/// `Tversion`/`Tauth`/`Twrite`/`Tread` before the sealed session starts
/// (`port/src/exportfs.rs`), exactly as the kernel's `finish_mount_noise`.
fn nine_rpc<S: Read + Write>(stream: &mut S, request: Msg, step: &str) -> Result<Msg, String> {
    let bytes = request.to_vec().ok_or("9p encode")?;
    write_message(stream, &bytes).map_err(|e| format!("{step}: 9p write: {e}"))?;
    let reply = read_message(stream, MSIZE as usize)
        .map_err(|e| format!("{step}: 9p read: {e}"))?
        .ok_or_else(|| format!("{step}: 9p eof"))?;
    decode_reply(&reply).map_err(|e| format!("{step}: {e}"))
}

/// The version reply is `Rversion`, or an AEAD `Rversion` extended with an
/// epoch or feature-mask tail; normalize all three to plain `Rversion`.
fn decode_reply(reply: &[u8]) -> Result<Msg, String> {
    if let Some((msg, used)) = Msg::decode(reply)
        && used == reply.len()
    {
        return Ok(match msg {
            Msg::RversionEpoch { tag, msize, version, .. }
            | Msg::RversionFeature { tag, msize, version, .. } => {
                Msg::Rversion { tag, msize, version }
            }
            other => other,
        });
    }
    Err(format!("9p decode: {} bytes {:02x?}", reply.len(), &reply[..reply.len().min(16)]))
}

fn noise_client(rpc_path: &str, dom: &str, node_hex: &str, data: &mut File) -> Result<[u8; 32], String> {
    let mut rpc = OpenOptions::new()
        .read(true)
        .write(true)
        .open(rpc_path)
        .map_err(|e| format!("{rpc_path}: {e}"))?;
    let rversion = nine_rpc(
        data,
        Msg::Tversion { tag: NOTAG, msize: MSIZE, version: VERSION_AEAD.to_vec() },
        "version",
    )?;
    let Msg::Rversion { version, .. } = rversion else {
        return Err(format!("noise: the version reply is not an Rversion: {rversion:?}"));
    };
    if version != VERSION_AEAD {
        return Err(format!("noise: the server answered {}", String::from_utf8_lossy(&version)));
    }
    let rauth = nine_rpc(
        data,
        Msg::Tauth { tag: 1, afid: AFID, uname: b"none".to_vec(), aname: Vec::new() },
        "auth",
    )?;
    if !matches!(rauth, Msg::Rauth { .. }) {
        return Err(format!("noise: the auth reply is not an Rauth: {rauth:?}"));
    }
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
    let rwrite = nine_rpc(
        data,
        Msg::Twrite { tag: 2, fid: AFID, offset: 0, data: msg[9..].to_vec() },
        "msg1",
    )?;
    if !matches!(rwrite, Msg::Rwrite { .. }) {
        return Err(format!("noise: Message 1 was not accepted: {rwrite:?}"));
    }
    let rread =
        nine_rpc(data, Msg::Tread { tag: 3, fid: AFID, offset: 0, count: 65536 }, "msg2")?;
    let Msg::Rread { data: msg2, .. } = rread else {
        return Err(format!("noise: the exchange reply is not an Rread: {rread:?}"));
    };
    if msg2.len() != 112 {
        return Err(format!("noise: Message 2 is {} bytes, want 112", msg2.len()));
    }
    let mut line = Vec::with_capacity(6 + msg2.len());
    line.extend_from_slice(b"write ");
    line.extend_from_slice(&msg2);
    rpc.write_all(&line).map_err(|e| format!("noise write: {e}"))?;
    let ok = read_reply(&mut rpc, 16)?;
    if ok != b"ok" {
        return Err(format!("noise: Message 2 was refused: {}", String::from_utf8_lossy(&ok)));
    }
    rpc.write_all(b"read").map_err(|e| format!("noise read cmd: {e}"))?;
    let mut done = read_reply(&mut rpc, 3 + 5 + 80)?;
    if !done.starts_with(b"ok done ") || done.len() != 3 + 5 + 80 {
        let msg = format!("noise: done was refused: {}", String::from_utf8_lossy(&done));
        done.fill(0);
        core::hint::black_box(&done);
        return Err(msg);
    }
    let mut cap = [0u8; 32];
    cap.copy_from_slice(&done[8 + 32..8 + 64]);
    done.fill(0);
    core::hint::black_box(&done);
    Ok(cap)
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
    let mut last = "no /dev/mnt/ctl".to_string();
    for path in MNT_CTL {
        match OpenOptions::new().write(true).open(path) {
            Ok(mut ctl) => {
                return ctl
                    .write_all(format!("{text}\n").as_bytes())
                    .map_err(|e| format!("{path}: {e}"));
            }
            Err(e) => last = format!("{path}: {e}"),
        }
    }
    Err(last)
}

fn open_listeners(port: u16, tx: &Sender<Vec<u8>>) -> Result<(), String> {
    let selftab = fs::read_to_string(SELFTAB).unwrap_or_default();
    let ips = parse_selftab_all(&selftab);
    let mut opened = 0usize;
    for ip in ips {
        let group = if ip.is_ipv6() { "ff02::9:9" } else { "239.9.9.9" };
        if let Ok(listener) = open_listener(Some(ip), port, group, Some(ip)) {
            spawn_reader(listener, tx.clone());
            opened += 1;
        }
    }
    if opened == 0 {
        let (v4, v6) = parse_selftab(&selftab);
        for (ip, group) in [(v4, "239.9.9.9"), (v6, "ff02::9:9")] {
            if let Some(ip) = ip
                && let Ok(listener) = open_listener(Some(ip), port, group, Some(ip))
            {
                spawn_reader(listener, tx.clone());
                opened += 1;
            }
        }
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

fn iface_index_from_status(ip: IpAddr, status: &str) -> Option<usize> {
    let mut lines = status.lines();
    let device = lines
        .next()
        .and_then(|line| line.strip_prefix("device "))
        .and_then(|line| line.split_whitespace().next())?;
    let device_index = device.strip_prefix("ether")?.parse::<usize>().ok()?;
    let want = ip.to_string();
    lines
        .any(|line| line.split_whitespace().next() == Some(want.as_str()))
        .then_some(device_index)
}

fn local_iface_index(ip: IpAddr) -> Option<usize> {
    for index in 0..8 {
        let Ok(status) = fs::read_to_string(format!("/net/ipifc/{index}/status")) else {
            continue;
        };
        if let Some(device_index) = iface_index_from_status(ip, &status) {
            return Some(device_index);
        }
    }
    None
}

fn write_iproute(line: &str) {
    if let Ok(mut route) = OpenOptions::new().write(true).open("/net/iproute") {
        let _ = route.write_all(line.as_bytes());
    }
}

fn join_multicast(ctl: &mut File, ifc: IpAddr, group: &str) -> Result<(), String> {
    // devip's addmulti joins the multicast group on the route-selected
    // interface.  Scope a temporary group route/priority to the listener's
    // own NIC so multi-interface guests join every VLAN, not just ether0.
    let scoped = group
        .parse::<std::net::Ipv4Addr>()
        .ok()
        .and_then(|_| local_iface_index(ifc).map(|index| (group, index)));
    if let Some((group_ip, index)) = scoped {
        write_iproute(&format!("add {group_ip} 255.255.255.255 {group_ip} ether{index}\n"));
        write_iproute(&format!("prefer ether{index}\n"));
    }
    let line = format!("addmulti {ifc} {group}\n");
    let result = ctl.write_all(line.as_bytes()).map_err(|e| format!("addmulti {group}: {e}"));
    if scoped.is_some() {
        write_iproute("prefer\n");
    }
    result?;
    println!("discover: joined {group} on {ifc}");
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
    ctl.write_all(b"headers\n").map_err(|e| format!("headers: {e}"))?;
    let announce = match local {
        Some(IpAddr::V6(ip)) => format!("announce [{ip}]!{port}\n"),
        Some(ip) => format!("announce {ip}!{port}\n"),
        None => format!("announce {port}\n"),
    };
    ctl.write_all(announce.as_bytes()).map_err(|e| format!("announce: {e}"))?;
    if let Some(ifc) = ifc
        && let Err(e) = join_multicast(&mut ctl, ifc, group)
    {
        eprintln!("discover: addmulti {group}: {e}");
    }
    drop(ctl);
    OpenOptions::new()
        .read(true)
        .open(format!("/net/udp/{id}/data"))
        .map_err(|e| format!("/net/udp/{id}/data: {e}"))
}

const UDP_HEADER_LEN: usize = 52;
const RAW_BEACON_LEN: usize = 208;
const SHIMMED_BEACON_LEN: usize = 248;

/// Strip the 40-byte UDP pseudo-header plus the 12-byte protocol header read
/// in `headers` mode. Accept both the raw 208-byte beacon and the 248-byte
/// `RouteShim || MeshBeaconV1` relayed datagram.
fn extract_udp_frame(packet: &[u8]) -> Option<&[u8]> {
    let payload = packet.get(UDP_HEADER_LEN..)?;
    matches!(payload.len(), RAW_BEACON_LEN | SHIMMED_BEACON_LEN).then_some(payload)
}

const UDP_READ_BUF_LEN: usize = 2048;

fn spawn_reader(mut data: File, tx: Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; UDP_READ_BUF_LEN];
        loop {
            match data.read(&mut buf) {
                Ok(n) => {
                    if let Some(frame) = extract_udp_frame(&buf[..n])
                        && tx.send(frame.to_vec()).is_err()
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}


fn open_udp_sender(target: &str, local: Option<IpAddr>) -> Result<File, String> {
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
    let connect = match local {
        Some(ip) => format!("connect {target} {ip}!0\n"),
        None => format!("connect {target}\n"),
    };
    ctl.write_all(connect.as_bytes())
        .map_err(|e| format!("connect {target}: {e}"))?;
    let _ = ctl.write_all(b"ttl 2\n");
    drop(ctl);
    OpenOptions::new()
        .write(true)
        .open(format!("/net/udp/{id}/data"))
        .map_err(|e| format!("/net/udp/{id}/data: {e}"))
}

fn relay(datagram: &[u8]) {
    let selftab = fs::read_to_string(SELFTAB).unwrap_or_default();
    let locals = parse_selftab_all(&selftab);
    let locals: Vec<Option<IpAddr>> = if locals.is_empty() {
        vec![None]
    } else {
        locals.into_iter().map(Some).collect()
    };
    for local in locals {
        for target in ["239.9.9.9!9999", "ff02::9:9!9999", "ff05::9:9!9999"] {
            if let Ok(mut sender) = open_udp_sender(target, local) {
                let _ = sender.write_all(datagram);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Script {
        sent: Vec<u8>,
        reply: Vec<u8>,
        cursor: usize,
    }

    impl Write for Script {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.sent.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let rest = &self.reply[self.cursor..];
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            self.cursor += n;
            Ok(n)
        }
    }

    #[test]
    fn nine_rpc_frames_the_plain_aead_bootstrap() {
        let request = Msg::Tversion {
            tag: NOTAG,
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
        };
        let reply = Msg::Rversion {
            tag: NOTAG,
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
        };
        let mut stream = Script {
            sent: Vec::new(),
            reply: reply.to_vec().expect("the reply encodes"),
            cursor: 0,
        };
        let got = nine_rpc(&mut stream, request.clone(), "version")
            .expect("the exchange completes");
        assert_eq!(got, reply);
        assert_eq!(stream.sent, request.to_vec().expect("the request encodes"));
        assert_eq!(stream.sent[4], 100, "the first byte after the size is Tversion");
    }

    #[test]
    fn decode_reply_accepts_the_aead_rversion_epoch_and_feature_tails() {
        let epoch = Msg::RversionEpoch {
            tag: NOTAG,
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
            epoch: 1,
        };
        let frame = epoch.to_vec().expect("the epoch frame encodes");
        assert_eq!(Msg::decode(&frame), Some((epoch, frame.len())));
        assert_eq!(
            decode_reply(&frame),
            Ok(Msg::Rversion { tag: NOTAG, msize: MSIZE, version: VERSION_AEAD.to_vec() })
        );

        let feature = Msg::RversionFeature {
            tag: NOTAG,
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
            epoch: 1,
            feature_mask: 0x1f,
        };
        let frame = feature.to_vec().expect("the feature frame encodes");
        assert_eq!(decode_reply(&frame), Ok(Msg::Rversion {
            tag: NOTAG,
            msize: MSIZE,
            version: VERSION_AEAD.to_vec(),
        }));
    }

    #[test]
    fn udp_reader_preserves_raw_and_shimmed_datagrams() {
        let mut raw = vec![0u8; 52];
        raw.extend_from_slice(&[0xAA; 208]);
        assert_eq!(extract_udp_frame(&raw), Some(&raw[52..]));

        let mut shimmed = vec![0u8; 52];
        shimmed.extend_from_slice(&[0xBB; 40]);
        shimmed.extend_from_slice(&[0xCC; 208]);
        assert_eq!(extract_udp_frame(&shimmed), Some(&shimmed[52..]));

        let mut short = vec![0u8; 52];
        short.extend_from_slice(&[0u8; 207]);
        assert_eq!(extract_udp_frame(&short), None);
        let mut long = vec![0u8; 52];
        long.extend_from_slice(&[0u8; 249]);
        assert_eq!(extract_udp_frame(&long), None);
    }

    #[test]
    fn decode_reply_requires_exact_rread_data() {
        let reply = Msg::Rread { tag: 3, data: vec![0; 112] };
        let mut frame = reply.to_vec().unwrap();
        assert_eq!(decode_reply(&frame), Ok(reply));
        frame.resize(7 + 4 + 4096, 0);
        assert!(decode_reply(&frame).is_err());
        frame[..4].copy_from_slice(&(7 + 4 + 4096u32).to_le_bytes());
        assert!(decode_reply(&frame).is_err());

        // Oversized count = u32::MAX must return Err, never overflow 11 + count.
        let mut overflow = Vec::new();
        overflow.extend_from_slice(&11u32.to_le_bytes());
        overflow.push(117);
        overflow.extend_from_slice(&3u16.to_le_bytes());
        overflow.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_reply(&overflow).is_err());

        // CLI rejects path traversal / whitespace in domain and out-of-range ports.
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse_args(&s(&["-d", "../evil"])).is_err());
        assert!(parse_args(&s(&["-d", "lab role=admin"])).is_err());
        assert!(parse_args(&s(&["-p", "70000"])).is_err());
    }

    #[test]
    fn ipifc_status_maps_each_local_address_to_its_ether_device() {
        let status0 = "device ether0 maxtu 1514 sendra 0 recvra 0\n\
\t10.121.0.2                          255.255.255.0   10.121.0.2\n";
        let status1 = "device ether1 maxtu 1514 sendra 0 recvra 0\n\
\t10.122.0.2                          255.255.255.0   10.122.0.2\n\
\tfe80::5054:ff:fe09:2                64              fe80::1\n";
        let ip0: IpAddr = "10.121.0.2".parse().unwrap();
        let ip1: IpAddr = "10.122.0.2".parse().unwrap();
        let ip6: IpAddr = "fe80::5054:ff:fe09:2".parse().unwrap();
        assert_eq!(iface_index_from_status(ip0, status0), Some(0));
        assert_eq!(iface_index_from_status(ip1, status0), None);
        assert_eq!(iface_index_from_status(ip1, status1), Some(1));
        assert_eq!(iface_index_from_status(ip6, status1), Some(1));
        assert_eq!(iface_index_from_status(ip0, ""), None);
        assert_eq!(
            iface_index_from_status(ip0, "device  maxtu 0 sendra 0\n\n"),
            None
        );
    }
}
