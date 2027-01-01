//! Serving-node domain quota client seam (plan 06-20).
//!
//! One client per serving authority owns the shared local allowance view,
//! durable checkpoint adapter, open-FID count, anonymous child allocation
//! and checkpoint liability recovery.  Local charges never call the domain
//! service; acquire/renew/return are explicit transport operations outside
//! the local lock.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use r9_domstate::client::{
    CheckpointStore, LocalCheckpoint, LocalQuotaClient, ServiceTransport,
    DEFAULT_CHECKPOINT_BYTES, DEFAULT_CHECKPOINT_OPS,
};
pub use r9_domstate::record::Owner;
use r9_domstate::record::{
    Id, LeaseRecord, LeaseState, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
    ZERO_ID,
};
use r9_domstate::{Error as DomError, Result as DomResult};

use venti::blockdev::{BlockDevice, DevError, DurabilityCapability, DurableBlockDevice, require_durable};
use crate::swap_blk::{SwapBlkError, SwapBlockDev};
use crate::mcslock::{Lock, LockNode};

pub const CHECKPOINT_LEN: usize = 192;
pub const CHECKPOINT_OFFSET: u64 = 0;
pub const MAX_ANONYMOUS_CHILDREN: u8 = 32;

fn map_dev(_: DevError) -> DomError {
    DomError::new("domain quota: checkpoint device error")
}

/// Durable checkpoint store over a `/S`-style block device (write + barrier).
pub struct BlockCheckpointStore<D: DurableBlockDevice> {
    dev: D,
}

impl<D: DurableBlockDevice> BlockCheckpointStore<D> {
    pub fn new(dev: D) -> DomResult<Self> {
        require_durable(&dev)
            .map_err(|_| DomError::new("domain quota: volatile checkpoint device refused"))?;
        if dev.size() < CHECKPOINT_LEN as u64 {
            return Err(DomError::new("domain quota: checkpoint device too small"));
        }
        Ok(Self { dev })
    }

    pub fn into_dev(self) -> D {
        self.dev
    }
}

impl<D: DurableBlockDevice> CheckpointStore for BlockCheckpointStore<D> {
    fn load(&mut self) -> DomResult<Option<Vec<u8>>> {
        let mut raw = vec![0u8; CHECKPOINT_LEN];
        self.dev.read_at(CHECKPOINT_OFFSET, &mut raw).map_err(map_dev)?;
        if raw.iter().all(|&b| b == 0) {
            Ok(None)
        } else {
            Ok(Some(raw))
        }
    }

    fn store(&mut self, bytes: &[u8]) -> DomResult<()> {
        if bytes.len() != CHECKPOINT_LEN {
            return Err(DomError::new("domain quota: checkpoint record length"));
        }
        self.dev.write_at(CHECKPOINT_OFFSET, bytes).map_err(map_dev)
    }

    fn flush(&mut self) -> DomResult<()> {
        DurableBlockDevice::flush(&mut self.dev).map_err(map_dev)
    }
}

/// `SwapBlockDev` (`#S` raw partition) adapter for the 192-byte checkpoint
/// record.  The partition is accessed one 4 KiB block at a time; all
/// durability barriers delegate to the device's explicit flush.
pub struct SwapCheckpointDev {
    dev: alloc::sync::Arc<dyn SwapBlockDev>,
}

impl SwapCheckpointDev {
    pub fn new(dev: alloc::sync::Arc<dyn SwapBlockDev>) -> Self {
        Self { dev }
    }

    fn block(&self, index: u64, buf: &mut [u8; 4096]) -> Result<(), DevError> {
        self.dev.read_block(index, buf).map_err(|_| DevError::Io)
    }
}

impl BlockDevice for SwapCheckpointDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        if buf.is_empty() {
            return Ok(());
        }
        let mut block = [0u8; 4096];
        let mut done = 0usize;
        while done < buf.len() {
            let abs = offset.saturating_add(done as u64);
            let index = abs / 4096;
            if index >= self.dev.total_blocks() {
                return Err(DevError::OutOfRange);
            }
            self.block(index, &mut block)?;
            let in_block = (abs % 4096) as usize;
            let n = (4096 - in_block).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&block[in_block..in_block + n]);
            done += n;
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        if buf.is_empty() {
            return Ok(());
        }
        let mut block = [0u8; 4096];
        let mut done = 0usize;
        while done < buf.len() {
            let abs = offset.saturating_add(done as u64);
            let index = abs / 4096;
            if index >= self.dev.total_blocks() {
                return Err(DevError::OutOfRange);
            }
            let in_block = (abs % 4096) as usize;
            let n = (4096 - in_block).min(buf.len() - done);
            if in_block != 0 || n != 4096 {
                self.block(index, &mut block)?;
            }
            block[in_block..in_block + n].copy_from_slice(&buf[done..done + n]);
            self.dev.write_block(index, &block).map_err(|_| DevError::Io)?;
            done += n;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.dev.flush().map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.dev.total_blocks().saturating_mul(4096)
    }
}

impl DurableBlockDevice for SwapCheckpointDev {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::FlushFua
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.dev.flush().map_err(|e| match e {
            SwapBlkError::Unsupported => DevError::Unsupported,
            _ => DevError::Io,
        })
    }
}

/// The kind of local request admitted against the domain allowance.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AllowanceRequest {
    Control,
    Data { bytes: u64, ops: u64 },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AllowanceReservation {
    pub token: u64,
    pub owner: Owner,
    pub lease_id: Id,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub bytes: u64,
    pub ops: u64,
    pub anonymous_parent: bool,
}

