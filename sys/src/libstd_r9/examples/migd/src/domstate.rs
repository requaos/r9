//! Authenticated domstate migration transaction client with stored-result
//! reconciliation (plan 06-22).

#![forbid(unsafe_code)]

use std::fmt;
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
    /// Deferred request tags carried by the authoritative export manifest.
    pub deferred_tags: Vec<u16>,
    /// Authoritative export manifest digest when the source is a certified
    /// export (the legacy in-memory test source leaves this `None`).
    pub authoritative_digest: Option<[u8; 32]>,
    /// Authoritative export resource vector `(bytes, ops, fids, streams)`.
    pub authoritative_resources: Option<(u64, u64, u64, u64)>,
    /// Opaque authoritative export adoption state (FID/VFS/lease/journal)
    /// produced by the production export control; empty for test sources.
    pub adoption_blob: Vec<u8>,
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
            deferred_tags: Vec::new(),
            authoritative_digest: None,
            authoritative_resources: None,
            adoption_blob: Vec::new(),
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
        out.extend_from_slice(&(self.deferred_tags.len() as u32).to_le_bytes());
        for tag in &self.deferred_tags {
            out.extend_from_slice(&tag.to_le_bytes());
        }
        out.extend_from_slice(&(self.adoption_blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.adoption_blob);
        out
    }

    pub fn fid_stream_state_digest(&self) -> [u8; 32] {
        self.authoritative_digest
            .unwrap_or_else(|| r9_domstate::record::fid_stream_state_digest(&self.canonical_state_bytes()))
    }

    pub fn required_fids(&self) -> u64 {
        match self.authoritative_resources {
            Some((_, _, fids, _)) => fids,
            None => self.fids.iter().filter(|fid| fid.stateful).count() as u64,
        }
    }

    pub fn required_streams(&self) -> u64 {
        match self.authoritative_resources {
            Some((_, _, _, streams)) => streams,
            None => self.streams.len() as u64,
        }
    }

    pub fn required_bytes(&self) -> u64 {
        match self.authoritative_resources {
            Some((bytes, _, _, _)) => bytes,
            None => self.quota.byte_debt,
        }
    }

    pub fn required_ops(&self) -> u64 {
        match self.authoritative_resources {
            Some((_, ops, _, _)) => ops,
            None => self.quota.op_debt.saturating_add(self.replay.records.len() as u64),
        }
    }

    /// Set the authoritative export manifest digest/resource vector collected
    /// from the authenticated certified session.
    pub fn bind_authoritative_export(
        &mut self,
        digest: [u8; 32],
        bytes: u64,
        ops: u64,
        fids: u64,
        streams: u64,
        deferred_tags: Vec<u16>,
    ) {
        self.authoritative_digest = Some(digest);
        self.authoritative_resources = Some((bytes, ops, fids, streams));
        self.deferred_tags = deferred_tags;
        self.deferred_tags.sort_unstable();
        self.deferred_tags.dedup();
    }

    /// Canonical encoded state used by the local `migd --serve` migration
    /// state control (deterministic, length-prefixed, no host endianness).
    pub fn encode(&self) -> Vec<u8> {
        self.canonical_state_bytes()
    }

    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        let mut at = 0usize;
        fn take<'a>(raw: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8], &'static str> {
            if at.checked_add(n).is_none_or(|end| end > raw.len()) {
                return Err("migration state truncated");
            }
            let out = &raw[*at..*at + n];
            *at += n;
            Ok(out)
        }
        let prefix = b"r9 migd migration state v1\0";
        if take(raw, &mut at, prefix.len())? != prefix {
            return Err("migration state magic");
        }
        let mut export_id = [0u8; 16];
        export_id.copy_from_slice(take(raw, &mut at, 16)?);
        let mut logical_session_id = [0u8; 16];
        logical_session_id.copy_from_slice(take(raw, &mut at, 16)?);
        let session_version = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let fids_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if fids_len > 1_000_000 { return Err("migration state fids"); }
        let mut fids = Vec::with_capacity(fids_len);
        for _ in 0..fids_len {
            let fd = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap());
            let stateful = take(raw, &mut at, 1)?[0] != 0;
            let mut handle = [0u8; 8];
            handle.copy_from_slice(take(raw, &mut at, 8)?);
            let open_mode = take(raw, &mut at, 1)?[0];
            let open_format = take(raw, &mut at, 1)?[0];
            let offset = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
            let volatility = take(raw, &mut at, 1)?[0];
            let lease_generation = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
            fids.push(MigratedFidState { fd, stateful, handle, open_mode, open_format, offset, volatility, lease_generation });
        }
        let streams_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if streams_len > 1_000_000 { return Err("migration state streams"); }
        let mut streams = Vec::with_capacity(streams_len);
        for _ in 0..streams_len {
            let stream_id = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap());
            let fid = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap());
            let readable = take(raw, &mut at, 1)?[0] != 0;
            let writable = take(raw, &mut at, 1)?[0] != 0;
            let credit = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap());
            let committed = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
            streams.push(MigratedStreamState { stream_id, fid, readable, writable, credit, committed });
        }
        let leases_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if leases_len > 1_000_000 { return Err("migration state leases"); }
        let mut leases = Vec::with_capacity(leases_len);
        for _ in 0..leases_len {
            let resource = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap());
            let generation = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
            let mode = take(raw, &mut at, 1)?[0];
            leases.push(MigratedLeaseState { resource, generation, mode });
        }
        let byte_debt = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let op_debt = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let mut reservation_id = [0u8; 16];
        reservation_id.copy_from_slice(take(raw, &mut at, 16)?);
        let high_water_mark = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let records_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if records_len > 1_000_000 { return Err("migration state replay"); }
        let mut records = Vec::with_capacity(records_len);
        for _ in 0..records_len {
            let len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
            records.push(take(raw, &mut at, len)?.to_vec());
        }
        let deferred_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if deferred_len > 1_000_000 { return Err("migration state deferred"); }
        let mut deferred_tags = Vec::with_capacity(deferred_len);
        for _ in 0..deferred_len {
            deferred_tags.push(u16::from_le_bytes(take(raw, &mut at, 2)?.try_into().unwrap()));
        }
        let blob_len = u32::from_le_bytes(take(raw, &mut at, 4)?.try_into().unwrap()) as usize;
        if blob_len > 32 * 1024 * 1024 { return Err("migration state adoption blob"); }
        let adoption_blob = take(raw, &mut at, blob_len)?.to_vec();
        if at != raw.len() { return Err("migration state trailing bytes"); }
        Ok(Self {
            export_id, logical_session_id, session_version, fids, streams, leases,
            quota: MigratedQuotaState { byte_debt, op_debt, reservation_id },
            replay: MigratedReplayState { records, high_water_mark },
            deferred_tags, authoritative_digest: None, authoritative_resources: None,
            adoption_blob,
        })
    }
}


