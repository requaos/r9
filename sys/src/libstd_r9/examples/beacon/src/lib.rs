//! `beacon`'s pure core: the canonical `crypto::beacon::MeshBeacon` frame,
//! its bounded To-Be-Signed body, the local endpoint clock, canonical
//! credential-derived identity, and the argument grammar. The shell in
//! `main.rs` is the only part that touches `/net`, `/mnt/factotum/rpc` and
//! `#l0/ifstats`.
//!
//! `docs/r9-mesh-service-discovery.md` §§2–4, 7.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crypto::identity::{CertificateRef, Domain, Gid, IssuerId, NodeId, ParsedCredential, Serial};

pub use crypto::beacon::{
    BEACON_FIXED_LEN, BEACON_KEY_POP_LABEL, BEACON_MAGIC, BEACON_MAX_FRAME_LEN,
    BEACON_MAX_SET_LEN, BEACON_MAX_TBS_LEN, BEACON_MIN_FRAME_LEN, BEACON_MIN_SET_LEN,
    BEACON_SET_LIMITS, BEACON_SIG_LEN, BEACON_SIGN_LABEL, DEFAULT_BEACON_MS, DEFAULT_HOP_LIMIT,
    IdSet64, Limits, MESHSCALE_MAX, MeshBeacon, WireError, groups_admit,
};

pub const IPV6_LINK_LOCAL_GROUP: &str = "ff02::9:9!9999";
pub const IPV4_GROUP: &str = "239.9.9.9!9999";
pub const IPV6_SITE_GROUP: &str = "ff05::9:9!9999";

/// factotum's `/mnt/factotum/rpc` rejects a read shorter than
/// `MIN_RPC_READ` (`examples/factotum/src/rpc.rs`), so every RPC step
/// reads into a full-size buffer even when the reply is just `ok`.
pub const FACTOTUM_RPC_MIN_READ: usize = 64;
/// The buffer one RPC read step hands to factotum.
pub const FACTOTUM_RPC_READ_LEN: usize = 4096;

/// The reply text of a successful `start` or `write` step.
pub fn rpc_reply_ok(reply: &[u8]) -> bool {
    reply == b"ok"
}

/// Parse the `read` step's `ok done <64-byte signature>` reply.
pub fn rpc_reply_signature(reply: &[u8]) -> Option<[u8; 64]> {
    let rest = reply.strip_prefix(b"ok done ")?;
    if rest.len() != 64 {
        return None;
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(rest);
    Some(signature)
}

/// Canonical Factotum signing start line.
pub fn rpc_start_sign(dom: &str) -> String {
    format!("start proto=mesh_beacon_sign dom={dom}")
}

/// Canonical Factotum verification start line.
pub fn rpc_start_verify(dom: &str) -> String {
    format!("start proto=mesh_beacon_verify dom={dom}")
}

/// Build one canonical Factotum RPC `write <payload>` line for a TBS or frame.
pub fn rpc_write_line(payload: &[u8]) -> Vec<u8> {
    let mut line = Vec::with_capacity(6 + payload.len());
    line.extend_from_slice(b"write ");
    line.extend_from_slice(payload);
    line
}

/// Encode a `req_groups` set as its exact canonical bounded frame.
pub fn canonical_req_groups(set: &IdSet64) -> Result<Vec<u8>, String> {
    let len = set.encoded_len().map_err(|e| format!("beacon: req_groups length: {e:?}"))?;
    if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&len) {
        return Err(format!(
            "beacon: req_groups frame {len} bytes is outside {BEACON_MIN_SET_LEN}..={BEACON_MAX_SET_LEN}"
        ));
    }
    if set.len() > u128::from(BEACON_SET_LIMITS.members) {
        return Err("beacon: req_groups exceeds the beacon set member limit".to_string());
    }
    let mut out = vec![0u8; len];
    set.encode_into(&mut out).map_err(|e| format!("beacon: req_groups encode: {e:?}"))?;
    IdSet64::decode_exact(&out, BEACON_SET_LIMITS)
        .map_err(|e| format!("beacon: req_groups refused: {e:?}"))?;
    Ok(out)
}

/// A beacon emitter identity taken from a canonical credential leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CredentialIdentity {
    pub node_id: [u8; 16],
    pub reference: CertificateRef,
}

impl CredentialIdentity {
    pub fn from_credential_bytes(bytes: &[u8]) -> Result<Self, String> {
        let credential = ParsedCredential::from_bytes(bytes)
            .map_err(|e| format!("beacon: canonical credential refused: {e:?}"))?;
        Self::from_parsed(&credential)
    }

    pub fn from_parsed(credential: &ParsedCredential) -> Result<Self, String> {
        let leaf = credential.leaf();
        let reference = leaf.fields.reference;
        if reference.domain.0 == [0; 16] {
            return Err("beacon: credential domain is zero".to_string());
        }
        Ok(Self { node_id: leaf.fields.node_id().0, reference })
    }

    pub fn domain_hash(&self) -> [u8; 16] {
        self.reference.domain.0
    }

    pub fn issuer_id(&self) -> [u8; 16] {
        *self.reference.issuer_id.as_bytes()
    }

    pub fn serial(&self) -> u64 {
        self.reference.serial.get()
    }
}

fn parse_identity_attrs(fields: &[&str], domain: Domain) -> Option<CredentialIdentity> {
    let node_text = fields.iter().find_map(|f| f.strip_prefix("node="))?;
    let issuer_text = fields.iter().find_map(|f| f.strip_prefix("issuer="))?;
    let serial_text = fields.iter().find_map(|f| f.strip_prefix("serial="))?;
    let node: NodeId = node_text.parse().ok()?;
    if node.0 == [0; 16] {
        return None;
    }
    let issuer_id: IssuerId = issuer_text.parse().ok()?;
    let serial: Serial = serial_text.parse().ok()?;
    Some(CredentialIdentity {
        node_id: node.0,
        reference: CertificateRef { domain, issuer_id, serial },
    })
}

