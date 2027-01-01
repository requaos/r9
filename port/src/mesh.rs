//! mesh — the canonical `9P2000.aead` certified listener and dialer.
//!
//! `#m/ctl` accepts canonical certified `export` and `mount` verbs backed by
//! unified RBAC/quota, fresh-CRL live revocation, canonical credentials and
//! the factotum protected-profile RPC. There is no fixed shared-secret seam.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crypto::key::DalekEd25519;
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid};
use crypto::key::Key;
use ds::gcra::{CachedFeedbackCell, ClassFeedbackScales};
use ds::rate_ring::{RateAccumulatorRing, RateRingSnapshot};
use ds::roaring::RoaringBitmap;
use r9_identity_transport::{Body, Kind, Pending, Rpc};
use r9_rbac::{DecodedPolicy, PermMask, RBAC_HEADER_LEN, ResolvedPrincipalCtx, decode_and_verify};

use crate::chan::transport::Role;
use crate::dat::{Chan, DEV_MESH, OMASK, OREAD, ORDWR, OWRITE, QTDIR, QTFILE, Qid};
use crate::devmnt::{ChanIo, FactotumRpcChan, Mnt, MntAuthError, MntIo};
use crate::exportfs::{ExportSession, RbacPolicyHandle, ServerBootstrapDriver};
use crate::lease::LeaseBroker;
use crate::mesh_route::RouteHealth;
use crate::mesh_stats::{
    CoherentFeedbackRecord, ConnFlags, ConnStatWire, EdgeFlags, MeshEdgeStatWire, OwnerKind,
    OWNER_KIND_ANONYMOUS, OWNER_KIND_DOMAIN_MEMBER, OWNER_KIND_FEDERATED, PaginationError,
    Q8_SEMANTIC_MIN, SYSTEM_OWNER_TIER, encode_r9cs, encode_r9ms,
    format_r9cs_text_with_drops, format_r9ms_line, page_record_range,
};
use crate::quota_enforcer::{PrincipalMeterTable, SYSTEM_AUTH_TIER, VerifiedIdentity};
use crate::ras::{OpenFormat, RasEvent, RasEventKind, RasSeverity};
use crate::ring::{MappedRing, RingError, RingIo};
use crate::mcslock::{Lock, LockNode};
use crate::namec::NamecMode;
use crate::pgrp::Pgrp;
use crate::Result;


/// Node-local congestion feedback publisher: samples this serving node's
/// own `RateAccumulatorRing` and publishes one coherent generation through
/// a `CachedFeedbackCell` to every registered export session.
pub struct ServingFeedbackPublisher {
    ring: Arc<RateAccumulatorRing>,
    cell: Arc<CachedFeedbackCell>,
}

impl ServingFeedbackPublisher {
    pub fn new(ring: Arc<RateAccumulatorRing>) -> Self {
        Self { ring, cell: Arc::new(CachedFeedbackCell::new()) }
    }

    pub fn cell(&self) -> Arc<CachedFeedbackCell> {
        Arc::clone(&self.cell)
    }

    pub fn publish(&self, now_ms: u64) -> ClassFeedbackScales {
        let ring = Arc::clone(&self.ring);
        self.cell.load_or_refresh(now_ms, |tick| ring.snapshot(tick))
    }

    pub fn published_generation(&self) -> u64 {
        self.cell.published_generation()
    }

    /// Register one export session on the coherent scale publication.
    pub fn register_session(&self, session: &mut ExportSession) {
        session.set_quota_scales_cell(Arc::clone(&self.cell));
    }

    /// Publish once and make every session observe that same generation.
    pub fn publish_to_sessions(
        &self,
        now_ms: u64,
        sessions: &mut [&mut ExportSession],
    ) -> ClassFeedbackScales {
        let scales = self.publish(now_ms);
        for session in sessions.iter_mut() {
            session.set_quota_scales(scales);
        }
        scales
    }
}

pub mod certified;
pub mod chan_vfs;
pub(crate) mod udp;

/// The mesh TCP keepalive interval (the silent-drop liveness bound).
const MESH_KEEPALIVE_MS: u64 = 5_000;
/// The client read deadline: a half-open peer wakes the reader rather
/// than parking it forever.
const MESH_READ_TIMEOUT_MS: u64 = 30_000;

/// A live canonical protected-profile exchange through factotum's RPC file.
#[derive(Clone)]
struct AuthMode {
    path: Vec<u8>,
    profile: Vec<u8>,
}

const MESH_DIR: u64 = 0;
pub const MESH_CTL: u64 = 1;
const MESH_STATUS: u64 = 2;
const MESH_HEALTH: u64 = 3;
const MESH_RING: u64 = 4;
pub const MESH_STATS: u64 = 5;
pub const MESH_FEEDBACK: u64 = 6;
/// A per-connection synthetic directory (`#m/<conn>`): the low 32 bits are
/// the connection/mount id.
const MESH_CONN_DIR: u64 = 1 << 40;
const MESH_CONN_MASK: u64 = 0xffff_ffff;

/// The arch-side namespace seam: the calling process's mount table and its
/// slash/dot chans, so a `mount` write lands in the writer's own name space.
#[derive(Clone, Copy)]
pub struct MeshNsHooks {
    /// The calling proc's pgrp handle.
    pub pgrp: fn() -> Option<Arc<Lock<Pgrp>>>,
    /// The calling proc's root chan.
    pub slash: fn() -> Option<Chan>,
    /// The calling proc's dot chan.
    pub dot: fn() -> Option<Chan>,
}

static NS_HOOKS: Lock<Option<MeshNsHooks>> = Lock::new("meshns", None);

/// The arch-side fd resolver for the `rebind <id> <fd>` form (a syscall
/// context's own open fd table).
#[derive(Clone, Copy)]
pub struct MeshFdHooks {
    /// Resolve the calling process's fd to its chan.
    pub resolve: fn(u64) -> Option<Chan>,
}

static FD_HOOKS: Lock<Option<MeshFdHooks>> = Lock::new("meshfd", None);

/// Register the arch fd resolver once.
pub fn set_fd_hooks(hooks: MeshFdHooks) {
    let node = LockNode::new();
    *FD_HOOKS.lock(&node) = Some(hooks);
}

fn resolve_fd(fd: u32) -> Result<Chan> {
    let hook = {
        let node = LockNode::new();
        *FD_HOOKS.lock(&node)
    };
    (hook.ok_or("mesh: fd hooks not registered")?.resolve)(u64::from(fd))
        .ok_or("mesh: bad connection fd")
}

/// Register the arch namespace hooks (boot, beside the devcons user hooks).
pub fn set_ns_hooks(hooks: MeshNsHooks) {
    let node = LockNode::new();
    *NS_HOOKS.lock(&node) = Some(hooks);
}

fn ns_hooks() -> Result<MeshNsHooks> {
    let node = LockNode::new();
    NS_HOOKS.lock(&node).ok_or("mesh: namespace hooks not registered")
}

/// The `#m` registry attach: an empty spec, the control directory.
pub fn attach(spec: &[u8]) -> Result<Chan> {
    if !spec.is_empty() {
        return Err("mesh: #m takes no specification");
    }
    let mut c = Chan::new(DEV_MESH, Qid { path: MESH_DIR, vers: 0, typ: QTDIR }, 0);
    c.path = b"#m".to_vec();
    Ok(c)
}

/// The `#m/ctl` chan, for the `/dev/mnt/ctl` bridge (a cross-device walk).
pub fn ctl_chan() -> Chan {
    let mut c = Chan::new(DEV_MESH, Qid { path: MESH_CTL, vers: 0, typ: QTFILE }, 0);
    c.path = b"/dev/mnt/ctl".to_vec();
    c
}

// ---------------------------------------------------------------------------
// R9MS telemetry namespace (M4.2)
// ---------------------------------------------------------------------------

/// Maximum concurrent telemetry rows on the mesh device.
pub const MAX_STATS_SLOTS: usize = 64;
/// Maximum live authorized snapshot tokens.
pub const MAX_STATS_SNAPSHOTS: usize = 64;
/// Maximum records returned by one aggregate/feedback read.
pub const MAX_STATS_PAGE_RECORDS: usize = 512;

/// Explicit RBAC permission bit on a `/net/mesh` scope that grants aggregate
/// audit visibility. This is a real configured policy permission, not a
/// hardcoded legacy group bit; user deny/guardrails/provider ceilings and the
/// anonymous ceiling are applied by `effective_permission` before it is read.
const STATS_AUDIT_PERM: PermMask = PermMask::DELEGATE;

/// The authenticated caller context for the R9MS namespace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MeshStatsCaller {
    /// Verified full-width identity supplied by the transport.
    pub identity: Option<VerifiedIdentity>,
}

impl MeshStatsCaller {
    /// A verified provider/principal session identity.
    pub fn verified(identity: VerifiedIdentity) -> MeshStatsCaller {
        MeshStatsCaller { identity: Some(identity) }
    }

    /// The real anonymous Tier-0 principal.
    pub fn anonymous() -> MeshStatsCaller {
        MeshStatsCaller { identity: Some(VerifiedIdentity::anonymous(0, 0)) }
    }
}

/// Kernel/test hook resolving the caller identity for the `#m` device.
#[derive(Clone, Copy)]
pub struct MeshStatsHooks {
    pub caller: fn() -> Option<MeshStatsCaller>,
}

static STATS_HOOKS: Lock<Option<MeshStatsHooks>> = Lock::new("mesh-stats-hooks", None);
static STATS_POLICY: Lock<Option<RbacPolicyHandle>> = Lock::new("mesh-stats-policy", None);

/// Install or clear the `#m` stats caller hook.
pub fn set_stats_hooks(hooks: Option<MeshStatsHooks>) {
    let node = LockNode::new();
    *STATS_HOOKS.lock(&node) = hooks;
}

/// Install or clear the active RBAC policy used by the mesh device.
pub fn set_stats_policy(policy: Option<RbacPolicyHandle>) {
    let node = LockNode::new();
    *STATS_POLICY.lock(&node) = policy;
}

fn stats_policy_handle() -> Option<RbacPolicyHandle> {
    let node = LockNode::new();
    STATS_POLICY.lock(&node).clone()
}

/// Maximum signed RBAC policy image accepted from a live `#m/ctl` load.
pub const MAX_LIVE_POLICY_BYTES: usize = 1 << 20;

fn pin_from_directory_signature(
    signature: &[u8],
    key: [u8; 32],
) -> core::result::Result<RootPin, &'static str> {
    if signature.len() != directory::HEADER_LEN
        || &signature[..4] != b"R9US"
        || signature[4] != 0
        || signature[5] != 0
    {
        return Err("mesh: policy refused");
    }
    let kid = u16::from_le_bytes([signature[6], signature[7]]);
    let kid = KeyId::new(kid).map_err(|_| "mesh: policy refused")?;
    let domain =
        Domain(signature[16..32].try_into().map_err(|_| "mesh: policy refused")?);
    let issuer_bytes: [u8; 16] =
        signature[32..48].try_into().map_err(|_| "mesh: policy refused")?;
    let issuer_id = IssuerId::new(issuer_bytes).map_err(|_| "mesh: policy refused")?;
    Ok(RootPin {
        domain,
        key: AuthorityKey { issuer_id, kid, ed25519_pub: key },
    })
}

/// Verify and decode a signed canonical `R9RBAC\0\0` policy image against the
/// trusted root key, signed serving directory, and active sequence floor.
pub fn decode_live_policy(
    raw: &[u8],
    trust_key: [u8; 32],
    directory_body: &[u8],
    directory_signature: &[u8],
    min_seq: u64,
    current_epoch: u16,
) -> core::result::Result<DecodedPolicy, &'static str> {
    if raw.len() < RBAC_HEADER_LEN || raw.len() > MAX_LIVE_POLICY_BYTES {
        return Err("mesh: policy image length out of range");
    }
    let pin = pin_from_directory_signature(directory_signature, trust_key)?;
    let directory = VerifiedDirectory::verify(directory_signature, directory_body, &pin, 0)
        .map_err(|_| "mesh: policy refused")?;
    decode_and_verify(
        &DalekEd25519,
        raw,
        &pin.domain.0,
        min_seq,
        current_epoch,
        &pin,
        &directory,
    )
    .map_err(|_| "mesh: policy refused")
}

fn stats_policy_floor() -> u64 {
    let Some(handle) = stats_policy_handle() else { return 0 };
    let node = LockNode::new();
    handle.lock(&node).header.policy_seq
}

fn install_live_policy(policy: DecodedPolicy) -> u64 {
    let seq = policy.header.policy_seq;
    let handle = Arc::new(Lock::new("mesh-live-policy", policy));
    set_stats_policy(Some(Arc::clone(&handle)));
    note("policy", "rbac policy loaded");
    seq
}

