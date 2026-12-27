//! `beacon`'s pure core: the 208-byte `MeshBeaconV1` frame, its
//! Ed25519-signed 144-byte To-Be-Signed body, the local endpoint clock and
//! the argument grammar.  The shell in `main.rs` is the only part that
//! touches `/net`, `/mnt/factotum/rpc` and `#l0/ifstats`.
//!
//! `docs/r9-mesh-service-discovery.md` §§2–4, 7.

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crypto::cert::{hash_auth_domain, Ed25519Verifier};

pub const MESH_BEACON_MAGIC: [u8; 6] = *b"R9MSH1";
pub const MESH_BEACON_VERSION: u16 = 1;
pub const MESH_BEACON_TBS_LEN: usize = 144;
pub const MESH_BEACON_LEN: usize = 208;
pub const BEACON_SIGN_DOMAIN: &[u8] = b"r9 mesh beacon sig";
pub const DEFAULT_HOP_LIMIT: u8 = 4;
pub const DEFAULT_BEACON_MS: u64 = 5_000;
pub const MESHSCALE_MAX: u32 = 1000;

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

/// What can be wrong with a candidate frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Length,
    Magic,
    Version,
    Reserved,
    Family,
    Text,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Length => "beacon: frame is not 208 bytes",
            Self::Magic => "beacon: bad R9MSH1 magic",
            Self::Version => "beacon: unsupported version",
            Self::Reserved => "beacon: non-zero reserved field",
            Self::Family => "beacon: bad address family",
            Self::Text => "beacon: bad class/instance text",
        })
    }
}

impl std::error::Error for WireError {}

/// The 208-byte `MeshBeaconV1`: 144 signed bytes then 64 signature bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshBeaconV1 {
    pub magic: [u8; 6],
    pub version: u16,
    pub beacon_epoch: u16,
    pub nonce: u64,
    pub node_id: [u8; 16],
    pub domain_hash: [u8; 16],
    pub res_class: [u8; 16],
    pub res_instance: [u8; 16],
    pub req_group: u64,
    pub cert_serial: u32,
    pub hop_limit: u8,
    pub reserved: [u8; 3],
    pub net_addr: [u8; 16],
    pub port: u16,
    pub addr_family: u8,
    pub reserved2: [u8; 27],
    pub signature: [u8; 64],
}

impl Default for MeshBeaconV1 {
    fn default() -> Self {
        Self {
            magic: MESH_BEACON_MAGIC,
            version: MESH_BEACON_VERSION,
            beacon_epoch: 0,
            nonce: 0,
            node_id: [0; 16],
            domain_hash: [0; 16],
            res_class: [0; 16],
            res_instance: [0; 16],
            req_group: 0,
            cert_serial: 0,
            hop_limit: DEFAULT_HOP_LIMIT,
            reserved: [0; 3],
            net_addr: [0; 16],
            port: 0,
            addr_family: 6,
            reserved2: [0; 27],
            signature: [0; 64],
        }
    }
}

impl MeshBeaconV1 {
    /// The 144 signed bytes.
    pub fn encode_tbs(&self) -> [u8; MESH_BEACON_TBS_LEN] {
        let mut out = [0u8; MESH_BEACON_TBS_LEN];
        out[0..6].copy_from_slice(&self.magic);
        out[6..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..10].copy_from_slice(&self.beacon_epoch.to_le_bytes());
        out[10..18].copy_from_slice(&self.nonce.to_le_bytes());
        out[18..34].copy_from_slice(&self.node_id);
        out[34..50].copy_from_slice(&self.domain_hash);
        out[50..66].copy_from_slice(&self.res_class);
        out[66..82].copy_from_slice(&self.res_instance);
        out[82..90].copy_from_slice(&self.req_group.to_le_bytes());
        out[90..94].copy_from_slice(&self.cert_serial.to_le_bytes());
        out[94] = self.hop_limit;
        out[95..98].copy_from_slice(&self.reserved);
        out[98..114].copy_from_slice(&self.net_addr);
        out[114..116].copy_from_slice(&self.port.to_le_bytes());
        out[116] = self.addr_family;
        out[117..144].copy_from_slice(&self.reserved2);
        out
    }

