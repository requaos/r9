//! Production authenticated `MigrationAuthority` for certified ticketed
//! `LIVE_SWAP` (plan 06-25).
//!
//! The authority composes the landed `r9_domstate` migration transaction
//! client, the Factotum source-proof minter and an authoritative certified
//! export controller.  Every transaction field comes from the authenticated
//! export/session snapshot; no environment or plain-9P identity fallback and
//! no hardcoded policy/meter generation is accepted here.

#![forbid(unsafe_code)]

use crypto::mac::Blake3;
use factotum::proto::migration::SourceProofMinter;
use port::migration_wire::{
    RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, ReclaimSwapResult,
    RreclaimBatchHdr, TreclaimBatchHdr, VolatilityClass,
};
use r9_domstate::client::ServiceTransport;
use r9_domstate::record::{
    Id, MigrationRecord, MigrationState, ZERO_ID, live_swap_request_fingerprint,
};

use crate::domstate::{
    CertifiedExportSnapshot, MigrationTicketInputs, MigratedFidState, MigratedSessionState,
    MigrationTransaction, TransactionError, build_ticket,
};
use crate::engine::{AbortOutcome, MigError, MigrationAuthority, MigrationConfig};

/// Authenticated identity/scope used to bind one production migration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CertifiedScope {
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
    pub policy_seq: u64,
    pub meter_generation: u64,
    pub caller_context_digest: [u8; 32],
    pub journal_high_water_mark: u64,
    pub migration_id: Id,
}

impl CertifiedScope {
    /// Build the scope from a fresh authenticated export snapshot.  The
    /// migration ID is deterministic for the session/version and destination
    /// pair, so every retry of this migration uses the same fixed transaction
    /// and request IDs; a new session/version is a new migration.
    pub fn from_snapshot(
        snapshot: &CertifiedExportSnapshot,
        src_node_id: Id,
        src_node_incarnation: u64,
        dst_node_id: Id,
        dst_node_incarnation: u64,
        domain: Id,
        cluster_id: Id,
    ) -> Result<Self, &'static str> {
        snapshot.validate()?;
        if domain == ZERO_ID
            || cluster_id == ZERO_ID
            || src_node_id == ZERO_ID
            || dst_node_id == ZERO_ID
            || src_node_id == dst_node_id
            || src_node_incarnation == 0
            || dst_node_incarnation == 0
        {
            return Err("certified scope has zero identity/incarnation");
        }
        let mut h = Blake3::new();
        h.update(b"r9 migd certified migration id\0");
        h.update(&snapshot.export_id);
        h.update(&snapshot.logical_session_id);
        h.update(&snapshot.session_version.to_le_bytes());
        h.update(&src_node_id);
        h.update(&src_node_incarnation.to_le_bytes());
        h.update(&dst_node_id);
        h.update(&dst_node_incarnation.to_le_bytes());
        h.update(&snapshot.caller_context_digest);
        let digest = h.finalize();
        let mut migration_id = [0u8; 16];
        migration_id.copy_from_slice(&digest[..16]);
        if migration_id == ZERO_ID {
            migration_id[0] = 1;
        }
        Ok(Self {
            domain,
            cluster_id,
            src_node_id,
            src_node_incarnation,
            dst_node_id,
            dst_node_incarnation,
            export_id: snapshot.export_id,
            logical_session_id: snapshot.logical_session_id,
            expected_session_version: snapshot.session_version,
            batch_nonce: snapshot_batch_nonce_placeholder(),
            policy_seq: snapshot.policy_seq,
            meter_generation: snapshot.meter_generation,
            caller_context_digest: snapshot.caller_context_digest,
            journal_high_water_mark: snapshot.journal_high_water_mark,
            migration_id,
        })
    }

    pub fn with_batch_nonce(mut self, nonce: u64) -> Self {
        self.batch_nonce = nonce;
        let mut h = Blake3::new();
        h.update(b"r9 migd certified migration id nonce\0");
        h.update(&self.migration_id);
        h.update(&nonce.to_le_bytes());
        let digest = h.finalize();
        let mut migration_id = [0u8; 16];
        migration_id.copy_from_slice(&digest[..16]);
        if migration_id == ZERO_ID {
            migration_id[0] = 1;
        }
        self.migration_id = migration_id;
        self
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.domain == ZERO_ID
            || self.cluster_id == ZERO_ID
            || self.src_node_id == ZERO_ID
            || self.dst_node_id == ZERO_ID
            || self.src_node_id == self.dst_node_id
            || self.src_node_incarnation == 0
            || self.dst_node_incarnation == 0
            || self.export_id == ZERO_ID
            || self.logical_session_id == ZERO_ID
            || self.expected_session_version == 0
            || self.batch_nonce == 0
            || self.policy_seq == 0
            || self.meter_generation == 0
            || self.caller_context_digest == [0u8; 32]
            || self.migration_id == ZERO_ID
        {
            return Err("certified scope missing authenticated identity/generation");
        }
        Ok(())
    }
}

