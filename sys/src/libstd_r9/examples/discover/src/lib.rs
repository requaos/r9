//! `discover`'s pure core: canonical `MeshBeacon` validation, full-width group
//! admission, anti-replay, bounded relay flooding, the 30 s / 330 s staged
//! health machine, canonical CRL rechecks, endpoint roaming, `/srv` posting,
//! and the `/n/dom` projection. The shell in `main.rs` owns the `#I`
//! conversations, factotum RPC files, and `/dev/mnt/ctl`.

#![forbid(unsafe_code)]

pub mod route;

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;

use beacon::{
    addr_from_net, canonical_req_groups, groups_admit, IdSet64, MeshBeacon, WireError,
    BEACON_MAX_FRAME_LEN, BEACON_MIN_FRAME_LEN, BEACON_SET_LIMITS,
};
use crypto::beacon::{BEACON_OFF_FRAME_BYTES, BEACON_OFF_RESERVED};
use crypto::crl::current_epoch;
use crypto::identity::{
    CertificateRef, CrlState, Domain, IssuerId, ParsedCredential, Revocations, RootPin, Serial,
    Subject, Uid, VerifiedCrl,
};
use crypto::mac::blake3_hash;
use route::{DEFAULT_COLD_PRIOR_BPS, RouteMetrics, RouteSelector, TransferClass};

pub const DISCOVERY_PORT: u16 = 9999;
pub const SILENCE_UNHEALTHY_MS: u64 = 30_000;
pub const SILENCE_DEAD_MS: u64 = 330_000;
pub const NONCE_TTL_MS: u64 = 60_000;
pub const MESH_ROUTE_HDR_LEN: usize = 40;
pub const UDP_HEADER_LEN: usize = 52;
pub const UDP_RECV_BUF_LEN: usize = UDP_HEADER_LEN + BEACON_MAX_FRAME_LEN + 1;
pub const OVERLAY_RECV_BUF_LEN: usize = MESH_ROUTE_HDR_LEN + BEACON_MAX_FRAME_LEN;
pub const MAX_RELAY_CACHE_ENTRIES: usize = 16_384;
pub const NOISE_PROLOGUE: &[u8] = crypto::noise_ik::PROLOGUE;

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
        b"ok done bad" => Auth::Bad,
        _ => Auth::Bad,
    }
}

/// Complete canonical credential metadata carried by a verified leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialRecord {
    pub node_id: [u8; 16],
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub uid: Option<Uid>,
    pub credential_digest: [u8; 32],
    pub beacon_signing_pub: [u8; 32],
}

impl CredentialRecord {
    /// Parse exact canonical `R9CRED\0\0` bytes. Claims remain untrusted until
    /// verified against the pinned root and a fresh CRL.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let credential = ParsedCredential::from_bytes(bytes)
            .map_err(|e| format!("credential: {e:?}"))?;
        let leaf = credential.leaf();
        let reference = leaf.fields.reference;
        if reference.domain.0 == [0; 16] {
            return Err("credential: zero domain".to_string());
        }
        let uid = match leaf.fields.subject {
            Subject::Node => None,
            Subject::User(uid) => Some(uid),
            Subject::Authority(_) => {
                return Err("credential: authority is not a peer leaf".to_string());
            }
        };
        let beacon_signing_pub = *leaf
            .beacon_signing_pub()
            .ok_or_else(|| "credential: missing beacon signing key".to_string())?;
        Ok(Self {
            node_id: leaf.fields.node_id().0,
            leaf: reference,
            parent: credential.authority().map(|parent| parent.fields.reference),
            uid,
            credential_digest: blake3_hash(bytes),
            beacon_signing_pub,
        })
    }

    pub fn serial(&self) -> u64 {
        self.leaf.serial.get()
    }
}

/// Local identity derived from a canonical verified credential.
#[derive(Clone)]
pub struct LocalIdentity {
    pub record: CredentialRecord,
    pub granted_groups: IdSet64,
}

impl LocalIdentity {
    pub fn verify(
        bytes: &[u8],
        pin: &RootPin,
        crl: &CrlState,
        epoch_floor: u16,
        now_unix: u64,
    ) -> Result<Self, String> {
        let fresh = crl.fresh(now_unix).map_err(|e| format!("local CRL: {e:?}"))?;
        let epoch = current_epoch(fresh.fields().current_epoch, epoch_floor);
        Self::verify_with_fresh(bytes, pin, &fresh, epoch)
    }

    pub fn verify_with_fresh(
        bytes: &[u8],
        pin: &RootPin,
        revocations: &impl Revocations,
        epoch: u16,
    ) -> Result<Self, String> {
        let credential = ParsedCredential::from_bytes(bytes)
            .map_err(|e| format!("local credential: {e:?}"))?;
        let public = credential.leaf().fields.static_x25519_pub;
        let verified = credential
            .verify(pin, &public, epoch, revocations)
            .map_err(|e| format!("local credential: {e:?}"))?;
        let record = CredentialRecord::from_bytes(bytes)?;
        Ok(Self { record, granted_groups: verified.granted_groups().clone() })
    }

    pub fn node_id(&self) -> [u8; 16] {
        self.record.node_id
    }

    pub fn leaf(&self) -> CertificateRef {
        self.record.leaf
    }

    pub fn parent(&self) -> Option<CertificateRef> {
        self.record.parent
    }

    pub fn uid(&self) -> Option<Uid> {
        self.record.uid
    }

    pub fn credential_digest(&self) -> [u8; 32] {
        self.record.credential_digest
    }
}

/// The discovery policy: one domain, one verified local identity, and the
/// full-width granted set from that credential.
#[derive(Clone)]
pub struct Policy {
    pub dom: String,
    pub domain_hash: [u8; 16],
    pub local_node: [u8; 16],
    pub local_groups: IdSet64,
    pub unhealthy_ms: u64,
    pub dead_ms: u64,
    pub nonce_ttl_ms: u64,
    pub hop_limit: u8,
}

impl Policy {
    pub fn new(dom: &str, local_node: [u8; 16], local_groups: IdSet64, meshscale: u32) -> Self {
        let scale = u64::from(meshscale.clamp(1, 1000));
        Self {
            dom: dom.to_string(),
            domain_hash: Domain::from_name(dom).0,
            local_node,
            local_groups,
            unhealthy_ms: (SILENCE_UNHEALTHY_MS / scale).max(1),
            dead_ms: (SILENCE_DEAD_MS / scale).max(2),
            nonce_ttl_ms: (NONCE_TTL_MS / scale).max(1),
            hop_limit: beacon::DEFAULT_HOP_LIMIT,
        }
    }

    pub fn from_identity(dom: &str, identity: &LocalIdentity, meshscale: u32) -> Self {
        let mut policy = Self::new(
            dom,
            identity.record.node_id,
            identity.granted_groups.clone(),
            meshscale,
        );
        policy.domain_hash = identity.record.leaf.domain.0;
        policy
    }

    /// Missing or invalid local credential: empty granted set, only empty
    /// `req_groups` pre-filters pass, and service auth is still required.
    pub fn without_credential(dom: &str, meshscale: u32) -> Self {
        Self::new(dom, [0; 16], IdSet64::new(), meshscale)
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
    pub fn from_beacon(b: &MeshBeacon) -> Option<Self> {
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
    Credential,
    Acl,
}

/// What factotum says of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Ok,
    Revoked,
    Bad,
}

/// The signature/trust seam: factotum's canonical `mesh_beacon_verify` RPC.
pub trait Verifier {
    fn verify(&mut self, frame: &[u8]) -> Auth;
}

/// An authenticated canonical beacon plus its exact stored credential record.
#[derive(Clone, Debug)]
pub struct VerifiedBeacon {
    pub beacon: MeshBeacon,
    pub record: CredentialRecord,
}

/// Strict frame validation with `(domain,node_id)` anti-replay, factotum
/// verification, exact local credential state, and signature recheck.
pub struct Validator {
    policy: Policy,
    highest: BTreeMap<([u8; 16], [u8; 16]), u64>,
    last_revoked: Option<CertificateRef>,
    credentials: BTreeMap<(CertificateRef, [u8; 16]), Vec<u8>>,
}

impl Validator {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            highest: BTreeMap::new(),
            last_revoked: None,
            credentials: BTreeMap::new(),
        }
    }

    /// Store exact canonical credential bytes from the local trusted store.
    pub fn insert_credential(&mut self, bytes: &[u8]) -> Result<CredentialRecord, String> {
        let record = CredentialRecord::from_bytes(bytes)?;
        self.credentials.insert((record.leaf, record.node_id), bytes.to_vec());
        Ok(record)
    }

    pub fn remove_credential(&mut self, leaf: CertificateRef, node_id: [u8; 16]) -> bool {
        self.credentials.remove(&(leaf, node_id)).is_some()
    }

    /// The full reference the last refused frame asserted.
    pub fn take_revoked(&mut self) -> Option<CertificateRef> {
        self.last_revoked.take()
    }

    pub fn validate(
        &mut self,
        frame: &[u8],
        verifier: &mut dyn Verifier,
    ) -> Result<VerifiedBeacon, Reject> {
        if !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&frame.len()) {
            return Err(Reject::Length);
        }
        let beacon = MeshBeacon::decode_wire(frame).map_err(Reject::Wire)?;
        if beacon.domain_hash != self.policy.domain_hash {
            return Err(Reject::Domain);
        }
        if !matches!(beacon.addr_family, 4 | 6) {
            return Err(Reject::Family);
        }
        let leaf_ref = CertificateRef {
            domain: Domain(beacon.domain_hash),
            issuer_id: IssuerId::new(beacon.issuer_id).map_err(|_| Reject::Wire(WireError::ZeroField))?,
            serial: Serial::new(beacon.serial).map_err(|_| Reject::Wire(WireError::ZeroField))?,
        };
        match verifier.verify(frame) {
            Auth::Ok => {}
            Auth::Revoked => {
                self.last_revoked = Some(leaf_ref);
                return Err(Reject::Revoked);
            }
            Auth::Bad => return Err(Reject::Signature),
        }
        let Some(bytes) = self.credentials.get(&(leaf_ref, beacon.node_id)) else {
            return Err(Reject::Credential);
        };
        let record = CredentialRecord::from_bytes(bytes).map_err(|_| Reject::Credential)?;
        if record.leaf != leaf_ref
            || record.node_id != beacon.node_id
            || record.leaf.domain != Domain(self.policy.domain_hash)
        {
            return Err(Reject::Credential);
        }
        if !beacon.verify(&record.beacon_signing_pub) {
            return Err(Reject::Signature);
        }
        let replay_key = (beacon.domain_hash, beacon.node_id);
        if let Some(&highest) = self.highest.get(&replay_key)
            && beacon.nonce <= highest
        {
            return Err(Reject::Replay);
        }
        self.highest.insert(replay_key, beacon.nonce);
        Ok(VerifiedBeacon { beacon, record })
    }
}

