//! Deterministic replicated domstate service state machine.

use std::collections::{BTreeMap, BTreeSet};

use crate::machine::StateMachine;
use crate::{Error as CoreError, Result as CoreResult};
use r9_domstate::record::{
    blake3_label, Id, LeaseRecord, LeaseState, MigrationRecord, MigrationState,
    OperationRecord, Owner, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
    SessionRecord, ZERO_HASH, ZERO_ID,
    MAX_JOURNAL_BATCH_BYTES, MAX_JOURNAL_BATCH_RECORDS, MAX_SERVICE_REPLIES,
    MAX_SERVICE_REPLY_BYTES,
};

pub const SERVICE_STATE_LABEL: &[u8] = b"r9 domstate service state\0";
pub const STATE_MAGIC: &[u8; 8] = b"DSSTATE1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaLimits {
    pub bytes: u64,
    pub ops: u64,
    pub fids: u64,
}

impl Default for QuotaLimits {
    fn default() -> Self {
        Self { bytes: u64::MAX / 4, ops: u64::MAX / 4, fids: 1_000_000 }
    }
}

#[derive(Clone, Debug)]
pub struct DomstateState {
    pub domain: Id,
    pub cluster_id: Id,
    pub config_digest: [u8; 32],
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub last_unix_ms: u64,
    pub commit_term: u64,
    pub commit_index: u64,
    pub limits: QuotaLimits,
    pub leases: BTreeMap<(Owner, Id), LeaseRecord>,
    pub leases_by_id: BTreeMap<Id, (Owner, Id)>,
    pub open_fids: BTreeMap<Owner, u64>,
    /// Used stateful-FID accounting per serving node; migration Commit moves
    /// these counts atomically without a release/reacquire window.
    pub node_used_fids: BTreeMap<Id, u64>,
    pub anonymous_children: [bool; 32],
    pub anonymous_by_lease: BTreeMap<Id, u8>,
    pub sessions: BTreeMap<Id, SessionRecord>,
    pub operations: BTreeMap<(Id, Id, u8), OperationRecord>,
    pub journal_hwm: BTreeMap<Id, u64>,
    pub unresolved: BTreeMap<Id, BTreeSet<Id>>,
    pub migrations: BTreeMap<Id, MigrationRecord>,
    pub replies: BTreeMap<Id, Vec<u8>>,
    pub request_digests: BTreeMap<Id, [u8; 32]>,
    pub reply_bytes: usize,
    pub current_request_id: Id,
}

impl DomstateState {
    pub fn new(domain: Id, cluster_id: Id, config_digest: [u8; 32]) -> Self {
        Self::with_limits(domain, cluster_id, config_digest, QuotaLimits::default())
    }

    pub fn with_limits(domain: Id, cluster_id: Id, config_digest: [u8; 32], limits: QuotaLimits) -> Self {
        Self {
            domain,
            cluster_id,
            config_digest,
            policy_seq: 0,
            meter_generation: 0,
            last_unix_ms: 0,
            commit_term: 0,
            commit_index: 0,
            limits,
            leases: BTreeMap::new(),
            leases_by_id: BTreeMap::new(),
            open_fids: BTreeMap::new(),
            node_used_fids: BTreeMap::new(),
            anonymous_children: [false; 32],
            anonymous_by_lease: BTreeMap::new(),
            sessions: BTreeMap::new(),
            operations: BTreeMap::new(),
            journal_hwm: BTreeMap::new(),
            unresolved: BTreeMap::new(),
            migrations: BTreeMap::new(),
            replies: BTreeMap::new(),
            request_digests: BTreeMap::new(),
            reply_bytes: 0,
            current_request_id: ZERO_ID,
        }
    }

    pub fn execute_request(&mut self, request: &ServiceRequest) -> ServiceReply {
        let request_id = request.request_id;
        let request_hash = blake3_label(b"r9 domstate request\0", &request.encode()[..request.encode().len() - 32]);
        if let Some(cached) = self.replies.get(&request_id) {
            if self.request_digests.get(&request_id) != Some(&request_hash) {
                return self.make_reply(request_id, ReplyStatus::Conflict, b"conflict: same request id with different body".to_vec());
            }
            return ServiceReply::decode(cached).unwrap_or_else(|_| self.make_reply(request_id, ReplyStatus::Conflict, Vec::new()));
        }
        if self.replies.len() >= MAX_SERVICE_REPLIES as usize {
            return self.make_reply(request_id, ReplyStatus::JournalFull, b"reply table full".to_vec());
        }
        if request_id == ZERO_ID {
            return self.make_reply(request_id, ReplyStatus::Invalid, b"zero request id".to_vec());
        }
        if request.now_unix_ms < self.last_unix_ms && request.command.kind().needs_write() {
            return self.make_reply(request_id, ReplyStatus::Invalid, b"clock rollback".to_vec());
        }
        self.current_request_id = request_id;
        let result = self.execute_command(request.now_unix_ms, &request.command);
        let reply = match result {
            Ok(payload) => {
                if request.command.kind().needs_write() {
                    self.last_unix_ms = self.last_unix_ms.max(request.now_unix_ms);
                }
                self.make_reply(request_id, ReplyStatus::Ok, payload)
            }
            Err(message) => {
                let status = if message.contains("oversubscribed") || message.contains("capacity") {
                    ReplyStatus::BoundExceeded
                } else if message.contains("journal full")
                    || message.contains("batch")
                    || message.contains("reply table full")
                    || message.contains("reply bytes full")
                {
                    ReplyStatus::JournalFull
                } else {
                    ReplyStatus::Conflict
                };
                self.make_reply(request_id, status, message.as_bytes().to_vec())
            }
        };
        let encoded = reply.encode();
        if self.reply_bytes.saturating_add(encoded.len()) > MAX_SERVICE_REPLY_BYTES as usize {
            return self.make_reply(request_id, ReplyStatus::JournalFull, b"reply bytes full".to_vec());
        }
        self.reply_bytes += encoded.len();
        self.replies.insert(request_id, encoded);
        self.request_digests.insert(request_id, request_hash);
        reply
    }

