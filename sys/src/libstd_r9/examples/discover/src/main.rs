//! `discover` — the mesh discovery listener and `/srv` + `/n/dom`
//! projector.
//!
//! The pure core lives in `lib.rs`; this shell owns the `#I` UDP
//! conversations, canonical segmented Noise dials through factotum, the
//! live CRL refresh, and `/dev/mnt/ctl`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, CrlState, Domain, IssuerId, KeyId, ParsedCredential, RootPin, VerifiedCrl,
};
use crypto::mac::blake3_hash;
use discover::{
    extract_udp_frame, hex16, parse_linkgen, parse_selftab, status_path, Action, Auth, Discovery,
    Endpoint, LocalIdentity, PeerKey, Policy, Verifier, DISCOVERY_PORT, FACTOTUM_RPC_READ_LEN,
    UDP_RECV_BUF_LEN,
};
use meshsession::segmented::{Exchange, Kind};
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Args {
    dom: String,
    mount_id: u32,
    port: u16,
    rpc: String,
    profile: String,
    unhealthy_after_sec: Option<u64>,
    dead_after_sec: Option<u64>,
}

fn usage() {
    eprintln!(
        "usage: discover [-d domain] [-m mount_id] [-p port] [-f factotum_rpc]\n\
         \x20                [-P profile] [--unhealthy-after seconds] [--dead-after seconds]"
    );
}

fn next_arg<'a>(raw: &'a [String], i: usize, flag: &str) -> Result<&'a str, String> {
    raw.get(i + 1).map(String::as_str).ok_or_else(|| format!("{flag}: missing value"))
}

fn parse_number(text: &str) -> Result<u64, String> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{text}: not a number")),
        None => text.parse().map_err(|_| format!("{text}: not a number")),
    }
}

fn valid_domain(dom: &str) -> bool {
    !dom.is_empty()
        && dom != "."
        && dom != ".."
        && !dom.bytes().any(|b| {
            b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'/' | b'\'' | b'"')
        })
}

fn valid_profile(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let mut dom = "mesh".to_string();
    let mut mount_id = 1u32;
    let mut port = DISCOVERY_PORT;
    let mut rpc = RPC.to_string();
    let mut profile = "discover".to_string();
    let mut unhealthy_after_sec = None;
    let mut dead_after_sec = None;
    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        match flag {
            "-d" => {
                let value = next_arg(raw, i, flag)?;
                if !valid_domain(value) {
                    return Err(format!("-d {value:?}: invalid domain"));
                }
                dom = value.to_string();
                i += 2;
            }
            "-m" => {
                let value = parse_number(next_arg(raw, i, flag)?)?;
                mount_id = u32::try_from(value)
                    .map_err(|_| format!("-m {value}: mount_id out of range"))?;
                i += 2;
            }
            "-p" => {
                let value = parse_number(next_arg(raw, i, flag)?)?;
                port = u16::try_from(value).map_err(|_| format!("-p {value}: port out of range"))?;
                i += 2;
            }
            "-f" => {
                rpc = next_arg(raw, i, flag)?.to_string();
                i += 2;
            }
            "-P" | "--profile" => {
                let value = next_arg(raw, i, flag)?;
                if !valid_profile(value) {
                    return Err(format!("{flag} {value:?}: invalid profile"));
                }
                profile = value.to_string();
                i += 2;
            }
            "--unhealthy-after" => {
                let value = next_arg(raw, i, flag)?;
                let secs = value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag} {value}: not seconds"))?;
                if secs == 0 {
                    return Err(format!("{flag}: must be nonzero"));
                }
                unhealthy_after_sec = Some(secs);
                i += 2;
            }
            "--dead-after" => {
                let value = next_arg(raw, i, flag)?;
                let secs = value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag} {value}: not seconds"))?;
                if secs == 0 {
                    return Err(format!("{flag}: must be nonzero"));
                }
                dead_after_sec = Some(secs);
                i += 2;
            }
            _ if flag.starts_with("--unhealthy-after=") => {
                let value = &flag["--unhealthy-after=".len()..];
                let secs = value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag}: not seconds"))?;
                if secs == 0 {
                    return Err(format!("{flag}: must be nonzero"));
                }
                unhealthy_after_sec = Some(secs);
                i += 1;
            }
            _ if flag.starts_with("--dead-after=") => {
                let value = &flag["--dead-after=".len()..];
                let secs = value
                    .parse::<u64>()
                    .map_err(|_| format!("{flag}: not seconds"))?;
                if secs == 0 {
                    return Err(format!("{flag}: must be nonzero"));
                }
                dead_after_sec = Some(secs);
                i += 1;
            }
            _ if flag.starts_with("--profile=") => {
                let value = &flag["--profile=".len()..];
                if !valid_profile(value) {
                    return Err(format!("--profile {value:?}: invalid profile"));
                }
                profile = value.to_string();
                i += 1;
            }
            "-g" | "-s" | "--serial-mask" | "--group-mask" | "--groups-mask" | "--req_group"
            | "--req-group" | "--groups" => {
                return Err(format!(
                    "{flag}: removed; discover derives node/domain/groups from the verified credential"
                ));
            }
            "-?" | "--help" => {
                usage();
                return Err("help requested".to_string());
            }
            _ => return Err(format!("{flag}: unknown option")),
        }
    }
    if !valid_domain(&dom) {
        return Err(format!("-d {dom:?}: invalid domain"));
    }
    if let (Some(unhealthy), Some(dead)) = (unhealthy_after_sec, dead_after_sec)
        && dead <= unhealthy
    {
        return Err("--dead-after must be greater than --unhealthy-after".to_string());
    }
    Ok(Args { dom, mount_id, port, rpc, profile, unhealthy_after_sec, dead_after_sec })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
}

