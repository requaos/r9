//! `discover`'s pure core: frame validation, anti-replay, relay flooding,
//! the 30 s / 330 s staged health machine, the Roaring CRL view, endpoint
//! roaming and the `/srv` posting, the `/n/dom` projection and its status file.  The shell in `main.rs`
//! owns the `#I` conversations, factotum's RPC files and `/dev/mnt/ctl`.
//!
//! `docs/r9-mesh-service-discovery.md` §§2–6, 8, 10.

#![forbid(unsafe_code)]

pub mod route;

use std::collections::BTreeMap;
use std::net::IpAddr;

use beacon::{addr_from_net, MeshBeaconV1, WireError};
use crypto::cert::{
    hash_auth_domain, CertFlags, DalekEd25519, MeshCert, RoaringCrl, RoaringSet,
};
use route::{DEFAULT_COLD_PRIOR_BPS, RouteMetrics, RouteSelector, TransferClass};

pub const DISCOVERY_PORT: u16 = 9999;
pub const SILENCE_UNHEALTHY_MS: u64 = 30_000;
pub const SILENCE_DEAD_MS: u64 = 330_000;
pub const NONCE_TTL_MS: u64 = 60_000;
pub const MESH_ROUTE_HDR_LEN: usize = 40;
pub const RELAY_DATAGRAM_LEN: usize = MESH_ROUTE_HDR_LEN + 208;
pub const BROADCAST_DST: [u8; 16] = [0xFF; 16];
pub const ROUTE_LANE_CONTROL: u8 = 0;
pub const NOISE_PROLOGUE: &[u8] = b"9P2000.aead/factotum";

/// Why a relayed or origin datagram was dropped before peer processing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    MalformedShim,
    HopLimit,
    Duplicate,
    Replay,
}

/// Bounded structured relay counters for the shell status and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelayCounters {
    pub malformed_shim: u64,
    pub hop_limit: u64,
    pub duplicate: u64,
    pub replay: u64,
    pub relayed: u64,
}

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

/// Decode the `read` step's verdict from `mesh_beacon_verify`.
pub fn rpc_auth_reply(reply: &[u8]) -> Auth {
    match reply {
        b"ok done ok" => Auth::Ok,
        b"ok done revoked" => Auth::Revoked,
        _ => Auth::Bad,
    }
}

/// The discovery policy: one domain, one local identity, one group mask.
#[derive(Clone, Debug)]
pub struct Policy {
    pub dom: String,
    pub domain_hash: [u8; 16],
    pub local_node: [u8; 16],
    pub local_groups: u64,
    pub unhealthy_ms: u64,
    pub dead_ms: u64,
    pub nonce_ttl_ms: u64,
    pub hop_limit: u8,
}

impl Policy {
    pub fn new(dom: &str, local_node: [u8; 16], local_groups: u64, meshscale: u32) -> Self {
        let scale = u64::from(meshscale.clamp(1, 1000));
        Self {
            dom: dom.to_string(),
            domain_hash: hash_auth_domain(dom),
            local_node,
            local_groups,
            unhealthy_ms: (SILENCE_UNHEALTHY_MS / scale).max(1),
            dead_ms: (SILENCE_DEAD_MS / scale).max(2),
            nonce_ttl_ms: (NONCE_TTL_MS / scale).max(1),
            hop_limit: 4,
        }
    }
}

/// One peer's dialing endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Endpoint {
    pub addr: [u8; 16],
    pub port: u16,
    pub family: u8,
}

impl Endpoint {
    pub fn from_beacon(b: &MeshBeaconV1) -> Option<Self> {
        match b.addr_family {
            4 | 6 if b.port != 0 => {
                Some(Endpoint { addr: b.net_addr, port: b.port, family: b.addr_family })
            }
            _ => None,
        }
    }

    pub fn ip(&self) -> Option<IpAddr> {
        addr_from_net(&self.addr, self.family)
    }

    pub fn dial_text(&self) -> Option<String> {
        let ip = self.ip()?;
        Some(match ip {
            IpAddr::V4(v4) => format!("{v4}!{}", self.port),
            IpAddr::V6(v6) => format!("[{v6}]!{}", self.port),
        })
    }
}

/// Why a datagram was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    Length,
    Wire(WireError),
    Domain,
    Family,
    Revoked,
    Replay,
    Signature,
    Acl,
}

/// What factotum says of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Ok,
    Revoked,
    Bad,
}

/// The signature/CRL seam: factotum's `mesh_beacon_verify` RPC in the shell.
pub trait Verifier {
    fn verify(&mut self, frame: &[u8; 208]) -> Auth;
}

/// Strict frame validation with per-node anti-replay and the local CRL.
pub struct Validator {
    policy: Policy,
    highest: BTreeMap<[u8; 16], u64>,
    revoked: RoaringSet,
    last_revoked: Option<u32>,
}

impl Validator {
    pub fn new(policy: Policy) -> Self {
        Self { policy, highest: BTreeMap::new(), revoked: RoaringSet::new(), last_revoked: None }
    }

    /// The serial the last refused frame asserted, for the live CRL prune.
    pub fn take_revoked(&mut self) -> Option<u32> {
        self.last_revoked.take()
    }

    pub fn set_revoked(&mut self, serials: RoaringSet) {
        self.revoked = serials;
    }

    pub fn validate(
        &mut self,
        frame: &[u8],
        verifier: &mut dyn Verifier,
    ) -> Result<MeshBeaconV1, Reject> {
        let beacon = self.validate_signed(frame, verifier)?;
        self.admit_replay(&beacon)?;
        Ok(beacon)
    }

    /// Structural, domain, family, CRL and signature validation only; the
    /// monotonic anti-replay state is checked separately so duplicate
    /// admission can run first.
    pub fn validate_signed(
        &mut self,
        frame: &[u8],
        verifier: &mut dyn Verifier,
    ) -> Result<MeshBeaconV1, Reject> {
        if frame.len() != 208 {
            return Err(Reject::Length);
        }
        let beacon = MeshBeaconV1::decode_wire(frame).map_err(Reject::Wire)?;
        if beacon.domain_hash != self.policy.domain_hash {
            return Err(Reject::Domain);
        }
        if !matches!(beacon.addr_family, 4 | 6) {
            return Err(Reject::Family);
        }
        if self.revoked.contains(beacon.cert_serial) {
            self.last_revoked = Some(beacon.cert_serial);
            return Err(Reject::Revoked);
        }
        let mut wire = [0u8; 208];
        wire.copy_from_slice(frame);
        match verifier.verify(&wire) {
            Auth::Ok => {}
            Auth::Revoked => {
                self.last_revoked = Some(beacon.cert_serial);
                return Err(Reject::Revoked);
            }
            Auth::Bad => return Err(Reject::Signature),
        }
        Ok(beacon)
    }

    /// Enforce the per-node monotonic nonce rule after duplicate admission.
    pub fn admit_replay(&mut self, beacon: &MeshBeaconV1) -> Result<(), Reject> {
        if let Some(&highest) = self.highest.get(&beacon.node_id)
            && beacon.nonce <= highest
        {
            return Err(Reject::Replay);
        }
        self.highest.insert(beacon.node_id, beacon.nonce);
        Ok(())
    }
}

/// Maximum entries kept in one 60 s relay cache window.
const MAX_RELAY_CACHE_ENTRIES: usize = 16_384;

/// The 60 s `(node_id, nonce)` relay cache.
pub struct RelayCache {
    ttl_ms: u64,
    seen: BTreeMap<([u8; 16], u64), u64>,
}

impl RelayCache {
    pub fn new(ttl_ms: u64) -> Self {
        Self { ttl_ms, seen: BTreeMap::new() }
    }

    /// Admit a frame once per TTL window.
    pub fn admit(&mut self, node_id: [u8; 16], nonce: u64, now_ms: u64) -> bool {
        self.prune(now_ms);
        if self.seen.contains_key(&(node_id, nonce)) {
            return false;
        }
        if self.seen.len() >= MAX_RELAY_CACHE_ENTRIES {
            return false;
        }
        self.seen.insert((node_id, nonce), now_ms);
        true
    }

    /// Whether `(node_id, nonce)` is already in the live TTL window.
    pub fn contains(&mut self, node_id: [u8; 16], nonce: u64, now_ms: u64) -> bool {
        self.prune(now_ms);
        self.seen.contains_key(&(node_id, nonce))
    }

    pub fn len(&mut self, now_ms: u64) -> usize {
        self.prune(now_ms);
        self.seen.len()
    }