/// Read the enabled canonical `mesh_id` credential identity for `dom` from
/// Factotum's `ctl` key list. Legacy credential lines are ignored.
pub fn credential_from_ctl(dom: &str, text: &str) -> Option<CredentialIdentity> {
    let want_dom = format!("dom={dom}");
    let expected_domain = Domain::from_name(dom);
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if !fields.contains(&"proto=mesh_id")
            || !fields.contains(&want_dom.as_str())
            || fields.iter().any(|f| f.starts_with("disabled="))
        {
            continue;
        }
        let Some(cred_hex) = fields.iter().find_map(|f| f.strip_prefix("cred=")) else {
            continue;
        };
        let Some(raw) = unhex(cred_hex) else {
            continue;
        };
        if raw.starts_with(b"R9CRED\0\0") {
            if let Ok(identity) = CredentialIdentity::from_credential_bytes(&raw)
                && identity.reference.domain == expected_domain
            {
                return Some(identity);
            }
            continue;
        }
        if is_lower_hex(cred_hex, 64)
            && let Some(identity) = parse_identity_attrs(&fields, expected_domain)
        {
            return Some(identity);
        }
    }
    None
}

/// The local node id from Factotum's `ctl` key list: the canonical
/// `mesh_id` credential leaf or an explicit full-width `node=` attribute.
pub fn node_id_from_ctl(dom: &str, text: &str) -> Option<[u8; 16]> {
    if let Some(identity) = credential_from_ctl(dom, text) {
        return Some(identity.node_id);
    }
    let want_dom = format!("dom={dom}");
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if !fields.contains(&"proto=mesh_id")
            || !fields.contains(&want_dom.as_str())
            || fields.iter().any(|f| f.starts_with("disabled="))
        {
            continue;
        }
        if let Some(hex) = fields.iter().find_map(|f| f.strip_prefix("node="))
            && let Ok(node) = hex.parse::<NodeId>()
            && node.0 != [0; 16]
        {
            return Some(node.0);
        }
    }
    None
}

/// Explicit full-width identity options that must accompany a canonical domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExplicitIdentity {
    pub node_id: [u8; 16],
    pub issuer_id: [u8; 16],
    pub serial: u64,
}

/// Parsed `beacon` command line.
#[derive(Clone)]
pub struct BeaconArgs {
    pub class: String,
    pub instance: String,
    pub port: u16,
    pub dom: String,
    pub hop_limit: u8,
    pub req_groups: IdSet64,
    pub identity: Option<ExplicitIdentity>,
}

fn parse_number(text: &str) -> Result<u64, String> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("{text}: not a number")),
        None => text.parse().map_err(|_| format!("{text}: not a number")),
    }
}

fn next_arg<'a>(raw: &'a [String], i: usize, flag: &str) -> Result<&'a str, String> {
    raw.get(i + 1).map(String::as_str).ok_or_else(|| format!("{flag}: missing value"))
}

fn parse_req_groups_hex(text: &str) -> Result<IdSet64, String> {
    if !is_lower_hex(text, text.len()) || !text.len().is_multiple_of(2) {
        return Err("--req-groups: value must be lowercase hex".to_string());
    }
    let bytes = unhex(text).ok_or_else(|| "--req-groups: value must be lowercase hex".to_string())?;
    if !(BEACON_MIN_SET_LEN..=BEACON_MAX_SET_LEN).contains(&bytes.len()) {
        return Err(format!(
            "--req-groups: frame length {} outside {BEACON_MIN_SET_LEN}..={BEACON_MAX_SET_LEN}",
            bytes.len()
        ));
    }
    let set = IdSet64::decode_exact(&bytes, BEACON_SET_LIMITS)
        .map_err(|e| format!("--req-groups: non-canonical set: {e:?}"))?;
    let canonical = canonical_req_groups(&set)?;
    if canonical != bytes {
        return Err("--req-groups: non-canonical set frame".to_string());
    }
    Ok(set)
}

/// Parse the command line without retaining any old mask or narrow-serial flag.
pub fn parse_args(raw: &[String]) -> Result<BeaconArgs, String> {
    let mut class = "gpu".to_string();
    let mut instance = "compute".to_string();
    let mut port = 564u16;
    let mut dom = "mesh".to_string();
    let mut hop_limit = DEFAULT_HOP_LIMIT;
    let mut gids = BTreeSet::new();
    let mut saw_gid = false;
    let mut req_groups_hex = None;
    let mut node_id = None;
    let mut issuer_id = None;
    let mut serial = None;

    let mut i = 0;
    while i < raw.len() {
        let flag = raw[i].as_str();
        match flag {
            "-r" => {
                let spec = next_arg(raw, i, flag)?;
                let (c, inst) =
                    spec.split_once(':').ok_or_else(|| format!("-r {spec}: want class:instance"))?;
                class = c.to_string();
                instance = inst.to_string();
                i += 2;
            }
            "-p" => {
                let raw_port = parse_number(next_arg(raw, i, flag)?)?;
                port = u16::try_from(raw_port)
                    .map_err(|_| format!("-p {raw_port}: port out of range"))?;
                i += 2;
            }
            "-g" => {
                let text = next_arg(raw, i, flag)?;
                let gid: Gid = text
                    .parse()
                    .map_err(|_| format!("-g {text}: not a canonical decimal GID"))?;
                saw_gid = true;
                gids.insert(gid.0);
                i += 2;
            }
            "--req-groups" => {
                if req_groups_hex.is_some() {
                    return Err("--req-groups given more than once".to_string());
                }
                req_groups_hex = Some(parse_req_groups_hex(next_arg(raw, i, flag)?)?);
                i += 2;
            }
            "-d" => {
                let value = next_arg(raw, i, flag)?;
                if value.is_empty()
                    || value == "."
                    || value == ".."
                    || value.bytes().any(|b| {
                        b.is_ascii_whitespace()
                            || b.is_ascii_control()
                            || matches!(b, b'/' | b'\'' | b'"')
                    })
                {
                    return Err(format!("-d {value:?}: invalid domain"));
                }
                dom = value.to_string();
                i += 2;
            }
            "-h" => {
                let raw_hop = parse_number(next_arg(raw, i, flag)?)?;
                hop_limit = u8::try_from(raw_hop)
                    .map_err(|_| format!("-h {raw_hop}: hop_limit out of range"))?;
                i += 2;
            }
            "--node" => {
                if node_id.is_some() {
                    return Err("--node given more than once".to_string());
                }
                let value = next_arg(raw, i, flag)?;
                let node: NodeId =
                    value.parse().map_err(|_| format!("--node {value}: want 32 lowercase hex"))?;
                if node.0 == [0; 16] {
                    return Err("--node: node ID is zero".to_string());
                }
                node_id = Some(node.0);
                i += 2;
            }
            "--issuer" => {
                if issuer_id.is_some() {
                    return Err("--issuer given more than once".to_string());
                }
                let value = next_arg(raw, i, flag)?;
                let issuer: IssuerId =
                    value.parse().map_err(|_| format!("--issuer {value}: want nonzero 32 lowercase hex"))?;
                issuer_id = Some(*issuer.as_bytes());
                i += 2;
            }
            "--serial" => {
                if serial.is_some() {
                    return Err("--serial given more than once".to_string());
                }
                let value = next_arg(raw, i, flag)?;
                let parsed: Serial = value
                    .parse()
                    .map_err(|_| format!("--serial {value}: want canonical decimal nonzero u64"))?;
                serial = Some(parsed.get());
                i += 2;
            }
            _ => {
                if matches!(flag, "-s" | "--serial-mask" | "--group-mask" | "--groups-mask") {
                    return Err(format!(
                        "{flag}: removed; use repeatable -g <decimal GID> or --req-groups <hex> and --node/--issuer/--serial"
                    ));
                }
                return Err(format!("{flag}: unknown option"));
            }
        }
    }

    if saw_gid && req_groups_hex.is_some() {
        return Err("-g and --req-groups cannot be combined".to_string());
    }
    let req_groups = if let Some(set) = req_groups_hex {
        set
    } else {
        let ids: Vec<u64> = gids.into_iter().collect();
        let set = IdSet64::from_sorted_unique(&ids)
            .map_err(|e| format!("-g: cannot build canonical req_groups: {e:?}"))?;
        canonical_req_groups(&set)?;
        set
    };

    let identity = match (node_id, issuer_id, serial) {
        (None, None, None) => None,
        (Some(node_id), Some(issuer_id), Some(serial)) => {
            Some(ExplicitIdentity { node_id, issuer_id, serial })
        }
        _ => return Err("--node, --issuer and --serial must be given together".to_string()),
    };

    Ok(BeaconArgs { class, instance, port, dom, hop_limit, req_groups, identity })
}