fn parse_live_key(text: &str) -> Result<[u8; 32]> {
    if text.len() != 64 {
        return Err("mesh: policy key must be 64 hex characters");
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes()[index * 2])?;
        let lo = hex_nibble(text.as_bytes()[index * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(key)
}

fn read_ns_file(path: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut chan = ChanGuard::new(open_ns(path, OREAD)?);
    let mut bytes = Vec::new();
    loop {
        let offset = bytes.len();
        let want = (limit + 1 - offset).min(4096);
        if want == 0 {
            return Err("mesh: policy file too large");
        }
        let mut chunk = alloc::vec![0u8; want];
        let got = crate::namec::pread(chan.get_mut(), &mut chunk, offset as u64)? as usize;
        if got > want || offset + got > limit {
            return Err("mesh: policy file too large");
        }
        bytes.extend_from_slice(&chunk[..got]);
        if got == 0 {
            return Ok(bytes);
        }
    }
}

fn decode_hex_file(text: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    for byte in text.iter().copied() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        let nibble = hex_nibble(byte)?;
        match high {
            Some(hi) => {
                out.push((hi << 4) | nibble);
                high = None;
            }
            None => high = Some(nibble),
        }
        if out.len() > MAX_LIVE_POLICY_BYTES {
            return Err("mesh: policy file too large");
        }
    }
    if high.is_some() {
        return Err("mesh: odd-length policy hex");
    }
    Ok(out)
}

fn sibling_file(path: &[u8], name: &[u8]) -> Vec<u8> {
    if let Some(slash) = path.iter().rposition(|byte| *byte == b'/') {
        let mut sibling = path[..=slash].to_vec();
        sibling.extend_from_slice(name);
        sibling
    } else {
        name.to_vec()
    }
}

fn read_directory_file(path: &[u8], limit: usize, encoded_hex: bool) -> Result<Vec<u8>> {
    if encoded_hex {
        let hex_limit = limit.saturating_mul(2).saturating_add(4096);
        let decoded = decode_hex_file(&read_ns_file(path, hex_limit)?)?;
        if decoded.len() > limit {
            return Err("mesh: policy input file too large");
        }
        Ok(decoded)
    } else {
        read_ns_file(path, limit)
    }
}

fn load_live_policy(
    path: &[u8],
    key_text: &str,
    encoded_hex: bool,
    users_hex: Option<&[u8]>,
    users_sig_hex: Option<&[u8]>,
) -> Result<u64> {
    let key = parse_live_key(key_text)?;
    let raw = read_directory_file(path, MAX_LIVE_POLICY_BYTES, encoded_hex)?;
    let default_users = sibling_file(path, b"users");
    let default_signature = sibling_file(path, b"users.sig");
    let users_path = users_hex.unwrap_or(&default_users);
    let signature_path = users_sig_hex.unwrap_or(&default_signature);
    let users = read_directory_file(users_path, directory::MAX_BODY, encoded_hex)?;
    let signature = read_directory_file(signature_path, directory::HEADER_LEN, encoded_hex)?;
    let policy = decode_live_policy(
        &raw,
        key,
        &users,
        &signature,
        stats_policy_floor(),
        u16::MAX,
    )?;
    Ok(install_live_policy(policy))
}

fn stats_device_context() -> Result<(RbacPolicyHandle, MeshStatsCaller)> {
    let policy = stats_policy_handle().ok_or("permission denied")?;
    let caller = {
        let node = LockNode::new();
        let hooks = *STATS_HOOKS.lock(&node);
        hooks.and_then(|h| (h.caller)())
    }
    .ok_or("permission denied")?;
    Ok((policy, caller))
}

fn stats_device_context_opt() -> Option<(RbacPolicyHandle, MeshStatsCaller)> {
    let policy = stats_policy_handle()?;
    let caller = {
        let node = LockNode::new();
        let hooks = *STATS_HOOKS.lock(&node);
        hooks.and_then(|h| (h.caller)())
    }?;
    Some((policy, caller))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StatsOwner {
    kind: OwnerKind,
    provider_slot: u16,
    principal_uid: Option<Uid>,
}

/// One live conversation registered for R9MS/feedback exposition.
pub struct MeshStatsRegistration {
    pub conv_id: u32,
    pub peer_node_id: [u8; 16],
    pub owner: OwnerKind,
    pub owner_provider_slot: u16,
    pub owner_principal_uid: Option<Uid>,
    pub ring: Option<Arc<RateAccumulatorRing>>,
    pub feedback: Option<Arc<CachedFeedbackCell>>,
    pub meter_table: Option<Arc<PrincipalMeterTable>>,
    pub identity: Option<VerifiedIdentity>,
    pub active_lanes: u8,
    pub state_flags: EdgeFlags,
    pub hop_count_est: u16,
}

impl MeshStatsRegistration {
    /// A registration skeleton with fresh telemetry sources.
    pub fn new(
        conv_id: u32,
        peer_node_id: [u8; 16],
        owner: OwnerKind,
        owner_provider_slot: u16,
        owner_principal_uid: Option<Uid>,
    ) -> MeshStatsRegistration {
        MeshStatsRegistration {
            conv_id,
            peer_node_id,
            owner,
            owner_provider_slot,
            owner_principal_uid,
            ring: None,
            feedback: None,
            meter_table: None,
            identity: None,
            active_lanes: 0,
            state_flags: EdgeFlags(0),
            hop_count_est: 1,
        }
    }
}

struct FeedbackPublished {
    tick: u64,
    policy_seq: u64,
    generation: u64,
    baseline_after_drops: u64,
    record: CoherentFeedbackRecord,
}

struct StatsRow {
    reg: MeshStatsRegistration,
    ring: Arc<RateAccumulatorRing>,
    feedback: Arc<CachedFeedbackCell>,
    feedback_published: Option<FeedbackPublished>,
}

static STATS_ROWS: Lock<Vec<Option<StatsRow>>> = Lock::new("mesh-stats-rows", Vec::new());
static STATS_ROW_GEN: AtomicU64 = AtomicU64::new(0);
static STATS_QUOTA_TABLE: Lock<Option<Arc<PrincipalMeterTable>>> =
    Lock::new("mesh-stats-quota", None);

fn stats_quota_table() -> Arc<PrincipalMeterTable> {
    let node = LockNode::new();
    let mut guard = STATS_QUOTA_TABLE.lock(&node);
    if let Some(table) = guard.as_ref() {
        return Arc::clone(table);
    }
    let table = Arc::new(PrincipalMeterTable::new());
    *guard = Some(Arc::clone(&table));
    table
}

fn stats_register_from_session(
    conv_id: u32,
    peer_node_id: [u8; 16],
    caller: MeshStatsCaller,
    ring: Arc<RateAccumulatorRing>,
    table: Arc<PrincipalMeterTable>,
) {
    let Some(owner) = stats_caller_owner(&caller) else { return };
    let mut reg = MeshStatsRegistration::new(
        conv_id,
        peer_node_id,
        owner.kind,
        owner.provider_slot,
        owner.principal_uid,
    );
    reg.ring = Some(ring);
    reg.meter_table = Some(table);
    reg.identity = caller.identity;
    reg.active_lanes = 0x07;
    let _ = register_stats_connection(reg);
}

struct StatsRowGuard {
    conv_id: u32,
}

impl Drop for StatsRowGuard {
    fn drop(&mut self) {
        let _ = unregister_stats_connection(self.conv_id);
    }
}

fn bump_stats_row_gen() {
    let _ = STATS_ROW_GEN.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
        Some(cur.saturating_add(1))
    });
}

/// Register one bounded conversation row. Duplicate conversation ids and a
/// full fixed-capacity table are refused without mutating existing rows.
pub fn register_stats_connection(mut reg: MeshStatsRegistration) -> Result<()> {
    if reg.active_lanes & !0x07 != 0 {
        return Err("mesh: invalid stats lanes");
    }
    if reg.state_flags.bits() & !EdgeFlags::KNOWN_BITS != 0 {
        return Err("mesh: invalid stats flags");
    }
    reg.owner.validate_wire().map_err(|_| "mesh: invalid stats owner")?;
    if reg.hop_count_est == 0 {
        reg.hop_count_est = 1;
    }
    let ring = reg.ring.take().unwrap_or_else(|| Arc::new(RateAccumulatorRing::new()));
    let feedback = reg.feedback.take().unwrap_or_else(|| Arc::new(CachedFeedbackCell::new()));
    let conv_id = reg.conv_id;
    let node = LockNode::new();
    let mut rows = STATS_ROWS.lock(&node);
    if rows.iter().any(|slot| slot.as_ref().is_some_and(|row| row.reg.conv_id == conv_id)) {
        return Err("mesh: stats conv already registered");
    }
    let row = StatsRow { reg, ring, feedback, feedback_published: None };
    if let Some(slot) = rows.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(row);
    } else if rows.len() < MAX_STATS_SLOTS {
        rows.push(Some(row));
    } else {
        return Err("mesh: stats table full");
    }
    bump_stats_row_gen();
    Ok(())
}

/// Remove one conversation row, bumping the row-set generation.
pub fn unregister_stats_connection(conv_id: u32) -> bool {
    let node = LockNode::new();
    let mut rows = STATS_ROWS.lock(&node);
    let Some(slot) = rows.iter_mut().find(|slot| slot.as_ref().is_some_and(|r| r.reg.conv_id == conv_id))
    else {
        return false;
    };
    *slot = None;
    bump_stats_row_gen();
    true
}

/// Update live non-owner row metadata without changing row membership.
pub fn update_stats_connection(
    conv_id: u32,
    active_lanes: u8,
    state_flags: EdgeFlags,
    hop_count_est: u16,
) -> Result<()> {
    if active_lanes & !0x07 != 0 {
        return Err("mesh: invalid stats lanes");
    }
    if state_flags.bits() & !EdgeFlags::KNOWN_BITS != 0 {
        return Err("mesh: invalid stats flags");
    }
    let node = LockNode::new();
    let mut rows = STATS_ROWS.lock(&node);
    let Some(row) = rows.iter_mut().find_map(|slot| {
        slot.as_mut().filter(|row| row.reg.conv_id == conv_id)
    }) else {
        return Err("mesh: unknown stats conv");
    };
    row.reg.active_lanes = active_lanes;
    row.reg.state_flags = state_flags;
    row.reg.hop_count_est = hop_count_est.max(1);
    Ok(())
}

fn stats_row_metadata() -> Vec<(u32, [u8; 16], StatsOwner)> {
    let node = LockNode::new();
    let rows = STATS_ROWS.lock(&node);
    rows.iter()
        .filter_map(|slot| {
            let row = slot.as_ref()?;
            Some((
                row.reg.conv_id,
                row.reg.peer_node_id,
                StatsOwner {
                    kind: row.reg.owner,
                    provider_slot: row.reg.owner_provider_slot,
                    principal_uid: row.reg.owner_principal_uid,
                },
            ))
        })
        .collect()
}

fn stats_row_exists(conv_id: u32) -> bool {
    let node = LockNode::new();
    let rows = STATS_ROWS.lock(&node);
    rows.iter().any(|slot| slot.as_ref().is_some_and(|row| row.reg.conv_id == conv_id))
}

fn stats_caller_owner(caller: &MeshStatsCaller) -> Option<StatsOwner> {
    let identity = caller.identity.as_ref()?;
    if identity.validate().is_err() {
        return None;
    }
    let kind = match identity.auth_tier {
        0 => OwnerKind::Anonymous,
        1 => OwnerKind::FederatedUid {
            uid: identity.principal_uid?,
        },
        2 => OwnerKind::DomainMemberUid {
            uid: identity.principal_uid?,
        },
        SYSTEM_AUTH_TIER => OwnerKind::SystemPool,
        _ => return None,
    };
    Some(StatsOwner {
        kind,
        provider_slot: identity.provider_slot,
        principal_uid: identity.principal_uid,
    })
}

fn stats_owner_matches(caller: Option<StatsOwner>, row: StatsOwner) -> bool {
    let Some(caller) = caller else { return false };
    let (caller_kind, _) = caller.kind.to_wire();
    let (row_kind, _) = row.kind.to_wire();
    match (caller_kind, row_kind) {
        (OWNER_KIND_ANONYMOUS, OWNER_KIND_ANONYMOUS) => true,
        (OWNER_KIND_DOMAIN_MEMBER, OWNER_KIND_DOMAIN_MEMBER)
        | (OWNER_KIND_FEDERATED, OWNER_KIND_FEDERATED) => {
            caller.principal_uid.is_some()
                && caller.principal_uid == row.principal_uid
                && caller.provider_slot == row.provider_slot
        }
        (SYSTEM_OWNER_TIER, SYSTEM_OWNER_TIER) => true,
        _ => false,
    }
}

fn resolve_stats_ctx(policy: &DecodedPolicy, caller: &MeshStatsCaller) -> Option<ResolvedPrincipalCtx> {
    let identity = caller.identity.as_ref()?;
    if identity.validate().is_err() {
        return None;
    }
    if identity.is_anonymous() || identity.auth_tier == SYSTEM_AUTH_TIER {
        return Some(policy.resolve_anonymous());
    }
    let uid = identity.principal_uid?;
    let ctx = policy.resolve_principal(identity.provider_slot, uid, &identity.granted_groups)?;
    if identity.mapped_uid.is_some_and(|mapped| ctx.mapped_uid != Some(mapped)) {
        return None;
    }
    Some(ctx)
}

fn eval_stats_perms(
    policy: &DecodedPolicy,
    caller: &MeshStatsCaller,
    scope_id: u16,
) -> Option<PermMask> {
    let ctx = resolve_stats_ctx(policy, caller)?;
    policy.effective_permission(&ctx, scope_id).ok().map(|e| e.perm_mask)
}

fn stats_scope(policy: &DecodedPolicy, path: &str) -> u16 {
    policy.scope_by_path(path).map_or(0, |scope| scope.scope_id)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StatsFileKind {
    AggregateStats,
    AggregateFeedback,
    ConnStats(u32),
    ConnFeedback(u32),
}

impl StatsFileKind {
    fn path(self) -> String {
        match self {
            StatsFileKind::AggregateStats => String::from("/net/mesh/stats"),
            StatsFileKind::AggregateFeedback => String::from("/net/mesh/feedback"),
            StatsFileKind::ConnStats(conv) => format!("/net/mesh/{conv}/stats"),
            StatsFileKind::ConnFeedback(conv) => format!("/net/mesh/{conv}/feedback"),
        }
    }

    fn is_feedback(self) -> bool {
        matches!(self, StatsFileKind::AggregateFeedback | StatsFileKind::ConnFeedback(_))
    }

    fn record_len(self) -> usize {
        match self {
            StatsFileKind::AggregateStats => crate::mesh_stats::R9MS_LEN,
            StatsFileKind::AggregateFeedback | StatsFileKind::ConnFeedback(_) => {
                crate::mesh_stats::R9CF_LEN
            }
            StatsFileKind::ConnStats(_) => crate::mesh_stats::R9CS_LEN,
        }
    }

    fn conv_id(self) -> Option<u32> {
        match self {
            StatsFileKind::ConnStats(conv) | StatsFileKind::ConnFeedback(conv) => Some(conv),
            _ => None,
        }
    }
}

fn stats_kind_for_qid(path: u64, devno: u32) -> Option<StatsFileKind> {
    match path {
        MESH_STATS if devno == 0 => Some(StatsFileKind::AggregateStats),
        MESH_STATS => Some(StatsFileKind::ConnStats(devno)),
        MESH_FEEDBACK if devno == 0 => Some(StatsFileKind::AggregateFeedback),
        MESH_FEEDBACK => Some(StatsFileKind::ConnFeedback(devno)),
        _ => None,
    }
}

fn stats_conn_file_path(conv: u32) -> String {
    format!("/net/mesh/{conv}/stats")
}

fn stats_conn_dir_path(conv: u32) -> String {
    format!("/net/mesh/{conv}")
}

fn stats_authorized_rows(
    policy: &DecodedPolicy,
    caller: &MeshStatsCaller,
    kind: StatsFileKind,
) -> core::result::Result<Vec<u32>, &'static str> {
    let file_path = kind.path();
    let file_scope = stats_scope(policy, &file_path);
    let file_perms = eval_stats_perms(policy, caller, file_scope).ok_or("permission denied")?;
    if !file_perms.contains(PermMask::READ) {
        return Err("permission denied");
    }
    match kind {
        StatsFileKind::AggregateStats | StatsFileKind::AggregateFeedback => {
            let audit_file = file_perms.contains(STATS_AUDIT_PERM);
            let caller_owner = stats_caller_owner(caller);
            let metadata = stats_row_metadata();
            let mut rows = Vec::new();
            for (conv, peer, owner) in metadata {
                let row_scope = stats_scope(policy, &stats_conn_file_path(conv));
                let row_perms = eval_stats_perms(policy, caller, row_scope).unwrap_or(PermMask::EMPTY);
                if !row_perms.contains(PermMask::READ) {
                    continue;
                }
                let audit = audit_file || row_perms.contains(STATS_AUDIT_PERM);
                if audit || stats_owner_matches(caller_owner, owner) {
                    rows.push((peer, conv));
                }
            }
            rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            Ok(rows.into_iter().map(|(_, conv)| conv).collect())
        }
        StatsFileKind::ConnStats(conv) | StatsFileKind::ConnFeedback(conv) => {
            let caller_owner = stats_caller_owner(caller);
            let metadata = stats_row_metadata();
            let Some((_, _, owner)) = metadata.into_iter().find(|(id, _, _)| *id == conv) else {
                return Err("mesh: no such file");
            };
            let audit = file_perms.contains(STATS_AUDIT_PERM);
            if audit || stats_owner_matches(caller_owner, owner) {
                Ok(vec![conv])
            } else {
                Err("permission denied")
            }
        }
    }
}