    pub fn is_empty(&mut self, now_ms: u64) -> bool {
        self.len(now_ms) == 0
    }

    pub fn prune(&mut self, now_ms: u64) {
        let ttl = self.ttl_ms;
        self.seen.retain(|_, &mut at| now_ms.saturating_sub(at) < ttl);
    }
}

/// The outer 40-byte overlay shim (`MeshRouteHeader`): its `hop_limit` is
/// the mutable relay counter; the signed beacon body is never touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteShim {
    pub dst_node: [u8; 16],
    pub src_node: [u8; 16],
    pub payload_len: u32,
    pub path_epoch: u16,
    pub lane: u8,
    pub hop_limit: u8,
}

impl RouteShim {
    pub fn encode(&self) -> [u8; MESH_ROUTE_HDR_LEN] {
        let mut out = [0u8; MESH_ROUTE_HDR_LEN];
        out[0..16].copy_from_slice(&self.dst_node);
        out[16..32].copy_from_slice(&self.src_node);
        out[32..36].copy_from_slice(&self.payload_len.to_le_bytes());
        out[36..38].copy_from_slice(&self.path_epoch.to_le_bytes());
        out[38] = self.lane;
        out[39] = self.hop_limit;
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < MESH_ROUTE_HDR_LEN {
            return None;
        }
        let mut dst_node = [0u8; 16];
        dst_node.copy_from_slice(&buf[0..16]);
        let mut src_node = [0u8; 16];
        src_node.copy_from_slice(&buf[16..32]);
        Some(Self {
            dst_node,
            src_node,
            payload_len: u32::from_le_bytes(buf[32..36].try_into().ok()?),
            path_epoch: u16::from_le_bytes([buf[36], buf[37]]),
            lane: buf[38],
            hop_limit: buf[39],
        })
    }
}

/// Encode one relayed datagram: the 40-byte shim followed by the untouched
/// 208-byte signed body (248 bytes before UDP headers).
pub fn encode_relay_datagram(
    src_node: [u8; 16],
    dst_node: [u8; 16],
    path_epoch: u16,
    lane: u8,
    hop_limit: u8,
    wire: &[u8; 208],
) -> [u8; RELAY_DATAGRAM_LEN] {
    let shim = RouteShim {
        dst_node,
        src_node,
        payload_len: 208,
        path_epoch,
        lane,
        hop_limit,
    };
    let mut datagram = [0u8; RELAY_DATAGRAM_LEN];
    datagram[..MESH_ROUTE_HDR_LEN].copy_from_slice(&shim.encode());
    datagram[MESH_ROUTE_HDR_LEN..].copy_from_slice(wire);
    datagram
}

/// One relay step: `None` at zero.
pub fn relay_hop(hop_limit: u8) -> Option<u8> {
    hop_limit.checked_sub(1)
}

/// `(caller_mask & req_group) == 0` refuses the connection.
pub fn acl_allows(caller_mask: u64, req_group: u64) -> bool {
    req_group == 0 || (caller_mask & req_group) != 0
}

/// Verify a client's `MeshCert` against the Domain Authority root.
pub fn cert_allows(
    cert: &MeshCert,
    ca_pub: &[u8; 32],
    dom: &str,
    epoch: u16,
    crl: &RoaringCrl,
    static_pub: &[u8; 32],
) -> bool {
    cert.verify(
        &DalekEd25519,
        crl,
        &hash_auth_domain(dom),
        ca_pub,
        CertFlags::NODE,
        epoch,
        Some(static_pub),
    )
    .is_ok()
}

/// The health state machine's three phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Unhealthy,
    Dead,
}

/// A peer's stable identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PeerKey {
    pub node_id: [u8; 16],
    pub class: String,
    pub instance: String,
}

/// One discovered peer.
#[derive(Clone, Debug)]
pub struct Peer {
    pub key: PeerKey,
    pub srv_name: String,
    pub project_path: String,
    pub endpoint: Endpoint,
    pub cert_serial: u32,
    pub replica: u32,
    pub last_seen_ms: u64,
    pub health: Health,
    pub channel_open: bool,
    pub auth_generation: u32,
    pub cap_grant: [u8; 32],
    pub next_probe_ms: u64,
    pub routes: RouteSelector,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.cap_grant.fill(0);
        core::hint::black_box(&self.cap_grant);
    }
}

/// What the shell does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Dial {
        key: PeerKey,
        srv_name: String,
        project_path: String,
        endpoint: Endpoint,
        cert_serial: u32,
    },
    Rebind {
        key: PeerKey,
        mount_id: u32,
        endpoint: Endpoint,
        srv_name: String,
        project_path: String,
    },
    Status {
        srv_name: String,
        path: String,
        text: String,
    },
    Project {
        path: String,
        text: String,
    },
    PruneSrv {
        srv_name: String,
    },
    PruneProject {
        path: String,
    },
    SetHealth {
        replica: u32,
        up: bool,
    },
    Probe {
        node_id: [u8; 16],
        endpoint: Endpoint,
    },
    Relay {
        wire: [u8; 208],
        src_node: [u8; 16],
        dst_node: [u8; 16],
        path_epoch: u16,
        lane: u8,
        hop_left: u8,
    },
    CloseChannel {
        node_id: [u8; 16],
    },
    ZeroizeGrants {
        node_id: [u8; 16],
    },
}

/// The discovery state machine.
pub struct Discovery {
    policy: Policy,
    validator: Validator,
    relay: RelayCache,
    peers: BTreeMap<PeerKey, Peer>,
    mount_id: u32,
    counters: RelayCounters,
    last_drop: Option<DropReason>,
    last_drop_peer: Option<([u8; 16], u64)>,
}

