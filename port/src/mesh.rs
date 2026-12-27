//! mesh — the `9P2000.aead` listener and dialer.
//!
//! `#m/ctl` accepts these shared-secret forms:
//!
//! ```text
//! export <port> <secret-hex>          # a kernel kproc accepts on #I/tcp
//! mount <ipv4> <port> <secret-hex> <at>   # dial, seal, attach, bind in the caller
//! ```
//!
//! A listener kproc accepts `#I/tcp` connections and serves the boot root
//! through `ExportSession`. The dialer runs in the caller's namespace,
//! negotiates the sealed session, attaches the root and binds it at the target.
//!
//! Both endpoints support a 32-byte test secret or a `proto=noise_ik`
//! exchange via factotum's RPC file. The dialer uses `finish_mount` for
//! the shared-secret form and `finish_mount_noise` for factotum.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crypto::cert::DalekEd25519;
use crypto::key::Key;
use crypto::noise_ik::CapGrant;
use ds::gcra::CachedFeedbackCell;
use ds::rate_ring::{RateAccumulatorRing, RateRingSnapshot};
use ds::roaring::RoaringBitmap;
use r9_rbac::{
    ANON_UID, DecodedPolicy, DecodedPolicyV2, FEDERATED_UID_HIGH_BIT, PermMask, PolicyScopeIndex,
    RBAC_HEADER_LEN, ResolvedPrincipalCtx, decode_and_verify_v2,
};

use crate::chan::transport::Role;
use crate::dat::{Chan, DEV_MESH, OMASK, OREAD, ORDWR, OWRITE, QTDIR, QTFILE, Qid};
use crate::devmnt::{ChanIo, FactotumRpcChan, Mnt, MntAuthError, MntIo};
use crate::exportfs::{ExportSession, ExportVfs, RbacPolicyHandle, ServerBootstrapDriver, SessionControl};
use crate::lease::LeaseBroker;
use crate::mesh_route::RouteHealth;
use crate::mesh_stats::{
    CoherentFeedbackRecord, ConnFlags, ConnStatWire, EdgeFlags, MeshEdgeStatWire, OwnerKind,
    PaginationError, Q8_SEMANTIC_MIN, encode_r9cs, encode_r9ms,
    format_r9cs_text_with_drops, format_r9ms_line, page_record_range,
};
use crate::quota_enforcer::{PrincipalMeterTable, SYSTEM_AUTH_TIER, VerifiedIdentity};
use crate::ras::{OpenFormat, RasEvent, RasEventKind, RasSeverity};
use crate::ring::{MappedRing, RingError, RingIo};
use crate::mcslock::{Lock, LockNode};
use crate::namec::NamecMode;
use crate::pgrp::Pgrp;
use crate::Result;

mod certified;

/// Default shared secret for the fixed test exchange.
const SEAM_SECRET: [u8; 32] = [0x5a; 32];

/// The mesh TCP keepalive interval (the silent-drop liveness bound).
const MESH_KEEPALIVE_MS: u64 = 5_000;
/// The client read deadline: a half-open peer wakes the reader rather
/// than parking it forever.
const MESH_READ_TIMEOUT_MS: u64 = 30_000;

/// How a mesh endpoint obtains its session secret: a fixed test secret
/// or a live `proto=noise_ik` exchange through factotum's RPC file.
#[derive(Clone)]
enum AuthMode {
    /// The gate/test seam: the same 32 bytes on both ends.
    Seam(Key),
    /// A generated per-session secret: `start proto=noise_ik` over the
    /// named RPC file, with the domain and (for a client) peer node.
    Factotum { path: Vec<u8>, dom: Vec<u8>, node: Vec<u8> },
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeshStatsCaller {
    /// Verified identity, when the transport supplied one. Legacy UID-only
    /// callers are accepted for v1 policies only.
    pub identity: Option<VerifiedIdentity>,
    pub uid: u32,
    pub claims_mask: u64,
}

impl MeshStatsCaller {
    /// A verified provider/principal session identity.
    pub fn verified(identity: VerifiedIdentity) -> MeshStatsCaller {
        MeshStatsCaller {
            uid: identity.principal_uid,
            claims_mask: identity.claims_mask,
            identity: Some(identity),
        }
    }

    /// The real anonymous Tier-0 principal.
    pub const fn anonymous() -> MeshStatsCaller {
        MeshStatsCaller {
            identity: Some(VerifiedIdentity::anonymous(0, 0)),
            uid: ANON_UID,
            claims_mask: 0,
        }
    }

