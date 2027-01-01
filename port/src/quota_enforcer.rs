#![forbid(unsafe_code)]

//! Pure bounded RBAC quota meter core: fixed-capacity principal/domain slots,
//! one aggregate anonymous parent with bounded fairness children, stable debt
//! across policy/profile changes, byte/IOPS/FID receipts with rollback,
//! actual short-read reconciliation, and current-window shaping snapshots.
//!
//! No sleeping, no raw transmutation. Deferred export pacing is owned by the
//! export integration layer and consumes these verdicts; the bounded serving
//! authority registry retains one table per domain/authority and never resets.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use core::sync::atomic::fence;

use crypto::identity::{RootPin, Uid};
use ds::gcra::{
    ClassFeedbackScales, GcraMeter, RateDecision, gcra_increment_ns,
};
use ds::idset64::IdSet64;
use r9_rbac::{OwnerKind, QuotaOwnerKey, QuotaProfile, QuotaProfileId};
use r9_domstate::record::Owner as DomainOwner;

use crate::domain_quota::{AllowanceReservation, DomainQuotaClient, FidToken as DomainFidToken};
use crate::mcslock::{Lock, LockNode};

pub const SHARD_COUNT: usize = 16;
pub const SLOTS_PER_SHARD: usize = 64;
pub const TOTAL_SLOTS: usize = SHARD_COUNT * SLOTS_PER_SHARD;
pub const MAX_ANON_CHILDREN: u32 = 32;
/// The longest a request is held for pacing.  One needing more is refused
/// (`rate limit exceeded`) rather than held: too large for its profile to
/// admit in a wait the server should sit out.  A request's own deadline
/// bounds its hold further, less [`LOCAL_EXEC_MARGIN_NS`].
pub const MAX_SERVER_PACE_NS: u64 = 1_000_000_000;
pub const LOCAL_EXEC_MARGIN_NS: u64 = 5_000_000;
pub const SYSTEM_AUTH_TIER: u8 = 0xFF;

/// The serving domain/authority identity that scopes shared quota meters.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ServingAuthorityKey {
    /// The canonical serving domain bytes.
    pub domain: [u8; 16],
    /// The authority issuer id bytes.
    pub issuer_id: [u8; 16],
}

impl ServingAuthorityKey {
    /// Build a serving authority key from explicit bytes.
    pub const fn new(domain: [u8; 16], issuer_id: [u8; 16]) -> Self {
        Self { domain, issuer_id }
    }

    /// Derive the serving authority key from a trusted root pin.
    pub fn from_pin(pin: &RootPin) -> Self {
        Self {
            domain: pin.domain.0,
            issuer_id: *pin.key.issuer_id.as_bytes(),
        }
    }
}

impl From<&RootPin> for ServingAuthorityKey {
    fn from(pin: &RootPin) -> Self {
        Self::from_pin(pin)
    }
}

/// Maximum distinct serving authorities retained process-wide.
pub const MAX_SERVING_AUTHORITIES: usize = 16;

struct ServingAuthorityEntry {
    key: ServingAuthorityKey,
    table: Arc<PrincipalMeterTable>,
    domain: Arc<DomainQuotaClient>,
    configured: bool,
}

struct ServingAuthorityRegistry {
    entries: Vec<ServingAuthorityEntry>,
}

static SERVING_AUTHORITY_REGISTRY: Lock<ServingAuthorityRegistry> =
    Lock::new("serving-authority-quota", ServingAuthorityRegistry { entries: Vec::new() });

/// Fetch or create the one shared meter table for `key`; `None` when the
/// bounded registry has no free slot. Entries are never evicted or reset.
fn registry_entry(key: ServingAuthorityKey) -> Option<(Arc<PrincipalMeterTable>, Arc<DomainQuotaClient>)> {
    let node = LockNode::new();
    let mut registry = SERVING_AUTHORITY_REGISTRY.lock(&node);
    if let Some(entry) = registry.entries.iter().find(|entry| entry.key == key) {
        return Some((Arc::clone(&entry.table), Arc::clone(&entry.domain)));
    }
    if registry.entries.len() >= MAX_SERVING_AUTHORITIES {
        return None;
    }
    let table = Arc::new(PrincipalMeterTable::new());
    let domain = Arc::new(DomainQuotaClient::with_node(key.domain, [0xA1; 16], 1));
    registry.entries.push(ServingAuthorityEntry {
        key,
        table: Arc::clone(&table),
        domain: Arc::clone(&domain),
        configured: false,
    });
    Some((table, domain))
}

/// Configure the one shared local allowance client for a serving node's
/// actual node id/incarnation.  A previously configured entry is immutable
/// for a different identity; an unconfigured fixture entry may be replaced
/// once before any production session uses it.
pub fn try_registry_domain_for_node_key(
    key: ServingAuthorityKey,
    serving_node_id: [u8; 16],
    node_incarnation: u64,
) -> Option<Arc<DomainQuotaClient>> {
    if serving_node_id == [0u8; 16] || node_incarnation == 0 {
        return None;
    }
    let node = LockNode::new();
    let mut registry = SERVING_AUTHORITY_REGISTRY.lock(&node);
    if let Some(entry) = registry.entries.iter_mut().find(|entry| entry.key == key) {
        if entry.domain.serving_node_id() == serving_node_id
            && entry.domain.node_incarnation() == node_incarnation
        {
            return Some(Arc::clone(&entry.domain));
        }
        if entry.configured {
            return None;
        }
        let domain = Arc::new(DomainQuotaClient::with_node(
            key.domain,
            serving_node_id,
            node_incarnation,
        ));
        entry.domain = Arc::clone(&domain);
        entry.configured = true;
        return Some(domain);
    }
    if registry.entries.len() >= MAX_SERVING_AUTHORITIES {
        return None;
    }
    let table = Arc::new(PrincipalMeterTable::new());
    let domain = Arc::new(DomainQuotaClient::with_node(
        key.domain,
        serving_node_id,
        node_incarnation,
    ));
    registry.entries.push(ServingAuthorityEntry {
        key,
        table,
        domain: Arc::clone(&domain),
        configured: true,
    });
    Some(domain)
}

pub fn try_registry_table_for_key(key: ServingAuthorityKey) -> Option<Arc<PrincipalMeterTable>> {
    registry_entry(key).map(|(table, _)| table)
}