impl Discovery {
    pub fn new(policy: Policy) -> Self {
        Self {
            validator: Validator::new(policy.clone()),
            relay: RelayCache::new(policy.nonce_ttl_ms),
            policy,
            peers: BTreeMap::new(),
            mount_id: 1,
            counters: RelayCounters::default(),
            last_drop: None,
            last_drop_peer: None,
        }
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn relay_counters(&self) -> RelayCounters {
        self.counters
    }

    pub fn counters(&self) -> RelayCounters {
        self.counters
    }

    pub fn last_drop(&self) -> Option<DropReason> {
        self.last_drop
    }

    /// The `(origin node_id, nonce)` of the last authenticated drop, when
    /// the dropped frame had been parsed before the drop.
    pub fn last_drop_peer(&self) -> Option<([u8; 16], u64)> {
        self.last_drop_peer
    }

    fn drop_for(&mut self, reason: DropReason) {
        self.last_drop = Some(reason);
        match reason {
            DropReason::MalformedShim => self.counters.malformed_shim += 1,
            DropReason::HopLimit => self.counters.hop_limit += 1,
            DropReason::Duplicate => self.counters.duplicate += 1,
            DropReason::Replay => self.counters.replay += 1,
        }
    }

    pub fn set_mount_id(&mut self, mount_id: u32) {
        self.mount_id = mount_id;
    }

    pub fn peers(&self) -> impl Iterator<Item = &Peer> {
        self.peers.values()
    }

    pub fn peer(&self, key: &PeerKey) -> Option<&Peer> {
        self.peers.get(key)
    }

    /// One received datagram: parse raw or shimmed frame, validate the
    /// signed body, apply duplicate admission then anti-replay, relay once
    /// with the mutable shim hop count, then update the peer.
    pub fn on_datagram(
        &mut self,
        frame: &[u8],
        now_ms: u64,
        verifier: &mut dyn Verifier,
    ) -> Vec<Action> {
        self.last_drop_peer = None;
        let (body, shim) = if frame.len() == 208 {
            (frame, None)
        } else if frame.len() == RELAY_DATAGRAM_LEN {
            let Some(shim) = RouteShim::decode(&frame[..MESH_ROUTE_HDR_LEN]) else {
                self.drop_for(DropReason::MalformedShim);
                return Vec::new();
            };
            if shim.payload_len != 208
                || shim.lane != ROUTE_LANE_CONTROL
                || (shim.dst_node != BROADCAST_DST && shim.dst_node != self.policy.local_node)
            {
                self.drop_for(DropReason::MalformedShim);
                return Vec::new();
            }
            if shim.hop_limit == 0 {
                self.drop_for(DropReason::HopLimit);
                return Vec::new();
            }
            (&frame[MESH_ROUTE_HDR_LEN..], Some(shim))
        } else {
            self.drop_for(DropReason::MalformedShim);
            return Vec::new();
        };
        let beacon = match self.validator.validate_signed(body, verifier) {
            Ok(beacon) => beacon,
            Err(Reject::Revoked) => {
                let Some(serial) = self.validator.take_revoked() else {
                    return Vec::new();
                };
                return self.revoke_serial(serial, now_ms);
            }
            Err(_) => {
                self.drop_for(DropReason::MalformedShim);
                return Vec::new();
            }
        };
        let incoming_hop = shim.map(|s| s.hop_limit).unwrap_or(beacon.hop_limit);
        if incoming_hop == 0 {
            self.last_drop_peer = Some((beacon.node_id, beacon.nonce));
            self.drop_for(DropReason::HopLimit);
            return Vec::new();
        }
        if self.relay.contains(beacon.node_id, beacon.nonce, now_ms) {
            self.last_drop_peer = Some((beacon.node_id, beacon.nonce));
            self.drop_for(DropReason::Duplicate);
            return Vec::new();
        }
        if let Err(Reject::Replay) = self.validator.admit_replay(&beacon) {
            self.last_drop_peer = Some((beacon.node_id, beacon.nonce));
            self.drop_for(DropReason::Replay);
            return Vec::new();
        }
        if !self.relay.admit(beacon.node_id, beacon.nonce, now_ms) {
            self.last_drop_peer = Some((beacon.node_id, beacon.nonce));
            self.drop_for(DropReason::Duplicate);
            return Vec::new();
        }
        let mut actions = Vec::new();
        if let Some(next_hop) = relay_hop(incoming_hop) {
            let mut wire = [0u8; 208];
            wire.copy_from_slice(body);
            let src_node = shim.map(|s| s.src_node).unwrap_or(beacon.node_id);
            let dst_node = shim.map(|s| s.dst_node).unwrap_or(BROADCAST_DST);
            let path_epoch = shim.map(|s| s.path_epoch).unwrap_or(0);
            actions.push(Action::Relay {
                wire,
                src_node,
                dst_node,
                path_epoch,
                lane: ROUTE_LANE_CONTROL,
                hop_left: next_hop,
            });
            self.counters.relayed += 1;
        }
        let Some(endpoint) = Endpoint::from_beacon(&beacon) else {
            return actions;
        };
        let (Ok(class), Ok(instance)) = (beacon.class_text(), beacon.instance_text()) else {
            return actions;
        };
        let key = PeerKey { node_id: beacon.node_id, class, instance };
        if let Some(peer) = self.peers.get_mut(&key) {
            if !acl_allows(self.policy.local_groups, beacon.req_group) {
                return actions;
            }
            let endpoint_changed = peer.endpoint != endpoint;
            peer.last_seen_ms = now_ms;
            peer.cert_serial = beacon.cert_serial;
            if !peer.channel_open {
                peer.endpoint = endpoint;
                peer.routes.set_active_endpoint(endpoint, None, now_ms);
                actions.push(Action::Dial {
                    key,
                    srv_name: peer.srv_name.clone(),
                    project_path: peer.project_path.clone(),
                    endpoint,
                    cert_serial: beacon.cert_serial,
                });
                return actions;
            }
            if endpoint_changed {
                peer.endpoint = endpoint;
                peer.routes.set_active_endpoint(endpoint, None, now_ms);
                peer.auth_generation = peer.auth_generation.wrapping_add(1);
                actions.push(Action::Rebind {
                    key: key.clone(),
                    mount_id: self.mount_id,
                    endpoint,
                    srv_name: peer.srv_name.clone(),
                    project_path: peer.project_path.clone(),
                });
            }
            if peer.health != Health::Healthy || endpoint_changed {
                peer.health = Health::Healthy;
                actions.push(Action::Status {
                    srv_name: peer.srv_name.clone(),
                    path: status_path(&peer.project_path),
                    text: status_text(Health::Healthy, 0),
                });
                actions.push(Action::Project {
                    path: peer.project_path.clone(),
                    text: project_text(peer),
                });
                actions.push(Action::SetHealth { replica: peer.replica, up: true });
            }
            return actions;
        }
        if !acl_allows(self.policy.local_groups, beacon.req_group) {
            return actions;
        }
        let srv_name = srv_name(&key.node_id, &key.class, &key.instance);
        let project_path = project_path(&self.policy.dom, &key.class, &key.instance, &key.node_id);
        let peer = Peer {
            key: key.clone(),
            srv_name: srv_name.clone(),
            project_path: project_path.clone(),
            endpoint,
            cert_serial: beacon.cert_serial,
            replica: replica_id(beacon.cert_serial),
            last_seen_ms: now_ms,
            health: Health::Unhealthy,
            channel_open: false,
            auth_generation: 0,
            cap_grant: [0; 32],
            next_probe_ms: now_ms.saturating_add((self.policy.unhealthy_ms / 2).max(1)),
            routes: {
                let mut routes = RouteSelector::new();
                routes.set_active_endpoint(endpoint, None, now_ms);
                routes
            },
        };
        self.peers.insert(key.clone(), peer);
        actions.push(Action::Dial {
            key,
            srv_name,
            project_path,
            endpoint,
            cert_serial: beacon.cert_serial,
        });
        actions
    }

    /// Feed one authenticated route-telemetry sample into this peer's
    /// bounded scorer and return a real `Rebind`/`Project` action when a
    /// better route wins after explicit priority, isolation, dwell, and
    /// hysteresis checks.
    pub fn report_route_metrics(
        &mut self,
        key: &PeerKey,
        metrics: RouteMetrics,
        transfer: TransferClass,
        now_ms: u64,
    ) -> Vec<Action> {
        let mount_id = self.mount_id;
        let isolation = metrics.isolation;
        let Some(peer) = self.peers.get_mut(key) else {
            return Vec::new();
        };
        if peer.routes.observe(metrics, transfer, now_ms).is_err() {
            return Vec::new();
        }
        if !peer.channel_open {
            return Vec::new();
        }
        let Some(choice) = peer.routes.select(
            transfer,
            DEFAULT_COLD_PRIOR_BPS,
            now_ms,
            isolation,
        ) else {
            return Vec::new();
        };
        if !choice.switched || choice.endpoint == peer.endpoint {
            return Vec::new();
        }
        peer.endpoint = choice.endpoint;
        peer.auth_generation = peer.auth_generation.wrapping_add(1);
        vec![
            Action::Rebind {
                key: key.clone(),
                mount_id,
                endpoint: choice.endpoint,
                srv_name: peer.srv_name.clone(),
                project_path: peer.project_path.clone(),
            },
            Action::Project {
                path: peer.project_path.clone(),
                text: project_text(peer),
            },
        ]
    }

    /// The shell's successful 1-RTT Noise dial.
    pub fn confirm_authenticated(
        &mut self,
        key: &PeerKey,
        now_ms: u64,
        cap_grant: [u8; 32],
    ) -> Vec<Action> {
        let Some(peer) = self.peers.get_mut(key) else {
            return Vec::new();
        };
        peer.health = Health::Healthy;
        peer.channel_open = true;
        peer.last_seen_ms = now_ms;
        peer.cap_grant = cap_grant;
        peer.routes
            .set_active_endpoint(peer.endpoint, None, now_ms);
        vec![
            Action::Status {
                srv_name: peer.srv_name.clone(),
                path: status_path(&peer.project_path),
                text: status_text(Health::Healthy, 0),
            },
            Action::Project { path: peer.project_path.clone(), text: project_text(peer) },
            Action::SetHealth { replica: peer.replica, up: true },
        ]
    }

    /// The staged lifecycle.
    pub fn evaluate(&mut self, now_ms: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut dead = Vec::new();
        let unhealthy = self.policy.unhealthy_ms;
        let dead_after = self.policy.dead_ms;
        for (key, peer) in self.peers.iter_mut() {
            let silence = now_ms.saturating_sub(peer.last_seen_ms);
            if silence >= dead_after {
                peer.health = Health::Dead;
                dead.push(key.clone());
            } else if silence >= unhealthy {
                if peer.health == Health::Healthy {
                    peer.health = Health::Unhealthy;
                    actions.push(Action::Status {
                        srv_name: peer.srv_name.clone(),
                        path: status_path(&peer.project_path),
                        text: status_text(Health::Unhealthy, silence),
                    });
                    actions.push(Action::SetHealth { replica: peer.replica, up: false });
                    actions.push(Action::Probe { node_id: peer.key.node_id, endpoint: peer.endpoint });
                } else if peer.health == Health::Unhealthy && now_ms >= peer.next_probe_ms {
                    actions.push(Action::Probe { node_id: peer.key.node_id, endpoint: peer.endpoint });
                    peer.next_probe_ms = now_ms.saturating_add((unhealthy / 2).max(1));
                }
            }
        }
        for key in dead {
            if let Some(peer) = self.peers.remove(&key) {
                actions.push(Action::PruneSrv { srv_name: peer.srv_name.clone() });
                actions.push(Action::PruneProject { path: peer.project_path.clone() });
                actions.push(Action::SetHealth { replica: peer.replica, up: false });
                actions.push(Action::CloseChannel { node_id: peer.key.node_id });
                actions.push(Action::ZeroizeGrants { node_id: peer.key.node_id });
            }
        }
        actions
    }

    /// Revoke one serial at once (the live `done revoked` hot path).
    pub fn revoke_serial(&mut self, serial: u32, now_ms: u64) -> Vec<Action> {
        let mut values = self.validator.revoked.values().to_vec();
        values.push(serial);
        let serials = RoaringSet::from_values(values);
        self.apply_crl(&serials, now_ms)
    }

    /// Reload the serial bitmap from `revoked.roar` and prune at once.
    /// This parses the optional `R9CR` header without verifying its signature.
    pub fn reload_crl_bytes(&mut self, raw: &[u8], now_ms: u64) -> Result<Vec<Action>, String> {
        let serials = if raw.len() >= 144 && &raw[0..4] == b"R9CR" {
            let len = u32::from_le_bytes([raw[40], raw[41], raw[42], raw[43]]) as usize;
            let end = 144usize
                .checked_add(len)
                .filter(|end| *end <= raw.len())
                .ok_or_else(|| "revoked.roar: truncated serials body".to_string())?;
            RoaringSet::from_bytes(&raw[144..end])
                .map_err(|e| format!("revoked.roar: {e:?}"))?
        } else {
            RoaringSet::from_bytes(raw).map_err(|e| format!("revoked.roar: {e:?}"))?
        };
        Ok(self.apply_crl(&serials, now_ms))
    }

    /// Apply a serials set and prune every matching peer.
    pub fn apply_crl(&mut self, serials: &RoaringSet, now_ms: u64) -> Vec<Action> {
        let _ = now_ms;
        self.validator.set_revoked(serials.clone());
        let revoked: Vec<PeerKey> = self
            .peers
            .iter()
            .filter(|(_, peer)| serials.contains(peer.cert_serial))
            .map(|(key, _)| key.clone())
            .collect();
        let mut actions = Vec::new();
        for key in revoked {
            if let Some(peer) = self.peers.remove(&key) {
                actions.push(Action::PruneSrv { srv_name: peer.srv_name.clone() });
                actions.push(Action::PruneProject { path: peer.project_path.clone() });
                actions.push(Action::SetHealth { replica: peer.replica, up: false });
                actions.push(Action::CloseChannel { node_id: peer.key.node_id });
                actions.push(Action::ZeroizeGrants { node_id: peer.key.node_id });
            }
        }
        actions
    }
}

/// The `/srv` name: 32 hex node id, class, instance.
pub fn srv_name(node_id: &[u8; 16], class: &str, instance: &str) -> String {
    format!("{}_{}_{}", hex16(node_id), class, instance)
}

/// The `/n/dom` projection.
pub fn project_path(dom: &str, class: &str, instance: &str, node_id: &[u8; 16]) -> String {
    format!("/n/dom/{dom}/services/{class}/{instance}/{}", hex16(node_id))
}

/// The status file beside the projection: devsrv takes only fd numbers,
/// so status text cannot live in `/srv`.
pub fn status_path(project_path: &str) -> String {
    format!("{project_path}.status")
}

/// `healthy route=…` / `unhealthy silence=…s`.
pub fn status_text(health: Health, silence_ms: u64) -> String {
    match health {
        Health::Healthy => "healthy route=direct\n".to_string(),
        Health::Unhealthy => format!("unhealthy silence={}s\n", silence_ms / 1000),
        Health::Dead => format!("dead silence={}s\n", silence_ms / 1000),
    }
}

fn project_text(peer: &Peer) -> String {
    format!(
        "node={}\nendpoint={}\nstatus={}\nserial={}\n",
        hex16(&peer.key.node_id),
        peer.endpoint.dial_text().unwrap_or_default(),
        match peer.health {
            Health::Healthy => "healthy",
            Health::Unhealthy => "unhealthy",
            Health::Dead => "dead",
        },
        peer.cert_serial
    )
}

fn replica_id(serial: u32) -> u32 {
    serial
}

pub fn hex16(bytes: &[u8; 16]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(32);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Pick the local unicast addresses from `/net/ipselftab` (v4 first).
pub fn parse_selftab(text: &str) -> (Option<IpAddr>, Option<IpAddr>) {
    let mut v4 = None;
    let mut v6 = None;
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
                if v6.is_none() || (v.is_unicast_link_local() && v6.is_some()) {
                    v6 = Some(ip);
                }
            }
            _ => {}
        }
    }
    (v4, v6)
}