    /// A legacy UID/claims caller (used only by v1 policies).
    pub const fn legacy(uid: u32, claims_mask: u64) -> MeshStatsCaller {
        MeshStatsCaller { identity: None, uid, claims_mask }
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
const POLICY_DOMAIN_HASH_AT: usize = 32;

/// Verify and decode a signed v1/v2 RBAC policy image against `trust_key`
/// and the active monotonic sequence floor.
pub fn decode_live_policy(
    raw: &[u8],
    trust_key: [u8; 32],
    min_seq: u64,
) -> core::result::Result<DecodedPolicyV2, &'static str> {
    if raw.len() < RBAC_HEADER_LEN || raw.len() > MAX_LIVE_POLICY_BYTES {
        return Err("mesh: policy image length out of range");
    }
    let domain: [u8; 16] = raw[POLICY_DOMAIN_HASH_AT..POLICY_DOMAIN_HASH_AT + 16]
        .try_into()
        .map_err(|_| "mesh: policy missing domain hash")?;
    decode_and_verify_v2(&DalekEd25519, raw, &domain, min_seq, |_| Some(trust_key))
        .map_err(|_| "mesh: policy refused")
}

fn stats_policy_floor() -> u64 {
    let Some(handle) = stats_policy_handle() else { return 0 };
    let node = LockNode::new();
    handle.lock(&node).header.policy_seq
}

fn install_live_policy(policy: DecodedPolicyV2) -> u64 {
    let seq = policy.header.policy_seq;
    let handle = Arc::new(Lock::new("mesh-live-policy", policy));
    set_stats_policy(Some(Arc::clone(&handle)));
    let peers: Vec<Arc<Lock<ExportSession>>> = {
        let node = LockNode::new();
        PEER_SESSIONS.lock(&node).values().cloned().collect()
    };
    for peer in peers {
        let node = LockNode::new();
        peer.lock(&node).set_rbac_policy(Arc::clone(&handle));
    }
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

fn load_live_policy(path: &[u8], key_text: &str, encoded_hex: bool) -> Result<u64> {
    let key = parse_live_key(key_text)?;
    let raw = if encoded_hex {
        let limit = MAX_LIVE_POLICY_BYTES.saturating_mul(2).saturating_add(4096);
        decode_hex_file(&read_ns_file(path, limit)?)?
    } else {
        read_ns_file(path, MAX_LIVE_POLICY_BYTES)?
    };
    let policy = decode_live_policy(&raw, key, stats_policy_floor())?;
    Ok(install_live_policy(policy))
}

fn cap_grant_identity(grant: &CapGrant) -> Option<VerifiedIdentity> {
    let uid = u32::from_le_bytes(grant.principal_uid_le);
    let claims = u64::from_le_bytes(grant.groups_mask_le);
    if uid == ANON_UID {
        return Some(VerifiedIdentity::anonymous(0, 0));
    }
    if uid == 0 {
        return Some(VerifiedIdentity::system_pool(0));
    }
    if uid >= FEDERATED_UID_HIGH_BIT {
        return Some(VerifiedIdentity::federated(0, uid, uid, 0).with_claims(claims));
    }
    Some(VerifiedIdentity::domain_member(0, uid, uid, 0).with_claims(claims))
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
    principal_uid: u32,
}

/// One live conversation registered for R9MS/feedback exposition.
pub struct MeshStatsRegistration {
    pub conv_id: u32,
    pub peer_node_id: [u8; 16],
    pub owner: OwnerKind,
    pub owner_provider_slot: u16,
    pub owner_principal_uid: u32,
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
        owner_principal_uid: u32,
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
    if let Some(identity) = caller.identity {
        if identity.validate().is_err() || identity.principal_uid != caller.uid {
            return None;
        }
        let kind = match identity.auth_tier {
            0 => OwnerKind::Anonymous,
            1 => OwnerKind::Federated { uid: identity.principal_uid },
            2 => OwnerKind::DomainMember { uid: identity.principal_uid },
            SYSTEM_AUTH_TIER => OwnerKind::SystemPool,
            _ => return None,
        };
        return Some(StatsOwner {
            kind,
            provider_slot: identity.provider_slot,
            principal_uid: identity.principal_uid,
        });
    }
    if caller.uid == ANON_UID {
        Some(StatsOwner { kind: OwnerKind::Anonymous, provider_slot: 0, principal_uid: 0 })
    } else if caller.uid >= FEDERATED_UID_HIGH_BIT {
        Some(StatsOwner {
            kind: OwnerKind::Federated { uid: caller.uid },
            provider_slot: 0,
            principal_uid: caller.uid,
        })
    } else {
        Some(StatsOwner {
            kind: OwnerKind::DomainMember { uid: caller.uid },
            provider_slot: 0,
            principal_uid: caller.uid,
        })
    }
}

fn stats_owner_matches(caller: Option<StatsOwner>, row: StatsOwner) -> bool {
    let Some(caller) = caller else { return false };
    match (caller.kind, row.kind) {
        (OwnerKind::Anonymous, OwnerKind::Anonymous) => true,
        (OwnerKind::DomainMember { uid: a }, OwnerKind::DomainMember { uid: b }) => {
            a == b && caller.provider_slot == row.provider_slot
        }
        (OwnerKind::Federated { uid: a }, OwnerKind::Federated { uid: b }) => {
            a == b && caller.provider_slot == row.provider_slot
        }
        (OwnerKind::SystemPool, OwnerKind::SystemPool) => true,
        _ => false,
    }
}

fn resolve_stats_ctx(policy: &DecodedPolicy, caller: &MeshStatsCaller) -> Option<ResolvedPrincipalCtx> {
    if let Some(identity) = caller.identity {
        if identity.principal_uid != caller.uid || identity.validate().is_err() {
            return None;
        }
        if identity.is_anonymous() {
            return Some(policy.resolve_anonymous());
        }
        let mut ctx = policy.resolve_principal(
            identity.provider_slot,
            identity.principal_uid,
            identity.claims_mask,
        )?;
        ctx.validated_policy_seq = policy.header.policy_seq;
        ctx.mapped_local_uid = identity.mapped_local_uid;
        return Some(ctx);
    }
    if caller.uid == ANON_UID {
        return Some(policy.resolve_anonymous());
    }
    if policy.header.version < 2 {
        for principal in &policy.principals {
            if principal.principal_uid == caller.uid || principal.mapped_local_uid == caller.uid {
                return policy.resolve_principal(
                    principal.provider_slot,
                    principal.principal_uid,
                    caller.claims_mask,
                );
            }
        }
    }
    None
}

fn eval_stats_perms(
    policy: &DecodedPolicyV2,
    caller: &MeshStatsCaller,
    scope_id: u16,
) -> Option<PermMask> {
    let ctx = resolve_stats_ctx(&policy.base, caller)?;
    if policy.header.version < 2 {
        let index = PolicyScopeIndex::new(&policy.base);
        return Some(ctx.evaluate_scope(&index, scope_id));
    }
    policy.effective_permission(&ctx, scope_id).ok().map(|e| e.perm_mask)
}

fn stats_scope(policy: &DecodedPolicyV2, path: &str) -> u16 {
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
    policy: &DecodedPolicyV2,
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

fn stats_can(policy: &DecodedPolicyV2, caller: &MeshStatsCaller, path: &str, required: PermMask) -> bool {
    eval_stats_perms(policy, caller, stats_scope(policy, path))
        .is_some_and(|perms| perms.contains(required))
}

fn stats_conn_visible(policy: &DecodedPolicyV2, caller: &MeshStatsCaller, conv: u32) -> bool {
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
    if let (Some(table), Some(identity)) = (&row.reg.meter_table, row.reg.identity) {
        let identity = VerifiedIdentity { policy_seq, ..identity };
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
    policy: &DecodedPolicyV2,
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
        let token = stats_snapshot_store(kind, policy_seq, row_gen, caller, fresh_rows.clone());
        c.qid.vers = token;
        (fresh_rows, token, true)
    } else {
        let token = c.qid.vers;
        let rows = stats_snapshot_lookup(token, kind, policy_seq, row_gen, caller)?;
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
        "export-v2" | "mount-v2" => certified::control(verb, words)?,
        "export" => {
            let port = parse_u16(words.next().ok_or("mesh: export needs a port")?)?;
            let auth = match words.next() {
                Some("factotum") => {
                    let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                    let (dom, node) = parse_auth_attrs(&mut words)?;
                    AuthMode::Factotum { path, dom, node }
                }
                Some(text) if is_secret(text) => AuthMode::Seam(parse_secret(text)?),
                None => AuthMode::Seam(Key::from_bytes(SEAM_SECRET)),
                Some(_) => return Err("mesh: bad export auth"),
            };
            export(port, auth)?;
        }
        "mount" => {
            let ip = words.next().ok_or("mesh: mount needs an address")?.as_bytes().to_vec();
            let port = parse_u16(words.next().ok_or("mesh: mount needs a port")?)?;
            let first = words.next().ok_or("mesh: mount needs a target")?;
            let (auth, target) = if is_secret(first) {
                let secret = parse_secret(first)?;
                let target = words.next().ok_or("mesh: mount needs a target")?;
                (AuthMode::Seam(secret), target)
            } else if first == "factotum" {
                let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                let (dom, node) = parse_auth_attrs(&mut words)?;
                (AuthMode::Factotum { path, dom, node }, words.next().ok_or("mesh: mount needs a target")?)
            } else {
                let mut auth = AuthMode::Seam(Key::from_bytes(SEAM_SECRET));
                if let Some(word) = words.next() {
                    if word == "factotum" {
                        let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                        let (dom, node) = parse_auth_attrs(&mut words)?;
                        auth = AuthMode::Factotum { path, dom, node };
                    } else if is_secret(word) {
                        auth = AuthMode::Seam(parse_secret(word)?);
                    } else {
                        return Err("mesh: bad mount auth");
                    }
                }
                (auth, first)
            };
            mount(&ip, port, auth, target.as_bytes())?;
        }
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
                rebind_connection(id, &ip, port)?;
            }
        }
        "rbac" | "rbac-hex" => {
            let path = words.next().ok_or("mesh: rbac needs a policy path")?;
            let key = words.next().ok_or("mesh: rbac needs a trust key")?;
            if words.next().is_some() {
                return Err("mesh: rbac takes only a path and trust key");
            }
            load_live_policy(path.as_bytes(), key, verb == "rbac-hex")?;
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

fn is_secret(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_auth_attrs<'a, I: Iterator<Item = &'a str>>(words: &mut I) -> Result<(Vec<u8>, Vec<u8>)> {
    let dom = words.next().ok_or("mesh: factotum needs a domain")?;
    let node = words.next().unwrap_or("");
    Ok((dom.as_bytes().to_vec(), node.as_bytes().to_vec()))
}

fn parse_u16(text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| "mesh: bad port")
}

fn parse_secret(text: &str) -> Result<Key> {
    if text.len() != 64 {
        return Err("mesh: secret must be 64 hex characters");
    }
    let mut bytes = [0u8; 32];
    for (i, slot) in bytes.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes()[i * 2])?;
        let lo = hex_nibble(text.as_bytes()[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(Key::from_bytes(bytes))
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

/// How an exporter authenticates a connection: the fixed seam, or one
/// pre-opened factotum RPC chan cloned per worker (a kproc has no namespace
/// of its own, so the ctl context opens it once).
enum ServerAuth {
    Seam(Key),
    Factotum { chan: Chan, dom: Vec<u8>, node: Vec<u8> },
}

impl ServerAuth {
    fn prepare(auth: AuthMode) -> Result<ServerAuth> {
        match auth {
            AuthMode::Seam(secret) => Ok(ServerAuth::Seam(secret)),
            AuthMode::Factotum { path, dom, node } => {
                let chan = open_ns(&path, ORDWR)?;
                Ok(ServerAuth::Factotum { chan, dom, node })
            }
        }
    }

    fn clone(&self) -> ServerAuth {
        match self {
            ServerAuth::Seam(secret) => ServerAuth::Seam(secret.clone()),
            ServerAuth::Factotum { chan, dom, node } => ServerAuth::Factotum {
                chan: chan.dup(),
                dom: dom.clone(),
                node: node.clone(),
            },
        }
    }
}

/// One accepted connection handed to a worker.
struct ServerWork {
    io_r: Box<dyn MntIo + Send>,
    io_w: Box<dyn MntIo + Send>,
    auth: ServerAuth,
    client_id: u32,
}

/// Connections waiting for a worker.
static WORK_QUEUE: Lock<VecDeque<ServerWork>> = Lock::new("mesh-work", VecDeque::new());
/// Workers started for this boot.
static WORKERS: AtomicUsize = AtomicUsize::new(0);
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

/// The exporter session kept per authenticated peer node across Noise
/// reconnects: a roaming client's `rebind` reclaims its fids on the same
/// state instead of a fresh, fid-less session.
static PEER_SESSIONS: Lock<BTreeMap<[u8; 16], Arc<Lock<ExportSession>>>> =
    Lock::new("mesh-peers", BTreeMap::new());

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
/// The fixed worker pool size (bounded by `#I`'s 64 convs per proto).
const MESH_WORKERS: usize = 8;

/// Start the worker pool once; a boot without kproc hooks keeps the inline
/// fallback (the host tests never call `export`).
fn start_workers() {
    if WORKERS.load(Ordering::Acquire) > 0 {
        return;
    }
    for _ in 0..MESH_WORKERS {
        if crate::kproc::kproc_create("mesh-serve", serve_worker).is_err() {
            break;
        }
        WORKERS.fetch_add(1, Ordering::AcqRel);
    }
}

fn serve_worker() -> ! {
    loop {
        let work = {
            let node = LockNode::new();
            WORK_QUEUE.lock(&node).pop_front()
        };
        match work {
            Some(work) => {
                if let Err(e) = serve_one(work.io_r, work.io_w, work.auth, work.client_id) {
                    crate::println!("mesh: worker serve: {e}");
                }
            }
            None => {
                let _ = crate::kproc::sleep_ms(5);
            }
        }
    }
}

fn dispatch(io_r: Box<dyn MntIo + Send>, io_w: Box<dyn MntIo + Send>, auth: ServerAuth) -> Result<()> {
    let client_id = NEXT_CLIENT_ID.fetch_add(1, Ordering::AcqRel);
    if WORKERS.load(Ordering::Acquire) > 0 {
        let node = LockNode::new();
        WORK_QUEUE.lock(&node).push_back(ServerWork { io_r, io_w, auth, client_id });
        Ok(())
    } else {
        serve_one(io_r, io_w, auth, client_id)
    }
}

/// Serve `port` forever in the CALLING process's syscall context (the
/// `export` ctl verb).  The announced conv stays open across accepts; each
/// accepted connection goes to the worker pool so the port keeps listening.
fn export(port: u16, auth: AuthMode) -> Result<()> {
    note("exporting", "export started");
    let auth = ServerAuth::prepare(auth)?;
    start_workers();
    loop {
        // The wildcard announce rides the ether core only; a listener
        // started before ipconfig's bind would land on loopback.
        if !crate::devip::stack::ether_bound() {
            let _ = crate::kproc::sleep_ms(100);
            continue;
        }
        let listener = match MeshListener::announce(port) {
            Ok(listener) => listener,
            Err(e) => {
                crate::println!("mesh: announce: {e}");
                note("error", e);
                let _ = crate::kproc::sleep_ms(250);
                continue;
            }
        };
        loop {
            match listener.accept() {
                Ok((io_r, io_w)) => {
                    if let Err(e) = dispatch(io_r, io_w, auth.clone()) {
                        crate::println!("mesh: dispatch: {e}");
                        note("error", e);
                    } else {
                        let node = LockNode::new();
                        STATUS.lock(&node).accepts += 1;
                        note("accepted", "incoming call");
                    }
                }
                Err(e) => {
                    crate::println!("mesh: accept: {e}");
                    note("error", e);
                    // The announcer hung up (or the pool is gone): announce
                    // a fresh listener after the medium settles.
                    let _ = crate::kproc::sleep_ms(250);
                    break;
                }
            }
        }
    }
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

/// A live `proto=noise_ik` client over factotum's RPC file.
struct FactotumRpc {
    chan: Chan,
    role: Role,
    dom: Vec<u8>,
    node: Vec<u8>,
    secret: Option<Key>,
    peer_node: Option<[u8; 16]>,
    cap_token: Option<[u8; 32]>,
    cap_grant: Option<CapGrant>,
}

impl FactotumRpc {
    fn open(path: &[u8], dom: &[u8], node: &[u8]) -> Result<FactotumRpc> {
        Ok(FactotumRpc {
            chan: open_ns(path, ORDWR)?,
            role: Role::Client,
            dom: dom.to_vec(),
            node: node.to_vec(),
            secret: None,
            peer_node: None,
            cap_token: None,
            cap_grant: None,
        })
    }

    fn from_chan(chan: Chan, dom: Vec<u8>, node: Vec<u8>) -> Result<FactotumRpc> {
        Ok(FactotumRpc {
            chan,
            role: Role::Client,
            dom,
            node,
            secret: None,
            peer_node: None,
            cap_token: None,
            cap_grant: None,
        })
    }

    /// The `start` line; an empty `dom` is left out so factotum chooses its
    /// one `mesh_id` domain (or refuses).
    fn start_line(&self, role: Role) -> Vec<u8> {
        let mut start = b"start proto=noise_ik role=".to_vec();
        start.extend_from_slice(if role == Role::Client { b"client" } else { b"server" });
        if !self.dom.is_empty() {
            start.extend_from_slice(b" dom=");
            start.extend_from_slice(&self.dom);
        }
        if role == Role::Client && !self.node.is_empty() {
            start.extend_from_slice(b" node=");
            start.extend_from_slice(&self.node);
        }
        start
    }

    fn req(&mut self, line: &[u8]) -> Result<Vec<u8>> {
        if crate::devmnt::write(&mut self.chan, line, 0)? != line.len() as u64 {
            return Err("mesh: short factotum request");
        }
        // Heap, not stack: the factotum begin/exchange runs on the deep
        // ctl-write and mount call chains, where 4 KiB more kstack overruns.
        let mut buf = alloc::vec![0u8; 4096];
        let n = crate::namec::pread(&mut self.chan, &mut buf, u64::MAX)? as usize;
        Ok(buf[..n].to_vec())
    }
}

impl Drop for FactotumRpc {
    fn drop(&mut self) {
        crate::namec::close_chan(&self.chan);
    }
}

fn strip_prefix<'a>(reply: &'a [u8], prefix: &[u8]) -> Result<&'a [u8]> {
    reply.strip_prefix(prefix).ok_or("mesh: factotum reply shape")
}

struct DoneParts {
    secret: Key,
    cap: [u8; 32],
    peer: [u8; 16],
    grant: Option<CapGrant>,
}

/// The `done` tail: the session secret, the capability token, the
/// authenticated peer node (`[secret 32][cap 32][node 16]`), and the
/// optional extended verified identity tail written by factotum's
/// `noise_ik` responder (`principal[4] serial[4] parent_serial[4]
/// parent_uid[4] groups[8] epoch[2] flags[1]`).
fn done_parts(reply: &[u8]) -> Result<DoneParts> {
    let payload = strip_prefix(reply, b"ok done ")?;
    if payload.len() < 80 || (payload.len() > 80 && payload.len() < 107) {
        return Err("mesh: short factotum done");
    }
    let secret = Key::from_bytes(payload[..32].try_into().map_err(|_| "mesh: done secret")?);
    let cap: [u8; 32] = payload[32..64].try_into().map_err(|_| "mesh: done cap")?;
    let peer = payload[64..80].try_into().map_err(|_| "mesh: done peer")?;
    let grant = if payload.len() >= 107 {
        Some(CapGrant {
            cap_token: cap,
            principal_uid_le: payload[80..84].try_into().map_err(|_| "mesh: done uid")?,
            cert_serial_le: payload[84..88].try_into().map_err(|_| "mesh: done serial")?,
            groups_mask_le: payload[96..104].try_into().map_err(|_| "mesh: done groups")?,
        })
    } else {
        None
    };
    Ok(DoneParts { secret, cap, peer, grant })
}

impl FactotumRpcChan for FactotumRpc {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.role = role;
        // A second `start` is a new exchange: the cached secret belongs to
        // the previous one and must never be returned for the new transcript.
        self.secret = None;
        let start = self.start_line(role);
        let reply = self.req(&start).map_err(|_| MntAuthError::Protocol)?;
        if reply != b"ok" {
            return Err(MntAuthError::Protocol);
        }
        if role == Role::Client {
            let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
            Ok(strip_prefix(&reply, b"ok write ")
                .map_err(|_| MntAuthError::Protocol)?
                .to_vec())
        } else {
            Ok(Vec::new())
        }
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        let mut line = b"write ".to_vec();
        line.extend_from_slice(inbound);
        let reply = self.req(&line).map_err(|_| MntAuthError::Protocol)?;
        if reply != b"ok" {
            return Err(MntAuthError::Protocol);
        }
        let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
        if self.role == Role::Client {
            let parts = done_parts(&reply).map_err(|_| MntAuthError::Protocol)?;
            self.secret = Some(parts.secret);
            self.cap_token = Some(parts.cap);
            self.peer_node = Some(parts.peer);
            self.cap_grant = parts.grant;
            Ok(Vec::new())
        } else {
            Ok(strip_prefix(&reply, b"ok write ")
                .map_err(|_| MntAuthError::Protocol)?
                .to_vec())
        }
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        if let Some(secret) = &self.secret {
            return Ok(secret.clone());
        }
        if self.role == Role::Server {
            let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
            let parts = done_parts(&reply).map_err(|_| MntAuthError::Protocol)?;
            self.secret = Some(parts.secret.clone());
            self.cap_token = Some(parts.cap);
            self.peer_node = Some(parts.peer);
            self.cap_grant = parts.grant;
            return Ok(parts.secret);
        }
        Err(MntAuthError::NoSecret)
    }

    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.peer_node
    }

    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.cap_token
    }

    fn cap_grant(&mut self) -> Option<CapGrant> {
        self.cap_grant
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

/// Fixed test exchange using the configured shared secret.
struct SeamFactotum {
    secret: Key,
    exchange: Vec<u8>,
}

impl FactotumRpcChan for SeamFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(self.exchange.clone())
    }

    fn exchange(&mut self, _inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(self.exchange.clone())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(self.secret.clone())
    }
}

fn serve_one(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo + Send>,
    auth: ServerAuth,
    client_id: u32,
) -> Result<()> {
    match auth {
        ServerAuth::Seam(secret) => {
            let mut factotum =
                SeamFactotum { secret, exchange: b"mesh server exchange".to_vec() };
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum, client_id)
        }
        ServerAuth::Factotum { chan, dom, node } => {
            let mut factotum = FactotumRpc::from_chan(chan, dom, node)?;
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum, client_id)
        }
    }
}

/// Deregister a worker's Control sink on every exit path.
struct LeaseReg {
    hub: Arc<dyn LeaseBroker>,
    client_id: u32,
}

impl Drop for LeaseReg {
    fn drop(&mut self) {
        self.hub.deregister(self.client_id);
    }
}

fn serve_with(
    mut io_r: Box<dyn MntIo>,
    mut io_w: Box<dyn MntIo + Send>,
    factotum: &mut dyn FactotumRpcChan,
    client_id: u32,
) -> Result<()> {
    // A bootstrap refusal has no Rerror on the wire, so the data halves
    // must be closed here: otherwise the client's plain read waits forever
    // for a reply that will never come.
    let result = (|| -> Result<()> {
        // The driver embeds the BLAKE3 transcript (~2 KiB); keep it on the
        // heap so the deep serve/read path does not exhaust the kstack.
        let mut driver = alloc::boxed::Box::new(ServerBootstrapDriver::new(
            0,
            crate::chan::transport::TransportConfig::legacy(crate::devmnt::DEFAULT_MSIZE),
        ));
        let mut vfs = RootVfs::new()?;
        let msize = crate::devmnt::DEFAULT_MSIZE;
        loop {
            let frame = read_frame(&mut *io_r, msize)?;
            let (reply, session, _) = driver
                .on_plain_frame(&frame, factotum)
                .map_err(|_| "mesh: bootstrap refused")?;
            crate::exportfs::stage(10);
            write_frame(&mut *io_w, &reply)?;
            crate::exportfs::stage(11);
            let Some(session) = session else { continue };
            let mut session = *session;
            if let Some(grant) = factotum.cap_grant() {
                session.set_cap_grant(&grant);
                if let Some(identity) = cap_grant_identity(&grant) {
                    let _ = session.set_verified_identity(identity);
                }
            }
            let peer = factotum.peer_node().filter(|peer| *peer != [0u8; 16]);
            let cap = factotum.cap_token();
            session.set_peer(peer, cap);
            let session = if let Some(peer) = peer {
                let node = LockNode::new();
                let mut peers = PEER_SESSIONS.lock(&node);
                if let Some(existing) = peers.get(&peer).cloned() {
                    let node = LockNode::new();
                    existing.lock(&node).adopt_transport(session)?;
                    existing
                } else {
                    let session = Arc::new(Lock::new("mesh-export", session));
                    peers.insert(peer, Arc::clone(&session));
                    session
                }
            } else {
                Arc::new(Lock::new("mesh-export", session))
            };
            if let Some(policy) = stats_policy_handle() {
                let node = LockNode::new();
                let mut guard = session.lock(&node);
                if !guard.rbac_policy_matches(&policy) {
                    guard.set_rbac_policy(policy);
                }
            }
            let io_w = Arc::new(Lock::new("mesh-io-w", io_w));
            let hub = lease_hub()?;
            let control = Arc::new(SessionControl::new(
                Arc::clone(&session),
                Arc::clone(&io_w),
                crate::clock::now_ms,
            ));
            hub.register(client_id, control);
            let _registration = LeaseReg { hub: Arc::clone(&hub), client_id };
            let table = stats_quota_table();
            let (stats_caller, stats_ring) = {
                let node = LockNode::new();
                let mut guard = session.lock(&node);
                guard.set_quota_table(Arc::clone(&table));
                let verified = guard.verified_identity();
                let caller = MeshStatsCaller {
                    identity: verified,
                    uid: guard.principal_uid(),
                    claims_mask: guard.claims_mask(),
                };
                let ring = guard.session_mut().telemetry_ring();
                (caller, ring)
            };
            vfs.set_stats_caller(stats_caller);
            let stats_peer = peer.unwrap_or([0u8; 16]);
            stats_register_from_session(
                client_id,
                stats_peer,
                stats_caller,
                stats_ring,
                table,
            );
            let _stats_row = StatsRowGuard { conv_id: client_id };
            {
                let node = LockNode::new();
                session.lock(&node).set_lease(hub.clone(), client_id, crate::smp::ticks);
            }
            loop {
                let mut packet = match read_frame(&mut *io_r, msize) {
                    Ok(packet) => packet,
                    Err(_) => {
                        let node = LockNode::new();
                        session.lock(&node).cancel_deferred(crate::clock::now_ms());
                        return Ok(());
                    }
                };
                crate::exportfs::stage(12);
                let now = crate::clock::now_ms();
                let replies = {
                    let node = LockNode::new();
                    let mut session = session.lock(&node);
                    if let Some(policy) = stats_policy_handle()
                        && !session.rbac_policy_matches(&policy)
                    {
                        session.set_rbac_policy(policy);
                    }
                    session
                        .handle_packet(&mut packet, &mut vfs, now, factotum)
                        .map_err(|_| "mesh: sealed handler failed")?
                };
                crate::exportfs::stage(13);
                for reply in &replies {
                    let node = LockNode::new();
                    let mut writer = io_w.lock(&node);
                    write_frame(&mut **writer, reply)?;
                }
                crate::exportfs::stage(14);
            }
        }
    })();
    io_r.close_chan();
    result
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

/// Cap single exported `RootVfs::read` allocations against untrusted `Tread`
/// counts (`dispatch_base` forwards `Tread.count` unclamped).
const MAX_ROOT_VFS_READ: usize = 64 * 1024;

const VNET_NET: u64 = 1 << 63;
const VNET_MESH: u64 = VNET_NET | 1;
const VNET_STATS: u64 = VNET_NET | 2;
const VNET_FEEDBACK: u64 = VNET_NET | 3;
const VNET_CONN_MASK: u64 = 0xffff_ffff;
const VNET_CONN_BASE: u64 = 1 << 62;
const VNET_CONN_STATS_BASE: u64 = 1 << 61;
const VNET_CONN_FEEDBACK_BASE: u64 = 1 << 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RootVfsKind {
    Net,
    Mesh,
    Stats,
    Feedback,
    ConnDir(u32),
    ConnStats(u32),
    ConnFeedback(u32),
}

fn root_vfs_kind(path: u64) -> Option<RootVfsKind> {
    match path {
        VNET_NET => Some(RootVfsKind::Net),
        VNET_MESH => Some(RootVfsKind::Mesh),
        VNET_STATS => Some(RootVfsKind::Stats),
        VNET_FEEDBACK => Some(RootVfsKind::Feedback),
        p if p & !VNET_CONN_MASK == VNET_CONN_BASE => {
            Some(RootVfsKind::ConnDir((p & VNET_CONN_MASK) as u32))
        }
        p if p & !VNET_CONN_MASK == VNET_CONN_STATS_BASE => {
            Some(RootVfsKind::ConnStats((p & VNET_CONN_MASK) as u32))
        }
        p if p & !VNET_CONN_MASK == VNET_CONN_FEEDBACK_BASE => {
            Some(RootVfsKind::ConnFeedback((p & VNET_CONN_MASK) as u32))
        }
        _ => None,
    }
}

fn root_vfs_file_kind(kind: RootVfsKind) -> Option<StatsFileKind> {
    match kind {
        RootVfsKind::Stats => Some(StatsFileKind::AggregateStats),
        RootVfsKind::Feedback => Some(StatsFileKind::AggregateFeedback),
        RootVfsKind::ConnStats(conv) => Some(StatsFileKind::ConnStats(conv)),
        RootVfsKind::ConnFeedback(conv) => Some(StatsFileKind::ConnFeedback(conv)),
        _ => None,
    }
}

fn root_vfs_walk_auth(
    caller: MeshStatsCaller,
    kind: RootVfsKind,
) -> core::result::Result<(), &'static str> {
    let (policy_handle, caller) = (
        stats_policy_handle().ok_or("permission denied")?,
        caller,
    );
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    match kind {
        RootVfsKind::Net => Ok(()),
        RootVfsKind::Mesh => {
            if stats_can(&policy, &caller, "/net/mesh", PermMask::WALK) {
                Ok(())
            } else {
                Err("permission denied")
            }
        }
        RootVfsKind::Stats | RootVfsKind::Feedback
        | RootVfsKind::ConnStats(_) | RootVfsKind::ConnFeedback(_) => {
            let file = root_vfs_file_kind(kind).ok_or("mesh: no such file")?;
            if !stats_can(&policy, &caller, &file.path(), PermMask::WALK) {
                return Err("permission denied");
            }
            if let Some(conv) = file.conv_id()
                && !stats_conn_visible(&policy, &caller, conv)
            {
                return Err("mesh: no such file");
            }
            Ok(())
        }
        RootVfsKind::ConnDir(conv) => {
            if !stats_row_exists(conv) || !stats_conn_visible(&policy, &caller, conv) {
                return Err("mesh: no such file");
            }
            if !stats_can(&policy, &caller, &stats_conn_dir_path(conv), PermMask::WALK) {
                return Err("permission denied");
            }
            Ok(())
        }
    }
}

fn root_vfs_dir_listing(
    vfs: &RootVfs,
    kind: RootVfsKind,
) -> core::result::Result<Vec<u8>, &'static str> {
    let caller = vfs.stats_caller.ok_or("permission denied")?;
    let policy_handle = stats_policy_handle().ok_or("permission denied")?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    let mut listing = Vec::new();
    match kind {
        RootVfsKind::Net => {
            emit_mesh_stat(&mut listing, b"mesh", VNET_MESH, QTDIR, 0o555)
                .map_err(|_| "mesh: stat encoding failed")?;
        }
        RootVfsKind::Mesh => {
            if !stats_can(&policy, &caller, "/net/mesh", PermMask::READ) {
                return Err("permission denied");
            }
            if stats_can(&policy, &caller, "/net/mesh/stats", PermMask::WALK) {
                emit_mesh_stat(&mut listing, b"stats", VNET_STATS, QTFILE, 0o444)
                    .map_err(|_| "mesh: stat encoding failed")?;
            }
            if stats_can(&policy, &caller, "/net/mesh/feedback", PermMask::WALK) {
                emit_mesh_stat(&mut listing, b"feedback", VNET_FEEDBACK, QTFILE, 0o444)
                    .map_err(|_| "mesh: stat encoding failed")?;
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
                        VNET_CONN_BASE | u64::from(conv),
                        QTDIR,
                        0o555,
                    )
                    .map_err(|_| "mesh: stat encoding failed")?;
                }
            }
        }
        RootVfsKind::ConnDir(conv) => {
            if !stats_row_exists(conv) || !stats_conn_visible(&policy, &caller, conv) {
                return Err("mesh: no such file");
            }
            if !stats_can(&policy, &caller, &stats_conn_dir_path(conv), PermMask::READ) {
                return Err("permission denied");
            }
            if stats_can(&policy, &caller, &stats_conn_file_path(conv), PermMask::WALK) {
                emit_mesh_stat(
                    &mut listing,
                    b"stats",
                    VNET_CONN_STATS_BASE | u64::from(conv),
                    QTFILE,
                    0o444,
                )
                .map_err(|_| "mesh: stat encoding failed")?;
            }
            if stats_can(
                &policy,
                &caller,
                &format!("/net/mesh/{conv}/feedback"),
                PermMask::WALK,
            ) {
                emit_mesh_stat(
                    &mut listing,
                    b"feedback",
                    VNET_CONN_FEEDBACK_BASE | u64::from(conv),
                    QTFILE,
                    0o444,
                )
                .map_err(|_| "mesh: stat encoding failed")?;
            }
        }
        _ => return Err("mesh: not a directory"),
    }
    Ok(listing)
}