fn stats_can(policy: &DecodedPolicy, caller: &MeshStatsCaller, path: &str, required: PermMask) -> bool {
    eval_stats_perms(policy, caller, stats_scope(policy, path))
        .is_some_and(|perms| perms.contains(required))
}

fn stats_conn_visible(policy: &DecodedPolicy, caller: &MeshStatsCaller, conv: u32) -> bool {
    if !stats_can(policy, caller, &stats_conn_dir_path(conv), PermMask::WALK) {
        return false;
    }
    let file_perms = eval_stats_perms(
        policy,
        caller,
        stats_scope(policy, &stats_conn_file_path(conv)),
    )
    .unwrap_or(PermMask::EMPTY);
    if !file_perms.contains(PermMask::READ) {
        return false;
    }
    let Some(caller_owner) = stats_caller_owner(caller) else { return false; };
    let Some((_, _, owner)) = stats_row_metadata()
        .into_iter()
        .find(|(id, _, _)| *id == conv)
    else {
        return false;
    };
    file_perms.contains(STATS_AUDIT_PERM) || stats_owner_matches(Some(caller_owner), owner)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StatsSample {
    conv_id: u32,
    peer_node_id: [u8; 16],
    owner: OwnerKind,
    active_lanes: u8,
    state_flags: EdgeFlags,
    hop_count_est: u16,
    snap: RateRingSnapshot,
    feedback: CoherentFeedbackRecord,
    shaping_active: bool,
    q8: u8,
}

fn sample_stats_row(
    row: &mut StatsRow,
    policy_seq: u64,
    now_ms: u64,
) -> core::result::Result<StatsSample, &'static str> {
    let ring = Arc::clone(&row.ring);
    let snap = ring.snapshot(now_ms);
    let feedback_cell = Arc::clone(&row.feedback);
    let ring_for_refresh = Arc::clone(&row.ring);
    let scales = feedback_cell.load_or_refresh(now_ms, |tick| ring_for_refresh.snapshot(tick));
    let mut shaping_active = scales.shaping_active();
    if let (Some(table), Some(identity)) = (&row.reg.meter_table, row.reg.identity.as_ref()) {
        let identity = identity.clone().with_policy_seq(policy_seq);
        if identity.validate().is_ok() {
            if let Some(meter) = table.snapshot(&identity, &scales, now_ms) {
                shaping_active |= meter.shaping_active;
            }
        }
    }
    let q8 = scales.anon_scale_q8().max(Q8_SEMANTIC_MIN);
    let tick = now_ms >> 6;
    let feedback = match &row.feedback_published {
        Some(published) if published.tick == tick && published.policy_seq == policy_seq => {
            published.record.clone()
        }
        previous => {
            let baseline = previous.as_ref().map_or(0, |p| p.baseline_after_drops);
            let generation = previous.as_ref().map_or(0, |p| p.generation).saturating_add(1);
            let window_drops = snap
                .auth_drops_total
                .saturating_sub(baseline)
                .min(u32::MAX as u64) as u32;
            let flags = (scales.heavy_congestion as u16) | ((shaping_active as u16) << 1);
            let record = CoherentFeedbackRecord {
                version: 1,
                algorithm_version: 1,
                flags,
                conv_id: row.reg.conv_id,
                window_ms: snap.window_ms,
                peer_node_id: row.reg.peer_node_id,
                owner: row.reg.owner,
                active_lanes: row.reg.active_lanes,
                policy_seq,
                feedback_tick: tick,
                published_generation: generation,
                window_start_ms: now_ms.saturating_sub(snap.window_ms as u64),
                window_end_ms: now_ms,
                srtt_us: snap.srtt_us,
                rttvar_us: snap.rttvar_us,
                min_rtt_us: snap.min_rtt_us,
                inflight_bytes: snap.inflight_bytes,
                prev_drop_count: baseline.min(u32::MAX as u64) as u32,
                window_drop_count: window_drops,
                total_auth_drops: snap.auth_drops_total,
                total_security_rejects: snap.security_rejects_total,
                base_fp10: scales.base_fp10,
                elastic_fp10: scales.elastic_fp10,
            };
            row.feedback_published = Some(FeedbackPublished {
                tick,
                policy_seq,
                generation,
                baseline_after_drops: snap.auth_drops_total,
                record: record.clone(),
            });
            record
        }
    };
    Ok(StatsSample {
        conv_id: row.reg.conv_id,
        peer_node_id: row.reg.peer_node_id,
        owner: row.reg.owner,
        active_lanes: row.reg.active_lanes,
        state_flags: row.reg.state_flags,
        hop_count_est: row.reg.hop_count_est,
        snap,
        feedback,
        shaping_active,
        q8,
    })
}

fn stats_samples_for(
    conv_ids: &[u32],
    policy_seq: u64,
    now_ms: u64,
) -> core::result::Result<Vec<StatsSample>, &'static str> {
    let node = LockNode::new();
    let mut rows = STATS_ROWS.lock(&node);
    let mut out = Vec::with_capacity(conv_ids.len());
    for &conv in conv_ids {
        let Some(slot) = rows
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|row| row.reg.conv_id == conv))
        else {
            return Err("mesh: stale snapshot");
        };
        let Some(row) = slot.as_mut() else { return Err("mesh: stale snapshot"); };
        out.push(sample_stats_row(row, policy_seq, now_ms)?);
    }
    Ok(out)
}

fn stats_r9ms_row(sample: &StatsSample, policy_seq: u64) -> MeshEdgeStatWire {
    let mut state_flags = sample.state_flags;
    if sample.shaping_active {
        state_flags = state_flags | EdgeFlags::RBAC_SHAPING;
    }
    MeshEdgeStatWire {
        conv_id: sample.conv_id,
        peer_node_id: sample.peer_node_id,
        owner: sample.owner,
        active_lanes: sample.active_lanes,
        state_flags,
        window_ms: sample.snap.window_ms,
        hop_count_est: sample.hop_count_est,
        feedback_scale_q8: sample.q8,
        rx_bps: sample.snap.rx_bytes_per_sec,
        tx_bps: sample.snap.tx_bytes_per_sec,
        total_rx_bytes: sample.snap.total_rx_bytes,
        total_tx_bytes: sample.snap.total_tx_bytes,
        srtt_us: sample.snap.srtt_us,
        rttvar_us: sample.snap.rttvar_us,
        min_rtt_us: sample.snap.min_rtt_us,
        inflight_bytes: sample.snap.inflight_bytes,
        drop_count: sample.snap.drop_count_u32(),
        policy_seq,
    }
}

fn stats_r9cs_row(sample: &StatsSample, shaping_active: bool) -> ConnStatWire {
    let mut edge = sample.state_flags;
    if shaping_active {
        edge = edge | EdgeFlags::RBAC_SHAPING;
    }
    let mut flags = edge.to_conn_overlap();
    if sample.active_lanes & 0x01 != 0 {
        flags = flags | ConnFlags::CONTROL_ACTIVE;
    }
    if sample.active_lanes & 0x02 != 0 {
        flags = flags | ConnFlags::METADATA_ACTIVE;
    }
    if sample.active_lanes & 0x04 != 0 {
        flags = flags | ConnFlags::BULK_ACTIVE;
    }
    ConnStatWire {
        window_ms: sample.snap.window_ms,
        flags,
        rx_bps: sample.snap.rx_bytes_per_sec,
        tx_bps: sample.snap.tx_bytes_per_sec,
        total_rx_bytes: sample.snap.total_rx_bytes,
        total_tx_bytes: sample.snap.total_tx_bytes,
        srtt_us: sample.snap.srtt_us,
        rttvar_us: sample.snap.rttvar_us,
        min_rtt_us: sample.snap.min_rtt_us,
        inflight_bytes: sample.snap.inflight_bytes,
    }
}

struct StatsSnapshot {
    token: u32,
    kind: StatsFileKind,
    policy_seq: u64,
    row_gen: u64,
    caller: MeshStatsCaller,
    rows: Vec<u32>,
}

static STATS_SNAPSHOTS: Lock<VecDeque<StatsSnapshot>> = Lock::new("mesh-stats-snaps", VecDeque::new());
static NEXT_SNAPSHOT_TOKEN: AtomicU32 = AtomicU32::new(1);

fn stats_snapshot_store(
    kind: StatsFileKind,
    policy_seq: u64,
    row_gen: u64,
    caller: MeshStatsCaller,
    rows: Vec<u32>,
) -> u32 {
    let node = LockNode::new();
    let mut snapshots = STATS_SNAPSHOTS.lock(&node);
    let token = loop {
        let candidate = NEXT_SNAPSHOT_TOKEN.fetch_add(1, Ordering::AcqRel);
        if candidate != 0 && !snapshots.iter().any(|snap| snap.token == candidate) {
            break candidate;
        }
    };
    while snapshots.len() >= MAX_STATS_SNAPSHOTS {
        let _ = snapshots.pop_front();
    }
    snapshots.push_back(StatsSnapshot { token, kind, policy_seq, row_gen, caller, rows });
    token
}

fn stats_snapshot_lookup(
    token: u32,
    kind: StatsFileKind,
    policy_seq: u64,
    row_gen: u64,
    caller: MeshStatsCaller,
) -> core::result::Result<Vec<u32>, &'static str> {
    if token == 0 {
        return Err("mesh: stale snapshot");
    }
    let node = LockNode::new();
    let snapshots = STATS_SNAPSHOTS.lock(&node);
    let Some(snapshot) = snapshots.iter().find(|snap| snap.token == token) else {
        return Err("mesh: stale snapshot");
    };
    if snapshot.kind != kind
        || snapshot.policy_seq != policy_seq
        || snapshot.row_gen != row_gen
        || snapshot.caller != caller
    {
        return Err("mesh: stale snapshot");
    }
    Ok(snapshot.rows.clone())
}

fn stats_authorized_snapshot(
    policy: &DecodedPolicy,
    caller: &MeshStatsCaller,
    kind: StatsFileKind,
) -> core::result::Result<(u64, Vec<u32>), &'static str> {
    let rows = stats_authorized_rows(policy, caller, kind)?;
    Ok((policy.header.policy_seq, rows))
}

fn stats_snapshot_at_open(kind: StatsFileKind) -> core::result::Result<u32, &'static str> {
    let (policy_handle, caller) = stats_device_context()?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    let (policy_seq, rows) = stats_authorized_snapshot(&policy, &caller, kind)?;
    drop(policy);
    let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
    Ok(stats_snapshot_store(kind, policy_seq, row_gen, caller, rows))
}


fn stats_build_binary_records(
    kind: StatsFileKind,
    conv_ids: &[u32],
    policy_seq: u64,
    now_ms: u64,
) -> core::result::Result<Vec<u8>, &'static str> {
    let samples = stats_samples_for(conv_ids, policy_seq, now_ms)?;
    let mut out = Vec::new();
    match kind {
        StatsFileKind::AggregateStats => {
            for sample in &samples {
                let row = stats_r9ms_row(sample, policy_seq);
                let encoded = encode_r9ms(&row).map_err(|err| match err {
                    crate::mesh_stats::StatEncodeError::PolicySeqOverflow => {
                        "mesh: policy sequence overflow"
                    }
                    _ => "mesh: r9ms encode failed",
                })?;
                out.extend_from_slice(&encoded);
            }
        }
        StatsFileKind::ConnStats(_) => {
            for sample in &samples {
                let row = stats_r9cs_row(sample, sample.shaping_active);
                out.extend_from_slice(&encode_r9cs(&row));
            }
        }
        StatsFileKind::AggregateFeedback | StatsFileKind::ConnFeedback(_) => {
            for sample in &samples {
                let encoded = sample
                    .feedback
                    .encode()
                    .map_err(|_| "mesh: feedback encode failed")?;
                out.extend_from_slice(&encoded);
            }
        }
    }
    Ok(out)
}

fn stats_build_text(
    kind: StatsFileKind,
    conv_ids: &[u32],
    policy_seq: u64,
    now_ms: u64,
) -> core::result::Result<Vec<u8>, &'static str> {
    if kind.is_feedback() {
        return Err("mesh: feedback requires binary open");
    }
    let samples = stats_samples_for(conv_ids, policy_seq, now_ms)?;
    let mut out = Vec::new();
    match kind {
        StatsFileKind::AggregateStats => {
            for sample in &samples {
                let row = stats_r9ms_row(sample, policy_seq);
                let _ = encode_r9ms(&row).map_err(|err| match err {
                    crate::mesh_stats::StatEncodeError::PolicySeqOverflow => {
                        "mesh: policy sequence overflow"
                    }
                    _ => "mesh: r9ms encode failed",
                })?;
                out.extend_from_slice(format_r9ms_line(&row).as_bytes());
                out.push(b'\n');
            }
        }
        StatsFileKind::ConnStats(_) => {
            for sample in &samples {
                let row = stats_r9cs_row(sample, sample.shaping_active);
                out.extend_from_slice(
                    format_r9cs_text_with_drops(&row, sample.snap.auth_drops_total).as_bytes(),
                );
            }
        }
        StatsFileKind::AggregateFeedback | StatsFileKind::ConnFeedback(_) => unreachable!(),
    }
    Ok(out)
}

fn stats_render_page(
    kind: StatsFileKind,
    caller: MeshStatsCaller,
    policy_seq: u64,
    row_gen: u64,
    token: u32,
    refresh_token: bool,
    conv_ids: &[u32],
    offset: u64,
    count: u32,
    format: OpenFormat,
) -> core::result::Result<(Vec<u8>, Option<u32>), &'static str> {
    let now_ms = crate::clock::now_ms();
    if format.is_binary() {
        if kind.is_feedback() && format.version() != 1 {
            return Err("mesh: unsupported feedback format version");
        }
        let record_len = kind.record_len();
        if count == 0 {
            return Ok((Vec::new(), refresh_token.then_some(token)));
        }
        if (count as usize) < record_len {
            return Err("mesh: short buffer");
        }
        let max_count = MAX_STATS_PAGE_RECORDS.saturating_mul(record_len).min(u32::MAX as usize) as u32;
        let count = count.min(max_count);
        let range = page_record_range(conv_ids.len(), record_len, offset, count).map_err(|err| {
            match err {
                PaginationError::InvalidOffset => "mesh: invalid offset",
                PaginationError::ShortBuffer => "mesh: short buffer",
                PaginationError::StaleSnapshot => "mesh: stale snapshot",
            }
        })?;
        if range.is_empty() {
            return Ok((Vec::new(), refresh_token.then_some(token)));
        }
        let bytes = stats_build_binary_records(kind, &conv_ids[range], policy_seq, now_ms)?;
        let _ = (caller, row_gen);
        Ok((bytes, refresh_token.then_some(token)))
    } else {
        let full = stats_build_text(kind, conv_ids, policy_seq, now_ms)?;
        let start = usize::try_from(offset).map_err(|_| "mesh: invalid offset")?.min(full.len());
        let end = start.saturating_add(count as usize).min(full.len());
        Ok((full[start..end].to_vec(), refresh_token.then_some(token)))
    }
}

