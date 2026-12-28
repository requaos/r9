//! Canonical `MeshBeacon` discovery, health gating, CRL filtering and target
//! ranking.
//!
//! A peer is a canonical descriptor file named by its 32-hex `NodeId` under
//! `/n/dom/<dom>/services/cpu/mig/`, plus an optional
//! `/srv/<node>_cpu_mig.status` whose first word is `healthy`, `unhealthy` or
//! `dead` and which may carry `latency_ms=<n>`. Every descriptor carries the
//! full certificate reference and canonical `req_groups` set; old mask/narrow
//! descriptor keys and legacy bare-Roaring CRLs are rejected.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crypto::beacon::{
    BEACON_MAX_SET_LEN, BEACON_MIN_SET_LEN, BEACON_SET_LIMITS, IdSet64, groups_admit,
};
use crypto::identity::{
    AuthorityKey, CertificateRef, CrlState, Domain, IssuerId, KeyId, NodeId, Revocations, RootPin,
    Serial, VerifiedCrl,
};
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

/// One discovered peer's canonical full-width descriptor and timeline state.
#[derive(Clone)]
pub struct Peer {
    pub node: NodeId,
    pub domain: Domain,
    pub issuer: IssuerId,
    pub serial: Serial,
    pub parent_issuer: Option<IssuerId>,
    pub parent_serial: Option<Serial>,
    pub req_groups: IdSet64,
    pub arch: String,
    pub ram_free_mb: u64,
    pub health: Health,
    pub latency_ms: u32,
    pub venus: bool,
    pub vm: bool,
    /// The leaf or optional parent reference is revoked by the fresh CRL.
    pub revoked: bool,
}

fn sets_equal(a: &IdSet64, b: &IdSet64) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

impl PartialEq for Peer {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
            && self.domain == other.domain
            && self.issuer == other.issuer
            && self.serial == other.serial
            && self.parent_issuer == other.parent_issuer
            && self.parent_serial == other.parent_serial
            && sets_equal(&self.req_groups, &other.req_groups)
            && self.arch == other.arch
            && self.ram_free_mb == other.ram_free_mb
            && self.health == other.health
            && self.latency_ms == other.latency_ms
            && self.venus == other.venus
            && self.vm == other.vm
            && self.revoked == other.revoked
    }
}

impl Eq for Peer {}

impl core::fmt::Debug for Peer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Peer")
            .field("node", &self.node.to_string())
            .field("domain", &self.domain.to_string())
            .field("issuer", &self.issuer.to_string())
            .field("serial", &self.serial.get())
            .field("parent_issuer", &self.parent_issuer.map(|id| id.to_string()))
            .field("parent_serial", &self.parent_serial.map(Serial::get))
            .field("req_groups_len", &self.req_groups.len())
            .field("arch", &self.arch)
            .field("ram_free_mb", &self.ram_free_mb)
            .field("health", &self.health)
            .field("latency_ms", &self.latency_ms)
            .field("venus", &self.venus)
            .field("vm", &self.vm)
            .field("revoked", &self.revoked)
            .finish()
    }
}

impl Peer {
    pub fn node_hex(&self) -> String {
        self.node.to_string()
    }

    pub fn leaf_ref(&self) -> CertificateRef {
        CertificateRef { domain: self.domain, issuer_id: self.issuer, serial: self.serial }
    }

    pub fn parent_ref(&self) -> Option<CertificateRef> {
        match (self.parent_issuer, self.parent_serial) {
            (Some(issuer_id), Some(serial)) => {
                Some(CertificateRef { domain: self.domain, issuer_id, serial })
            }
            _ => None,
        }
    }
}

pub struct SelectorPolicy {
    pub local_arch: String,
    pub local_groups: IdSet64,
    pub min_ram_free_mb: u64,
    pub crl: CrlState,
    pub now_unix: u64,
}

impl SelectorPolicy {
    pub fn new(local_arch: impl Into<String>) -> Self {
        Self {
            local_arch: normalize_arch(&local_arch.into()),
            local_groups: IdSet64::new(),
            min_ram_free_mb: 0,
            crl: CrlState::default(),
            now_unix: 0,
        }
    }

    pub fn set_crl(&mut self, crl: CrlState, now_unix: u64) {
        self.crl = crl;
        self.now_unix = now_unix;
    }