/// Full-width discovery admission pre-filter. Passing is never authorization.
pub fn admission_allows(required: &IdSet64, granted: &IdSet64) -> bool {
    groups_admit(required, granted)
}

/// The 60 s `(domain,node_id,nonce)` relay cache with a bounded 16,384 keys.
pub struct RelayCache {
    ttl_ms: u64,
    seen: BTreeMap<([u8; 16], [u8; 16], u64), u64>,
    order: VecDeque<(([u8; 16], [u8; 16], u64), u64)>,
}

impl RelayCache {
    pub fn new(ttl_ms: u64) -> Self {
        Self { ttl_ms, seen: BTreeMap::new(), order: VecDeque::new() }
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    /// Admit a frame once per TTL window.
    pub fn admit(
        &mut self,
        domain_hash: [u8; 16],
        node_id: [u8; 16],
        nonce: u64,
        now_ms: u64,
    ) -> bool {
        self.prune(now_ms);
        let key = (domain_hash, node_id, nonce);
        if self.seen.contains_key(&key) {
            return false;
        }
        if self.seen.len() >= MAX_RELAY_CACHE_ENTRIES {
            return false;
        }
        self.seen.insert(key, now_ms);
        self.order.push_back((key, now_ms));
        true
    }

    pub fn prune(&mut self, now_ms: u64) {
        let ttl = self.ttl_ms;
        while let Some(&(key, at)) = self.order.front() {
            if now_ms.saturating_sub(at) < ttl {
                break;
            }
            self.order.pop_front();
            if self.seen.get(&key) == Some(&at) {
                self.seen.remove(&key);
            }
        }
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

/// One relay step: `None` at zero.
pub fn relay_hop(hop_limit: u8) -> Option<u8> {
    hop_limit.checked_sub(1)
}

/// Extract one UDP payload from a Plan 9 `/net/udp` datagram read with
/// headers. Accepts only a bounded complete frame and rejects oversized reads.
pub fn extract_udp_frame(buffer: &[u8]) -> Option<&[u8]> {
    if buffer.len() < UDP_HEADER_LEN {
        return None;
    }
    let payload = &buffer[UDP_HEADER_LEN..];
    if !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&payload.len()) {
        return None;
    }
    let declared = u32::from_le_bytes(
        payload[BEACON_OFF_FRAME_BYTES..BEACON_OFF_RESERVED].try_into().ok()?,
    ) as usize;
    if declared != payload.len() {
        return None;
    }
    Some(payload)
}

/// Decode one bounded 40-byte shim plus exact signed frame payload.
pub fn decode_overlay(datagram: &[u8]) -> Result<(RouteShim, &[u8]), Reject> {
    if datagram.len() > OVERLAY_RECV_BUF_LEN
        || datagram.len() < MESH_ROUTE_HDR_LEN + BEACON_MIN_FRAME_LEN
    {
        return Err(Reject::Length);
    }
    let shim = RouteShim::decode(datagram).ok_or(Reject::Length)?;
    let payload = &datagram[MESH_ROUTE_HDR_LEN..];
    if shim.payload_len as usize != payload.len()
        || !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&payload.len())
    {
        return Err(Reject::Length);
    }
    let declared = u32::from_le_bytes(
        payload[BEACON_OFF_FRAME_BYTES..BEACON_OFF_RESERVED]
            .try_into()
            .map_err(|_| Reject::Length)?,
    ) as usize;
    if declared != payload.len() {
        return Err(Reject::Length);
    }
    Ok((shim, payload))
}

/// Decrement only the outer shim hop limit and keep the signed frame exact.
pub fn forward_overlay(shim: RouteShim, frame: &[u8]) -> Option<(RouteShim, Vec<u8>)> {
    if !(BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&frame.len())
        || shim.payload_len as usize != frame.len()
    {
        return None;
    }
    let hop_limit = relay_hop(shim.hop_limit)?;
    let next = RouteShim { hop_limit, ..shim };
    let mut datagram = Vec::with_capacity(MESH_ROUTE_HDR_LEN + frame.len());
    datagram.extend_from_slice(&next.encode());
    datagram.extend_from_slice(frame);
    Some((next, datagram))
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

/// A freshly verified credential awaiting a new Noise/grant ceremony.
#[derive(Clone, Debug)]
pub struct PendingAuth {
    pub record: CredentialRecord,
    pub endpoint: Endpoint,
}

/// One discovered peer with its complete canonical references.
#[derive(Clone)]
pub struct Peer {
    pub key: PeerKey,
    pub srv_name: String,
    pub project_path: String,
    pub endpoint: Endpoint,
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub uid: Option<Uid>,
    pub credential_digest: [u8; 32],
    pub req_groups: IdSet64,
    pub replica: u32,
    pub last_seen_ms: u64,
    pub health: Health,
    pub channel_open: bool,
    pub auth_generation: u32,
    pub cap_grant: [u8; 32],
    pub next_probe_ms: u64,
    pub pending: Option<PendingAuth>,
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
        leaf: CertificateRef,
        parent: Option<CertificateRef>,
        credential_digest: [u8; 32],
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
        wire: Vec<u8>,
        hop_left: u8,
    },
    RelayOverlay {
        datagram: Vec<u8>,
        frame: Vec<u8>,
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
    crl: CrlState,
}

impl Discovery {
    pub fn new(policy: Policy) -> Self {
        Self {
            validator: Validator::new(policy.clone()),
            relay: RelayCache::new(policy.nonce_ttl_ms),
            policy,
            peers: BTreeMap::new(),
            mount_id: 1,
            crl: CrlState::default(),
        }
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn set_mount_id(&mut self, mount_id: u32) {
        self.mount_id = mount_id;
    }

    pub fn insert_credential(&mut self, bytes: &[u8]) -> Result<CredentialRecord, String> {
        self.validator.insert_credential(bytes)
    }

    pub fn remove_credential(&mut self, leaf: CertificateRef, node_id: [u8; 16]) -> bool {
        self.validator.remove_credential(leaf, node_id)
    }

    pub fn peers(&self) -> impl Iterator<Item = &Peer> {
        self.peers.values()
    }

    pub fn peer(&self, key: &PeerKey) -> Option<&Peer> {
        self.peers.get(key)
    }

    /// One received UDP/overlay-payload frame: validate, relay once, then
    /// update the peer only when the full-width pre-filter admits it.
    pub fn on_datagram(
        &mut self,
        frame: &[u8],
        now_ms: u64,
        verifier: &mut dyn Verifier,
    ) -> Vec<Action> {
        let verified = match self.validator.validate(frame, verifier) {
            Ok(verified) => verified,
            Err(Reject::Revoked) => {
                let Some(reference) = self.validator.take_revoked() else {
                    return Vec::new();
                };
                return self.revoke_reference(reference, now_ms);
            }
            Err(_) => return Vec::new(),
        };
        let mut actions = Vec::new();
        let beacon = &verified.beacon;
        if let Some(next_hop) = relay_hop(beacon.hop_limit)
            && self.relay.admit(beacon.domain_hash, beacon.node_id, beacon.nonce, now_ms)
        {
            actions.push(Action::Relay { wire: frame.to_vec(), hop_left: next_hop });
        }
        self.update_peer(verified, now_ms, &mut actions);
        actions
    }

    /// One received overlay datagram: validate the shim and payload, then
    /// decrement only the outer shim hop limit when forwarding.
    pub fn on_overlay_datagram(
        &mut self,
        datagram: &[u8],
        now_ms: u64,
        verifier: &mut dyn Verifier,
    ) -> Vec<Action> {
        let Ok((shim, payload)) = decode_overlay(datagram) else {
            return Vec::new();
        };
        let verified = match self.validator.validate(payload, verifier) {
            Ok(verified) => verified,
            Err(Reject::Revoked) => {
                let Some(reference) = self.validator.take_revoked() else {
                    return Vec::new();
                };
                return self.revoke_reference(reference, now_ms);
            }
            Err(_) => return Vec::new(),
        };
        let mut actions = Vec::new();
        let beacon = &verified.beacon;
        if let Some((next, forwarded)) = forward_overlay(shim, payload)
            && self.relay.admit(beacon.domain_hash, beacon.node_id, beacon.nonce, now_ms)
        {
            actions.push(Action::RelayOverlay {
                datagram: forwarded,
                frame: payload.to_vec(),
                hop_left: next.hop_limit,
            });
        }
        self.update_peer(verified, now_ms, &mut actions);
        actions
    }

    fn update_peer(&mut self, verified: VerifiedBeacon, now_ms: u64, actions: &mut Vec<Action>) {
        let beacon = verified.beacon;
        if !admission_allows(&beacon.req_groups, &self.policy.local_groups) {
            return;
        }
        let Some(endpoint) = Endpoint::from_beacon(&beacon) else {
            return;
        };
        let (Ok(class), Ok(instance)) = (beacon.class_text(), beacon.instance_text()) else {
            return;
        };
        let key = PeerKey { node_id: beacon.node_id, class: class.to_string(), instance: instance.to_string() };
        let record = verified.record;
        if let Some(peer) = self.peers.get_mut(&key) {
            if peer.leaf != record.leaf {
                if peer.channel_open {
                    peer.pending = Some(PendingAuth { record: record.clone(), endpoint });
                    actions.push(Action::Dial {
                        key,
                        srv_name: peer.srv_name.clone(),
                        project_path: peer.project_path.clone(),
                        endpoint,
                        leaf: record.leaf,
                        parent: record.parent,
                        credential_digest: record.credential_digest,
                    });
                    return;
                }
                peer.leaf = record.leaf;
                peer.parent = record.parent;
                peer.uid = record.uid;
                peer.credential_digest = record.credential_digest;
                peer.replica = replica_id(record.leaf.serial.get());
            } else if peer.credential_digest != record.credential_digest {
                return;
            }
            let endpoint_changed = peer.endpoint != endpoint;
            peer.last_seen_ms = now_ms;
            peer.req_groups = beacon.req_groups.clone();
            if !peer.channel_open {
                peer.endpoint = endpoint;
                peer.routes.set_active_endpoint(endpoint, None, now_ms);
                actions.push(Action::Dial {
                    key,
                    srv_name: peer.srv_name.clone(),
                    project_path: peer.project_path.clone(),
                    endpoint,
                    leaf: peer.leaf,
                    parent: peer.parent,
                    credential_digest: peer.credential_digest,
                });
                return;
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
            return;
        }
        let srv_name = srv_name(&key.node_id, &key.class, &key.instance);
        let project_path = project_path(&self.policy.dom, &key.class, &key.instance, &key.node_id);
        let peer = Peer {
            key: key.clone(),
            srv_name: srv_name.clone(),
            project_path: project_path.clone(),
            endpoint,
            leaf: record.leaf,
            parent: record.parent,
            uid: record.uid,
            credential_digest: record.credential_digest,
            req_groups: beacon.req_groups.clone(),
            replica: replica_id(record.leaf.serial.get()),
            last_seen_ms: now_ms,
            health: Health::Unhealthy,
            channel_open: false,
            auth_generation: 0,
            cap_grant: [0; 32],
            next_probe_ms: now_ms.saturating_add((self.policy.unhealthy_ms / 2).max(1)),
            pending: None,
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
            leaf: record.leaf,
            parent: record.parent,
            credential_digest: record.credential_digest,
        });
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

    /// The shell's successful canonical Noise/grant dial.
    pub fn confirm_authenticated(
        &mut self,
        key: &PeerKey,
        now_ms: u64,
        cap_grant: [u8; 32],
    ) -> Vec<Action> {
        let Some(peer) = self.peers.get_mut(key) else {
            return Vec::new();
        };
        if let Some(pending) = peer.pending.take() {
            peer.leaf = pending.record.leaf;
            peer.parent = pending.record.parent;
            peer.uid = pending.record.uid;
            peer.credential_digest = pending.record.credential_digest;
            peer.replica = replica_id(pending.record.leaf.serial.get());
            peer.endpoint = pending.endpoint;
        }
        peer.health = Health::Healthy;
        peer.channel_open = true;
        peer.last_seen_ms = now_ms;
        peer.cap_grant = cap_grant;
        peer.routes.set_active_endpoint(peer.endpoint, None, now_ms);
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
            self.prune_peer(&key, &mut actions);
        }
        actions
    }

    fn prune_peer(&mut self, key: &PeerKey, actions: &mut Vec<Action>) {
        if let Some(peer) = self.peers.remove(key) {
            actions.push(Action::PruneSrv { srv_name: peer.srv_name.clone() });
            actions.push(Action::PruneProject { path: peer.project_path.clone() });
            actions.push(Action::SetHealth { replica: peer.replica, up: false });
            actions.push(Action::CloseChannel { node_id: peer.key.node_id });
            actions.push(Action::ZeroizeGrants { node_id: peer.key.node_id });
        }
    }

    /// Revoke one complete reference at once (the live `done revoked` path).
    pub fn revoke_reference(&mut self, reference: CertificateRef, now_ms: u64) -> Vec<Action> {
        let _ = now_ms;
        let matches: Vec<PeerKey> = self
            .peers
            .iter()
            .filter(|(_, peer)| peer.leaf == reference || peer.parent == Some(reference))
            .map(|(key, _)| key.clone())
            .collect();
        let mut actions = Vec::new();
        for key in matches {
            self.prune_peer(&key, &mut actions);
        }
        actions
    }

    /// Verify and admit one canonical complete `R9CRL\0\0\0` image, then
    /// immediately recheck every cached peer's leaf, parent, and UID.
    pub fn reload_crl_bytes(
        &mut self,
        raw: &[u8],
        pin: &RootPin,
        published_unix: u64,
        now_unix: u64,
    ) -> Result<Vec<Action>, String> {
        let verified = VerifiedCrl::verify(raw, pin, published_unix)
            .map_err(|e| format!("CRL: {e:?}"))?;
        self.admit_verified_crl(verified, now_unix)
    }

    pub fn admit_verified_crl(
        &mut self,
        verified: VerifiedCrl,
        now_unix: u64,
    ) -> Result<Vec<Action>, String> {
        self.crl.publish(verified, now_unix).map_err(|e| format!("CRL: {e:?}"))?;
        let failing = {
            let fresh = self.crl.fresh(now_unix).map_err(|e| format!("CRL: {e:?}"))?;
            self.failing_peers(&fresh)
        };
        Ok(self.prune_keys(failing))
    }

    /// Re-evaluate against the current fresh local CRL snapshot.
    pub fn recheck_crl(&mut self, now_unix: u64) -> Result<Vec<Action>, String> {
        let failing = {
            let fresh = self.crl.fresh(now_unix).map_err(|e| format!("CRL: {e:?}"))?;
            self.failing_peers(&fresh)
        };
        Ok(self.prune_keys(failing))
    }

    fn failing_peers(&self, revocations: &impl Revocations) -> Vec<PeerKey> {
        let domain = revocations.domain();
        self.peers
            .iter()
            .filter(|(_, peer)| {
                peer.leaf.domain != domain
                    || revocations.is_certificate_revoked(peer.leaf)
                    || peer.parent.is_some_and(|parent| revocations.is_certificate_revoked(parent))
                    || peer
                        .uid
                        .is_some_and(|uid| revocations.is_user_revoked(peer.leaf.domain, uid))
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    fn prune_keys(&mut self, keys: Vec<PeerKey>) -> Vec<Action> {
        let mut actions = Vec::new();
        for key in keys {
            self.prune_peer(&key, &mut actions);
        }
        actions
    }

    /// Prune every peer failing leaf, parent, UID, or domain recheck.
    pub fn prune_revoked(&mut self, revocations: &impl Revocations) -> Vec<Action> {
        let failing = self.failing_peers(revocations);
        self.prune_keys(failing)
    }

    /// Apply one checked revocation snapshot and prune failing peers.
    pub fn apply_crl(&mut self, revocations: &impl Revocations) -> Vec<Action> {
        self.prune_revoked(revocations)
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

pub fn project_text(peer: &Peer) -> String {
    let mut out = format!(
        "node={}\ndomain={}\nissuer={}\nserial={}\n",
        hex16(&peer.key.node_id),
        hex16(&peer.leaf.domain.0),
        hex16(peer.leaf.issuer_id.as_bytes()),
        peer.leaf.serial.get(),
    );
    if let Some(parent) = peer.parent {
        out.push_str(&format!(
            "parent_issuer={}\nparent_serial={}\n",
            hex16(parent.issuer_id.as_bytes()),
            parent.serial.get(),
        ));
    }
    let groups = canonical_req_groups(&peer.req_groups).unwrap_or_else(|_| {
        let mut frame = vec![0u8; 0];
        let len = peer.req_groups.encoded_len().unwrap_or(0);
        if len <= BEACON_SET_LIMITS.bytes {
            frame.resize(len, 0);
            let _ = peer.req_groups.encode_into(&mut frame);
        }
        frame
    });
    out.push_str(&format!(
        "cred={}\nreq_groups={}\nendpoint={}\nstatus={}\n",
        hex_bytes(&peer.credential_digest),
        hex_bytes(&groups),
        peer.endpoint.dial_text().unwrap_or_default(),
        match peer.health {
            Health::Healthy => "healthy",
            Health::Unhealthy => "unhealthy",
            Health::Dead => "dead",
        },
    ));
    out
}

fn replica_id(serial: u64) -> u32 {
    u32::try_from(serial).unwrap_or_else(|_| {
        let digest = blake3_hash(&serial.to_le_bytes());
        u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
    })
}

pub fn hex16(bytes: &[u8; 16]) -> String {
    hex_bytes(bytes)
}

pub fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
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

    use beacon::{net_addr, BEACON_MAX_SET_LEN, DEFAULT_HOP_LIMIT};
    use crypto::identity::{
        AuthorityKey, BundledCertificate, CertificateFields, CrlFields, IssuerId, KeyId,
        ParsedCredential, Subject, VerifiedCrl,
    };
    use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
    use crypto::noise_ik::{
        Client, Error as NoiseError, Local, Outcome, Policy as NoisePolicy, Salt, Secret, Server,
        Trust,
    };

    const DOM: &str = "lab.r9";
    const ROOT_SEED: [u8; 32] = [0x42; 32];
    const SUB_SEED: [u8; 32] = [0x66; 32];
    const BEACON_SEED: [u8; 32] = [0x53; 32];
    const NODE_A: [u8; 16] = [0xa1; 16];
    const NODE_B: [u8; 16] = [0xb2; 16];
    const ISSUER_ID: [u8; 16] = [0x44; 16];
    const SUB_ISSUER_ID: [u8; 16] = [0x55; 16];
    const UID: u64 = (1u64 << 53) + 1;
    const NOW_UNIX: u64 = 1_000_000;

    fn set(ids: &[u64]) -> IdSet64 {
        IdSet64::from_sorted_unique(ids).unwrap()
    }

    fn authority(seed: &[u8; 32], issuer_id: [u8; 16], kid: u16) -> AuthorityKey {
        AuthorityKey {
            issuer_id: IssuerId::new(issuer_id).unwrap(),
            kid: KeyId::new(kid).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
        }
    }

    fn root_pin() -> RootPin {
        RootPin {
            domain: Domain::from_name(DOM),
            key: authority(&ROOT_SEED, ISSUER_ID, 1),
        }
    }

    struct Fixture {
        pin: RootPin,
        crl_state: CrlState,
        leaf: Vec<u8>,
        record: CredentialRecord,
        beacon_seed: [u8; 32],
    }

    impl Fixture {
        fn new() -> Self {
            Self::new_with(Subject::Node, &[0], false)
        }

        fn new_with(subject: Subject, groups: &[u64], delegated: bool) -> Self {
            let pin = root_pin();
            let crl_state = crl_state(&pin, &[], &[]);
            let (leaf, record) = issue_credential(
                &pin.domain,
                subject,
                &[7u8; 32],
                &BEACON_SEED,
                groups,
                if delegated { Some(&SUB_SEED) } else { None },
                (1u64 << 32) + 42,
            );
            Self { pin, crl_state, leaf, record, beacon_seed: BEACON_SEED }
        }

        fn verifier(&self) -> KeyVerifier {
            KeyVerifier { pubkey: DalekEd25519.pubkey_from_seed(&self.beacon_seed) }
        }
    }

    fn crl_state(pin: &RootPin, uids: &[u64], revoked: &[(IssuerId, &[u64])]) -> CrlState {
        let bytes = crl_bytes(pin, uids, revoked);
        CrlState::restore(VerifiedCrl::verify(&bytes, pin, NOW_UNIX).unwrap())
    }

    fn crl_bytes(pin: &RootPin, uids: &[u64], revoked: &[(IssuerId, &[u64])]) -> Vec<u8> {
        let sets: Vec<(IssuerId, IdSet64)> = revoked
            .iter()
            .map(|(issuer, serials)| (*issuer, set(serials)))
            .collect();
        let entries: Vec<(IssuerId, &IdSet64)> =
            sets.iter().map(|(issuer, serials)| (*issuer, serials)).collect();
        CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 2 }
            .sign(pin, &set(uids), &entries, &ROOT_SEED)
            .unwrap()
    }

    fn issue_credential(
        domain: &Domain,
        subject: Subject,
        static_seed: &[u8; 32],
        beacon_seed: &[u8; 32],
        groups: &[u64],
        delegated: Option<&[u8; 32]>,
        serial: u64,
    ) -> (Vec<u8>, CredentialRecord) {
        let root = authority(&ROOT_SEED, ISSUER_ID, 1);
        let sub = authority(&SUB_SEED, SUB_ISSUER_ID, 2);
        let leaf_issuer = delegated.map(|_| sub).unwrap_or(root);
        let leaf_seed = delegated.map(|s| *s).unwrap_or(ROOT_SEED);
        let authority_fields = |serial| CertificateFields {
            reference: CertificateRef {
                domain: *domain,
                issuer_id: root.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: root.kid,
            valid_from: 1,
            expires: u16::MAX,
            static_x25519_pub: X25519.pubkey_from_secret(&[21u8; 32]),
            beacon_signing_pub: [0; 32],
            subject: Subject::Authority(sub),
        };
        let parent = delegated.map(|_| {
            BundledCertificate::sign(authority_fields(900), &set(groups), &ROOT_SEED).unwrap()
        });
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: *domain,
                issuer_id: leaf_issuer.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: leaf_issuer.kid,
            valid_from: 1,
            expires: u16::MAX,
            static_x25519_pub: X25519.pubkey_from_secret(static_seed),
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(beacon_seed),
            subject,
        };
        let leaf = BundledCertificate::sign(fields, &set(groups), &leaf_seed).unwrap();
        let credential = ParsedCredential::new(leaf, parent).unwrap();
        let bytes = credential.to_bytes().unwrap();
        let record = CredentialRecord::from_bytes(&bytes).unwrap();
        (bytes, record)
    }

    struct KeyVerifier {
        pubkey: [u8; 32],
    }

    impl Verifier for KeyVerifier {
        fn verify(&mut self, frame: &[u8]) -> Auth {
            match MeshBeacon::decode_wire(frame) {
                Ok(b) if b.verify(&self.pubkey) => Auth::Ok,
                _ => Auth::Bad,
            }
        }
    }

    fn policy() -> Policy {
        Policy::new(DOM, NODE_B, set(&[0, 63, 64, 8192]), 1)
    }

    fn signed_beacon(
        fixture: &Fixture,
        node_id: [u8; 16],
        nonce: u64,
        ip: IpAddr,
        port: u16,
        req_groups: IdSet64,
        epoch: u16,
    ) -> Vec<u8> {
        let mut b = MeshBeacon {
            node_id,
            domain_hash: fixture.pin.domain.0,
            issuer_id: *fixture.record.leaf.issuer_id.as_bytes(),
            serial: fixture.record.leaf.serial.get(),
            nonce,
            epoch,
            req_groups,
            port,
            hop_limit: DEFAULT_HOP_LIMIT,
            ..MeshBeacon::default()
        };
        b.res_class[..3].copy_from_slice(b"gpu");
        b.res_instance[..7].copy_from_slice(b"compute");
        let (addr, family) = net_addr(ip);
        b.net_addr = addr;
        b.addr_family = family;
        b.sign(&fixture.beacon_seed).unwrap();
        b.encode_wire().unwrap()
    }

    fn discovery_fixture(now_ms: u64) -> (Discovery, Fixture, PeerKey) {
        let fixture = Fixture::new();
        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            set(&[0, 64]),
            1,
        );
        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = fixture.verifier();
        let actions = d.on_datagram(&frame, now_ms, &mut auth);
        assert!(actions.iter().any(|a| matches!(a, Action::Dial { .. })), "{actions:?}");
        let key = PeerKey {
            node_id: fixture.record.node_id,
            class: "gpu".to_string(),
            instance: "compute".to_string(),
        };
        let confirmed = d.confirm_authenticated(&key, now_ms, [0x22; 32]);
        assert!(confirmed.iter().any(|a| matches!(a, Action::Status { .. })));
        (d, fixture, key)
    }

    #[test]
    fn golden_min_ordinary_and_max_canonical_frames_validate() {
        let fixture = Fixture::new();
        assert_eq!(fixture.record.leaf.serial.get(), (1u64 << 32) + 42);
        assert_eq!(fixture.record.leaf.issuer_id.as_bytes(), &ISSUER_ID);
        let ordinary = set(&[0, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX]);
        let frames = [
            (set(&[]), BEACON_MIN_FRAME_LEN),
            (ordinary.clone(), 136 + ordinary.encoded_len().unwrap() + 64),
            (max_set_984(), BEACON_MAX_FRAME_LEN),
        ];
        for (groups, len) in frames {
            let frame = signed_beacon(
                &fixture,
                fixture.record.node_id,
                7,
                IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
                564,
                groups.clone(),
                2,
            );
            assert_eq!(frame.len(), len);
            assert_eq!(frame.len(), MeshBeacon::decode_wire(&frame).unwrap().frame_bytes as usize);
            let mut d = Discovery::new(policy());
            d.insert_credential(&fixture.leaf).unwrap();
            let mut auth = fixture.verifier();
            let verified = d.validator.validate(&frame, &mut auth).expect("canonical frame validates");
            assert_eq!(verified.beacon.node_id, fixture.record.node_id);
            assert_eq!(verified.record.leaf, fixture.record.leaf);
            assert_eq!(verified.beacon.req_groups.iter().collect::<Vec<_>>(), groups.iter().collect::<Vec<_>>());
            assert_eq!(&frame[..8], b"R9BEACON");
            assert_eq!(&frame[136..144], b"R9IDSET\0");
        }
    }

    fn max_set_984() -> IdSet64 {
        let mut ids = Vec::new();
        for high in 1..=52u64 {
            let base = high << 32;
            if high <= 8 {
                ids.extend([base | 7, base | 8, base | 9]);
            } else {
                ids.push(base);
            }
        }
        let set = IdSet64::from_sorted_unique(&ids).unwrap();
        assert_eq!(set.encoded_len().unwrap(), BEACON_MAX_SET_LEN);
        set
    }

    #[test]
    fn every_bit_flip_is_rejected_on_min_ordinary_and_max_frames() {
        let fixture = Fixture::new();
        let frames = [
            signed_beacon(&fixture, fixture.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, IdSet64::new(), 1),
            signed_beacon(&fixture, fixture.record.node_id, 2, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, set(&[0, 63, 64, 8192, u64::MAX]), 1),
            signed_beacon(&fixture, fixture.record.node_id, 3, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, max_set_984(), 1),
        ];
        for frame in frames {
            let mut d = Discovery::new(policy());
            d.insert_credential(&fixture.leaf).unwrap();
            let mut auth = fixture.verifier();
            assert!(d.validator.validate(&frame, &mut auth).is_ok());
            for byte in 0..frame.len() {
                for bit in 0..8 {
                    let mut flipped = frame.clone();
                    flipped[byte] ^= 1 << bit;
                    let mut d = Discovery::new(policy());
                    d.insert_credential(&fixture.leaf).unwrap();
                    let mut auth = fixture.verifier();
                    assert!(
                        d.validator.validate(&flipped, &mut auth).is_err(),
                        "accepted flip at byte {byte} bit {bit}"
                    );
                }
            }
        }
    }

    #[test]
    fn malformed_bounds_old_r9msh1_masks_and_narrow_serial_reject() {
        let fixture = Fixture::new();
        let good = signed_beacon(
            &fixture,
            fixture.record.node_id,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            IdSet64::new(),
            1,
        );
        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = fixture.verifier();
        assert!(matches!(d.validator.validate(&good[..231], &mut auth), Err(Reject::Length)));
        let mut over = good.clone();
        over.push(0);
        assert!(matches!(d.validator.validate(&over, &mut auth), Err(Reject::Wire(WireError::Length))));
        assert!(matches!(d.validator.validate(&vec![0; 1185], &mut auth), Err(Reject::Length)));
        assert!(matches!(d.validator.validate(&vec![0; 231], &mut auth), Err(Reject::Length)));

        let mut bad_magic = good.clone();
        bad_magic[..8].copy_from_slice(b"R9MSH1\0\0");
        assert!(matches!(d.validator.validate(&bad_magic, &mut auth), Err(Reject::Wire(WireError::Magic))));
        let mut old_208 = vec![0u8; 208];
        old_208[..6].copy_from_slice(b"R9MSH1");
        old_208[6..8].copy_from_slice(&1u16.to_le_bytes());
        assert!(matches!(d.validator.validate(&old_208, &mut auth), Err(Reject::Length)));

        let mut reserved = good.clone();
        reserved[130] = 1;
        assert!(matches!(d.validator.validate(&reserved, &mut auth), Err(Reject::Wire(WireError::Reserved))));
        // Re-sign the family change so the structural family refusal is the only cause.
        let mut b = MeshBeacon::decode_wire(&good).unwrap();
        b.addr_family = 9;
        b.sign(&fixture.beacon_seed).unwrap();
        let family_wire = b.encode_wire().unwrap();
        assert!(matches!(d.validator.validate(&family_wire, &mut auth), Err(Reject::Family)));
        let mut invalid_family = b.clone();
        invalid_family.addr_family = 3;
        assert!(invalid_family.encode_tbs().is_err());

        let mut old_set = good.clone();
        old_set[136..144].copy_from_slice(b"R9IDSET1");
        assert!(matches!(d.validator.validate(&old_set, &mut auth), Err(Reject::Wire(WireError::Set))));
        let mut bad_len = good.clone();
        bad_len[126..130].copy_from_slice(&233u32.to_le_bytes());
        assert!(matches!(d.validator.validate(&bad_len, &mut auth), Err(Reject::Wire(WireError::Length))));

        let mut old_label = MeshBeacon::decode_wire(&good).unwrap();
        let tbs = old_label.encode_tbs().unwrap();
        old_label.signature = DalekEd25519.try_sign(&fixture.beacon_seed, b"r9 mesh beacon sig", &tbs).unwrap();
        assert!(matches!(d.validator.validate(&old_label.encode_wire().unwrap(), &mut auth), Err(Reject::Signature)));

        let mut wrong = good.clone();
        wrong[34] ^= 0x80;
        assert!(matches!(d.validator.validate(&wrong, &mut auth), Err(Reject::Domain)));

        assert!(matches!(d.validator.validate(&good, &mut auth), Ok(_)));
        assert!(matches!(d.validator.validate(&good, &mut auth), Err(Reject::Replay)));

        let wrong_cred = {
            let mut raw = fixture.leaf.clone();
            raw[..8].copy_from_slice(b"R9CRED02");
            raw
        };
        assert!(CredentialRecord::from_bytes(&wrong_cred).is_err());
        assert!(d.insert_credential(&wrong_cred).is_err());

        // Old R9CR and bare Roaring CRL bytes are rejected by canonical CRL load.
        let mut old_crl = vec![0u8; 144];
        old_crl[..4].copy_from_slice(b"R9CR");
        assert!(d.reload_crl_bytes(&old_crl, &fixture.pin, NOW_UNIX, NOW_UNIX).is_err());
        assert!(d.reload_crl_bytes(&[0u8; 64], &fixture.pin, NOW_UNIX, NOW_UNIX).is_err());

        // The library has no mask/narrow-serial API; CLI rejection is covered
        // in main.rs tests.
        let _ = NODE_B;
    }

    #[test]
    fn valid_credential_set_above_beacon_limit_loads_and_is_never_shrunk() {
        let ids: Vec<u64> = (1..=80u64).map(|high| high << 32).collect();
        let big = set(&ids);
        assert!(big.encoded_len().unwrap() > BEACON_MAX_SET_LEN);
        let fixture = Fixture::new_with(Subject::Node, &ids, false);
        let now = NOW_UNIX + 86_400;
        let identity =
            LocalIdentity::verify(&fixture.leaf, &fixture.pin, &fixture.crl_state, 1, now).unwrap();
        assert_eq!(identity.granted_groups.iter().collect::<Vec<_>>(), ids);
        let policy = Policy::from_identity(DOM, &identity, 1);
        assert!(policy.local_groups.encoded_len().unwrap() > BEACON_MAX_SET_LEN);
        assert!(admission_allows(&set(&[1u64 << 32, 80u64 << 32]), &policy.local_groups));
        assert!(!admission_allows(&set(&[81u64 << 32]), &policy.local_groups));
        // The oversized set cannot be placed in a beacon; emission fails closed.
        let mut b = MeshBeacon {
            node_id: fixture.record.node_id,
            domain_hash: fixture.pin.domain.0,
            issuer_id: *fixture.record.leaf.issuer_id.as_bytes(),
            serial: fixture.record.leaf.serial.get(),
            req_groups: big,
            ..MeshBeacon::default()
        };
        b.res_class[..3].copy_from_slice(b"gpu");
        b.res_instance[..7].copy_from_slice(b"compute");
        assert!(b.encode_tbs().is_err());
    }

    #[test]
    fn admission_is_full_width_subset_and_empty_always_admits() {
        let full = set(&[0, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX]);
        assert!(admission_allows(&IdSet64::new(), &IdSet64::new()));
        assert!(admission_allows(&IdSet64::new(), &full));
        assert!(admission_allows(&set(&[0, 63, 64]), &full));
        assert!(!admission_allows(&set(&[1, 8192]), &full));
        assert!(!admission_allows(&full, &set(&[0, 63, 64])));
        assert!(admission_allows(&set(&[u64::MAX]), &set(&[u64::MAX])));
        assert!(!admission_allows(&set(&[(1u64 << 53) + 2]), &full));

        let fixture = Fixture::new();
        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            set(&[u64::MAX]),
            1,
        );
        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = fixture.verifier();
        let actions = d.on_datagram(&frame, 0, &mut auth);
        assert!(!actions.iter().any(|a| matches!(a, Action::Dial { .. })), "{actions:?}");
        assert!(actions.iter().any(|a| matches!(a, Action::Relay { .. })));

        let open_frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            IdSet64::new(),
            1,
        );
        let empty_policy = Policy::new(DOM, NODE_B, IdSet64::new(), 1);
        let mut d = Discovery::new(empty_policy);
        d.insert_credential(&fixture.leaf).unwrap();
        let actions = d.on_datagram(&open_frame, 0, &mut auth);
        assert!(actions.iter().any(|a| matches!(a, Action::Dial { .. })));
    }

    #[test]
    fn local_identity_verification_and_policy_projection() {
        let fixture = Fixture::new_with(Subject::User(Uid::new(UID).unwrap()), &[0, 64, 8192, u64::MAX], true);
        let now = NOW_UNIX + 86_400;
        let identity =
            LocalIdentity::verify(&fixture.leaf, &fixture.pin, &fixture.crl_state, 1, now).unwrap();
        assert_eq!(identity.node_id(), fixture.record.node_id);
        assert_eq!(identity.leaf(), fixture.record.leaf);
        assert!(identity.parent().is_some());
        assert_eq!(identity.uid().unwrap().get(), UID);
        assert_eq!(identity.credential_digest(), fixture.record.credential_digest);
        assert_eq!(identity.granted_groups.iter().collect::<Vec<_>>(), vec![0, 64, 8192, u64::MAX]);
        let p = Policy::from_identity(DOM, &identity, 10);
        assert_eq!(p.local_node, fixture.record.node_id);
        assert_eq!(p.local_groups.iter().collect::<Vec<_>>(), vec![0, 64, 8192, u64::MAX]);
        assert_eq!(p.domain_hash, Domain::from_name(DOM).0);
        assert_eq!((p.unhealthy_ms, p.dead_ms, p.nonce_ttl_ms), (3_000, 33_000, 6_000));

        let wrong_dom = Policy::new("other.dom", NODE_B, IdSet64::new(), 1);
        let mut d = Discovery::new(wrong_dom);
        d.insert_credential(&fixture.leaf).unwrap();
        let frame = signed_beacon(&fixture, fixture.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, IdSet64::new(), 1);
        let mut auth = fixture.verifier();
        assert!(matches!(d.validator.validate(&frame, &mut auth), Err(Reject::Domain)));

        // Missing credential fails closed even when factotum says ok.
        let mut missing = Discovery::new(policy());
        assert!(missing.validator.validate(&frame, &mut auth).is_err());

        // Wrong pin, stale/missing CRL, and revoked references fail verification.
        let other_pin = RootPin { domain: fixture.pin.domain, key: authority(&[9u8; 32], ISSUER_ID, 1) };
        assert!(LocalIdentity::verify(&fixture.leaf, &other_pin, &fixture.crl_state, 1, now).is_err());
        let empty_crl = CrlState::default();
        assert!(LocalIdentity::verify(&fixture.leaf, &fixture.pin, &empty_crl, 1, now).is_err());
        let stale = LocalIdentity::verify(&fixture.leaf, &fixture.pin, &fixture.crl_state, 1, NOW_UNIX + 3 * 86_400);
        assert!(stale.is_err());
        let revoked_crl = crl_state(&fixture.pin, &[], &[(fixture.record.leaf.issuer_id, &[((1u64 << 32) + 42)])]);
        assert!(LocalIdentity::verify(&fixture.leaf, &fixture.pin, &revoked_crl, 1, now).is_err());
        let uid_revoked = crl_state(&fixture.pin, &[UID], &[]);
        assert!(LocalIdentity::verify(&fixture.leaf, &fixture.pin, &uid_revoked, 1, now).is_err());
        let parent_ref = fixture.record.parent.unwrap();
        let parent_revoked = crl_state(&fixture.pin, &[], &[(parent_ref.issuer_id, &[parent_ref.serial.get()])]);
        assert!(LocalIdentity::verify(&fixture.leaf, &fixture.pin, &parent_revoked, 1, now).is_err());
        // Equal serial under another issuer is independent.
        let other_issuer_crl = crl_state(&fixture.pin, &[], &[(IssuerId::new([0x99; 16]).unwrap(), &[(1u64 << 32) + 42])]);
        assert!(LocalIdentity::verify(&fixture.leaf, &fixture.pin, &other_issuer_crl, 1, now).is_ok());
    }

    #[test]
    fn health_timings_scale_and_degrade_recover_and_dead_prune() {
        let (mut d, fixture, key) = discovery_fixture(0);
        assert_eq!(d.policy().unhealthy_ms, 30_000);
        assert_eq!(d.policy().dead_ms, 330_000);
        assert_eq!(d.policy().nonce_ttl_ms, 60_000);
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.health, Health::Healthy);
        assert!(peer.channel_open);

        assert!(d.evaluate(29_999).is_empty(), "healthy through 30 s");
        let actions = d.evaluate(30_000);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::Status { text, .. } if text.as_str() == "unhealthy silence=30s\n"
        )), "{actions:?}");
        assert!(actions.iter().any(|a| matches!(a, Action::SetHealth { up: false, .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::Probe { .. })));
        assert!(!actions.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        assert_eq!(d.peer(&key).unwrap().health, Health::Unhealthy);

        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            set(&[0, 64]),
            1,
        );
        let mut auth = fixture.verifier();
        let recovered = d.on_datagram(&frame, 31_000, &mut auth);
        assert!(recovered.iter().any(|a| matches!(
            a,
            Action::Status { text, .. } if text.as_str() == "healthy route=direct\n"
        )), "{recovered:?}");
        assert_eq!(d.peer(&key).unwrap().health, Health::Healthy);
        assert_eq!(d.peer(&key).unwrap().auth_generation, 0);

        let dead = d.evaluate(31_000 + 330_000);
        assert!(dead.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::PruneProject { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        assert!(dead.iter().any(|a| matches!(a, Action::ZeroizeGrants { .. })));
        assert!(d.peer(&key).is_none());

        let scaled = Policy::new(DOM, NODE_B, IdSet64::new(), 10);
        assert_eq!(scaled.unhealthy_ms, 3_000);
        assert_eq!(scaled.dead_ms, 33_000);
        assert_eq!(scaled.nonce_ttl_ms, 6_000);
    }

    #[test]
    fn relay_cache_key_ttl_bounded_capacity_and_exact_frame_bytes() {
        let mut cache = RelayCache::new(60_000);
        let d1 = [1u8; 16];
        let d2 = [2u8; 16];
        assert!(cache.admit(d1, NODE_A, 1, 0));
        assert!(!cache.admit(d1, NODE_A, 1, 10), "same (domain,node,nonce) duplicate");
        assert!(cache.admit(d2, NODE_A, 1, 10), "distinct domain admitted");
        assert!(cache.admit(d1, NODE_B, 1, 10), "distinct node admitted");
        assert!(cache.admit(d1, NODE_A, 2, 10), "distinct nonce admitted");
        assert!(cache.admit(d1, NODE_A, 1, 60_000), "expires after 60 s");

        let mut full = RelayCache::new(1_000_000);
        for i in 0..MAX_RELAY_CACHE_ENTRIES as u64 {
            assert!(full.admit(d1, NODE_A, i, 0), "entry {i}");
        }
        assert_eq!(full.len(), MAX_RELAY_CACHE_ENTRIES);
        assert!(!full.admit(d1, NODE_A, MAX_RELAY_CACHE_ENTRIES as u64, 0), "full cache refuses");
        full.prune(1_000_000);
        assert!(full.is_empty());

        let fixture = Fixture::new();
        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            9,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            max_set_984(),
            1,
        );
        assert_eq!(frame.len(), BEACON_MAX_FRAME_LEN);
        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = fixture.verifier();
        let actions = d.on_datagram(&frame, 0, &mut auth);
        let relay = actions
            .iter()
            .find_map(|a| match a {
                Action::Relay { wire, hop_left } => Some((wire, *hop_left)),
                _ => None,
            })
            .expect("authenticated frame relays");
        assert_eq!(relay.0, &frame, "relay re-emits exact complete signed frame bytes");
        assert_eq!(relay.1, DEFAULT_HOP_LIMIT - 1);
        let decoded = MeshBeacon::decode_wire(relay.0).unwrap();
        assert_eq!(decoded.hop_limit, DEFAULT_HOP_LIMIT, "signed hop_limit is unchanged");

        // A zero signed hop limit is not relayed.
        let mut zero_hop = MeshBeacon::decode_wire(&frame).unwrap();
        zero_hop.nonce = 10;
        zero_hop.hop_limit = 0;
        zero_hop.sign(&fixture.beacon_seed).unwrap();
        let zero_wire = zero_hop.encode_wire().unwrap();
        let actions = d.on_datagram(&zero_wire, 1, &mut auth);
        assert!(!actions.iter().any(|a| matches!(a, Action::Relay { .. })));
    }

    #[test]
    fn exact_udp_overlay_buffers_and_outer_shim_decrement() {
        assert_eq!(UDP_RECV_BUF_LEN, 52 + 1184 + 1);
        assert_eq!(UDP_RECV_BUF_LEN, 1237);
        assert_eq!(OVERLAY_RECV_BUF_LEN, 40 + 1184);
        assert_eq!(OVERLAY_RECV_BUF_LEN, 1224);

        let fixture = Fixture::new();
        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            1,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)),
            564,
            max_set_984(),
            1,
        );
        let mut udp = vec![0u8; UDP_HEADER_LEN];
        udp.extend_from_slice(&frame);
        assert_eq!(extract_udp_frame(&udp), Some(frame.as_slice()));
        let mut oversized = udp.clone();
        oversized.push(0);
        assert_eq!(oversized.len(), UDP_RECV_BUF_LEN);
        assert!(extract_udp_frame(&oversized).is_none(), "oversized UDP payload rejected");
        assert!(extract_udp_frame(&udp[..UDP_HEADER_LEN + BEACON_MIN_FRAME_LEN - 1]).is_none());
        assert!(extract_udp_frame(&udp[..UDP_HEADER_LEN - 1]).is_none());

        let shim = RouteShim {
            dst_node: NODE_B,
            src_node: fixture.record.node_id,
            payload_len: frame.len() as u32,
            path_epoch: 1,
            lane: 0,
            hop_limit: 3,
        };
        let mut datagram = shim.encode().to_vec();
        datagram.extend_from_slice(&frame);
        assert_eq!(datagram.len(), MESH_ROUTE_HDR_LEN + frame.len());
        let (decoded, payload) = decode_overlay(&datagram).unwrap();
        assert_eq!(decoded, shim);
        assert_eq!(payload, frame.as_slice());
        let (next, forwarded) = forward_overlay(decoded, payload).unwrap();
        assert_eq!(next.hop_limit, 2);
        assert_eq!(forwarded.len(), datagram.len());
        assert_eq!(&forwarded[MESH_ROUTE_HDR_LEN..], frame.as_slice());
        assert_eq!(MeshBeacon::decode_wire(&forwarded[MESH_ROUTE_HDR_LEN..]).unwrap().hop_limit, DEFAULT_HOP_LIMIT);

        let mut mismatch = shim;
        mismatch.payload_len += 1;
        let mut bad = mismatch.encode().to_vec();
        bad.extend_from_slice(&frame);
        assert!(matches!(decode_overlay(&bad), Err(Reject::Length)));
        assert!(decode_overlay(&datagram[..datagram.len() - 1]).is_err());
        let mut too_big = vec![0u8; OVERLAY_RECV_BUF_LEN + 1];
        too_big[..MESH_ROUTE_HDR_LEN].copy_from_slice(&shim.encode());
        assert!(matches!(decode_overlay(&too_big), Err(Reject::Length)));
        assert!(forward_overlay(RouteShim { hop_limit: 0, ..shim }, &frame).is_none());
        assert!(forward_overlay(RouteShim { hop_limit: 1, ..shim }, &frame).unwrap().0.hop_limit == 0);

        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = fixture.verifier();
        let actions = d.on_overlay_datagram(&datagram, 0, &mut auth);
        let relay = actions
            .iter()
            .find_map(|a| match a {
                Action::RelayOverlay { datagram, frame: relayed, hop_left } => {
                    Some((datagram, relayed, *hop_left))
                }
                _ => None,
            })
            .expect("overlay relay");
        assert_eq!(relay.2, 2);
        assert_eq!(relay.1, &frame);
        assert_eq!(&relay.0[MESH_ROUTE_HDR_LEN..], frame.as_slice());
        assert_eq!(relay.0[39], 2);
    }

    #[test]
    fn roaming_rebind_changes_only_endpoint_and_identity_change_requires_fresh_auth() {
        let (mut d, fixture, key) = discovery_fixture(0);
        let before_peer = d.peer(&key).unwrap().clone();
        let frame = signed_beacon(
            &fixture,
            fixture.record.node_id,
            2,
            IpAddr::V4(Ipv4Addr::new(169, 254, 9, 11)),
            564,
            set(&[0, 64]),
            2,
        );
        let mut auth = fixture.verifier();
        let actions = d.on_datagram(&frame, 1_000, &mut auth);
        let rebind = actions
            .iter()
            .find_map(|a| match a {
                Action::Rebind { endpoint, mount_id, .. } => Some((*endpoint, *mount_id)),
                _ => None,
            })
            .expect("authenticated endpoint change rebinds");
        assert_eq!(rebind.0.dial_text().unwrap(), "169.254.9.11!564");
        assert_eq!(rebind.1, 1);
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.endpoint, rebind.0);
        assert_eq!(peer.leaf, before_peer.leaf);
        assert_eq!(peer.parent, before_peer.parent);
        assert_eq!(peer.credential_digest, before_peer.credential_digest);
        assert_eq!(peer.channel_open, true);

        let endpoint_now = peer.endpoint;
        let mut forged = frame.clone();
        forged[40] ^= 0x40;
        let refused = d.on_datagram(&forged, 2_000, &mut auth);
        assert!(!refused.iter().any(|a| matches!(a, Action::Rebind { .. })));
        assert_eq!(d.peer(&key).unwrap().endpoint, endpoint_now);

        // New leaf reference on an authenticated channel is a fresh ceremony,
        // not a mount rebind and not a mutation of the old channel identity.
        let (new_leaf, new_record) = issue_credential(
            &fixture.pin.domain,
            Subject::Node,
            &[7u8; 32],
            &[0x54u8; 32],
            &[0],
            None,
            (1u64 << 32) + 43,
        );
        d.insert_credential(&new_leaf).unwrap();
        let new_frame = {
            let mut b = MeshBeacon {
                node_id: new_record.node_id,
                domain_hash: fixture.pin.domain.0,
                issuer_id: *new_record.leaf.issuer_id.as_bytes(),
                serial: new_record.leaf.serial.get(),
                nonce: 3,
                epoch: 3,
                req_groups: set(&[0, 64]),
                port: 564,
                hop_limit: DEFAULT_HOP_LIMIT,
                ..MeshBeacon::default()
            };
            b.res_class[..3].copy_from_slice(b"gpu");
            b.res_instance[..7].copy_from_slice(b"compute");
            let (addr, family) = net_addr(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 12)));
            b.net_addr = addr;
            b.addr_family = family;
            b.sign(&[0x54u8; 32]).unwrap();
            b.encode_wire().unwrap()
        };
        let mut rotated_auth = KeyVerifier { pubkey: DalekEd25519.pubkey_from_seed(&[0x54u8; 32]) };
        let actions = d.on_datagram(&new_frame, 3_000, &mut rotated_auth);
        assert!(actions.iter().any(|a| matches!(a, Action::Dial { .. })));
        assert!(!actions.iter().any(|a| matches!(a, Action::Rebind { .. })));
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.leaf, before_peer.leaf, "old channel keeps old identity");
        assert_eq!(peer.endpoint, endpoint_now, "identity change is not endpoint rebind");
        assert!(peer.pending.is_some());
        // Confirming the fresh authenticated ceremony adopts the pending identity.
        let actions = d.confirm_authenticated(&key, 4_000, [0x44; 32]);
        assert!(actions.iter().any(|a| matches!(a, Action::Project { .. })));
        assert!(!actions.iter().any(|a| matches!(a, Action::Rebind { .. })));
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.leaf, new_record.leaf);
        assert_eq!(peer.endpoint.dial_text().unwrap(), "169.254.9.12!564");
    }

    #[test]
    fn live_crl_refresh_prunes_leaf_parent_uid_and_rejects_legacy_crl() {
        let (mut d, fixture, key) = discovery_fixture(0);
        let ref_bytes = crl_bytes(&fixture.pin, &[], &[(fixture.record.leaf.issuer_id, &[fixture.record.leaf.serial.get()])]);
        let actions = d
            .reload_crl_bytes(&ref_bytes, &fixture.pin, NOW_UNIX, NOW_UNIX)
            .expect("canonical CRL admitted");
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::PruneProject { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::SetHealth { up: false, .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::CloseChannel { .. })));
        assert!(actions.iter().any(|a| matches!(a, Action::ZeroizeGrants { .. })));
        assert!(d.peer(&key).is_none());

        // Equal serial under a different issuer does not revoke this peer.
        let other = IssuerId::new([0x99; 16]).unwrap();
        let other_bytes = crl_bytes(&fixture.pin, &[], &[(other, &[fixture.record.leaf.serial.get()])]);
        let (mut d, fixture, key) = discovery_fixture(0);
        let actions = d.reload_crl_bytes(&other_bytes, &fixture.pin, NOW_UNIX, NOW_UNIX).unwrap();
        assert!(!actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })));
        assert!(d.peer(&key).is_some());

        // Delegated parent revoked while leaf is unrevoked prunes the peer.
        let delegated = Fixture::new_with(Subject::User(Uid::new(UID).unwrap()), &[1], true);
        let parent_ref = delegated.record.parent.unwrap();
        let parent_bytes = crl_bytes(&delegated.pin, &[], &[(parent_ref.issuer_id, &[parent_ref.serial.get()])]);
        let mut d = Discovery::new(Policy::new(DOM, NODE_B, set(&[1]), 1));
        d.insert_credential(&delegated.leaf).unwrap();
        let frame = signed_beacon(&delegated, delegated.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, set(&[1]), 1);
        let mut auth = delegated.verifier();
        assert!(d.on_datagram(&frame, 0, &mut auth).iter().any(|a| matches!(a, Action::Dial { .. })));
        let actions = d.reload_crl_bytes(&parent_bytes, &delegated.pin, NOW_UNIX, NOW_UNIX).unwrap();
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. }) || matches!(a, Action::PruneProject { .. })));
        assert_eq!(d.peers().count(), 0);

        // Named UID revocation for NODE|USER prunes the peer.
        let user_peer = Fixture::new_with(Subject::User(Uid::new(UID).unwrap()), &[0, 64], false);
        let uid_bytes = crl_bytes(&user_peer.pin, &[UID], &[]);
        let mut uid_discovery = Discovery::new(policy());
        uid_discovery.insert_credential(&user_peer.leaf).unwrap();
        let user_frame = signed_beacon(&user_peer, user_peer.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, set(&[0, 64]), 1);
        let mut user_auth = user_peer.verifier();
        assert!(uid_discovery.on_datagram(&user_frame, 0, &mut user_auth).iter().any(|a| matches!(a, Action::Dial { .. })));
        let user_key = PeerKey { node_id: user_peer.record.node_id, class: "gpu".into(), instance: "compute".into() };
        uid_discovery.confirm_authenticated(&user_key, 0, [1; 32]);
        let actions = uid_discovery
            .reload_crl_bytes(&uid_bytes, &user_peer.pin, NOW_UNIX, NOW_UNIX)
            .unwrap();
        assert!(actions.iter().any(|a| matches!(a, Action::PruneProject { .. })));
        assert!(uid_discovery.peer(&user_key).is_none());

        // Old R9CR and old R9CRL002 headers are rejected and leave state intact.
        let (mut d2, _fixture2, key2) = discovery_fixture(0);
        let mut old = vec![0u8; 208];
        old[..4].copy_from_slice(b"R9CR");
        assert!(d2.reload_crl_bytes(&old, &_fixture2.pin, NOW_UNIX, NOW_UNIX).is_err());
        let mut old_crl = crl_bytes(&_fixture2.pin, &[], &[]);
        old_crl[..8].copy_from_slice(b"R9CRL002");
        assert!(d2.reload_crl_bytes(&old_crl, &_fixture2.pin, NOW_UNIX, NOW_UNIX).is_err());
        assert!(d2.peer(&key2).is_some());
    }

    #[test]
    fn live_revoked_verify_reference_prunes_full_ref() {
        struct ToggleVerifier {
            pubkey: [u8; 32],
            revoke: bool,
        }
        impl Verifier for ToggleVerifier {
            fn verify(&mut self, frame: &[u8]) -> Auth {
                if self.revoke {
                    return Auth::Revoked;
                }
                match MeshBeacon::decode_wire(frame) {
                    Ok(b) if b.verify(&self.pubkey) => Auth::Ok,
                    _ => Auth::Bad,
                }
            }
        }
        let fixture = Fixture::new();
        let frame = signed_beacon(&fixture, fixture.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, IdSet64::new(), 1);
        let mut d = Discovery::new(policy());
        d.insert_credential(&fixture.leaf).unwrap();
        let mut auth = ToggleVerifier { pubkey: DalekEd25519.pubkey_from_seed(&fixture.beacon_seed), revoke: false };
        d.on_datagram(&frame, 0, &mut auth);
        let key = PeerKey { node_id: fixture.record.node_id, class: "gpu".into(), instance: "compute".into() };
        d.confirm_authenticated(&key, 0, [0; 32]);
        assert!(d.peer(&key).is_some());

        let next = signed_beacon(&fixture, fixture.record.node_id, 2, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, IdSet64::new(), 1);
        let mut probe = Validator::new(policy());
        probe.insert_credential(&fixture.leaf).unwrap();
        let mut revoking = ToggleVerifier { pubkey: DalekEd25519.pubkey_from_seed(&fixture.beacon_seed), revoke: true };
        assert!(matches!(probe.validate(&next, &mut revoking), Err(Reject::Revoked)));
        assert_eq!(probe.take_revoked(), Some(fixture.record.leaf));
        auth.revoke = true;
        let actions = d.on_datagram(&next, 1, &mut auth);
        assert!(actions.iter().any(|a| matches!(a, Action::PruneSrv { .. })), "{actions:?}");
        assert!(actions.iter().any(|a| matches!(a, Action::ZeroizeGrants { .. })));
        assert!(d.peer(&key).is_none());
    }

    #[test]
    fn namespace_projection_and_status_paths_carry_full_identity_and_groups() {
        assert_eq!(srv_name(&NODE_A, "gpu", "compute"), format!("{}_gpu_compute", hex16(&NODE_A)));
        assert_eq!(
            project_path(DOM, "gpu", "compute", &NODE_A),
            format!("/n/dom/{DOM}/services/gpu/compute/{}", hex16(&NODE_A))
        );
        assert_eq!(status_text(Health::Healthy, 0), "healthy route=direct\n");
        assert_eq!(status_text(Health::Unhealthy, 30_000), "unhealthy silence=30s\n");
        let delegated = Fixture::new_with(Subject::User(Uid::new(UID).unwrap()), &[1, 63], true);
        let mut d = Discovery::new(Policy::new(DOM, NODE_B, set(&[1, 63]), 1));
        d.insert_credential(&delegated.leaf).unwrap();
        let frame = signed_beacon(&delegated, delegated.record.node_id, 1, IpAddr::V4(Ipv4Addr::new(169, 254, 9, 1)), 564, set(&[1, 63]), 1);
        let mut auth = delegated.verifier();
        let actions = d.on_datagram(&frame, 0, &mut auth);
        let dial = actions.iter().find_map(|a| match a {
            Action::Dial { leaf, parent, credential_digest, .. } => Some((*leaf, *parent, *credential_digest)),
            _ => None,
        }).unwrap();
        assert_eq!(dial.0, delegated.record.leaf);
        assert_eq!(dial.1, delegated.record.parent);
        assert_eq!(dial.2, delegated.record.credential_digest);
        let key = PeerKey { node_id: delegated.record.node_id, class: "gpu".into(), instance: "compute".into() };
        let actions = d.confirm_authenticated(&key, 0, [0x55; 32]);
        let text = actions.iter().find_map(|a| match a {
            Action::Project { text, .. } => Some(text.clone()),
            _ => None,
        }).unwrap();
        assert!(text.contains(&format!("node={}", hex16(&delegated.record.node_id))));
        assert!(text.contains(&format!("domain={}", hex16(&delegated.pin.domain.0))));
        assert!(text.contains(&format!("issuer={}", hex16(delegated.record.leaf.issuer_id.as_bytes()))));
        assert!(text.contains(&format!("serial={}", delegated.record.leaf.serial.get())));
        let parent = delegated.record.parent.unwrap();
        assert!(text.contains(&format!("parent_issuer={}", hex16(parent.issuer_id.as_bytes()))));
        assert!(text.contains(&format!("parent_serial={}", parent.serial.get())));
        assert!(text.contains(&format!("cred={}", hex_bytes(&delegated.record.credential_digest))));
        let expected_groups = canonical_req_groups(&set(&[1, 63])).unwrap();
        assert!(text.contains(&format!("req_groups={}", hex_bytes(&expected_groups))));
        assert!(text.contains("endpoint=169.254.9.1!564\n"));
        assert!(text.contains("status=healthy\n"));
    }

    #[test]
    fn canonical_noise_grant_dial_requires_service_authorization_after_admission() {
        let user = Fixture::new_with(Subject::User(Uid::new(UID).unwrap()), &[0, 63, 64, (1u64 << 32) + 1], true);
        let server = Fixture::new_with(Subject::Node, &[], false);
        let now = NOW_UNIX + 86_400;
        let effective = set(&[(1u64 << 32) + 1]);
        let psk = [0x5a; 32];
        let client_secret = [7u8; 32];
        // Local server credential must bind the X25519 key used by the server.
        let server_static_seed = [0x14u8; 32];
        let root = authority(&ROOT_SEED, ISSUER_ID, 1);
        let server_fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain::from_name(DOM),
                issuer_id: root.issuer_id,
                serial: Serial::new(500).unwrap(),
            },
            issuer_kid: root.kid,
            valid_from: 1,
            expires: u16::MAX,
            static_x25519_pub: X25519.pubkey_from_secret(&server_static_seed),
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&BEACON_SEED),
            subject: Subject::Node,
        };
        let server_leaf = BundledCertificate::sign(server_fields, &IdSet64::new(), &ROOT_SEED).unwrap();
        let server_cred = ParsedCredential::new(server_leaf, None).unwrap().to_bytes().unwrap();

        let client = Client {
            local: Local {
                secret: &client_secret,
                psk: &psk,
                credential: &user.leaf,
                trust: Trust { pin: &user.pin, crl: &user.crl_state, epoch_floor: 1 },
            },
            server_pin: X25519.pubkey_from_secret(&server_static_seed),
            policy_domain: Domain::from_name(DOM),
        };
        let server_api = Server {
            local: Local {
                secret: &server_static_seed,
                psk: &psk,
                credential: &server_cred,
                trust: Trust { pin: &server.pin, crl: &server.crl_state, epoch_floor: 1 },
            },
            foreign: None,
            policy: NoisePolicy { domain: Domain::from_name(DOM), sequence: 7, provider_slot: 0 },
        };
        let (pending, msg1) = client.start(now, Secret::new([0x17; 32]), Salt::new([8; 8])).unwrap();
        assert_eq!(msg1.len(), 144 + user.leaf.len());

        // Passing discovery admission is only a pre-filter; service authorize
        // still runs after Noise and can deny.
        let deny = server_api.respond(now, Secret::new([0x18; 32]), Secret::new([0x19; 32]), &msg1, |_| Err(NoiseError::Denied));
        assert!(deny.is_err());

        let (msg2, accepted) = server_api
            .respond(now, Secret::new([0x18; 32]), Secret::new([0x19; 32]), &msg1, |request| {
                let peer = request.peer();
                let certificates =
                    (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
                let policy = request.policy();
                request.allow(
                    peer.principal(),
                    certificates,
                    policy.provider_slot,
                    policy.sequence,
                    (policy.domain, &effective),
                )
            })
            .unwrap();
        let outcome: Outcome = pending.finish(&client, now, &msg2).unwrap();
        assert_eq!(&outcome.session_secret[..], &accepted.outcome.session_secret[..]);
        assert_eq!(outcome.token(), accepted.outcome.token());
        assert_eq!(accepted.peer_credential(), user.leaf.as_slice());
        let grant = crypto::noise_ik::Grant::check(
            outcome.grant(),
            &ParsedCredential::from_bytes(&user.leaf).unwrap().verify(
                &user.pin,
                &X25519.pubkey_from_secret(&client_secret),
                2,
                &user.crl_state.fresh(now).unwrap(),
            ).unwrap(),
            Domain::from_name(DOM),
        ).unwrap();
        assert_eq!(grant.effective.iter().collect::<Vec<_>>(), vec![(1u64 << 32) + 1]);
        assert_eq!(grant.token, outcome.token());
        // The discovery pre-filter on the same local credential admits req_groups.
        let local = LocalIdentity::verify(&user.leaf, &user.pin, &user.crl_state, 1, now).unwrap();
        let policy = Policy::from_identity(DOM, &local, 1);
        assert!(admission_allows(&set(&[0, 64]), &policy.local_groups));
        assert!(!admission_allows(&set(&[8192]), &local.granted_groups));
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
    fn route_scoring_drives_real_rebind_action_with_recovery() {
        use route::{RouteMetrics, TransferClass};
        let (mut d, _fixture, key) = discovery_fixture(0);
        let active_endpoint = d.peer(&key).unwrap().endpoint;
        let mut alternate = active_endpoint;
        alternate.addr[15] = 77;
        alternate.port = 564;
        let mut alt_metrics = RouteMetrics::cold(alternate, 0, None);
        alt_metrics.srtt_us = 100;
        alt_metrics.rttvar_us = 10;
        let actions = d.report_route_metrics(&key, alt_metrics.clone(), TransferClass::Metadata, 3_000);
        let rebind = actions.iter().find_map(|action| match action {
            Action::Rebind { endpoint, mount_id, .. } => Some((*endpoint, *mount_id)),
            _ => None,
        }).expect("better route emits rebind");
        assert_eq!(rebind.0, alternate);
        assert_eq!(rebind.1, 1);
        let peer = d.peer(&key).unwrap();
        assert_eq!(peer.endpoint, alternate);
        assert_eq!(peer.auth_generation, 1);

        let mut marginal = RouteMetrics::cold(active_endpoint, 0, None);
        marginal.srtt_us = 900;
        let calm = d.report_route_metrics(&key, marginal, TransferClass::Metadata, 3_001);
        assert!(calm.is_empty(), "{calm:?}");
        let mut recovered = RouteMetrics::cold(active_endpoint, 0, None);
        recovered.srtt_us = 50;
        let back = d.report_route_metrics(&key, recovered, TransferClass::Metadata, 6_000);
        assert!(back.iter().any(|action| matches!(action, Action::Rebind { endpoint, .. } if *endpoint == active_endpoint)));
    }

    #[test]
    fn scale_and_local_table() {
        let table = "\
169.254.9.2                                   1 6u
fe80::5254:ff:fe09:2                          1 6u
";
        let (v4, v6) = parse_selftab(table);
        assert_eq!(v4, Some(IpAddr::V4(Ipv4Addr::new(169, 254, 9, 2))));
        assert!(matches!(v6, Some(IpAddr::V6(_))));
        assert_eq!(parse_linkgen("link: 1\nlinkgen: 7\n"), Some(7));
    }
}