    /// Parse a 144-byte To-Be-Signed body; the signature stays zero.
    pub fn decode_tbs(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() != MESH_BEACON_TBS_LEN {
            return Err(WireError::Length);
        }
        if buf[0..6] != MESH_BEACON_MAGIC {
            return Err(WireError::Magic);
        }
        let version = u16::from_le_bytes([buf[6], buf[7]]);
        if version != MESH_BEACON_VERSION {
            return Err(WireError::Version);
        }
        if buf[95..98] != [0u8; 3] || buf[117..144] != [0u8; 27] {
            return Err(WireError::Reserved);
        }
        let addr_family = buf[116];
        if !matches!(addr_family, 4 | 6 | 9) {
            return Err(WireError::Family);
        }
        let mut res_class = [0u8; 16];
        res_class.copy_from_slice(&buf[50..66]);
        let mut res_instance = [0u8; 16];
        res_instance.copy_from_slice(&buf[66..82]);
        padded_text(&res_class)?;
        padded_text(&res_instance)?;
        let mut node_id = [0u8; 16];
        node_id.copy_from_slice(&buf[18..34]);
        let mut domain_hash = [0u8; 16];
        domain_hash.copy_from_slice(&buf[34..50]);
        let mut net_addr = [0u8; 16];
        net_addr.copy_from_slice(&buf[98..114]);
        let mut reserved = [0u8; 3];
        reserved.copy_from_slice(&buf[95..98]);
        let mut reserved2 = [0u8; 27];
        reserved2.copy_from_slice(&buf[117..144]);
        Ok(Self {
            magic: MESH_BEACON_MAGIC,
            version,
            beacon_epoch: u16::from_le_bytes([buf[8], buf[9]]),
            nonce: u64::from_le_bytes([
                buf[10], buf[11], buf[12], buf[13], buf[14], buf[15], buf[16], buf[17],
            ]),
            node_id,
            domain_hash,
            res_class,
            res_instance,
            req_group: u64::from_le_bytes([
                buf[82], buf[83], buf[84], buf[85], buf[86], buf[87], buf[88], buf[89],
            ]),
            cert_serial: u32::from_le_bytes([buf[90], buf[91], buf[92], buf[93]]),
            hop_limit: buf[94],
            reserved,
            net_addr,
            port: u16::from_le_bytes([buf[114], buf[115]]),
            addr_family,
            reserved2,
            signature: [0; 64],
        })
    }

    /// The 208-byte wire frame.
    pub fn encode_wire(&self) -> [u8; MESH_BEACON_LEN] {
        let mut out = [0u8; MESH_BEACON_LEN];
        out[..MESH_BEACON_TBS_LEN].copy_from_slice(&self.encode_tbs());
        out[MESH_BEACON_TBS_LEN..].copy_from_slice(&self.signature);
        out
    }

    /// Parse a 208-byte frame, enforcing the fixed layout's invariants.
    pub fn decode_wire(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() != MESH_BEACON_LEN {
            return Err(WireError::Length);
        }
        let mut out = Self::decode_tbs(&buf[..MESH_BEACON_TBS_LEN])?;
        out.signature.copy_from_slice(&buf[MESH_BEACON_TBS_LEN..]);
        Ok(out)
    }

    /// The frame's Ed25519 signature over its 144-byte body.
    pub fn signature_ok(&self, verifier: &dyn Ed25519Verifier, pubkey: &[u8; 32]) -> bool {
        verifier.verify_strict(pubkey, BEACON_SIGN_DOMAIN, &self.encode_tbs(), &self.signature)
    }

    /// The resource class as text (NUL padding dropped).
    pub fn class_text(&self) -> Result<String, WireError> {
        padded_text(&self.res_class)
    }

    /// The resource instance as text (NUL padding dropped).
    pub fn instance_text(&self) -> Result<String, WireError> {
        padded_text(&self.res_instance)
    }

    /// `[addr]!port`, the dial text the discovery daemon uses.
    pub fn dial_text(&self) -> String {
        match addr_from_net(&self.net_addr, self.addr_family) {
            Some(IpAddr::V4(v4)) => format!("{v4}!{}", self.port),
            Some(IpAddr::V6(v6)) => format!("[{v6}]!{}", self.port),
            None => String::new(),
        }
    }
}