    fn eligible(&self, peer: &Peer) -> bool {
        if peer.arch != self.local_arch
            || !peer.health.is_healthy()
            || peer.revoked
            || peer.ram_free_mb < self.min_ram_free_mb
        {
            return false;
        }
        let Ok(crl) = self.crl.fresh(self.now_unix) else {
            return false;
        };
        let domain = crl.domain();
        let leaf = peer.leaf_ref();
        if leaf.domain != domain || crl.is_certificate_revoked(leaf) {
            return false;
        }
        if let Some(parent) = peer.parent_ref()
            && (parent.domain != domain || crl.is_certificate_revoked(parent))
        {
            return false;
        }
        groups_admit(&peer.req_groups, &self.local_groups)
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

fn hex_id_32(value: &str) -> Result<[u8; 16], String> {
    if value.len() != 32 || !value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err("expected 32 lowercase hex digits".to_string());
    }
    let mut out = [0u8; 16];
    for (slot, pair) in out.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let nibble = |byte: u8| match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => unreachable!("checked lowercase hex"),
        };
        *slot = nibble(pair[0]) << 4 | nibble(pair[1]);
    }
    Ok(out)
}

fn parse_node(value: &str, what: &str) -> Result<NodeId, String> {
    let bytes = hex_id_32(value).map_err(|e| format!("{what}: {e}"))?;
    if bytes == [0; 16] {
        return Err(format!("{what}: zero node ID"));
    }
    Ok(NodeId(bytes))
}

fn parse_domain(value: &str) -> Result<Domain, String> {
    let bytes = hex_id_32(value).map_err(|e| format!("domain: {e}"))?;
    if bytes == [0; 16] {
        return Err("domain: zero domain hash".to_string());
    }
    Ok(Domain(bytes))
}

fn parse_issuer(value: &str, what: &str) -> Result<IssuerId, String> {
    let bytes = hex_id_32(value).map_err(|e| format!("{what}: {e}"))?;
    IssuerId::new(bytes).map_err(|_| format!("{what}: zero issuer ID"))
}

fn parse_serial(value: &str, what: &str) -> Result<Serial, String> {
    value.parse::<Serial>().map_err(|_| format!("{what}: expected canonical nonzero decimal u64"))
}

fn lower_hex_decode(value: &str) -> Result<Vec<u8>, String> {
    if value.is_empty()
        || !value.len().is_multiple_of(2)
        || !value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("expected lowercase hex".to_string());
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let nibble = |byte: u8| match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => unreachable!("checked lowercase hex"),
        };
        out.push(nibble(pair[0]) << 4 | nibble(pair[1]));
    }
    Ok(out)
}

fn parse_req_groups(value: &str) -> Result<IdSet64, String> {
    let bytes = lower_hex_decode(value).map_err(|e| format!("req_groups: {e}"))?;
    if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&bytes.len()) {
        return Err(format!(
            "req_groups: frame length {} outside {BEACON_MIN_SET_LEN}..={BEACON_MAX_SET_LEN}",
            bytes.len()
        ));
    }
    let set = IdSet64::decode_exact(&bytes, BEACON_SET_LIMITS)
        .map_err(|e| format!("req_groups: noncanonical R9IDSET\\0 frame: {e:?}"))?;
    let len = set.encoded_len().map_err(|e| format!("req_groups: encode: {e:?}"))?;
    if len != bytes.len() {
        return Err("req_groups: frame length differs from canonical encoding".to_string());
    }
    let mut reencoded = vec![0u8; len];
    set.encode_into(&mut reencoded).map_err(|e| format!("req_groups: encode: {e:?}"))?;
    if reencoded != bytes {
        return Err("req_groups: bytes are not the exact canonical R9IDSET\\0 frame".to_string());
    }
    Ok(set)
}