fn stats_device_authorize_and_rows(
    kind: StatsFileKind,
) -> core::result::Result<(MeshStatsCaller, u64, Vec<u32>, u64), &'static str> {
    let (policy_handle, caller) = stats_device_context()?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    let file_perms = eval_stats_perms(&policy, &caller, stats_scope(&policy, &kind.path()))
        .ok_or("permission denied")?;
    if !file_perms.contains(PermMask::READ) {
        return Err("permission denied");
    }
    let (policy_seq, rows) = stats_authorized_snapshot(&policy, &caller, kind)?;
    drop(policy);
    let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
    Ok((caller, policy_seq, rows, row_gen))
}

fn stats_write_device_read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let kind = stats_kind_for_qid(c.qid.path, c.devno).ok_or("mesh: not a stats file")?;
    let format = OpenFormat::from_open_mode(c.mode);
    if kind.is_feedback() && !format.is_binary() {
        return Err("mesh: feedback requires binary open");
    }
    let (caller, policy_seq, fresh_rows, row_gen) = stats_device_authorize_and_rows(kind)?;
    let streaming = offset == u64::MAX;
    let off = if streaming { c.offset } else { offset };
    let (rows, token, refresh_token) = if off == 0 {
        let token = stats_snapshot_store(kind, policy_seq, row_gen, caller.clone(), fresh_rows.clone());
        c.qid.vers = token;
        (fresh_rows, token, true)
    } else {
        let token = c.qid.vers;
        let rows = stats_snapshot_lookup(token, kind, policy_seq, row_gen, caller.clone())?;
        (rows, token, false)
    };
    let (bytes, _) = stats_render_page(
        kind,
        caller,
        policy_seq,
        row_gen,
        token,
        refresh_token,
        &rows,
        off,
        buf.len().min(u32::MAX as usize) as u32,
        format,
    )?;
    let n = bytes.len().min(buf.len());
    buf[..n].copy_from_slice(&bytes[..n]);
    if streaming {
        c.offset = off.saturating_add(n as u64);
    }
    Ok(n as u64)
}

fn stats_walk_authorized(kind: StatsFileKind) -> Result<()> {
    let (policy_handle, caller) = stats_device_context()?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    if !stats_can(&policy, &caller, &kind.path(), PermMask::WALK) {
        return Err("permission denied");
    }
    if let Some(conv) = kind.conv_id()
        && !stats_conn_visible(&policy, &caller, conv)
    {
        return Err("mesh: no such file");
    }
    Ok(())
}

fn stats_device_stat_authorized(kind: StatsFileKind) -> Result<()> {
    let (policy_handle, caller) = stats_device_context()?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    if !stats_can(&policy, &caller, &kind.path(), PermMask::STAT) {
        return Err("permission denied");
    }
    if let Some(conv) = kind.conv_id()
        && !stats_conn_visible(&policy, &caller, conv)
    {
        return Err("mesh: no such file");
    }
    Ok(())
}

/// Walk one `#m` name.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("mesh: walk of a non-directory");
    }
    let (path, typ, devno) = if c.qid.path & !MESH_CONN_MASK == MESH_CONN_DIR {
        let conn = (c.qid.path & MESH_CONN_MASK) as u32;
        match name {
            b"ring" => (MESH_RING, QTFILE, conn),
            b"stats" => {
                let kind = StatsFileKind::ConnStats(conn);
                stats_walk_authorized(kind)?;
                (MESH_STATS, QTFILE, conn)
            }
            b"feedback" => {
                let kind = StatsFileKind::ConnFeedback(conn);
                stats_walk_authorized(kind)?;
                (MESH_FEEDBACK, QTFILE, conn)
            }
            _ => return Err("mesh: name not found"),
        }
    } else {
        match name {
            b"ctl" => (MESH_CTL, QTFILE, c.devno),
            b"status" => (MESH_STATUS, QTFILE, c.devno),
            b"healthy_replicas" => (MESH_HEALTH, QTFILE, c.devno),
            b"ring" => (MESH_RING, QTFILE, c.devno),
            b"stats" => {
                let kind = StatsFileKind::AggregateStats;
                stats_walk_authorized(kind)?;
                (MESH_STATS, QTFILE, 0)
            }
            b"feedback" => {
                let kind = StatsFileKind::AggregateFeedback;
                stats_walk_authorized(kind)?;
                (MESH_FEEDBACK, QTFILE, 0)
            }
            _ => match core::str::from_utf8(name).ok().and_then(|n| n.parse::<u32>().ok()) {
                Some(conn) => {
                    if let Some((policy_handle, caller)) = stats_device_context_opt() {
                        let node = LockNode::new();
                        let policy = policy_handle.lock(&node);
                        if !stats_row_exists(conn) || !stats_conn_visible(&policy, &caller, conn) {
                            return Err("mesh: name not found");
                        }
                    }
                    (MESH_CONN_DIR | u64::from(conn), QTDIR, conn)
                }
                None => return Err("mesh: name not found"),
            },
        }
    };
    let mut nc = Chan::new(DEV_MESH, Qid { path, vers: 0, typ }, 0);
    nc.devno = devno;
    nc.path = c.path.clone();
    nc.path.extend_from_slice(b"/");
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open a `#m` file (`ctl` write/read-write, `status` read-only, stats read-only).
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    if (c.qid.path == MESH_STATUS || c.qid.path == MESH_HEALTH) && access != OREAD {
        return Err("mesh: file is read-only");
    }
    if c.qid.path == MESH_CTL && access == OREAD {
        return Err("mesh: ctl is write-only");
    }
    if c.qid.typ == QTDIR {
        if access != OREAD {
            return Err("mesh: directory opens OREAD only");
        }
        if OpenFormat::from_open_mode(mode).is_binary() {
            return Err("mesh: binary format applies to files only");
        }
        let mut nc = Chan::new(DEV_MESH, c.qid, access);
        nc.path = c.path.clone();
        nc.devno = c.devno;
        nc.copen = true;
        return Ok(nc);
    }
    if let Some(kind) = stats_kind_for_qid(c.qid.path, c.devno) {
        if access != OREAD {
            return Err("mesh: file is read-only");
        }
        let format = OpenFormat::from_open_mode(mode);
        if kind.is_feedback() && !format.is_binary() {
            return Err("mesh: feedback requires binary open");
        }
        let token = stats_snapshot_at_open(kind)?;
        let mut nc = Chan::new(
            DEV_MESH,
            Qid { path: c.qid.path, vers: token, typ: QTFILE },
            format.apply_open_mode(access),
        );
        nc.devno = c.devno;
        nc.path = c.path.clone();
        nc.copen = true;
        return Ok(nc);
    }
    let mut nc = Chan::new(DEV_MESH, c.qid, mode);
    nc.path = c.path.clone();
    nc.copen = true;
    if c.qid.path == MESH_RING {
        if c.devno != 0 && mount_endpoint(c.devno).is_none() {
            return Err("mesh: unknown connection");
        }
        if c.devno == 0 {
            let id = crate::attach::create_ring().map_err(|_| "mesh: ring segment unavailable")?;
            nc.ring = Some(id);
        } else {
            let existing = {
                let node = LockNode::new();
                CONN_RINGS
                    .lock(&node)
                    .iter()
                    .find(|(conn, _)| *conn == c.devno)
                    .map(|(_, id)| *id)
            };
            if let Some(id) = existing
                && crate::attach::ring_alive(id)
            {
                crate::attach::retain_ring(id);
                nc.ring = Some(id);
                return Ok(nc);
            }
            let id = crate::attach::create_ring().map_err(|_| "mesh: ring segment unavailable")?;
            let ring = match MappedRing::attach(id, 16, 64 * 1024) {
                Ok(ring) => Arc::new(ring),
                Err(_) => {
                    crate::attach::release_ring(id);
                    return Err("mesh: ring attach failed");
                }
            };
            crate::ring::hold(id);
            crate::attach::retain_ring(id);
            let mut retired = None;
            {
                let node = LockNode::new();
                let mut rings = CONN_RINGS.lock(&node);
                if let Some(slot) = rings.iter_mut().find(|(conn, _)| *conn == c.devno) {
                    retired = Some(slot.1);
                    slot.1 = id;
                } else {
                    rings.push((c.devno, id));
                }
                let mut jobs = RING_JOBS.lock(&node);
                if let Some(slot) = jobs.iter_mut().find(|job| job.conn == c.devno) {
                    slot.ring = ring;
                } else {
                    jobs.push(RingJob { conn: c.devno, ring });
                }
            }
            if let Some(old) = retired
                && old != id
            {
                crate::ring::unhold(old);
                crate::attach::release_ring(old);
            }
            start_ring_worker();
            nc.ring = Some(id);
        }
    }
    Ok(nc)
}

fn write_mesh_stat_record(
    sb: &mut [u8],
    name: &[u8],
    qid_path: u64,
    typ: u8,
    mode: u32,
    length: u64,
) -> Result<u64> {
    let need = 2 + 39 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("mesh: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0);
    w.u32(DEV_MESH as u32);
    w.u8(typ);
    w.u32(0);
    w.u64(qid_path);
    w.u32(mode);
    w.u32(0);
    w.u32(0);
    w.u64(length);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda");
    Ok(w.finish())
}

fn emit_mesh_stat(
    listing: &mut Vec<u8>,
    name: &[u8],
    qid_path: u64,
    typ: u8,
    mode: u32,
) -> Result<()> {
    let need = 2 + 39 + (2 + name.len()) + 3 * (2 + 6);
    let start = listing.len();
    listing.resize(start + need, 0);
    write_mesh_stat_record(&mut listing[start..], name, qid_path, typ, mode, 0)?;
    Ok(())
}

fn mesh_dir_listing(c: &Chan) -> Result<Vec<u8>> {
    let mut listing = Vec::new();
    if c.qid.path == MESH_DIR {
        emit_mesh_stat(&mut listing, b"ctl", MESH_CTL, QTFILE, 0o666)?;
        emit_mesh_stat(&mut listing, b"status", MESH_STATUS, QTFILE, 0o444)?;
        emit_mesh_stat(&mut listing, b"healthy_replicas", MESH_HEALTH, QTFILE, 0o444)?;
        emit_mesh_stat(&mut listing, b"ring", MESH_RING, QTFILE, 0o666)?;
        if let Some((policy_handle, caller)) = stats_device_context_opt() {
            let node = LockNode::new();
            let policy = policy_handle.lock(&node);
            if stats_can(&policy, &caller, "/net/mesh/stats", PermMask::WALK) {
                emit_mesh_stat(&mut listing, b"stats", MESH_STATS, QTFILE, 0o444)?;
            }
            if stats_can(&policy, &caller, "/net/mesh/feedback", PermMask::WALK) {
                emit_mesh_stat(&mut listing, b"feedback", MESH_FEEDBACK, QTFILE, 0o444)?;
            }
            let metadata = stats_row_metadata();
            let mut convs: Vec<u32> = metadata.into_iter().map(|(conv, _, _)| conv).collect();
            convs.sort_unstable();
            for conv in convs {
                if stats_conn_visible(&policy, &caller, conv) {
                    let name = format!("{conv}");
                    emit_mesh_stat(
                        &mut listing,
                        name.as_bytes(),
                        MESH_CONN_DIR | u64::from(conv),
                        QTDIR,
                        0o555,
                    )?;
                }
            }
        }
        return Ok(listing);
    }
    if c.qid.path & !MESH_CONN_MASK == MESH_CONN_DIR {
        let conn = (c.qid.path & MESH_CONN_MASK) as u32;
        if let Some((policy_handle, caller)) = stats_device_context_opt() {
            let node = LockNode::new();
            let policy = policy_handle.lock(&node);
            if !stats_conn_visible(&policy, &caller, conn) {
                return Err("permission denied");
            }
            if !stats_can(&policy, &caller, &stats_conn_dir_path(conn), PermMask::READ) {
                return Err("permission denied");
            }
            emit_mesh_stat(&mut listing, b"ring", MESH_RING, QTFILE, 0o666)?;
            if stats_can(&policy, &caller, &stats_conn_file_path(conn), PermMask::WALK) {
                emit_mesh_stat(&mut listing, b"stats", MESH_STATS, QTFILE, 0o444)?;
            }
            if stats_can(
                &policy,
                &caller,
                &format!("/net/mesh/{conn}/feedback"),
                PermMask::WALK,
            ) {
                emit_mesh_stat(&mut listing, b"feedback", MESH_FEEDBACK, QTFILE, 0o444)?;
            }
        } else {
            emit_mesh_stat(&mut listing, b"ring", MESH_RING, QTFILE, 0o666)?;
        }
        return Ok(listing);
    }
    Err("mesh: read of a non-directory")
}

fn copy_read_window(listing: &[u8], buf: &mut [u8], off: u64) -> u64 {
    let start = (off as usize).min(listing.len());
    let avail = &listing[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    n as u64
}

/// Read `#m/status`, stats files, or directory listings.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    if c.qid.typ == QTDIR {
        let listing = mesh_dir_listing(c)?;
        let streaming = offset == u64::MAX;
        let off = if streaming { c.offset } else { offset };
        let n = copy_read_window(&listing, buf, off);
        if streaming {
            c.offset = off.saturating_add(n);
        }
        return Ok(n);
    }
    if stats_kind_for_qid(c.qid.path, c.devno).is_some() {
        return stats_write_device_read(c, buf, offset);
    }
    let text = if c.qid.path == MESH_RING {
        if c.devno != 0 {
            alloc::format!("ring {}\n", c.devno)
        } else {
            alloc::string::String::from("ring\n")
        }
    } else if c.qid.path == MESH_HEALTH {
        let node = LockNode::new();
        let healthy = HEALTHY.lock(&node);
        let mut text = alloc::format!("# gen={}\n", HEALTHY_GEN.load(Ordering::Acquire));
        for replica in healthy.iter() {
            text.push_str(&alloc::format!("{replica}\n"));
        }
        text
    } else if c.qid.path != MESH_STATUS {
        return Err("mesh: not readable");
    } else {
        let node = LockNode::new();
        let st = STATUS.lock(&node);
        format!(
            "state={} accepts={} mounts={} stage={} last={}\n",
            st.state,
            st.accepts,
            st.mounts,
            crate::exportfs::boot_stage(),
            st.last.as_str()
        )
    };
    let off = if offset == u64::MAX { c.offset } else { offset };
    let n = copy_read_window(text.as_bytes(), buf, off);
    if offset == u64::MAX {
        c.offset = off.saturating_add(n);
    }
    Ok(n)
}