fn root_vfs_open_stats(
    vfs: &mut RootVfs,
    qid: &Qid,
    format: OpenFormat,
) -> core::result::Result<(), &'static str> {
    let kind = root_vfs_kind(qid.path)
        .and_then(root_vfs_file_kind)
        .ok_or("mesh: no such file")?;
    if kind.is_feedback() && !format.is_binary() {
        return Err("mesh: feedback requires binary open");
    }
    let caller = vfs.stats_caller.ok_or("permission denied")?;
    let policy_handle = stats_policy_handle().ok_or("permission denied")?;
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
    let token = stats_snapshot_store(kind, policy_seq, row_gen, caller, rows);
    vfs.stats_snapshots.insert(qid.path, token);
    Ok(())
}

fn root_vfs_read_stats(
    vfs: &mut RootVfs,
    qid: &Qid,
    offset: u64,
    count: u32,
    format: OpenFormat,
) -> core::result::Result<Vec<u8>, &'static str> {
    let kind = root_vfs_kind(qid.path)
        .and_then(root_vfs_file_kind)
        .ok_or("mesh: no such file")?;
    if kind.is_feedback() && !format.is_binary() {
        return Err("mesh: feedback requires binary open");
    }
    let caller = vfs.stats_caller.ok_or("permission denied")?;
    let policy_handle = stats_policy_handle().ok_or("permission denied")?;
    let node = LockNode::new();
    let policy = policy_handle.lock(&node);
    let file_perms = eval_stats_perms(&policy, &caller, stats_scope(&policy, &kind.path()))
        .ok_or("permission denied")?;
    if !file_perms.contains(PermMask::READ) {
        return Err("permission denied");
    }
    let policy_seq = policy.header.policy_seq;
    let (rows, token, refresh_token, row_gen) = if offset == 0 {
        let rows = stats_authorized_rows(&policy, &caller, kind)?;
        let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
        drop(policy);
        let token = stats_snapshot_store(kind, policy_seq, row_gen, caller, rows.clone());
        vfs.stats_snapshots.insert(qid.path, token);
        (rows, token, true, row_gen)
    } else {
        let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
        drop(policy);
        let token = *vfs.stats_snapshots.get(&qid.path).ok_or("mesh: stale snapshot")?;
        let rows = stats_snapshot_lookup(token, kind, policy_seq, row_gen, caller)?;
        (rows, token, false, row_gen)
    };
    let (bytes, _) = stats_render_page(
        kind,
        caller,
        policy_seq,
        row_gen,
        token,
        refresh_token,
        &rows,
        offset,
        count,
        format,
    )?;
    Ok(bytes)
}