/// Encode a set as the lowercase hex exact canonical `R9IDSET\0` frame.
pub fn req_groups_hex(set: &IdSet64) -> Result<String, String> {
    let len = set.encoded_len().map_err(|e| format!("req_groups: encode: {e:?}"))?;
    if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&len) {
        return Err(format!(
            "req_groups: frame length {len} outside {BEACON_MIN_SET_LEN}..={BEACON_MAX_SET_LEN}"
        ));
    }
    if set.len() > u128::from(BEACON_SET_LIMITS.members) {
        return Err("req_groups: exceeds the beacon set member limit".to_string());
    }
    let mut frame = vec![0u8; len];
    set.encode_into(&mut frame).map_err(|e| format!("req_groups: encode: {e:?}"))?;
    IdSet64::decode_exact(&frame, BEACON_SET_LIMITS)
        .map_err(|e| format!("req_groups: noncanonical frame: {e:?}"))?;
    let mut out = String::with_capacity(len * 2);
    for byte in frame {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Parse one canonical full-width beacon descriptor. Required keys are
/// `node=`, `domain=`, `issuer=`, `serial=`, and `req_groups=`; optional
/// `parent_issuer=`/`parent_serial=` must appear as a pair. `arch=`,
/// `ram_free_mb=`, `venus=`, and `vm=` keep their meanings.
pub fn parse_descriptor(node_hex: &str, text: &str) -> Result<Peer, String> {
    let file_node = parse_node(node_hex, "descriptor filename")?;
    let mut node = None;
    let mut domain = None;
    let mut issuer = None;
    let mut serial = None;
    let mut parent_issuer = None;
    let mut parent_serial = None;
    let mut req_groups = None;
    let mut arch = None;
    let mut ram_free_mb = 0u64;
    let mut venus = false;
    let mut vm = false;
    let mut seen_ram = false;
    let mut seen_venus = false;
    let mut seen_vm = false;
    for token in text.split(|c: char| c.is_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "groups_mask" | "req_group" | "req_group_mask" | "groups" | "cert_serial"
            | "serial_id" => {
                return Err(format!("descriptor {node_hex}: legacy key {key}= is rejected"));
            }
            "node" => {
                if node.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate node="));
                }
                node = Some(parse_node(value, "node")?);
            }
            "domain" => {
                if domain.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate domain="));
                }
                domain = Some(parse_domain(value)?);
            }
            "issuer" => {
                if issuer.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate issuer="));
                }
                issuer = Some(parse_issuer(value, "issuer")?);
            }
            "serial" => {
                if serial.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate serial="));
                }
                serial = Some(parse_serial(value, "serial")?);
            }
            "parent_issuer" => {
                if parent_issuer.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate parent_issuer="));
                }
                parent_issuer = Some(parse_issuer(value, "parent_issuer")?);
            }
            "parent_serial" => {
                if parent_serial.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate parent_serial="));
                }
                parent_serial = Some(parse_serial(value, "parent_serial")?);
            }
            "req_groups" => {
                if req_groups.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate req_groups="));
                }
                req_groups = Some(parse_req_groups(value)?);
            }
            "arch" => {
                if arch.is_some() {
                    return Err(format!("descriptor {node_hex}: duplicate arch="));
                }
                arch = Some(normalize_arch(value));
            }
            "ram_free_mb" => {
                if seen_ram {
                    return Err(format!("descriptor {node_hex}: duplicate ram_free_mb="));
                }
                seen_ram = true;
                ram_free_mb = parse_number(value)?;
            }
            "venus" => {
                if seen_venus {
                    return Err(format!("descriptor {node_hex}: duplicate venus="));
                }
                seen_venus = true;
                venus = value == "1" || value.eq_ignore_ascii_case("true");
            }
            "vm" => {
                if seen_vm {
                    return Err(format!("descriptor {node_hex}: duplicate vm="));
                }
                seen_vm = true;
                vm = value == "1" || value.eq_ignore_ascii_case("true");
            }
            _ => {}
        }
    }
    let node = node.ok_or_else(|| format!("descriptor {node_hex}: missing node="))?;
    if node != file_node {
        return Err(format!("descriptor {node_hex}: node= does not match the descriptor name"));
    }
    let domain = domain.ok_or_else(|| format!("descriptor {node_hex}: missing domain="))?;
    let issuer = issuer.ok_or_else(|| format!("descriptor {node_hex}: missing issuer="))?;
    let serial = serial.ok_or_else(|| format!("descriptor {node_hex}: missing serial="))?;
    if parent_issuer.is_some() != parent_serial.is_some() {
        return Err(format!(
            "descriptor {node_hex}: parent_issuer= and parent_serial= must appear together"
        ));
    }
    let req_groups =
        req_groups.ok_or_else(|| format!("descriptor {node_hex}: missing req_groups="))?;
    let arch = arch.ok_or_else(|| format!("descriptor {node_hex}: missing arch="))?;
    Ok(Peer {
        node,
        domain,
        issuer,
        serial,
        parent_issuer,
        parent_serial,
        req_groups,
        arch,
        ram_free_mb,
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

fn ctl_attr<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|word| {
        let (key, value) = word.split_once('=')?;
        (key == name).then_some(value)
    })
}