/// Write `#m/ctl`.
pub fn write(c: &mut Chan, buf: &[u8]) -> Result<u64> {
    if c.qid.path != MESH_CTL {
        return Err("mesh: not writable");
    }
    let text = core::str::from_utf8(buf).map_err(|_| "mesh: ctl is not utf-8")?;
    let mut words = text.split_whitespace();
    let verb = words.next().ok_or("mesh: empty ctl")?;
    match verb {
        "export" | "mount" => certified::control(verb, words)?,
        "rebind" => {
            let id: u32 = words
                .next()
                .ok_or("mesh: rebind needs a mount id")?
                .parse()
                .map_err(|_| "mesh: bad mount id")?;
            let target = words.next().ok_or("mesh: rebind needs an address or fd")?;
            if let Ok(fd) = target.parse::<u32>() {
                if words.next().is_some() {
                    return Err("mesh: rebind fd form takes no extra fields");
                }
                rebind_connection_fd(id, fd)?;
            } else {
                let ip = target.as_bytes().to_vec();
                let port = parse_u16(words.next().ok_or("mesh: rebind needs a port")?)?;
                if words.next().is_some() {
                    return Err("mesh: rebind ip form takes no extra fields");
                }
                rebind_connection(id, &ip, port)?;
            }
        }
        "rbac" | "rbac-hex" => {
            let path = words.next().ok_or("mesh: rbac needs a policy path")?;
            let key = words.next().ok_or("mesh: rbac needs a trust key")?;
            let rest: Vec<&str> = words.collect();
            let (users, signature) = match (verb, rest.as_slice()) {
                ("rbac", []) => (None, None),
                ("rbac-hex", []) => (None, None),
                ("rbac-hex", [users, signature]) => {
                    (Some(users.as_bytes()), Some(signature.as_bytes()))
                }
                ("rbac", _) => return Err("mesh: rbac takes only a path and trust key"),
                _ => {
                    return Err(
                        "mesh: rbac-hex takes a path, trust key, and optional hex users and users.sig paths",
                    );
                }
            };
            load_live_policy(path.as_bytes(), key, verb == "rbac-hex", users, signature)?;
        }
        "health" => {
            let replica: u32 = words
                .next()
                .ok_or("mesh: health needs a replica id")?
                .parse()
                .map_err(|_| "mesh: bad replica id")?;
            let up = match words.next().ok_or("mesh: health needs up|down")? {
                "up" => true,
                "down" => false,
                _ => return Err("mesh: health wants up or down"),
            };
            let _ = mark_health(replica, up);
        }
        _ => return Err("mesh: unknown ctl verb"),
    }
    Ok(buf.len() as u64)
}

/// Stat one `#m` file.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    if let Some(kind) = stats_kind_for_qid(c.qid.path, c.devno) {
        stats_device_stat_authorized(kind)?;
        let name: &[u8] = if kind.is_feedback() { b"feedback" } else { b"stats" };
        return write_mesh_stat_record(sb, name, c.qid.path, QTFILE, 0o444, 0);
    }
    let conn_name;
    let name: &[u8] = match c.qid.path {
        MESH_DIR => b"m",
        path if path & !MESH_CONN_MASK == MESH_CONN_DIR => {
            let conn = (path & MESH_CONN_MASK) as u32;
            if let Some((policy_handle, caller)) = stats_device_context_opt() {
                let node = LockNode::new();
                let policy = policy_handle.lock(&node);
                if !stats_row_exists(conn) || !stats_conn_visible(&policy, &caller, conn) {
                    return Err("mesh: unknown qid");
                }
            }
            conn_name = alloc::format!("{}", conn);
            conn_name.as_bytes()
        }
        MESH_CTL => b"ctl",
        MESH_STATUS => b"status",
        MESH_HEALTH => b"healthy_replicas",
        MESH_RING => b"ring",
        _ => return Err("mesh: unknown qid"),
    };
    let typ = if c.qid.typ == QTDIR { QTDIR } else { QTFILE };
    let mode = if c.qid.typ == QTDIR { 0o555 } else { 0o666 };
    write_mesh_stat_record(sb, name, c.qid.path, typ, mode, 0)
}

fn parse_u16(text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| "mesh: bad port")
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("mesh: bad hex"),
    }
}

#[derive(Clone)]
struct Status {
    state: &'static str,
    accepts: u64,
    mounts: u64,
    last: alloc::string::String,
}

static STATUS: Lock<Status> = Lock::new(
    "meshstatus",
    Status { state: "idle", accepts: 0, mounts: 0, last: alloc::string::String::new() },
);

/// The healthy replica set: a live Roaring bitmap, bumped on
/// every transition so a reader can tell a stale view.
static HEALTHY: Lock<RoaringBitmap> = Lock::new("mesh-healthy", RoaringBitmap::new());
static HEALTHY_GEN: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Deterministic placeholder local node identity for mesh RAS events.
/// A deployment that binds an authenticated local node identity replaces
/// this via the pure tracker; no local identity API exists in this layer.
pub const MESH_RAS_SOURCE_NODE_ID: [u8; 16] = *b"r9.mesh.node\0\0\0\0";

/// Pure link-degradation transition tracker (deterministic for tests).
pub struct LinkRasTracker {
    source_node_id: [u8; 16],
    next_seq: u64,
}

impl LinkRasTracker {
    /// Build a tracker starting at sequence 1.
    pub const fn new(source_node_id: [u8; 16]) -> LinkRasTracker {
        LinkRasTracker { source_node_id, next_seq: 1 }
    }

    /// Record one health transition: only a changed down transition emits a
    /// `LinkDegraded` warning; healthy states and repeats emit nothing.
    pub fn note_transition(&mut self, replica: u32, up: bool, changed: bool) -> Option<RasEvent> {
        if !changed || up {
            return None;
        }
        let event = RasEvent {
            event_kind: RasEventKind::LinkDegraded,
            severity: RasSeverity::Warning,
            affected_id: replica,
            source_node_id: self.source_node_id,
            event_seq: self.next_seq,
            timestamp_ns: 0,
            eta_ns: u64::MAX,
            pid: u32::MAX,
            proc_gen: 0,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        Some(event)
    }
}

static MESH_RAS: Lock<LinkRasTracker> =
    Lock::new("mesh-ras", LinkRasTracker::new(MESH_RAS_SOURCE_NODE_ID));

/// Mark a replica up or down; `true` when the state changed.
pub fn mark_health(replica: u32, up: bool) -> bool {
    let changed = {
        let node = LockNode::new();
        let mut healthy = HEALTHY.lock(&node);
        let changed = if up { healthy.insert(replica) } else { healthy.remove(replica) };
        if changed {
            HEALTHY_GEN.fetch_add(1, Ordering::AcqRel);
        }
        changed
    };
    if changed && !up {
        let event = {
            let node = LockNode::new();
            MESH_RAS.lock(&node).note_transition(replica, up, changed)
        };
        if let Some(event) = event {
            let _ = crate::ras::publish_local_event(event);
        }
    }
    changed
}

/// The file-backed ring a connection/mount exposes, if it opened one.
pub fn connection_ring(conn: u32) -> Option<crate::attach::SharedId> {
    let node = LockNode::new();
    CONN_RINGS.lock(&node).iter().find(|(id, _)| *id == conn).map(|(_, ring)| *ring)
}

/// Integrate a multipath route health transition with the mesh healthy
/// replica set.  Same-session route failover only updates the local health
/// view and never triggers a full session renegotiation or reclaim.
pub fn sync_route_health(replica: u32, health: RouteHealth) -> bool {
    mark_health(replica, health == RouteHealth::Healthy)
}

/// The current healthy-replica ids.
pub fn healthy_replicas() -> alloc::vec::Vec<u32> {
    let node = LockNode::new();
    HEALTHY.lock(&node).iter().collect()
}

/// Whether a replica is healthy.
pub fn healthy_contains(replica: u32) -> bool {
    let node = LockNode::new();
    HEALTHY.lock(&node).contains(replica)
}

/// The transition generation (invalidated on every up/down).
pub fn healthy_generation() -> u64 {
    HEALTHY_GEN.load(Ordering::Acquire)
}

fn note(state: &'static str, last: &str) {
    let node = LockNode::new();
    let mut st = STATUS.lock(&node);
    st.state = state;
    st.last.clear();
    st.last.push_str(last);
}

// ---------------------------------------------------------------------------
// The network channel halves
// ---------------------------------------------------------------------------

/// A synthetic namespace for the kernel side: the boot paqfs root.
fn net_root() -> Result<(Chan, Arc<Lock<Pgrp>>)> {
    let root = crate::devroot::root()
        .ok_or("mesh: devroot not mounted")?
        .attach_root()?;
    Ok((root, Arc::new(Lock::new("meshns", Pgrp::new()))))
}

/// Resolve and open one `#I/tcp` path.
fn net_open(path: &[u8], mode: u32) -> Result<Chan> {
    let (root, pg) = net_root()?;
    let c = crate::namec::namec(path, &root, &root, &pg, NamecMode::Open)
        .map_err(|_| "mesh: net path not found")?;
    crate::namec::open_chan(&c, mode).map_err(|e| {
        crate::println!(
            "mesh: open {} failed: {e}",
            core::str::from_utf8(path).unwrap_or("?")
        );
        e
    })
}

/// The conv id from the accepted connection's ctl qid.
fn accepted_conv(c: &Chan) -> u64 {
    crate::devip::qconv(c.qid.path)
}

/// Open the data half of conv `id` (a fresh open, so the read and write
/// halves are independent conv references).
fn open_data(id: u64, mode: u32) -> Result<Chan> {
    let path = format!("#I/tcp/{id}/data");
    net_open(path.as_bytes(), mode)
}

/// A `Chan` that is closed exactly once: on an explicit `disarm`, or when the
/// guard drops.  Failed accepts, connects and mounts never leak an `#I/tcp`
/// conv slot through an early `?`.
struct ChanGuard {
    chan: Option<Chan>,
}

impl ChanGuard {
    fn new(chan: Chan) -> ChanGuard {
        ChanGuard { chan: Some(chan) }
    }

    fn get(&self) -> &Chan {
        self.chan.as_ref().expect("a live chan guard")
    }

    fn get_mut(&mut self) -> &mut Chan {
        self.chan.as_mut().expect("a live chan guard")
    }

    /// Take the chan without closing it.
    #[cfg(test)]
    fn disarm(mut self) -> Chan {
        self.chan.take().expect("a live chan guard")
    }
}

impl Drop for ChanGuard {
    fn drop(&mut self) {
        if let Some(chan) = self.chan.take() {
            crate::namec::close_chan(&chan);
        }
    }
}

/// The write half over one TCP data conv.
struct ChanWrite {
    c: Chan,
    closed: bool,
}

impl ChanWrite {
    fn new(c: Chan) -> ChanWrite {
        ChanWrite { c, closed: false }
    }
}

impl Drop for ChanWrite {
    fn drop(&mut self) {
        self.close_chan();
    }
}

impl MntIo for ChanWrite {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        let mut sent = 0usize;
        while sent < buf.len() {
            let n = crate::devip::write(&mut self.c, &buf[sent..], u64::MAX)? as usize;
            if n == 0 {
                return Err("mesh: short tcp write");
            }
            sent += n;
        }
        Ok(sent as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("mesh: the write half never reads")
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.c);
        }
    }
}

/// The read half over one TCP data conv.
struct ChanRead {
    c: Chan,
    closed: bool,
}

impl ChanRead {
    fn new(c: Chan) -> ChanRead {
        ChanRead { c, closed: false }
    }
}

impl Drop for ChanRead {
    fn drop(&mut self) {
        self.close_chan();
    }
}

impl MntIo for ChanRead {
    fn supports_readv(&self) -> bool {
        crate::devip::is_tcp_data(&self.c)
    }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<u64> {
        crate::devip::readv_deadline(&self.c, bufs, timeout_ms)
    }

    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("mesh: the read half never writes")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        crate::devip::read(&mut self.c, buf, u64::MAX)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        crate::devip::read_deadline(&mut self.c, buf, timeout_ms)
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.c);
        }
    }
}

// ---------------------------------------------------------------------------
// The server: a kernel listener over #I/tcp and the boot paqfs root
// ---------------------------------------------------------------------------

/// The arch-supplied lease hub factory: the kernel builds the table over
/// its own frame source, so `mesh.rs` never names a heap-backed store.
#[derive(Clone, Copy)]
pub struct MeshLeaseHooks {
    /// The single shared hub for every pooled connection.
    pub hub: fn() -> Result<Arc<dyn LeaseBroker>>,
}

static LEASE_HOOKS: Lock<Option<MeshLeaseHooks>> = Lock::new("mesh-lease-hooks", None);
/// The per-connection client id sequence (0 is reserved).
static NEXT_CLIENT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// One live outbound mount, addressable by the `rebind` ctl verb.
struct MountRecord {
    id: u32,
    mnt: alloc::sync::Weak<Mnt>,
    /// The `#m/ctl mount` record owns its session; an `MAEAD` mount's lives
    /// with its name-space entries and its fd.
    _held: Option<Arc<Mnt>>,
    root_fid: u32,
    auth: AuthMode,
    ip: Vec<u8>,
    port: u16,
}

static MOUNTS: Lock<Vec<MountRecord>> = Lock::new("mesh-mounts", Vec::new());
static NEXT_MOUNT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// The file-backed ring each connection/mount exposes (`#m/<conn>/ring`).
static CONN_RINGS: Lock<Vec<(u32, crate::attach::SharedId)>> =
    Lock::new("mesh-conn-rings", Vec::new());

/// The live consumer's work list: one mapped ring per connection.
struct RingJob {
    conn: u32,
    ring: Arc<MappedRing>,
}

static RING_JOBS: Lock<Vec<RingJob>> = Lock::new("mesh-ring-jobs", Vec::new());
static RING_WORKER: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Register the arch's lease-hub factory once.
pub fn set_lease_hooks(hooks: MeshLeaseHooks) {
    let node = LockNode::new();
    let mut guard = LEASE_HOOKS.lock(&node);
    assert!(guard.is_none(), "mesh: lease hooks registered twice");
    *guard = Some(hooks);
}

fn lease_hub() -> Result<Arc<dyn LeaseBroker>> {
    let hook = {
        let node = LockNode::new();
        *LEASE_HOOKS.lock(&node)
    };
    (hook.ok_or("mesh: lease hooks not registered")?.hub)()
}
/// One announced TCP conv, kept open across accepts.
struct MeshListener {
    id: u64,
    /// Held only for its `Drop`: the clone fd IS the conv's ctl chan and
    /// closing it (on drop) retires the announce.
    _announcer: ChanGuard,
}

impl MeshListener {
    fn announce(port: u16) -> Result<MeshListener> {
        let mut clone = ChanGuard::new(net_open(b"#I/tcp/clone", ORDWR)?);
        let mut nb = [0u8; 16];
        let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
        let id: u64 = core::str::from_utf8(&nb[..n])
            .map_err(|_| "mesh: bad clone number")?
            .trim()
            .parse()
            .map_err(|_| "mesh: bad clone number")?;
        // The clone fd IS the new conv's ctl chan (Plan 9's clone
        // convention): it stays open across every accept.
        let announce = format!("announce {port}\n");
        crate::devip::write(clone.get_mut(), announce.as_bytes(), u64::MAX)?;
        crate::println!("mesh: announce ok conv={id}; waiting for a call");
        Ok(MeshListener { id, _announcer: clone })
    }

    fn accept(&self) -> Result<(Box<dyn MntIo + Send>, Box<dyn MntIo + Send>)> {
        let listen_path = format!("#I/tcp/{}/listen", self.id);
        let mut listen = ChanGuard::new(net_open(listen_path.as_bytes(), OREAD)?);
        let conn = accepted_conv(listen.get());
        if conn == 0 {
            return Err("mesh: accepted conv has no id");
        }
        // Arm TCP keepalive on the accepted conv before any data half is
        // opened: a silent peer is then detected by smoltcp and the blocked
        // reader wakes with Eio instead of parking forever.
        let keepalive = format!("keepalive {MESH_KEEPALIVE_MS}\n");
        let _ = crate::devip::write(listen.get_mut(), keepalive.as_bytes(), u64::MAX);
        // Open both data halves BEFORE releasing the accepted ctl: the new
        // conv's inuse count must never reach zero here.
        let io_r: Box<dyn MntIo + Send> = Box::new(ChanRead::new(open_data(conn, OREAD)?));
        let io_w: Box<dyn MntIo + Send> = Box::new(ChanWrite::new(open_data(conn, OWRITE)?));
        crate::println!("mesh: incoming call accepted");
        drop(listen);
        Ok((io_r, io_w))
    }
}

