//! Authenticated domstate migration transaction client with stored-result
//! reconciliation (plan 06-22).

#![forbid(unsafe_code)]

use std::vec::Vec;

use r9_domstate::client::{Client, ServiceTransport};
use r9_domstate::record::{
    Id, MigrationRecord, MigrationState, ReplyStatus, ServiceReply, ZERO_HASH, ZERO_ID,
};

/// Deterministic nonzero request ID for one migration transaction role.
pub fn migration_request_id(migration_id: Id, label: &[u8]) -> Id {
    let mut h = crypto::mac::Blake3::new();
    h.update(b"r9 migd migration request\0");
    h.update(&migration_id);
    h.update(label);
    let digest = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    if out == ZERO_ID {
        out[0] = 1;
    }
    out
}

/// Complete inputs for the canonical `R9DSMIG\0` record.
pub struct MigrationTicketInputs {
    pub migration_id: Id,
    pub domain: Id,
    pub cluster_id: Id,
    pub src_node_id: Id,
    pub src_node_incarnation: u64,
    pub dst_node_id: Id,
    pub dst_node_incarnation: u64,
    pub export_id: Id,
    pub logical_session_id: Id,
    pub expected_session_version: u64,
    pub batch_nonce: u64,
    pub caller_context_digest: [u8; 32],
    pub live_swap_request_fingerprint: [u8; 32],
    pub fid_stream_state_digest: [u8; 32],
    pub required_bytes: u64,
    pub required_ops: u64,
    pub required_fids: u64,
    pub required_streams: u64,
    pub operation_journal_high_water_mark: u64,
    pub issued_unix_ms: u64,
}

/// Build and canonically validate one prepared migration ticket.
pub fn build_ticket(inputs: MigrationTicketInputs) -> Result<MigrationRecord, &'static str> {
    let record = MigrationRecord {
        migration_id: inputs.migration_id,
        prepare_request_id: migration_request_id(inputs.migration_id, b"prepare"),
        commit_request_id: ZERO_ID,
        abort_request_id: ZERO_ID,
        domain: inputs.domain,
        cluster_id: inputs.cluster_id,
        src_node_id: inputs.src_node_id,
        src_node_incarnation: inputs.src_node_incarnation,
        dst_node_id: inputs.dst_node_id,
        dst_node_incarnation: inputs.dst_node_incarnation,
        export_id: inputs.export_id,
        logical_session_id: inputs.logical_session_id,
        expected_session_version: inputs.expected_session_version,
        batch_nonce: inputs.batch_nonce,
        caller_context_digest: inputs.caller_context_digest,
        live_swap_request_fingerprint: inputs.live_swap_request_fingerprint,
        fid_stream_state_digest: inputs.fid_stream_state_digest,
        required_bytes: inputs.required_bytes,
        required_ops: inputs.required_ops,
        required_fids: inputs.required_fids,
        required_streams: inputs.required_streams,
        operation_journal_high_water_mark: inputs.operation_journal_high_water_mark,
        issued_unix_ms: inputs.issued_unix_ms,
        expires_unix_ms: inputs.issued_unix_ms.saturating_add(30_000),
        state: MigrationState::Prepared,
        digest: ZERO_HASH,
    };
    let record = MigrationRecord::decode(&record.encode()).map_err(|_| "migd: bad ticket")?;
    record.validate_canonical().map_err(|_| "migd: non-canonical ticket")?;
    Ok(record)
}

/// One writable FID's complete migration state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedFidState {
    pub fd: u32,
    pub stateful: bool,
    pub handle: [u8; 8],
    pub open_mode: u8,
    pub open_format: u8,
    pub offset: u64,
    pub volatility: u8,
    pub lease_generation: u64,
}

/// One stream's preserved server cursor/credit state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedStreamState {
    pub stream_id: u32,
    pub fid: u32,
    pub readable: bool,
    pub writable: bool,
    pub credit: u32,
    pub committed: u64,
}

/// One inherited lease generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedLeaseState {
    pub resource: u32,
    pub generation: u64,
    pub mode: u8,
}

/// Relative domain quota debt and reservation identity.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigratedQuotaState {
    pub byte_debt: u64,
    pub op_debt: u64,
    pub reservation_id: [u8; 16],
}

/// Replicated operation replay records and high-water mark.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigratedReplayState {
    pub records: Vec<Vec<u8>>,
    pub high_water_mark: u64,
}