pub fn rpc_reply_auth(reply: &[u8]) -> Option<&'static str> {
    match reply {
        b"ok done ok" => Some("ok"),
        b"ok done revoked" => Some("revoked"),
        b"ok done bad" => Some("bad"),
        _ => None,
    }
}

/// A local address and the link generation it was observed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalAddr {
    pub ip: IpAddr,
    pub linkgen: u64,
}

impl LocalAddr {
    pub fn new(ip: IpAddr, linkgen: u64) -> Self {
        Self { ip, linkgen }
    }
}

/// The signer seam: factotum's `proto=mesh_beacon_sign` RPC in the shell;
/// the real Ed25519 signer in the host pins.
pub trait Signer {
    fn sign(&self, tbs: &[u8]) -> Result<[u8; 64], String>;
}

/// One emitted canonical frame.
#[derive(Clone, Debug)]
pub struct Cycle {
    pub wire: Vec<u8>,
    pub nonce: u64,
    pub epoch: u16,
    /// True when this cycle was forced by an IP or `linkgen` change.
    pub endpoint_changed: bool,
}

/// The beacon's canonical full reference, groups, and service metadata.
#[derive(Clone)]
pub struct BeaconConfig {
    pub node_id: [u8; 16],
    pub reference: CertificateRef,
    pub res_class: [u8; 16],
    pub res_instance: [u8; 16],
    pub req_groups: IdSet64,
    pub port: u16,
    pub hop_limit: u8,
}

impl std::fmt::Debug for BeaconConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BeaconConfig")
            .field("node_id", &self.node_id)
            .field("reference", &self.reference)
            .field("res_class", &self.res_class)
            .field("res_instance", &self.res_instance)
            .field("req_groups_len", &self.req_groups.len())
            .field("port", &self.port)
            .field("hop_limit", &self.hop_limit)
            .finish()
    }
}

impl BeaconConfig {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        node_id: [u8; 16],
        dom: &str,
        class: &str,
        instance: &str,
        issuer_id: [u8; 16],
        serial: u64,
        req_groups: IdSet64,
        port: u16,
        hop_limit: u8,
    ) -> Result<Self, String> {
        let reference = CertificateRef {
            domain: Domain::from_name(dom),
            issuer_id: IssuerId::new(issuer_id)
                .map_err(|_| "beacon: issuer ID is zero".to_string())?,
            serial: Serial::new(serial).map_err(|_| "beacon: serial is zero".to_string())?,
        };
        Self::from_reference(node_id, reference, class, instance, req_groups, port, hop_limit)
    }

    pub fn from_identity(
        identity: &CredentialIdentity,
        class: &str,
        instance: &str,
        req_groups: IdSet64,
        port: u16,
        hop_limit: u8,
    ) -> Result<Self, String> {
        Self::from_reference(
            identity.node_id,
            identity.reference,
            class,
            instance,
            req_groups,
            port,
            hop_limit,
        )
    }

    pub fn from_reference(
        node_id: [u8; 16],
        reference: CertificateRef,
        class: &str,
        instance: &str,
        req_groups: IdSet64,
        port: u16,
        hop_limit: u8,
    ) -> Result<Self, String> {
        if node_id == [0; 16] {
            return Err("beacon: node ID is zero".to_string());
        }
        if reference.domain.0 == [0; 16] {
            return Err("beacon: domain is zero".to_string());
        }
        canonical_req_groups(&req_groups)?;
        Ok(Self {
            node_id,
            reference,
            res_class: text16(class)?,
            res_instance: text16(instance)?,
            req_groups,
            port,
            hop_limit,
        })
    }

    pub fn domain_hash(&self) -> [u8; 16] {
        self.reference.domain.0
    }

    pub fn issuer_id(&self) -> [u8; 16] {
        *self.reference.issuer_id.as_bytes()
    }

    pub fn serial(&self) -> u64 {
        self.reference.serial.get()
    }

    pub fn leaf_reference(&self) -> CertificateRef {
        self.reference
    }
}

/// The periodic machine: it emits at `5 s / meshscale` and immediately on
/// an IP or `linkgen` change, never keeping the startup endpoint.
pub struct BeaconMachine {
    beacon: MeshBeacon,
    period_ms: u64,
    next_due_ms: u64,
    seq: u64,
    last: Option<LocalAddr>,
}