fn padded_text(raw: &[u8; 16]) -> Result<String, WireError> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(16);
    if raw[end..].iter().any(|&b| b != 0) {
        return Err(WireError::Text);
    }
    let slice = &raw[..end];
    if end == 0
        || slice == b"."
        || slice == b".."
        || !slice.iter().all(|b| b.is_ascii_graphic() && *b != b'/')
    {
        return Err(WireError::Text);
    }
    String::from_utf8(slice.to_vec()).map_err(|_| WireError::Text)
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
    fn sign(&self, tbs: &[u8; MESH_BEACON_TBS_LEN]) -> Result<[u8; 64], String>;
}

/// One emitted frame.
#[derive(Clone, Copy, Debug)]
pub struct Cycle {
    pub wire: [u8; MESH_BEACON_LEN],
    pub nonce: u64,
    pub epoch: u16,
    /// True when this cycle was forced by an IP or `linkgen` change.
    pub endpoint_changed: bool,
}

/// The beacon's CLI-derived identity.
#[derive(Clone, Debug)]
pub struct BeaconConfig {
    pub node_id: [u8; 16],
    pub domain_hash: [u8; 16],
    pub res_class: [u8; 16],
    pub res_instance: [u8; 16],
    pub req_group: u64,
    pub cert_serial: u32,
    pub port: u16,
    pub hop_limit: u8,
}

impl BeaconConfig {
    pub fn new(
        node_id: [u8; 16],
        dom: &str,
        class: &str,
        instance: &str,
        req_group: u64,
        cert_serial: u32,
        port: u16,
        hop_limit: u8,
    ) -> Result<Self, String> {
        Ok(Self {
            node_id,
            domain_hash: hash_auth_domain(dom),
            res_class: text16(class)?,
            res_instance: text16(instance)?,
            req_group,
            cert_serial,
            port,
            hop_limit,
        })
    }
}

/// The periodic machine: it emits at `5 s / meshscale` and immediately on
/// an IP or `linkgen` change, never keeping the startup endpoint.
pub struct BeaconMachine {
    beacon: MeshBeaconV1,
    period_ms: u64,
    next_due_ms: u64,
    seq: u64,
    last: Option<LocalAddr>,
}

impl BeaconMachine {
    pub fn new(config: BeaconConfig, meshscale: u32, seed_nonce: u64) -> Self {
        let period_ms = beacon_interval_ms(meshscale);
        let beacon = MeshBeaconV1 {
            node_id: config.node_id,
            domain_hash: config.domain_hash,
            res_class: config.res_class,
            res_instance: config.res_instance,
            req_group: config.req_group,
            cert_serial: config.cert_serial,
            port: config.port,
            hop_limit: config.hop_limit,
            nonce: seed_nonce,
            ..MeshBeaconV1::default()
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
        let mut candidate = self.beacon;
        if changed {
            candidate.beacon_epoch = candidate.beacon_epoch.wrapping_add(1).max(1);
        }
        let (addr, family) = net_addr(local.ip);
        candidate.net_addr = addr;
        candidate.addr_family = family;
        let next_seq = self.seq.wrapping_add(1);
        candidate.nonce = next_seq;
        let tbs = candidate.encode_tbs();
        candidate.signature = signer.sign(&tbs)?;
        let wire = candidate.encode_wire();
        self.beacon = candidate;
        self.seq = next_seq;
        self.last = Some(local);
        self.next_due_ms = now_ms.saturating_add(self.period_ms);
        Ok(Some(Cycle {
            wire,
            nonce: self.beacon.nonce,
            epoch: self.beacon.beacon_epoch,
            endpoint_changed: changed,
        }))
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

/// The certified local `mesh_id` identity from factotum's `ctl` key list:
/// `(node_id, cert_serial)`.  An uncertified `node=` attribute is not a
/// substitute for a certified local identity.
pub fn certified_identity_from_ctl(dom: &str, text: &str) -> Option<([u8; 16], u32)> {
    let want_dom = format!("dom={dom}");
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if !fields.contains(&"proto=mesh_id")
            || !fields.contains(&want_dom.as_str())
            || fields.iter().any(|f| f.starts_with("disabled="))
        {
            continue;
        }
        if let Some(hex) = fields.iter().find_map(|f| f.strip_prefix("cert="))
            && let Some(raw) = unhex(hex)
            && let Ok(cert) = crypto::cert::MeshCert::from_bytes(&raw)
        {
            return Some((cert.node_id, cert.serial_id()));
        }
    }
    None
}

/// The local node id from factotum's `ctl` key list: the `mesh_id` line's
/// `cert=` (the certificate carries its node id) or an uncertified
/// `node=` attribute for legacy test feeds.
pub fn node_id_from_ctl(dom: &str, text: &str) -> Option<[u8; 16]> {
    if let Some((node, _)) = certified_identity_from_ctl(dom, text) {
        return Some(node);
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
            && let Some(raw) = unhex(hex)
            && let Ok(node) = raw.try_into()
        {
            return Some(node);
        }
    }
    None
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
    use crypto::cert::{DalekEd25519, Ed25519Signer};

    const SEED: [u8; 32] = [7u8; 32];
    const DOM: &str = "lab.r9";

    struct DalekSigner;

    impl Signer for DalekSigner {
        fn sign(&self, tbs: &[u8; MESH_BEACON_TBS_LEN]) -> Result<[u8; 64], String> {
            Ok(DalekEd25519.sign(&SEED, BEACON_SIGN_DOMAIN, tbs))
        }
    }

    fn pubkey() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&SEED)
    }