fn snapshot_batch_nonce_placeholder() -> u64 {
    1
}

/// Authoritative certified-export control seam used by the production
/// authority.  Production implementations drive the authenticated export
/// session; tests use a real `ExportSession` model.  No method returns a
/// success forged from snapshot membership alone.
pub trait AuthoritativeExport {
    fn snapshot(&mut self) -> Result<CertifiedExportSnapshot, MigError>;
    fn quiesce_and_fence(
        &mut self,
        required_high_water_mark: u64,
        snapshot: &CertifiedExportSnapshot,
    ) -> Result<(), MigError>;
    fn install_ticket(&mut self, ticket: &MigrationRecord) -> Result<(), MigError>;
    fn reclaim(
        &mut self,
        ticket: &MigrationRecord,
        batch_raw: &[u8],
    ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError>;
    fn commit(&mut self, ticket: &MigrationRecord) -> Result<(), MigError>;
    fn abort(&mut self) -> Result<(), MigError>;
    /// Post-Commit authoritative adoption blob for the destination session.
    fn adoption_blob(&mut self) -> Result<Vec<u8>, MigError> {
        Err(MigError::Target("adoption blob unsupported".into()))
    }
}

/// The production authority state machine.
pub struct CertifiedAuthority<T: ServiceTransport> {
    pub scope: CertifiedScope,
    snapshot: CertifiedExportSnapshot,
    export: Box<dyn AuthoritativeExport>,
    transport: T,
    minter: SourceProofMinter,
    tx: Option<MigrationTransaction>,
    ticket: Option<MigrationRecord>,
    phase: Phase,
    clock: fn() -> u64,
    cached_proof: Option<([u8; 16], [u8; 16], u64, [u8; 32])>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Idle,
    PrepareIndeterminate,
    Prepared,
    Committed,
    Aborted,
}


impl<T: ServiceTransport> CertifiedAuthority<T> {
    pub fn new(
        scope: CertifiedScope,
        snapshot: CertifiedExportSnapshot,
        export: Box<dyn AuthoritativeExport>,
        transport: T,
        clock: fn() -> u64,
    ) -> Result<Self, MigError> {
        scope.validate().map_err(|e| MigError::Unsupported(e.into()))?;
        snapshot.validate().map_err(|e| MigError::Unsupported(e.into()))?;
        if scope.export_id != snapshot.export_id
            || scope.logical_session_id != snapshot.logical_session_id
            || scope.expected_session_version != snapshot.session_version
            || scope.policy_seq != snapshot.policy_seq
            || scope.meter_generation != snapshot.meter_generation
            || scope.caller_context_digest != snapshot.caller_context_digest
            || scope.journal_high_water_mark != snapshot.journal_high_water_mark
        {
            return Err(MigError::Unsupported(
                "certified scope does not match authenticated export snapshot".into(),
            ));
        }
        let minter = SourceProofMinter::from_capability(snapshot.source_capability)
            .map_err(|e| MigError::Unsupported(e.into()))?;
        Ok(Self {
            scope,
            snapshot,
            export,
            transport,
            minter,
            tx: None,
            ticket: None,
            phase: Phase::Idle,
            clock,
            cached_proof: None,
        })
    }

    pub fn snapshot(&self) -> &CertifiedExportSnapshot {
        &self.snapshot
    }