/// Fetch the one shared local allowance client for `key`.
pub fn try_registry_domain_for_key(key: ServingAuthorityKey) -> Option<Arc<DomainQuotaClient>> {
    registry_entry(key).map(|(_, domain)| domain)
}

pub fn try_registry_domain_for(pin: &RootPin) -> Option<Arc<DomainQuotaClient>> {
    try_registry_domain_for_key(ServingAuthorityKey::from_pin(pin))
}

/// Key-based variant of [`registry_table_for`].
///
/// # Panics
/// Panics when more than [`MAX_SERVING_AUTHORITIES`] distinct authorities have
/// been registered in this process; use [`try_registry_table_for_key`] to
/// fail closed instead.
pub fn registry_table_for_key(key: ServingAuthorityKey) -> Arc<PrincipalMeterTable> {
    try_registry_table_for_key(key).expect("serving authority quota registry full")
}

/// Fallible root-pin variant. `None` means the bounded registry is full.
pub fn try_registry_table_for(pin: &RootPin) -> Option<Arc<PrincipalMeterTable>> {
    try_registry_table_for_key(ServingAuthorityKey::from_pin(pin))
}

/// The one shared principal meter table for the serving authority `pin`.
///
/// Tables are shared by every export/connection under the same authority and
/// are never reset on reconnect or rebind.
///
/// # Panics
/// Panics when more than [`MAX_SERVING_AUTHORITIES`] distinct authorities have
/// been registered in this process; use [`try_registry_table_for`] to fail
/// closed instead.
pub fn registry_table_for(pin: &RootPin) -> Arc<PrincipalMeterTable> {
    registry_table_for_key(ServingAuthorityKey::from_pin(pin))
}

/// Number of registered serving authorities (diagnostic/tests).
pub fn registry_authority_count() -> usize {
    let node = LockNode::new();
    SERVING_AUTHORITY_REGISTRY.lock(&node).entries.len()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum MeterKey {
    Empty,
    Owner(QuotaOwnerKey),
    AnonChild(u32),
}

fn meter_key_hash(key: MeterKey) -> u64 {
    let (tag, slot, uid) = match key {
        MeterKey::Empty => return 0,
        MeterKey::Owner(owner) => (owner.kind as u64 + 1, u64::from(owner.provider_slot), owner.uid),
        MeterKey::AnonChild(bucket) => (8, 0, u64::from(bucket)),
    };
    let mut x = uid ^ (slot << 48) ^ (tag << 56) ^ (uid >> 29);
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    x ^ (x >> 33)
}

fn hash_shard(key: MeterKey) -> (usize, usize) {
    let x = meter_key_hash(key);
    let shard = ((x >> 32) as usize) & (SHARD_COUNT - 1);
    let start = (x as usize) & (SLOTS_PER_SHARD - 1);
    (shard, start)
}

fn encode_meter_key(key: MeterKey) -> (u32, u32, u64) {
    match key {
        MeterKey::Empty => (0, 0, 0),
        MeterKey::Owner(owner) => (
            owner.kind as u32 + 1,
            u32::from(owner.provider_slot),
            owner.uid,
        ),
        MeterKey::AnonChild(bucket) => (5, 0, u64::from(bucket)),
    }
}

fn decode_meter_key(code: u32, slot: u32, uid: u64) -> MeterKey {
    let provider_slot = u16::try_from(slot).unwrap_or(u16::MAX);
    let owner = match code {
        1 => Some(QuotaOwnerKey { kind: OwnerKind::Anonymous, provider_slot, uid }),
        2 => Some(QuotaOwnerKey { kind: OwnerKind::DomainMember, provider_slot, uid }),
        3 => Some(QuotaOwnerKey { kind: OwnerKind::Federated, provider_slot, uid }),
        4 => Some(QuotaOwnerKey { kind: OwnerKind::System, provider_slot, uid }),
        _ => None,
    };
    match code {
        1..=4 => owner.map_or(MeterKey::Empty, MeterKey::Owner),
        5 => u32::try_from(uid).ok().map_or(MeterKey::Empty, MeterKey::AnonChild),
        _ => MeterKey::Empty,
    }
}

fn encode_quota_id(id: Option<QuotaProfileId>) -> u32 {
    match id {
        None => 0,
        Some(id) => u32::from(id.0) + 1,
    }
}

fn decode_quota_id(raw: u32) -> Option<QuotaProfileId> {
    if raw == 0 {
        return None;
    }
    u16::try_from(raw - 1).ok().map(QuotaProfileId)
}

fn encode_iops_rate(rate: u64) -> u32 {
    if rate == u64::MAX {
        u32::MAX
    } else {
        rate.min(u32::MAX as u64 - 1) as u32
    }
}

fn decode_iops_rate(raw: u32) -> u64 {
    if raw == u32::MAX {
        u64::MAX
    } else {
        raw as u64
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum QuotaRejectReason {
    InvalidIdentity,
    InvalidProfile,
    TableFull,
    RateLimitExceeded,
    MetadataIopsExceeded,
    StatefulFidLimitExceeded,
    BulkDeniedOnCongestion,
    AllowanceUnavailable,
}

/// A verified session identity supplied by the authenticated transport/export
/// layer. Never constructed from unauthenticated names or a UID-only fallback.
/// Full-width identities and group sets replace numeric sentinels and masks.
#[derive(Clone)]
pub struct VerifiedIdentity {
    pub provider_slot: u16,
    pub principal_uid: Option<Uid>,
    pub mapped_uid: Option<Uid>,
    pub auth_tier: u8,
    pub granted_groups: IdSet64,
    pub policy_seq: u64,
    /// Connection-derived anonymous fairness bucket (masked to 32 children).
    pub anon_child_bucket: u32,
}

impl core::fmt::Debug for VerifiedIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VerifiedIdentity")
            .field("provider_slot", &self.provider_slot)
            .field("principal_uid", &self.principal_uid)
            .field("mapped_uid", &self.mapped_uid)
            .field("auth_tier", &self.auth_tier)
            .field("granted_groups", &self.granted_groups.iter().collect::<alloc::vec::Vec<_>>())
            .field("policy_seq", &self.policy_seq)
            .field("anon_child_bucket", &self.anon_child_bucket)
            .finish()
    }
}

impl PartialEq for VerifiedIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.provider_slot == other.provider_slot
            && self.principal_uid == other.principal_uid
            && self.mapped_uid == other.mapped_uid
            && self.auth_tier == other.auth_tier
            && self.granted_groups.len() == other.granted_groups.len()
            && self.granted_groups.iter().eq(other.granted_groups.iter())
            && self.policy_seq == other.policy_seq
            && self.anon_child_bucket == other.anon_child_bucket
    }
}