#[derive(Clone, Debug)]
struct ReservationEntry {
    reservation: AllowanceReservation,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FidToken {
    token: u64,
    owner: Owner,
}

impl FidToken {
    pub const fn owner(self) -> Owner {
        self.owner
    }
    pub const fn raw(self) -> u64 {
        self.token
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LeaseView {
    pub lease_id: Id,
    pub owner: Owner,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    pub state: LeaseState,
    pub byte_remaining: u64,
    pub op_remaining: u64,
    pub fid_headroom: u64,
    pub open_fids: u64,
    pub expiry_unix_ms: u64,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub max_further_bytes: u64,
    pub max_further_ops: u64,
    pub spent_bytes: u64,
    pub spent_ops: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseRuntimeView {
    pub owner: Owner,
    pub lease_id: Id,
    pub issue_unix_ms: u64,
    pub expiry_unix_ms: u64,
    pub byte_remaining: u64,
    pub op_remaining: u64,
    pub fid_headroom: u64,
    pub state: LeaseState,
    pub policy_seq: u64,
    pub meter_generation: u64,
}

struct LocalLease {
    lease_id: Id,
    owner: Owner,
    serving_node_id: Id,
    node_incarnation: u64,
    policy_seq: u64,
    meter_generation: u64,
    issue_unix_ms: u64,
    expiry_unix_ms: u64,
    state: LeaseState,
    byte_remaining: u64,
    op_remaining: u64,
    fid_headroom: u64,
    max_further_bytes: u64,
    max_further_ops: u64,
    spent_bytes: u64,
    spent_ops: u64,
    liability_charged: bool,
    restored_generation: u64,
}

impl LocalLease {
    fn from_record(record: &LeaseRecord) -> Self {
        Self {
            lease_id: record.lease_id,
            owner: record.owner,
            serving_node_id: record.serving_node_id,
            node_incarnation: record.node_incarnation,
            policy_seq: record.policy_seq,
            meter_generation: record.meter_generation,
            issue_unix_ms: record.issue_unix_ms,
            expiry_unix_ms: record.expiry_unix_ms,
            state: record.state,
            byte_remaining: record.byte_headroom_grant,
            op_remaining: record.op_headroom_grant,
            fid_headroom: record.fid_headroom_grant,
            max_further_bytes: 0,
            max_further_ops: 0,
            spent_bytes: 0,
            spent_ops: 0,
            liability_charged: false,
            restored_generation: 0,
        }
    }

}

struct AllowanceState {
    leases: BTreeMap<(Owner, Id), LocalLease>,
    leases_by_id: BTreeMap<Id, (Owner, Id)>,
    open_fids: BTreeMap<Owner, u64>,
    fid_tokens: BTreeMap<u64, (Owner, Id, bool)>,
    next_fid_token: u64,
    anon_children: [bool; MAX_ANONYMOUS_CHILDREN as usize],
    anon_sessions: BTreeMap<Id, u8>,
    anon_parent_bytes: u64,
    anon_parent_ops: u64,
    anon_parent_limit_bytes: u64,
    anon_parent_limit_ops: u64,
    policy_seq: u64,
    meter_generation: u64,
    reservations: BTreeMap<u64, ReservationEntry>,
    next_reservation: u64,
    demands: BTreeMap<Owner, u64>,
    recovery_hold: BTreeMap<Owner, (u64, u64)>,
    checkpoint_generation: u64,
}

impl AllowanceState {
    fn new() -> Self {
        Self {
            leases: BTreeMap::new(),
            leases_by_id: BTreeMap::new(),
            open_fids: BTreeMap::new(),
            fid_tokens: BTreeMap::new(),
            next_fid_token: 1,
            anon_children: [false; MAX_ANONYMOUS_CHILDREN as usize],
            anon_sessions: BTreeMap::new(),
            anon_parent_bytes: 0,
            anon_parent_ops: 0,
            anon_parent_limit_bytes: u64::MAX,
            anon_parent_limit_ops: u64::MAX,
            policy_seq: 0,
            meter_generation: 0,
            reservations: BTreeMap::new(),
            next_reservation: 1,
            demands: BTreeMap::new(),
            recovery_hold: BTreeMap::new(),
            checkpoint_generation: 0,
        }
    }

    fn active_lease(&mut self, owner: Owner, node: Id, now_ms: u64) -> Option<&mut LocalLease> {
        let lease = self.leases.values_mut().find(|lease| {
            lease.owner == owner
                && lease.serving_node_id == node
                && !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked)
        })?;
        if now_ms >= lease.expiry_unix_ms {
            lease.state = LeaseState::Expired;
            lease.byte_remaining = 0;
            lease.op_remaining = 0;
            lease.fid_headroom = 0;
            return None;
        }
        Some(lease)
    }
}

/// Per-authority shared local allowance client.
pub struct DomainQuotaClient {
    pub authority: Id,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    local: LocalQuotaClient,
    state: Lock<AllowanceState>,
}

impl DomainQuotaClient {
    pub fn new(authority: Id) -> Self {
        Self::with_node(authority, [0xA1; 16], 1)
    }

    pub fn with_local(authority: Id, local: LocalQuotaClient) -> Self {
        Self::with_node_and_local(authority, [0xA1; 16], 1, local)
    }

    pub fn with_node(authority: Id, serving_node_id: Id, node_incarnation: u64) -> Self {
        Self::with_node_and_local(authority, serving_node_id, node_incarnation, LocalQuotaClient::new())
    }

    pub fn with_node_and_local(
        authority: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        local: LocalQuotaClient,
    ) -> Self {
        Self {
            authority,
            serving_node_id,
            node_incarnation,
            local,
            state: Lock::new("domain-quota-allowance", AllowanceState::new()),
        }
    }

    pub fn serving_node_id(&self) -> Id {
        self.serving_node_id
    }

    pub fn node_incarnation(&self) -> u64 {
        self.node_incarnation
    }

    /// Install a committed service lease; the whole grant is reserved locally.
    pub fn install_lease(&self, record: &LeaseRecord) -> DomResult<()> {
        if record.serving_node_id != self.serving_node_id {
            return Err(DomError::new("domain quota: lease serving node mismatch"));
        }
        if record.node_incarnation != self.node_incarnation {
            return Err(DomError::new("domain quota: lease incarnation mismatch"));
        }
        if record.lease_id == ZERO_ID {
            return Err(DomError::new("domain quota: zero lease id"));
        }
        record.owner.validate()?;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let node_id = self.serving_node_id;
        if let Some(existing) = state.leases_by_id.get(&record.lease_id).copied() {
            let existing_lease = state.leases.get(&existing).ok_or(
                DomError::new("domain quota: lease index corrupt"),
            )?;
            if existing_lease.owner == record.owner
                && existing_lease.serving_node_id == record.serving_node_id
                && existing_lease.node_incarnation == record.node_incarnation
            {
                if matches!(existing_lease.state, LeaseState::Expired | LeaseState::Revoked) {
                    return Err(DomError::new("domain quota: lease terminal"));
                }
                return Ok(());
            }
            return Err(DomError::new("domain quota: lease id conflict"));
        }
        if let Some(existing) = state.leases.values().find(|lease| {
            lease.owner == record.owner
                && lease.serving_node_id == node_id
                && !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked)
        }) {
            if existing.node_incarnation != record.node_incarnation {
                return Err(DomError::new("domain quota: outstanding lease on old incarnation"));
            }
            return Err(DomError::new("domain quota: owner already has outstanding lease"));
        }
        let mut lease = LocalLease::from_record(record);
        if let Some((hold_bytes, hold_ops)) = state.recovery_hold.remove(&lease.owner) {
            lease.byte_remaining = lease.byte_remaining.saturating_sub(hold_bytes);
            lease.op_remaining = lease.op_remaining.saturating_sub(hold_ops);
        }
        state.policy_seq = state.policy_seq.max(lease.policy_seq);
        state.meter_generation = state.meter_generation.max(lease.meter_generation);
        state.leases_by_id.insert(lease.lease_id, (lease.owner, lease.serving_node_id));
        state.leases.insert((lease.owner, lease.serving_node_id), lease);
        Ok(())
    }

    /// Apply a committed lease from an acquire/renew service reply.
    pub fn apply_lease_reply(&self, reply: &ServiceReply) -> DomResult<()> {
        if reply.status != ReplyStatus::Ok {
            return Err(DomError::new("domain quota: service refused lease"));
        }
        let record = LeaseRecord::decode(&reply.payload)?;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if let Some(existing) = state.leases_by_id.get(&record.lease_id).copied() {
            let owner = record.owner;
            let (hold_bytes, hold_ops) = state.recovery_hold.remove(&owner).unwrap_or((0, 0));
            let lease = state.leases.get_mut(&existing).ok_or(
                DomError::new("domain quota: lease index corrupt"),
            )?;
            if lease.owner != record.owner
                || lease.serving_node_id != record.serving_node_id
                || lease.node_incarnation != record.node_incarnation
            {
                return Err(DomError::new("domain quota: lease renewal identity mismatch"));
            }
            lease.policy_seq = record.policy_seq;
            lease.meter_generation = record.meter_generation;
            lease.issue_unix_ms = record.issue_unix_ms;
            lease.expiry_unix_ms = record.expiry_unix_ms;
            lease.state = record.state;
            lease.byte_remaining = record.byte_headroom_grant.saturating_sub(hold_bytes);
            lease.op_remaining = record.op_headroom_grant.saturating_sub(hold_ops);
            lease.fid_headroom = record.fid_headroom_grant;
            let policy = lease.policy_seq;
            let meter = lease.meter_generation;
            state.policy_seq = state.policy_seq.max(policy);
            state.meter_generation = state.meter_generation.max(meter);
            return Ok(());
        }
        drop(state);
        self.install_lease(&record)
    }

    /// Reserve local allowance against the active lease (and anonymous parent
    /// budget when `owner.kind == 0`).  The reservation is settled exactly
    /// once by commit, cancel, or reconcile; no service call or lock-held I/O.
    pub fn reserve_allowance(
        &self,
        owner: Owner,
        request: AllowanceRequest,
        now_ms: u64,
    ) -> DomResult<AllowanceReservation> {
        let AllowanceRequest::Data { bytes, ops } = request else {
            return Err(DomError::new("domain quota: control needs no reservation"));
        };
        owner.validate()?;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let anonymous_parent = owner.kind == 0;
        if anonymous_parent
            && (state.anon_parent_bytes.saturating_add(bytes) > state.anon_parent_limit_bytes
                || state.anon_parent_ops.saturating_add(ops) > state.anon_parent_limit_ops)
        {
            state.demands.insert(owner, now_ms);
            return Err(DomError::new("domain quota: anonymous parent allowance exhausted"));
        }
        let node_id = self.serving_node_id;
        let (lease_id, serving_node_id, node_incarnation, policy_seq, meter_generation) = {
            let lease = match state.active_lease(owner, node_id, now_ms) {
                Some(lease) => lease,
                None => {
                    state.demands.insert(owner, now_ms);
                    return Err(DomError::new("domain quota: allowance expired or absent"));
                }
            };
            if bytes > lease.byte_remaining || ops > lease.op_remaining {
                state.demands.insert(owner, now_ms);
                return Err(DomError::new("domain quota: allowance exhausted"));
            }
            lease.byte_remaining -= bytes;
            lease.op_remaining -= ops;
            (
                lease.lease_id,
                lease.serving_node_id,
                lease.node_incarnation,
                lease.policy_seq,
                lease.meter_generation,
            )
        };
        let token = state.next_reservation;
        state.next_reservation = state.next_reservation.saturating_add(1).max(1);
        let reservation = AllowanceReservation {
            token,
            owner,
            lease_id,
            serving_node_id,
            node_incarnation,
            policy_seq,
            meter_generation,
            bytes,
            ops,
            anonymous_parent,
        };
        if anonymous_parent {
            state.anon_parent_bytes = state.anon_parent_bytes.saturating_add(bytes);
            state.anon_parent_ops = state.anon_parent_ops.saturating_add(ops);
        }
        state.reservations.insert(token, ReservationEntry { reservation });
        Ok(reservation)
    }

    /// Commit a reservation, charging its bytes/ops to the lease's spent view.
    pub fn commit_reservation(&self, reservation: AllowanceReservation) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some(entry) = state.reservations.remove(&reservation.token) else {
            return Err(DomError::new("domain quota: reservation unknown or settled"));
        };
        if entry.reservation.owner != reservation.owner
            || entry.reservation.lease_id != reservation.lease_id
            || entry.reservation.bytes != reservation.bytes
            || entry.reservation.ops != reservation.ops
        {
            return Err(DomError::new("domain quota: reservation identity mismatch"));
        }
        if let Some(lease) = state
            .leases_by_id
            .get(&reservation.lease_id)
            .copied()
            .and_then(|key| state.leases.get_mut(&key))
            && lease.owner == reservation.owner
            && lease.serving_node_id == reservation.serving_node_id
        {
            lease.spent_bytes = lease.spent_bytes.saturating_add(reservation.bytes);
            lease.spent_ops = lease.spent_ops.saturating_add(reservation.ops);
        }
        Ok(())
    }