    pub fn ticket(&self) -> Option<&MigrationRecord> {
        self.ticket.as_ref()
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_export(self) -> Box<dyn AuthoritativeExport> {
        self.export
    }

    fn now(&self) -> u64 {
        (self.clock)().max(1)
    }

    fn reclaim_entries(&self) -> Result<Vec<ReclaimSwapEntry>, MigError> {
        let mut fids: Vec<&MigratedFidState> = self.snapshot.fids.iter().filter(|f| f.stateful).collect();
        fids.sort_by_key(|f| f.fd);
        let mut entries = Vec::with_capacity(fids.len());
        for fid in fids {
            let handle = port::fid::StatefulHandle::from_wire(&fid.handle)
                .map_err(|e| MigError::Source(format!("migration fid handle: {e}")))?;
            let volatility = VolatilityClass::from_byte(fid.volatility)
                .map_err(|e| MigError::Source(format!("migration fid volatility: {e}")))?;
            let requested_lease_mode = match volatility {
                VolatilityClass::Leased => {
                    if matches!(fid.open_mode & 0x03, 1 | 2) { 2 } else { 1 }
                }
                VolatilityClass::Volatile => 0,
                VolatilityClass::Immutable => {
                    return Err(MigError::Source("immutable fid cannot migrate".into()));
                }
            };
            entries.push(ReclaimSwapEntry {
                fgrp_fd: fid.fd,
                volatility,
                requested_lease_mode,
                handle,
                expected_lease_gen: fid.lease_generation,
            });
        }
        if entries.len() > port::migration_wire::MAX_RECLAIM_BATCH as usize {
            return Err(MigError::Unsupported(
                "certified migration currently binds one LIVE_SWAP batch".into(),
            ));
        }
        Ok(entries)
    }

    fn batch_raw(&self, proof: [u8; 32], entries: &[ReclaimSwapEntry]) -> Result<Vec<u8>, MigError> {
        let hdr = TreclaimBatchHdr {
            flags: RECLAIM_FLAG_LIVE_SWAP,
            entry_count: entries.len() as u16,
            batch_nonce: self.scope.batch_nonce,
            src_node_id: self.scope.src_node_id,
            dst_node_id: self.scope.dst_node_id,
            handoff_proof: proof,
        };
        hdr.validate()?;
        let mut raw = vec![
            0u8;
            TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN
        ];
        hdr.encode(&mut raw[..TreclaimBatchHdr::LEN])?;
        for (i, entry) in entries.iter().enumerate() {
            let off = TreclaimBatchHdr::LEN + i * ReclaimSwapEntry::LEN;
            entry.encode(&mut raw[off..off + ReclaimSwapEntry::LEN])?;
        }
        Ok(raw)
    }

    fn predicted_proof(&self) -> [u8; 32] {
        // The proof is deterministic in the authenticated source capability
        // and source/destination/nonce.  Compute it while building the
        // quorum-bound request; no proof leaves this authority before Prepare
        // succeeds, and `mint_source_proof` is still the ceremony step the
        // engine calls after Prepare.
        self.minter.mint(
            self.scope.src_node_id,
            self.scope.dst_node_id,
            self.scope.batch_nonce,
        )
    }

    fn build_record(&mut self, manifest: &MigratedSessionState, cfg: &MigrationConfig) -> Result<MigrationRecord, MigError> {
        if manifest.export_id != self.snapshot.export_id
            || manifest.logical_session_id != self.snapshot.logical_session_id
            || manifest.session_version != self.snapshot.session_version
        {
            return Err(MigError::Source(
                "certified manifest does not match authenticated export identity".into(),
            ));
        }
        if manifest.fid_stream_state_digest() != self.snapshot.export_manifest_digest {
            return Err(MigError::Source(
                "certified manifest digest does not match authoritative export manifest".into(),
            ));
        }
        let entries = self.reclaim_entries()?;
        let proof = self.predicted_proof();
        let raw = self.batch_raw(proof, &entries)?;
        let issued = self.now();
        let record = build_ticket(MigrationTicketInputs {
            migration_id: self.scope.migration_id,
            domain: self.scope.domain,
            cluster_id: self.scope.cluster_id,
            src_node_id: self.scope.src_node_id,
            src_node_incarnation: self.scope.src_node_incarnation,
            dst_node_id: self.scope.dst_node_id,
            dst_node_incarnation: self.scope.dst_node_incarnation,
            export_id: self.snapshot.export_id,
            logical_session_id: self.snapshot.logical_session_id,
            expected_session_version: self.snapshot.session_version,
            batch_nonce: self.scope.batch_nonce,
            caller_context_digest: self.scope.caller_context_digest,
            live_swap_request_fingerprint: live_swap_request_fingerprint(&raw),
            fid_stream_state_digest: self.snapshot.export_manifest_digest,
            required_bytes: self.snapshot.required_bytes,
            required_ops: self.snapshot.required_ops,
            required_fids: self.snapshot.required_fids,
            required_streams: self.snapshot.required_streams,
            operation_journal_high_water_mark: self.snapshot.journal_high_water_mark,
            issued_unix_ms: issued,
        })
        .map_err(|e| MigError::Source(e.into()))?;
        if manifest.required_bytes() != self.snapshot.required_bytes
            || manifest.required_ops() != self.snapshot.required_ops
            || manifest.required_fids() != self.snapshot.required_fids
            || manifest.required_streams() != self.snapshot.required_streams
        {
            return Err(MigError::Source(
                "certified manifest resource vector differs from authoritative export".into(),
            ));
        }
        let _ = cfg;
        Ok(record)
    }

    fn install_ticket(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
        self.export.install_ticket(ticket)
    }

    fn try_reconcile_prepare(&mut self) -> Result<MigrationRecord, TransactionError> {
        let now = self.now();
        let Some(tx) = self.tx.as_mut() else {
            return Err(TransactionError::Indeterminate("no prepare transaction"));
        };
        tx.reconcile_prepare(&mut self.transport, now)
    }

    fn ensure_prepared_export(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
        self.install_ticket(ticket)?;
        self.ticket = Some(ticket.clone());
        self.phase = Phase::Prepared;
        Ok(())
    }
}

impl<T: ServiceTransport> MigrationAuthority for CertifiedAuthority<T> {
    fn prepare(
        &mut self,
        manifest: &MigratedSessionState,
        cfg: &MigrationConfig,
    ) -> Result<MigrationRecord, MigError> {
        if self.phase == Phase::Prepared || self.phase == Phase::Committed {
            if let Some(ticket) = &self.ticket {
                return Ok(ticket.clone());
            }
        }
        let snapshot = self.export.snapshot()?;
        if snapshot != self.snapshot {
            return Err(MigError::Source(
                "authenticated export snapshot changed before Prepare".into(),
            ));
        }
        self.export.quiesce_and_fence(snapshot.journal_high_water_mark, &snapshot)?;
        let record = self.build_record(manifest, cfg)?;
        let tx = MigrationTransaction::new(
            self.scope.domain,
            self.scope.dst_node_id,
            self.scope.dst_node_incarnation,
            self.scope.policy_seq,
            self.scope.meter_generation,
            record,
        );
        self.tx = Some(tx);
        let now = self.now();
        let result = match self.tx.as_mut() {
            Some(tx) => tx.prepare(&mut self.transport, now),
            None => Err(TransactionError::Indeterminate("no prepare transaction")),
        };
        match result {
            Ok(ticket) => {
                self.ensure_prepared_export(&ticket)?;
                Ok(ticket)
            }
            Err(TransactionError::Indeterminate(reason)) => {
                self.phase = Phase::PrepareIndeterminate;
                match self.try_reconcile_prepare() {
                    Ok(ticket) => {
                        self.ensure_prepared_export(&ticket)?;
                        Ok(ticket)
                    }
                    Err(TransactionError::DefiniteNoQuorum) | Err(TransactionError::Refused("not found"))
                    | Err(TransactionError::Refused("conflict")) => {
                        let _ = self.export.abort();
                        self.phase = Phase::Idle;
                        self.tx = None;
                        self.ticket = None;
                        Err(MigError::DefiniteRefusal(format!("prepare reconciliation: {reason}")))
                    }
                    Err(TransactionError::Indeterminate(again)) => Err(MigError::RecoveryRequired(
                        format!("Prepare reply lost ({reason}); reconciliation indeterminate ({again})"),
                    )),
                    Err(other) => Err(MigError::RecoveryRequired(format!(
                        "Prepare reply lost ({reason}); reconciliation failed ({other})"
                    ))),
                }
            }
            Err(TransactionError::DefiniteNoQuorum) => {
                let _ = self.export.abort();
                self.phase = Phase::Idle;
                self.tx = None;
                self.ticket = None;
                Err(MigError::DefiniteRefusal("domstate NoQuorum before Prepare acceptance".into()))
            }
            Err(TransactionError::Refused(reason)) => {
                let _ = self.export.abort();
                self.phase = Phase::Idle;
                self.tx = None;
                self.ticket = None;
                Err(MigError::DefiniteRefusal(format!("domstate refused Prepare: {reason}")))
            }
        }
    }