/// A live canonical factotum RPC file transport for protected profiles.
struct FactotumRpc {
    chan: Chan,
}

impl FactotumRpc {
    fn open(path: &[u8], _dom: &[u8], _node: &[u8]) -> Result<FactotumRpc> {
        Ok(FactotumRpc { chan: open_ns(path, ORDWR)? })
    }

    fn from_chan(chan: Chan, _dom: Vec<u8>, _node: Vec<u8>) -> Result<FactotumRpc> {
        Ok(FactotumRpc { chan })
    }

    fn req(&mut self, line: &[u8]) -> Result<Vec<u8>> {
        if crate::devmnt::write(&mut self.chan, line, 0)? != line.len() as u64 {
            return Err("mesh: short factotum request");
        }
        // Heap, not stack: segmented RPC runs on deep ctl/mount call chains.
        let mut buf = alloc::vec![0u8; 4096];
        let n = crate::namec::pread(&mut self.chan, &mut buf, u64::MAX)? as usize;
        Ok(buf[..n].to_vec())
    }
}

/// Caller-namespace RPC path retained before mapped-worker dispatch. Each
/// connection clones and opens a fresh fid because Factotum negotiation state
/// is per fid.
struct FactotumRpcFactory {
    walked: Chan,
}

impl FactotumRpcFactory {
    fn resolve(path: &[u8]) -> Result<FactotumRpcFactory> {
        let hooks = ns_hooks()?;
        let pg = (hooks.pgrp)().ok_or("mesh: caller namespace unavailable")?;
        let slash = (hooks.slash)().ok_or("mesh: caller slash unavailable")?;
        let dot = (hooks.dot)().ok_or("mesh: caller dot unavailable")?;
        let walked = crate::namec::namec(path, &slash, &dot, &pg, NamecMode::Open)
            .map_err(|_| "mesh: factotum rpc path not found")?;
        Ok(FactotumRpcFactory { walked })
    }

    fn open(&self) -> Result<FactotumRpc> {
        let walked = crate::namec::redirect_clone(&self.walked)?;
        let opened = crate::namec::open_chan(&walked, ORDWR);
        crate::namec::close_chan(&walked);
        FactotumRpc::from_chan(opened?, Vec::new(), Vec::new())
    }

    fn local_node(&self, role: &str, profile: &str) -> Result<[u8; 16]> {
        let mut rpc = self.open()?;
        let request = format!("localnode role={role} profile={profile}");
        let reply = rpc.req(request.as_bytes())?;
        parse_local_node_reply(&reply).ok_or("mesh: factotum local node unavailable")
    }
}

fn parse_local_node_reply(reply: &[u8]) -> Option<[u8; 16]> {
    let text = core::str::from_utf8(reply).ok()?;
    let hex = text.strip_prefix("ok ")?.trim_end_matches(['\n', '\r', '\0']);
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    let bytes = hex.as_bytes();
    for i in 0..16 {
        let hi = hex_nibble(bytes[2 * i]).ok()?;
        let lo = hex_nibble(bytes[2 * i + 1]).ok()?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

impl Drop for FactotumRpcFactory {
    fn drop(&mut self) {
        crate::namec::close_chan(&self.walked);
    }
}

type ProtectedRekeyCall = Box<dyn FnMut(&[u8]) -> core::result::Result<Vec<u8>, String>>;

/// One protected client negotiation per rekey, using a fresh RPC fid each time.
struct ProtectedRekey {
    factory: FactotumRpcFactory,
    profile: String,
    pending: Option<Pending<ProtectedRekeyCall>>,
    done: Option<Body>,
}

impl ProtectedRekey {
    fn new(path: &[u8], profile: String) -> Result<ProtectedRekey> {
        Ok(ProtectedRekey {
            factory: FactotumRpcFactory::resolve(path)?,
            profile,
            pending: None,
            done: None,
        })
    }

    fn local_node(&self, role: &str) -> Result<[u8; 16]> {
        let name = self.profile.strip_prefix("profile=").ok_or("mesh: bad profile")?;
        self.factory.local_node(role, name)
    }
}

impl FactotumRpcChan for ProtectedRekey {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        if role != Role::Client || self.pending.is_some() {
            return Err(MntAuthError::Protocol);
        }
        let mut rpc = self.factory.open().map_err(|_| MntAuthError::Protocol)?;
        let call: ProtectedRekeyCall = Box::new(move |line| rpc.req(line).map_err(Into::into));
        let agent = Rpc::new(call, 4096).map_err(|_| MntAuthError::Protocol)?;
        let (pending, first) = agent.client(&self.profile).map_err(|_| MntAuthError::Protocol)?;
        self.pending = Some(pending);
        self.done = None;
        Ok(first.to_vec())
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        let second = Body::new(Kind::Msg2, inbound.to_vec()).map_err(|_| MntAuthError::Protocol)?;
        let pending = self.pending.take().ok_or(MntAuthError::Protocol)?;
        let done = pending.finish(&second).map_err(|_| MntAuthError::Protocol)?;
        done.expect(Kind::ClientDone).map_err(|_| MntAuthError::Protocol)?;
        self.done = Some(done);
        Ok(Vec::new())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        let done = self.done.as_ref().ok_or(MntAuthError::Protocol)?;
        if done.len() < 80 || done[..32] == [0; 32] {
            return Err(MntAuthError::NoSecret);
        }
        Ok(Key::from_bytes(done[..32].try_into().unwrap()))
    }

    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.done.as_ref()?.get(64..80)?.try_into().ok()
    }

    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.done.as_ref()?.get(32..64)?.try_into().ok()
    }
}

impl Drop for FactotumRpc {
    fn drop(&mut self) {
        crate::namec::close_chan(&self.chan);
    }
}

impl FactotumRpcChan for FactotumRpc {
    fn rpc(&mut self, request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.req(request).map_err(|_| MntAuthError::Protocol)
    }

    fn begin(&mut self, _role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn exchange(&mut self, _inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Err(MntAuthError::NoSecret)
    }
}

/// Open a path in the CALLING process's namespace (the factotum mount the
/// shell set up), falling back to the synthetic boot root for host pins.
fn open_ns(path: &[u8], mode: u32) -> Result<Chan> {
    if let Ok(hooks) = ns_hooks()
        && let (Some(pg), Some(slash), Some(dot)) = ((hooks.pgrp)(), (hooks.slash)(), (hooks.dot)())
    {
        let c = crate::namec::namec(path, &slash, &dot, &pg, NamecMode::Open)
            .map_err(|_| "mesh: net path not found")?;
        return crate::namec::open_chan(&c, mode);
    }
    net_open(path, mode)
}

fn read_frame(io: &mut dyn MntIo, msize: u32) -> Result<Vec<u8>> {
    let mut prefix = [0u8; 4];
    read_exact(io, &mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err("mesh: bad frame size");
    }
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact(io, &mut frame[4..])?;
    Ok(frame)
}

fn read_exact(io: &mut dyn MntIo, buf: &mut [u8]) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = io.read_some(&mut buf[got..])? as usize;
        if n == 0 {
            return Err("mesh: eof mid-frame");
        }
        got += n;
    }
    Ok(())
}

fn write_frame(io: &mut dyn MntIo, frame: &[u8]) -> Result<()> {
    let n = io.write_msg(frame)? as usize;
    if n != frame.len() {
        return Err("mesh: short frame write");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The client: dial, seal, attach, bind into the caller's namespace
// ---------------------------------------------------------------------------

/// Dial `ip!port` and return the two data halves of the conversation.
pub(crate) fn dial(ip: &str, port: u16) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)> {
    let mut clone = ChanGuard::new(net_open(b"#I/tcp/clone", ORDWR)?);
    let mut nb = [0u8; 16];
    let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
    let id: u64 = core::str::from_utf8(&nb[..n])
        .map_err(|_| "mesh: bad clone number")?
        .trim()
        .parse()
        .map_err(|_| "mesh: bad clone number")?;
    // The clone fd IS the conv's ctl chan; the connect rides it and the
    // chan stays open until the data halves hold their own references.
    let connect = format!("connect {ip}!{port}\n");
    crate::println!("mesh: dialing {ip}!{port}");
    crate::devip::write(clone.get_mut(), connect.as_bytes(), u64::MAX)?;
    let keepalive = format!("keepalive {MESH_KEEPALIVE_MS}\n");
    let _ = crate::devip::write(clone.get_mut(), keepalive.as_bytes(), u64::MAX);
    let io_r: Box<dyn MntIo> = Box::new(ChanRead::new(open_data(id, OREAD)?));
    let io_w: Box<dyn MntIo> = Box::new(ChanWrite::new(open_data(id, OWRITE)?));
    drop(clone);
    Ok((io_r, io_w))
}

/// Validate mapped-user ownership of a mount record before any rebind I/O.
fn authorize_rebind(id: u32) -> Result<(Arc<Mnt>, AuthMode, Vec<u8>)> {
    let (mnt, auth) = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        let record = mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?;
        (
            record.mnt.upgrade().ok_or("mesh: mount is gone")?,
            record.auth.clone(),
        )
    };
    let owner = mnt.session_user().ok_or("mesh: mount has no mapped user")?;
    let current = crate::devcons::current_user()?;
    if current != owner {
        return Err("mesh: rebind not permitted for mapped user");
    }
    if mnt.resume_selector().is_none() {
        return Err("mesh: no resume selector for rebind");
    }
    mnt.ensure_rebind_idle()?;
    Ok((mnt, auth, owner))
}

/// Replace a live mount's transport after a peer restart or address change:
/// dial the new endpoint, finish a fresh certified session, replay every active
/// handle's `Treclaim`, and resume each open `Tstream` from its committed
/// page.  The user's mount and fids never leave the name space.
fn rebind_transport(id: u32, io_r: Box<dyn MntIo>, io_w: Box<dyn MntIo>) -> Result<()> {
    let (mnt, auth, owner) = authorize_rebind(id)?;
    let profile = core::str::from_utf8(&auth.profile).map_err(|_| "mesh: bad profile")?;
    if profile.is_empty() {
        return Err("mesh: canonical profile required");
    }
    let params = alloc::format!("profile={profile}");
    let factotum = FactotumRpc::open(&auth.path, b"", b"")?;
    let had_multipath = mnt.multipath_negotiated();
    let had_routes = mnt.multipath_enabled();
    let route_config = mnt.multipath_route_config();
    if had_multipath || had_routes || route_config.is_some() {
        let (local_node, endpoints) = route_config
            .map(|config| (config.local_node, config.endpoints))
            .unwrap_or(([0u8; 16], Vec::new()));
        let options = crate::aead_loop::CertifiedClientOptions {
            require_multipath: had_multipath || had_routes,
            datagram_capable: true,
            local_node,
            endpoints,
        };
        crate::aead_loop::rebind_mount_protected_with_options(
            &mnt,
            io_r,
            io_w,
            0,
            Box::new(factotum),
            &params,
            &owner,
            &options,
        )?;
    } else {
        crate::aead_loop::rebind_mount_protected(
            &mnt,
            io_r,
            io_w,
            0,
            Box::new(factotum),
            &params,
            &owner,
        )?;
    }
    if had_multipath && !mnt.multipath_negotiated() {
        return Err("mesh: rebind dropped multipath features");
    }
    if had_routes {
        mnt.require_multipath_routes()?;
    }
    note("rebound", "transport swapped");
    Ok(())
}

fn rebind_connection(id: u32, ip: &[u8], port: u16) -> Result<()> {
    let _ = authorize_rebind(id)?;
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let (io_r, io_w) = dial(ip, port)?;
    rebind_transport(id, io_r, io_w)?;
    let node = LockNode::new();
    let mut mounts = MOUNTS.lock(&node);
    if let Some(record) = mounts.iter_mut().find(|record| record.id == id) {
        record.ip = ip.as_bytes().to_vec();
        record.port = port;
    }
    Ok(())
}

/// The fd form: the caller has already dialed the new TCP conversation and
/// passes its open data fd.  The kernel negotiates/finishes certified Noise over that
/// fd (read/write halves share the one open conv via value dups).
fn rebind_connection_fd(id: u32, fd: u32) -> Result<()> {
    let chan = resolve_fd(fd)?;
    if chan.dev != crate::dat::DEV_IP {
        return Err("mesh: rebind fd is not a #I connection");
    }
    if chan.mode & OMASK != ORDWR {
        return Err("mesh: rebind fd must be open ORDWR");
    }
    let _ = authorize_rebind(id)?;
    let io_r: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
    let io_w: Box<dyn MntIo> = Box::new(ChanIo { chan });
    rebind_transport(id, io_r, io_w)
}

/// Start the ring consumer pool once.
fn start_ring_worker() {
    if RING_WORKER.swap(true, Ordering::AcqRel) {
        return;
    }
    if crate::kproc::kproc_create("ring-serve", ring_worker).is_err() {
        RING_WORKER.store(false, Ordering::Release);
    }
}

fn ring_worker() -> ! {
    loop {
        let jobs: Vec<(u32, Arc<MappedRing>)> = {
            let node = LockNode::new();
            RING_JOBS.lock(&node).iter().map(|job| (job.conn, Arc::clone(&job.ring))).collect()
        };
        let mut any = false;
        for (conn, ring) in jobs {
            if ring.flags() & crate::ring::RING_ENABLED == 0 {
                continue;
            }
            let Some((mnt, root_fid)) = mount_endpoint(conn) else {
                ring.set_flags(crate::ring::RING_ENABLED | crate::ring::RING_HUNGUP);
                let id = ring.id();
                {
                    let node = LockNode::new();
                    RING_JOBS.lock(&node).retain(|job| !Arc::ptr_eq(&job.ring, &ring));
                    CONN_RINGS.lock(&node).retain(|(c, seg)| !(*c == conn && *seg == id));
                }
                crate::ring::unhold(id);
                crate::attach::release_ring(id);
                continue;
            };
            let mut io = MountRingIo { mnt, fid: root_fid, offset: 0 };
            if ring.service(&mut io) > 0 {
                any = true;
            }
        }
        if !any {
            let _ = crate::kproc::sleep_ms(2);
        }
    }
}

fn mount_endpoint(conn: u32) -> Option<(Arc<Mnt>, u32)> {
    let node = LockNode::new();
    MOUNTS
        .lock(&node)
        .iter()
        .find(|record| record.id == conn)
        .and_then(|record| Some((record.mnt.upgrade()?, record.root_fid)))
}

/// The ring's connection data path: the mount root's 9P reads/writes.
struct MountRingIo {
    mnt: Arc<Mnt>,
    fid: u32,
    offset: u64,
}

impl RingIo for MountRingIo {
    fn read(&mut self, max: u32) -> core::result::Result<Vec<u8>, RingError> {
        match self.mnt.read(self.fid, self.offset, max) {
            Ok(data) => {
                self.offset = self.offset.saturating_add(data.len() as u64);
                Ok(data)
            }
            Err(_) => Err(RingError::Invalid),
        }
    }