impl BeaconMachine {
    pub fn new(config: BeaconConfig, meshscale: u32, seed_nonce: u64) -> Self {
        let period_ms = beacon_interval_ms(meshscale);
        let beacon = MeshBeacon {
            node_id: config.node_id,
            domain_hash: config.domain_hash(),
            res_class: config.res_class,
            res_instance: config.res_instance,
            issuer_id: config.issuer_id(),
            serial: config.serial(),
            port: config.port,
            hop_limit: config.hop_limit,
            nonce: seed_nonce,
            req_groups: config.req_groups,
            ..MeshBeacon::default()
        };
        Self {
            beacon,
            period_ms,
            next_due_ms: 0,
            seq: seed_nonce,
            last: None,
        }
    }

    pub fn period_ms(&self) -> u64 {
        self.period_ms
    }

    /// One scheduler step.  `Ok(Some(cycle))` means send now.
    pub fn poll(
        &mut self,
        now_ms: u64,
        local: LocalAddr,
        signer: &dyn Signer,
    ) -> Result<Option<Cycle>, String> {
        let changed = self
            .last
            .is_none_or(|last| last.ip != local.ip || last.linkgen != local.linkgen);
        let due = now_ms >= self.next_due_ms;
        if !changed && !due {
            return Ok(None);
        }
        let mut candidate = self.beacon.clone();
        if changed {
            candidate.epoch = candidate.epoch.wrapping_add(1).max(1);
        }
        let (addr, family) = net_addr(local.ip);
        candidate.net_addr = addr;
        candidate.addr_family = family;
        let next_seq = self.seq.wrapping_add(1);
        candidate.nonce = next_seq;
        candidate.frame_bytes = 0;
        let tbs = candidate.encode_tbs().map_err(|e| format!("beacon: {e}"))?;
        candidate.signature = signer.sign(&tbs)?;
        candidate.frame_bytes = u32::try_from(tbs.len() + BEACON_SIG_LEN)
            .map_err(|_| "beacon: frame length overflow".to_string())?;
        let wire = candidate.encode_wire().map_err(|e| format!("beacon: {e}"))?;
        let cycle = Cycle {
            wire,
            nonce: candidate.nonce,
            epoch: candidate.epoch,
            endpoint_changed: changed,
        };
        self.beacon = candidate;
        self.seq = next_seq;
        self.last = Some(local);
        self.next_due_ms = now_ms.saturating_add(self.period_ms);
        Ok(Some(cycle))
    }
}

/// `5 s / meshscale`, clamped to at least one millisecond.
pub fn beacon_interval_ms(meshscale: u32) -> u64 {
    (DEFAULT_BEACON_MS / u64::from(meshscale.clamp(1, MESHSCALE_MAX))).max(1)
}

/// Parse the optional `meshscale=` value: default 1, clamp 1..=1000.
pub fn parse_meshscale(raw: Option<&str>) -> u32 {
    raw.and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, MESHSCALE_MAX)
}

/// Pick the primary local address from `/net/ipselftab`.
pub fn parse_selftab(text: &str) -> Option<IpAddr> {
    let mut v4 = None;
    let mut global6 = None;
    let mut link6 = None;
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let flags = fields[fields.len() - 1];
        if !flags.contains('u') || flags.contains('m') || flags.contains('b') {
            continue;
        }
        let Ok(ip) = fields[0].parse::<IpAddr>() else { continue };
        if ip.is_loopback() {
            continue;
        }
        match ip {
            IpAddr::V4(v) if !v.is_unspecified() && !v.is_multicast() && !v.is_broadcast() => {
                if v4.is_none() {
                    v4 = Some(ip);
                }
            }
            IpAddr::V6(v) if !v.is_unspecified() && !v.is_multicast() => {
                if v.is_unicast_link_local() {
                    if link6.is_none() {
                        link6 = Some(ip);
                    }
                } else if global6.is_none() {
                    global6 = Some(ip);
                }
            }
            _ => {}
        }
    }
    v4.or(global6).or(link6)
}

/// The `linkgen: N` line of `#l0/ifstats`.
pub fn parse_linkgen(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("linkgen:"))
        .and_then(|v| v.trim().parse::<u64>().ok())
}

/// The wire `net_addr` for a local address: IPv4 mapped into 16 bytes,
/// IPv6 native; the family byte is `4` or `6`.
pub fn net_addr(ip: IpAddr) -> ([u8; 16], u8) {
    match ip {
        IpAddr::V4(v4) => {
            let mut out = [0u8; 16];
            out[10] = 0xff;
            out[11] = 0xff;
            out[12..].copy_from_slice(&v4.octets());
            (out, 4)
        }
        IpAddr::V6(v6) => (v6.octets(), 6),
    }
}