    fn make_reply(&self, request_id: Id, status: ReplyStatus, payload: Vec<u8>) -> ServiceReply {
        ServiceReply {
            request_id,
            status,
            current_term: self.commit_term,
            leader: None,
            leader_endpoint_index: None,
            payload,
        }
    }

    fn execute_command(&mut self, now_unix_ms: u64, command: &ServiceCommand) -> Result<Vec<u8>, &'static str> {
        match command {
            ServiceCommand::AllowanceAcquire {
                lease_id,
                owner,
                serving_node_id,
                node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant,
                op_headroom_grant,
                fid_headroom_grant,
                issue_unix_ms,
                expiry_unix_ms,
                remaining_monotonic_budget_ns,
            } => {
                self.acquire(
                    *lease_id,
                    *owner,
                    *serving_node_id,
                    *node_incarnation,
                    *policy_seq,
                    *meter_generation,
                    *byte_headroom_grant,
                    *op_headroom_grant,
                    *fid_headroom_grant,
                    *issue_unix_ms,
                    *expiry_unix_ms,
                    *remaining_monotonic_budget_ns,
                )
            }
            ServiceCommand::AllowanceRenew {
                lease_id,
                serving_node_id,
                node_incarnation,
                policy_seq,
                meter_generation,
                byte_headroom_grant,
                op_headroom_grant,
                fid_headroom_grant,
                issue_unix_ms,
                expiry_unix_ms,
                remaining_monotonic_budget_ns,
            } => self.renew(
                *lease_id,
                *serving_node_id,
                *node_incarnation,
                *policy_seq,
                *meter_generation,
                *byte_headroom_grant,
                *op_headroom_grant,
                *fid_headroom_grant,
                *issue_unix_ms,
                *expiry_unix_ms,
                *remaining_monotonic_budget_ns,
                now_unix_ms,
            ),
            ServiceCommand::AllowanceReturn { lease_id, serving_node_id, node_incarnation } => {
                self.return_lease(*lease_id, *serving_node_id, *node_incarnation, now_unix_ms)
            }
            ServiceCommand::MeterSnapshot {
                serving_node_id,
                node_incarnation,
                policy_seq,
                meter_generation,
                gcra_cursor_rel_ns,
                gcra_debt_rel_ns,
                spent_bytes,
                spent_ops,
                spent_fids,
            } => self.meter_snapshot(
                *serving_node_id,
                *node_incarnation,
                *policy_seq,
                *meter_generation,
                *gcra_cursor_rel_ns,
                *gcra_debt_rel_ns,
                *spent_bytes,
                *spent_ops,
                *spent_fids,
                now_unix_ms,
            ),
            ServiceCommand::DetachedPut { session } => self.detached_put(session.clone(), now_unix_ms),
            ServiceCommand::DetachedAdopt {
                session_id,
                expected_session_version,
                dst_node_id,
                dst_node_incarnation,
                fencing_generation,
                required_journal_high_water_mark,
                selector_digest,
            } => self.detached_adopt(
                *session_id,
                *expected_session_version,
                *dst_node_id,
                *dst_node_incarnation,
                *fencing_generation,
                *required_journal_high_water_mark,
                *selector_digest,
                now_unix_ms,
            ),
            ServiceCommand::DetachedExpire { session_id } => self.detached_expire(*session_id, now_unix_ms),
            ServiceCommand::OperationBackup { export_id, logical_session_id, session_version, start_high_water_mark, records } => {
                self.operation_backup(*export_id, *logical_session_id, *session_version, *start_high_water_mark, records)
            }
            ServiceCommand::OperationWaitHighWater { logical_session_id, required_high_water_mark } => {
                let hwm = self.journal_hwm.get(logical_session_id).copied().unwrap_or(0);
                let mut out = Vec::with_capacity(9);
                out.push(if hwm >= *required_high_water_mark { 1 } else { 0 });
                out.extend_from_slice(&hwm.to_le_bytes());
                Ok(out)
            }
            ServiceCommand::MigrationPrepare { record } => self.migration_prepare_inner(record.clone(), now_unix_ms),
            ServiceCommand::MigrationCommit { migration_id, expected_session_version, operation_journal_high_water_mark } => {
                self.migration_commit(*migration_id, *expected_session_version, *operation_journal_high_water_mark, now_unix_ms)
            }
            ServiceCommand::MigrationAbort { migration_id } => self.migration_abort(*migration_id, now_unix_ms),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn acquire(
        &mut self,
        lease_id: Id,
        owner: Owner,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        byte_grant: u64,
        op_grant: u64,
        fid_grant: u64,
        issue_unix_ms: u64,
        expiry_unix_ms: u64,
        budget_ns: u64,
    ) -> Result<Vec<u8>, &'static str> {
        owner.validate().map_err(|_| "bad owner")?;
        if lease_id == ZERO_ID || serving_node_id == ZERO_ID || node_incarnation == 0 {
            return Err("zero lease/node/incarnation");
        }
        if policy_seq < self.policy_seq || meter_generation < self.meter_generation {
            return Err("stale policy or meter generation");
        }
        if issue_unix_ms == 0 || expiry_unix_ms.checked_sub(issue_unix_ms) != Some(30_000) || budget_ns > 30_000_000_000 {
            return Err("bad lease timing");
        }
        if self.leases_by_id.contains_key(&lease_id) {
            return Err("lease id already exists");
        }
        let key = (owner, serving_node_id);
        if let Some(existing) = self.leases.get(&key)
            && !matches!(existing.state, LeaseState::Expired | LeaseState::Revoked)
        {
            return Err("owner already has outstanding lease on serving node");
        }
        let mut active_bytes = 0u64;
        let mut active_ops = 0u64;
        let mut active_fids = 0u64;
        for lease in self.leases.values() {
            if !matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) {
                active_bytes = active_bytes.saturating_add(lease.byte_headroom_grant);
                active_ops = active_ops.saturating_add(lease.op_headroom_grant);
                active_fids = active_fids.saturating_add(lease.fid_headroom_grant);
            }
        }
        if active_bytes.saturating_add(byte_grant) > self.limits.bytes
            || active_ops.saturating_add(op_grant) > self.limits.ops
            || active_fids.saturating_add(fid_grant) > self.limits.fids
        {
            return Err("quota oversubscribed");
        }
        if owner.kind == 0 {
            let Some(child) = self.anonymous_children.iter().position(|used| !used) else {
                return Err("anonymous child capacity full");
            };
            self.anonymous_children[child] = true;
            self.anonymous_by_lease.insert(lease_id, child as u8);
        }
        self.policy_seq = self.policy_seq.max(policy_seq);
        self.meter_generation = self.meter_generation.max(meter_generation);
        let mut lease = LeaseRecord {
            domain: self.domain,
            issuer_id: [0x11; 16],
            owner,
            serving_node_id,
            node_incarnation,
            lease_id,
            commit_term: self.commit_term.max(1),
            commit_index: self.commit_index.max(1),
            policy_seq,
            meter_generation,
            gcra_cursor_rel_ns: 0,
            gcra_debt_rel_ns: 0,
            byte_headroom_grant: byte_grant,
            op_headroom_grant: op_grant,
            fid_headroom_grant: fid_grant,
            issue_unix_ms,
            expiry_unix_ms,
            remaining_monotonic_budget_ns: budget_ns,
            state: LeaseState::Active,
            acquire_request_id: self.last_request_placeholder(),
            renew_request_id: ZERO_ID,
            return_request_id: ZERO_ID,
            digest: ZERO_HASH,
        };
        lease.acquire_request_id = self.current_request_id;
        let lease = lease.finish();
        self.leases.insert(key, lease);
        self.leases_by_id.insert(lease_id, key);
        Ok(lease.encode())
    }

    #[allow(clippy::too_many_arguments)]
    fn renew(
        &mut self,
        lease_id: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        byte_grant: u64,
        op_grant: u64,
        fid_grant: u64,
        issue_unix_ms: u64,
        expiry_unix_ms: u64,
        budget_ns: u64,
        now_unix_ms: u64,
    ) -> Result<Vec<u8>, &'static str> {
        let key = *self.leases_by_id.get(&lease_id).ok_or("lease not found")?;
        let lease = self.leases.get_mut(&key).ok_or("lease not found")?;
        if lease.serving_node_id != serving_node_id || lease.node_incarnation != node_incarnation {
            return Err("lease node/incarnation mismatch");
        }
        if lease.state == LeaseState::Expired && now_unix_ms >= lease.expiry_unix_ms {
            return Err("lease expired");
        }
        if matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) {
            return Err("lease terminal");
        }
        if policy_seq < self.policy_seq || meter_generation < self.meter_generation {
            return Err("stale policy or meter generation");
        }
        if issue_unix_ms == 0 || expiry_unix_ms.checked_sub(issue_unix_ms) != Some(30_000) || budget_ns > 30_000_000_000 {
            return Err("bad renewal timing");
        }
        lease.policy_seq = policy_seq;
        lease.meter_generation = meter_generation;
        lease.byte_headroom_grant = byte_grant;
        lease.op_headroom_grant = op_grant;
        lease.fid_headroom_grant = fid_grant;
        lease.issue_unix_ms = issue_unix_ms;
        lease.expiry_unix_ms = expiry_unix_ms;
        lease.remaining_monotonic_budget_ns = budget_ns;
        lease.state = LeaseState::Active;
        lease.renew_request_id = self.current_request_id;
        let lease = lease.finish();
        let encoded = lease.encode();
        if let Some(slot) = self.leases.get_mut(&key) {
            *slot = lease;
        }
        Ok(encoded)
    }

    fn return_lease(&mut self, lease_id: Id, serving_node_id: Id, node_incarnation: u64, now_unix_ms: u64) -> Result<Vec<u8>, &'static str> {
        let key = *self.leases_by_id.get(&lease_id).ok_or("lease not found")?;
        let lease = self.leases.get_mut(&key).ok_or("lease not found")?;
        if lease.serving_node_id != serving_node_id || lease.node_incarnation != node_incarnation {
            return Err("lease node/incarnation mismatch");
        }
        if matches!(lease.state, LeaseState::Expired | LeaseState::Revoked) {
            return Ok(lease.encode());
        }
        lease.state = LeaseState::Returning;
        lease.return_request_id = self.current_request_id;
        lease.state = LeaseState::Expired;
        let lease = lease.finish();
        if let Some(slot) = self.leases.get_mut(&key) {
            *slot = lease;
        }
        if lease.owner.kind == 0
            && let Some(child) = self.anonymous_by_lease.remove(&lease_id)
        {
            self.anonymous_children[child as usize] = false;
        }
        let _ = now_unix_ms;
        Ok(lease.encode())
    }

    #[allow(clippy::too_many_arguments)]
    fn meter_snapshot(
        &mut self,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        cursor_rel_ns: u64,
        debt_rel_ns: u64,
        spent_bytes: u64,
        spent_ops: u64,
        spent_fids: u64,
        now_unix_ms: u64,
    ) -> Result<Vec<u8>, &'static str> {
        if policy_seq < self.policy_seq || meter_generation < self.meter_generation {
            return Err("stale policy or meter generation");
        }
        self.policy_seq = self.policy_seq.max(policy_seq);
        self.meter_generation = self.meter_generation.max(meter_generation);
        self.node_used_fids.insert(serving_node_id, spent_fids);
        for lease in self.leases.values_mut() {
            if lease.serving_node_id == serving_node_id
                && lease.node_incarnation == node_incarnation
                && lease.state != LeaseState::Expired
                && lease.state != LeaseState::Revoked
            {
                lease.gcra_cursor_rel_ns = cursor_rel_ns;
                lease.gcra_debt_rel_ns = debt_rel_ns;
                if now_unix_ms >= lease.expiry_unix_ms {
                    lease.state = LeaseState::Expired;
                    lease.byte_headroom_grant = 0;
                    lease.op_headroom_grant = 0;
                    lease.fid_headroom_grant = 0;
                } else {
                    lease.byte_headroom_grant = lease.byte_headroom_grant.saturating_sub(spent_bytes);
                    lease.op_headroom_grant = lease.op_headroom_grant.saturating_sub(spent_ops);
                }
                *lease = lease.finish();
            }
        }
        Ok(b"meter-ok".to_vec())
    }

    fn detached_put(&mut self, session: SessionRecord, now_unix_ms: u64) -> Result<Vec<u8>, &'static str> {
        if session.detached_at_unix_ms == 0 || session.detached_at_service_generation == 0 {
            return Err("session is not detached");
        }
        if session.detached_at_unix_ms > now_unix_ms || now_unix_ms > session.expires_at_unix_ms {
            return Err("detached session clock/expiry");
        }
        if self.sessions.len() >= 32 && !self.sessions.contains_key(&session.logical_session_id) {
            return Err("detached listener capacity full");
        }
        if let Some(existing) = self.sessions.get(&session.logical_session_id)
            && session.session_version < existing.session_version
        {
            return Err("session version rollback");
        }
        let encoded = session.encode();
        self.sessions.insert(session.logical_session_id, session);
        Ok(encoded)
    }

    #[allow(clippy::too_many_arguments)]
    fn detached_adopt(
        &mut self,
        session_id: Id,
        expected_version: u64,
        dst_node_id: Id,
        dst_incarnation: u64,
        fencing_generation: u64,
        required_hwm: u64,
        selector_digest: [u8; 32],
        now_unix_ms: u64,
    ) -> Result<Vec<u8>, &'static str> {
        let current = self.sessions.get(&session_id).cloned().ok_or("session not found")?;
        if current.expires_at_unix_ms <= now_unix_ms {
            return Err("detached session expired");
        }
        if current.session_version != expected_version {
            return Err("session version mismatch");
        }
        if fencing_generation <= current.fencing_generation {
            return Err("stale fencing generation");
        }
        let hwm = self.journal_hwm.get(&session_id).copied().unwrap_or(0);
        if hwm < required_hwm {
            return Err("journal high-water mark below requirement");
        }
        if self.unresolved.get(&session_id).is_some_and(|set| !set.is_empty()) {
            return Err("unresolved operation intent blocks adoption");
        }
        let mut adopted = current.clone();
        adopted.serving_node_id = dst_node_id;
        adopted.serving_node_incarnation = dst_incarnation;
        adopted.session_version = adopted.session_version.saturating_add(1);
        adopted.fencing_generation = fencing_generation;
        adopted.selector_digest = selector_digest;
        adopted.selector_generation = adopted.selector_generation.saturating_add(1);
        adopted.detached_at_unix_ms = 0;
        adopted.expires_at_unix_ms = 0;
        adopted.detached_at_service_generation = 0;
        adopted.operation_journal_high_water_mark = hwm;
        let raw = adopted.encode();
        let adopted = SessionRecord::decode(&raw).map_err(|_| "session encode failed")?;
        let encoded = adopted.encode();
        self.sessions.insert(session_id, adopted);
        Ok(encoded)
    }

    fn detached_expire(&mut self, session_id: Id, now_unix_ms: u64) -> Result<Vec<u8>, &'static str> {
        let Some(current) = self.sessions.get(&session_id).cloned() else {
            return Err("session not found");
        };
        if now_unix_ms < current.expires_at_unix_ms || current.expires_at_unix_ms == 0 {
            return Err("session not yet expired");
        }
        if self.unresolved.get(&session_id).is_some_and(|set| !set.is_empty()) {
            return Err("unresolved operation intent blocks expiry");
        }
        self.sessions.remove(&session_id);
        Ok(b"expired".to_vec())
    }

    fn operation_backup(
        &mut self,
        export_id: Id,
        logical_session_id: Id,
        session_version: u64,
        start_hwm: u64,
        records: &[OperationRecord],
    ) -> Result<Vec<u8>, &'static str> {
        if records.len() > MAX_JOURNAL_BATCH_RECORDS {
            return Err("operation journal batch too large");
        }
        let mut batch_bytes = 0usize;
        for rec in records {
            batch_bytes = batch_bytes.saturating_add(rec.encode().len());
        }
        if batch_bytes > MAX_JOURNAL_BATCH_BYTES {
            return Err("operation journal batch bytes exceeded");
        }
        let current_hwm = self.journal_hwm.get(&logical_session_id).copied().unwrap_or(0);
        if start_hwm > current_hwm.saturating_add(1) {
            return Err("operation journal high-water gap");
        }
        let mut accepted = 0u64;
        for record in records {
            let (session, version, op_id, is_intent, raw) = match record {
                OperationRecord::Intent(intent) => (intent.logical_session_id, intent.session_version, intent.operation_id, true, record.encode()),
                OperationRecord::Completion(comp) => (comp.logical_session_id, comp.session_version, comp.operation_id, false, record.encode()),
                OperationRecord::Fence(fence) => (fence.logical_session_id, fence.session_version, fence.operation_id, false, record.encode()),
            };
            if session != logical_session_id || version != session_version {
                return Err("operation record session/version mismatch");
            }
            let export_matches = match record {
                OperationRecord::Intent(i) => i.export_id == export_id,
                OperationRecord::Completion(c) => c.export_id == export_id,
                OperationRecord::Fence(f) => f.export_id == export_id,
            };
            if !export_matches {
                return Err("operation record export mismatch");
            }
            let kind = match record {
                OperationRecord::Intent(_) => 1u8,
                OperationRecord::Completion(_) => 2u8,
                OperationRecord::Fence(_) => 3u8,
            };
            let key = (logical_session_id, op_id, kind);
            if let Some(existing) = self.operations.get(&key) {
                if existing.encode() == raw {
                    continue;
                }
                return Err("operation record conflict");
            }
            if is_intent {
                self.unresolved.entry(logical_session_id).or_default().insert(op_id);
            } else {
                if let Some(set) = self.unresolved.get_mut(&logical_session_id) {
                    set.remove(&op_id);
                }
            }
            self.operations.insert(key, record.clone());
            accepted += 1;
        }
        let hwm = current_hwm.max(start_hwm).saturating_add(accepted);
        self.journal_hwm.insert(logical_session_id, hwm);
        let mut out = Vec::with_capacity(12);
        out.extend_from_slice(&hwm.to_le_bytes());
        out.extend_from_slice(&(accepted as u32).to_le_bytes());
        Ok(out)
    }

    /// Used stateful-FID accounting currently recorded for one serving node.
    pub fn used_fids(&self, node: Id) -> u64 {
        self.node_used_fids.get(&node).copied().unwrap_or(0)
    }

    /// Test/operator seam to record a serving node's used stateful-FID count.
    pub fn set_used_fids(&mut self, node: Id, count: u64) {
        self.node_used_fids.insert(node, count);
    }

    fn migration_reserved(&self, skip: Option<Id>) -> (u64, u64, u64, u64) {
        let mut bytes = 0u64;
        let mut ops = 0u64;
        let mut fids = 0u64;
        let mut streams = 0u64;
        for (id, migration) in &self.migrations {
            if migration.state != MigrationState::Prepared
                || skip.is_some_and(|skipped| skipped == *id)
            {
                continue;
            }
            bytes = bytes.saturating_add(migration.required_bytes);
            ops = ops.saturating_add(migration.required_ops);
            fids = fids.saturating_add(migration.required_fids);
            streams = streams.saturating_add(migration.required_streams);
        }
        (bytes, ops, fids, streams)
    }

    fn migration_prepare_inner(&mut self, mut record: MigrationRecord, now_unix_ms: u64) -> Result<Vec<u8>, &'static str> {
        record.validate_canonical().map_err(|_| "migration record digest")?;
        if record.state != MigrationState::Prepared {
            return Err("prepare record state");
        }
        if record.prepare_request_id != self.current_request_id {
            return Err("migration prepare request id mismatch");
        }
        if record.issued_unix_ms == 0
            || record.issued_unix_ms > now_unix_ms
            || now_unix_ms > record.expires_unix_ms
        {
            return Err("migration ticket expired or not yet valid");
        }
        if record.domain != self.domain || record.cluster_id != self.cluster_id {
            return Err("migration wrong domain or cluster");
        }
        if let Some(existing) = self.migrations.get(&record.migration_id) {
            if existing.encode() == record.encode() {
                return Ok(existing.encode());
            }
            return Err("migration id conflict");
        }
        let Some(session) = self.sessions.get(&record.logical_session_id).cloned() else {
            return Err("migration session not found");
        };
        if session.session_version != record.expected_session_version
            || session.export_id != record.export_id
        {
            return Err("migration session version/export mismatch");
        }
        if session.detached_at_unix_ms == 0 {
            return Err("migration active session");
        }
        if now_unix_ms > session.expires_at_unix_ms {
            return Err("migration detached session expired");
        }
        if session.serving_node_id != record.src_node_id
            || session.serving_node_incarnation != record.src_node_incarnation
        {
            return Err("migration wrong source node/incarnation");
        }
        if self.migrations.values().any(|existing| {
            existing.state == MigrationState::Prepared
                && existing.logical_session_id == record.logical_session_id
                && existing.migration_id != record.migration_id
        }) {
            return Err("migration session ambiguous");
        }
        let hwm = self.journal_hwm.get(&record.logical_session_id).copied().unwrap_or(0);
        if hwm < record.operation_journal_high_water_mark {
            return Err("migration journal high-water below requirement");
        }
        if self.unresolved.get(&record.logical_session_id).is_some_and(|set| !set.is_empty()) {
            return Err("migration unresolved operation intent");
        }
        if record.required_fids > self.used_fids(record.src_node_id) {
            return Err("migration fid accounting underflow");
        }
        let (reserved_bytes, reserved_ops, reserved_fids, _reserved_streams) =
            self.migration_reserved(None);
        if reserved_bytes.saturating_add(record.required_bytes) > self.limits.bytes
            || reserved_ops.saturating_add(record.required_ops) > self.limits.ops
            || reserved_fids.saturating_add(record.required_fids) > self.limits.fids
        {
            return Err("migration resource reservation oversubscribed");
        }
        // Prepare quorum-commits the source fencing generation and destination
        // reservation before a ticket is returned.
        let mut fenced = session;
        fenced.fencing_generation = fenced.fencing_generation.saturating_add(1);
        let raw = fenced.encode();
        let fenced = SessionRecord::decode(&raw).map_err(|_| "session encode failed")?;
        self.sessions.insert(record.logical_session_id, fenced);
        let mut raw = record.encode();
        record = MigrationRecord::decode(&raw).map_err(|_| "migration encode failed")?;
        raw = record.encode();
        self.migrations.insert(record.migration_id, record);
        Ok(raw)
    }

    fn migration_commit(
        &mut self,
        migration_id: Id,
        expected_session_version: u64,
        required_hwm: u64,
        now_unix_ms: u64,
    ) -> Result<Vec<u8>, &'static str> {
        let Some(mut record) = self.migrations.get(&migration_id).cloned() else {
            return Err("migration not found");
        };
        if record.state == MigrationState::Committed {
            return Ok(record.encode());
        }
        if record.state != MigrationState::Prepared {
            return Err("migration not prepared");
        }
        if now_unix_ms > record.expires_unix_ms {
            return Err("migration ticket expired");
        }
        if record.expected_session_version != expected_session_version
            || record.operation_journal_high_water_mark > required_hwm
        {
            return Err("migration commit precondition mismatch");
        }
        let hwm = self.journal_hwm.get(&record.logical_session_id).copied().unwrap_or(0);
        if hwm < required_hwm {
            return Err("migration commit high-water mismatch");
        }
        let Some(mut session) = self.sessions.get(&record.logical_session_id).cloned() else {
            return Err("migration session not found");
        };
        if session.session_version != expected_session_version {
            return Err("migration session version changed");
        }
        if session.serving_node_id != record.src_node_id
            || session.serving_node_incarnation != record.src_node_incarnation
        {
            return Err("migration source ownership changed");
        }
        let source_fids = self.used_fids(record.src_node_id);
        if source_fids < record.required_fids {
            return Err("migration fid accounting underflow");
        }
        session.serving_node_id = record.dst_node_id;
        session.serving_node_incarnation = record.dst_node_incarnation;
        session.session_version = session.session_version.saturating_add(1);
        session.selector_generation = session.selector_generation.saturating_add(1);
        session.operation_journal_high_water_mark = session
            .operation_journal_high_water_mark
            .max(record.operation_journal_high_water_mark);
        session.detached_at_unix_ms = 0;
        session.expires_at_unix_ms = 0;
        session.detached_at_service_generation = 0;
        let raw = session.encode();
        let session = SessionRecord::decode(&raw).map_err(|_| "session encode failed")?;
        self.sessions.insert(record.logical_session_id, session);
        // Atomic owner transfer: the domain total is unchanged and there is no
        // release/reacquire or zero-count window between the two nodes.
        self.node_used_fids
            .insert(record.src_node_id, source_fids - record.required_fids);
        let dst_fids = self.used_fids(record.dst_node_id);
        self.node_used_fids
            .insert(record.dst_node_id, dst_fids.saturating_add(record.required_fids));
        record.state = MigrationState::Committed;
        record.commit_request_id = self.current_request_id;
        let raw = record.encode();
        record = MigrationRecord::decode(&raw).map_err(|_| "migration encode failed")?;
        let encoded = record.encode();
        self.migrations.insert(migration_id, record);
        Ok(encoded)
    }

    fn migration_abort(&mut self, migration_id: Id, _now_unix_ms: u64) -> Result<Vec<u8>, &'static str> {
        let Some(mut record) = self.migrations.get(&migration_id).cloned() else {
            return Err("migration not found");
        };
        if record.state == MigrationState::Aborted {
            return Ok(record.encode());
        }
        if record.state != MigrationState::Prepared {
            return Err("migration already committed");
        }
        record.state = MigrationState::Aborted;
        record.abort_request_id = self.current_request_id;
        let raw = record.encode();
        record = MigrationRecord::decode(&raw).map_err(|_| "migration encode failed")?;
        let encoded = record.encode();
        self.migrations.insert(migration_id, record);
        Ok(encoded)
    }

    pub fn allocate_anonymous_child(&mut self) -> Result<u8, &'static str> {
        let Some(child) = self.anonymous_children.iter().position(|used| !used) else {
            return Err("anonymous child capacity full");
        };
        self.anonymous_children[child] = true;
        Ok(child as u8)
    }

    pub fn release_anonymous_child(&mut self, child: u8) -> Result<(), &'static str> {
        if child as usize >= 32 || !self.anonymous_children[child as usize] {
            return Err("anonymous child not allocated");
        }
        self.anonymous_children[child as usize] = false;
        Ok(())
    }

    pub fn execute_at(&mut self, term: u64, index: u64, request_id: Id, payload: &[u8]) -> CoreResult<Vec<u8>> {
        self.commit_term = term;
        self.commit_index = index;
        self.current_request_id = request_id;
        let request = ServiceRequest::decode(payload).map_err(|e| CoreError::new(e.0))?;
        if request.request_id != request_id {
            return Err(CoreError::new("state: request id mismatch"));
        }
        Ok(self.execute_request(&request).encode())
    }

    fn last_request_placeholder(&self) -> Id {
        self.current_request_id
    }

    pub fn snapshot_state(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&self.domain);
        out.extend_from_slice(&self.cluster_id);
        out.extend_from_slice(&self.config_digest);
        put_u64(&mut out, self.policy_seq);
        put_u64(&mut out, self.meter_generation);
        put_u64(&mut out, self.last_unix_ms);
        put_u64(&mut out, self.commit_term);
        put_u64(&mut out, self.commit_index);
        put_u64(&mut out, self.limits.bytes);
        put_u64(&mut out, self.limits.ops);
        put_u64(&mut out, self.limits.fids);
        put_bytes(&mut out, &self.anonymous_children.iter().map(|&b| b as u8).collect::<Vec<_>>());
        put_u32(&mut out, self.leases.len() as u32);
        for lease in self.leases.values() {
            put_bytes(&mut out, &lease.encode());
        }
        put_u32(&mut out, self.open_fids.len() as u32);
        for (owner, count) in &self.open_fids {
            put_owner(&mut out, *owner);
            put_u64(&mut out, *count);
        }
        put_u32(&mut out, self.node_used_fids.len() as u32);
        for (node, count) in &self.node_used_fids {
            put_id(&mut out, *node);
            put_u64(&mut out, *count);
        }
        put_u32(&mut out, self.anonymous_by_lease.len() as u32);
        for (id, child) in &self.anonymous_by_lease {
            put_id(&mut out, *id);
            out.push(*child);
        }
        put_u32(&mut out, self.sessions.len() as u32);
        for session in self.sessions.values() {
            put_bytes(&mut out, &session.encode());
        }
        put_u32(&mut out, self.operations.len() as u32);
        for record in self.operations.values() {
            put_bytes(&mut out, &record.encode());
        }
        put_u32(&mut out, self.journal_hwm.len() as u32);
        for (id, hwm) in &self.journal_hwm {
            put_id(&mut out, *id);
            put_u64(&mut out, *hwm);
        }
        put_u32(&mut out, self.unresolved.len() as u32);
        for (session, set) in &self.unresolved {
            put_id(&mut out, *session);
            put_u32(&mut out, set.len() as u32);
            for op in set {
                put_id(&mut out, *op);
            }
        }
        put_u32(&mut out, self.migrations.len() as u32);
        for migration in self.migrations.values() {
            put_bytes(&mut out, &migration.encode());
        }
        put_u32(&mut out, self.replies.len() as u32);
        for (id, reply) in &self.replies {
            put_id(&mut out, *id);
            put_bytes(&mut out, reply);
            out.extend_from_slice(self.request_digests.get(id).unwrap_or(&ZERO_HASH));
        }
        let digest = blake3_label(SERVICE_STATE_LABEL, &out);
        out.extend_from_slice(&digest);
        out
    }

    pub fn restore_state(&mut self, raw: &[u8]) -> CoreResult<()> {
        if raw.len() < 8 + 32 + 16 * 3 + 8 * 8 || &raw[..8] != STATE_MAGIC {
            return Err(CoreError::new("state: bad snapshot"));
        }
        let body = &raw[..raw.len() - 32];
        if raw[raw.len() - 32..] != blake3_label(SERVICE_STATE_LABEL, body) {
            return Err(CoreError::new("state: snapshot digest"));
        }
        let mut at = 8usize;
        let domain = take_id(raw, &mut at)?;
        let cluster_id = take_id(raw, &mut at)?;
        let config_digest = take_hash(raw, &mut at)?;
        let policy_seq = take_u64(raw, &mut at)?;
        let meter_generation = take_u64(raw, &mut at)?;
        let last_unix_ms = take_u64(raw, &mut at)?;
        let commit_term = take_u64(raw, &mut at)?;
        let commit_index = take_u64(raw, &mut at)?;
        let limits = QuotaLimits { bytes: take_u64(raw, &mut at)?, ops: take_u64(raw, &mut at)?, fids: take_u64(raw, &mut at)? };
        let children_raw = take_bytes(raw, &mut at)?;
        if children_raw.len() != 32 { return Err(CoreError::new("state: anonymous children")); }
        let mut anonymous_children = [false; 32];
        for (i, b) in children_raw.iter().enumerate() { anonymous_children[i] = *b != 0; }
        let lease_count = take_u32(raw, &mut at)? as usize;
        let mut leases = BTreeMap::new();
        let mut leases_by_id = BTreeMap::new();
        for _ in 0..lease_count {
            let bytes = take_bytes(raw, &mut at)?;
            let lease = LeaseRecord::decode(bytes).map_err(|_| CoreError::new("state: lease decode"))?;
            leases.insert((lease.owner, lease.serving_node_id), lease);
            leases_by_id.insert(lease.lease_id, (lease.owner, lease.serving_node_id));
        }
        let open_count = take_u32(raw, &mut at)? as usize;
        let mut open_fids = BTreeMap::new();
        for _ in 0..open_count {
            let owner = take_owner(raw, &mut at)?;
            let count = take_u64(raw, &mut at)?;
            open_fids.insert(owner, count);
        }
        let node_fid_count = take_u32(raw, &mut at)? as usize;
        let mut node_used_fids = BTreeMap::new();
        for _ in 0..node_fid_count {
            let node = take_id(raw, &mut at)?;
            let count = take_u64(raw, &mut at)?;
            node_used_fids.insert(node, count);
        }
        let anon_count = take_u32(raw, &mut at)? as usize;
        let mut anonymous_by_lease = BTreeMap::new();
        for _ in 0..anon_count {
            let id = take_id(raw, &mut at)?;
            if at + 1 > body.len() { return Err(CoreError::new("state: anon")); }
            let child = body[at];
            at += 1;
            anonymous_by_lease.insert(id, child);
        }
        let session_count = take_u32(raw, &mut at)? as usize;
        let mut sessions = BTreeMap::new();
        for _ in 0..session_count {
            let bytes = take_bytes(raw, &mut at)?;
            let session = SessionRecord::decode(bytes).map_err(|_| CoreError::new("state: session decode"))?;
            sessions.insert(session.logical_session_id, session);
        }
        let op_count = take_u32(raw, &mut at)? as usize;
        let mut operations = BTreeMap::new();
        for _ in 0..op_count {
            let bytes = take_bytes(raw, &mut at)?;
            let record = OperationRecord::decode(bytes).map_err(|_| CoreError::new("state: op decode"))?;
            let key = match &record {
                OperationRecord::Intent(i) => (i.logical_session_id, i.operation_id, 1u8),
                OperationRecord::Completion(c) => (c.logical_session_id, c.operation_id, 2u8),
                OperationRecord::Fence(f) => (f.logical_session_id, f.operation_id, 3u8),
            };
            operations.insert(key, record);
        }
        let hwm_count = take_u32(raw, &mut at)? as usize;
        let mut journal_hwm = BTreeMap::new();
        for _ in 0..hwm_count {
            let id = take_id(raw, &mut at)?;
            let hwm = take_u64(raw, &mut at)?;
            journal_hwm.insert(id, hwm);
        }
        let unresolved_count = take_u32(raw, &mut at)? as usize;
        let mut unresolved: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
        for _ in 0..unresolved_count {
            let session = take_id(raw, &mut at)?;
            let count = take_u32(raw, &mut at)? as usize;
            let mut set = BTreeSet::new();
            for _ in 0..count {
                let op = take_id(raw, &mut at)?;
                set.insert(op);
            }
            unresolved.insert(session, set);
        }
        let migration_count = take_u32(raw, &mut at)? as usize;
        let mut migrations = BTreeMap::new();
        for _ in 0..migration_count {
            let bytes = take_bytes(raw, &mut at)?;
            let migration = MigrationRecord::decode(bytes).map_err(|_| CoreError::new("state: migration decode"))?;
            migrations.insert(migration.migration_id, migration);
        }
        let reply_count = take_u32(raw, &mut at)? as usize;
        let mut replies = BTreeMap::new();
        let mut request_digests = BTreeMap::new();
        let mut reply_bytes = 0usize;
        for _ in 0..reply_count {
            let id = take_id(raw, &mut at)?;
            let reply = take_bytes(raw, &mut at)?.to_vec();
            let digest = take_hash(raw, &mut at)?;
            reply_bytes += reply.len();
            replies.insert(id, reply);
            request_digests.insert(id, digest);
        }
        if at != body.len() {
            return Err(CoreError::new("state: snapshot trailing bytes"));
        }
        *self = Self {
            domain,
            cluster_id,
            config_digest,
            policy_seq,
            meter_generation,
            last_unix_ms,
            commit_term,
            commit_index,
            limits,
            leases,
            leases_by_id,
            open_fids,
            node_used_fids,
            anonymous_children,
            anonymous_by_lease,
            sessions,
            operations,
            journal_hwm,
            unresolved,
            migrations,
            replies,
            request_digests,
            reply_bytes,
            current_request_id: ZERO_ID,
        };
        Ok(())
    }
}