    fn write(&mut self, data: &[u8]) -> core::result::Result<u32, RingError> {
        match self.mnt.write(self.fid, self.offset, data) {
            Ok(count) => {
                self.offset = self.offset.saturating_add(count as u64);
                Ok(count)
            }
            Err(_) => Err(RingError::Invalid),
        }
    }

    fn flush(&mut self) -> core::result::Result<(), RingError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// mount(2) with MAEAD: the same client bootstrap over a caller's fd
// ---------------------------------------------------------------------------

/// The factotum RPC file an `MAEAD` mount speaks to, in the caller's name space.
pub const FACTOTUM_RPC: &[u8] = b"/mnt/factotum/rpc";

/// An `MAEAD` mount's spec: `profile=<name> [dom=<d>] [node=<n>] [aname=<a>]`.
/// The canonical protected profile is mandatory for the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeadSpec {
    /// The canonical protected profile name selected at factotum.
    pub profile: Vec<u8>,
    /// Legacy domain selector accepted only for a validated canonical profile.
    pub dom: Vec<u8>,
    /// Legacy peer selector accepted only for a validated canonical profile.
    pub node: Vec<u8>,
    /// The Tattach aname sent once the session is sealed.
    pub aname: Vec<u8>,
}

fn attr_value_ok(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Parse an `MAEAD` spec; canonical `profile` plus optional selector/aname attrs.
pub fn parse_aead_spec(spec: &[u8]) -> Result<AeadSpec> {
    let text = core::str::from_utf8(spec).map_err(|_| "mount: aead spec is not utf-8")?;
    let mut profile = None;
    let mut dom = None;
    let mut node = None;
    let mut aname = None;
    for word in text.split_whitespace() {
        let (key, value) = word.split_once('=').ok_or("mount: aead spec wants attr=value")?;
        let slot = match key {
            "profile" => &mut profile,
            "dom" => &mut dom,
            "node" => &mut node,
            "aname" => &mut aname,
            _ => return Err("mount: unknown aead spec attribute"),
        };
        if slot.is_some() {
            return Err("mount: repeated aead spec attribute");
        }
        if key != "aname" && !attr_value_ok(value) {
            return Err("mount: bad aead spec value");
        }
        *slot = Some(value.as_bytes().to_vec());
    }
    Ok(AeadSpec {
        profile: profile.unwrap_or_default(),
        dom: dom.unwrap_or_default(),
        node: node.unwrap_or_default(),
        aname: aname.unwrap_or_default(),
    })
}

/// Open the caller's factotum RPC file for an `MAEAD` mount.
pub fn open_factotum_rpc(slash: &Chan, dot: &Chan, pg: &Arc<Lock<Pgrp>>) -> Result<Chan> {
    let c = crate::namec::namec(FACTOTUM_RPC, slash, dot, pg, NamecMode::Open)
        .map_err(|_| "mount: no factotum at /mnt/factotum/rpc")?;
    crate::namec::open_chan(&c, ORDWR)
}

/// The raw halves, factotum conversation and protected profile a fresh `MAEAD` bootstrap runs on.
pub(crate) type AeadConnect =
    (Box<dyn MntIo>, Box<dyn MntIo>, Box<dyn FactotumRpcChan>, Vec<u8>);

/// `mount(2)`'s `MAEAD` leg: the sealed session for `chan` (reused when the
/// fd already carries one, refused when it carries a plain one, otherwise
/// a Noise bootstrap with a kernel-held factotum conversation, parked on the
/// fd), then the sealed Tattach, registered in `#m`'s mount table.
pub fn aead_mount<F>(chan: &mut Chan, spec: &AeadSpec, open_rpc: F) -> Result<Chan>
where
    F: FnOnce() -> Result<Chan>,
{
    if chan.mnt.is_none() && chan.dev == crate::dat::DEV_PIPE && let Some(pipe) = &chan.pipe {
        chan.mnt = crate::devpipe::shared_mnt_session(pipe, chan.qid.path);
    }
    if chan.mnt.is_none() {
        if !matches!(chan.dev, crate::dat::DEV_PIPE | crate::dat::DEV_SSL | crate::dat::DEV_IP) {
            return Err("mount: fd is not a 9P connection");
        }
        if chan.mode & OMASK != ORDWR {
            return Err("mount: fd is not open for read+write");
        }
    }
    let is_ip = chan.dev == crate::dat::DEV_IP;
    let mnt = aead_session(chan.mnt.clone(), is_ip, || {
        let rpc = FactotumRpc::from_chan(open_rpc()?, spec.dom.clone(), spec.node.clone())?;
        let io_r: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
        let io_w: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
        Ok((
            io_r,
            io_w,
            Box::new(rpc) as Box<dyn FactotumRpcChan>,
            spec.profile.clone(),
        ))
    })?;
    if chan.mnt.is_none() {
        if let Some(pipe) = &chan.pipe {
            crate::devpipe::set_shared_mnt_session(pipe, chan.qid.path, Arc::clone(&mnt));
        }
        chan.mnt = Some(Arc::clone(&mnt));
    }
    aead_attach(&mnt, spec)
}

/// The session step of [`aead_mount`], over any transport (the host tests'
/// in-memory link).
pub(crate) fn aead_session<F>(parked: Option<Arc<Mnt>>, is_ip: bool, connect: F) -> Result<Arc<Mnt>>
where
    F: FnOnce() -> Result<AeadConnect>,
{
    if let Some(mnt) = parked {
        if mnt.sealed_transport().is_none() {
            return Err("mount: fd already carries a plain 9P session");
        }
        return Ok(mnt);
    }
    let (io_r, io_w, factotum, profile) = connect()?;
    let profile = core::str::from_utf8(&profile).map_err(|_| "mesh: bad profile")?;
    if profile.is_empty() {
        return Err("mesh: canonical profile required");
    }
    let params = alloc::format!("profile={profile}");
    let mnt = crate::aead_loop::finish_mount_protected(
        io_r,
        io_w,
        factotum,
        &params,
        &[],
    )?;
    if is_ip {
        mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
    }
    Ok(mnt)
}

/// The sealed Tattach of [`aead_mount`]; the session joins `MOUNTS` once,
/// weakly held, so `#m/status` counts it and `rebind <id> <fd>` can move it.
pub(crate) fn aead_attach(mnt: &Arc<Mnt>, spec: &AeadSpec) -> Result<Chan> {
    let user = crate::devmnt::attach_user(mnt)?;
    let root = crate::devmnt::attach_as(mnt, &user, &spec.aname)?;
    let root_fid = root.mnt_fid_value().unwrap_or(0);
    let node = LockNode::new();
    let mut mounts = MOUNTS.lock(&node);
    mounts.retain(|record| record.mnt.strong_count() > 0);
    if mounts.iter().any(|record| core::ptr::eq(record.mnt.as_ptr(), Arc::as_ptr(mnt))) {
        return Ok(root);
    }
    mounts.push(MountRecord {
        id: NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel),
        mnt: Arc::downgrade(mnt),
        _held: None,
        root_fid,
        auth: AuthMode {
            path: FACTOTUM_RPC.to_vec(),
            profile: spec.profile.clone(),
        },
        ip: Vec::new(),
        port: 0,
    });
    drop(mounts);
    let node = LockNode::new();
    STATUS.lock(&node).mounts += 1;
    Ok(root)
}

#[cfg(test)]
pub(crate) fn registered_count(mnt: &Arc<Mnt>) -> usize {
    let node = LockNode::new();
    MOUNTS.lock(&node).iter().filter(|record| core::ptr::eq(record.mnt.as_ptr(), Arc::as_ptr(mnt))).count()
}