    fn mint_source_proof(
        &mut self,
        ticket: &MigrationRecord,
        src_node_id: [u8; 16],
        dst_node_id: [u8; 16],
        batch_nonce: u64,
    ) -> Result<[u8; 32], MigError> {
        if ticket.migration_id != self.scope.migration_id
            || src_node_id != self.scope.src_node_id
            || dst_node_id != self.scope.dst_node_id
            || batch_nonce != self.scope.batch_nonce
            || self.phase != Phase::Prepared
        {
            return Err(MigError::RecoveryRequired(
                "source proof requested outside the prepared ticket scope".into(),
            ));
        }
        if let Some((s, d, n, proof)) = self.cached_proof {
            if s == src_node_id && d == dst_node_id && n == batch_nonce {
                return Ok(proof);
            }
        }
        let proof = self
            .minter
            .mint_for_ticket(ticket.live_swap_request_fingerprint, src_node_id, dst_node_id, batch_nonce);
        self.cached_proof = Some((src_node_id, dst_node_id, batch_nonce, proof));
        Ok(proof)
    }

    fn reclaim(
        &mut self,
        ticket: &MigrationRecord,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        proof: &[u8; 32],
    ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError> {
        if self.phase != Phase::Prepared {
            return Err(MigError::Target("reclaim without prepared ticket".into()));
        }
        if ticket.migration_id != self.scope.migration_id {
            return Err(MigError::Target("reclaim ticket mismatch".into()));
        }
        if batch.src_node_id != self.scope.src_node_id
            || batch.dst_node_id != self.scope.dst_node_id
            || batch.batch_nonce != self.scope.batch_nonce
        {
            return Err(MigError::Target("reclaim batch scope mismatch".into()));
        }
        let raw = self.batch_raw(*proof, entries)?;
        let (reply, results) = self.export.reclaim(ticket, &raw)?;
        if reply.batch_nonce != batch.batch_nonce {
            return Err(MigError::Target("Rreclaim batch nonce mismatch".into()));
        }
        if reply.status != RECLAIM_STATUS_COMMITTED {
            return Err(MigError::ReclaimAborted {
                status: reply.status,
                first_failed_idx: reply.first_failed_idx,
            });
        }
        if reply.committed_count != entries.len() as u16 || results.len() != entries.len() {
            return Err(MigError::ReclaimMismatch {
                expected: entries.len() as u16,
                got: reply.committed_count,
            });
        }
        for (entry, result) in entries.iter().zip(results.iter()) {
            if result.fgrp_fd != entry.fgrp_fd
                || result.granted_lease_mode != entry.requested_lease_mode
                || result.active_handle.r#gen == 0
                || result.active_handle == entry.handle
                || result.inherited_lease_gen != entry.expected_lease_gen
            {
                return Err(MigError::Target(
                    "Rreclaim result failed active handle/lease validation".into(),
                ));
            }
        }
        Ok((reply, results))
    }

    fn commit(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
        if self.phase == Phase::Committed {
            return Ok(());
        }
        if self.phase != Phase::Prepared || ticket.migration_id != self.scope.migration_id {
            return Err(MigError::Target("commit without prepared ticket".into()));
        }
        let now = self.now();
        let result = match self.tx.as_mut() {
            Some(tx) => tx.commit(&mut self.transport, now),
            None => Err(TransactionError::Indeterminate("no transaction")),
        };
        match result {
            Ok(record) => {
                if record.state != MigrationState::Committed {
                    return Err(MigError::RecoveryRequired("commit reply not committed".into()));
                }
                self.phase = Phase::Committed;
                if let Err(e) = self.export.commit(ticket) {
                    return Err(MigError::RecoveryRequired(format!(
                        "domstate Commit succeeded but export activation failed: {e}"
                    )));
                }
                Ok(())
            }
            Err(TransactionError::Indeterminate(reason)) => {
                let ok = match self.tx.as_mut() {
                    Some(tx) => tx.reconcile_commit(&mut self.transport, now),
                    None => Err(TransactionError::Indeterminate("no transaction")),
                };
                match ok {
                    Ok(record) if record.state == MigrationState::Committed => {
                        self.phase = Phase::Committed;
                        if let Err(e) = self.export.commit(ticket) {
                            return Err(MigError::RecoveryRequired(format!(
                                "domstate Commit reconciled but export activation failed: {e}"
                            )));
                        }
                        Ok(())
                    }
                    Ok(_) => Err(MigError::RecoveryRequired(
                        "reconciled commit reply not committed".into(),
                    )),
                    Err(TransactionError::Refused("already committed")) => {
                        self.phase = Phase::Committed;
                        if let Err(e) = self.export.commit(ticket) {
                            return Err(MigError::RecoveryRequired(format!(
                                "domstate reports committed but export activation failed: {e}"
                            )));
                        }
                        Ok(())
                    }
                    Err(TransactionError::Indeterminate(again)) => {
                        Err(MigError::RecoveryRequired(format!(
                            "Commit reply lost ({reason}); reconciliation indeterminate ({again})"
                        )))
                    }
                    Err(other) => Err(MigError::RecoveryRequired(format!(
                        "Commit reply lost ({reason}); reconciliation failed ({other})"
                    ))),
                }
            }
            Err(TransactionError::DefiniteNoQuorum) => Err(MigError::DefiniteRefusal(
                "domstate NoQuorum on Commit before acceptance".into(),
            )),
            Err(TransactionError::Refused(reason)) => {
                Err(MigError::DefiniteRefusal(format!("domstate refused Commit: {reason}")))
            }
        }
    }

    fn finalize_state(&mut self, manifest: &mut MigratedSessionState) -> Result<(), MigError> {
        if self.phase != Phase::Committed {
            return Err(MigError::RecoveryRequired(
                "adoption state requested before quorum Commit".into(),
            ));
        }
        let blob = self.export.adoption_blob()?;
        if blob.is_empty() {
            return Err(MigError::RecoveryRequired(
                "authoritative export returned an empty adoption blob".into(),
            ));
        }
        manifest.adoption_blob = blob;
        Ok(())
    }

    fn abort(&mut self, _ticket: Option<&MigrationRecord>, _cfg: &MigrationConfig) -> AbortOutcome {
        if self.phase == Phase::Committed {
            return AbortOutcome::Committed;
        }
        let now = self.now();
        if let Some(tx) = self.tx.as_mut() {
            let result = tx.abort(&mut self.transport, now);
            match result {
                Ok(record) if record.state == MigrationState::Aborted => {
                    if self.export.abort().is_ok() {
                        self.phase = Phase::Aborted;
                        AbortOutcome::RolledBack
                    } else {
                        AbortOutcome::Fenced
                    }
                }
                Err(TransactionError::Indeterminate(_)) => {
                    let reconcile = match self.tx.as_mut() {
                        Some(tx) => tx.reconcile_abort(&mut self.transport, now),
                        None => Err(TransactionError::Indeterminate("no transaction")),
                    };
                    match reconcile {
                        Ok(record) if record.state == MigrationState::Aborted => {
                            if self.export.abort().is_ok() {
                                self.phase = Phase::Aborted;
                                AbortOutcome::RolledBack
                            } else {
                                AbortOutcome::Fenced
                            }
                        }
                        Err(TransactionError::Refused("not found"))
                            if self.phase == Phase::PrepareIndeterminate =>
                        {
                            if self.export.abort().is_ok() {
                                self.phase = Phase::Aborted;
                                AbortOutcome::RolledBack
                            } else {
                                AbortOutcome::Fenced
                            }
                        }
                        Err(TransactionError::Refused("already committed")) => {
                            self.phase = Phase::Committed;
                            AbortOutcome::Committed
                        }
                        _ => AbortOutcome::Indeterminate,
                    }
                }
                Err(TransactionError::Refused("not found"))
                    if self.phase == Phase::PrepareIndeterminate =>
                {
                    if self.export.abort().is_ok() {
                        self.phase = Phase::Aborted;
                        AbortOutcome::RolledBack
                    } else {
                        AbortOutcome::Fenced
                    }
                }
                Err(TransactionError::Refused("already committed")) => {
                    self.phase = Phase::Committed;
                    AbortOutcome::Committed
                }
                Err(TransactionError::DefiniteNoQuorum) => AbortOutcome::Fenced,
                Err(TransactionError::Refused(_)) => AbortOutcome::Indeterminate,
                Ok(_) => AbortOutcome::Indeterminate,
            }
        } else if self.export.abort().is_ok() {
            self.phase = Phase::Aborted;
            AbortOutcome::RolledBack
        } else {
            AbortOutcome::Indeterminate
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Result<Vec<u8>, MigError> {
    let bytes = text.trim().as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(MigError::Target("migd control: odd hex".into()));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).ok_or_else(|| MigError::Target("migd control: bad hex".into()))?;
        let lo = (pair[1] as char).to_digit(16).ok_or_else(|| MigError::Target("migd control: bad hex".into()))?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

fn control_call(addr: &str, line: &str) -> Result<String, MigError> {
    use std::io::{BufRead, BufReader, Write};
    let mut stream = std::net::TcpStream::connect(addr)
        .map_err(|e| MigError::Target(format!("migd control connect {addr}: {e}")))?;
    let timeout = std::time::Duration::from_secs(30);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|e| MigError::Target(format!("migd control write: {e}")))?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader
        .read_line(&mut reply)
        .map_err(|e| MigError::Target(format!("migd control read: {e}")))?;
    let reply = reply.trim();
    if let Some(rest) = reply.strip_prefix("OK") {
        return Ok(rest.trim().to_string());
    }
    if let Some(rest) = reply.strip_prefix("ERR") {
        return Err(MigError::Target(format!("migd control refused: {}", rest.trim())));
    }
    Err(MigError::Target(format!("migd control malformed reply: {reply:?}")))
}

/// Authenticated serving-node migration configuration.  Identity comes from
/// the signed domstate fixture credentials; no environment or plain-9P
/// fallback is consulted.
#[derive(Clone, Debug)]
pub struct CertifiedConfig {
    pub fixture_dir: String,
    pub source_slot: u8,
    pub source_incarnation: u64,
    pub destination_slot: u8,
    pub destination_incarnation: u64,
    pub source_control: Option<String>,
    pub destination_control: Option<String>,
    pub handoff_nonce: u64,
    pub domain: Id,
    pub cluster_id: Id,
    pub src_node_id: Id,
    pub dst_node_id: Id,
}

impl CertifiedConfig {
    pub fn load(path: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let mut fixture_dir = None;
        let mut source_slot = None;
        let mut source_incarnation = None;
        let mut destination_slot = None;
        let mut destination_incarnation = None;
        let mut source_control = None;
        let mut destination_control = None;
        let mut handoff_nonce = 1u64;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| format!("{path}: bad line {line:?}"))?;
            let key = key.trim();
            let value = value.trim();
            match key {
                "fixture" => fixture_dir = Some(value.to_string()),
                "source_slot" => source_slot = Some(value.parse::<u8>().map_err(|_| "bad source_slot")?),
                "source_incarnation" => {
                    source_incarnation = Some(value.parse::<u64>().map_err(|_| "bad source_incarnation")?)
                }
                "destination_slot" => {
                    destination_slot = Some(value.parse::<u8>().map_err(|_| "bad destination_slot")?)
                }
                "destination_incarnation" => {
                    destination_incarnation =
                        Some(value.parse::<u64>().map_err(|_| "bad destination_incarnation")?)
                }
                "source_control" => source_control = Some(value.to_string()),
                "destination_control" => destination_control = Some(value.to_string()),
                "handoff_nonce" => handoff_nonce = value.parse::<u64>().map_err(|_| "bad handoff_nonce")?,
                _ => return Err(format!("{path}: unknown field {key}")),
            }
        }
        let fixture_dir = fixture_dir.ok_or("certified config: missing fixture")?;
        if !fixture_dir.starts_with('/') || fixture_dir.as_bytes().contains(&0) {
            return Err("certified config: fixture must be an absolute path".into());
        }
        let source_slot = source_slot.ok_or("certified config: missing source_slot")?;
        let destination_slot = destination_slot.ok_or("certified config: missing destination_slot")?;
        if source_slot > 1 || destination_slot > 1 || source_slot == destination_slot {
            return Err("certified config: slots must be distinct serving slots 0/1".into());
        }
        let source_incarnation = source_incarnation.ok_or("certified config: missing source_incarnation")?;
        let destination_incarnation =
            destination_incarnation.ok_or("certified config: missing destination_incarnation")?;
        if source_incarnation == 0 || destination_incarnation == 0 || handoff_nonce == 0 {
            return Err("certified config: zero incarnation/nonce".into());
        }
        let mut cfg = Self {
            fixture_dir,
            source_slot,
            source_incarnation,
            destination_slot,
            destination_incarnation,
            source_control,
            destination_control,
            handoff_nonce,
            domain: ZERO_ID,
            cluster_id: ZERO_ID,
            src_node_id: ZERO_ID,
            dst_node_id: ZERO_ID,
        };
        let src = cfg.load_fixture(source_slot)?;
        let dst = cfg.load_fixture(destination_slot)?;
        if src.domain != dst.domain || src.cluster_id != dst.cluster_id {
            return Err("certified config: fixture slots disagree on domain/cluster".into());
        }
        cfg.domain = src.domain;
        cfg.cluster_id = src.cluster_id;
        cfg.src_node_id = src.serving_node_id;
        cfg.dst_node_id = dst.serving_node_id;
        if cfg.src_node_id == cfg.dst_node_id {
            return Err("certified config: source and destination node ids equal".into());
        }
        Ok(cfg)
    }

    pub fn load_fixture(&self, slot: u8) -> Result<port::quota_transport::DomstateFixture, String> {
        let dir = self.fixture_dir.clone();
        let mut read = |name: &str, limit: usize| -> Result<Vec<u8>, &'static str> {
            let path = format!("{dir}/{name}");
            let bytes = std::fs::read(&path).map_err(|_| "certified fixture read")?;
            if bytes.len() > limit {
                return Err("certified fixture limit");
            }
            Ok(bytes)
        };
        port::quota_transport::DomstateFixture::load(slot, &mut read)
            .map_err(|e| format!("certified fixture slot {slot}: {e}"))
    }

