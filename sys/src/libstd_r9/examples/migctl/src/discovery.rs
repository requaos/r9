//! `MeshBeaconV1` discovery, health gating, CRL filtering and target ranking.
//!
//! A peer is a descriptor file named by its 32-hex `NodeId` under
//! `/n/dom/<dom>/services/cpu/mig/`, plus an optional
//! `/srv/<node>_cpu_mig.status` whose first word is `healthy`, `unhealthy` or
//! `dead` and which may carry `latency_ms=<n>`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crypto::cert::RoaringSet;
use port::migration_wire::{PROC_SEC_NOSWAP, PROC_SEC_PRIVATE};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Health {
    Healthy,
    Unhealthy,
    Dead,
}

impl Health {
    pub const fn as_str(self) -> &'static str {
        match self {
            Health::Healthy => "healthy",
            Health::Unhealthy => "unhealthy",
            Health::Dead => "dead",
        }
    }

    pub const fn is_healthy(self) -> bool {
        matches!(self, Health::Healthy)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Peer {
    pub node_hex: String,
    pub arch: String,
    pub ram_free_mb: u64,
    pub groups_mask: u64,
    pub cert_serial: Option<u32>,
    pub health: Health,
    pub latency_ms: u32,
    pub venus: bool,
    pub vm: bool,
    /// The serial is on `revoked.roar`; never selectable.
    pub revoked: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectorPolicy {
    pub local_arch: String,
    pub required_groups: u64,
    pub min_ram_free_mb: u64,
    pub revoked_serials: BTreeSet<u32>,
}

impl SelectorPolicy {
    pub fn new(local_arch: impl Into<String>) -> Self {
        Self {
            local_arch: normalize_arch(&local_arch.into()),
            required_groups: 0,
            min_ram_free_mb: 0,
            revoked_serials: BTreeSet::new(),
        }
    }

    fn eligible(&self, peer: &Peer) -> bool {
        let crl_ok = if self.revoked_serials.is_empty() {
            true
        } else {
            peer.cert_serial.is_some_and(|serial| !self.revoked_serials.contains(&serial))
        };
        peer.arch == self.local_arch
            && peer.health.is_healthy()
            && !peer.revoked
            && crl_ok
            && peer.ram_free_mb >= self.min_ram_free_mb
            && peer.groups_mask & self.required_groups == self.required_groups
    }
}

fn normalize_arch(arch: &str) -> String {
    match arch.trim() {
        "x86-64" | "x86_64" => "x86_64".to_string(),
        "arm64" | "aarch64" => "aarch64".to_string(),
        other => other.to_string(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub sec_flags: u32,
    pub arch: Option<String>,
}

pub const fn is_migratable(sec_flags: u32) -> bool {
    sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) == 0
}

pub fn drain_candidates(processes: &[ProcessEntry], local_arch: &str) -> Vec<u32> {
    let local_arch = normalize_arch(local_arch);
    let mut pids: Vec<u32> = processes
        .iter()
        .filter(|proc| is_migratable(proc.sec_flags))
        .filter(|proc| proc.arch.as_deref().is_none_or(|a| normalize_arch(a) == local_arch))
        .map(|proc| proc.pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Parse one beacon descriptor: `arch=x86_64,ram_free_mb=1536,venus=1,vm=1`.
pub fn parse_descriptor(node_hex: &str, text: &str) -> Result<Peer, String> {
    let mut arch = None;
    let mut ram_free_mb = 0u64;
    let mut groups_mask = 0u64;
    let mut cert_serial = None;
    let mut venus = false;
    let mut vm = false;
    for token in text.split(|c: char| c.is_whitespace() || c == ',') {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "arch" => arch = Some(normalize_arch(value)),
            "ram_free_mb" | "ramfree" => ram_free_mb = parse_number(value)?,
            "req_group" | "groups" | "groups_mask" => groups_mask = parse_number(value)?,
            "serial" | "cert_serial" => {
                let raw = parse_number(value)?;
                let serial = u32::try_from(raw)
                    .map_err(|_| format!("beacon {node_hex}: cert_serial out of range: {value}"))?;
                cert_serial = Some(serial);
            }
            "venus" => venus = value == "1" || value.eq_ignore_ascii_case("true"),
            "vm" => vm = value == "1" || value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    let arch = arch.ok_or_else(|| format!("beacon {node_hex}: missing arch="))?;
    Ok(Peer {
        node_hex: node_hex.to_string(),
        arch,
        ram_free_mb,
        groups_mask,
        cert_serial,
        health: Health::Dead,
        latency_ms: 0,
        venus,
        vm,
        revoked: false,
    })
}

/// Parse `/srv/<node>_cpu_mig.status`: the health word first, then optional
/// `latency_ms=<n>`.
pub fn parse_status(text: &str) -> (Health, u32) {
    let mut health = Health::Dead;
    let mut latency = 0u32;
    for (i, token) in
        text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).enumerate()
    {
        if i == 0 {
            health = match token {
                "healthy" => Health::Healthy,
                "unhealthy" => Health::Unhealthy,
                _ => Health::Dead,
            };
            continue;
        }
        if let Some(value) = token
            .strip_prefix("latency_ms=")
            .or_else(|| token.strip_prefix("latency="))
            .or_else(|| token.strip_prefix("rtt_ms="))
            && let Ok(n) = value.parse::<u32>()
        {
            latency = n;
        }
    }
    (health, latency)
}

pub fn load_peers(
    discovery_root: &Path,
    status_dir: &Path,
    revoked_path: Option<&Path>,
) -> Result<Vec<Peer>, String> {
    let revoked = match revoked_path {
        Some(path) => read_revoked_serials(path)?,
        None => BTreeSet::new(),
    };
    let mut peers = Vec::new();
    let entries =
        fs::read_dir(discovery_root).map_err(|e| format!("{}: {e}", discovery_root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", discovery_root.display()))?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let node_hex = entry.file_name().to_string_lossy().into_owned();
        if node_hex.starts_with('.') {
            continue;
        }
        let text = fs::read_to_string(entry.path())
            .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        let Ok(mut peer) = parse_descriptor(&node_hex, &text) else {
            continue;
        };
        let status_path = status_dir.join(format!("{node_hex}_cpu_mig.status"));
        if let Ok(status) = fs::read_to_string(&status_path) {
            let (health, latency) = parse_status(&status);
            peer.health = health;
            peer.latency_ms = latency;
        }
        if peer.cert_serial.is_some_and(|serial| revoked.contains(&serial)) {
            peer.revoked = true;
        }
        peers.push(peer);
    }
    peers.sort_by(|a, b| a.node_hex.cmp(&b.node_hex));
    Ok(peers)
}

/// Read the serial bitmap body of `/n/dom/<dom>/revoked.roar`.
///
/// The file is `[SignedCrlHeader 144][serials Roaring][uids Roaring]`; a bare
/// serial bitmap is also accepted. This reader does not verify the header signature.
pub fn read_revoked_serials(path: &Path) -> Result<BTreeSet<u32>, String> {
    let raw = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if raw.is_empty() {
        return Ok(BTreeSet::new());
    }
    let body = if raw.len() >= 144 && raw[0..4] == *b"R9CR" {
        let len = u32::from_le_bytes([raw[40], raw[41], raw[42], raw[43]]) as usize;
        let end = 144usize
            .checked_add(len)
            .filter(|end| *end <= raw.len())
            .ok_or_else(|| format!("{}: truncated CRL body", path.display()))?;
        &raw[144..end]
    } else {
        &raw[..]
    };
    let set = RoaringSet::from_bytes(body)
        .map_err(|e| format!("{}: revoked.roar: {e:?}", path.display()))?;
    Ok(set.values().iter().copied().collect())
}

fn parse_number(text: &str) -> Result<u64, String> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("bad number {text}")),
        None => text.parse().map_err(|_| format!("bad number {text}")),
    }
}

/// Choose the healthy same-architecture peer with the most free RAM, then the
/// lowest latency, then the lexicographically smallest `NodeId`.
pub fn select_target<'a>(peers: &'a [Peer], policy: &SelectorPolicy) -> Option<&'a Peer> {
    let mut best: Option<&Peer> = None;
    for peer in peers.iter().filter(|peer| policy.eligible(peer)) {
        let better = match best {
            None => true,
            Some(current) => {
                peer.ram_free_mb > current.ram_free_mb
                    || (peer.ram_free_mb == current.ram_free_mb
                        && (peer.latency_ms < current.latency_ms
                            || (peer.latency_ms == current.latency_ms
                                && peer.node_hex < current.node_hex)))
            }
        };
        if better {
            best = Some(peer);
        }
    }
    best
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DrainPlan {
    pub target: Peer,
    pub pids: Vec<u32>,
}

pub fn plan_drain(
    peers: &[Peer],
    policy: &SelectorPolicy,
    processes: &[ProcessEntry],
    explicit_target: Option<&str>,
) -> Result<DrainPlan, String> {
    let target = match explicit_target {
        Some(node) => {
            let peer = peers
                .iter()
                .find(|peer| peer.node_hex == node)
                .ok_or_else(|| format!("no beacon for target {node}"))?;
            if !policy.eligible(peer) {
                return Err(format!(
                    "target {node} is not selectable: arch={} health={} ram_free_mb={}",
                    peer.arch,
                    peer.health.as_str(),
                    peer.ram_free_mb
                ));
            }
            peer.clone()
        }
        None => select_target(peers, policy)
            .ok_or_else(|| "no healthy target matches arch, groups and RAM headroom".to_string())?
            .clone(),
    };
    Ok(DrainPlan { target, pids: drain_candidates(processes, &policy.local_arch) })
}

/// Read `<proc_root>/<pid>/ctl` for the `sec_flags=` and `arch=` lines.
pub fn scan_proc(proc_root: &Path) -> Result<Vec<ProcessEntry>, String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(proc_root).map_err(|e| format!("{}: {e}", proc_root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let ctl = entry.path().join("ctl");
        let Ok(text) = fs::read_to_string(&ctl) else {
            // A process whose ctl cannot be read is not provably migratable.
            continue;
        };
        let mut sec_flags = None;
        let mut arch = None;
        let mut malformed_sec_flags = false;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("sec_flags=") {
                match parse_number(value.trim()).ok().and_then(|v| u32::try_from(v).ok()) {
                    Some(flags) => sec_flags = Some(flags),
                    None => {
                        malformed_sec_flags = true;
                        break;
                    }
                }
            }
            if let Some(value) = line.strip_prefix("arch=") {
                arch = Some(normalize_arch(value));
            }
        }
        if malformed_sec_flags {
            continue;
        }
        let Some(sec_flags) = sec_flags else {
            // A process without an explicit sec_flags line is not provably migratable.
            continue;
        };
        out.push(ProcessEntry { pid, sec_flags, arch });
    }
    out.sort_by_key(|proc| proc.pid);
    Ok(out)
}

pub fn default_discovery_root(dom: &str) -> PathBuf {
    PathBuf::from(format!("/n/dom/{dom}/services/cpu/mig"))
}

pub fn default_status_dir() -> PathBuf {
    PathBuf::from("/srv")
}

pub fn default_revoked_path(dom: &str) -> PathBuf {
    PathBuf::from(format!("/n/dom/{dom}/revoked.roar"))
}