impl Eq for VerifiedIdentity {}

impl VerifiedIdentity {
    pub fn domain_member(
        provider_slot: u16,
        principal_uid: Uid,
        mapped_uid: Uid,
        policy_seq: u64,
    ) -> Self {
        Self {
            provider_slot,
            principal_uid: Some(principal_uid),
            mapped_uid: Some(mapped_uid),
            auth_tier: 2,
            granted_groups: IdSet64::new(),
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub fn with_granted_groups(mut self, granted_groups: IdSet64) -> Self {
        self.granted_groups = granted_groups;
        self
    }

    pub fn with_policy_seq(mut self, policy_seq: u64) -> Self {
        self.policy_seq = policy_seq;
        self
    }

    pub fn federated(
        provider_slot: u16,
        principal_uid: Uid,
        mapped_uid: Uid,
        policy_seq: u64,
    ) -> Self {
        Self {
            provider_slot,
            principal_uid: Some(principal_uid),
            mapped_uid: Some(mapped_uid),
            auth_tier: 1,
            granted_groups: IdSet64::new(),
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub fn anonymous(child_bucket: u32, policy_seq: u64) -> Self {
        Self {
            provider_slot: 0,
            principal_uid: None,
            mapped_uid: None,
            auth_tier: 0,
            granted_groups: IdSet64::new(),
            policy_seq,
            anon_child_bucket: child_bucket & (MAX_ANON_CHILDREN - 1),
        }
    }

    pub fn system_pool(policy_seq: u64) -> Self {
        Self {
            provider_slot: 0,
            principal_uid: None,
            mapped_uid: None,
            auth_tier: SYSTEM_AUTH_TIER,
            granted_groups: IdSet64::new(),
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub fn validate(&self) -> Result<(), QuotaRejectReason> {
        match self.auth_tier {
            0 => {
                if self.provider_slot == 0
                    && self.principal_uid.is_none()
                    && self.mapped_uid.is_none()
                    && self.granted_groups.is_empty()
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            1 => {
                if self.provider_slot != 0
                    && self.principal_uid.is_some()
                    && self.mapped_uid.is_some()
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            2 => {
                if self.provider_slot == 0
                    && self.principal_uid.is_some()
                    && self.principal_uid == self.mapped_uid
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            SYSTEM_AUTH_TIER => {
                if self.provider_slot == 0
                    && self.principal_uid.is_none()
                    && self.mapped_uid.is_none()
                    && self.granted_groups.is_empty()
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            _ => Err(QuotaRejectReason::InvalidIdentity),
        }
    }

    pub const fn is_anonymous(&self) -> bool {
        self.auth_tier == 0 && self.principal_uid.is_none()
    }

    /// Complete domain-state owner key for this verified identity.
    pub fn domain_owner(&self) -> Option<DomainOwner> {
        match self.auth_tier {
            0 => Some(DomainOwner { kind: 0, provider_slot: 0, uid: 0 }),
            1 => self.principal_uid.map(|uid| DomainOwner {
                kind: 2,
                provider_slot: self.provider_slot,
                uid: uid.get(),
            }),
            2 => self.principal_uid.map(|uid| DomainOwner {
                kind: 1,
                provider_slot: 0,
                uid: uid.get(),
            }),
            SYSTEM_AUTH_TIER => Some(DomainOwner { kind: 3, provider_slot: 0, uid: 0 }),
            _ => None,
        }
    }

    fn owner_key(&self) -> Option<QuotaOwnerKey> {
        match self.auth_tier {
            0 => Some(QuotaOwnerKey::anonymous()),
            1 => self
                .principal_uid
                .map(|uid| QuotaOwnerKey::federated(self.provider_slot, uid)),
            2 => self.principal_uid.map(QuotaOwnerKey::domain_member),
            SYSTEM_AUTH_TIER => Some(QuotaOwnerKey::system()),
            _ => None,
        }
    }

    fn meter_key(&self) -> Option<MeterKey> {
        if self.is_anonymous() {
            Some(MeterKey::AnonChild(
                self.anon_child_bucket & (MAX_ANON_CHILDREN - 1),
            ))
        } else {
            self.owner_key().map(MeterKey::Owner)
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RequestKind {
    ExemptControl,
    Metadata {
        mints_stateful_fid: bool,
    },
    Data {
        bytes: u32,
        is_bulk_stream_open: bool,
    },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FidToken {
    key: MeterKey,
    owner_key: QuotaOwnerKey,
    anon_parent: bool,
}

impl FidToken {
    pub const fn owner_key(self) -> QuotaOwnerKey {
        self.owner_key
    }

    pub const fn counted_on_anon_parent(self) -> bool {
        self.anon_parent
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ChargeReceipt {
    byte_delta_ns: u64,
    parent_byte_delta_ns: u64,
    iops_delta_ns: u64,
    parent_iops_delta_ns: u64,
    charged_bytes: u32,
    effective_byte_rate: u64,
    fid_token: Option<FidToken>,
    domain_reservation: Option<AllowanceReservation>,
    domain_fid: Option<DomainFidToken>,
    key: MeterKey,
    anon: bool,
}

impl ChargeReceipt {
    pub const fn zero() -> Self {
        Self {
            byte_delta_ns: 0,
            parent_byte_delta_ns: 0,
            iops_delta_ns: 0,
            parent_iops_delta_ns: 0,
            charged_bytes: 0,
            effective_byte_rate: 0,
            fid_token: None,
            domain_reservation: None,
            domain_fid: None,
            key: MeterKey::Empty,
            anon: false,
        }
    }

    pub const fn charged_bytes(&self) -> u32 {
        self.charged_bytes
    }

    pub const fn byte_delta_ns(&self) -> u64 {
        self.byte_delta_ns
    }

    pub const fn iops_delta_ns(&self) -> u64 {
        self.iops_delta_ns
    }

    pub const fn fid_token(&self) -> Option<FidToken> {
        self.fid_token
    }

    pub const fn domain_reservation(&self) -> Option<AllowanceReservation> {
        self.domain_reservation
    }

    pub const fn domain_fid(&self) -> Option<DomainFidToken> {
        self.domain_fid
    }

    pub(crate) fn with_domain_reservation(mut self, reservation: AllowanceReservation) -> Self {
        self.domain_reservation = Some(reservation);
        self
    }

    pub(crate) fn with_domain_fid(mut self, token: DomainFidToken) -> Self {
        self.domain_fid = Some(token);
        self
    }


}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum QuotaVerdict {
    Allow { receipt: ChargeReceipt },
    Pace { wait_ns: u64, receipt: ChargeReceipt },
    Reject { reason: QuotaRejectReason },
}

impl QuotaVerdict {
    pub const fn receipt(&self) -> Option<ChargeReceipt> {
        match self {
            Self::Allow { receipt } | Self::Pace { receipt, .. } => Some(*receipt),
            Self::Reject { .. } => None,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeterSnapshot {
    pub byte_tat_ns: u64,
    pub iops_tat_ns: u64,
    pub open_fids: u32,
    pub throttle_events_window: u32,
    pub shaping_active: bool,
    pub quota_id: Option<QuotaProfileId>,
    pub last_activity_ms: u64,
}

#[repr(align(64))]
pub struct MeterSlot {
    lock: AtomicU32,
    owner_kind: AtomicU32,
    owner_slot: AtomicU32,
    owner_uid: AtomicU64,
    quota_id: AtomicU32,
    open_fids: AtomicU32,
    throttle_events: AtomicU32,
    throttle_tick: AtomicU32,
    last_byte_rate: AtomicU64,
    last_iops_rate: AtomicU32,
    last_activity_ms: AtomicU64,
    byte_meter: GcraMeter,
    iops_meter: GcraMeter,
}

impl MeterSlot {
    pub const fn new() -> Self {
        Self {
            lock: AtomicU32::new(0),
            owner_kind: AtomicU32::new(0),
            owner_slot: AtomicU32::new(0),
            owner_uid: AtomicU64::new(0),
            quota_id: AtomicU32::new(0),
            open_fids: AtomicU32::new(0),
            throttle_events: AtomicU32::new(0),
            throttle_tick: AtomicU32::new(0),
            last_byte_rate: AtomicU64::new(0),
            last_iops_rate: AtomicU32::new(0),
            last_activity_ms: AtomicU64::new(0),
            byte_meter: GcraMeter::new(),
            iops_meter: GcraMeter::new(),
        }
    }

    fn with_key(key: MeterKey) -> Self {
        let slot = Self::new();
        slot.store_key(key);
        slot
    }

    fn load_key(&self) -> MeterKey {
        decode_meter_key(
            self.owner_kind.load(Ordering::Acquire),
            self.owner_slot.load(Ordering::Relaxed),
            self.owner_uid.load(Ordering::Relaxed),
        )
    }

    fn store_key(&self, key: MeterKey) {
        let (kind, slot, uid) = encode_meter_key(key);
        self.owner_slot.store(slot, Ordering::Relaxed);
        self.owner_uid.store(uid, Ordering::Relaxed);
        self.owner_kind.store(kind, Ordering::Release);
    }

    fn clear_key(&self) {
        self.owner_kind.store(0, Ordering::Release);
        self.owner_slot.store(0, Ordering::Relaxed);
        self.owner_uid.store(0, Ordering::Relaxed);
    }

    fn lock_slot(&self) -> SlotGuard<'_> {
        while self
            .lock
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        fence(Ordering::Acquire);
        SlotGuard { slot: self }
    }

    fn clear_metadata(&self, now_ms: u64) {
        self.quota_id.store(0, Ordering::Relaxed);
        self.open_fids.store(0, Ordering::Relaxed);
        self.throttle_events.store(0, Ordering::Relaxed);
        self.throttle_tick.store(0, Ordering::Relaxed);
        self.last_byte_rate.store(0, Ordering::Relaxed);
        self.last_iops_rate.store(0, Ordering::Relaxed);
        self.last_activity_ms.store(now_ms, Ordering::Relaxed);
    }

    /// Debt is kept in the terms of the last finite rate.  An unlimited rate
    /// adds nothing to a meter and so rewrites nothing: the debt a limited
    /// profile left is whole when one is charged again, not forgiven by a
    /// touch of an unlimited scope.
    fn prepare_rates(&self, quota_id: Option<QuotaProfileId>, byte_rate: u64, iops_rate: u64, now_ns: u64) {
        let old_byte = self.last_byte_rate.load(Ordering::Relaxed);
        if byte_rate != u64::MAX {
            if old_byte != 0 && old_byte != byte_rate {
                self.byte_meter.rebase_debt(now_ns, old_byte, byte_rate);
            }
            self.last_byte_rate.store(byte_rate, Ordering::Relaxed);
        }
        let old_iops = decode_iops_rate(self.last_iops_rate.load(Ordering::Relaxed));
        if iops_rate != u64::MAX {
            if old_iops != 0 && old_iops != iops_rate {
                self.iops_meter.rebase_debt(now_ns, old_iops, iops_rate);
            }
            self.last_iops_rate.store(encode_iops_rate(iops_rate), Ordering::Relaxed);
        }
        self.quota_id.store(encode_quota_id(quota_id), Ordering::Relaxed);
    }

    fn acquire_fid(&self, limit: u16) -> bool {
        if limit == 0 {
            return false;
        }
        let current = self.open_fids.load(Ordering::Relaxed);
        if limit == u16::MAX {
            self.open_fids.store(current.saturating_add(1), Ordering::Relaxed);
            return true;
        }
        if current >= limit as u32 {
            return false;
        }
        self.open_fids.store(current + 1, Ordering::Relaxed);
        true
    }

    fn release_fid(&self) {
        let current = self.open_fids.load(Ordering::Relaxed);
        self.open_fids.store(current.saturating_sub(1), Ordering::Relaxed);
    }

    fn record_throttle(&self, now_ms: u64) {
        let tick = (now_ms >> 6) as u32;
        if self.throttle_tick.load(Ordering::Relaxed) != tick {
            self.throttle_tick.store(tick, Ordering::Relaxed);
            self.throttle_events.store(0, Ordering::Relaxed);
        }
        let events = self.throttle_events.load(Ordering::Relaxed);
        self.throttle_events.store(events.saturating_add(1), Ordering::Relaxed);
        self.last_activity_ms.store(now_ms, Ordering::Relaxed);
    }

    fn snapshot_values(&self, scales: &ClassFeedbackScales, now_ms: u64) -> MeterSnapshot {
        let tick = (now_ms >> 6) as u32;
        let throttle_events_window = if self.throttle_tick.load(Ordering::Relaxed) == tick {
            self.throttle_events.load(Ordering::Relaxed)
        } else {
            0
        };
        MeterSnapshot {
            byte_tat_ns: self.byte_meter.peek_tat_ns(),
            iops_tat_ns: self.iops_meter.peek_tat_ns(),
            open_fids: self.open_fids.load(Ordering::Relaxed),
            throttle_events_window,
            shaping_active: throttle_events_window > 0 || scales.shaping_active(),
            quota_id: decode_quota_id(self.quota_id.load(Ordering::Relaxed)),
            last_activity_ms: self.last_activity_ms.load(Ordering::Relaxed),
        }
    }
}

struct SlotGuard<'a> {
    slot: &'a MeterSlot,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.slot.lock.store(0, Ordering::Release);
    }
}

pub struct PrincipalMeterTable {
    shards: alloc::boxed::Box<[MeterSlot]>,
    anon_parent: MeterSlot,
}

impl PrincipalMeterTable {
    pub fn new() -> Self {
        let mut shards = alloc::vec::Vec::with_capacity(TOTAL_SLOTS);
        for _ in 0..TOTAL_SLOTS {
            shards.push(MeterSlot::new());
        }
        Self {
            shards: shards.into_boxed_slice(),
            anon_parent: MeterSlot::with_key(MeterKey::Owner(QuotaOwnerKey::anonymous())),
        }
    }

    fn shard(&self, shard_idx: usize) -> &[MeterSlot] {
        let base = shard_idx * SLOTS_PER_SHARD;
        &self.shards[base..base + SLOTS_PER_SHARD]
    }

    fn with_existing<R>(
        &self,
        key: MeterKey,
        f: impl FnOnce(&MeterSlot) -> R,
    ) -> Option<R> {
        let (shard_idx, start) = hash_shard(key);
        let shard = self.shard(shard_idx);
        for offset in 0..SLOTS_PER_SHARD {
            let slot = &shard[(start + offset) & (SLOTS_PER_SHARD - 1)];
            let _guard = slot.lock_slot();
            if slot.load_key() == key {
                return Some(f(slot));
            }
        }
        None
    }

    fn with_slot_or_claim<R>(
        &self,
        key: MeterKey,
        now_ns: u64,
        now_ms: u64,
        mut f: impl FnMut(&MeterSlot) -> R,
    ) -> Result<R, QuotaRejectReason> {
        let mut reclaimed = false;
        for _scan in 0..4 {
            let (shard_idx, start) = hash_shard(key);
            let shard = self.shard(shard_idx);
            // The whole chain is searched for the key before a hole is taken:
            // idle reclamation leaves holes ahead of a principal that still
            // holds a slot, and a claim there would give it a second meter.
            let mut hole = None;
            for offset in 0..SLOTS_PER_SHARD {
                let slot = &shard[(start + offset) & (SLOTS_PER_SHARD - 1)];
                let _guard = slot.lock_slot();
                let owner = slot.load_key();
                if owner == key {
                    return Ok(f(slot));
                }
                if owner == MeterKey::Empty && hole.is_none() {
                    hole = Some(slot);
                }
            }
            if let Some(slot) = hole {
                let _guard = slot.lock_slot();
                if slot.load_key() == MeterKey::Empty {
                    slot.clear_metadata(now_ms);
                    let _ = slot.byte_meter.reset_if_idle(now_ns);
                    let _ = slot.iops_meter.reset_if_idle(now_ns);
                    slot.store_key(key);
                    return Ok(f(slot));
                }
                // Claimed while the chain was searched: look again, since it
                // may well have been claimed for this very key.
                continue;
            }
            if reclaimed {
                break;
            }
            reclaimed = true;
            self.reclaim_idle(now_ns, now_ms);
        }
        Err(QuotaRejectReason::TableFull)
    }

    /// Where a principal's meter probes first: its key's shard and slot.  A
    /// test puts two principals on one chain with it.
    #[doc(hidden)]
    pub fn home_of(identity: &VerifiedIdentity) -> Option<(usize, usize)> {
        identity.meter_key().map(hash_shard)
    }

    fn with_anon_slots<R>(
        &self,
        child_key: MeterKey,
        now_ns: u64,
        now_ms: u64,
        mut f: impl FnMut(&MeterSlot, &MeterSlot) -> R,
    ) -> Result<R, QuotaRejectReason> {
        let _parent_guard = self.anon_parent.lock_slot();
        self.with_slot_or_claim(child_key, now_ns, now_ms, |child| {
            f(&self.anon_parent, child)
        })
    }

    /// Reclaims idle slots whose meters have no outstanding debt and no open fids.
    pub fn reclaim_idle(&self, now_ns: u64, now_ms: u64) -> usize {
        let mut reclaimed = 0usize;
        for slot in self.shards.iter() {
            let _guard = slot.lock_slot();
            if slot.load_key() == MeterKey::Empty {
                continue;
            }
            if slot.open_fids.load(Ordering::Relaxed) != 0 {
                continue;
            }
            if slot.byte_meter.reset_if_idle(now_ns)
                && slot.iops_meter.reset_if_idle(now_ns)
            {
                slot.clear_key();
                slot.clear_metadata(now_ms);
                reclaimed += 1;
            }
        }
        reclaimed
    }

    pub fn active_slots(&self) -> usize {
        let mut count = 0usize;
        for slot in self.shards.iter() {
            let _guard = slot.lock_slot();
            if slot.load_key() != MeterKey::Empty {
                count += 1;
            }
        }
        count
    }

    /// Charges and optionally mints a stateful FID under analyzed identity and
    /// quota profile. Returns a receipt whose ownership is consumed by commit,
    /// rollback, or short-read reconciliation.
    pub fn charge_request(
        &self,
        identity: &VerifiedIdentity,
        profile: &QuotaProfile,
        quota_id: Option<QuotaProfileId>,
        scales: &ClassFeedbackScales,
        kind: RequestKind,
        now_ns: u64,
        now_ms: u64,
        soft_mount: bool,
        deadline_ns: Option<u64>,
    ) -> QuotaVerdict {
        if let RequestKind::ExemptControl = kind {
            return QuotaVerdict::Allow { receipt: ChargeReceipt::zero() };
        }
        if identity.validate().is_err() {
            return QuotaVerdict::Reject { reason: QuotaRejectReason::InvalidIdentity };
        }
        if profile.validate().is_err() {
            return QuotaVerdict::Reject { reason: QuotaRejectReason::InvalidProfile };
        }
        let max_pace_ns = if profile.is_hard_reject() || soft_mount {
            0
        } else if let Some(remaining) = deadline_ns {
            remaining.saturating_sub(LOCAL_EXEC_MARGIN_NS).min(MAX_SERVER_PACE_NS)
        } else {
            MAX_SERVER_PACE_NS
        };
        if let RequestKind::Data { is_bulk_stream_open: true, .. } = kind {
            if scales.heavy_congestion && profile.deny_bulk_on_congestion() {
                self.record_throttle_for(identity, now_ms);
                if max_pace_ns == 0 {
                    return QuotaVerdict::Reject {
                        reason: QuotaRejectReason::BulkDeniedOnCongestion,
                    };
                }
                // Heavy congestion defers anonymous bulk within the frozen
                // request/deadline/one-second bound; the caller refuses if
                // that bound expires before capacity returns.
                return QuotaVerdict::Pace {
                    wait_ns: max_pace_ns,
                    receipt: ChargeReceipt::zero(),
                };
            }
        }
        if let RequestKind::Metadata { mints_stateful_fid: true } = kind {
            if profile.max_stateful_fids == 0 {
                self.record_throttle_for(identity, now_ms);
                return QuotaVerdict::Reject {
                    reason: QuotaRejectReason::StatefulFidLimitExceeded,
                };
            }
        }
        let (byte_rate, iops_rate) = effective_rates(profile, scales);
        let Some(meter_key) = identity.meter_key() else {
            return QuotaVerdict::Reject { reason: QuotaRejectReason::InvalidIdentity };
        };
        let Some(owner_key) = identity.owner_key() else {
            return QuotaVerdict::Reject { reason: QuotaRejectReason::InvalidIdentity };
        };
        let anon = identity.is_anonymous();
        let result = if anon {
            self.with_anon_slots(
                meter_key,
                now_ns,
                now_ms,
                |parent, child| {
                    self.charge_on_pair(
                        Some(parent),
                        child,
                        profile,
                        quota_id,
                        byte_rate,
                        iops_rate,
                        kind,
                        now_ns,
                        now_ms,
                        max_pace_ns,
                        meter_key,
                        owner_key,
                    )
                },
            )
        } else {
            self.with_slot_or_claim(meter_key, now_ns, now_ms, |slot| {
                self.charge_on_pair(
                    None,
                    slot,
                    profile,
                    quota_id,
                    byte_rate,
                    iops_rate,
                    kind,
                    now_ns,
                    now_ms,
                    max_pace_ns,
                    meter_key,
                    owner_key,
                )
            })
        };
        match result {
            Ok(Ok((decision, receipt))) => {
                match decision {
                    RateDecision::Allowed => QuotaVerdict::Allow { receipt },
                    RateDecision::Pace { wait_ns } => QuotaVerdict::Pace { wait_ns, receipt },
                    RateDecision::Throttle { .. } => {
                        QuotaVerdict::Reject { reason: QuotaRejectReason::RateLimitExceeded }
                    }
                }
            }
            Ok(Err(reason)) => {
                self.record_throttle_for(identity, now_ms);
                QuotaVerdict::Reject { reason }
            }
            Err(reason) => {
                self.record_throttle_for(identity, now_ms);
                QuotaVerdict::Reject { reason }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn charge_on_pair(
        &self,
        parent: Option<&MeterSlot>,
        child: &MeterSlot,
        profile: &QuotaProfile,
        quota_id: Option<QuotaProfileId>,
        byte_rate: u64,
        iops_rate: u64,
        kind: RequestKind,
        now_ns: u64,
        now_ms: u64,
        max_pace_ns: u64,
        key: MeterKey,
        owner_key: QuotaOwnerKey,
    ) -> Result<(RateDecision, ChargeReceipt), QuotaRejectReason> {
        if let Some(parent) = parent {
            parent.prepare_rates(quota_id, byte_rate, iops_rate, now_ns);
            parent.last_activity_ms.store(now_ms, Ordering::Relaxed);
        }
        child.prepare_rates(quota_id, byte_rate, iops_rate, now_ns);
        child.last_activity_ms.store(now_ms, Ordering::Relaxed);
        let mut receipt = ChargeReceipt::zero();
        receipt.key = key;
        receipt.anon = parent.is_some();
        receipt.effective_byte_rate = byte_rate;

        match kind {
            RequestKind::ExemptControl => Ok((RateDecision::Allowed, receipt)),
            RequestKind::Data { bytes, .. } => {
                let burst = profile.burst_bytes as u64;
                let cost = bytes as u64;
                let parent_charge = if let Some(parent) = parent {
                    match reserve_and_commit(
                        &parent.byte_meter,
                        now_ns,
                        cost,
                        byte_rate,
                        burst,
                        max_pace_ns,
                    ) {
                        Ok((decision, delta)) => Some((decision, delta)),
                        Err(()) => return Err(QuotaRejectReason::RateLimitExceeded),
                    }
                } else {
                    None
                };
                let child_charge = match reserve_and_commit(
                    &child.byte_meter,
                    now_ns,
                    cost,
                    byte_rate,
                    burst,
                    max_pace_ns,
                ) {
                    Ok((decision, delta)) => (decision, delta),
                    Err(()) => {
                        if let (Some(parent), Some((_, delta))) = (parent, parent_charge) {
                            parent.byte_meter.cancel_committed(now_ns, delta);
                        }
                        return Err(QuotaRejectReason::RateLimitExceeded);
                    }
                };
                let (mut decision, child_delta) = child_charge;
                if let Some((parent_decision, parent_delta)) = parent_charge {
                    decision = merge_decisions(decision, parent_decision);
                    receipt.parent_byte_delta_ns = parent_delta;
                }
                receipt.byte_delta_ns = child_delta;
                receipt.charged_bytes = bytes;
                Ok((decision, receipt))
            }
            RequestKind::Metadata { mints_stateful_fid } => {
                let burst_iops = if iops_rate == u64::MAX {
                    u64::MAX
                } else {
                    ((iops_rate / 4).max(8)).min(1024)
                };
                let parent_charge = if let Some(parent) = parent {
                    match reserve_and_commit(
                        &parent.iops_meter,
                        now_ns,
                        1,
                        iops_rate,
                        burst_iops,
                        max_pace_ns,
                    ) {
                        Ok((decision, delta)) => Some((decision, delta)),
                        Err(()) => return Err(QuotaRejectReason::MetadataIopsExceeded),
                    }
                } else {
                    None
                };
                let child_charge = match reserve_and_commit(
                    &child.iops_meter,
                    now_ns,
                    1,
                    iops_rate,
                    burst_iops,
                    max_pace_ns,
                ) {
                    Ok(value) => value,
                    Err(()) => {
                        if let (Some(parent), Some((_, delta))) = (parent, parent_charge) {
                            parent.iops_meter.cancel_committed(now_ns, delta);
                        }
                        return Err(QuotaRejectReason::MetadataIopsExceeded);
                    }
                };
                let (mut decision, child_delta) = child_charge;
                if let Some((parent_decision, parent_delta)) = parent_charge {
                    decision = merge_decisions(decision, parent_decision);
                    receipt.parent_iops_delta_ns = parent_delta;
                }
                receipt.iops_delta_ns = child_delta;
                if mints_stateful_fid {
                    let parent_fid = if let Some(parent) = parent {
                        if parent.acquire_fid(profile.max_stateful_fids) {
                            true
                        } else {
                            cancel_iops_pair(
                                Some(parent),
                                child,
                                parent_charge,
                                &receipt,
                                now_ns,
                            );
                            return Err(QuotaRejectReason::StatefulFidLimitExceeded);
                        }
                    } else {
                        false
                    };
                    if !child.acquire_fid(profile.max_stateful_fids) {
                        if parent_fid {
                            if let Some(parent) = parent {
                                parent.release_fid();
                            }
                        }
                        cancel_iops_pair(parent, child, parent_charge, &receipt, now_ns);
                        return Err(QuotaRejectReason::StatefulFidLimitExceeded);
                    }
                    receipt.fid_token = Some(FidToken { key, owner_key, anon_parent: parent_fid });
                }
                Ok((decision, receipt))
            }
        }
    }

    fn record_throttle_for(&self, identity: &VerifiedIdentity, now_ms: u64) {
        if identity.validate().is_err() {
            return;
        }
        if identity.is_anonymous() {
            let _guard = self.anon_parent.lock_slot();
            self.anon_parent.record_throttle(now_ms);
            return;
        }
        let Some(key) = identity.meter_key() else { return; };
        let _ = self.with_existing(key, |slot| slot.record_throttle(now_ms));
    }

    pub fn commit_charge(&self, receipt: ChargeReceipt) -> Option<FidToken> {
        receipt.fid_token
    }

    /// Cancels reserved byte/IOPS debt and releases any minted FID.
    pub fn rollback_charge(&self, receipt: ChargeReceipt, now_ns: u64) {
        if receipt.key == MeterKey::Empty {
            return;
        }
        if receipt.anon {
            let _guard = self.anon_parent.lock_slot();
            if receipt.parent_byte_delta_ns != 0 {
                self.anon_parent
                    .byte_meter
                    .cancel_committed(now_ns, receipt.parent_byte_delta_ns);
            }
            if receipt.parent_iops_delta_ns != 0 {
                self.anon_parent
                    .iops_meter
                    .cancel_committed(now_ns, receipt.parent_iops_delta_ns);
            }
            let _ = self.with_existing(receipt.key, |slot| {
                if receipt.byte_delta_ns != 0 {
                    slot.byte_meter.cancel_committed(now_ns, receipt.byte_delta_ns);
                }
                if receipt.iops_delta_ns != 0 {
                    slot.iops_meter.cancel_committed(now_ns, receipt.iops_delta_ns);
                }
                if receipt.fid_token.is_some() {
                    slot.release_fid();
                }
            });
            if receipt.fid_token.is_some() {
                self.anon_parent.release_fid();
            }
        } else {
            let _ = self.with_existing(receipt.key, |slot| {
                if receipt.byte_delta_ns != 0 {
                    slot.byte_meter.cancel_committed(now_ns, receipt.byte_delta_ns);
                }
                if receipt.iops_delta_ns != 0 {
                    slot.iops_meter.cancel_committed(now_ns, receipt.iops_delta_ns);
                }
                if receipt.fid_token.is_some() {
                    slot.release_fid();
                }
            });
        }
    }

    pub fn release_fid(&self, token: FidToken) {
        if token.anon_parent {
            let _guard = self.anon_parent.lock_slot();
            self.anon_parent.release_fid();
            let _ = self.with_existing(token.key, |slot| slot.release_fid());
        } else {
            let _ = self.with_existing(token.key, |slot| slot.release_fid());
        }
    }

    /// Reconciles a short read by refunding the unused reserved byte debt
    /// exactly once; returns the updated receipt (FID token preserved).
    pub fn reconcile_short_read(
        &self,
        mut receipt: ChargeReceipt,
        now_ns: u64,
        actual_bytes: u32,
    ) -> ChargeReceipt {
        if actual_bytes >= receipt.charged_bytes || receipt.charged_bytes == 0 {
            return receipt;
        }
        let actual = actual_bytes as u64;
        let rate = receipt.effective_byte_rate;
        let new_slot_delta = gcra_increment_ns(actual, rate);
        let new_parent_delta = gcra_increment_ns(actual, rate);
        let refund_slot = receipt.byte_delta_ns.saturating_sub(new_slot_delta);
        let refund_parent = receipt.parent_byte_delta_ns.saturating_sub(new_parent_delta);
        if receipt.anon {
            let _guard = self.anon_parent.lock_slot();
            if refund_parent != 0 {
                self.anon_parent.byte_meter.cancel_committed(now_ns, refund_parent);
            }
            let _ = self.with_existing(receipt.key, |slot| {
                if refund_slot != 0 {
                    slot.byte_meter.cancel_committed(now_ns, refund_slot);
                }
            });
            receipt.parent_byte_delta_ns = new_parent_delta.min(receipt.parent_byte_delta_ns);
        } else if refund_slot != 0 {
            let _ = self.with_existing(receipt.key, |slot| {
                slot.byte_meter.cancel_committed(now_ns, refund_slot);
            });
        }
        receipt.byte_delta_ns = new_slot_delta.min(receipt.byte_delta_ns);
        receipt.charged_bytes = actual_bytes;
        receipt
    }

    pub fn snapshot(
        &self,
        identity: &VerifiedIdentity,
        scales: &ClassFeedbackScales,
        now_ms: u64,
    ) -> Option<MeterSnapshot> {
        if identity.validate().is_err() {
            return None;
        }
        if identity.is_anonymous() {
            let _guard = self.anon_parent.lock_slot();
            return Some(self.anon_parent.snapshot_values(scales, now_ms));
        }
        let key = identity.meter_key()?;
        self.with_existing(key, |slot| slot.snapshot_values(scales, now_ms))
    }
}

impl Default for PrincipalMeterTable {
    fn default() -> Self {
        Self::new()
    }
}

fn effective_rates(profile: &QuotaProfile, scales: &ClassFeedbackScales) -> (u64, u64) {
    let byte_rate = scales.scale_rate(
        profile.sustained_bps,
        profile.qos_class,
        profile.is_elastic(),
    );
    let base_iops = if profile.max_iops == u32::MAX {
        u64::MAX
    } else {
        profile.max_iops as u64
    };
    let iops_rate = if base_iops == 0 || base_iops == u64::MAX || profile.qos_class <= 1 {
        base_iops
    } else {
        scales.scale_rate(base_iops, profile.qos_class, false)
    };
    (byte_rate, iops_rate)
}

fn reserve_and_commit(
    meter: &GcraMeter,
    now_ns: u64,
    cost: u64,
    rate: u64,
    burst: u64,
    max_pace_ns: u64,
) -> Result<(RateDecision, u64), ()> {
    let (decision, reservation) = meter.reserve(now_ns, cost, rate, burst, max_pace_ns);
    match decision {
        RateDecision::Throttle { .. } => Err(()),
        RateDecision::Allowed | RateDecision::Pace { .. } => {
            let delta = match reservation {
                Some(token) => {
                    let delta = token.delta_ns();
                    token.commit();
                    delta
                }
                None => 0,
            };
            Ok((decision, delta))
        }
    }
}

fn merge_decisions(a: RateDecision, b: RateDecision) -> RateDecision {
    match (a, b) {
        (RateDecision::Pace { wait_ns: w1 }, RateDecision::Pace { wait_ns: w2 }) => {
            RateDecision::Pace { wait_ns: w1.max(w2) }
        }
        (RateDecision::Pace { wait_ns }, _) => RateDecision::Pace { wait_ns },
        (_, RateDecision::Pace { wait_ns }) => RateDecision::Pace { wait_ns },
        _ => RateDecision::Allowed,
    }
}

fn cancel_iops_pair(
    parent: Option<&MeterSlot>,
    child: &MeterSlot,
    parent_charge: Option<(RateDecision, u64)>,
    receipt: &ChargeReceipt,
    now_ns: u64,
) {
    if let (Some(parent), Some((_, delta))) = (parent, parent_charge) {
        if delta != 0 {
            parent.iops_meter.cancel_committed(now_ns, delta);
        }
    }
    if receipt.iops_delta_ns != 0 {
        child.iops_meter.cancel_committed(now_ns, receipt.iops_delta_ns);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{AuthorityKey, Domain, IssuerId};
    use crypto::identity::KeyId;

    fn pin(domain: &str, issuer: [u8; 16]) -> RootPin {
        RootPin {
            domain: Domain::from_name(domain),
            key: AuthorityKey {
                issuer_id: IssuerId::new(issuer).unwrap(),
                kid: KeyId::new(7).unwrap(),
                ed25519_pub: [9; 32],
            },
        }
    }

    #[test]
    fn serving_authority_registry_shares_by_domain_and_issuer_and_bounds() {
        let a = pin("domain-a", [1; 16]);
        let a2 = pin("domain-a", [1; 16]);
        let b = pin("domain-a", [2; 16]);
        let c = pin("domain-b", [1; 16]);
        let ta = registry_table_for(&a);
        assert!(Arc::ptr_eq(&ta, &registry_table_for(&a2)), "same authority shares one table");
        let tb = registry_table_for(&b);
        let tc = registry_table_for(&c);
        assert!(!Arc::ptr_eq(&ta, &tb), "issuer separation");
        assert!(!Arc::ptr_eq(&ta, &tc), "domain separation");
        assert!(!Arc::ptr_eq(&tb, &tc));

        let identity = VerifiedIdentity::domain_member(
            0,
            crypto::identity::Uid::new(1001).unwrap(),
            crypto::identity::Uid::new(1001).unwrap(),
            7,
        );
        let profile = QuotaProfile {
            sustained_bps: 1_000_000,
            burst_bytes: 100_000,
            max_iops: 100,
            max_stateful_fids: 4,
            qos_class: 1,
            flags: 0,
        };
        let scales = ClassFeedbackScales::nominal();
        let verdict = ta.charge_request(
            &identity,
            &profile,
            Some(QuotaProfileId::UNLIMITED),
            &scales,
            RequestKind::Data { bytes: 128, is_bulk_stream_open: false },
            1_000_000,
            1,
            false,
            None,
        );
        assert!(matches!(verdict, QuotaVerdict::Allow { .. }));
        for port in [0u8, 1, 2, 3] {
            let key = ServingAuthorityKey::new([0xA0 + port; 16], [port; 16]);
            assert!(try_registry_table_for_key(key).is_some());
        }
        let mut filled = registry_authority_count();
        let mut i = 0u8;
        while filled < MAX_SERVING_AUTHORITIES {
            let key = ServingAuthorityKey::new([i.wrapping_add(0x90); 16], [i.wrapping_add(0x60); 16]);
            if try_registry_table_for_key(key).is_some() {
                filled = registry_authority_count();
            }
            i = i.wrapping_add(1);
            assert!(i != 0, "registry did not fill");
        }
        assert_eq!(registry_authority_count(), MAX_SERVING_AUTHORITIES);
        let overflow = ServingAuthorityKey::new([0xEE; 16], [0xEE; 16]);
        assert!(try_registry_table_for_key(overflow).is_none(), "bounded at 16");
        assert!(try_registry_table_for_key(ServingAuthorityKey::from_pin(&a)).is_some());
    }
}