/// The exported tree: the boot paqfs root, with refcounted chans per walked qid
/// plus the synthetic `/net/mesh` R9MS namespace.
struct RootVfs {
    root: Chan,
    chans: BTreeMap<u64, (Chan, usize)>,
    stats_caller: Option<MeshStatsCaller>,
    stats_snapshots: BTreeMap<u64, u32>,
}

impl RootVfs {
    fn new() -> Result<RootVfs> {
        let root = crate::devroot::root()
            .ok_or("mesh: devroot not mounted")?
            .attach_root()?;
        Ok(RootVfs {
            root,
            chans: BTreeMap::new(),
            stats_caller: None,
            stats_snapshots: BTreeMap::new(),
        })
    }

    fn set_stats_caller(&mut self, caller: MeshStatsCaller) {
        self.stats_caller = Some(caller);
    }

    fn opened(&mut self, qid: &Qid, mode: u32) -> core::result::Result<&mut Chan, &'static str> {
        let (c, _) = self.chans.get_mut(&qid.path).ok_or("mesh: no such qid")?;
        if !c.copen {
            let opened = crate::namec::open_chan(c, mode).map_err(|_| "mesh: open failed")?;
            *c = opened;
        }
        Ok(c)
    }
}

impl Drop for RootVfs {
    fn drop(&mut self) {
        for (_, (c, _)) in core::mem::take(&mut self.chans) {
            crate::namec::close_chan(&c);
        }
        crate::namec::close_chan(&self.root);
    }
}