    pub fn source_fixture(&self) -> Result<port::quota_transport::DomstateFixture, String> {
        self.load_fixture(self.source_slot)
    }

    pub fn scope(&self, snapshot: &CertifiedExportSnapshot) -> Result<CertifiedScope, String> {
        CertifiedScope::from_snapshot(
            snapshot,
            self.src_node_id,
            self.source_incarnation,
            self.dst_node_id,
            self.destination_incarnation,
            self.domain,
            self.cluster_id,
        )
        .map(|scope| scope.with_batch_nonce(self.handoff_nonce))
        .map_err(|e| e.to_string())
    }
}

pub struct RemoteAuthoritativeExport {
    addr: String,
}

impl RemoteAuthoritativeExport {
    pub fn new(addr: impl Into<String>) -> Self {
        Self { addr: addr.into() }
    }
}

impl AuthoritativeExport for RemoteAuthoritativeExport {
    fn snapshot(&mut self) -> Result<CertifiedExportSnapshot, MigError> {
        let reply = control_call(&self.addr, "SNAPSHOT")?;
        let raw = hex_decode(&reply)?;
        CertifiedExportSnapshot::decode(&raw).map_err(|e| MigError::Source(e.into()))
    }
    fn quiesce_and_fence(
        &mut self,
        required_high_water_mark: u64,
        snapshot: &CertifiedExportSnapshot,
    ) -> Result<(), MigError> {
        let line = format!("QUIESCE {required_high_water_mark} {}", hex_encode(&snapshot.export_manifest_digest));
        let _ = control_call(&self.addr, &line)?;
        Ok(())
    }
    fn install_ticket(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
        let line = format!("INSTALL {}", hex_encode(&ticket.encode()));
        let _ = control_call(&self.addr, &line)?;
        Ok(())
    }
    fn reclaim(
        &mut self,
        ticket: &MigrationRecord,
        batch_raw: &[u8],
    ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError> {
        let line = format!(
            "RECLAIM {} {}",
            hex_encode(&ticket.encode()),
            hex_encode(batch_raw)
        );
        let reply = control_call(&self.addr, &line)?;
        let raw = hex_decode(&reply)?;
        if raw.len() < RreclaimBatchHdr::LEN || (raw.len() - RreclaimBatchHdr::LEN) % ReclaimSwapResult::LEN != 0 {
            return Err(MigError::Target("export reclaim reply malformed".into()));
        }
        let hdr = RreclaimBatchHdr::decode(&raw[..RreclaimBatchHdr::LEN])
            .map_err(|e| MigError::Target(format!("export reclaim header: {e:?}")))?;
        let mut results = Vec::new();
        let mut at = RreclaimBatchHdr::LEN;
        while at < raw.len() {
            results.push(
                ReclaimSwapResult::decode(&raw[at..at + ReclaimSwapResult::LEN])
                    .map_err(|e| MigError::Target(format!("export reclaim result: {e:?}")))?,
            );
            at += ReclaimSwapResult::LEN;
        }
        Ok((hdr, results))
    }
    fn commit(&mut self, ticket: &MigrationRecord) -> Result<(), MigError> {
        let line = format!("COMMIT {}", hex_encode(&ticket.encode()));
        let _ = control_call(&self.addr, &line)?;
        Ok(())
    }
    fn abort(&mut self) -> Result<(), MigError> {
        let _ = control_call(&self.addr, "ABORT")?;
        Ok(())
    }
    fn adoption_blob(&mut self) -> Result<Vec<u8>, MigError> {
        let reply = control_call(&self.addr, "ADOPTION")?;
        hex_decode(&reply)
    }
}

/// Destination activation seam on a certified serving node.
pub trait CertifiedDestination {
    fn validate(
        &mut self,
        sid: u32,
        state: &MigratedSessionState,
        results: &[ReclaimSwapResult],
    ) -> Result<(), MigError>;
    fn activate(&mut self, sid: u32, state: &MigratedSessionState) -> Result<(), MigError>;
}

pub struct RemoteDestination {
    addr: String,
}

impl RemoteDestination {
    pub fn new(addr: impl Into<String>) -> Self {
        Self { addr: addr.into() }
    }
}

impl CertifiedDestination for RemoteDestination {
    fn validate(
        &mut self,
        _sid: u32,
        state: &MigratedSessionState,
        _results: &[ReclaimSwapResult],
    ) -> Result<(), MigError> {
        let line = format!("VALIDATE {}", hex_encode(&state.encode()));
        let _ = control_call(&self.addr, &line)?;
        Ok(())
    }
    fn activate(&mut self, _sid: u32, state: &MigratedSessionState) -> Result<(), MigError> {
        let line = format!("ACTIVATE {}", hex_encode(&state.encode()));
        let _ = control_call(&self.addr, &line)?;
        Ok(())
    }
}

/// Userland TCP link/factory for the authenticated domstate transport.  The
/// kernel `#I` factory is for kernel callers; migd's serving-node/userland
/// path uses bounded std TCP connections.
pub struct StdQuotaLink(std::net::TcpStream);

impl port::quota_transport::QuotaLink for StdQuotaLink {
    fn write_all(&mut self, data: &[u8]) -> Result<(), &'static str> {
        use std::io::Write;
        self.0.write_all(data).map_err(|_| "migd domstate: write")
    }
    fn read_exact(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(), &'static str> {
        use std::io::Read;
        let _ = self.0.set_read_timeout(Some(std::time::Duration::from_millis(timeout_ms.max(1))));
        self.0.read_exact(buf).map_err(|_| "migd domstate: read")
    }
}

#[derive(Default)]
pub struct StdQuotaLinkFactory;

impl port::quota_transport::QuotaLinkFactory for StdQuotaLinkFactory {
    type Link = StdQuotaLink;
    fn connect(
        &mut self,
        address: &str,
        port: u16,
        timeout_ms: u64,
    ) -> Result<Self::Link, &'static str> {
        use std::io::Write;
        let target = format!("{address}:{port}");
        let timeout = std::time::Duration::from_millis(timeout_ms.max(1));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = std::net::TcpStream::connect(target.as_str());
            let _ = tx.send(result);
        });
        match rx.recv_timeout(timeout) {
            Ok(Ok(stream)) => {
                let _ = stream.set_write_timeout(Some(timeout));
                Ok(StdQuotaLink(stream))
            }
            Ok(Err(_)) => Err("migd domstate: connect"),
            Err(_) => Err("migd domstate: connect timeout"),
        }
    }
}