/// All local unicast addresses from `/net/ipselftab` (v4 first, then v6).
pub fn parse_selftab_all(text: &str) -> Vec<IpAddr> {
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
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
                if !v4.contains(&ip) {
                    v4.push(ip);
                }
            }
            IpAddr::V6(v) if !v.is_unspecified() && !v.is_multicast() => {
                if !v6.contains(&ip) {
                    v6.push(ip);
                }
            }
            _ => {}
        }
    }
    v4.extend(v6);
    v4
}

/// The `linkgen: N` line of `#l0/ifstats`.
pub fn parse_linkgen(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("linkgen:"))
        .and_then(|v| v.trim().parse::<u64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    use beacon::{net_addr, BEACON_SIGN_DOMAIN, DEFAULT_HOP_LIMIT};
    use crypto::cert::{DalekEd25519, Ed25519Signer};
    use crypto::noise_ik::{
        ClientAuthPayload, Dh25519, InitiatorHandshake, ResponderHandshake, X25519, MSG1_LEN,
        MSG2_LEN, AUTH_FLAG_HAS_CERT,
    };

    const DOM: &str = "lab.r9";
    const NODE_A: [u8; 16] = [0xa1; 16];
    const NODE_B: [u8; 16] = [0xb2; 16];

    struct KeyVerifier {
        pubkey: [u8; 32],
    }

    impl Verifier for KeyVerifier {
        fn verify(&mut self, frame: &[u8; 208]) -> Auth {
            match MeshBeaconV1::decode_wire(frame) {
                Ok(b) if b.signature_ok(&DalekEd25519, &self.pubkey) => Auth::Ok,
                _ => Auth::Bad,
            }
        }
    }

    fn policy() -> Policy {
        Policy::new(DOM, NODE_B, 0x0004, 1)
    }

    fn signed_frame(
        node_id: [u8; 16],
        nonce: u64,
        ip: IpAddr,
        port: u16,
        req_group: u64,
        serial: u32,
        epoch: u16,
    ) -> ([u8; 208], [u8; 32]) {
        let seed = [7u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let mut b = MeshBeaconV1 {
            node_id,
            domain_hash: hash_auth_domain(DOM),
            req_group,
            cert_serial: serial,
            nonce,
            beacon_epoch: epoch,
            port,
            hop_limit: DEFAULT_HOP_LIMIT,
            ..MeshBeaconV1::default()
        };
        b.res_class[..3].copy_from_slice(b"gpu");
        b.res_instance[..7].copy_from_slice(b"compute");
        let (addr, family) = net_addr(ip);
        b.net_addr = addr;
        b.addr_family = family;
        let tbs = b.encode_tbs();
        b.signature = DalekEd25519.sign(&seed, BEACON_SIGN_DOMAIN, &tbs);
        (b.encode_wire(), pubkey)
    }

    fn verifier(pubkey: [u8; 32]) -> KeyVerifier {
        KeyVerifier { pubkey }
    }

    #[test]
    fn test_mesh_disc_wire() {
        let (frame, key) = signed_frame(
            NODE_A,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        let mut v = Validator::new(policy());
        let mut auth = verifier(key);
        let b = v.validate(&frame, &mut auth).expect("the exact frame validates");
        assert_eq!(b.node_id, NODE_A);
        assert_eq!(b.dial_text(), "169.254.9.1!564");

        let mut flipped = frame;
        flipped[200] ^= 1;
        assert!(matches!(v.validate(&flipped, &mut auth), Err(Reject::Signature)));

        let mut tampered = frame;
        tampered[100] ^= 1;
        assert!(matches!(v.validate(&tampered, &mut auth), Err(Reject::Signature)));

        assert!(matches!(v.validate(&frame, &mut auth), Err(Reject::Replay)));

        let mut wrong = frame;
        wrong[34] ^= 0x80;
        assert!(matches!(v.validate(&wrong, &mut auth), Err(Reject::Domain)));

        assert!(matches!(v.validate(&frame[..207], &mut auth), Err(Reject::Length)));
    }

    fn signed_frame_with_hop(
        node_id: [u8; 16],
        nonce: u64,
        hop_limit: u8,
        serial: u32,
        epoch: u16,
    ) -> ([u8; 208], [u8; 32]) {
        let seed = [7u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let mut b = MeshBeaconV1 {
            node_id,
            domain_hash: hash_auth_domain(DOM),
            req_group: 0x0004,
            cert_serial: serial,
            nonce,
            beacon_epoch: epoch,
            port: 564,
            hop_limit,
            ..MeshBeaconV1::default()
        };
        b.res_class[..3].copy_from_slice(b"gpu");
        b.res_instance[..7].copy_from_slice(b"compute");
        let (addr, family) = net_addr(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)));
        b.net_addr = addr;
        b.addr_family = family;
        let tbs = b.encode_tbs();
        b.signature = DalekEd25519.sign(&seed, BEACON_SIGN_DOMAIN, &tbs);
        (b.encode_wire(), pubkey)
    }

    #[test]
    fn test_mesh_relay_shim_chain_duplicate_and_zero_hop() {
        let (raw, key) = signed_frame_with_hop(NODE_A, 11, 3, 101, 1);
        let mut auth = verifier(key);
        let mut b = Discovery::new(policy());
        let actions_b = b.on_datagram(&raw, 0, &mut auth);
        let Action::Relay { wire, src_node, dst_node, lane, hop_left, .. } = actions_b
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        assert_eq!(hop_left, 2);
        assert_eq!(lane, ROUTE_LANE_CONTROL);
        assert_eq!(src_node, NODE_A);
        assert_eq!(dst_node, BROADCAST_DST);
        assert_eq!(&wire, &raw);
        let datagram_b = encode_relay_datagram(
            src_node,
            dst_node,
            0,
            lane,
            hop_left,
            &wire,
        );
        assert_eq!(datagram_b.len(), 248);
        assert_eq!(&datagram_b[40..], &raw);

        // A duplicate of the raw beacon is dropped before peer processing or relay.
        let duplicate = b.on_datagram(&raw, 10, &mut auth);
        assert!(duplicate.iter().all(|a| !matches!(a, Action::Dial { .. } | Action::Relay { .. })));
        assert_eq!(b.relay_counters().duplicate, 1);
        assert_eq!(b.last_drop(), Some(DropReason::Duplicate));
        assert_eq!(b.last_drop_peer(), Some((NODE_A, 11)));
        assert_eq!(b.peers().count(), 1);

        let mut c = Discovery::new(policy());
        let actions_c = c.on_datagram(&datagram_b, 0, &mut auth);
        let Action::Relay { hop_left: hop_c, .. } = actions_c
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        assert_eq!(hop_c, 1);
        let Action::Relay { wire: wire2, src_node: src2, dst_node: dst2, lane: lane2, .. } =
            actions_c
                .iter()
                .find(|a| matches!(a, Action::Relay { .. }))
                .unwrap()
                .clone()
        else {
            unreachable!()
        };
        let datagram_c = encode_relay_datagram(src2, dst2, 0, lane2, hop_c, &wire2);
        let mut d = Discovery::new(policy());
        let actions_d = d.on_datagram(&datagram_c, 0, &mut auth);
        let Action::Relay { hop_left: hop_d, .. } = actions_d
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        assert_eq!(hop_d, 0);
        let Action::Relay { wire: wire3, src_node: src3, dst_node: dst3, lane: lane3, .. } =
            actions_d
                .iter()
                .find(|a| matches!(a, Action::Relay { .. }))
                .unwrap()
                .clone()
        else {
            unreachable!()
        };
        let zero = encode_relay_datagram(src3, dst3, 0, lane3, hop_d, &wire3);
        let mut e = Discovery::new(policy());
        let dropped = e.on_datagram(&zero, 0, &mut auth);
        assert!(dropped.is_empty());
        assert_eq!(e.relay_counters().hop_limit, 1);
        assert_eq!(e.last_drop(), Some(DropReason::HopLimit));
        assert_eq!(e.peers().count(), 0);

        // Malformed shim, wrong lane/destination, truncated frame and tampered body fail closed.
        let mut bad_len = datagram_b;
        bad_len[32..36].copy_from_slice(&207u32.to_le_bytes());
        let mut f = Discovery::new(policy());
        assert!(f.on_datagram(&bad_len, 0, &mut auth).is_empty());
        assert_eq!(f.relay_counters().malformed_shim, 1);
        let mut tampered = raw;
        tampered[100] ^= 0x01;
        let mut g = Discovery::new(policy());
        assert!(g.on_datagram(&tampered, 0, &mut auth).is_empty());
        assert_eq!(g.peers().count(), 0);
        assert!(g.on_datagram(&raw[..207], 0, &mut auth).is_empty());
        assert_eq!(g.relay_counters().malformed_shim, 2);
    }

    struct CountingVerifier {
        pubkey: [u8; 32],
        calls: usize,
    }

    impl Verifier for CountingVerifier {
        fn verify(&mut self, frame: &[u8; 208]) -> Auth {
            self.calls += 1;
            match MeshBeaconV1::decode_wire(frame) {
                Ok(b) if b.signature_ok(&DalekEd25519, &self.pubkey) => Auth::Ok,
                _ => Auth::Bad,
            }
        }
    }

    #[test]
    fn test_mesh_relay_shim_duplicate_before_peer_and_bounds_coalesce() {
        let (raw, key) = signed_frame_with_hop(NODE_A, 21, 3, 101, 1);
        let mut auth = verifier(key);
        let mut b = Discovery::new(policy());
        let first = b.on_datagram(&raw, 0, &mut auth);
        assert!(first.iter().any(|a| matches!(a, Action::Relay { hop_left: 2, .. })));
        let peer_key = PeerKey {
            node_id: NODE_A,
            class: "gpu".to_string(),
            instance: "compute".to_string(),
        };
        let seen_before = b.peer(&peer_key).unwrap().last_seen_ms;

        let Action::Relay { wire, src_node, dst_node, path_epoch, lane, hop_left } = first
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        assert_eq!((src_node, dst_node, path_epoch, lane, hop_left), (NODE_A, BROADCAST_DST, 0, 0, 2));
        let shimmed = encode_relay_datagram(src_node, dst_node, 1, lane, hop_left, &wire);
        assert_eq!(shimmed[39], 2);
        assert_eq!(shimmed[40 + 94], 3, "the signed body hop_limit is untouched");
        assert_eq!(&shimmed[40..], &raw);

        // C receives B's shim once, relays hop 1, and a second copy of the
        // same nonce is a duplicate before any peer or relay side effect.
        let mut c = Discovery::new(policy());
        let c_first = c.on_datagram(&shimmed, 100, &mut auth);
        let c_relay = c_first
            .iter()
            .find_map(|a| match a {
                Action::Relay { hop_left, src_node, dst_node, path_epoch, lane, .. } => {
                    Some((*hop_left, *src_node, *dst_node, *path_epoch, *lane))
                }
                _ => None,
            })
            .expect("C relays B's shim");
        assert_eq!(c_relay, (1, NODE_A, BROADCAST_DST, 1, 0));
        assert!(c_first.iter().any(|a| matches!(a, Action::Dial { .. })));
        assert_eq!(c.peers().count(), 1);
        let last_seen = c.peer(&peer_key).unwrap().last_seen_ms;
        let relayed_before = c.relay_counters().relayed;

        let duplicate = c.on_datagram(&shimmed, 200, &mut auth);
        assert!(duplicate.is_empty(), "duplicate is not relayed or re-dialed: {duplicate:?}");
        assert_eq!(c.relay_counters().duplicate, 1);
        assert_eq!(c.relay_counters().replay, 0, "duplicate admission precedes anti-replay");
        assert_eq!(c.relay_counters().relayed, relayed_before);
        assert_eq!(c.last_drop(), Some(DropReason::Duplicate));
        assert_eq!(c.last_drop_peer(), Some((NODE_A, 21)));
        assert_eq!(c.peers().count(), 1);
        assert_eq!(c.peer(&peer_key).unwrap().last_seen_ms, last_seen);

        let src = c_relay.1;
        let dst = c_relay.2;
        let win = c_relay.4;
        let c_wire = match &c_first {
            actions => {
                let Action::Relay { wire, .. } = actions
                    .iter()
                    .find(|a| matches!(a, Action::Relay { .. }))
                    .unwrap()
                else {
                    unreachable!()
                };
                *wire
            }
        };
        let c_dg = encode_relay_datagram(src, dst, 1, win, 1, &c_wire);
        let mut d = Discovery::new(policy());
        let d_actions = d.on_datagram(&c_dg, 0, &mut auth);
        let Action::Relay { hop_left: d_hop, src_node: d_src, dst_node: d_dst, .. } = d_actions
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        assert_eq!((d_hop, d_src, d_dst), (0, NODE_A, BROADCAST_DST));
        assert_eq!(d.relay_counters().relayed, 1);

        // The zero-hop shim from D is dropped by its receiver before body
        // verification or any peer/cache side effect.
        let Action::Relay { wire: d_wire, lane: d_lane, .. } = d_actions
            .iter()
            .find(|a| matches!(a, Action::Relay { .. }))
            .unwrap()
            .clone()
        else {
            unreachable!()
        };
        let zero = encode_relay_datagram(d_src, d_dst, 1, d_lane, 0, &d_wire);
        assert_eq!(zero[39], 0);
        assert_eq!(&zero[40..], &raw);
        let mut counting = CountingVerifier { pubkey: key, calls: 0 };
        let mut e = Discovery::new(policy());
        let dropped = e.on_datagram(&zero, 0, &mut counting);
        assert!(dropped.is_empty());
        assert_eq!(counting.calls, 0, "zero-hop shim is dropped before verification");
        assert_eq!(e.relay_counters().hop_limit, 1);
        assert_eq!(e.relay_counters().relayed, 0);
        assert_eq!(e.peers().count(), 0);
        assert_eq!(e.last_drop(), Some(DropReason::HopLimit));
        assert_eq!(e.last_drop_peer(), None);

        // B still holds its peer and only relayed its own first copy.
        assert_eq!(b.peers().count(), 1);
        assert_eq!(b.peer(&peer_key).unwrap().last_seen_ms, seen_before);
    }

    #[test]
    fn test_mesh_relay_monotonic_antireplay_after_duplicate_admission() {
        let seed = [7u8; 32];
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let mut auth = CountingVerifier { pubkey, calls: 0 };
        let (newer, _) = signed_frame_with_hop(NODE_A, 30, 3, 101, 1);
        let (older, _) = signed_frame_with_hop(NODE_A, 29, 3, 101, 1);
        let mut d = Discovery::new(policy());
        let accepted = d.on_datagram(&newer, 0, &mut auth);
        assert!(accepted.iter().any(|a| matches!(a, Action::Relay { .. })));
        assert_eq!(d.peers().count(), 1);

        let duplicate = d.on_datagram(&newer, 1, &mut auth);
        assert!(duplicate.is_empty());
        assert_eq!(d.relay_counters().duplicate, 1);
        assert_eq!(d.relay_counters().replay, 0);
        assert_eq!(d.last_drop(), Some(DropReason::Duplicate));

        let relayed_before = d.relay_counters().relayed;
        let last_seen_before = d
            .peers()
            .next()
            .unwrap()
            .last_seen_ms;
        let replay = d.on_datagram(&older, 2, &mut auth);
        assert!(replay.is_empty(), "an older unseen nonce is rejected as Replay: {replay:?}");
        assert_eq!(d.relay_counters().replay, 1);
        assert_eq!(d.relay_counters().duplicate, 1, "duplicate stays distinct from replay");
        assert_eq!(d.relay_counters().relayed, relayed_before);
        assert_eq!(d.last_drop(), Some(DropReason::Replay));
        assert_eq!(d.last_drop_peer(), Some((NODE_A, 29)));
        assert_eq!(d.peers().next().unwrap().last_seen_ms, last_seen_before);

        // A fresh higher nonce is admitted and its duplicate is dropped
        // without changing the highest-nonce replay state.
        let (newest, _) = signed_frame_with_hop(NODE_A, 31, 3, 101, 1);
        assert!(d.on_datagram(&newest, 3, &mut auth).iter().any(|a| matches!(a, Action::Relay { .. })));
        let dup_newest = d.on_datagram(&newest, 4, &mut auth);
        assert!(dup_newest.is_empty());
        assert_eq!(d.relay_counters().duplicate, 2);
        assert_eq!(d.relay_counters().replay, 1);
        assert_eq!(auth.calls, 5, "each received frame is structurally authenticated");
    }

    #[test]
    fn test_mesh_shim_validation_is_ordered_before_side_effects() {
        let (raw, key) = signed_frame_with_hop(NODE_A, 41, 3, 101, 1);
        let shimmed = encode_relay_datagram(
            NODE_A,
            BROADCAST_DST,
            7,
            ROUTE_LANE_CONTROL,
            2,
            &raw,
        );
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("payload_len", {
                let mut v = shimmed.to_vec();
                v[32..36].copy_from_slice(&207u32.to_le_bytes());
                v
            }),
            ("lane", {
                let mut v = shimmed.to_vec();
                v[38] = 1;
                v
            }),
            ("dst", {
                let mut v = shimmed.to_vec();
                v[0] = 0x11;
                v
            }),
            ("short", shimmed[..247].to_vec()),
            ("oversize", vec![0u8; 249]),
        ];
        for (label, frame) in cases {
            let mut counting = CountingVerifier { pubkey: key, calls: 0 };
            let mut d = Discovery::new(policy());
            assert!(d.on_datagram(&frame, 0, &mut counting).is_empty(), "{label}");
            assert_eq!(counting.calls, 0, "{label}: malformed shim never verifies the body");
            assert_eq!(d.relay_counters().malformed_shim, 1, "{label}");
            assert_eq!(d.relay_counters().relayed, 0, "{label}");
            assert_eq!(d.peers().count(), 0, "{label}");
            assert_eq!(d.last_drop(), Some(DropReason::MalformedShim), "{label}");
            assert_eq!(d.last_drop_peer(), None, "{label}");
            assert!(
                d.on_datagram(&shimmed, 1, &mut counting)
                    .iter()
                    .any(|a| matches!(a, Action::Relay { .. })),
                "{label}: malformed shim leaves no cache/validator side effect"
            );
        }

        // Raw signed hop_limit 0 is authenticated and dropped before cache,
        // anti-replay, relay, or peer update.
        let (zero_raw, _) = signed_frame_with_hop(NODE_A, 42, 0, 101, 1);
        let mut counting = CountingVerifier { pubkey: key, calls: 0 };
        let mut d = Discovery::new(policy());
        assert!(d.on_datagram(&zero_raw, 0, &mut counting).is_empty());
        assert_eq!(counting.calls, 1);
        assert_eq!(d.relay_counters().hop_limit, 1);
        assert_eq!(d.relay_counters().relayed, 0);
        assert_eq!(d.peers().count(), 0);
        assert_eq!(d.last_drop(), Some(DropReason::HopLimit));
        assert_eq!(d.last_drop_peer(), Some((NODE_A, 42)));
    }

    #[test]
    fn test_mesh_relay_flood() {
        let nonce = 9;
        let mut b = RelayCache::new(NONCE_TTL_MS);
        let mut c = RelayCache::new(NONCE_TTL_MS);
        let mut d = RelayCache::new(NONCE_TTL_MS);

        assert!(b.admit(NODE_A, nonce, 0), "B receives A's beacon");
        let hop2 = relay_hop(3).expect("B relays");
        assert_eq!(hop2, 2);
        assert!(c.admit(NODE_A, nonce, 0), "C receives B's relay");
        assert!(!b.admit(NODE_A, nonce, 10), "the duplicate from C is dropped at B");
        assert!(!c.admit(NODE_A, nonce, 20), "the duplicate from D is dropped at C");
        let hop1 = relay_hop(hop2).expect("C relays");
        assert_eq!(hop1, 1);
        assert!(d.admit(NODE_A, nonce, 0), "D receives C's relay");
        let hop0 = relay_hop(hop1).expect("D's outgoing shim carries zero");
        assert_eq!(hop0, 0);
        assert_eq!(relay_hop(hop0), None, "a zero hop limit is dropped");

        assert!(d.admit(NODE_A, nonce, NONCE_TTL_MS + 1), "the cache expires after 60 s");
        assert_eq!(relay_hop(0), None);
    }

    #[test]
    fn test_mesh_route_shim_hop_decrements_without_touching_the_signed_body() {
        let shim = RouteShim {
            dst_node: NODE_B,
            src_node: NODE_A,
            payload_len: 208,
            path_epoch: 1,
            lane: 0,
            hop_limit: 3,
        };
        let bytes = shim.encode();
        assert_eq!(bytes.len(), MESH_ROUTE_HDR_LEN);
        let back = RouteShim::decode(&bytes).expect("the shim decodes");
        assert_eq!(back, shim);
        assert_eq!(relay_hop(back.hop_limit), Some(2));
    }

    fn make_cert(seed: &[u8; 32], ca_seed: &[u8; 32], serial: u32, groups: u64) -> MeshCert {
        let pubkey = X25519.pubkey_from_secret(seed);
        let mut cert = MeshCert::empty();
        cert.version = 1;
        cert.cert_flags = CertFlags::NODE;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 0xFFFFu16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = 1000u32.to_le_bytes();
        cert.groups_mask_le = groups.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOM);
        cert.node_id = crypto::noise_ik::node_id_from_pubkey(&pubkey);
        cert.static_x25519_pub = pubkey;
        cert.sign_in_place(&DalekEd25519, ca_seed);
        cert
    }

    #[test]
    fn test_mesh_noise_ingress() {
        let ca_seed = [9u8; 32];
        let ca_pub = DalekEd25519.pubkey_from_seed(&ca_seed);
        let client_seed = [3u8; 32];
        let server_seed = [5u8; 32];
        let client_pub = X25519.pubkey_from_secret(&client_seed);
        let server_pub = X25519.pubkey_from_secret(&server_seed);
        let psk = [0x5a; 32];
        let cert = make_cert(&client_seed, &ca_seed, 202, 0x0004);
        let payload = ClientAuthPayload {
            auth_flags: AUTH_FLAG_HAS_CERT,
            reserved: [0; 3],
            client_epoch_le: 1u16.to_le_bytes(),
            mount_flags_le: 0u16.to_le_bytes(),
            nonce_salt: [4; 8],
            cert,
        };

        let mut initiator = InitiatorHandshake::new(
            &X25519,
            NOISE_PROLOGUE,
            client_seed,
            [6u8; 32],
            server_pub,
            psk,
        );
        let mut msg1 = [0u8; MSG1_LEN];
        initiator.write_msg1(&X25519, &payload, &mut msg1).unwrap();

        let mut responder =
            ResponderHandshake::new(&X25519, NOISE_PROLOGUE, server_seed, [8u8; 32], psk);
        let (peer_static, auth) = responder.read_msg1(&X25519, &msg1).unwrap();
        assert_eq!(peer_static, client_pub);
        assert!(auth.has_cert());
        let crl = RoaringCrl::default();
        assert!(cert_allows(&auth.cert, &ca_pub, DOM, 1, &crl, &peer_static));
        assert!(acl_allows(auth.cert.groups_mask(), 0x0004));

        let grant = crypto::noise_ik::CapGrant {
            cap_token: [0x11; 32],
            principal_uid_le: 1000u32.to_le_bytes(),
            cert_serial_le: 202u32.to_le_bytes(),
            groups_mask_le: 0x0004u64.to_le_bytes(),
        };
        let mut msg2 = [0u8; MSG2_LEN];
        let server = responder.write_msg2(&X25519, &grant, &mut msg2).unwrap();
        let client = initiator.read_msg2(&X25519, &msg2).unwrap();
        assert_eq!(&*client.session_secret, &*server.session_secret);
        assert_eq!(client.peer_node_id, crypto::noise_ik::node_id_from_pubkey(&server_pub));
        assert_eq!(client.cap_grant.groups_mask_le, 0x0004u64.to_le_bytes());
    }

    #[test]
    fn test_mesh_group_acl() {
        assert!(!acl_allows(0x0001, 0x0004), "(caller_mask & req_group) == 0 is refused");
        assert!(acl_allows(0x0005, 0x0004));
        assert!(acl_allows(0, 0), "an open service admits every caller");
    }

    fn discovery_with_peer(now: u64) -> (Discovery, KeyVerifier, PeerKey) {
        let (frame, key) = signed_frame(
            NODE_A,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        let mut d = Discovery::new(policy());
        let mut auth = verifier(key);
        let actions = d.on_datagram(&frame, now, &mut auth);
        assert!(actions.iter().any(|a| matches!(a, Action::Dial { .. })), "{actions:?}");
        let key = PeerKey {
            node_id: NODE_A,
            class: "gpu".to_string(),
            instance: "compute".to_string(),
        };
        let confirmed = d.confirm_authenticated(&key, now, [0x22; 32]);
        let project = project_path(DOM, "gpu", "compute", &NODE_A);
        assert!(confirmed.iter().any(|a| matches!(
            a,
            Action::Status { path, .. }
                if *path == format!("{project}.status") && !path.starts_with("/srv")
        )), "{confirmed:?}");
        (d, verifier(key_from_frame()), key)
    }

    fn key_from_frame() -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&[7u8; 32])
    }

    #[test]
    fn test_mesh_staged_degrade_and_alt_recovery() {
        let (mut d, mut auth, key) = discovery_with_peer(0);
        let healthy = d.peer(&key).unwrap();
        assert_eq!(healthy.health, Health::Healthy);
        assert!(healthy.channel_open);

        assert!(d.evaluate(29_999).is_empty(), "healthy through 30 s");
        let actions = d.evaluate(30_000);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Status { text, .. } if text.as_str() == "unhealthy silence=30s\n"
        )), "{actions:?}");
        assert!(actions.iter().any(|a| matches!(a, Action::SetHealth { up: false, .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::Probe { .. })));
        assert!(!actions.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.health, Health::Unhealthy);
        assert_eq!(peer.auth_generation, 0);

        let (frame, _) = signed_frame(
            NODE_A,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        let recovered = d.on_datagram(&frame, 31_000, &mut auth);
        assert!(recovered.iter().any(|a| matches!(
            a,
            Action::Status { text, .. } if text.as_str() == "healthy route=direct\n"
        )), "{recovered:?}");
        assert!(recovered.iter().any(|a| matches!(a, Action::SetHealth { up: true, .. })));
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.health, Health::Healthy);
        assert_eq!(peer.auth_generation, 0, "recovery without re-keying");
        assert!(peer.channel_open);

        let dead = d.evaluate(31_000 + 330_000);
        assert!(dead.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::PruneProject { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::ZeroizeGrants { .. })));
        assert!(d.peer(&key).is_none());
    }

    #[test]
    fn test_mesh_live_revoked_verify_prunes() {
        struct ToggleVerifier {
            pubkey: [u8; 32],
            revoke: bool,
        }
        impl Verifier for ToggleVerifier {
            fn verify(&mut self, frame: &[u8; 208]) -> Auth {
                if self.revoke {
                    return Auth::Revoked;
                }
                match MeshBeaconV1::decode_wire(frame) {
                    Ok(b) if b.signature_ok(&DalekEd25519, &self.pubkey) => Auth::Ok,
                    _ => Auth::Bad,
                }
            }
        }
        let (frame, key) = signed_frame(
            NODE_A,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        let mut d = Discovery::new(policy());
        let mut auth = ToggleVerifier { pubkey: key, revoke: false };
        d.on_datagram(&frame, 0, &mut auth);
        let peer = PeerKey {
            node_id: NODE_A,
            class: "gpu".to_string(),
            instance: "compute".to_string(),
        };
        d.confirm_authenticated(&peer, 0, [0; 32]);
        assert!(d.peer(&peer).is_some());

        let (frame, _) = signed_frame(
            NODE_A,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        auth.revoke = true;
        let actions = d.on_datagram(&frame, 1, &mut auth);
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })), "{actions:?}");
        assert!(d.peer(&peer).is_none());
    }

    #[test]
    fn test_mesh_roaring_crl() {
        let (mut d, _, key) = discovery_with_peer(0);
        let serials = RoaringSet::from_values([101u32]);
        let actions = d.apply_crl(&serials, 5);
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::SetHealth { up: false, .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::ZeroizeGrants { .. })));
        assert!(d.peer(&key).is_none());

        let serials_bytes = RoaringSet::from_values([101u32, 7]).to_bytes();
        let mut ctl = vec![0u8; 144];
        ctl[0..4].copy_from_slice(b"R9CR");
        ctl[40..44].copy_from_slice(&(serials_bytes.len() as u32).to_le_bytes());
        let mut raw = ctl;
        raw.extend_from_slice(&serials_bytes);
        raw.extend_from_slice(&RoaringSet::new().to_bytes());

        let (mut d2, _, key2) = discovery_with_peer(0);
        let actions = d2.reload_crl_bytes(&raw, 6).expect("the R9CR CRL payload reloads");
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(d2.peer(&key2).is_none());
        assert!(serials.contains(101), "membership is the O(1) Roaring query");
    }

    #[test]
    fn test_mesh_roaming_rebind_and_forged_endpoint() {
        let (mut d, mut auth, key) = discovery_with_peer(0);
        let before = d.peer(&key).unwrap().endpoint;

        let (frame, _) = signed_frame(
            NODE_A,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 11)),
            564,
            0x0004,
            101,
            2,
        );
        let actions = d.on_datagram(&frame, 1_000, &mut auth);
        let rebind = actions
            .iter()
            .find_map(|a| match a {
                Action::Rebind { endpoint, mount_id, .. } => Some((*endpoint, *mount_id)),
                _ => None,
            })
            .expect("an authenticated endpoint change rebinds");
        assert_eq!(rebind.0.dial_text().unwrap(), "169.254.9.11!564");
        assert_eq!(rebind.1, 1);
        assert!(actions.iter().any(|a| matches!(a, Action::SetHealth { up: true, .. })));
        assert_ne!(d.peer(&key).unwrap().endpoint, before);
        assert_eq!(d.peer(&key).unwrap().endpoint.dial_text().unwrap(), "169.254.9.11!564");

        let n = d.peer(&key).unwrap().endpoint;

        let (mut forged, _) = signed_frame(
            NODE_A,
            3,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 99)),
            564,
            0x0004,
            101,
            3,
        );
        forged[100] ^= 0x40;
        let refused = d.on_datagram(&forged, 2_000, &mut auth);
        assert!(!refused.iter().any(|a| matches!(a, Action::Rebind { .. })));
        assert_eq!(d.peer(&key).unwrap().endpoint, n, "a forged endpoint update changes nothing");
    }

    #[test]
    fn test_mesh_srv_and_dom_projection() {
        assert_eq!(srv_name(&NODE_A, "gpu", "compute"), format!("{}_gpu_compute", hex16(&NODE_A)));
        assert_eq!(
            project_path(DOM, "gpu", "compute", &NODE_A),
            format!("/n/dom/{DOM}/services/gpu/compute/{}", hex16(&NODE_A))
        );
        assert_eq!(status_text(Health::Healthy, 0), "healthy route=direct\n");
        assert_eq!(status_text(Health::Unhealthy, 30_000), "unhealthy silence=30s\n");
    }

    #[test]
    fn test_mesh_scale_and_local_table() {
        let p = Policy::new(DOM, NODE_B, 0, 10);
        assert_eq!(p.unhealthy_ms, 3_000);
        assert_eq!(p.dead_ms, 33_000);
        let table = "\
169.254.9.2                                   1 6u
fe80::5254:ff:fe09:2                          1 6u
";
        let (v4, v6) = parse_selftab(table);
        assert_eq!(v4, Some(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 2))));
        assert!(matches!(v6, Some(IpAddr::V6(_))));
        assert_eq!(parse_linkgen("link: 1\nlinkgen: 7\n"), Some(7));
    }

    #[test]
    fn factotum_verify_replies_follow_the_full_read_contract() {
        assert!(FACTOTUM_RPC_MIN_READ >= 64);
        assert!(FACTOTUM_RPC_READ_LEN >= FACTOTUM_RPC_MIN_READ);
        assert_eq!(rpc_auth_reply(b"ok done ok"), Auth::Ok);
        assert_eq!(rpc_auth_reply(b"ok done revoked"), Auth::Revoked);
        assert_eq!(rpc_auth_reply(b"ok done bad"), Auth::Bad);
        assert_eq!(rpc_auth_reply(b"done ok"), Auth::Bad);
        assert_eq!(rpc_auth_reply(b"phase read"), Auth::Bad);
        assert!(rpc_reply_ok(b"ok"));
        assert!(!rpc_reply_ok(b"ok done ok"));
    }

    #[test]
    fn unauthenticated_peer_is_not_promoted_healthy_by_second_beacon_and_cert_serial_rotates() {
        let (frame1, key) = signed_frame(
            NODE_A,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            0x0004,
            101,
            1,
        );
        let mut d = Discovery::new(policy());
        let mut auth = verifier(key);
        let a1 = d.on_datagram(&frame1, 0, &mut auth);
        assert!(a1.iter().any(|a| matches!(a, Action::Dial { .. })));

        // Dial has NOT completed (`confirm_authenticated` not called).
        // A second beacon must NOT mark the peer Healthy, Project it, or SetHealth(up: true)!
        let (frame2, _) = signed_frame(
            NODE_A,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 2)),
            564,
            0x0004,
            102,
            2,
        );
        let a2 = d.on_datagram(&frame2, 1_000, &mut auth);
        assert!(a2.iter().any(|a| matches!(a, Action::Dial { .. })));
        assert!(!a2.iter().any(|a| matches!(a, Action::SetHealth { up: true, .. })));
        assert!(!a2.iter().any(|a| matches!(a, Action::Project { .. })));
        assert!(!a2.iter().any(|a| matches!(a, Action::Rebind { .. })));
        let peer_key = PeerKey {
            node_id: NODE_A,
            class: "gpu".to_string(),
            instance: "compute".to_string(),
        };
        assert_eq!(d.peer(&peer_key).unwrap().health, Health::Unhealthy);
        assert_eq!(d.peer(&peer_key).unwrap().cert_serial, 102);

        // Once authenticated, revoking the rotated serial (102) must prune the peer.
        d.confirm_authenticated(&peer_key, 1_100, [0x33; 32]);
        let pruned = d.apply_crl(&RoaringSet::from_values([102u32]), 1_200);
        assert!(pruned.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(d.peer(&peer_key).is_none());
    }
    #[test]
    fn test_mesh_route_scoring_drives_real_rebind_action_with_recovery() {
        use route::{RouteMetrics, TransferClass};
        let (mut d, _auth, key) = discovery_with_peer(0);
        let active_endpoint = d.peer(&key).unwrap().endpoint;
        let mut alternate = active_endpoint;
        alternate.addr[15] = 77;
        alternate.port = 564;

        let mut alt_metrics = RouteMetrics::cold(alternate, 0, None);
        alt_metrics.srtt_us = 100;
        alt_metrics.rttvar_us = 10;
        let actions = d.report_route_metrics(&key, alt_metrics.clone(), TransferClass::Metadata, 3_000);
        let rebind = actions
            .iter()
            .find_map(|action| match action {
                Action::Rebind { endpoint, mount_id, .. } => Some((*endpoint, *mount_id)),
                _ => None,
            })
            .expect("better route emits the real rebind action");
        assert_eq!(rebind.0, alternate);
        assert_eq!(rebind.1, 1);
        assert!(actions.iter().any(|action| matches!(action, Action::Project { .. })));
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.endpoint, alternate);
        assert_eq!(peer.auth_generation, 1);

        // A marginal challenger does not flap back immediately.
        let mut marginal = RouteMetrics::cold(active_endpoint, 0, None);
        marginal.srtt_us = 900;
        let calm = d.report_route_metrics(&key, marginal, TransferClass::Metadata, 3_001);
        assert!(calm_is_empty(&calm), "{calm:?}");

        // After the dwell and decay, a clearly better route recovers.
        let mut recovered = RouteMetrics::cold(active_endpoint, 0, None);
        recovered.srtt_us = 50;
        let back = d.report_route_metrics(&key, recovered, TransferClass::Metadata, 6_000);
        assert!(back.iter().any(|action| matches!(
            action,
            Action::Rebind { endpoint, .. } if *endpoint == active_endpoint
        )), "{back:?}");
        assert_eq!(d.peer(&key).unwrap().endpoint, active_endpoint);
    }

    fn calm_is_empty(actions: &[Action]) -> bool {
        actions.is_empty()
    }

}