fn now_unix() -> u64 {
    now_ms() / 1000
}

fn read_ctl(path: &str) -> String {
    match File::open(path).and_then(beacon::read_ctl_rows) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("discover: {path}: {e}");
            String::new()
        }
    }
}

fn read_linkgen() -> u64 {
    IFSTATS
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .as_deref()
        .and_then(parse_linkgen)
        .unwrap_or(0)
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2)
        || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
    {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = unhex(text)?;
    (bytes.len() == 32).then(|| bytes.try_into().ok()).flatten()
}

fn attr_field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
}

fn root_pin_from_ctl(ctl: &str, dom: &str) -> Option<(RootPin, u16)> {
    ctl.lines().find_map(|line| {
        if attr_field(line, "proto") != Some("mesh_ca") || attr_field(line, "dom") != Some(dom) {
            return None;
        }
        let issuer: IssuerId = attr_field(line, "issuer")?.parse().ok()?;
        let kid: KeyId = attr_field(line, "kid")?.parse().ok()?;
        let ed25519_pub = hex32(attr_field(line, "pub")?)?;
        if ed25519_pub == [0; 32] {
            return None;
        }
        let epoch = attr_field(line, "epoch").and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
        Some((
            RootPin {
                domain: Domain::from_name(dom),
                key: AuthorityKey { issuer_id: issuer, kid, ed25519_pub },
            },
            epoch,
        ))
    })
}

fn crl_path_from_ctl(ctl: &str, dom: &str) -> Option<String> {
    ctl.lines().find_map(|line| {
        if attr_field(line, "proto") != Some("mesh_crl") || attr_field(line, "dom") != Some(dom) {
            return None;
        }
        attr_field(line, "path").map(str::to_string)
    })
}

fn credential_matches_domain(bytes: &[u8], domain: Domain) -> bool {
    ParsedCredential::from_bytes(bytes)
        .ok()
        .is_some_and(|credential| credential.leaf().fields.reference.domain == domain)
}