fn bind_root(mut root: Chan, at: &[u8]) -> Result<()> {
    let hooks = ns_hooks()?;
    let pg = (hooks.pgrp)().ok_or("mesh: mount from a context with no pgrp")?;
    let slash = (hooks.slash)().ok_or("mesh: mount from a context with no namespace")?;
    let dot = (hooks.dot)().ok_or("mesh: mount from a context with no namespace")?;
    let tgt = ChanGuard::new(
        crate::namec::namec(at, &slash, &dot, &pg, NamecMode::MountTarget)
            .map_err(|_| "mesh: bad mount target")?,
    );
    root.path = tgt.get().path.clone();
    let session = root.mnt_session();

    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind_reclaim(root, tgt.get(), 0);
    drop(guard);
    match result {
        Ok((_, evicted)) => {
            if let Some(mnt) = session {
                mnt.set_mount_point(at);
            }
            for ch in &evicted {
                crate::namec::close_chan(ch);
            }
        }
        Err((msg, failed_root)) => {
            crate::namec::close_chan(&failed_root);
            return Err(msg);
        }
    }
    {
        let node = LockNode::new();
        STATUS.lock(&node).mounts += 1;
    }
    Ok(())
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::{DEV_MNT, Qid};
    use ds::idset64::IdSet64;
    use crypto::key::Ed25519Signer;
    use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId, RootPin, Uid};
    use crypto::identity::directory::{self, VerifiedDirectory};
    use r9_rbac::{
        PolicyTables, PrincipalRecord, ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord,
        ScopeRuleEntry, SigningParams, encode_signed_policy,
    };

    const LIVE_USERS: &[u8] = b"1001:wide::\n";
    const LIVE_DIRECTORY_SEQ: u64 = 11;

    fn live_pin(seed: &[u8; 32]) -> RootPin {
        RootPin {
            domain: Domain::from_name("mesh"),
            key: AuthorityKey {
                issuer_id: IssuerId::new([0x11; 16]).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
            },
        }
    }

    fn live_directory_signature(seed: &[u8; 32]) -> [u8; directory::HEADER_LEN] {
        directory::sign(&live_pin(seed), LIVE_DIRECTORY_SEQ, LIVE_USERS, seed).unwrap()
    }

    fn live_tables(seed: &[u8; 32]) -> PolicyTables {
        let domain_hash = live_pin(seed).domain.0;
        let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        PolicyTables {
            domain_hash,
            anon_perm_ceiling: allow,
            anon_role: Some(4),
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes: vec![
                ScopeRecord {
                    scope_id: 0,
                    parent_scope_id: 0,
                    canon_path: "/".to_string(),
                    path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/"),
                    scope_mode: ScopeMode::PosixGroupSet,
                    stateless_epoch: 1,
                    flags: 0,
                },
                ScopeRecord {
                    scope_id: 1,
                    parent_scope_id: 0,
                    canon_path: "/net/mesh".to_string(),
                    path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/net/mesh"),
                    scope_mode: ScopeMode::ExplicitAcl,
                    stateless_epoch: 1,
                    flags: 0,
                },
            ],
            scope_role_rules: vec![
                ScopeRuleEntry {
                    scope_id: 0,
                    role_id: 4,
                    allow,
                    guard_deny: PermMask::EMPTY,
                },
                ScopeRuleEntry {
                    scope_id: 1,
                    role_id: 4,
                    allow,
                    guard_deny: PermMask::EMPTY,
                },
            ],
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 0,
                uid: Uid::new(1001).unwrap(),
                mapped_uid: Uid::new(1001).unwrap(),
                projected_groups: IdSet64::new(),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            }],
            projections: Vec::new(),
            quota: QuotaPolicy::default(),
        }
    }

    fn signed_live_policy(
        seq: u64,
        seed: [u8; 32],
    ) -> (Vec<u8>, [u8; 32], [u8; directory::HEADER_LEN]) {
        let signature = live_directory_signature(&seed);
        let pin = live_pin(&seed);
        let directory =
            VerifiedDirectory::verify(&signature, LIVE_USERS, &pin, LIVE_DIRECTORY_SEQ).unwrap();
        let tables = live_tables(&seed);
        let bytes = encode_signed_policy(
            &DalekEd25519,
            &seed,
            &tables,
            &directory,
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .expect("signed live policy");
        (bytes, DalekEd25519.pubkey_from_seed(&seed), signature)
    }

    #[test]
    fn live_policy_decode_is_signed_and_monotonic() {
        let seed = [0x42u8; 32];
        let (bytes, key, sig) = signed_live_policy(7, seed);
        let policy =
            decode_live_policy(&bytes, key, LIVE_USERS, &sig, 7, 1).expect("verified policy");
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(
            decode_live_policy(&bytes, [0x11u8; 32], LIVE_USERS, &sig, 0, 1).err(),
            Some("mesh: policy refused")
        );
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(
            decode_live_policy(&tampered, key, LIVE_USERS, &sig, 0, 1).err(),
            Some("mesh: policy refused")
        );
        assert_eq!(
            decode_live_policy(&bytes, key, LIVE_USERS, &sig, 8, 1).err(),
            Some("mesh: policy refused")
        );
        assert_eq!(
            decode_live_policy(&bytes[..RBAC_HEADER_LEN - 1], key, LIVE_USERS, &sig, 0, 1)
                .err(),
            Some("mesh: policy image length out of range")
        );
        let (next, _, next_sig) = signed_live_policy(8, seed);
        assert_eq!(
            decode_live_policy(&next, key, LIVE_USERS, &next_sig, 8, 1)
                .unwrap()
                .header
                .policy_seq,
            8
        );

        let mut old_magic = bytes.clone();
        old_magic[..8].copy_from_slice(b"R9RBAC01");
        assert!(decode_live_policy(&old_magic, key, LIVE_USERS, &sig, 0, 1).is_err());
        for version in [1u16, 2u16] {
            let mut versioned = bytes.clone();
            versioned[8..10].copy_from_slice(&version.to_le_bytes());
            assert!(decode_live_policy(&versioned, key, LIVE_USERS, &sig, 0, 1).is_err());
        }
        let resign = |image: &mut [u8], label: &[u8]| {
            let digest = r9_rbac::body_digest(&image[RBAC_HEADER_LEN..]);
            image[112..144].copy_from_slice(&digest);
            let signature = DalekEd25519.sign(&seed, label, &image[..144]);
            image[144..208].copy_from_slice(&signature);
        };
        let arena = bytes
            .windows(8)
            .position(|window| window == b"R9GROUP\0")
            .expect("canonical directory block");
        let mut old_directory = bytes.clone();
        old_directory[arena..arena + 8].copy_from_slice(b"R9GROUP1");
        resign(&mut old_directory, r9_rbac::RBAC_SIG_DOMAIN);
        assert!(decode_live_policy(&old_directory, key, LIVE_USERS, &sig, 0, 1).is_err());
        let mut old_label = bytes.clone();
        let canonical_body = r9_rbac::body_digest(&old_label[RBAC_HEADER_LEN..]);
        old_label[112..144].copy_from_slice(&canonical_body);
        let old_sig = DalekEd25519.sign(&seed, b"r9 rbac hdr sig", &old_label[..144]);
        old_label[144..208].copy_from_slice(&old_sig);
        assert!(decode_live_policy(&old_label, key, LIVE_USERS, &sig, 0, 1).is_err());
    }

    #[test]
    fn live_policy_install_updates_the_stats_seam_without_rollback() {
        let seed = [0x43u8; 32];
        let (bytes, key, sig) = signed_live_policy(11, seed);
        let policy =
            decode_live_policy(&bytes, key, LIVE_USERS, &sig, 0, 1).expect("verified");
        assert_eq!(install_live_policy(policy), 11);
        assert_eq!(stats_policy_floor(), 11);
        let (older, _, older_sig) = signed_live_policy(10, seed);
        let err = decode_live_policy(&older, key, LIVE_USERS, &older_sig, stats_policy_floor(), 1)
            .err();
        assert_eq!(err, Some("mesh: policy refused"));
        set_stats_policy(None);
        assert_eq!(stats_policy_floor(), 0);
    }

    #[test]
    fn ctl_rebind_requires_exact_arity_for_both_forms() {
        let qid = Qid { path: MESH_CTL, vers: 0, typ: QTFILE };
        let mut ctl = Chan::new(crate::dat::DEV_MESH, qid, OWRITE);
        assert_eq!(
            write(&mut ctl, b"rebind").err().as_deref(),
            Some("mesh: rebind needs a mount id")
        );
        assert_eq!(
            write(&mut ctl, b"rebind 1").err().as_deref(),
            Some("mesh: rebind needs an address or fd")
        );
        assert_eq!(
            write(&mut ctl, b"rebind 1 1.2.3.4").err().as_deref(),
            Some("mesh: rebind needs a port")
        );
        assert_eq!(
            write(&mut ctl, b"rebind 1 1.2.3.4 564 extra").err().as_deref(),
            Some("mesh: rebind ip form takes no extra fields")
        );
        assert_eq!(
            write(&mut ctl, b"rebind 1 3 extra").err().as_deref(),
            Some("mesh: rebind fd form takes no extra fields")
        );
        assert_eq!(
            write(&mut ctl, b"rebind x 3").err().as_deref(),
            Some("mesh: bad mount id")
        );
    }

    #[test]
    fn fd_rebind_refuses_a_non_ip_or_unopened_fd() {
        fn pipe_fd(_fd: u64) -> Option<Chan> {
            Some(Chan::new(crate::dat::DEV_PIPE, Qid { path: 1, vers: 0, typ: 0 }, OREAD))
        }
        set_fd_hooks(MeshFdHooks { resolve: pipe_fd });
        assert_eq!(
            rebind_connection_fd(1, 3).err().as_deref(),
            Some("mesh: rebind fd is not a #I connection")
        );
        fn ip_fd(_fd: u64) -> Option<Chan> {
            Some(Chan::new(crate::dat::DEV_IP, Qid { path: 1, vers: 0, typ: 0 }, OREAD))
        }
        set_fd_hooks(MeshFdHooks { resolve: ip_fd });
        assert_eq!(
            rebind_connection_fd(1, 3).err().as_deref(),
            Some("mesh: rebind fd must be open ORDWR")
        );
    }

    #[test]
    fn aead_spec_requires_canonical_profile_attr() {
        let spec = parse_aead_spec(b"profile=import dom=mesh node=0a1b aname=/usr/glenda")
            .expect("parses");
        assert_eq!(spec.profile, b"import");
        assert_eq!(spec.dom, b"mesh");
        assert_eq!(spec.node, b"0a1b");
        assert_eq!(spec.aname, b"/usr/glenda");
        let spec = parse_aead_spec(b"profile=cpu").expect("profile alone");
        assert_eq!(spec.profile, b"cpu");
        assert!(spec.dom.is_empty() && spec.node.is_empty() && spec.aname.is_empty());
        assert!(parse_aead_spec(b"").expect("empty spec").profile.is_empty());
        for (bad, why) in [
            (&b"dom=mesh role=server"[..], "mount: unknown aead spec attribute"),
            (b"profile=import !priv=00", "mount: unknown aead spec attribute"),
            (b"profile=import profile=other", "mount: repeated aead spec attribute"),
            (b"profile=im'port", "mount: bad aead spec value"),
            (b"profile=", "mount: bad aead spec value"),
            (b"mesh", "mount: aead spec wants attr=value"),
        ] {
            assert_eq!(parse_aead_spec(bad).err(), Some(why), "{:?}", core::str::from_utf8(bad));
        }
    }

    #[test]
    fn ctl_rejects_removed_v2_verbs_and_fixed_seam_forms() {
        let qid = Qid { path: MESH_CTL, vers: 0, typ: QTFILE };
        let mut ctl = Chan::new(crate::dat::DEV_MESH, qid, OWRITE);
        let old_export = ["export", "-v2 1 p /rpc u 1 1 /d /r /w"].concat();
        let old_mount = ["mount", "-v2 1 p /rpc u 1.2.3.4 /m"].concat();
        assert_eq!(write(&mut ctl, old_export.as_bytes()).err().as_deref(), Some("mesh: unknown ctl verb"));
        assert_eq!(write(&mut ctl, old_mount.as_bytes()).err().as_deref(), Some("mesh: unknown ctl verb"));
        assert!(write(&mut ctl, b"export").is_err());
        assert!(write(&mut ctl, b"export 564 0000000000000000000000000000000000000000000000000000000000000000").is_err());
        assert!(write(&mut ctl, b"mount 10.0.0.1 564 0000000000000000000000000000000000000000000000000000000000000000 /m").is_err());
        assert!(write(&mut ctl, b"mount 10.0.0.1 564 /m").is_err());
    }

    #[test]
    fn aead_mount_refuses_a_non_stream_or_unopened_fd_before_factotum() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let spec = parse_aead_spec(b"dom=mesh").expect("spec");
        let asked = core::cell::Cell::new(false);
        let mut root = Chan::new(crate::dat::DEV_ROOT, qid, ORDWR);
        let refused = aead_mount(&mut root, &spec, || {
            asked.set(true);
            Err("factotum asked")
        });
        assert_eq!(refused.err(), Some("mount: fd is not a 9P connection"));
        let mut ip = Chan::new(crate::dat::DEV_IP, qid, OREAD);
        let refused = aead_mount(&mut ip, &spec, || {
            asked.set(true);
            Err("factotum asked")
        });
        assert_eq!(refused.err(), Some("mount: fd is not open for read+write"));
        assert!(!asked.get(), "factotum is not opened for a refused fd");
    }

    #[test]
    fn aead_mount_surfaces_a_missing_factotum_and_parks_nothing() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let spec = parse_aead_spec(b"").expect("spec");
        let mut ip = Chan::new(crate::dat::DEV_IP, qid, ORDWR);
        let refused = aead_mount(&mut ip, &spec, || Err("mount: no factotum at /mnt/factotum/rpc"));
        assert_eq!(refused.err(), Some("mount: no factotum at /mnt/factotum/rpc"));
        assert!(ip.mnt_session().is_none());
    }

    #[test]
    fn chan_guard_closes_on_drop_and_disarms_without_closing() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let guard = ChanGuard::new(Chan::new(DEV_MNT, qid, 0));
        drop(guard);
        let guard = ChanGuard::new(Chan::new(DEV_MNT, qid, 0));
        let _ = guard.disarm();
    }

    #[test]
    fn chan_vfs_tracks_fids_rejects_bogus_from_qid_and_caps_huge_reads() {
        use crate::mesh::chan_vfs::{ChanVfs, test_export_device};
        let _seam = crate::devcons::tests::seam_guard();
        let root = test_export_device::attach(b"").expect("test backend root");
        let mut vfs = ChanVfs::standalone(root, false).expect("standalone test vfs");
        let root_qid = vfs.attach_fid(1, b"").expect("attach root fid");

        let bogus = Qid { path: 0xDEAD_BEEF, vers: 0, typ: QTDIR };
        assert!(
            vfs.walk_fid(1, &bogus, 2, b"keep").is_err(),
            "walk from a mismatched qid must fail instead of falling back to root"
        );

        let q1 = vfs.walk_fid(1, &root_qid, 2, b"keep").expect("first walk keep");
        let q2 = vfs.walk_fid(1, &root_qid, 3, b"keep").expect("second walk keep");
        assert_eq!(q1.path, q2.path);

        vfs.open_fid(2, &q1, OREAD as u8, OpenFormat::Ascii).expect("open first");
        vfs.open_fid(3, &q2, OREAD as u8, OpenFormat::Ascii).expect("open second");
        let d1 = vfs.read_fid(2, &q1, 0, 64, OpenFormat::Ascii).expect("read via first fid");
        assert!(!d1.is_empty());
        vfs.clunk_fid(2, &q1);

        let d2 = vfs
            .read_fid(3, &q2, 0, u32::MAX, OpenFormat::Ascii)
            .expect("second fid survives first fid's clunk and caps u32::MAX");
        assert_eq!(d2, d1);
        vfs.clunk_fid(3, &q2);
        assert!(vfs.read_fid(3, &q2, 0, 64, OpenFormat::Ascii).is_err());
    }

    #[test]
    fn mesh_namespace_vfs_serves_volatile_unpadded_r9ms_namespace() {
        use crate::fid::VolatilityClass;
        use crate::mesh::chan_vfs::{ChanVfs, MeshNamespaceVfs};
        use r9_rbac::{
            DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord,
            ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
        };

        let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        let domain_hash = [0u8; 16];
        let rules = vec![ScopeRuleEntry {
            scope_id: 2,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }];
        let scopes = vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 0,
                canon_path: "/net/mesh".to_string(),
                path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/net/mesh"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ];
        let quota = QuotaPolicy::default();
        let base = DecodedPolicy {
            header: DecodedRbacHeader {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 9,
                issued_epoch: 1,
                min_valid_epoch: 0,
                anon_perm_ceiling: allow,
                anon_flags: 0,
                anon_role_id: None,
                domain_hash,
                provider_count: 1,
                claim_count: 0,
                scope_count: scopes.len() as u32,
                rule_count: rules.len() as u32,
                principal_count: 1,
                projection_count: 0,
                quota_profile_count: quota.profiles.len() as u32,
                quota_binding_count: quota.bindings.len() as u32,
                arena_byte_len: 0,
                issuer_id: IssuerId::new([1; 16]).unwrap(),
                body_blake3: [0u8; 32],
                ed25519_sig: [0u8; 64],
            },
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes,
            scope_role_rules: rules,
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                uid: Uid::new(1001).unwrap(),
                mapped_uid: Uid::new(1001).unwrap(),
                projected_groups: IdSet64::new(),
                active_roles: vec![1],
                overrides: Vec::new(),
            }],
            projections: Vec::new(),
            quota,
            directory: DirectoryLabels {
                sequence: 1,
                digest: [0u8; 32],
                user_labels: Vec::new(),
                group_labels: Vec::new(),
                block_len: 56,
            },
        };
        let policy = Arc::new(Lock::new("mesh-test-policy", base));

        let ring = Arc::new(RateAccumulatorRing::new());
        ring.record_rx(0, 300);
        ring.record_tx(0, 100, false);
        let mut reg = MeshStatsRegistration::new(
            21,
            [0x21; 16],
            OwnerKind::DomainMemberUid { uid: Uid::new(1001).unwrap() },
            0,
            Some(Uid::new(1001).unwrap()),
        );
        reg.ring = Some(ring);
        reg.active_lanes = 0x07;
        register_stats_connection(reg).expect("row registers");

        let value = Uid::new(1001).unwrap();
        let caller =
            MeshStatsCaller::verified(VerifiedIdentity::domain_member(0, value, value, 9));
        let empty_root = Chan::new(
            crate::dat::DEV_ROOT,
            Qid { path: 1, vers: 0, typ: QTDIR },
            0,
        );
        let inner = ChanVfs::standalone(empty_root, false).expect("inner");
        let mut vfs = MeshNamespaceVfs::new(inner, caller, Some(Arc::clone(&policy)));

        let root = vfs.attach_fid(1, b"").expect("root attaches");
        let net = vfs.walk_fid(1, &root, 2, b"net").expect("synthetic net walks");
        assert!(vfs.is_synthetic_fid(2));
        let mesh_dir = vfs.walk_fid(2, &net, 3, b"mesh").expect("synthetic mesh walks");
        assert!(vfs.is_synthetic_fid(3));
        assert_eq!(vfs.volatility_fid(3, &mesh_dir), VolatilityClass::Volatile);
        let stats = vfs.walk_fid(3, &mesh_dir, 4, b"stats").expect("stats walks");
        assert_eq!(vfs.volatility_fid(4, &stats), VolatilityClass::Volatile);
        vfs.open_fid(4, &stats, OREAD as u8, OpenFormat::BINARY_V1)
            .expect("stats opens OBIN");
        let bytes = vfs
            .read_fid(4, &stats, 0, crate::mesh_stats::R9MS_LEN as u32, OpenFormat::BINARY_V1)
            .expect("stats binary read");
        assert_eq!(bytes.len(), crate::mesh_stats::R9MS_LEN, "unpadded exact record");
        let row = crate::mesh_stats::decode_r9ms(&bytes).expect("R9MS decodes");
        assert_eq!(row.conv_id, 21);
        assert_eq!(row.policy_seq, 9);
        // Separate FID on the same QID uses an independent ASCII format latch.
        let stats_text = vfs.walk_fid(3, &mesh_dir, 5, b"stats").expect("second stats fid");
        vfs.open_fid(5, &stats_text, OREAD as u8, OpenFormat::Ascii)
            .expect("stats opens ASCII");
        let text = vfs
            .read_fid(5, &stats_text, 0, 512, OpenFormat::Ascii)
            .expect("stats text read");
        let line = core::str::from_utf8(&text).expect("utf-8").trim_end_matches('\n');
        assert_eq!(line, crate::mesh_stats::format_r9ms_line(&row));

        let fb = vfs.walk_fid(3, &mesh_dir, 6, b"feedback").expect("feedback walks");
        assert_eq!(
            vfs.open_fid(6, &fb, OREAD as u8, OpenFormat::Ascii).err(),
            Some("mesh: feedback requires binary open")
        );
        vfs.open_fid(6, &fb, OREAD as u8, OpenFormat::BINARY_V1)
            .expect("feedback OBIN opens");
        let fb_bytes = vfs
            .read_fid(6, &fb, 0, crate::mesh_stats::R9CF_LEN as u32, OpenFormat::BINARY_V1)
            .expect("feedback read");
        assert_eq!(fb_bytes.len(), crate::mesh_stats::R9CF_LEN);
        let record = crate::mesh_stats::CoherentFeedbackRecord::decode(&fb_bytes)
            .expect("R9CF decodes");
        assert_eq!(record.conv_id, 21);

        vfs.open_fid(3, &mesh_dir, OREAD as u8, OpenFormat::Ascii)
            .expect("mesh dir opens");
        let listing = vfs.read_fid(3, &mesh_dir, 0, 4096, OpenFormat::Ascii)
            .expect("mesh dir listing");
        assert!(listing.windows(5).any(|w| w == b"stats"));
        assert!(listing.windows(2).any(|w| w == b"21"));
        assert!(vfs.write_fid(4, &stats, 0, b"x").is_err());
        assert!(vfs.wstat_fid(4, &stats, &[0u8; 41]).is_err());
        assert!(vfs.sync_fid(4, &stats).is_err());
        assert!(vfs.create_fid(3, &mesh_dir, b"x", 0o644, 0, OpenFormat::Ascii).is_err());

        vfs.clunk_fid(4, &stats);
        vfs.clunk_fid(5, &stats_text);
        vfs.clunk_fid(6, &fb);
        vfs.clunk_fid(3, &mesh_dir);
        vfs.clunk_fid(2, &net);
        vfs.clunk_fid(1, &root);
        let _ = unregister_stats_connection(21);
    }
}