impl StateMachine for DomstateState {
    fn apply(&mut self, index: u64, term: u64, request_id: Id, payload: &[u8]) -> Vec<u8> {
        match self.execute_at(term, index, request_id, payload) {
            Ok(reply) => reply,
            Err(e) => ServiceReply {
                request_id,
                status: ReplyStatus::Invalid,
                current_term: term,
                leader: None,
                leader_endpoint_index: None,
                payload: e.message.as_bytes().to_vec(),
            }
            .encode(),
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        self.snapshot_state()
    }

    fn restore(&mut self, state: &[u8]) -> CoreResult<()> {
        self.restore_state(state)
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_id(out: &mut Vec<u8>, id: Id) {
    out.extend_from_slice(&id);
}
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
}
fn put_owner(out: &mut Vec<u8>, owner: Owner) {
    out.push(owner.kind);
    out.extend_from_slice(&owner.provider_slot.to_le_bytes());
    out.extend_from_slice(&owner.uid.to_le_bytes());
}
fn take_u32(raw: &[u8], at: &mut usize) -> CoreResult<u32> {
    if *at + 4 > raw.len() { return Err(CoreError::new("state: truncated")); }
    let v = u32::from_le_bytes(raw[*at..*at + 4].try_into().unwrap());
    *at += 4;
    Ok(v)
}
fn take_u64(raw: &[u8], at: &mut usize) -> CoreResult<u64> {
    if *at + 8 > raw.len() { return Err(CoreError::new("state: truncated")); }
    let v = u64::from_le_bytes(raw[*at..*at + 8].try_into().unwrap());
    *at += 8;
    Ok(v)
}
fn take_id(raw: &[u8], at: &mut usize) -> CoreResult<Id> {
    if *at + 16 > raw.len() { return Err(CoreError::new("state: truncated")); }
    let id = raw[*at..*at + 16].try_into().unwrap();
    *at += 16;
    Ok(id)
}
fn take_hash(raw: &[u8], at: &mut usize) -> CoreResult<[u8; 32]> {
    if *at + 32 > raw.len() { return Err(CoreError::new("state: truncated")); }
    let h = raw[*at..*at + 32].try_into().unwrap();
    *at += 32;
    Ok(h)
}
fn take_bytes<'a>(raw: &'a [u8], at: &mut usize) -> CoreResult<&'a [u8]> {
    let len = take_u32(raw, at)? as usize;
    if *at + len > raw.len() { return Err(CoreError::new("state: truncated bytes")); }
    let slice = &raw[*at..*at + len];
    *at += len;
    Ok(slice)
}
fn take_owner(raw: &[u8], at: &mut usize) -> CoreResult<Owner> {
    if *at + 11 > raw.len() { return Err(CoreError::new("state: truncated owner")); }
    let owner = Owner { kind: raw[*at], provider_slot: u16::from_le_bytes(raw[*at + 1..*at + 3].try_into().unwrap()), uid: u64::from_le_bytes(raw[*at + 3..*at + 11].try_into().unwrap()) };
    *at += 11;
    Ok(owner)
}