    fn config() -> BeaconConfig {
        BeaconConfig::new(
            [0xa4; 16],
            DOM,
            "gpu",
            "compute",
            0x0004,
            101,
            564,
            DEFAULT_HOP_LIMIT,
        )
        .unwrap()
    }

    fn beacon() -> MeshBeaconV1 {
        let c = config();
        let mut b = MeshBeaconV1 {
            node_id: c.node_id,
            domain_hash: c.domain_hash,
            res_class: c.res_class,
            res_instance: c.res_instance,
            req_group: c.req_group,
            cert_serial: c.cert_serial,
            hop_limit: c.hop_limit,
            nonce: 0x0102_0304_0506_0708,
            beacon_epoch: 3,
            port: c.port,
            ..MeshBeaconV1::default()
        };
        let (addr, family) = net_addr(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)));
        b.net_addr = addr;
        b.addr_family = family;
        let tbs = b.encode_tbs();
        b.signature = DalekEd25519.sign(&SEED, BEACON_SIGN_DOMAIN, &tbs);
        b
    }

    #[test]
    fn disc_wire_has_the_exact_208_byte_layout() {
        let b = beacon();
        let tbs = b.encode_tbs();
        assert_eq!(tbs.len(), 144);
        assert_eq!(&tbs[0..6], b"R9MSH1");
        assert_eq!(u16::from_le_bytes([tbs[6], tbs[7]]), 1);
        assert_eq!(u16::from_le_bytes([tbs[8], tbs[9]]), 3);
        assert_eq!(u64::from_le_bytes(tbs[10..18].try_into().unwrap()), b.nonce);
        assert_eq!(&tbs[18..34], &[0xa4; 16]);
        assert_eq!(&tbs[34..50], &hash_auth_domain(DOM));
        assert_eq!(&tbs[50..53], b"gpu");
        assert_eq!(&tbs[53..66], &[0u8; 13]);
        assert_eq!(&tbs[66..73], b"compute");
        assert_eq!(&tbs[73..82], &[0u8; 9]);
        assert_eq!(u64::from_le_bytes(tbs[82..90].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(tbs[90..94].try_into().unwrap()), 101);
        assert_eq!(tbs[94], 4);
        assert_eq!(&tbs[95..98], &[0u8; 3]);
        let mut mapped = [0u8; 16];
        mapped[10] = 0xff;
        mapped[11] = 0xff;
        mapped[12..].copy_from_slice(&[169, 254, 9, 1]);
        assert_eq!(&tbs[98..114], &mapped);
        assert_eq!(u16::from_le_bytes(tbs[114..116].try_into().unwrap()), 564);
        assert_eq!(tbs[116], 4);
        assert_eq!(&tbs[117..144], &[0u8; 27]);
        let wire = b.encode_wire();
        assert_eq!(wire.len(), MESH_BEACON_LEN);
        assert_eq!(&wire[..144], &tbs);
        assert_eq!(&wire[144..], &b.signature);
    }

    #[test]
    fn disc_wire_round_trips_and_verifies() {
        let b = beacon();
        let wire = b.encode_wire();
        let back = MeshBeaconV1::decode_wire(&wire).expect("the frame decodes");
        assert_eq!(back, b);
        assert!(back.signature_ok(&DalekEd25519, &pubkey()));
        assert_eq!(back.class_text().unwrap(), "gpu");
        assert_eq!(back.instance_text().unwrap(), "compute");
        assert_eq!(back.dial_text(), "169.254.9.1!564");
        assert_eq!(back.hop_limit, DEFAULT_HOP_LIMIT);
    }

    #[test]
    fn disc_wire_refuses_every_one_bit_flip() {
        let wire = beacon().encode_wire();
        let key = pubkey();
        for byte in 0..MESH_BEACON_LEN {
            for bit in 0..8 {
                let mut flipped = wire;
                flipped[byte] ^= 1 << bit;
                let ok = match MeshBeaconV1::decode_wire(&flipped) {
                    Ok(parsed) => parsed.signature_ok(&DalekEd25519, &key),
                    Err(_) => false,
                };
                assert!(!ok, "a 1-bit flip at byte {byte} bit {bit} was accepted");
            }
        }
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
        let parsed = MeshBeaconV1::decode_wire(&first.wire).unwrap();
        assert_eq!(parsed.net_addr, net_addr(a.ip).0);
        assert!(parsed.signature_ok(&DalekEd25519, &pubkey()));

        assert!(machine.poll(100, a, &DalekSigner).unwrap().is_none());
        assert!(machine.poll(499, a, &DalekSigner).unwrap().is_none());
        let due = machine.poll(500, a, &DalekSigner).unwrap().expect("the 500 ms cycle");
        assert!(!due.endpoint_changed);
        assert_eq!(due.nonce, 2);

        let b = LocalAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 11)), 1);
        let moved = machine.poll(600, b, &DalekSigner).unwrap().expect("an immediate update");
        assert!(moved.endpoint_changed, "an IP change is never frozen to the startup address");
        assert_eq!(moved.epoch, 2);
        let parsed = MeshBeaconV1::decode_wire(&moved.wire).unwrap();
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
        use crypto::cert::{CertFlags, MeshCert};
        use crypto::noise_ik::{Dh25519, X25519};
        let seed = [3u8; 32];
        let ca = [9u8; 32];
        let public = X25519.pubkey_from_secret(&seed);
        let mut cert = MeshCert::empty();
        cert.version = 1;
        cert.cert_flags = CertFlags::NODE;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 0xFFFFu16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = 7u32.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOM);
        cert.node_id = crypto::noise_ik::node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &ca);
        let line = format!(
            "key proto=mesh_id dom={DOM} role=client !priv=00 cert={}\n",
            cert.to_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        assert_eq!(node_id_from_ctl(DOM, &line), Some(cert.node_id));
        assert_eq!(certified_identity_from_ctl(DOM, &line), Some((cert.node_id, 7)));
        assert_eq!(certified_identity_from_ctl("other.dom", &line), None);
        assert_eq!(
            certified_identity_from_ctl(DOM, "key proto=mesh_id dom=lab.r9 node=a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1\n"),
            None,
            "an uncertified node= line is not a certified local identity"
        );
        assert_eq!(certified_identity_from_ctl(DOM, ""), None);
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
    }

    #[test]
    fn beacon_rejects_traversal_empty_text_disabled_keys_and_keeps_state_on_sign_error() {
        // Empty, ".", and ".." class/instance must be rejected in both BeaconConfig and decode_wire.
        for bad in ["", ".", ".."] {
            assert!(
                BeaconConfig::new([1; 16], DOM, bad, "compute", 0, 1, 564, 4).is_err(),
                "must reject class {bad:?}"
            );
            assert!(
                BeaconConfig::new([1; 16], DOM, "gpu", bad, 0, 1, 564, 4).is_err(),
                "must reject instance {bad:?}"
            );
        }
        let mut traversal_wire = beacon().encode_wire();
        traversal_wire[50..66].fill(0);
        traversal_wire[50..52].copy_from_slice(b"..");
        assert_eq!(MeshBeaconV1::decode_wire(&traversal_wire), Err(WireError::Text));

        // Disabled mesh_id key must be skipped by node_id_from_ctl.
        let ctl = format!(
            "key proto=mesh_id dom={DOM} disabled=by.admin node={}\n\
             key proto=mesh_id dom={DOM} node={}\n",
            "11".repeat(16),
            "22".repeat(16)
        );
        assert_eq!(node_id_from_ctl(DOM, &ctl), Some([0x22; 16]));

        // Transient signer error on IP change must NOT swallow endpoint_changed on retry!
        struct FailSigner;
        impl Signer for FailSigner {
            fn sign(&self, _tbs: &[u8; MESH_BEACON_TBS_LEN]) -> Result<[u8; 64], String> {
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