impl ExportVfs for RootVfs {
    fn root_qid(&self) -> Qid {
        self.root.qid
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        let from_real_net = self.chans.get(&from.path).is_some_and(|(c, _)| {
            c.qid.typ == QTDIR && (c.path == b"/net" || c.path.ends_with(b"/net"))
        });
        if name == b"mesh" && (from.path == VNET_NET || from_real_net) {
            let caller = self.stats_caller.ok_or("permission denied")?;
            root_vfs_walk_auth(caller, RootVfsKind::Mesh)?;
            return Ok(Qid { path: VNET_MESH, vers: 0, typ: QTDIR });
        }
        if let Some(kind) = root_vfs_kind(from.path) {
            let qid = match kind {
                RootVfsKind::Net => {
                    if name == b"mesh" {
                        let caller = self.stats_caller.ok_or("permission denied")?;
                        root_vfs_walk_auth(caller, RootVfsKind::Mesh)?;
                        Qid { path: VNET_MESH, vers: 0, typ: QTDIR }
                    } else {
                        return Err("mesh: no such file");
                    }
                }
                RootVfsKind::Mesh => {
                    let caller = self.stats_caller.ok_or("permission denied")?;
                    match name {
                        b"stats" => {
                            root_vfs_walk_auth(caller, RootVfsKind::Stats)?;
                            Qid { path: VNET_STATS, vers: 0, typ: QTFILE }
                        }
                        b"feedback" => {
                            root_vfs_walk_auth(caller, RootVfsKind::Feedback)?;
                            Qid { path: VNET_FEEDBACK, vers: 0, typ: QTFILE }
                        }
                        _ => match core::str::from_utf8(name).ok().and_then(|n| n.parse::<u32>().ok()) {
                            Some(conv) => {
                                root_vfs_walk_auth(caller, RootVfsKind::ConnDir(conv))?;
                                Qid {
                                    path: VNET_CONN_BASE | u64::from(conv),
                                    vers: 0,
                                    typ: QTDIR,
                                }
                            }
                            None => return Err("mesh: no such file"),
                        },
                    }
                }
                RootVfsKind::ConnDir(conv) => {
                    let caller = self.stats_caller.ok_or("permission denied")?;
                    match name {
                        b"stats" => {
                            root_vfs_walk_auth(caller, RootVfsKind::ConnStats(conv))?;
                            Qid {
                                path: VNET_CONN_STATS_BASE | u64::from(conv),
                                vers: 0,
                                typ: QTFILE,
                            }
                        }
                        b"feedback" => {
                            root_vfs_walk_auth(caller, RootVfsKind::ConnFeedback(conv))?;
                            Qid {
                                path: VNET_CONN_FEEDBACK_BASE | u64::from(conv),
                                vers: 0,
                                typ: QTFILE,
                            }
                        }
                        _ => return Err("mesh: no such file"),
                    }
                }
                _ => return Err("mesh: not a directory"),
            };
            return Ok(qid);
        }
        // A missing real /net in the boot image is served by the synthetic
        // namespace; a real /net (if ever baked) keeps its existing entries.
        if from.path == self.root.qid.path && name == b"net" {
            match crate::namec::walk_one(&self.root, name) {
                Ok(nc) => {
                    let qid = nc.qid;
                    if let Some((_, refs)) = self.chans.get_mut(&qid.path) {
                        *refs = refs.saturating_add(1);
                        crate::namec::close_chan(&nc);
                    } else {
                        self.chans.insert(qid.path, (nc, 1));
                    }
                    return Ok(qid);
                }
                Err(_) => {
                    let caller = self.stats_caller.ok_or("permission denied")?;
                    root_vfs_walk_auth(caller, RootVfsKind::Net)?;
                    return Ok(Qid { path: VNET_NET, vers: 0, typ: QTDIR });
                }
            }
        }
        let nc = if let Some((base, _)) = self.chans.get(&from.path) {
            crate::namec::walk_one(base, name).map_err(|_| "mesh: no such file")?
        } else if from.path == self.root.qid.path {
            crate::namec::walk_one(&self.root, name).map_err(|_| "mesh: no such file")?
        } else {
            return Err("mesh: no such qid");
        };
        let qid = nc.qid;
        if let Some((_, refs)) = self.chans.get_mut(&qid.path) {
            *refs = refs.saturating_add(1);
            crate::namec::close_chan(&nc);
        } else {
            self.chans.insert(qid.path, (nc, 1));
        }
        Ok(qid)
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        if let Some(kind) = root_vfs_kind(qid.path) {
            if mode & (OMASK as u8) != OREAD as u8 {
                return Err("mesh: file is read-only");
            }
            if root_vfs_file_kind(kind).is_some() {
                return root_vfs_open_stats(self, qid, format);
            }
            if format.is_binary() {
                return Err("mesh: binary format applies to files only");
            }
            return Ok(());
        }
        Ok(())
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.read_with_format(qid, offset, count, OpenFormat::Ascii)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        if let Some(kind) = root_vfs_kind(qid.path) {
            if root_vfs_file_kind(kind).is_some() {
                return root_vfs_read_stats(self, qid, offset, count, format);
            }
            let listing = root_vfs_dir_listing(self, kind)?;
            let start = usize::try_from(offset).map_err(|_| "mesh: invalid offset")?.min(listing.len());
            let end = start.saturating_add(count as usize).min(listing.len());
            return Ok(listing[start..end].to_vec());
        }
        let is_real_net = self.chans.get(&qid.path).is_some_and(|(c, _)| {
            c.qid.typ == QTDIR && (c.path == b"/net" || c.path.ends_with(b"/net"))
        });
        let c = self.opened(qid, OREAD)?;
        let cap = (count as usize).min(MAX_ROOT_VFS_READ);
        let mut buf = vec![0u8; cap];
        let n = crate::namec::pread(c, &mut buf, offset).map_err(|_| "mesh: read failed")? as usize;
        buf.truncate(n.min(cap));
        let can_see_mesh = self.stats_caller.is_some_and(|caller| {
            stats_policy_handle().is_some_and(|policy_handle| {
                let node = LockNode::new();
                let policy = policy_handle.lock(&node);
                stats_can(&policy, &caller, "/net/mesh", PermMask::WALK)
            })
        });
        if is_real_net && offset == 0 && can_see_mesh && !buf.is_empty() {
            let mut merged = buf;
            let _ = emit_mesh_stat(&mut merged, b"mesh", VNET_MESH, QTDIR, 0o555);
            return Ok(merged);
        }
        Ok(buf)
    }

