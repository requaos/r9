#![forbid(unsafe_code)]

//! Pure bounded RBAC quota meter core: fixed-capacity principal/domain slots,
//! one aggregate anonymous parent with bounded fairness children, stable debt
//! across policy/profile changes, byte/IOPS/FID receipts with rollback,
//! actual short-read reconciliation, and current-window shaping snapshots.
//!
//! No sleeping, no dynamic allocation, no raw transmutation. Deferred export
//! pacing is owned by the export integration layer and consumes these verdicts.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use core::sync::atomic::fence;

use ds::gcra::{
    ClassFeedbackScales, GcraMeter, RateDecision, gcra_increment_ns,
};
use r9_rbac::{ANON_UID, FEDERATED_UID_HIGH_BIT, QuotaProfile, QuotaProfileId};

pub const SHARD_COUNT: usize = 16;
pub const SLOTS_PER_SHARD: usize = 64;
pub const TOTAL_SLOTS: usize = SHARD_COUNT * SLOTS_PER_SHARD;
pub const MAX_ANON_CHILDREN: u32 = 32;
pub const MAX_SERVER_PACE_NS: u64 = 25_000_000;
pub const LOCAL_EXEC_MARGIN_NS: u64 = 5_000_000;
pub const SYSTEM_AUTH_TIER: u8 = 0xFF;

const KEY_KIND_SHIFT: u32 = 60;
const KIND_DOMAIN: u64 = 1;
const KIND_FEDERATED: u64 = 2;
const KIND_SYSTEM: u64 = 3;
const KIND_ANON_CHILD: u64 = 4;
const ANON_PARENT_KEY: u64 = 5u64 << KEY_KIND_SHIFT;

fn hash_shard(key: u64) -> (usize, usize) {
    let mut x = key ^ (key >> 33);
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    let shard = ((x >> 32) as usize) & (SHARD_COUNT - 1);
    let start = (x as usize) & (SLOTS_PER_SHARD - 1);
    (shard, start)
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
}

/// A verified session identity supplied by the authenticated transport/export
/// layer. Never constructed from unauthenticated names or a UID-only fallback.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VerifiedIdentity {
    pub provider_slot: u16,
    pub principal_uid: u32,
    pub mapped_local_uid: u32,
    pub auth_tier: u8,
    pub claims_mask: u64,
    pub policy_seq: u64,
    /// Connection-derived anonymous fairness bucket (masked to 32 children).
    pub anon_child_bucket: u32,
}

