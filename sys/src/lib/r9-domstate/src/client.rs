use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::record::{
    Error, Id, MigrationRecord, OperationRecord, ReplyStatus, Result, ServiceCommand, ServiceReply,
    ServiceRequest, MAX_JOURNAL_BATCH_RECORDS, ZERO_HASH,
};

pub const CHECKPOINT_MAGIC: &[u8; 8] = b"R9DSCHK1";
pub const CHECKPOINT_DIGEST_LABEL: &[u8] = b"r9 domstate checkpoint\0";
pub const CHECKPOINT_LEN: usize = 192;
pub const DEFAULT_CHECKPOINT_BYTES: u64 = 4096;
pub const DEFAULT_CHECKPOINT_OPS: u64 = 64;

fn u64_at(raw: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(raw[off..off + 8].try_into().unwrap())
}
fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn digest(data: &[u8]) -> [u8; 32] {
    let mut h = crypto::mac::Blake3::new();
    h.update(CHECKPOINT_DIGEST_LABEL);
    h.update(data);
    h.finalize()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCheckpoint {
    pub generation: u64,
    pub lease_id: Id,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub remaining_bytes: u64,
    pub remaining_ops: u64,
    pub max_further_bytes: u64,
    pub max_further_ops: u64,
    pub spent_bytes: u64,
    pub spent_ops: u64,
    pub detached_session_id: Id,
    pub required_journal_hwm: u64,
    pub backed_up_hwm: u64,
    pub local_journal_present: bool,
    pub digest: [u8; 32],
}

impl LocalCheckpoint {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        generation: u64,
        lease_id: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        remaining_bytes: u64,
        remaining_ops: u64,
        max_further_bytes: u64,
        max_further_ops: u64,
        spent_bytes: u64,
        spent_ops: u64,
        detached_session_id: Id,
        required_journal_hwm: u64,
        backed_up_hwm: u64,
        local_journal_present: bool,
    ) -> Result<Self> {
        let mut cp = Self {
            generation,
            lease_id,
            serving_node_id,
            node_incarnation,
            policy_seq,
            meter_generation,
            remaining_bytes,
            remaining_ops,
            max_further_bytes,
            max_further_ops,
            spent_bytes,
            spent_ops,
            detached_session_id,
            required_journal_hwm,
            backed_up_hwm,
            local_journal_present,
            digest: ZERO_HASH,
        };
        cp.digest = digest(&cp.encode_without_digest());
        Ok(cp)
    }
    fn encode_without_digest(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(CHECKPOINT_LEN);
        out.extend_from_slice(CHECKPOINT_MAGIC);
        push_u64(&mut out, self.generation);
        out.extend_from_slice(&self.lease_id);
        out.extend_from_slice(&self.serving_node_id);
        push_u64(&mut out, self.node_incarnation);
        push_u64(&mut out, self.policy_seq);
        push_u64(&mut out, self.meter_generation);
        push_u64(&mut out, self.remaining_bytes);
        push_u64(&mut out, self.remaining_ops);
        push_u64(&mut out, self.max_further_bytes);
        push_u64(&mut out, self.max_further_ops);
        push_u64(&mut out, self.spent_bytes);
        push_u64(&mut out, self.spent_ops);
        out.extend_from_slice(&self.detached_session_id);
        push_u64(&mut out, self.required_journal_hwm);
        push_u64(&mut out, self.backed_up_hwm);
        out.push(if self.local_journal_present { 1 } else { 0 });
        out.extend_from_slice(&[0; 7]);
        debug_assert_eq!(out.len(), CHECKPOINT_LEN - 32);
        out
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_without_digest();
        out.extend_from_slice(&digest(&out));
        out
    }
    pub fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() != CHECKPOINT_LEN {
            return Err(Error::new("checkpoint: expected fixed length"));
        }
        if &raw[0..8] != CHECKPOINT_MAGIC {
            return Err(Error::new("checkpoint: bad magic"));
        }
        if raw[CHECKPOINT_LEN - 32..] != digest(&raw[..CHECKPOINT_LEN - 32]) {
            return Err(Error::new("checkpoint: digest mismatch"));
        }
        if raw[153..160] != [0u8; 7] {
            return Err(Error::new("checkpoint: reserved nonzero"));
        }
        let present = raw[152];
        if present > 1 {
            return Err(Error::new("checkpoint: bad present flag"));
        }
        Ok(Self {
            generation: u64_at(raw, 8),
            lease_id: raw[16..32].try_into().unwrap(),
            serving_node_id: raw[32..48].try_into().unwrap(),
            node_incarnation: u64_at(raw, 48),
            policy_seq: u64_at(raw, 56),
            meter_generation: u64_at(raw, 64),
            remaining_bytes: u64_at(raw, 72),
            remaining_ops: u64_at(raw, 80),
            max_further_bytes: u64_at(raw, 88),
            max_further_ops: u64_at(raw, 96),
            spent_bytes: u64_at(raw, 104),
            spent_ops: u64_at(raw, 112),
            detached_session_id: raw[120..136].try_into().unwrap(),
            required_journal_hwm: u64_at(raw, 136),
            backed_up_hwm: u64_at(raw, 144),
            local_journal_present: present == 1,
            digest: raw[CHECKPOINT_LEN - 32..].try_into().unwrap(),
        })
    }
}