/// Authenticated source export/session snapshot used by production certified
/// migration.  It carries only collected state needed to bind the ticket and
/// source-proof ceremony; the raw capability stays in memory and is never
/// serialized to service records or logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertifiedExportSnapshot {
    pub export_id: Id,
    pub logical_session_id: Id,
    pub session_version: u64,
    pub fids: Vec<MigratedFidState>,
    pub streams: Vec<MigratedStreamState>,
    pub leases: Vec<MigratedLeaseState>,
    pub quota: MigratedQuotaState,
    pub replay: MigratedReplayState,
    pub deferred_tags: Vec<u16>,
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub caller_context_digest: [u8; 32],
    pub journal_high_water_mark: u64,
    pub journal_backed_up_high_water_mark: u64,
    pub required_bytes: u64,
    pub required_ops: u64,
    pub required_fids: u64,
    pub required_streams: u64,
    pub export_manifest_digest: [u8; 32],
    pub source_capability: [u8; 32],
    pub adoption_blob: Vec<u8>,
}

impl CertifiedExportSnapshot {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.export_id == ZERO_ID
            || self.logical_session_id == ZERO_ID
            || self.session_version == 0
            || self.policy_seq == 0
            || self.meter_generation == 0
            || self.caller_context_digest == [0u8; 32]
            || self.export_manifest_digest == [0u8; 32]
            || self.source_capability == [0u8; 32]
        {
            return Err("certified export snapshot has zero identity/generation/digest");
        }
        if self.streams.is_empty()
            || self.leases.is_empty()
            || (self.quota.byte_debt == 0 && self.quota.op_debt == 0 && self.quota.reservation_id == [0u8; 16])
            || (self.replay.records.is_empty() && self.replay.high_water_mark == 0)
        {
            return Err("certified export snapshot lacks required production state");
        }
        Ok(())
    }

    pub fn encode(&self) -> Vec<u8> {
        let state = self.into_session_state();
        let state_raw = state.encode();
        let mut out = Vec::with_capacity(state_raw.len() + 256);
        out.extend_from_slice(b"R9MIGSNAP1\0");
        out.extend_from_slice(&(state_raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&state_raw);
        out.extend_from_slice(&self.policy_seq.to_le_bytes());
        out.extend_from_slice(&self.meter_generation.to_le_bytes());
        out.extend_from_slice(&self.caller_context_digest);
        out.extend_from_slice(&self.journal_high_water_mark.to_le_bytes());
        out.extend_from_slice(&self.journal_backed_up_high_water_mark.to_le_bytes());
        out.extend_from_slice(&self.required_bytes.to_le_bytes());
        out.extend_from_slice(&self.required_ops.to_le_bytes());
        out.extend_from_slice(&self.required_fids.to_le_bytes());
        out.extend_from_slice(&self.required_streams.to_le_bytes());
        out.extend_from_slice(&self.export_manifest_digest);
        out.extend_from_slice(&self.source_capability);
        out
    }

    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        const MAGIC: &[u8] = b"R9MIGSNAP1\0";
        if raw.len() < MAGIC.len() + 4 || &raw[..MAGIC.len()] != MAGIC {
            return Err("snapshot control magic");
        }
        let len_off = MAGIC.len();
        let len = u32::from_le_bytes(raw[len_off..len_off + 4].try_into().unwrap()) as usize;
        let state_start = len_off + 4;
        let state_end = state_start.checked_add(len).ok_or("snapshot control length")?;
        if state_end > raw.len() {
            return Err("snapshot control truncated");
        }
        let state = MigratedSessionState::decode(&raw[state_start..state_end])?;
        let mut at = state_end;
        fn take<'a>(raw: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8], &'static str> {
            if at.checked_add(n).is_none_or(|end| end > raw.len()) {
                return Err("snapshot control fields truncated");
            }
            let out = &raw[*at..*at + n];
            *at += n;
            Ok(out)
        }
        let policy_seq = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let meter_generation = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let mut caller_context_digest = [0u8; 32];
        caller_context_digest.copy_from_slice(take(raw, &mut at, 32)?);
        let journal_high_water_mark = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let journal_backed_up_high_water_mark = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let required_bytes = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let required_ops = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let required_fids = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let required_streams = u64::from_le_bytes(take(raw, &mut at, 8)?.try_into().unwrap());
        let mut export_manifest_digest = [0u8; 32];
        export_manifest_digest.copy_from_slice(take(raw, &mut at, 32)?);
        let mut source_capability = [0u8; 32];
        source_capability.copy_from_slice(take(raw, &mut at, 32)?);
        if at != raw.len() {
            return Err("snapshot control trailing bytes");
        }
        Ok(Self {
            export_id: state.export_id,
            logical_session_id: state.logical_session_id,
            session_version: state.session_version,
            fids: state.fids,
            streams: state.streams,
            leases: state.leases,
            quota: state.quota,
            replay: state.replay,
            deferred_tags: state.deferred_tags,
            policy_seq,
            meter_generation,
            caller_context_digest,
            journal_high_water_mark,
            journal_backed_up_high_water_mark,
            required_bytes,
            required_ops,
            required_fids,
            required_streams,
            export_manifest_digest,
            source_capability,
            adoption_blob: state.adoption_blob,
        })
    }

    pub fn into_session_state(&self) -> MigratedSessionState {
        let mut state = MigratedSessionState {
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            session_version: self.session_version,
            fids: self.fids.clone(),
            streams: self.streams.clone(),
            leases: self.leases.clone(),
            quota: self.quota.clone(),
            replay: self.replay.clone(),
            deferred_tags: self.deferred_tags.clone(),
            authoritative_digest: None,
            authoritative_resources: None,
            adoption_blob: self.adoption_blob.clone(),
        };
        state.bind_authoritative_export(
            self.export_manifest_digest,
            self.required_bytes,
            self.required_ops,
            self.required_fids,
            self.required_streams,
            self.deferred_tags.clone(),
        );
        state
    }
}