    fn write(
        &mut self,
        _qid: &Qid,
        _offset: u64,
        _data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        Err("mesh: the boot tree is read-only")
    }

    fn volatility(&self, qid: &Qid) -> crate::fid::VolatilityClass {
        if root_vfs_kind(qid.path).and_then(root_vfs_file_kind).is_some() {
            crate::fid::VolatilityClass::Volatile
        } else {
            crate::fid::VolatilityClass::Immutable
        }
    }

    fn clunk(&mut self, qid: &Qid) {
        if let Some(kind) = root_vfs_kind(qid.path) {
            if root_vfs_file_kind(kind).is_some() {
                self.stats_snapshots.remove(&qid.path);
            }
            return;
        }
        let drop_chan = match self.chans.get_mut(&qid.path) {
            Some((_, refs)) if *refs > 1 => {
                *refs -= 1;
                None
            }
            Some(_) => self.chans.remove(&qid.path).map(|(c, _)| c),
            None => None,
        };
        if let Some(c) = drop_chan {
            crate::namec::close_chan(&c);
        }
    }
}

// ---------------------------------------------------------------------------
// The client: dial, seal, attach, bind into the caller's namespace
// ---------------------------------------------------------------------------

/// Dial `ip!port`, authenticate, seal, attach and bind at `at` in the
/// calling process's name space (the `mount` ctl verb).
fn mount(ip: &[u8], port: u16, auth: AuthMode, at: &[u8]) -> Result<()> {
    for _ in 0..3 {
        match mount_once(ip, port, auth.clone(), at) {
            Ok(()) => return Ok(()),
            Err(e) => {
                crate::println!("mesh: mount retry: {e}");
                let _ = crate::kproc::sleep_ms(250);
            }
        }
    }
    Err("mesh: mount did not complete")
}

/// Dial `ip!port` and return the two data halves of the conversation.
fn dial(ip: &str, port: u16) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)> {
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

/// Replace a live mount's transport after a peer restart or address change:
/// dial the new endpoint, finish a fresh Noise session, replay every active
/// handle's `Treclaim`, and resume each open `Tstream` from its committed
/// page.  The user's mount and fids never leave the name space.
fn rebind_transport(id: u32, auth: AuthMode, io_r: Box<dyn MntIo>, io_w: Box<dyn MntIo>) -> Result<()> {
    let mnt = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        let record = mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?;
        record.mnt.upgrade().ok_or("mesh: mount is gone")?
    };
    match auth {
        AuthMode::Seam(secret) => crate::aead_loop::rebind_mount(&mnt, io_r, io_w, 0, secret)?,
        AuthMode::Factotum { path, dom, node } => {
            let factotum = FactotumRpc::open(&path, &dom, &node)?;
            crate::aead_loop::rebind_mount_noise(&mnt, io_r, io_w, 0, Box::new(factotum))?;
        }
    }
    note("rebound", "transport swapped");
    Ok(())
}

fn rebind_connection(id: u32, ip: &[u8], port: u16) -> Result<()> {
    let auth = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?.auth.clone()
    };
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let (io_r, io_w) = dial(ip, port)?;
    rebind_transport(id, auth, io_r, io_w)?;
    let node = LockNode::new();
    let mut mounts = MOUNTS.lock(&node);
    if let Some(record) = mounts.iter_mut().find(|record| record.id == id) {
        record.ip = ip.as_bytes().to_vec();
        record.port = port;
    }
    Ok(())
}

/// The fd form: the caller has already dialed the new TCP conversation and
/// passes its open data fd.  The kernel negotiates/finishes Noise over that
/// fd (read/write halves share the one open conv via value dups).
fn rebind_connection_fd(id: u32, fd: u32) -> Result<()> {
    let chan = resolve_fd(fd)?;
    if chan.dev != crate::dat::DEV_IP {
        return Err("mesh: rebind fd is not a #I connection");
    }
    if chan.mode & OMASK != ORDWR {
        return Err("mesh: rebind fd must be open ORDWR");
    }
    let auth = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?.auth.clone()
    };
    let io_r: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
    let io_w: Box<dyn MntIo> = Box::new(ChanIo { chan });
    rebind_transport(id, auth, io_r, io_w)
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

/// An `MAEAD` mount's spec: `[dom=<d>] [node=<n>] [aname=<a>]`.  An empty
/// `dom` leaves the choice to factotum (its one `mesh_id` domain, or refusal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeadSpec {
    /// The mesh domain factotum selects the `mesh_id` key by.
    pub dom: Vec<u8>,
    /// The responder's node id, selecting its `mesh_peer` key.
    pub node: Vec<u8>,
    /// The Tattach aname sent once the session is sealed.
    pub aname: Vec<u8>,
}