/// Resolve the local canonical credential from factotum ctl (full `cred=`
/// hex) or the digest-named runtime peer companion (`/n/dom/<dom>/peers`).
fn load_local_credential(dom: &str, ctl: &str) -> Option<Vec<u8>> {
    let domain = Domain::from_name(dom);
    let want_dom = format!("dom={dom}");
    let mut digest = None;
    let mut full_credential: Option<(bool, Vec<u8>)> = None;
    for line in ctl.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if !fields.contains(&"proto=mesh_id")
            || !fields.contains(&want_dom.as_str())
            || fields.iter().any(|f| f.starts_with("disabled="))
        {
            continue;
        }
        let Some(cred) = fields.iter().find_map(|f| f.strip_prefix("cred=")) else {
            continue;
        };
        if let Some(bytes) = unhex(cred)
            && bytes.starts_with(b"R9CRED\0\0")
            && credential_matches_domain(&bytes, domain)
        {
            let server = fields.contains(&"role=server");
            if full_credential.as_ref().is_none_or(|(existing, _)| !*existing && server) {
                full_credential = Some((server, bytes));
            }
            continue;
        }
        if cred.len() == 64 && cred.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            digest = Some(cred.to_string());
        }
    }
    if let Some((_, bytes)) = full_credential {
        return Some(bytes);
    }
    let digest = digest?;
    let peers = format!("/n/dom/{dom}/peers");
    for entry in fs::read_dir(peers).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("cred") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let actual: String = blake3_hash(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if actual == digest && credential_matches_domain(&bytes, domain) {
            return Some(bytes);
        }
    }
    None
}

fn published_unix(path: &str, fallback: u64) -> u64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(fallback)
}

struct CrlWatch {
    path: String,
    pin: RootPin,
    last_digest: [u8; 32],
    last_published: u64,
}

impl CrlWatch {
    fn refresh(
        &mut self,
        discovery: &mut Discovery,
        now_unix: u64,
    ) -> Result<Option<Vec<Action>>, String> {
        let raw = fs::read(&self.path).map_err(|e| format!("{}: {e}", self.path))?;
        let published = published_unix(&self.path, now_unix);
        let digest = blake3_hash(&raw);
        if digest == self.last_digest && published == self.last_published {
            return Ok(None);
        }
        let actions = discovery.reload_crl_bytes(&raw, &self.pin, published, now_unix)?;
        self.last_digest = digest;
        self.last_published = published;
        Ok(Some(actions))
    }
}

fn with_overrides(
    mut policy: Policy,
    unhealthy_after_sec: Option<u64>,
    dead_after_sec: Option<u64>,
) -> Policy {
    if let Some(secs) = unhealthy_after_sec {
        policy.unhealthy_ms = secs.saturating_mul(1000);
    }
    if let Some(secs) = dead_after_sec {
        policy.dead_ms = secs.saturating_mul(1000);
    }
    policy
}

fn load_local_policy(
    dom: &str,
    ctl: &str,
    meshscale: u32,
    unhealthy_after_sec: Option<u64>,
    dead_after_sec: Option<u64>,
) -> (Policy, Option<CrlWatch>) {
    let now = now_unix();
    let Some((pin, epoch_floor)) = root_pin_from_ctl(ctl, dom) else {
        eprintln!("discover: no canonical mesh_ca pin for dom {dom}; local groups empty");
        return (
            with_overrides(
                Policy::without_credential(dom, meshscale),
                unhealthy_after_sec,
                dead_after_sec,
            ),
            None,
        );
    };
    let path = crl_path_from_ctl(ctl, dom).unwrap_or_else(|| format!("/n/dom/{dom}/revoked.roar"));
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) => {
            eprintln!("discover: {path}: {e}; local groups empty, CRL refresh disabled");
            return (
                with_overrides(
                    Policy::without_credential(dom, meshscale),
                    unhealthy_after_sec,
                    dead_after_sec,
                ),
                None,
            );
        }
    };
    let published = published_unix(&path, now);
    let state = match VerifiedCrl::verify(&raw, &pin, published) {
        Ok(verified) => CrlState::restore(verified),
        Err(e) => {
            eprintln!("discover: {path}: CRL refused: {e:?}; local groups empty");
            return (
                with_overrides(
                    Policy::without_credential(dom, meshscale),
                    unhealthy_after_sec,
                    dead_after_sec,
                ),
                None,
            );
        }
    };
    let watch = CrlWatch {
        path,
        pin,
        last_digest: [0; 32],
        last_published: 0,
    };
    let identity = match load_local_credential(dom, ctl) {
        Some(bytes) => LocalIdentity::verify(&bytes, &pin, &state, epoch_floor, now),
        None => Err("no canonical local credential in ctl or /n/dom peers".to_string()),
    };
    let policy = match identity {
        Ok(identity) => Policy::from_identity(dom, &identity, meshscale),
        Err(e) => {
            eprintln!("discover: local credential unavailable: {e}; local groups empty");
            Policy::without_credential(dom, meshscale)
        }
    };
    (
        with_overrides(policy, unhealthy_after_sec, dead_after_sec),
        Some(watch),
    )
}