/// Complete session state manifest carried across a migration transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedSessionState {
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub session_version: u64,
    pub fids: Vec<MigratedFidState>,
    pub streams: Vec<MigratedStreamState>,
    pub leases: Vec<MigratedLeaseState>,
    pub quota: MigratedQuotaState,
    pub replay: MigratedReplayState,
}

impl MigratedSessionState {
    #[allow(clippy::too_many_arguments)]
    pub fn from_snapshot(
        export_id: [u8; 16],
        logical_session_id: [u8; 16],
        session_version: u64,
        fds: &[port::migration_wire::SnapFdRecord],
        streams: Vec<MigratedStreamState>,
        leases: Vec<MigratedLeaseState>,
        quota: MigratedQuotaState,
        replay: MigratedReplayState,
    ) -> Self {
        let mut fids = Vec::with_capacity(fds.len());
        for record in fds {
            let (stateful, handle, volatility, lease_generation) = match &record.payload {
                port::migration_wire::SnapFdPayload::Stateful {
                    handle,
                    lease_generation,
                    volatility,
                    ..
                } => (true, handle.to_wire(), volatility.as_byte(), *lease_generation),
                _ => (false, [0u8; 8], 0, 0),
            };
            fids.push(MigratedFidState {
                fd: record.fd,
                stateful,
                handle,
                open_mode: record.open_mode,
                open_format: (record.open_mode >> 7) & 1,
                offset: record.offset,
                volatility,
                lease_generation,
            });
        }
        fids.sort_by_key(|fid| fid.fd);
        let mut state = Self {
            export_id,
            logical_session_id,
            session_version,
            fids,
            streams,
            leases,
            quota,
            replay,
        };
        state.streams.sort_by_key(|stream| stream.stream_id);
        state.leases.sort_by_key(|lease| (lease.resource, lease.generation));
        state
    }

    pub fn canonical_state_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"r9 migd migration state v1\0");
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        out.extend_from_slice(&self.session_version.to_le_bytes());
        out.extend_from_slice(&(self.fids.len() as u32).to_le_bytes());
        for fid in &self.fids {
            out.extend_from_slice(&fid.fd.to_le_bytes());
            out.push(if fid.stateful { 1 } else { 0 });
            out.extend_from_slice(&fid.handle);
            out.push(fid.open_mode);
            out.push(fid.open_format);
            out.extend_from_slice(&fid.offset.to_le_bytes());
            out.push(fid.volatility);
            out.extend_from_slice(&fid.lease_generation.to_le_bytes());
        }
        out.extend_from_slice(&(self.streams.len() as u32).to_le_bytes());
        for stream in &self.streams {
            out.extend_from_slice(&stream.stream_id.to_le_bytes());
            out.extend_from_slice(&stream.fid.to_le_bytes());
            out.push(if stream.readable { 1 } else { 0 });
            out.push(if stream.writable { 1 } else { 0 });
            out.extend_from_slice(&stream.credit.to_le_bytes());
            out.extend_from_slice(&stream.committed.to_le_bytes());
        }
        out.extend_from_slice(&(self.leases.len() as u32).to_le_bytes());
        for lease in &self.leases {
            out.extend_from_slice(&lease.resource.to_le_bytes());
            out.extend_from_slice(&lease.generation.to_le_bytes());
            out.push(lease.mode);
        }
        out.extend_from_slice(&self.quota.byte_debt.to_le_bytes());
        out.extend_from_slice(&self.quota.op_debt.to_le_bytes());
        out.extend_from_slice(&self.quota.reservation_id);
        out.extend_from_slice(&self.replay.high_water_mark.to_le_bytes());
        out.extend_from_slice(&(self.replay.records.len() as u32).to_le_bytes());
        for record in &self.replay.records {
            out.extend_from_slice(&(record.len() as u32).to_le_bytes());
            out.extend_from_slice(record);
        }
        out
    }

    pub fn fid_stream_state_digest(&self) -> [u8; 32] {
        r9_domstate::record::fid_stream_state_digest(&self.canonical_state_bytes())
    }

    pub fn required_fids(&self) -> u64 {
        self.fids.iter().filter(|fid| fid.stateful).count() as u64
    }

    pub fn required_streams(&self) -> u64 {
        self.streams.len() as u64
    }

    pub fn required_bytes(&self) -> u64 {
        self.quota.byte_debt
    }

    pub fn required_ops(&self) -> u64 {
        self.quota.op_debt.saturating_add(self.replay.records.len() as u64)
    }
}