fn attr_value_ok(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Parse an `MAEAD` spec; only `dom`, `node` and `aname` are accepted.
pub fn parse_aead_spec(spec: &[u8]) -> Result<AeadSpec> {
    let text = core::str::from_utf8(spec).map_err(|_| "mount: aead spec is not utf-8")?;
    let mut dom = None;
    let mut node = None;
    let mut aname = None;
    for word in text.split_whitespace() {
        let (key, value) = word.split_once('=').ok_or("mount: aead spec wants attr=value")?;
        let slot = match key {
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

/// The raw halves and factotum conversation a fresh `MAEAD` bootstrap runs on.
pub(crate) type AeadConnect = (Box<dyn MntIo>, Box<dyn MntIo>, Box<dyn FactotumRpcChan>);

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
        Ok((io_r, io_w, Box::new(rpc) as Box<dyn FactotumRpcChan>))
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
    let (io_r, io_w, factotum) = connect()?;
    let mnt = crate::aead_loop::finish_mount_noise(io_r, io_w, 0, factotum)?;
    if is_ip {
        mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
    }
    Ok(mnt)
}

/// The sealed Tattach of [`aead_mount`]; the session joins `MOUNTS` once,
/// weakly held, so `#m/status` counts it and `rebind <id> <fd>` can move it.
pub(crate) fn aead_attach(mnt: &Arc<Mnt>, spec: &AeadSpec) -> Result<Chan> {
    let root = crate::devmnt::attach(mnt, &spec.aname)?;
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
        auth: AuthMode::Factotum {
            path: FACTOTUM_RPC.to_vec(),
            dom: spec.dom.clone(),
            node: spec.node.clone(),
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

fn mount_once(ip: &[u8], port: u16, auth: AuthMode, at: &[u8]) -> Result<()> {
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let (io_r, io_w) = dial(ip, port)?;
    let mnt = match auth.clone() {
        AuthMode::Seam(secret) => crate::aead_loop::finish_mount(io_r, io_w, 0, secret)?,
        AuthMode::Factotum { path, dom, node } => {
            let factotum = FactotumRpc::open(&path, &dom, &node)?;
            crate::aead_loop::finish_mount_noise(io_r, io_w, 0, alloc::boxed::Box::new(factotum))?
        }
    };
    mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
    let root = crate::devmnt::attach(&mnt, b"")?;
    let root_fid = root.mnt_fid.as_ref().map(|fid| **fid).unwrap_or(0);
    // The ring target: the mount root, opened once for the consumer.
    let _ = mnt.open(root_fid, crate::dat::ORDWR as u8);
    bind_root(root, at)?;
    record_mount(mnt, root_fid, auth, ip, port);
    Ok(())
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

    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind_reclaim(root, tgt.get(), 0);
    drop(guard);
    match result {
        Ok((_, evicted)) => {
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

fn record_mount(mnt: Arc<Mnt>, root_fid: u32, auth: AuthMode, ip: &str, port: u16) {
    let id = NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel);
    {
        let node = LockNode::new();
        MOUNTS.lock(&node).push(MountRecord {
            id,
            mnt: Arc::downgrade(&mnt),
            _held: Some(mnt),
            root_fid,
            auth,
            ip: ip.as_bytes().to_vec(),
            port,
        });
    }
    note("mounted", "sealed mount bound");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::{DEV_MNT, Qid};
    use crypto::cert::{Ed25519Signer, hash_auth_domain};
    use r9_rbac::{
        ANON_ROLE_ID, PolicyTables, PrincipalRecord, ProviderRecord, ScopeMode, ScopeRecord,
        ScopeRuleEntry, SigningParams, encode_signed_policy_v2,
    };

    fn signed_live_policy(seq: u64, seed: [u8; 32]) -> (Vec<u8>, [u8; 32]) {
        let domain_hash = hash_auth_domain("mesh");
        let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        let tables = PolicyTables {
            domain_hash,
            anon_perm_ceiling: allow,
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claim_maps: Vec::new(),
            scopes: vec![
                ScopeRecord {
                    scope_id: 0,
                    parent_scope_id: 0,
                    canon_path: "/".to_string(),
                    path_hash64: 1,
                    scope_mode: ScopeMode::LegacyGroups64,
                    stateless_epoch: 1,
                    flags: 0,
                },
                ScopeRecord {
                    scope_id: 1,
                    parent_scope_id: 0,
                    canon_path: "/net/mesh".to_string(),
                    path_hash64: 2,
                    scope_mode: ScopeMode::ExplicitAcl,
                    stateless_epoch: 1,
                    flags: 0,
                },
            ],
            scope_role_rules: vec![
                ScopeRuleEntry {
                    scope_id: 0,
                    role_id: ANON_ROLE_ID,
                    allow,
                    guard_deny: PermMask::EMPTY,
                },
                ScopeRuleEntry {
                    scope_id: 1,
                    role_id: ANON_ROLE_ID,
                    allow,
                    guard_deny: PermMask::EMPTY,
                },
            ],
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                principal_uid: 1001,
                mapped_local_uid: 1001,
                projected_groups64: 0,
                active_roles: Vec::new(),
                overrides: Vec::new(),
            }],
        };
        let bytes = encode_signed_policy_v2(
            &DalekEd25519,
            &seed,
            &tables,
            &r9_rbac::QuotaPolicy::default_v1(),
            &SigningParams {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 1,
            },
        )
        .expect("signed live policy");
        (bytes, DalekEd25519.pubkey_from_seed(&seed))
    }

    #[test]
    fn live_policy_decode_is_signed_and_monotonic() {
        let seed = [0x42u8; 32];
        let (bytes, key) = signed_live_policy(7, seed);
        let policy = decode_live_policy(&bytes, key, 7).expect("verified policy");
        assert_eq!(policy.header.policy_seq, 7);
        assert_eq!(policy.header.version, 2);
        assert_eq!(
            decode_live_policy(&bytes, [0x11u8; 32], 0).err(),
            Some("mesh: policy refused")
        );
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(
            decode_live_policy(&tampered, key, 0).err(),
            Some("mesh: policy refused")
        );
        assert_eq!(
            decode_live_policy(&bytes, key, 8).err(),
            Some("mesh: policy refused")
        );
        assert_eq!(
            decode_live_policy(&bytes[..RBAC_HEADER_LEN - 1], key, 0).err(),
            Some("mesh: policy image length out of range")
        );
        let (next, _) = signed_live_policy(8, seed);
        assert_eq!(decode_live_policy(&next, key, 8).unwrap().header.policy_seq, 8);
    }

    #[test]
    fn live_policy_install_updates_the_stats_seam_without_rollback() {
        let seed = [0x43u8; 32];
        let (bytes, key) = signed_live_policy(11, seed);
        let policy = decode_live_policy(&bytes, key, 0).expect("verified");
        assert_eq!(install_live_policy(policy), 11);
        assert_eq!(stats_policy_floor(), 11);
        let (older, _) = signed_live_policy(10, seed);
        let err = decode_live_policy(&older, key, stats_policy_floor()).err();
        assert_eq!(err, Some("mesh: policy refused"));
        set_stats_policy(None);
        assert_eq!(stats_policy_floor(), 0);
    }

    #[test]
    fn live_cap_grant_identity_maps_verified_realms() {
        let make = |uid: u32, groups: u64| CapGrant {
            cap_token: [0x55; 32],
            principal_uid_le: uid.to_le_bytes(),
            cert_serial_le: 9u32.to_le_bytes(),
            groups_mask_le: groups.to_le_bytes(),
        };
        let member = cap_grant_identity(&make(1001, 0x4)).expect("member");
        assert_eq!(member.principal_uid, 1001);
        assert_eq!(member.mapped_local_uid, 1001);
        assert_eq!(member.auth_tier, 2);
        assert_eq!(member.claims_mask, 0x4);
        let fed = cap_grant_identity(&make(FEDERATED_UID_HIGH_BIT | 7, 0)).expect("federated");
        assert_eq!(fed.auth_tier, 1);
        let system = cap_grant_identity(&make(0, 0)).expect("system");
        assert_eq!(system.auth_tier, SYSTEM_AUTH_TIER);
        let anon = cap_grant_identity(&make(ANON_UID, 0)).expect("anon");
        assert!(anon.is_anonymous());
    }

    #[test]
    fn factotum_done_parses_extended_verified_identity_tail() {
        let mut payload = vec![0u8; 32];
        payload.extend_from_slice(&[0x22u8; 32]);
        payload.extend_from_slice(&[0x33u8; 16]);
        payload.extend_from_slice(&1001u32.to_le_bytes());
        payload.extend_from_slice(&42u32.to_le_bytes());
        payload.extend_from_slice(&7u32.to_le_bytes());
        payload.extend_from_slice(&8u32.to_le_bytes());
        payload.extend_from_slice(&0x10u64.to_le_bytes());
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.push(3);
        let mut reply = b"ok done ".to_vec();
        reply.extend_from_slice(&payload);
        let parts = done_parts(&reply).expect("extended done");
        assert_eq!(parts.cap, [0x22; 32]);
        assert_eq!(parts.peer, [0x33; 16]);
        let grant = parts.grant.expect("grant tail");
        assert_eq!(u32::from_le_bytes(grant.principal_uid_le), 1001);
        assert_eq!(u32::from_le_bytes(grant.cert_serial_le), 42);
        assert_eq!(u64::from_le_bytes(grant.groups_mask_le), 0x10);
        assert_eq!(grant.cap_token, [0x22; 32]);

        let mut legacy = b"ok done ".to_vec();
        legacy.extend_from_slice(&payload[..80]);
        assert!(done_parts(&legacy).expect("legacy done").grant.is_none());
        let mut truncated = b"ok done ".to_vec();
        truncated.extend_from_slice(&payload[..90]);
        assert_eq!(done_parts(&truncated).err(), Some("mesh: short factotum done"));
    }

    struct NullMeshIo;

    impl MntIo for NullMeshIo {
        fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn exporter_queue_holds_concurrent_connections() {
        WORKERS.store(1, Ordering::Release);
        let auth = ServerAuth::Seam(Key::from_bytes([1u8; 32]));
        for _ in 0..2 {
            dispatch(Box::new(NullMeshIo), Box::new(NullMeshIo), auth.clone())
                .expect("the connection queues");
        }
        let node = LockNode::new();
        let mut queue = WORK_QUEUE.lock(&node);
        assert!(queue.pop_front().is_some(), "the first client is queued");
        assert!(queue.pop_front().is_some(), "the second client is queued while the first waits");
        WORKERS.store(0, Ordering::Release);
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
    fn aead_spec_takes_dom_node_and_aname_only() {
        let spec = parse_aead_spec(b"dom=mesh node=0a1b aname=/usr/glenda").expect("parses");
        assert_eq!(spec.dom, b"mesh");
        assert_eq!(spec.node, b"0a1b");
        assert_eq!(spec.aname, b"/usr/glenda");
        let spec = parse_aead_spec(b"  dom=r9.example  ").expect("dom alone");
        assert!(spec.node.is_empty() && spec.aname.is_empty());
        let spec = parse_aead_spec(b"node=0a").expect("no dom: factotum chooses");
        assert!(spec.dom.is_empty());
        assert_eq!(parse_aead_spec(b"").expect("empty spec").dom, b"");
        for (bad, why) in [
            (&b"dom=mesh role=server"[..], "mount: unknown aead spec attribute"),
            (b"dom=mesh !priv=00", "mount: unknown aead spec attribute"),
            (b"dom=mesh dom=other", "mount: repeated aead spec attribute"),
            (b"dom=me'sh", "mount: bad aead spec value"),
            (b"dom=", "mount: bad aead spec value"),
            (b"mesh", "mount: aead spec wants attr=value"),
        ] {
            assert_eq!(parse_aead_spec(bad).err(), Some(why), "{:?}", core::str::from_utf8(bad));
        }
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
    fn factotum_start_omits_an_empty_domain_for_factotum_to_choose() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let rpc = |dom: &[u8], node: &[u8]| {
            FactotumRpc::from_chan(Chan::new(DEV_MNT, qid, ORDWR), dom.to_vec(), node.to_vec())
                .expect("rpc")
        };
        assert_eq!(rpc(b"", b"").start_line(Role::Client), b"start proto=noise_ik role=client");
        assert_eq!(
            rpc(b"mesh", b"0a").start_line(Role::Client),
            b"start proto=noise_ik role=client dom=mesh node=0a"
        );
        assert_eq!(rpc(b"mesh", b"0a").start_line(Role::Server), b"start proto=noise_ik role=server dom=mesh");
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
    fn root_vfs_refcounts_multi_fid_walks_rejects_bogus_from_qid_and_caps_huge_reads() {
        let root = attach(b"").expect("#m root");
        let mut vfs = RootVfs {
            root,
            chans: BTreeMap::new(),
            stats_caller: None,
            stats_snapshots: BTreeMap::new(),
        };
        let root_qid = vfs.root_qid();

        // Unknown `from` qid must fail instead of silently walking from `self.root`!
        let bogus = Qid { path: 0xDEAD_BEEF, vers: 0, typ: QTDIR };
        assert!(
            vfs.walk(&bogus, b"status").is_err(),
            "walk from unknown qid must not silently fall back to root"
        );

        // Two distinct client fids walk the same `status` file -> same qid.path.
        let q1 = vfs.walk(&root_qid, b"status").expect("first walk status");
        let q2 = vfs.walk(&root_qid, b"status").expect("second walk status");
        assert_eq!(q1.path, q2.path);

        // First fid reads and clunks; second fid must STILL be able to read!
        let d1 = vfs.read(&q1, 0, 64).expect("read via first fid");
        assert!(!d1.is_empty());
        vfs.clunk(&q1);

        // Huge untrusted `count` (u32::MAX -> 4 GiB) must be capped safely,
        // and `q2` must still be alive after `q1` clunked.
        let d2 = vfs
            .read(&q2, 0, u32::MAX)
            .expect("second fid on same qid must survive first fid's clunk and cap u32::MAX");
        assert_eq!(d2, d1);
        vfs.clunk(&q2);
        assert!(vfs.read(&q2, 0, 64).is_err(), "final clunk drops the qid chan");
    }
    #[test]
    fn root_vfs_serves_volatile_unpadded_r9ms_namespace() {
        use crate::exportfs::rbac_v1_policy;
        use crate::fid::VolatilityClass;
        use r9_rbac::{
            DecodedPolicy, DecodedRbacHeader, PermMask, PrincipalRecord, ProviderRecord, ScopeMode,
            ScopeRecord, ScopeRuleEntry,
        };

        let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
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
                path_hash64: 1,
                scope_mode: ScopeMode::LegacyGroups64,
                stateless_epoch: 1,
                flags: 0,
            },
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 0,
                canon_path: "/net/mesh".to_string(),
                path_hash64: 2,
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ];
        let base = DecodedPolicy {
            header: DecodedRbacHeader {
                version: 1,
                issuer_kid: 1,
                flags: 0,
                policy_seq: 9,
                issued_epoch: 1,
                min_valid_epoch: 0,
                anon_perm_ceiling: allow,
                domain_hash: [0u8; 16],
                provider_count: 1,
                claim_count: 0,
                scope_count: scopes.len() as u16,
                rule_count: rules.len() as u32,
                principal_count: 1,
                arena_byte_len: 0,
                body_blake3: [0u8; 32],
                ed25519_sig: [0u8; 64],
            },
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: [0u8; 16],
                allowed_groups64_ceiling: u64::MAX,
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claim_maps: Vec::new(),
            scopes,
            scope_role_rules: rules,
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                principal_uid: 1001,
                mapped_local_uid: 1001,
                projected_groups64: 0,
                active_roles: vec![1],
                overrides: Vec::new(),
            }],
        };
        let policy = Arc::new(Lock::new("mesh-test-policy", rbac_v1_policy(base)));
        set_stats_policy(Some(Arc::clone(&policy)));

        let ring = Arc::new(RateAccumulatorRing::new());
        ring.record_rx(0, 300);
        ring.record_tx(0, 100, false);
        let mut reg = MeshStatsRegistration::new(
            21,
            [0x21; 16],
            OwnerKind::DomainMember { uid: 1001 },
            0,
            1001,
        );
        reg.ring = Some(ring);
        reg.active_lanes = 0x07;
        register_stats_connection(reg).expect("row registers");

        let caller =
            MeshStatsCaller::verified(VerifiedIdentity::domain_member(0, 1001, 1001, 9));
        let root = attach(b"").expect("#m root");
        let mut vfs = RootVfs {
            root,
            chans: BTreeMap::new(),
            stats_caller: Some(caller),
            stats_snapshots: BTreeMap::new(),
        };
        let root_qid = vfs.root_qid();
        let net = vfs.walk(&root_qid, b"net").expect("synthetic net walks");
        assert_eq!(net.path, VNET_NET);
        let mesh_dir = vfs.walk(&net, b"mesh").expect("synthetic mesh walks");
        assert_eq!(mesh_dir.path, VNET_MESH);
        assert_eq!(vfs.volatility(&mesh_dir), VolatilityClass::Immutable);
        let stats = vfs.walk(&mesh_dir, b"stats").expect("stats walks");
        assert_eq!(stats.path, VNET_STATS);
        assert_eq!(vfs.volatility(&stats), VolatilityClass::Volatile);
        vfs.open(&stats, OREAD as u8, OpenFormat::BINARY_V1).expect("stats opens OBIN");
        let bytes = vfs
            .read_with_format(&stats, 0, 100, OpenFormat::BINARY_V1)
            .expect("stats binary read");
        assert_eq!(bytes.len(), crate::mesh_stats::R9MS_LEN, "unpadded exact record");
        let row = crate::mesh_stats::decode_r9ms(&bytes).expect("R9MS decodes");
        assert_eq!(row.conv_id, 21);
        assert_eq!(row.policy_seq, 9);
        // Text parity from the same snapshot generation.
        let text = vfs
            .read_with_format(&stats, 0, 512, OpenFormat::Ascii)
            .expect("stats text read");
        let line = core::str::from_utf8(&text).expect("utf-8").trim_end_matches('\n');
        assert_eq!(line, crate::mesh_stats::format_r9ms_line(&row));

        let fb = vfs.walk(&mesh_dir, b"feedback").expect("feedback walks");
        assert_eq!(
            vfs.open(&fb, OREAD as u8, OpenFormat::Ascii).err(),
            Some("mesh: feedback requires binary open")
        );
        vfs.open(&fb, OREAD as u8, OpenFormat::BINARY_V1).expect("feedback OBIN opens");
        let fb_bytes = vfs
            .read_with_format(&fb, 0, crate::mesh_stats::R9CF_LEN as u32, OpenFormat::BINARY_V1)
            .expect("feedback read");
        assert_eq!(fb_bytes.len(), crate::mesh_stats::R9CF_LEN);
        let record = crate::mesh_stats::CoherentFeedbackRecord::decode(&fb_bytes)
            .expect("R9CF decodes");
        assert_eq!(record.conv_id, 21);

        let listing = vfs.read(&mesh_dir, 0, 4096).expect("mesh dir listing");
        assert!(listing.windows(5).any(|w| w == b"stats"));
        assert!(listing.windows(2).any(|w| w == b"21"));
        vfs.clunk(&stats);
        vfs.clunk(&fb);
        let _ = unregister_stats_connection(21);
        set_stats_policy(None);
    }

}