fn file_mtime(path: &Path) -> Result<u64, String> {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    modified
        .duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .map_err(|_| format!("{}: modification time is before the epoch", path.display()))
}

/// Parse the canonical root pin for `dom` from a factotum `ctl` listing or key
/// file: `key proto=mesh_ca dom=<dom> issuer=<32 hex> kid=<u16> pub=<64 hex>`.
pub fn root_pin_from_ctl(listing: &str, dom: &str) -> Result<RootPin, String> {
    if dom.is_empty() {
        return Err("empty domain".to_string());
    }
    let matches = |line: &str| {
        line.trim_start().starts_with("key ")
            && ctl_attr(line, "proto") == Some("mesh_ca")
            && ctl_attr(line, "dom") == Some(dom)
    };
    let mut found = listing.lines().filter(|line| matches(line));
    let line = found.next().ok_or_else(|| format!("no mesh_ca for dom {dom}"))?;
    if found.next().is_some() {
        return Err(format!("multiple mesh_ca keys for dom {dom}"));
    }
    let issuer = ctl_attr(line, "issuer")
        .ok_or_else(|| format!("mesh_ca for dom {dom} has no canonical issuer="))?;
    let issuer_id: IssuerId =
        issuer.parse().map_err(|_| format!("mesh_ca for dom {dom} has invalid issuer={issuer}"))?;
    let kid_text =
        ctl_attr(line, "kid").ok_or_else(|| format!("mesh_ca for dom {dom} has no kid="))?;
    let kid: KeyId = kid_text
        .parse()
        .map_err(|_| format!("mesh_ca for dom {dom} has invalid kid={kid_text}"))?;
    let pub_text =
        ctl_attr(line, "pub").ok_or_else(|| format!("mesh_ca for dom {dom} has no pub="))?;
    let ed25519_pub = lower_hex_decode(pub_text)
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| format!("mesh_ca for dom {dom} has invalid pub={pub_text}"))?;
    if ed25519_pub == [0; 32] {
        return Err(format!("mesh_ca for dom {dom} has zero pub"));
    }
    Ok(RootPin {
        domain: Domain::from_name(dom),
        key: AuthorityKey { issuer_id, kid, ed25519_pub },
    })
}

/// Verify one complete canonical `R9CRL\0\0\0` file against the pinned root and
/// file publication time, then admit it only when fresh at `now_unix`.
pub fn load_verified_crl(path: &Path, root: &RootPin, now_unix: u64) -> Result<CrlState, String> {
    let raw = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let published_unix = file_mtime(path)?;
    let verified = VerifiedCrl::verify(&raw, root, published_unix)
        .map_err(|e| format!("{}: canonical CRL refused: {e:?}", path.display()))?;
    let mut state = CrlState::default();
    state
        .publish(verified, now_unix)
        .map_err(|e| format!("{}: canonical CRL refused: {e:?}", path.display()))?;
    state
        .fresh(now_unix)
        .map_err(|e| format!("{}: canonical CRL is stale: {e:?}", path.display()))?;
    Ok(state)
}

pub fn load_peers(
    discovery_root: &Path,
    status_dir: &Path,
    crl: &CrlState,
    now_unix: u64,
) -> Result<Vec<Peer>, String> {
    let fresh = crl.fresh(now_unix).map_err(|e| format!("canonical CRL is stale: {e:?}"))?;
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
        let leaf = peer.leaf_ref();
        peer.revoked = fresh.is_certificate_revoked(leaf)
            || peer.parent_ref().is_some_and(|parent| fresh.is_certificate_revoked(parent));
        peers.push(peer);
    }
    peers.sort_by_key(|peer| peer.node);
    Ok(peers)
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
                            || (peer.latency_ms == current.latency_ms && peer.node < current.node)))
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
            let target_node = parse_node(node, "target node")?;
            let peer = peers
                .iter()
                .find(|peer| peer.node == target_node)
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

pub fn default_keys_path() -> PathBuf {
    PathBuf::from("/mnt/factotum/ctl")
}