impl VerifiedIdentity {
    pub const fn domain_member(
        provider_slot: u16,
        principal_uid: u32,
        mapped_local_uid: u32,
        policy_seq: u64,
    ) -> Self {
        Self {
            provider_slot,
            principal_uid,
            mapped_local_uid,
            auth_tier: 2,
            claims_mask: 0,
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub const fn with_claims(mut self, claims_mask: u64) -> Self {
        self.claims_mask = claims_mask;
        self
    }

    pub const fn with_policy_seq(mut self, policy_seq: u64) -> Self {
        self.policy_seq = policy_seq;
        self
    }

    pub const fn federated(
        provider_slot: u16,
        principal_uid: u32,
        mapped_local_uid: u32,
        policy_seq: u64,
    ) -> Self {
        Self {
            provider_slot,
            principal_uid,
            mapped_local_uid,
            auth_tier: 1,
            claims_mask: 0,
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub const fn anonymous(child_bucket: u32, policy_seq: u64) -> Self {
        Self {
            provider_slot: 0,
            principal_uid: ANON_UID,
            mapped_local_uid: ANON_UID,
            auth_tier: 0,
            claims_mask: 0,
            policy_seq,
            anon_child_bucket: child_bucket & (MAX_ANON_CHILDREN - 1),
        }
    }

    pub const fn system_pool(policy_seq: u64) -> Self {
        Self {
            provider_slot: 0,
            principal_uid: 0,
            mapped_local_uid: 0,
            auth_tier: SYSTEM_AUTH_TIER,
            claims_mask: 0,
            policy_seq,
            anon_child_bucket: 0,
        }
    }

    pub fn validate(&self) -> Result<(), QuotaRejectReason> {
        match self.auth_tier {
            0 => {
                if self.principal_uid == ANON_UID && self.mapped_local_uid == ANON_UID
                    && self.provider_slot == 0
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            1 => {
                let valid_uid = self.principal_uid >= FEDERATED_UID_HIGH_BIT
                    && self.principal_uid != ANON_UID;
                let valid_mapped = self.mapped_local_uid >= FEDERATED_UID_HIGH_BIT
                    && self.mapped_local_uid != ANON_UID;
                if valid_uid && valid_mapped {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            2 => {
                if self.principal_uid < FEDERATED_UID_HIGH_BIT
                    && self.mapped_local_uid < FEDERATED_UID_HIGH_BIT
                    && self.mapped_local_uid != ANON_UID
                {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            SYSTEM_AUTH_TIER => {
                if self.principal_uid == 0 && self.mapped_local_uid == 0 && self.provider_slot == 0 {
                    Ok(())
                } else {
                    Err(QuotaRejectReason::InvalidIdentity)
                }
            }
            _ => Err(QuotaRejectReason::InvalidIdentity),
        }
    }

    pub const fn is_anonymous(&self) -> bool {
        self.auth_tier == 0 && self.principal_uid == ANON_UID
    }

    fn owner_key(&self) -> u64 {
        match self.auth_tier {
            0 => (KIND_ANON_CHILD << KEY_KIND_SHIFT)
                | (self.anon_child_bucket as u64 & (MAX_ANON_CHILDREN as u64 - 1)),
            1 => {
                (KIND_FEDERATED << KEY_KIND_SHIFT)
                    | ((self.provider_slot as u64) << 32)
                    | (self.principal_uid as u64)
            }
            2 => {
                (KIND_DOMAIN << KEY_KIND_SHIFT)
                    | ((self.provider_slot as u64) << 32)
                    | (self.principal_uid as u64)
            }
            SYSTEM_AUTH_TIER => {
                (KIND_SYSTEM << KEY_KIND_SHIFT)
                    | ((self.provider_slot as u64) << 32)
                    | (self.principal_uid as u64)
            }
            _ => 0,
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
    owner_key: u64,
    anon_parent: bool,
}

impl FidToken {
    pub const fn owner_key(self) -> u64 {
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
    slot_key: u64,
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
            slot_key: 0,
            anon: false,
        }
    }

    pub const fn charged_bytes(&self) -> u32 {
        self.charged_bytes
    }

    pub const fn byte_delta_ns(&self) -> u64 {
        self.byte_delta_ns
    }

    pub const fn fid_token(&self) -> Option<FidToken> {
        self.fid_token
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
    pub quota_id: u16,
    pub last_activity_ms: u64,
}

#[repr(align(64))]
pub struct MeterSlot {
    lock: AtomicU32,
    owner_key: AtomicU64,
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
            owner_key: AtomicU64::new(0),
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

    const fn with_owner(owner_key: u64) -> Self {
        Self {
            lock: AtomicU32::new(0),
            owner_key: AtomicU64::new(owner_key),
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

    fn prepare_rates(&self, quota_id: u16, byte_rate: u64, iops_rate: u64, now_ns: u64) {
        let old_byte = self.last_byte_rate.load(Ordering::Relaxed);
        if old_byte != 0 && old_byte != byte_rate {
            self.byte_meter.rebase_debt(now_ns, old_byte, byte_rate);
        }
        let old_iops = decode_iops_rate(self.last_iops_rate.load(Ordering::Relaxed));
        if old_iops != 0 && old_iops != iops_rate {
            self.iops_meter.rebase_debt(now_ns, old_iops, iops_rate);
        }
        self.last_byte_rate.store(byte_rate, Ordering::Relaxed);
        self.last_iops_rate.store(encode_iops_rate(iops_rate), Ordering::Relaxed);
        self.quota_id.store(quota_id as u32, Ordering::Relaxed);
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
            quota_id: self.quota_id.load(Ordering::Relaxed) as u16,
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
            anon_parent: MeterSlot::with_owner(ANON_PARENT_KEY),
        }
    }

    fn shard(&self, shard_idx: usize) -> &[MeterSlot] {
        let base = shard_idx * SLOTS_PER_SHARD;
        &self.shards[base..base + SLOTS_PER_SHARD]
    }

    fn with_existing<R>(
        &self,
        key: u64,
        f: impl FnOnce(&MeterSlot) -> R,
    ) -> Option<R> {
        let (shard_idx, start) = hash_shard(key);
        let shard = self.shard(shard_idx);
        for offset in 0..SLOTS_PER_SHARD {
            let slot = &shard[(start + offset) & (SLOTS_PER_SHARD - 1)];
            let _guard = slot.lock_slot();
            if slot.owner_key.load(Ordering::Relaxed) == key {
                return Some(f(slot));
            }
        }
        None
    }

    fn with_slot_or_claim<R>(
        &self,
        key: u64,
        now_ns: u64,
        now_ms: u64,
        mut f: impl FnMut(&MeterSlot) -> R,
    ) -> Result<R, QuotaRejectReason> {
        for attempt in 0..2 {
            let (shard_idx, start) = hash_shard(key);
            let shard = self.shard(shard_idx);
            for offset in 0..SLOTS_PER_SHARD {
                let slot = &shard[(start + offset) & (SLOTS_PER_SHARD - 1)];
                let _guard = slot.lock_slot();
                let owner = slot.owner_key.load(Ordering::Relaxed);
                if owner == key {
                    return Ok(f(slot));
                }
                if owner == 0 {
                    slot.clear_metadata(now_ms);
                    let _ = slot.byte_meter.reset_if_idle(now_ns);
                    let _ = slot.iops_meter.reset_if_idle(now_ns);
                    slot.owner_key.store(key, Ordering::Release);
                    return Ok(f(slot));
                }
            }
            if attempt == 0 {
                self.reclaim_idle(now_ns, now_ms);
            }
        }
        Err(QuotaRejectReason::TableFull)
    }

    fn with_anon_slots<R>(
        &self,
        child_key: u64,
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
            if slot.owner_key.load(Ordering::Relaxed) == 0 {
                continue;
            }
            if slot.open_fids.load(Ordering::Relaxed) != 0 {
                continue;
            }
            if slot.byte_meter.reset_if_idle(now_ns)
                && slot.iops_meter.reset_if_idle(now_ns)
            {
                slot.owner_key.store(0, Ordering::Release);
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
            if slot.owner_key.load(Ordering::Relaxed) != 0 {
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
        quota_id: QuotaProfileId,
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
        if let RequestKind::Data { is_bulk_stream_open: true, .. } = kind {
            if scales.heavy_congestion && profile.deny_bulk_on_congestion() {
                self.record_throttle_for(identity, now_ms);
                return QuotaVerdict::Reject {
                    reason: QuotaRejectReason::BulkDeniedOnCongestion,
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
        let max_pace_ns = if profile.is_hard_reject() || soft_mount {
            0
        } else if let Some(remaining) = deadline_ns {
            remaining.saturating_sub(LOCAL_EXEC_MARGIN_NS).min(MAX_SERVER_PACE_NS)
        } else {
            MAX_SERVER_PACE_NS
        };
        let (byte_rate, iops_rate) = effective_rates(profile, scales);
        let quota_raw = quota_id.raw();
        let owner_key = identity.owner_key();
        if owner_key == 0 {
            return QuotaVerdict::Reject { reason: QuotaRejectReason::InvalidIdentity };
        }
        let anon = identity.is_anonymous();
        let result = if anon {
            self.with_anon_slots(
                owner_key,
                now_ns,
                now_ms,
                |parent, child| {
                    self.charge_on_pair(
                        Some(parent),
                        child,
                        profile,
                        quota_raw,
                        byte_rate,
                        iops_rate,
                        kind,
                        now_ns,
                        now_ms,
                        max_pace_ns,
                        owner_key,
                    )
                },
            )
        } else {
            self.with_slot_or_claim(owner_key, now_ns, now_ms, |slot| {
                self.charge_on_pair(
                    None,
                    slot,
                    profile,
                    quota_raw,
                    byte_rate,
                    iops_rate,
                    kind,
                    now_ns,
                    now_ms,
                    max_pace_ns,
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
        quota_id: u16,
        byte_rate: u64,
        iops_rate: u64,
        kind: RequestKind,
        now_ns: u64,
        now_ms: u64,
        max_pace_ns: u64,
        owner_key: u64,
    ) -> Result<(RateDecision, ChargeReceipt), QuotaRejectReason> {
        if let Some(parent) = parent {
            parent.prepare_rates(quota_id, byte_rate, iops_rate, now_ns);
            parent.last_activity_ms.store(now_ms, Ordering::Relaxed);
        }
        child.prepare_rates(quota_id, byte_rate, iops_rate, now_ns);
        child.last_activity_ms.store(now_ms, Ordering::Relaxed);
        let mut receipt = ChargeReceipt::zero();
        receipt.slot_key = owner_key;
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
                    receipt.fid_token = Some(FidToken { owner_key, anon_parent: parent_fid });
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
        let key = identity.owner_key();
        let _ = self.with_existing(key, |slot| slot.record_throttle(now_ms));
    }

    pub fn commit_charge(&self, receipt: ChargeReceipt) -> Option<FidToken> {
        receipt.fid_token
    }

    /// Cancels reserved byte/IOPS debt and releases any minted FID.
    pub fn rollback_charge(&self, receipt: ChargeReceipt, now_ns: u64) {
        if receipt.slot_key == 0 {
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
            let _ = self.with_existing(receipt.slot_key, |slot| {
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
            let _ = self.with_existing(receipt.slot_key, |slot| {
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
            let _ = self.with_existing(token.owner_key, |slot| slot.release_fid());
        } else {
            let _ = self.with_existing(token.owner_key, |slot| slot.release_fid());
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
            let _ = self.with_existing(receipt.slot_key, |slot| {
                if refund_slot != 0 {
                    slot.byte_meter.cancel_committed(now_ns, refund_slot);
                }
            });
            receipt.parent_byte_delta_ns = new_parent_delta.min(receipt.parent_byte_delta_ns);
        } else if refund_slot != 0 {
            let _ = self.with_existing(receipt.slot_key, |slot| {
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
        let key = identity.owner_key();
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