    /// Cancel an unsettled reservation, restoring unused allowance headroom.
    pub fn cancel_reservation(&self, reservation: AllowanceReservation) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some(entry) = state.reservations.remove(&reservation.token) else {
            return Err(DomError::new("domain quota: reservation unknown or settled"));
        };
        if entry.reservation.owner != reservation.owner
            || entry.reservation.lease_id != reservation.lease_id
            || entry.reservation.bytes != reservation.bytes
            || entry.reservation.ops != reservation.ops
        {
            return Err(DomError::new("domain quota: reservation identity mismatch"));
        }
        if reservation.anonymous_parent {
            state.anon_parent_bytes = state.anon_parent_bytes.saturating_sub(reservation.bytes);
            state.anon_parent_ops = state.anon_parent_ops.saturating_sub(reservation.ops);
        }
        if let Some(lease) = state
            .leases_by_id
            .get(&reservation.lease_id)
            .copied()
            .and_then(|key| state.leases.get_mut(&key))
            && !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked)
            && lease.owner == reservation.owner
        {
            lease.byte_remaining = lease.byte_remaining.saturating_add(reservation.bytes);
            lease.op_remaining = lease.op_remaining.saturating_add(reservation.ops);
        }
        Ok(())
    }

    /// Reconcile a reservation to actual byte/operation use exactly once
    /// before committing it.  Returns the difference refunded to the lease.
    pub fn reconcile_reservation(
        &self,
        reservation: AllowanceReservation,
        actual_bytes: u64,
        actual_ops: u64,
    ) -> DomResult<(u64, u64)> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some(entry) = state.reservations.get_mut(&reservation.token) else {
            return Err(DomError::new("domain quota: reservation unknown or settled"));
        };
        if entry.reservation.owner != reservation.owner
            || entry.reservation.lease_id != reservation.lease_id
            || entry.reservation.bytes != reservation.bytes
            || entry.reservation.ops != reservation.ops
        {
            return Err(DomError::new("domain quota: reservation identity mismatch"));
        }
        let bytes = actual_bytes.min(entry.reservation.bytes);
        let ops = actual_ops.min(entry.reservation.ops);
        let refund_bytes = entry.reservation.bytes - bytes;
        let refund_ops = entry.reservation.ops - ops;
        entry.reservation.bytes = bytes;
        entry.reservation.ops = ops;
        if reservation.anonymous_parent {
            state.anon_parent_bytes = state.anon_parent_bytes.saturating_sub(refund_bytes);
            state.anon_parent_ops = state.anon_parent_ops.saturating_sub(refund_ops);
        }
        if let Some(lease) = state
            .leases_by_id
            .get(&reservation.lease_id)
            .copied()
            .and_then(|key| state.leases.get_mut(&key))
            && !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked)
            && lease.owner == reservation.owner
        {
            lease.byte_remaining = lease.byte_remaining.saturating_add(refund_bytes);
            lease.op_remaining = lease.op_remaining.saturating_add(refund_ops);
        }
        Ok((refund_bytes, refund_ops))
    }

    /// Local data/control admission wrapper: data reserves and commits now.
    pub fn admit_allowance(
        &self,
        owner: Owner,
        request: AllowanceRequest,
        now_ms: u64,
    ) -> DomResult<()> {
        if let AllowanceRequest::Control = request {
            return Ok(());
        }
        let reservation = self.reserve_allowance(owner, request, now_ms)?;
        self.commit_reservation(reservation)
    }

    /// Local charge path (compatibility alias): never calls the service.
    pub fn charge(&self, owner: Owner, bytes: u64, ops: u64, now_ms: u64) -> DomResult<()> {
        self.admit_allowance(owner, AllowanceRequest::Data { bytes, ops }, now_ms)
    }

    /// Record that a local admission needs a service-backed allowance.
    pub fn note_demand(&self, owner: Owner, now_ms: u64) {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        state.demands.insert(owner, now_ms);
    }

    pub fn take_demands(&self) -> Vec<Owner> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let owners: Vec<Owner> = state.demands.keys().copied().collect();
        state.demands.clear();
        owners
    }

    pub fn lease_runtime(&self, owner: Owner, now_ms: u64) -> Option<LeaseRuntimeView> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let node_id = self.serving_node_id;
        let lease = state.active_lease(owner, node_id, now_ms)?;
        Some(LeaseRuntimeView {
            owner,
            lease_id: lease.lease_id,
            issue_unix_ms: lease.issue_unix_ms,
            expiry_unix_ms: lease.expiry_unix_ms,
            byte_remaining: lease.byte_remaining,
            op_remaining: lease.op_remaining,
            fid_headroom: lease.fid_headroom,
            state: lease.state,
            policy_seq: lease.policy_seq,
            meter_generation: lease.meter_generation,
        })
    }

    pub fn known_lease_id(&self, owner: Owner) -> Option<Id> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        state
            .leases
            .values()
            .find(|lease| {
                lease.owner == owner
                    && lease.serving_node_id == self.serving_node_id
                    && !matches!(lease.state, LeaseState::Revoked)
            })
            .map(|lease| lease.lease_id)
    }

    pub fn active_lease_views(&self, _now_ms: u64) -> Vec<LeaseRuntimeView> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        let node_id = self.serving_node_id;
        state
            .leases
            .values()
            .filter(|lease| lease.serving_node_id == node_id)
            .filter(|lease| !matches!(lease.state, LeaseState::Revoked))
            .map(|lease| LeaseRuntimeView {
                owner: lease.owner,
                lease_id: lease.lease_id,
                issue_unix_ms: lease.issue_unix_ms,
                expiry_unix_ms: lease.expiry_unix_ms,
                byte_remaining: lease.byte_remaining,
                op_remaining: lease.op_remaining,
                fid_headroom: lease.fid_headroom,
                state: lease.state,
                policy_seq: lease.policy_seq,
                meter_generation: lease.meter_generation,
            })
            .collect()
    }

    /// Shared-client checkpoint path: durable I/O runs outside the lock.
    #[allow(clippy::too_many_arguments)]
    pub fn checkpoint_lease_shared(
        &self,
        store: &mut dyn CheckpointStore,
        owner: Owner,
        detached_session_id: Id,
        required_journal_hwm: u64,
        backed_up_hwm: u64,
        local_journal_present: bool,
        now_ms: u64,
    ) -> DomResult<Vec<u8>> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let generation = state.checkpoint_generation.saturating_add(1);
        let lease = state
            .active_lease(owner, self.serving_node_id, now_ms)
            .ok_or(DomError::new("domain quota: no active lease to checkpoint"))?;
        let max_further_bytes = lease.byte_remaining.min(DEFAULT_CHECKPOINT_BYTES);
        let max_further_ops = lease.op_remaining.min(DEFAULT_CHECKPOINT_OPS);
        let cp = LocalCheckpoint::new(
            generation,
            lease.lease_id,
            lease.serving_node_id,
            lease.node_incarnation,
            lease.policy_seq,
            lease.meter_generation,
            lease.byte_remaining,
            lease.op_remaining,
            max_further_bytes,
            max_further_ops,
            lease.spent_bytes,
            lease.spent_ops,
            detached_session_id,
            required_journal_hwm,
            backed_up_hwm,
            local_journal_present,
        )?;
        let raw = cp.encode();
        drop(state);
        store.store(&raw)?;
        store.flush()?;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        state.checkpoint_generation = generation;
        if let Some(lease) = state
            .leases
            .values_mut()
            .find(|lease| lease.owner == owner && lease.serving_node_id == self.serving_node_id)
        {
            lease.max_further_bytes = max_further_bytes;
            lease.max_further_ops = max_further_ops;
        }
        Ok(raw)
    }

    /// Shared-client checkpoint restore.  The durable generation is checked
    /// before any credit is changed and the complete liability window is
    /// charged to the active lease.
    pub fn restore_checkpoint_shared(
        &self,
        store: &mut dyn CheckpointStore,
        snapshot: &[u8],
        now_ms: u64,
    ) -> DomResult<()> {
        let cp = LocalCheckpoint::decode(snapshot)?;
        if let Some(current_raw) = store.load()? {
            let current = LocalCheckpoint::decode(&current_raw)?;
            if cp.generation < current.generation {
                return Err(DomError::new("domain quota: stale checkpoint replay"));
            }
            if cp.lease_id != current.lease_id || cp.serving_node_id != current.serving_node_id {
                return Err(DomError::new("domain quota: checkpoint identity mismatch"));
            }
        }
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let lease = state
            .leases_by_id
            .get(&cp.lease_id)
            .copied()
            .and_then(|key| state.leases.get_mut(&key))
            .ok_or(DomError::new("domain quota: checkpoint lease unknown"))?;
        if cp.serving_node_id != self.serving_node_id
            || cp.node_incarnation != lease.node_incarnation
            || cp.generation <= lease.restored_generation
        {
            return Err(DomError::new("domain quota: stale checkpoint replay"));
        }
        lease.restored_generation = cp.generation;
        lease.byte_remaining = lease.byte_remaining.saturating_sub(cp.max_further_bytes);
        lease.op_remaining = lease.op_remaining.saturating_sub(cp.max_further_ops);
        lease.spent_bytes = lease.spent_bytes.saturating_add(cp.max_further_bytes);
        lease.spent_ops = lease.spent_ops.saturating_add(cp.max_further_ops);
        lease.max_further_bytes = 0;
        lease.max_further_ops = 0;
        lease.liability_charged = true;
        if now_ms >= lease.expiry_unix_ms {
            lease.state = LeaseState::Expired;
            lease.byte_remaining = 0;
            lease.op_remaining = 0;
            lease.fid_headroom = 0;
        }
        drop(state);
        let mut restored = cp;
        restored.generation = restored.generation.saturating_add(1);
        restored.spent_bytes = restored.spent_bytes.saturating_add(restored.max_further_bytes);
        restored.spent_ops = restored.spent_ops.saturating_add(restored.max_further_ops);
        restored.remaining_bytes =
            restored.remaining_bytes.saturating_sub(restored.max_further_bytes);
        restored.remaining_ops = restored.remaining_ops.saturating_sub(restored.max_further_ops);
        let raw = restored.encode();
        store.store(&raw)?;
        store.flush()?;
        Ok(())
    }

    /// Crash-restart recovery: install a synthetic expired lease from a durable
    /// checkpoint under the configured owner, charge the full liability window
    /// before any admission, and hold that liability against the next renewal.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_checkpoint_recovery(
        &self,
        store: &mut dyn CheckpointStore,
        owner: Owner,
        snapshot: &[u8],
    ) -> DomResult<()> {
        let cp = LocalCheckpoint::decode(snapshot)?;
        owner.validate()?;
        if cp.lease_id == ZERO_ID
            || cp.serving_node_id != self.serving_node_id
            || cp.node_incarnation != self.node_incarnation
        {
            return Err(DomError::new("domain quota: checkpoint recovery identity mismatch"));
        }
        if let Some(current_raw) = store.load()? {
            let current = LocalCheckpoint::decode(&current_raw)?;
            if cp.generation < current.generation {
                return Err(DomError::new("domain quota: stale checkpoint replay"));
            }
            if cp.lease_id != current.lease_id || cp.serving_node_id != current.serving_node_id {
                return Err(DomError::new("domain quota: checkpoint identity mismatch"));
            }
        }
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.leases_by_id.contains_key(&cp.lease_id) {
            return Err(DomError::new("domain quota: checkpoint lease already installed"));
        }
        let seed_bytes = cp.remaining_bytes.saturating_add(cp.spent_bytes);
        let seed_ops = cp.remaining_ops.saturating_add(cp.spent_ops);
        let lease = LocalLease {
            lease_id: cp.lease_id,
            owner,
            serving_node_id: cp.serving_node_id,
            node_incarnation: cp.node_incarnation,
            policy_seq: cp.policy_seq.max(1),
            meter_generation: cp.meter_generation.max(1),
            issue_unix_ms: 1,
            expiry_unix_ms: 1,
            state: LeaseState::Expired,
            byte_remaining: seed_bytes.saturating_sub(cp.max_further_bytes),
            op_remaining: seed_ops.saturating_sub(cp.max_further_ops),
            fid_headroom: 0,
            max_further_bytes: 0,
            max_further_ops: 0,
            spent_bytes: cp.spent_bytes.saturating_add(cp.max_further_bytes),
            spent_ops: cp.spent_ops.saturating_add(cp.max_further_ops),
            liability_charged: true,
            restored_generation: cp.generation,
        };
        state.recovery_hold.insert(owner, (cp.max_further_bytes, cp.max_further_ops));
        state.policy_seq = state.policy_seq.max(lease.policy_seq);
        state.meter_generation = state.meter_generation.max(lease.meter_generation);
        state.leases_by_id.insert(lease.lease_id, (owner, lease.serving_node_id));
        state.leases.insert((owner, lease.serving_node_id), lease);
        drop(state);
        let mut restored = cp;
        restored.generation = restored.generation.saturating_add(1);
        restored.remaining_bytes = restored.remaining_bytes.saturating_sub(restored.max_further_bytes);
        restored.remaining_ops = restored.remaining_ops.saturating_sub(restored.max_further_ops);
        restored.spent_bytes = restored.spent_bytes.saturating_add(restored.max_further_bytes);
        restored.spent_ops = restored.spent_ops.saturating_add(restored.max_further_ops);
        restored.max_further_bytes = 0;
        restored.max_further_ops = 0;
        let raw = restored.encode();
        store.store(&raw)?;
        store.flush()?;
        Ok(())
    }

    /// Compatibility local checkpoint admission (single lease).  Local
    /// allowance admission uses [`Self::admit_allowance`].
    pub fn admit(&mut self, bytes: u64, ops: u64) -> DomResult<()> {
        self.local.admit(bytes, ops)
    }

    pub fn lease_view(&self, owner: Owner, now_ms: u64) -> Option<LeaseView> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let view = {
            let lease = state.active_lease(owner, self.serving_node_id, now_ms)?;
            (
                lease.lease_id,
                lease.owner,
                lease.serving_node_id,
                lease.node_incarnation,
                lease.state,
                lease.byte_remaining,
                lease.op_remaining,
                lease.fid_headroom,
                lease.expiry_unix_ms,
                lease.policy_seq,
                lease.meter_generation,
                lease.max_further_bytes,
                lease.max_further_ops,
                lease.spent_bytes,
                lease.spent_ops,
            )
        };
        let open_fids = state.open_fids.get(&owner).copied().unwrap_or(0);
        Some(LeaseView {
            lease_id: view.0,
            owner: view.1,
            serving_node_id: view.2,
            node_incarnation: view.3,
            state: view.4,
            byte_remaining: view.5,
            op_remaining: view.6,
            fid_headroom: view.7,
            open_fids,
            expiry_unix_ms: view.8,
            policy_seq: view.9,
            meter_generation: view.10,
            max_further_bytes: view.11,
            max_further_ops: view.12,
            spent_bytes: view.13,
            spent_ops: view.14,
        })
    }

    /// Return unused grant locally after a committed return; used FIDs remain.
    pub fn return_lease_local(&self, lease_id: Id, owner: Owner, now_ms: u64) -> DomResult<()> {
        let _ = now_ms;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let key = state
            .leases_by_id
            .get(&lease_id)
            .copied()
            .ok_or(DomError::new("domain quota: lease not found"))?;
        let lease = state
            .leases
            .get_mut(&key)
            .ok_or(DomError::new("domain quota: lease index corrupt"))?;
        if lease.owner != owner || lease.serving_node_id != self.serving_node_id {
            return Err(DomError::new("domain quota: return identity mismatch"));
        }
        lease.state = LeaseState::Expired;
        lease.byte_remaining = 0;
        lease.op_remaining = 0;
        lease.fid_headroom = 0;
        Ok(())
    }

    /// Locally retire a lease the service reported terminal so the next
    /// demand acquires a fresh lease id; used open-FID slots are preserved.
    pub fn retire_lease_local(&self, lease_id: Id) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let key = state
            .leases_by_id
            .get(&lease_id)
            .copied()
            .ok_or(DomError::new("domain quota: lease not found"))?;
        let lease = state
            .leases
            .get_mut(&key)
            .ok_or(DomError::new("domain quota: lease index corrupt"))?;
        lease.state = LeaseState::Revoked;
        lease.byte_remaining = 0;
        lease.op_remaining = 0;
        lease.fid_headroom = 0;
        Ok(())
    }

    /// Expire a lease on local time; unused headroom is gone, used FIDs stay.
    pub fn expire_lease_local(&self, lease_id: Id, now_ms: u64) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let key = state
            .leases_by_id
            .get(&lease_id)
            .copied()
            .ok_or(DomError::new("domain quota: lease not found"))?;
        let lease = state
            .leases
            .get_mut(&key)
            .ok_or(DomError::new("domain quota: lease index corrupt"))?;
        if now_ms >= lease.expiry_unix_ms {
            lease.state = LeaseState::Expired;
            lease.byte_remaining = 0;
            lease.op_remaining = 0;
            lease.fid_headroom = 0;
        }
        Ok(())
    }

    /// Mark a detached session; used open-FID slots survive detach.
    pub fn detach_owner(&self, owner: Owner) -> DomResult<()> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        if !state.open_fids.contains_key(&owner) {
            return Ok(());
        }
        Ok(())
    }

    /// Mint one stateful FID: move one slot from headroom into open count.
    pub fn mint_fid(
        &self,
        owner: Owner,
        now_ms: u64,
        policy_max_fids: Option<u64>,
    ) -> DomResult<FidToken> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let current_open = state.open_fids.get(&owner).copied().unwrap_or(0);
        if let Some(max) = policy_max_fids
            && current_open >= max
        {
            return Err(DomError::new("domain quota: fid policy limit"));
        }
        let node_id = self.serving_node_id;
        let lease = state
            .active_lease(owner, node_id, now_ms)
            .ok_or(DomError::new("domain quota: allowance expired or absent"))?;
        if lease.fid_headroom == 0 {
            return Err(DomError::new("domain quota: fid headroom exhausted"));
        }
        lease.fid_headroom -= 1;
        let lease_id = lease.lease_id;
        *state.open_fids.entry(owner).or_insert(0) += 1;
        let token_id = state.next_fid_token;
        state.next_fid_token = state.next_fid_token.saturating_add(1).max(1);
        state.fid_tokens.insert(token_id, (owner, lease_id, false));
        Ok(FidToken { token: token_id, owner })
    }

    /// Release one used FID exactly once (clunk or session expiry).
    pub fn clunk_fid(&self, token: FidToken) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some((owner, _, released)) = state.fid_tokens.get_mut(&token.token) else {
            return Err(DomError::new("domain quota: unknown fid token"));
        };
        if *released || *owner != token.owner {
            return Err(DomError::new("domain quota: fid token already released"));
        }
        *released = true;
        if let Some(count) = state.open_fids.get_mut(&token.owner) {
            *count = count.saturating_sub(1);
        }
        Ok(())
    }

    /// Session expiry releases all used FIDs owned by `owner` once.
    pub fn session_expiry_fids(&self, owner: Owner) -> u64 {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let mut released = 0u64;
        for (token, (token_owner, _, done)) in state.fid_tokens.iter_mut() {
            let _ = token;
            if *token_owner == owner && !*done {
                *done = true;
                released = released.saturating_add(1);
            }
        }
        state.open_fids.insert(owner, 0);
        released
    }

    /// Atomic migration move of a used FID token to a new owner.
    pub fn migration_move_fid(&self, token: FidToken, dst_owner: Owner) -> DomResult<FidToken> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some((owner, lease_id, released)) = state.fid_tokens.get(&token.token).copied() else {
            return Err(DomError::new("domain quota: unknown fid token"));
        };
        if released || owner != token.owner {
            return Err(DomError::new("domain quota: fid token unavailable"));
        }
        let source = state.open_fids.get(&token.owner).copied().unwrap_or(0);
        if source == 0 {
            return Err(DomError::new("domain quota: fid count underflow"));
        }
        state.open_fids.insert(token.owner, source - 1);
        *state.open_fids.entry(dst_owner).or_insert(0) += 1;
        state
            .fid_tokens
            .insert(token.token, (dst_owner, lease_id, false));
        Ok(FidToken { token: token.token, owner: dst_owner })
    }

    pub fn open_fids(&self, owner: Owner) -> u64 {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        state.open_fids.get(&owner).copied().unwrap_or(0)
    }

    /// Allocate the next free domain-coordinated anonymous child in 0..=31.
    pub fn allocate_anonymous_child(&self) -> DomResult<u8> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let child = state
            .anon_children
            .iter()
            .position(|used| !used)
            .ok_or(DomError::new("domain quota: anonymous child capacity full"))?;
        state.anon_children[child] = true;
        Ok(child as u8)
    }

    pub fn release_anonymous_child(&self, child: u8) -> DomResult<()> {
        if child >= MAX_ANONYMOUS_CHILDREN {
            return Err(DomError::new("domain quota: anonymous child out of range"));
        }
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if !state.anon_children[child as usize] {
            return Err(DomError::new("domain quota: anonymous child not allocated"));
        }
        state.anon_children[child as usize] = false;
        Ok(())
    }

    /// Bind a connection/session to its domain child; rebind returns the same child.
    pub fn bind_anonymous_session(&self, session_id: Id) -> DomResult<u8> {
        if session_id == ZERO_ID {
            return Err(DomError::new("domain quota: zero anonymous session"));
        }
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if let Some(child) = state.anon_sessions.get(&session_id).copied() {
            return Ok(child);
        }
        let child = state
            .anon_children
            .iter()
            .position(|used| !used)
            .ok_or(DomError::new("domain quota: anonymous child capacity full"))?;
        state.anon_children[child] = true;
        state.anon_sessions.insert(session_id, child as u8);
        Ok(child as u8)
    }

    pub fn anonymous_child_of(&self, session_id: Id) -> Option<u8> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        state.anon_sessions.get(&session_id).copied()
    }

    pub fn release_anonymous_session(&self, session_id: Id) -> DomResult<()> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let Some(child) = state.anon_sessions.remove(&session_id) else {
            return Err(DomError::new("domain quota: anonymous session unknown"));
        };
        state.anon_children[child as usize] = false;
        Ok(())
    }

    pub fn set_anonymous_parent_budget(&self, bytes: u64, ops: u64) {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        state.anon_parent_limit_bytes = bytes;
        state.anon_parent_limit_ops = ops;
    }

    /// Charge the aggregate anonymous parent as well as the child's lease.
    pub fn charge_anonymous(
        &self,
        child_owner: Owner,
        bytes: u64,
        ops: u64,
        now_ms: u64,
    ) -> DomResult<()> {
        self.charge(child_owner, bytes, ops, now_ms)
    }

    pub fn anonymous_parent_spent(&self) -> (u64, u64) {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        (state.anon_parent_bytes, state.anon_parent_ops)
    }

    /// Persist a local liability checkpoint for `owner`'s active lease.
    /// Durable store I/O runs outside the allowance lock.
    #[allow(clippy::too_many_arguments)]
    pub fn checkpoint_lease(
        &mut self,
        store: &mut impl CheckpointStore,
        owner: Owner,
        detached_session_id: Id,
        required_journal_hwm: u64,
        backed_up_hwm: u64,
        local_journal_present: bool,
        now_ms: u64,
    ) -> DomResult<Vec<u8>> {
        let generation = self
            .local
            .checkpoint
            .as_ref()
            .map(|cp| cp.generation.saturating_add(1))
            .unwrap_or(1);
        let snapshot = {
            let node = LockNode::new();
            let state = self.state.lock(&node);
            let lease = state
                .leases
                .values()
                .find(|lease| {
                    lease.owner == owner
                        && lease.serving_node_id == self.serving_node_id
                        && !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked)
                        && now_ms < lease.expiry_unix_ms
                })
                .ok_or(DomError::new("domain quota: no active lease to checkpoint"))?;
            (
                lease.lease_id,
                lease.serving_node_id,
                lease.node_incarnation,
                lease.policy_seq,
                lease.meter_generation,
                lease.byte_remaining,
                lease.op_remaining,
                lease.spent_bytes,
                lease.spent_ops,
            )
        };
        let max_further_bytes = snapshot.5.min(DEFAULT_CHECKPOINT_BYTES);
        let max_further_ops = snapshot.6.min(DEFAULT_CHECKPOINT_OPS);
        let cp = LocalCheckpoint::new(
            generation,
            snapshot.0,
            snapshot.1,
            snapshot.2,
            snapshot.3,
            snapshot.4,
            snapshot.5,
            snapshot.6,
            max_further_bytes,
            max_further_ops,
            snapshot.7,
            snapshot.8,
            detached_session_id,
            required_journal_hwm,
            backed_up_hwm,
            local_journal_present,
        )?;
        let raw = cp.encode();
        store.store(&raw)?;
        store.flush()?;
        {
            let node = LockNode::new();
            let mut state = self.state.lock(&node);
            let lease = state
                .leases_by_id
                .get(&snapshot.0)
                .copied()
                .and_then(|key| state.leases.get_mut(&key));
            if let Some(lease) = lease
                && lease.owner == owner
                && lease.serving_node_id == self.serving_node_id
            {
                lease.max_further_bytes = max_further_bytes;
                lease.max_further_ops = max_further_ops;
            }
        }
        self.local.checkpoint = Some(cp);
        self.local.restore_charged = true;
        Ok(raw)
    }

    /// Recover from a checkpoint, charging the whole liability window before
    /// any new admission.  A stale generation is refused.
    pub fn restore_checkpoint(
        &mut self,
        store: &mut impl CheckpointStore,
        snapshot: &[u8],
        now_ms: u64,
    ) -> DomResult<()> {
        let cp = LocalCheckpoint::decode(snapshot)?;
        {
            let node = LockNode::new();
            let state = self.state.lock(&node);
            let key = state
                .leases_by_id
                .get(&cp.lease_id)
                .copied()
                .ok_or(DomError::new("domain quota: checkpoint lease unknown"))?;
            let lease = state
                .leases
                .get(&key)
                .ok_or(DomError::new("domain quota: checkpoint lease corrupt"))?;
            if cp.serving_node_id != self.serving_node_id
                || cp.node_incarnation != lease.node_incarnation
            {
                return Err(DomError::new("domain quota: checkpoint identity mismatch"));
            }
            if cp.generation <= lease.restored_generation {
                return Err(DomError::new("domain quota: stale checkpoint replay"));
            }
        }
        self.local.restore(store, snapshot, now_ms)?;
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let key = state
            .leases_by_id
            .get(&cp.lease_id)
            .copied()
            .ok_or(DomError::new("domain quota: checkpoint lease unknown"))?;
        let lease = state
            .leases
            .get_mut(&key)
            .ok_or(DomError::new("domain quota: checkpoint lease corrupt"))?;
        lease.restored_generation = cp.generation;
        lease.byte_remaining = lease.byte_remaining.saturating_sub(cp.max_further_bytes);
        lease.op_remaining = lease.op_remaining.saturating_sub(cp.max_further_ops);
        lease.spent_bytes = lease.spent_bytes.saturating_add(cp.max_further_bytes);
        lease.spent_ops = lease.spent_ops.saturating_add(cp.max_further_ops);
        lease.max_further_bytes = 0;
        lease.max_further_ops = 0;
        lease.liability_charged = true;
        if now_ms >= lease.expiry_unix_ms {
            lease.state = LeaseState::Expired;
            lease.byte_remaining = 0;
            lease.op_remaining = 0;
            lease.fid_headroom = 0;
        }
        Ok(())
    }

    fn service_status_error(status: ReplyStatus) -> DomError {
        let message = match status {
            ReplyStatus::Ok => "",
            ReplyStatus::NotLeader => "domain quota: not leader",
            ReplyStatus::NoQuorum => "domain quota: no quorum",
            ReplyStatus::Conflict => "domain quota: conflict",
            ReplyStatus::Invalid => "domain quota: invalid",
            ReplyStatus::Forbidden => "domain quota: forbidden",
            ReplyStatus::JournalFull => "domain quota: journal full",
            ReplyStatus::BoundExceeded => "domain quota: bound exceeded",
        };
        DomError::new(message)
    }

    /// Explicit service acquire operation; transport I/O runs outside all locks.
    #[allow(clippy::too_many_arguments)]
    pub fn acquire_from_service(
        &self,
        transport: &mut impl ServiceTransport,
        request_id: Id,
        lease_id: Id,
        owner: Owner,
        byte_grant: u64,
        op_grant: u64,
        fid_grant: u64,
        issue_unix_ms: u64,
        now_unix_ms: u64,
    ) -> DomResult<LeaseRecord> {
        let (policy_seq, meter_generation) = {
            let node = LockNode::new();
            let state = self.state.lock(&node);
            (state.policy_seq.max(1), state.meter_generation.max(1))
        };
        let request = ServiceRequest {
            request_id,
            now_unix_ms,
            command: ServiceCommand::AllowanceAcquire {
                lease_id,
                owner,
                serving_node_id: self.serving_node_id,
                node_incarnation: self.node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant: byte_grant,
                op_headroom_grant: op_grant,
                fid_headroom_grant: fid_grant,
                issue_unix_ms,
                expiry_unix_ms: issue_unix_ms.saturating_add(30_000),
                remaining_monotonic_budget_ns: 30_000_000_000,
            },
        };
        let reply_raw = transport.call(None, &request.encode()).map_err(DomError::new)?;
        let reply = ServiceReply::decode(&reply_raw)?;
        if reply.status != ReplyStatus::Ok {
            return Err(Self::service_status_error(reply.status));
        }
        let record = LeaseRecord::decode(&reply.payload)?;
        self.apply_lease_reply(&reply)?;
        Ok(record)
    }

    /// Explicit service renewal; transport I/O runs outside all locks.
    #[allow(clippy::too_many_arguments)]
    pub fn renew_from_service(
        &self,
        transport: &mut impl ServiceTransport,
        request_id: Id,
        lease_id: Id,
        _owner: Owner,
        byte_grant: u64,
        op_grant: u64,
        fid_grant: u64,
        issue_unix_ms: u64,
        now_unix_ms: u64,
    ) -> DomResult<LeaseRecord> {
        let (policy_seq, meter_generation) = {
            let node = LockNode::new();
            let state = self.state.lock(&node);
            (state.policy_seq.max(1), state.meter_generation.max(1))
        };
        let request = ServiceRequest {
            request_id,
            now_unix_ms,
            command: ServiceCommand::AllowanceRenew {
                lease_id,
                serving_node_id: self.serving_node_id,
                node_incarnation: self.node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant: byte_grant,
                op_headroom_grant: op_grant,
                fid_headroom_grant: fid_grant,
                issue_unix_ms,
                expiry_unix_ms: issue_unix_ms.saturating_add(30_000),
                remaining_monotonic_budget_ns: 30_000_000_000,
            },
        };
        let reply_raw = transport.call(None, &request.encode()).map_err(DomError::new)?;
        let reply = ServiceReply::decode(&reply_raw)?;
        if reply.status != ReplyStatus::Ok {
            return Err(Self::service_status_error(reply.status));
        }
        let record = LeaseRecord::decode(&reply.payload)?;
        self.apply_lease_reply(&reply)?;
        Ok(record)
    }

    pub fn return_to_service(
        &self,
        transport: &mut impl ServiceTransport,
        request_id: Id,
        lease_id: Id,
        owner: Owner,
        now_unix_ms: u64,
    ) -> DomResult<LeaseRecord> {
        let request = ServiceRequest {
            request_id,
            now_unix_ms,
            command: ServiceCommand::AllowanceReturn {
                lease_id,
                serving_node_id: self.serving_node_id,
                node_incarnation: self.node_incarnation,
            },
        };
        let reply_raw = transport.call(None, &request.encode()).map_err(DomError::new)?;
        let reply = ServiceReply::decode(&reply_raw)?;
        if reply.status != ReplyStatus::Ok {
            return Err(Self::service_status_error(reply.status));
        }
        let record = LeaseRecord::decode(&reply.payload)?;
        self.return_lease_local(lease_id, owner, now_unix_ms)?;
        Ok(record)
    }

    pub fn restore<D: DurableBlockDevice>(
        &mut self,
        store: &mut BlockCheckpointStore<D>,
        snapshot: &[u8],
        now_unix_ms: u64,
    ) -> DomResult<()> {
        self.local.restore(store, snapshot, now_unix_ms)
    }

    pub fn checkpoint<D: DurableBlockDevice>(
        &mut self,
        store: &mut BlockCheckpointStore<D>,
    ) -> DomResult<Vec<u8>> {
        self.local.checkpoint_now(store)
    }

    pub fn cross_node_adoptable(&self, required_high_water_mark: u64) -> bool {
        self.local.cross_node_adoptable(required_high_water_mark)
    }

    pub fn local(&self) -> &LocalQuotaClient {
        &self.local
    }

    pub fn local_mut(&mut self) -> &mut LocalQuotaClient {
        &mut self.local
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use venti::blockdev::{BlockDevice, DurabilityCapability};

    struct WriteThroughMem(Vec<u8>);

    impl BlockDevice for WriteThroughMem {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(DevError::OutOfRange);
            }
            buf.copy_from_slice(&self.0[start..end]);
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
            let start = offset as usize;
            let end = start + buf.len();
            if end > self.0.len() {
                return Err(DevError::OutOfRange);
            }
            self.0[start..end].copy_from_slice(buf);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DevError> {
            Ok(())
        }
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
    }

    impl DurableBlockDevice for WriteThroughMem {
        fn capability(&self) -> DurabilityCapability {
            DurabilityCapability::WriteThrough
        }
        fn flush(&mut self) -> Result<(), DevError> {
            Ok(())
        }
    }

    #[test]
    fn block_checkpoint_recovers_with_full_window_charge() {
        let dev = WriteThroughMem(vec![0u8; 4096]);
        let mut store = BlockCheckpointStore::new(dev).unwrap();
        let cp = LocalCheckpoint::new(
            1,
            [0x81; 16],
            [0x82; 16],
            3,
            4,
            5,
            1000,
            100,
            120,
            12,
            0,
            0,
            [0x12; 16],
            7,
            8,
            true,
        )
        .unwrap();
        let mut client = DomainQuotaClient::new([0x31; 16]);
        client.restore(&mut store, &cp.encode(), 0).unwrap();
        assert_eq!(client.local().checkpoint.as_ref().unwrap().remaining_bytes, 880);
        client.admit(50, 5).unwrap();
        let saved = client.checkpoint(&mut store).unwrap();
        assert_eq!(LocalCheckpoint::decode(&saved).unwrap().remaining_bytes, 830);
        assert!(client.cross_node_adoptable(8));
        assert!(client.restore(&mut store, &cp.encode(), 0).is_err());
    }
}