pub trait CheckpointStore {
    fn load(&mut self) -> Result<Option<Vec<u8>>>;
    fn store(&mut self, bytes: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}

#[derive(Default)]
pub struct MemoryCheckpointStore {
    pub bytes: Option<Vec<u8>>,
    pub flushes: usize,
}

impl CheckpointStore for MemoryCheckpointStore {
    fn load(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.bytes.clone())
    }
    fn store(&mut self, bytes: &[u8]) -> Result<()> {
        self.bytes = Some(bytes.to_vec());
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

pub trait ServiceTransport {
    fn call(&mut self, endpoint_hint: Option<u16>, request: &[u8]) -> core::result::Result<Vec<u8>, &'static str>;
}

#[derive(Clone, Debug)]
pub struct Client {
    pub authority: Id,
    pub serving_node_id: Id,
    pub node_incarnation: u64,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub next_request_seq: u64,
}

impl Client {
    pub fn call(
        &mut self,
        now_unix_ms: u64,
        command: ServiceCommand,
        transport: &mut impl ServiceTransport,
    ) -> Result<ServiceReply> {
        let mut request_id = [0u8; 16];
        request_id[0..8].copy_from_slice(&self.serving_node_id[0..8]);
        let _ = &self.authority;
        self.next_request_seq = self.next_request_seq.wrapping_add(1).max(1);
        request_id[8..16].copy_from_slice(&self.next_request_seq.to_le_bytes());
        self.call_with_id(now_unix_ms, request_id, command, transport)
    }
    pub fn call_with_id(
        &mut self,
        now_unix_ms: u64,
        request_id: Id,
        command: ServiceCommand,
        transport: &mut impl ServiceTransport,
    ) -> Result<ServiceReply> {
        let raw = ServiceRequest { request_id, now_unix_ms, command }.encode();
        let mut hint = None;
        for _ in 0..3 {
            let reply_raw = transport.call(hint, &raw).map_err(Error::new)?;
            let reply = ServiceReply::decode(&reply_raw)?;
            if reply.request_id != request_id {
                return Err(Error::new("client: reply request id mismatch"));
            }
            match reply.status {
                ReplyStatus::NotLeader if reply.leader_endpoint_index.is_some() => {
                    hint = reply.leader_endpoint_index;
                }
                ReplyStatus::NotLeader => return Ok(reply),
                ReplyStatus::NoQuorum => return Ok(reply),
                _ => return Ok(reply),
            }
        }
        Err(Error::new("client: leader redirect loop"))
    }

    /// Submit `MigrationPrepare` using the record's bound `prepare_request_id`.
    pub fn prepare_migration(
        &mut self,
        now_unix_ms: u64,
        record: MigrationRecord,
        transport: &mut impl ServiceTransport,
    ) -> Result<ServiceReply> {
        let request_id = record.prepare_request_id;
        self.call_with_id(
            now_unix_ms,
            request_id,
            ServiceCommand::MigrationPrepare { record },
            transport,
        )
    }

    /// Submit an idempotent `MigrationCommit` with a caller-supplied request ID
    /// so an exact retry returns the stored quorum result.
    pub fn commit_migration(
        &mut self,
        now_unix_ms: u64,
        request_id: Id,
        migration_id: Id,
        expected_session_version: u64,
        operation_journal_high_water_mark: u64,
        transport: &mut impl ServiceTransport,
    ) -> Result<ServiceReply> {
        self.call_with_id(
            now_unix_ms,
            request_id,
            ServiceCommand::MigrationCommit {
                migration_id,
                expected_session_version,
                operation_journal_high_water_mark,
            },
            transport,
        )
    }

    /// Submit an idempotent `MigrationAbort` with a caller-supplied request ID.
    pub fn abort_migration(
        &mut self,
        now_unix_ms: u64,
        request_id: Id,
        migration_id: Id,
        transport: &mut impl ServiceTransport,
    ) -> Result<ServiceReply> {
        self.call_with_id(
            now_unix_ms,
            request_id,
            ServiceCommand::MigrationAbort { migration_id },
            transport,
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct LocalQuotaClient {
    pub checkpoint: Option<LocalCheckpoint>,
    pub restore_charged: bool,
    pub pending_backups: VecDeque<Vec<OperationRecord>>,
    pub backup_sent: u64,
    pub backup_request_seq: u64,
}

fn batch_identity(batch: &[OperationRecord]) -> Result<(Id, Id, u64)> {
    let first = batch.first().ok_or_else(|| Error::new("client: empty backup batch"))?;
    let (export_id, logical_session_id, session_version) = match first {
        OperationRecord::Intent(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
        OperationRecord::Completion(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
        OperationRecord::Fence(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
    };
    for record in batch {
        let identity = match record {
            OperationRecord::Intent(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
            OperationRecord::Completion(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
            OperationRecord::Fence(rec) => (rec.export_id, rec.logical_session_id, rec.session_version),
        };
        if identity != (export_id, logical_session_id, session_version) {
            return Err(Error::new("client: mixed backup batch session/export/version"));
        }
    }
    Ok((export_id, logical_session_id, session_version))
}

impl LocalQuotaClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn restore(
        &mut self,
        store: &mut impl CheckpointStore,
        snapshot: &[u8],
        now_unix_ms: u64,
    ) -> Result<()> {
        let cp = LocalCheckpoint::decode(snapshot)?;
        if cp.max_further_bytes > MAX_SAFE_WINDOW || cp.max_further_ops > MAX_SAFE_WINDOW {
            return Err(Error::new("client: checkpoint spend window too large"));
        }
        if let Some(current_raw) = store.load()? {
            let current = LocalCheckpoint::decode(&current_raw)?;
            if cp.generation <= current.generation {
                return Err(Error::new("client: stale checkpoint generation"));
            }
            if cp.lease_id != current.lease_id || cp.serving_node_id != current.serving_node_id {
                return Err(Error::new("client: checkpoint identity mismatch"));
            }
        }
        let mut restored = cp;
        restored.spent_bytes = restored.spent_bytes.saturating_add(restored.max_further_bytes);
        restored.spent_ops = restored.spent_ops.saturating_add(restored.max_further_ops);
        restored.remaining_bytes = restored.remaining_bytes.saturating_sub(restored.max_further_bytes);
        restored.remaining_ops = restored.remaining_ops.saturating_sub(restored.max_further_ops);
        restored.generation = restored.generation.saturating_add(1);
        let encoded = restored.encode();
        store.store(&encoded)?;
        store.flush()?;
        self.checkpoint = Some(restored);
        self.restore_charged = true;
        let _ = now_unix_ms;
        Ok(())
    }

    pub fn admit(&mut self, bytes: u64, ops: u64) -> Result<()> {
        let Some(cp) = self.checkpoint.as_mut() else {
            return Err(Error::new("client: no active allowance"));
        };
        if !self.restore_charged {
            return Err(Error::new("client: checkpoint restoration not charged"));
        }
        if bytes > cp.remaining_bytes || ops > cp.remaining_ops {
            return Err(Error::new("client: allowance exhausted"));
        }
        cp.remaining_bytes -= bytes;
        cp.remaining_ops -= ops;
        cp.spent_bytes = cp.spent_bytes.saturating_add(bytes);
        cp.spent_ops = cp.spent_ops.saturating_add(ops);
        Ok(())
    }

    pub fn checkpoint_now(&mut self, store: &mut impl CheckpointStore) -> Result<Vec<u8>> {
        let Some(cp) = self.checkpoint.as_mut() else {
            return Err(Error::new("client: no active allowance"));
        };
        cp.max_further_bytes = cp.remaining_bytes.min(DEFAULT_CHECKPOINT_BYTES);
        cp.max_further_ops = cp.remaining_ops.min(DEFAULT_CHECKPOINT_OPS);
        cp.generation = cp.generation.saturating_add(1);
        let raw = cp.encode();
        store.store(&raw)?;
        store.flush()?;
        Ok(raw)
    }

    pub fn enqueue_backup(&mut self, batch: Vec<OperationRecord>) -> Result<()> {
        if batch.len() > MAX_JOURNAL_BATCH_RECORDS {
            return Err(Error::new("client: backup batch too large"));
        }
        let _ = batch_identity(&batch)?;
        self.pending_backups.push_back(batch);
        Ok(())
    }

    pub fn flush_backup(&mut self, transport: &mut impl ServiceTransport) -> Result<usize> {
        self.flush_backup_at(transport, 0)
    }

    /// Replicate queued operation batches asynchronously. A batch stays queued
    /// until the service acknowledges its committed high-water mark.
    pub fn flush_backup_at(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<usize> {
        let mut sent = 0usize;
        while let Some(batch) = self.pending_backups.front().cloned() {
            let (export_id, logical_session_id, session_version) = batch_identity(&batch)?;
            let Some(checkpoint) = self.checkpoint.as_ref() else {
                return Err(Error::new("client: no active allowance"));
            };
            let serving_node_id = checkpoint.serving_node_id;
            let start_high_water_mark = checkpoint.backed_up_hwm;
            self.backup_request_seq = self.backup_request_seq.wrapping_add(1).max(1);
            let mut request_id = [0u8; 16];
            request_id[0..8].copy_from_slice(&serving_node_id[0..8]);
            request_id[8..16].copy_from_slice(&self.backup_request_seq.to_le_bytes());
            let request = ServiceRequest {
                request_id,
                now_unix_ms,
                command: ServiceCommand::OperationBackup {
                    export_id,
                    logical_session_id,
                    session_version,
                    start_high_water_mark,
                    records: batch,
                },
            };
            let reply_raw = transport.call(None, &request.encode()).map_err(Error::new)?;
            let reply = ServiceReply::decode(&reply_raw)?;
            if reply.request_id != request_id {
                return Err(Error::new("client: backup reply request id mismatch"));
            }
            if reply.status != ReplyStatus::Ok {
                return Err(Error::new("client: operation backup refused"));
            }
            if reply.payload.len() < 12 {
                return Err(Error::new("client: operation backup reply truncated"));
            }
            let hwm = u64::from_le_bytes(reply.payload[0..8].try_into().unwrap());
            let Some(checkpoint) = self.checkpoint.as_mut() else {
                return Err(Error::new("client: no active allowance"));
            };
            if hwm < checkpoint.backed_up_hwm {
                return Err(Error::new("client: operation backup high-water regressed"));
            }
            checkpoint.backed_up_hwm = hwm;
            self.pending_backups.pop_front();
            sent += 1;
            self.backup_sent += 1;
        }
        Ok(sent)
    }

    pub fn cross_node_adoptable(&self, required_high_water_mark: u64) -> bool {
        let Some(cp) = &self.checkpoint else { return false };
        cp.local_journal_present
            && cp.backed_up_hwm >= required_high_water_mark
            && cp.backed_up_hwm >= cp.required_journal_hwm
    }
}

pub const MAX_SAFE_WINDOW: u64 = 10_000_000_000;