fn sync_peer_credentials(discovery: &mut Discovery, dom: &str, ctl: &str) {
    let domain = Domain::from_name(dom);
    for line in ctl.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let peer = fields.contains(&"proto=mesh_peer") || fields.contains(&"proto=mesh_id");
        if !peer
            || !fields.contains(&format!("dom={dom}").as_str())
            || fields.iter().any(|f| f.starts_with("disabled="))
        {
            continue;
        }
        if let Some(raw) = fields.iter().find_map(|f| f.strip_prefix("cred=")).and_then(unhex)
            && raw.starts_with(b"R9CRED\0\0")
            && credential_matches_domain(&raw, domain)
        {
            let _ = discovery.insert_credential(&raw);
        }
    }
    let peers = format!("/n/dom/{dom}/peers");
    if let Ok(entries) = fs::read_dir(peers) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("cred") {
                continue;
            }
            if let Ok(raw) = fs::read(&path)
                && credential_matches_domain(&raw, domain)
            {
                let _ = discovery.insert_credential(&raw);
            }
        }
    }
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-?" || a == "--help") {
        usage();
        return Ok(());
    }
    let args = parse_args(&raw)?;
    let meshscale = beacon::parse_meshscale(fs::read_to_string("/env/meshscale").ok().as_deref());
    let ctl = read_ctl(CTL);
    let (policy, crl_watch) = load_local_policy(
        &args.dom,
        &ctl,
        meshscale,
        args.unhealthy_after_sec,
        args.dead_after_sec,
    );
    let local_node = policy.local_node;
    let group_count = policy.local_groups.len();
    let mut discovery = Discovery::new(policy);
    discovery.set_mount_id(args.mount_id);
    sync_peer_credentials(&mut discovery, &args.dom, &ctl);
    println!(
        "discover: node={} dom={} groups={} meshscale={} unhealthy={}ms dead={}ms profile={}",
        hex16(&local_node),
        args.dom,
        group_count,
        meshscale,
        discovery.policy().unhealthy_ms,
        discovery.policy().dead_ms,
        args.profile,
    );

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    open_listeners(args.port, &tx)?;
    let mut shell = Shell {
        discovery,
        verifier: FactotumVerifier { rpc: args.rpc.clone(), dom: args.dom.clone() },
        profile: args.profile.clone(),
        channels: BTreeMap::new(),
        grants: BTreeMap::new(),
    };
    let mut crl_watch = crl_watch;
    let mut next_eval = 0u64;
    let mut last_crl_check = 0u64;
    let mut last_linkgen = read_linkgen();
    loop {
        while let Ok(frame) = rx.try_recv() {
            let now = now_ms();
            sync_peer_credentials(&mut shell.discovery, &args.dom, &read_ctl(CTL));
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
        if now.saturating_sub(last_crl_check) >= 1_000 {
            last_crl_check = now;
            if let Some(watch) = &mut crl_watch {
                let actions = match watch.refresh(&mut shell.discovery, now / 1000) {
                    Ok(actions) => actions,
                    Err(e) => {
                        eprintln!("discover: crl refresh: {e}");
                        None
                    }
                };
                if let Some(actions) = actions {
                    shell.apply(actions, now);
                }
            }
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

struct FactotumVerifier {
    rpc: String,
    dom: String,
}

impl Verifier for FactotumVerifier {
    fn verify(&mut self, frame: &[u8]) -> Auth {
        let Ok(mut rpc) = OpenOptions::new().read(true).write(true).open(&self.rpc) else {
            return Auth::Bad;
        };
        if rpc.write_all(beacon::rpc_start_verify(&self.dom).as_bytes()).is_err() {
            return Auth::Bad;
        }
        let mut buf = [0u8; FACTOTUM_RPC_READ_LEN];
        let n = match rpc.read(&mut buf) {
            Ok(n) => n,
            Err(_) => return Auth::Bad,
        };
        if !discover::rpc_reply_ok(&buf[..n]) {
            return Auth::Bad;
        }
        let line = beacon::rpc_write_line(frame);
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
    profile: String,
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
                Action::Dial {
                    key,
                    srv_name,
                    project_path,
                    endpoint,
                    leaf,
                    parent,
                    credential_digest,
                } => {
                    println!(
                        "discover: beacon node={} class={} instance={} endpoint={} issuer={} serial={} cred={}",
                        hex16(&key.node_id),
                        key.class,
                        key.instance,
                        endpoint.dial_text().unwrap_or_default(),
                        hex16(leaf.issuer_id.as_bytes()),
                        leaf.serial.get(),
                        discover::hex_bytes(&credential_digest),
                    );
                    if let Some(parent) = parent {
                        println!(
                            "discover: parent node={} issuer={} serial={}",
                            hex16(&key.node_id),
                            hex16(parent.issuer_id.as_bytes()),
                            parent.serial.get(),
                        );
                    }
                    match dial_authenticate(&self.verifier.rpc, &self.profile, &key, &endpoint) {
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
                Action::Relay { wire, hop_left } => {
                    println!("discover: relay hop_left={hop_left}");
                    relay(&wire);
                }
                Action::RelayOverlay { datagram, hop_left, .. } => {
                    println!("discover: relay overlay hop_left={hop_left} bytes={}", datagram.len());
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
    profile: &str,
    key: &PeerKey,
    endpoint: &Endpoint,
) -> Result<(File, [u8; 32]), String> {
    let mut data = open_tcp(endpoint)?;
    let token = canonical_noise_dial(rpc, profile, &key.node_id, &mut data)?;
    Ok((data, token))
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

fn canonical_noise_dial(
    rpc_path: &str,
    profile: &str,
    expected_node: &[u8; 16],
    data: &mut File,
) -> Result<[u8; 32], String> {
    let rversion = nine_rpc(
        data,
        Msg::Tversion { tag: NOTAG, msize: MSIZE, version: VERSION_AEAD.to_vec() },
        "version",
    )?;
    let Msg::Rversion { msize, version, .. } = rversion else {
        return Err(format!("noise: the version reply is not an Rversion: {rversion:?}"));
    };
    if version != VERSION_AEAD {
        return Err(format!("noise: the server answered {}", String::from_utf8_lossy(&version)));
    }
    let user = meshsession::local_user();
    meshsession::segmented::validate_user(&user).map_err(|e| format!("noise: local user: {e}"))?;
    let rauth = nine_rpc(
        data,
        Msg::Tauth { tag: 1, afid: AFID, uname: user.into_bytes(), aname: Vec::new() },
        "auth",
    )?;
    if !matches!(rauth, Msg::Rauth { .. }) {
        return Err(format!("noise: the auth reply is not an Rauth: {rauth:?}"));
    }
    let rpc_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(rpc_path)
        .map_err(|e| format!("{rpc_path}: {e}"))?;
    let rpc = meshsession::line_rpc(meshsession::FileRpc::new(rpc_file), 4096)?;
    let params = meshsession::segmented::terminal::profile(profile)?;
    let (pending, msg1) = rpc.client(&params)?;
    let stop = AtomicBool::new(false);
    let mut transcript = crypto::mac::Blake3::new();
    let msg2 = Exchange::new(data, Instant::now() + Duration::from_secs(60), &stop)
        .auth_client(AFID, msize, &mut transcript, &msg1)?;
    let done = pending.finish(&msg2)?;
    done.expect(Kind::ClientDone).map_err(str::to_string)?;
    if done.len() != crypto::noise_ik::CLIENT_DONE_LEN {
        return Err(format!("noise: ClientDone is {} bytes", done.len()));
    }
    let mut token = [0u8; 32];
    token.copy_from_slice(&done[32..64]);
    let peer: [u8; 16] = done[64..80].try_into().expect("16 bytes");
    if token == [0u8; 32] || done[..32] == [0; 32] || peer != *expected_node {
        return Err("noise: protected client result does not bind the expected peer".to_string());
    }
    Ok(token)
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
        let mut buf = [0u8; UDP_RECV_BUF_LEN];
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

fn relay(wire: &[u8]) {
    for target in ["ff02::9:9!9999", "239.9.9.9!9999", "ff05::9:9!9999"] {
        if let Ok(mut sender) = open_udp_sender(target) {
            let _ = sender.write_all(wire);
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
    fn decode_reply_requires_exact_rread_data() {
        let reply = Msg::Rread { tag: 3, data: vec![0; 112] };
        let mut frame = reply.to_vec().unwrap();
        assert_eq!(decode_reply(&frame), Ok(reply));
        frame.resize(7 + 4 + 4096, 0);
        assert!(decode_reply(&frame).is_err());
        frame[..4].copy_from_slice(&(7 + 4 + 4096u32).to_le_bytes());
        assert!(decode_reply(&frame).is_err());
        let mut overflow = Vec::new();
        overflow.extend_from_slice(&11u32.to_le_bytes());
        overflow.push(117);
        overflow.extend_from_slice(&3u16.to_le_bytes());
        overflow.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_reply(&overflow).is_err());
    }

    #[test]
    fn cli_rejects_masks_narrow_serials_and_old_options() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for bad in [
            s(&["-d", "../evil"]),
            s(&["-d", "lab role=admin"]),
            s(&["-p", "70000"]),
            s(&["-g", "0x4"]),
            s(&["-s", "101"]),
            s(&["--serial-mask", "4"]),
            s(&["--group-mask", "4"]),
            s(&["--groups-mask", "4"]),
            s(&["--req_group", "4"]),
            s(&["--groups", "4"]),
            s(&["--unhealthy-after", "0"]),
            s(&["--unhealthy-after", "30", "--dead-after", "30"]),
            s(&["--profile", "../x"]),
            s(&["--unknown"]),
        ] {
            assert!(parse_args(&bad).is_err(), "must reject {bad:?}");
        }
        let args = parse_args(&s(&[
            "-d", "lab.r9", "-m", "2", "-p", "9998", "-P", "discover",
            "--unhealthy-after", "30", "--dead-after", "330",
        ]))
        .unwrap();
        assert_eq!(args.dom, "lab.r9");
        assert_eq!(args.mount_id, 2);
        assert_eq!(args.port, 9998);
        assert_eq!(args.profile, "discover");
        assert_eq!(args.unhealthy_after_sec, Some(30));
        assert_eq!(args.dead_after_sec, Some(330));
        let eq = parse_args(&s(&[
            "--profile=client", "--unhealthy-after=10", "--dead-after=20",
        ]))
        .unwrap();
        assert_eq!(eq.profile, "client");
        assert_eq!((eq.unhealthy_after_sec, eq.dead_after_sec), (Some(10), Some(20)));
    }

    #[test]
    fn ctl_pin_and_credential_helpers_use_canonical_records_only() {
        let ctl = "key proto=mesh_ca dom=lab.r9 kid=1 epoch=2 pub=4242424242424242424242424242424242424242424242424242424242424242 issuer=44444444444444444444444444444444\nkey proto=mesh_crl dom=lab.r9 path=/n/dom/lab.r9/revoked.roar\n";
        let (pin, epoch) = root_pin_from_ctl(ctl, "lab.r9").unwrap();
        assert_eq!(epoch, 2);
        assert_eq!(pin.key.issuer_id.as_bytes(), &[0x44; 16]);
        assert_eq!(pin.key.ed25519_pub, [0x42; 32]);
        assert_eq!(
            crl_path_from_ctl(ctl, "lab.r9").as_deref(),
            Some("/n/dom/lab.r9/revoked.roar")
        );
        assert!(root_pin_from_ctl("key proto=mesh_ca dom=lab.r9 pub=00 issuer=44444444444444444444444444444444 kid=1\n", "lab.r9").is_none());
        let old = "key proto=mesh_id dom=lab.r9 cert=abab !priv?\n";
        assert_eq!(load_local_credential("lab.r9", old), None);
    }
}