/// One destination-migd migration transaction.  Every request uses a fixed
/// nonzero request ID and retries return the quorum-stored result rather than
/// repeating the state-machine effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransactionError {
    /// The service positively answered NoQuorum; no quorum acceptance occurred.
    DefiniteNoQuorum,
    /// The service definitively refused the command without effect.
    Refused(&'static str),
    /// The transport or reply outcome is unknown; the request must be
    /// reconciled under the same fixed request ID.
    Indeterminate(&'static str),
}

impl From<TransactionError> for String {
    fn from(value: TransactionError) -> String {
        value.to_string()
    }
}

impl fmt::Display for TransactionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransactionError::DefiniteNoQuorum => f.write_str("domstate no quorum"),
            TransactionError::Refused(reason) => write!(f, "domstate refused: {reason}"),
            TransactionError::Indeterminate(reason) => write!(f, "domstate outcome unknown: {reason}"),
        }
    }
}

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
    /// Construct with explicit authenticated policy/meter generations.  The
    /// migration transaction never invents default generations.
    pub fn new(
        authority: Id,
        serving_node_id: Id,
        node_incarnation: u64,
        policy_seq: u64,
        meter_generation: u64,
        record: MigrationRecord,
    ) -> Self {
        let commit_request_id = migration_request_id(record.migration_id, b"commit");
        let abort_request_id = migration_request_id(record.migration_id, b"abort");
        let client = Client {
            authority,
            serving_node_id,
            node_incarnation,
            policy_seq,
            meter_generation,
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

    fn decode_record(reply: &ServiceReply) -> Result<MigrationRecord, TransactionError> {
        match reply.status {
            ReplyStatus::Ok => {}
            ReplyStatus::NoQuorum => return Err(TransactionError::DefiniteNoQuorum),
            ReplyStatus::NotLeader => return Err(TransactionError::Refused("not leader")),
            ReplyStatus::Conflict => {
                let text = std::str::from_utf8(&reply.payload).unwrap_or("");
                if text.contains("not found") {
                    return Err(TransactionError::Refused("not found"));
                }
                if text.contains("already committed") {
                    return Err(TransactionError::Refused("already committed"));
                }
                return Err(TransactionError::Refused("conflict"));
            }
            _ => return Err(TransactionError::Refused("migration refused")),
        }
        let record = MigrationRecord::decode(&reply.payload)
            .map_err(|_| TransactionError::Refused("bad ticket reply"))?;
        record
            .validate_canonical()
            .map_err(|_| TransactionError::Refused("non-canonical ticket reply"))?;
        Ok(record)
    }

    /// Quorum-commit `MigrationPrepare` (idempotent on retry).
    pub fn prepare(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, TransactionError> {
        if let Some(reply) = &self.prepare_reply {
            return Self::decode_record(reply);
        }
        let reply = self
            .client
            .prepare_migration(now_unix_ms, self.record.clone(), transport)
            .map_err(|_| TransactionError::Indeterminate("prepare transport"))?;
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
    ) -> Result<MigrationRecord, TransactionError> {
        let reply = self
            .client
            .prepare_migration(now_unix_ms, self.record.clone(), transport)
            .map_err(|_| TransactionError::Indeterminate("prepare transport"))?;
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
    ) -> Result<MigrationRecord, TransactionError> {
        if let Some(reply) = &self.commit_reply {
            return Self::decode_record(reply);
        }
        if self.record.state == MigrationState::Aborted {
            return Err(TransactionError::Refused("migration already aborted"));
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
            .map_err(|_| TransactionError::Indeterminate("commit transport"))?;
        let record = Self::decode_record(&reply)?;
        if record.state != MigrationState::Committed {
            return Err(TransactionError::Indeterminate("commit reply not committed"));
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
    ) -> Result<MigrationRecord, TransactionError> {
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
            .map_err(|_| TransactionError::Indeterminate("commit transport"))?;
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
    ) -> Result<MigrationRecord, TransactionError> {
        if let Some(reply) = &self.abort_reply {
            return Self::decode_record(reply);
        }
        if self.record.state == MigrationState::Committed {
            return Err(TransactionError::Refused("migration already committed"));
        }
        let reply = self
            .client
            .abort_migration(
                now_unix_ms,
                self.abort_request_id,
                self.record.migration_id,
                transport,
            )
            .map_err(|_| TransactionError::Indeterminate("abort transport"))?;
        let record = Self::decode_record(&reply)?;
        if record.state != MigrationState::Aborted {
            return Err(TransactionError::Indeterminate("abort reply not aborted"));
        }
        self.abort_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }

    /// Retry the exact `MigrationAbort` request ID to reconcile a lost reply.
    pub fn reconcile_abort(
        &mut self,
        transport: &mut impl ServiceTransport,
        now_unix_ms: u64,
    ) -> Result<MigrationRecord, TransactionError> {
        let reply = self
            .client
            .abort_migration(
                now_unix_ms,
                self.abort_request_id,
                self.record.migration_id,
                transport,
            )
            .map_err(|_| TransactionError::Indeterminate("abort transport"))?;
        let record = Self::decode_record(&reply)?;
        if record.state != MigrationState::Aborted {
            return Err(TransactionError::Indeterminate("abort reply not aborted"));
        }
        self.abort_reply = Some(reply);
        self.record = record.clone();
        Ok(record)
    }
}