/// One destination-migd migration transaction.  Every request uses a fixed
/// nonzero request ID and retries return the quorum-stored result rather than
/// repeating the state-machine effect.
pub struct MigrationTransaction {
    pub client: Client,
    pub record: MigrationRecord,
    pub commit_request_id: Id,
    pub abort_request_id: Id,
    pub prepare_reply: Option<ServiceReply>,
    pub commit_reply: Option<ServiceReply>,
    pub abort_reply: Option<ServiceReply>,
}

impl MigrationTransaction {
    pub fn new(
        authority: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        record: MigrationRecord,
    ) -> Self {
        let commit_request_id = migration_request_id(record.migration_id, b"commit");
        let abort_request_id = migration_request_id(record.migration_id, b"abort");
        let client = Client {
            authority,
            serving_node_id,
            node_incarnation,
            policy_seq: 1,
            meter_generation: 1,
            next_request_seq: 0,
        };
        Self {
            client,
            record,
            commit_request_id,
            abort_request_id,
            prepare_reply: None,
            commit_reply: None,
            abort_reply: None,
        }
    }

    fn decode_record(reply: &ServiceReply) -> Result<MigrationRecord, &'static str> {
        if reply.status != ReplyStatus::Ok {
            return Err("migd: domstate migration refused");
        }
        let record = MigrationRecord::decode(&reply.payload).map_err(|_| "migd: bad ticket reply")?;
        record.validate_canonical().map_err(|_| "migd: non-canonical ticket reply")?;
        Ok(record)
    }

    /// Quorum-commit `MigrationPrepare` (idempotent on retry).
    pub fn prepare(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, &'static str> {
        if let Some(reply) = &self.prepare_reply {
            return Self::decode_record(reply);
        }
        let reply = self
            .client
            .prepare_migration(now_unix_ms, self.record.clone(), transport)
            .map_err(|_| "migd: domstate prepare transport")?;
        let record = Self::decode_record(&reply)?;
        self.prepare_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }

    /// Retry the exact `MigrationPrepare` request ID to reconcile a reply
    /// lost after quorum commit.
    pub fn reconcile_prepare(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, &'static str> {
        let reply = self
            .client
            .prepare_migration(now_unix_ms, self.record.clone(), transport)
            .map_err(|_| "migd: domstate prepare transport")?;
        let record = Self::decode_record(&reply)?;
        self.prepare_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }

    /// Quorum-commit `MigrationCommit` with the fixed commit request ID.
    pub fn commit(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, &'static str> {
        if let Some(reply) = &self.commit_reply {
            return Self::decode_record(reply);
        }
        if self.record.state == MigrationState::Aborted {
            return Err("migd: migration already aborted");
        }
        let reply = self
            .client
            .commit_migration(
                now_unix_ms,
                self.commit_request_id,
                self.record.migration_id,
                self.record.expected_session_version,
                self.record.operation_journal_high_water_mark,
                transport,
            )
            .map_err(|_| "migd: domstate commit transport")?;
        let record = Self::decode_record(&reply)?;
        if record.state != MigrationState::Committed {
            return Err("migd: commit reply not committed");
        }
        self.commit_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }

    /// Retry the exact `MigrationCommit` request ID after an unknown reply.
    pub fn reconcile_commit(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, &'static str> {
        let reply = self
            .client
            .commit_migration(
                now_unix_ms,
                self.commit_request_id,
                self.record.migration_id,
                self.record.expected_session_version,
                self.record.operation_journal_high_water_mark,
                transport,
            )
            .map_err(|_| "migd: domstate commit transport")?;
        let record = Self::decode_record(&reply)?;
        self.commit_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }

    /// Quorum-commit `MigrationAbort` while uncommitted; retries return the
    /// stored abort result.
    pub fn abort(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, &'static str> {
        if let Some(reply) = &self.abort_reply {
            return Self::decode_record(reply);
        }
        if self.record.state == MigrationState::Committed {
            return Err("migd: migration already committed");
        }
        let reply = self
            .client
            .abort_migration(
                now_unix_ms,
                self.abort_request_id,
                self.record.migration_id,
                transport,
            )
            .map_err(|_| "migd: domstate abort transport")?;
        let record = Self::decode_record(&reply)?;
        if record.state != MigrationState::Aborted {
            return Err("migd: abort reply not aborted");
        }
        self.abort_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }
}