/// A 16-byte id as 32 lowercase hex characters.
pub fn hex16(bytes: &[u8; 16]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(32);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The dial address a `net_addr`/`addr_family` pair names.
pub fn addr_from_net(net_addr: &[u8; 16], family: u8) -> Option<IpAddr> {
    match family {
        4 => Some(IpAddr::V4(Ipv4Addr::new(
            net_addr[12],
            net_addr[13],
            net_addr[14],
            net_addr[15],
        ))),
        6 => Some(IpAddr::V6(Ipv6Addr::from(*net_addr))),
        _ => None,
    }
}

/// `[addr]!port`, the dial text the discovery daemon uses.
pub fn dial_text(beacon: &MeshBeacon) -> String {
    match addr_from_net(&beacon.net_addr, beacon.addr_family) {
        Some(IpAddr::V4(v4)) => format!("{v4}!{}", beacon.port),
        Some(IpAddr::V6(v6)) => format!("[{v6}]!{}", beacon.port),
        None => String::new(),
    }
}

/// Ergonomic extension for the canonical beacon dial text.
pub trait MeshBeaconExt {
    fn dial_text(&self) -> String;
}

impl MeshBeaconExt for MeshBeacon {
    fn dial_text(&self) -> String {
        dial_text(self)
    }
}

/// Factotum returns whole rows only. A small initial read can look like EOF.
pub fn read_ctl_rows(mut input: impl std::io::Read) -> std::io::Result<String> {
    let mut buf = vec![0; 8192];
    let mut bytes = Vec::new();
    loop {
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    String::from_utf8(bytes).map_err(|_| std::io::ErrorKind::InvalidData.into())
}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn text16(text: &str) -> Result<[u8; 16], String> {
    let bytes = text.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 16
        || bytes == b"."
        || bytes == b".."
        || !bytes.iter().all(|b| b.is_ascii_graphic() && *b != b'/')
    {
        return Err(format!("{text}: a class/instance is 1..16 printable bytes"));
    }
    let mut out = [0u8; 16];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{
        BundledCertificate, CertificateFields, KeyId, ParsedCredential, Subject,
    };
    use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
    use crypto::mac::node_id_from_pubkey;

    const SEED: [u8; 32] = [7u8; 32];
    const CA_SEED: [u8; 32] = [9u8; 32];
    const DOM: &str = "lab.r9";
    const ISSUER_ID: [u8; 16] = [0x44; 16];

    struct DalekSigner;

    impl Signer for DalekSigner {
        fn sign(&self, tbs: &[u8]) -> Result<[u8; 64], String> {
            DalekEd25519
                .try_sign(&SEED, BEACON_SIGN_LABEL, tbs)
                .ok_or_else(|| "sign failed".to_string())
        }
    }

    fn pubkey() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&SEED)
    }

    fn full_set() -> IdSet64 {
        IdSet64::from_sorted_unique(&[
            0,
            63,
            64,
            8192,
            (1u64 << 32) + 1,
            (1u64 << 53) + 1,
            u64::MAX,
        ])
        .unwrap()
    }

    fn canonical_credential(serial: u64) -> (Vec<u8>, CredentialIdentity) {
        let static_seed = [3u8; 32];
        let static_pub = X25519.pubkey_from_secret(&static_seed);
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain::from_name(DOM),
                issuer_id: IssuerId::new(ISSUER_ID).unwrap(),
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: u16::MAX,
            static_x25519_pub: static_pub,
            beacon_signing_pub: pubkey(),
            subject: Subject::Node,
        };
        let leaf = BundledCertificate::sign(fields, &full_set(), &CA_SEED).unwrap();
        let credential = ParsedCredential::new(leaf, None).unwrap();
        let bytes = credential.to_bytes().unwrap();
        let identity = CredentialIdentity::from_parsed(&credential).unwrap();
        assert_eq!(identity.node_id, node_id_from_pubkey(&static_pub));
        (bytes, identity)
    }

    fn config() -> BeaconConfig {
        BeaconConfig::new(
            [0xa4; 16],
            DOM,
            "gpu",
            "compute",
            ISSUER_ID,
            (1u64 << 32) + 42,
            full_set(),
            564,
            DEFAULT_HOP_LIMIT,
        )
        .unwrap()
    }

    fn beacon() -> MeshBeacon {
        let c = config();
        let mut b = MeshBeacon {
            node_id: c.node_id,
            domain_hash: c.domain_hash(),
            res_class: c.res_class,
            res_instance: c.res_instance,
            issuer_id: c.issuer_id(),
            serial: c.serial(),
            hop_limit: c.hop_limit,
            req_groups: c.req_groups.clone(),
            nonce: 0x0102_0304_0506_0708,
            epoch: 3,
            port: c.port,
            ..MeshBeacon::default()
        };
        let (addr, family) = net_addr(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)));
        b.net_addr = addr;
        b.addr_family = family;
        b.sign(&SEED).unwrap();
        b
    }

    #[test]
    fn disc_wire_has_the_canonical_layout_and_bounds() {
        let b = beacon();
        let tbs = b.encode_tbs().unwrap();
        assert_eq!(&tbs[0..8], b"R9BEACON");
        assert_eq!(BEACON_MAGIC, *b"R9BEACON");
        assert_eq!(u16::from_le_bytes([tbs[8], tbs[9]]), 3);
        assert_eq!(u64::from_le_bytes(tbs[10..18].try_into().unwrap()), b.nonce);
        assert_eq!(&tbs[18..34], &[0xa4; 16]);
        assert_eq!(&tbs[34..50], &Domain::from_name(DOM).0);
        assert_eq!(&tbs[50..53], b"gpu");
        assert_eq!(&tbs[53..66], &[0u8; 13]);
        assert_eq!(&tbs[66..73], b"compute");
        assert_eq!(&tbs[73..82], &[0u8; 9]);
        assert_eq!(&tbs[82..98], &ISSUER_ID);
        assert_eq!(u64::from_le_bytes(tbs[98..106].try_into().unwrap()), (1u64 << 32) + 42);
        assert_eq!(tbs[106], DEFAULT_HOP_LIMIT);
        assert_eq!(tbs[107], 4);
        let mut mapped = [0u8; 16];
        mapped[10] = 0xff;
        mapped[11] = 0xff;
        mapped[12..].copy_from_slice(&[169, 254, 9, 1]);
        assert_eq!(&tbs[110..126], &mapped);
        assert_eq!(u16::from_le_bytes([tbs[108], tbs[109]]), 564);
        let frame_bytes = u32::from_le_bytes(tbs[126..130].try_into().unwrap());
        assert_eq!(frame_bytes as usize, tbs.len() + BEACON_SIG_LEN);
        assert_eq!(&tbs[130..136], &[0u8; 6]);
        let wire = b.encode_wire().unwrap();
        assert_eq!(wire.len(), frame_bytes as usize);
        assert!((BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&wire.len()));
        assert_eq!(&wire[..tbs.len()], &tbs);
        assert_eq!(&wire[tbs.len()..], &b.signature);
        assert_eq!(&wire[136..142], b"R9IDSE");
    }

    #[test]
    fn golden_min_canonical_frame_from_owner_writer_decodes_and_verifies() {
        const MIN_WIRE_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db8000000000000000000000001e80000000000000000005239494453455400200000000000000000000000000000000000000000000000c583987afe50488a865e96d48547baf95d9fe638be5d52680d8352867521107f35af36d20502395145814b0431faa04450e20352066e975f65ba5d04e2329907";
        let wire = unhex(MIN_WIRE_HEX).unwrap();
        assert_eq!(wire.len(), BEACON_MIN_FRAME_LEN);
        let decoded = MeshBeacon::decode_wire(&wire).unwrap();
        assert_eq!(decoded.serial, (1u64 << 32) + 42);
        assert!(decoded.req_groups.is_empty());
        assert!(decoded.verify(&DalekEd25519.pubkey_from_seed(&[0x42; 32])));
        assert_eq!(decoded.class_text().unwrap(), "gpu");
        assert_eq!(decoded.instance_text().unwrap(), "compute");
    }

    #[test]
    fn disc_wire_round_trips_and_verifies() {
        let b = beacon();
        let wire = b.encode_wire().unwrap();
        let back = MeshBeacon::decode_wire(&wire).expect("the frame decodes");
        assert_eq!(back, b);
        assert!(back.verify(&pubkey()));
        assert_eq!(back.class_text().unwrap(), "gpu");
        assert_eq!(back.instance_text().unwrap(), "compute");
        assert_eq!(back.dial_text(), "169.254.9.1!564");
        assert_eq!(dial_text(&back), "169.254.9.1!564");
        assert_eq!(back.hop_limit, DEFAULT_HOP_LIMIT);
        assert!(back.admits(&full_set()));
        assert!(!back.admits(&IdSet64::from_sorted_unique(&[0, 63]).unwrap()));
        let mut other = pubkey();
        other[0] ^= 1;
        assert!(!back.verify(&other));
    }

    #[test]
    fn disc_wire_refuses_every_one_bit_flip() {
        let wire = beacon().encode_wire().unwrap();
        let key = pubkey();
        for byte in 0..wire.len() {
            for bit in 0..8 {
                let mut flipped = wire.clone();
                flipped[byte] ^= 1 << bit;
                let ok = match MeshBeacon::decode_wire(&flipped) {
                    Ok(parsed) => parsed.verify(&key),
                    Err(_) => false,
                };
                assert!(!ok, "a 1-bit flip at byte {byte} bit {bit} was accepted");
            }
        }
    }

    #[test]
    fn old_formats_frames_and_labels_are_rejected() {
        const OLD_MAGIC: &[u8; 6] = b"R9MSH1";
        const OLD_VERSION: u16 = 1;
        const OLD_TBS_LEN: usize = 144;
        const OLD_FRAME_LEN: usize = 208;
        const OLD_LABEL: &[u8] = b"r9 mesh beacon sig";

        let mut old_frame = vec![0u8; OLD_FRAME_LEN];
        old_frame[..6].copy_from_slice(OLD_MAGIC);
        old_frame[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
        assert_eq!(MeshBeacon::decode_wire(&old_frame), Err(WireError::Length));
        assert_eq!(MeshBeacon::decode_tbs(&old_frame[..OLD_TBS_LEN]), Err(WireError::Length));

        let canonical = beacon().encode_wire().unwrap();
        let mut old_magic_canonical_len = canonical.clone();
        old_magic_canonical_len[..6].copy_from_slice(OLD_MAGIC);
        old_magic_canonical_len[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
        assert_eq!(MeshBeacon::decode_wire(&old_magic_canonical_len), Err(WireError::Magic));

        let mut version_in_magic = canonical.clone();
        version_in_magic[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
        assert_eq!(MeshBeacon::decode_wire(&version_in_magic), Err(WireError::Magic));

        let mut old_label = beacon();
        old_label.signature = [0; 64];
        let tbs = old_label.encode_tbs().unwrap();
        old_label.signature = DalekEd25519.try_sign(&SEED, OLD_LABEL, &tbs).unwrap();
        assert!(!old_label.verify(&pubkey()));
        let canonical_sig = DalekEd25519.try_sign(&SEED, BEACON_SIGN_LABEL, &tbs).unwrap();
        assert_ne!(canonical_sig, old_label.signature);
        old_label.signature = canonical_sig;
        assert!(old_label.verify(&pubkey()));

        let old_magic_in_set = {
            let mut out = canonical.clone();
            let set_at = 136;
            out[set_at..set_at + 8].copy_from_slice(b"R9IDSET1");
            out
        };
        assert_eq!(MeshBeacon::decode_wire(&old_magic_in_set), Err(WireError::Set));
    }

    #[test]
    fn credential_from_ctl_uses_only_canonical_credentials_and_full_attrs() {
        let serial = (1u64 << 32) + 42;
        let (cred, identity) = canonical_credential(serial);
        assert_eq!(identity.reference.issuer_id, IssuerId::new(ISSUER_ID).unwrap());
        assert_eq!(identity.serial(), serial);
        assert_eq!(identity.domain_hash(), Domain::from_name(DOM).0);

        let cred_hex = cred.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let line = format!(
            "key proto=mesh_id dom={DOM} role=server issuer={} serial={serial} cred={cred_hex} !priv? !sign?\n",
            hex16(&ISSUER_ID)
        );
        assert_eq!(credential_from_ctl(DOM, &line), Some(identity));
        assert_eq!(credential_from_ctl("other.dom", &line), None);
        assert_eq!(node_id_from_ctl(DOM, &line), Some(identity.node_id));

        let disabled = format!("key proto=mesh_id dom={DOM} disabled=by.admin node={} !priv?\n", "11".repeat(16));
        let enabled = format!("key proto=mesh_id dom={DOM} node={} !priv?\n", "22".repeat(16));
        assert_eq!(node_id_from_ctl(DOM, &format!("{disabled}{enabled}")), Some([0x22; 16]));

        let attrs_digest = format!(
            "key proto=mesh_id dom={DOM} node={} issuer={} serial={serial} cred={} !priv? !sign?\n",
            hex16(&identity.node_id),
            hex16(&ISSUER_ID),
            "ab".repeat(32)
        );
        assert_eq!(credential_from_ctl(DOM, &attrs_digest), Some(identity));
        assert_eq!(node_id_from_ctl(DOM, &attrs_digest), Some(identity.node_id));

        let old_cred = {
            let mut raw = cred.clone();
            raw[..8].copy_from_slice(b"R9CRED02");
            raw
        };
        let old_hex = old_cred.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let old_line = format!("key proto=mesh_id dom={DOM} cred={old_hex} !priv?\n");
        assert_eq!(credential_from_ctl(DOM, &old_line), None);
        assert_eq!(node_id_from_ctl(DOM, &old_line), None);

        let legacy_cert_line = format!("key proto=mesh_id dom={DOM} cert={} !priv?\n", "ab".repeat(152));
        assert_eq!(credential_from_ctl(DOM, &legacy_cert_line), None);
        assert_eq!(node_id_from_ctl(DOM, &legacy_cert_line), None);
    }

    #[test]
    fn cli_accepts_full_width_groups_and_rejects_masks_and_narrow_serial_flags() {
        let raw = vec![
            "-g".to_string(),
            "0".to_string(),
            "-g".to_string(),
            "63".to_string(),
            "-g".to_string(),
            "64".to_string(),
            "-g".to_string(),
            "4294967297".to_string(),
            "-g".to_string(),
            "9007199254740993".to_string(),
            "-g".to_string(),
            "18446744073709551615".to_string(),
            "--node".to_string(),
            "a4".repeat(16),
            "--issuer".to_string(),
            hex16(&ISSUER_ID),
            "--serial".to_string(),
            "4294967338".to_string(),
            "-r".to_string(),
            "gpu:compute".to_string(),
            "-p".to_string(),
            "564".to_string(),
            "-d".to_string(),
            DOM.to_string(),
            "-h".to_string(),
            "4".to_string(),
        ];
        let args = parse_args(&raw).unwrap();
        let ids: Vec<u64> = args.req_groups.iter().collect();
        assert_eq!(
            ids,
            vec![0, 63, 64, 4_294_967_297, 9_007_199_254_740_993, u64::MAX]
        );
        assert_eq!(
            args.identity,
            Some(ExplicitIdentity {
                node_id: [0xa4; 16],
                issuer_id: ISSUER_ID,
                serial: (1u64 << 32) + 42,
            })
        );
        assert_eq!(args.class, "gpu");
        assert_eq!(args.instance, "compute");

        for bad in [
            vec!["-s".to_string(), "101".to_string()],
            vec!["--serial-mask".to_string(), "4".to_string()],
            vec!["--group-mask".to_string(), "4".to_string()],
            vec!["--groups-mask".to_string(), "4".to_string()],
            vec!["-g".to_string(), "0x4".to_string()],
            vec!["-g".to_string(), "18446744073709551616".to_string()],
            vec!["--serial".to_string(), "0".to_string(), "--node".to_string(), "a4".repeat(16), "--issuer".to_string(), hex16(&ISSUER_ID)],
            vec!["--node".to_string(), "a4".repeat(16)],
            vec!["--serial".to_string(), "4294967296".to_string()],
        ] {
            assert!(parse_args(&bad).is_err(), "must reject {bad:?}");
        }

        let empty_frame = {
            let mut bytes = vec![0u8; 32];
            bytes[..8].copy_from_slice(b"R9IDSET\0");
            bytes[8..16].copy_from_slice(&32u64.to_le_bytes());
            bytes
        };
        let empty_hex = empty_frame.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let args = parse_args(&["--req-groups".to_string(), empty_hex.clone()]).unwrap();
        assert!(args.req_groups.is_empty());

        let mut old_frame = empty_frame.clone();
        old_frame[..8].copy_from_slice(b"R9IDSET1");
        let old_hex = old_frame.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert!(parse_args(&["--req-groups".to_string(), old_hex]).is_err());
        assert!(parse_args(&["--req-groups".to_string(), "00".repeat(31)]).is_err());
        assert!(parse_args(&["--req-groups".to_string(), "00".repeat(985)]).is_err());
        assert!(parse_args(&["--req-groups".to_string(), "AB".repeat(32)]).is_err());
        assert!(parse_args(&[
            "--req-groups".to_string(),
            empty_hex,
            "-g".to_string(),
            "1".to_string()
        ])
        .is_err());
    }

    #[test]
    fn beacon_interval_scales_and_clamps() {
        assert_eq!(beacon_interval_ms(1), 5_000);
        assert_eq!(beacon_interval_ms(10), 500);
        assert_eq!(beacon_interval_ms(1000), 5);
        assert_eq!(beacon_interval_ms(0), 5_000);
        assert_eq!(parse_meshscale(None), 1);
        assert_eq!(parse_meshscale(Some("10")), 10);
        assert_eq!(parse_meshscale(Some("0")), 1);
        assert_eq!(parse_meshscale(Some("1001")), 1000);
        assert_eq!(parse_meshscale(Some("nope")), 1);
    }

    #[test]
    fn beacon_emits_on_schedule_and_forces_an_update_on_ip_change() {
        let mut machine = BeaconMachine::new(config(), 10, 0);
        let a = LocalAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 1);
        let first = machine.poll(0, a, &DalekSigner).unwrap().expect("the first cycle");
        assert!(first.endpoint_changed);
        assert_eq!(first.epoch, 1);
        assert_eq!(first.nonce, 1);
        assert_eq!(&first.wire[0..8], b"R9BEACON");
        let parsed = MeshBeacon::decode_wire(&first.wire).unwrap();
        assert_eq!(parsed.net_addr, net_addr(a.ip).0);
        assert_eq!(parsed.serial, (1u64 << 32) + 42);
        assert_eq!(parsed.req_groups.len(), 7);
        assert!(parsed.verify(&pubkey()));

        assert!(machine.poll(100, a, &DalekSigner).unwrap().is_none());
        assert!(machine.poll(499, a, &DalekSigner).unwrap().is_none());
        let due = machine.poll(500, a, &DalekSigner).unwrap().expect("the 500 ms cycle");
        assert!(!due.endpoint_changed);
        assert_eq!(due.nonce, 2);

        let b = LocalAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 11)), 1);
        let moved = machine.poll(600, b, &DalekSigner).unwrap().expect("an immediate update");
        assert!(moved.endpoint_changed, "an IP change is never frozen to the startup address");
        assert_eq!(moved.epoch, 2);
        let parsed = MeshBeacon::decode_wire(&moved.wire).unwrap();
        assert_eq!(parsed.dial_text(), "169.254.9.11!564");

        let link = LocalAddr::new(b.ip, 2);
        let flap = machine.poll(700, link, &DalekSigner).unwrap().expect("a linkgen update");
        assert!(flap.endpoint_changed);
        assert_eq!(flap.epoch, 3);

        let later = machine.poll(1_200, link, &DalekSigner).unwrap().expect("the next period");
        assert!(!later.endpoint_changed);
        assert_eq!(later.epoch, 3);
    }

    #[test]
    fn beacon_parses_the_selftab_and_the_link_generation() {
        let table = "\
169.254.9.1                                   1 6u
fe80::5254:ff:fe09:1                          1 6u
127.0.0.1                                    1 6u
";
        assert_eq!(parse_selftab(table), Some(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1))));
        assert_eq!(
            parse_selftab("fe80::5                                   1 6u\n"),
            Some("fe80::5".parse().unwrap())
        );
        assert_eq!(parse_selftab("239.9.9.9  1 6m\n"), None);
        let stats = "link: 1\nlinkgen: 42\nvq0: avail=0 used=0 lastused=0 nintr=0 nnote=0\n";
        assert_eq!(parse_linkgen(stats), Some(42));
        assert_eq!(parse_linkgen("link: 1\n"), None);
    }

    #[test]
    fn oversized_configured_set_fails_closed() {
        let mut ids = Vec::new();
        for high in 1..=53u64 {
            ids.push(high << 32);
        }
        let too_big = IdSet64::from_sorted_unique(&ids).unwrap();
        assert!(too_big.encoded_len().unwrap() > BEACON_MAX_SET_LEN);
        assert!(canonical_req_groups(&too_big).is_err());
        assert!(
            BeaconConfig::new([0xa4; 16], DOM, "gpu", "compute", ISSUER_ID, 1, too_big.clone(), 564, 4)
                .is_err()
        );
        let mut wire_beacon = MeshBeacon {
            node_id: [0xa4; 16],
            domain_hash: Domain::from_name(DOM).0,
            res_class: *b"gpu\0\0\0\0\0\0\0\0\0\0\0\0\0",
            res_instance: *b"compute\0\0\0\0\0\0\0\0\0",
            issuer_id: ISSUER_ID,
            serial: 1,
            req_groups: too_big,
            ..MeshBeacon::default()
        };
        assert_eq!(wire_beacon.encode_tbs(), Err(WireError::Set));
        wire_beacon.req_groups = IdSet64::new();
        assert!(wire_beacon.encode_tbs().is_ok());
    }

    #[test]
    fn ctl_reads_make_room_for_whole_rows_even_after_short_reads() {
        struct Rows(Vec<Vec<u8>>);
        impl std::io::Read for Rows {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(row) = self.0.last() else { return Ok(0) };
                if row.len() >= buf.len() { return Ok(0); }
                let row = self.0.pop().unwrap();
                buf[..row.len()].copy_from_slice(&row);
                Ok(row.len())
            }
        }
        let rows = Rows(vec![vec![b'b'; 4000], vec![b'a'; 300]]);
        assert_eq!(read_ctl_rows(rows).unwrap(), "a".repeat(300) + &"b".repeat(4000));
    }

    #[test]
    fn beacon_finds_its_node_id_in_factotum_ctl() {
        let (cred, identity) = canonical_credential(7);
        let cred_hex = cred.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let line = format!(
            "key proto=mesh_id dom={DOM} role=server issuer={} serial=7 cred={cred_hex} !priv? !sign?\n",
            hex16(&ISSUER_ID)
        );
        assert_eq!(node_id_from_ctl(DOM, &line), Some(identity.node_id));
        assert_eq!(node_id_from_ctl("other.dom", &line), None);
        assert_eq!(
            node_id_from_ctl(
                "mesh",
                "key proto=mesh_id dom=mesh role=server node=66244fb5d2f79b5ddcc27b49c2ea3b6d !priv?\n"
            ),
            Some([
                0x66, 0x24, 0x4f, 0xb5, 0xd2, 0xf7, 0x9b, 0x5d, 0xdc, 0xc2, 0x7b, 0x49, 0xc2, 0xea,
                0x3b, 0x6d
            ])
        );
        assert_eq!(
            node_id_from_ctl(
                DOM,
                "key proto=mesh_id dom=lab.r9 node=a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"
            ),
            Some([0xa1; 16])
        );
    }

    #[test]
    fn factotum_rpc_replies_follow_the_full_read_contract() {
        assert!(FACTOTUM_RPC_MIN_READ >= 64);
        assert!(FACTOTUM_RPC_READ_LEN >= FACTOTUM_RPC_MIN_READ);
        assert!(rpc_reply_ok(b"ok"));
        assert!(!rpc_reply_ok(b"phase read"));
        assert!(!rpc_reply_ok(b"ok done "));
        let mut reply = b"ok done ".to_vec();
        reply.extend_from_slice(&[0x5a; 64]);
        assert_eq!(rpc_reply_signature(&reply), Some([0x5a; 64]));
        assert_eq!(rpc_reply_signature(b"ok done "), None);
        let mut short = b"ok done ".to_vec();
        short.extend_from_slice(&[1u8; 63]);
        assert_eq!(rpc_reply_signature(&short), None);
        assert_eq!(rpc_reply_signature(b"done ok"), None);
        assert_eq!(rpc_start_sign("lab.r9"), "start proto=mesh_beacon_sign dom=lab.r9");
        assert_eq!(rpc_start_verify("lab.r9"), "start proto=mesh_beacon_verify dom=lab.r9");
        assert_eq!(rpc_reply_auth(b"ok done ok"), Some("ok"));
        assert_eq!(rpc_reply_auth(b"ok done revoked"), Some("revoked"));
        assert_eq!(rpc_reply_auth(b"ok done bad"), Some("bad"));
        assert_eq!(rpc_reply_auth(b"ok done"), None);
        let line = rpc_write_line(&[1, 2, 3]);
        assert_eq!(line, b"write \x01\x02\x03");
    }

    #[test]
    fn beacon_rejects_traversal_empty_text_disabled_keys_and_keeps_state_on_sign_error() {
        for bad in ["", ".", ".."] {
            assert!(
                BeaconConfig::new([1; 16], DOM, bad, "compute", ISSUER_ID, 1, IdSet64::new(), 564, 4).is_err(),
                "must reject class {bad:?}"
            );
            assert!(
                BeaconConfig::new([1; 16], DOM, "gpu", bad, ISSUER_ID, 1, IdSet64::new(), 564, 4).is_err(),
                "must reject instance {bad:?}"
            );
        }
        let mut traversal_wire = beacon().encode_wire().unwrap();
        traversal_wire[50..66].fill(0);
        traversal_wire[50..52].copy_from_slice(b"..");
        assert_eq!(MeshBeacon::decode_wire(&traversal_wire), Err(WireError::Text));

        struct FailSigner;
        impl Signer for FailSigner {
            fn sign(&self, _tbs: &[u8]) -> Result<[u8; 64], String> {
                Err("transient rpc error".to_string())
            }
        }
        let mut machine = BeaconMachine::new(config(), 1, 0);
        let a = LocalAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 1);
        let first = machine.poll(0, a, &DalekSigner).unwrap().unwrap();
        assert_eq!(first.epoch, 1);

        let b = LocalAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 2)), 1);
        assert!(machine.poll(100, b, &FailSigner).is_err());
        let retry = machine
            .poll(150, b, &DalekSigner)
            .unwrap()
            .expect("retry after signer failure must immediately emit endpoint change");
        assert!(retry.endpoint_changed);
        assert_eq!(retry.epoch, 2);
        assert_eq!(retry.nonce, 2);
    }
}
