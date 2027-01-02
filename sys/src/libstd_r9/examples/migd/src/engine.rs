//! The five-phase live-migration state machine.
//!
//! 1. **Preflight & session open** — architecture parity, target free RAM,
//!    `PROC_SEC_PRIVATE | PROC_SEC_NOSWAP` rejection, target session `<sid>`.
//! 2. **Iterative pre-copy** — `dirtylog on`, `R9DIRTY1` harvests, Venti-backed
//!    segments skipped after a BLAKE3 score check, contiguous dirty pages
//!    streamed to the target's [`SealedPageStager`].
//! 3. **Stop-and-copy** — freeze, final `DIRTY_FLAG_FROZEN_FINAL` delta, and
//!    the `R9PSNAP\0` thread/FD snapshot with mandatory `R9LOGIN\0` identity
//!    (with optional `#G`/`#V` payloads).
//! 4. **Revoke-free handover** — `R9TRCLM1` with a Keyed BLAKE3
//!    `handoff_proof`; only `RECLAIM_STATUS_COMMITTED` may pass.
//! 5. **Commit or rollback** — target commit and source reap on success; on any
//!    earlier error the target session is aborted, every staged frame scrubbed,
//!    and the source thawed so the process never dies.

use std::fmt;

use port::migration_wire::{
    DIRTY_FLAG_FROZEN_FINAL, DirtyMapHeader, DirtySegmentDesc, GpuResourceDesc, GpuStateHeader,
    MAX_RECLAIM_BATCH, MAX_SNAP_BYTES, MigArch, MigWireError, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE,
    ProcSnapHeader, RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry,
    ReclaimSwapResult, RreclaimBatchHdr, SEG_FLAG_VENTI_BACKED, SEG_FLAG_WRITE, SnapFdPayload,
    SnapFdRecord, TreclaimBatchHdr, VmStateHeader,
};
use r9_domstate::record::{MigrationRecord, MigrationState};

use crate::domstate::{
    MigratedLeaseState, MigratedQuotaState, MigratedReplayState, MigratedSessionState,
    MigratedStreamState,
};
use port::proc_mig::{
    MigSegmentsLayout, NsMountEntry, ProcSnapData, ProcSnapThread, SnapProcExt, decode_proc_snap,
    encode_proc_snap, snapshot_login,
};

use crate::pager_stage::{PAGE_SIZE, PageSeal, StageError};
use crate::policy::{ConvergenceTracker, PreCopyDecision, coalesce_dirty_runs};

/// One entry of the final `R9PSNAP\0` thread table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThreadUreg {
    pub tid: u32,
    pub ureg: Vec<u8>,
    pub fpu: Vec<u8>,
}

/// The optional `#G` payload carried on the metadata lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GpuPayload {
    pub header: GpuStateHeader,
    pub resources: Vec<GpuResourceDesc>,
    pub replay: Vec<u8>,
}

/// The optional `#V` payload carried on the metadata lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VmPayload {
    pub header: VmStateHeader,
    pub vcpu_blob: Vec<u8>,
    pub irqchip_blob: Vec<u8>,
}

/// The complete `/proc/<pid>/snap` payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcSnapshot {
    pub header: ProcSnapHeader,
    pub threads: Vec<ThreadUreg>,
    pub fds: Vec<SnapFdRecord>,
    pub ns_blob: Vec<u8>,
    pub gpu: Option<GpuPayload>,
    pub vm: Option<VmPayload>,
    /// Exact trailing canonical `R9LOGIN\0` identity block.
    pub identity: Vec<u8>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BeginRequest {
    pub arch: MigArch,
    pub pid: u32,
    pub sec_flags: u32,
    pub mm_epoch: u64,
    pub ram_pages: u64,
}

/// One `R9DIRTY1` harvest, parsed into canonical wire structures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirtyHarvest {
    pub header: DirtyMapHeader,
    pub segments: Vec<DirtySegmentDesc>,
    pub dirty_vpages: Vec<u64>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SessionState {
    Staging,
    Cutover,
    Committed,
    Aborted,
}

impl SessionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            SessionState::Staging => "Staging",
            SessionState::Cutover => "Cutover",
            SessionState::Committed => "Committed",
            SessionState::Aborted => "Aborted",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionStatus {
    pub sid: u32,
    pub state: SessionState,
    pub rounds: u32,
    pub staged_pages: u64,
    pub overwritten_pages: u64,
    pub bytes_staged: u64,
    pub decrypts: u64,
    pub scrubs: u64,
    pub live_frames: u64,
    pub target_pid: u32,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SourceStats {
    pub revokes: u64,
    pub freezes: u64,
    pub thaws: u64,
    pub lane_generation: u32,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MigrationConfig {
    pub max_rounds: u32,
    pub page_threshold: u64,
    pub bulk_batch_max_pages: usize,
    pub rekey_after_packets: u32,
    pub cutover_deadline_ms: u32,
    pub handoff_key: [u8; 32],
    pub handoff_nonce: u64,
    pub fail_before_commit: bool,
    /// Stable export/session identity and version for ticketed migrations.
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub session_version: u64,
}

impl Default for MigrationConfig {
    fn default() -> Self {
        Self {
            max_rounds: crate::policy::MAX_PRECOPY_ROUNDS,
            page_threshold: crate::policy::STOP_AND_COPY_PAGE_THRESHOLD,
            bulk_batch_max_pages: crate::policy::BULK_BATCH_MAX_PAGES,
            rekey_after_packets: u32::MAX,
            cutover_deadline_ms: 2_000,
            // No hardcoded production handoff key: the caller supplies the
            // authenticated session-derived key (or uses a ticketed proof).
            handoff_key: [0u8; 32],
            handoff_nonce: 1,
            fail_before_commit: false,
            export_id: [0u8; 16],
            logical_session_id: [0u8; 16],
            session_version: 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigrationOutcome {
    pub sid: u32,
    pub target_pid: u32,
    pub rounds: u32,
    pub status: SessionStatus,
    pub rekeys: u32,
    pub rekey_drained_pages: u64,
    pub venti_skipped_pages: u64,
    pub reclaim_status: u16,
    pub handoff_entries: u16,
    pub handoff_proof: Option<[u8; 32]>,
    pub revokes: u64,
    pub source_reaped: bool,
    pub ticket_id: Option<[u8; 16]>,
    pub ticket_fingerprint: Option<[u8; 32]>,
    pub migrated_state_digest: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MigError {
    NonMigratablePrivateProcess { proc_sec_flags: u32 },
    ArchMismatch { source: MigArch, target: MigArch },
    InsufficientTargetRam { need_mb: u64, have_mb: u64 },
    MissingFrozenFinal,
    VentiScoreMismatch { base_page: u64 },
    ReclaimAborted { status: u16, first_failed_idx: u16 },
    ReclaimMismatch { expected: u16, got: u16 },
    HandoffProofMismatch,
    Wire(MigWireError),
    Stage(StageError),
    Source(String),
    Target(String),
    Unsupported(String),
    /// The authority positively proved no effect (for example a definite
    /// NoQuorum refusal before quorum acceptance).  Local rollback/thaw is
    /// allowed only after this class.
    DefiniteRefusal(String),
    /// Commit or a post-Commit step has an indeterminate or committed outcome.
    /// The source must stay fenced and the destination must not be rolled back.
    RecoveryRequired(String),
}

impl fmt::Display for MigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MigError::NonMigratablePrivateProcess { proc_sec_flags } => write!(
                f,
                "refusing non-migratable private/noswap process (sec_flags=0x{proc_sec_flags:08x})"
            ),
            MigError::ArchMismatch { source, target } => {
                write!(f, "architecture mismatch: source {source:?}, target {target:?}")
            }
            MigError::InsufficientTargetRam { need_mb, have_mb } => {
                write!(f, "target RAM headroom {have_mb} MiB < required {need_mb} MiB")
            }
            MigError::MissingFrozenFinal => {
                f.write_str("final dirty harvest lacks DIRTY_FLAG_FROZEN_FINAL")
            }
            MigError::VentiScoreMismatch { base_page } => {
                write!(f, "Venti score check failed for segment at page {base_page}")
            }
            MigError::ReclaimAborted { status, first_failed_idx } => {
                write!(f, "Treclaim aborted: status={status} first_failed_idx={first_failed_idx}")
            }
            MigError::ReclaimMismatch { expected, got } => {
                write!(f, "Rreclaim committed {got} entries, expected {expected}")
            }
            MigError::HandoffProofMismatch => f.write_str("handoff proof mismatch"),
            MigError::Wire(e) => write!(f, "wire error: {e:?}"),
            MigError::Stage(e) => write!(f, "staging error: {e}"),
            MigError::Source(e) => write!(f, "source: {e}"),
            MigError::Target(e) => write!(f, "target: {e}"),
            MigError::Unsupported(e) => write!(f, "unsupported: {e}"),
            MigError::DefiniteRefusal(e) => write!(f, "definite refusal: {e}"),
            MigError::RecoveryRequired(e) => write!(f, "recovery required: {e}"),
        }
    }
}

impl std::error::Error for MigError {}

impl From<MigWireError> for MigError {
    fn from(e: MigWireError) -> Self {
        MigError::Wire(e)
    }
}

impl From<MigError> for String {
    fn from(e: MigError) -> Self {
        e.to_string()
    }
}

impl From<StageError> for MigError {
    fn from(e: StageError) -> Self {
        MigError::Stage(e)
    }
}

/// The source side of a migration: `/proc/<pid>/{ctl,dirty,snap,mem}` and the
/// `Treclaim(LIVE_SWAP)` key material.
pub trait MigSource {
    fn pid(&self) -> u32;
    fn arch(&self) -> MigArch;
    fn sec_flags(&self) -> u32;
    fn mm_epoch(&self) -> u64;
    fn node_id(&self) -> [u8; 16];
    fn ram_pages(&self) -> u64;
    fn segments(&self) -> &[DirtySegmentDesc];
    fn segments_wire(&self) -> Result<Vec<u8>, MigError> {
        MigSegmentsLayout {
            segments: self.segments().to_vec(),
            heap: (0, 0),
            stack: (0, 0),
            tos: (0, 0),
            entry: 0,
        }
        .to_bytes()
        .map_err(|e| MigError::Source(format!("segments: {e}")))
    }
    fn dirty_log_enabled(&self) -> bool;
    fn frozen(&self) -> bool;

    fn enable_dirty_log(&mut self) -> Result<(), MigError>;
    fn harvest_dirty(&mut self, round: u16, frozen_final: bool) -> Result<DirtyHarvest, MigError>;
    fn read_page(&self, vpage: u64) -> Result<[u8; PAGE_SIZE], MigError>;
    fn venti_score_valid(&self, segment: &DirtySegmentDesc) -> Result<bool, MigError>;
    fn freeze(&mut self) -> Result<(), MigError>;
    fn thaw(&mut self) -> Result<(), MigError>;
    fn snapshot(&mut self) -> Result<ProcSnapshot, MigError>;
    fn snapshot_raw(&mut self) -> Result<Option<Vec<u8>>, MigError> {
        Ok(None)
    }
    fn lane_key(&self, generation: u32) -> Result<[u8; 32], MigError>;
    fn advance_lane_generation(&mut self) -> Result<u32, MigError>;
    fn commit_and_reap(&mut self) -> Result<(), MigError>;
    fn source_stats(&self) -> SourceStats;

    /// Optional preserved stream state for ticketed migration manifests.
    fn migration_streams(&self) -> Vec<MigratedStreamState> {
        Vec::new()
    }
    /// Optional preserved lease generations for ticketed migration manifests.
    fn migration_leases(&self, _snapshot: &ProcSnapshot) -> Vec<MigratedLeaseState> {
        Vec::new()
    }
    fn migration_quota(&self) -> MigratedQuotaState {
        MigratedQuotaState::default()
    }
    fn migration_replay(&self) -> MigratedReplayState {
        MigratedReplayState::default()
    }
    /// Production certified sources must carry real collected export/session
    /// state; empty/default sections are refused by `migrate_ticketed`.
    fn certified_state_required(&self) -> bool {
        false
    }
    /// A production source reports a missing/invalid authenticated state
    /// snapshot here.  `None` means the collected state may be used.
    fn certified_state_issue(&self) -> Option<String> {
        None
    }
    /// Production certified sources supply their authoritative export/session
    /// digest, resource vector, adoption blob and collected state here.  The
    /// default preserves legacy test sources.
    fn apply_migration_state(
        &self,
        _manifest: &mut MigratedSessionState,
    ) -> Result<(), MigError> {
        Ok(())
    }
    /// Reclaim entries for the ticketed LIVE_SWAP batch.  The default keeps
    /// the classic snapshot-derived entries; certified production sources
    /// derive them from the authenticated export snapshot.
    fn migration_entries(&self, snapshot: &ProcSnapshot) -> Result<Vec<ReclaimSwapEntry>, MigError> {
        Ok(reclaim_entries(snapshot))
    }
}

/// The target side: a frozen container session on `NodeId_B`.
pub trait MigTarget {
    fn arch(&self) -> MigArch;
    fn free_ram_mb(&self) -> u64;
    fn node_id(&self) -> [u8; 16];

    fn alloc_session(&mut self) -> u32;
    fn begin_session(&mut self, sid: u32, req: &BeginRequest) -> Result<(), MigError>;
    fn install_key(&mut self, sid: u32, generation: u32, key: [u8; 32]) -> Result<(), MigError>;
    fn stage_page(&mut self, sid: u32, seal: PageSeal<'_>) -> Result<(), MigError>;
    fn materialize_retiring_generation(
        &mut self,
        sid: u32,
        generation: u32,
    ) -> Result<usize, MigError>;
    fn install_segments(&mut self, _sid: u32, _bytes: &[u8]) -> Result<(), MigError> {
        Ok(())
    }
    fn install_snapshot(&mut self, sid: u32, snapshot: &ProcSnapshot) -> Result<(), MigError>;
    fn install_snapshot_raw(&mut self, sid: u32, raw: &[u8]) -> Result<(), MigError> {
        let snapshot = decode_snapshot_raw(raw).map_err(MigError::Target)?;
        self.install_snapshot(sid, &snapshot)
    }
    fn reclaim(
        &mut self,
        sid: u32,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        key: &[u8; 32],
    ) -> Result<RreclaimBatchHdr, MigError>;
    /// Complete fallible target validation before domstate Commit.
    fn validate_migration_state(
        &mut self,
        _sid: u32,
        _state: &MigratedSessionState,
        _results: &[ReclaimSwapResult],
    ) -> Result<(), MigError> {
        Ok(())
    }
    /// Prepared infallible target activation after domstate Commit.
    fn activate_migration_state(
        &mut self,
        _sid: u32,
        _state: &MigratedSessionState,
    ) -> Result<(), MigError> {
        Ok(())
    }
    fn commit(&mut self, sid: u32) -> Result<u32, MigError>;
    fn abort(&mut self, sid: u32, reason: &str) -> Result<(), MigError>;
    fn session_status(&self, sid: u32) -> Option<SessionStatus>;
    fn fault_decrypt(&mut self, sid: u32, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, MigError>;
}

/// Observable Abort outcome.  Thaw/rollback is permitted only for
/// `RolledBack` (Prepare never quorum-committed or a quorum-stored Abort for
/// this migration/request ID); every other outcome keeps the source fenced.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbortOutcome {
    RolledBack,
    Fenced,
    Indeterminate,
    Committed,
}

impl AbortOutcome {
    pub fn allows_rollback(self) -> bool {
        matches!(self, AbortOutcome::RolledBack)
    }
}

/// Certification boundary for a ticketed migration: quorum Prepare before
/// proof minting, authoritative ticketed LIVE_SWAP batches, quorum Commit
/// after all fallible validation, and quorum Abort on any pre-commit failure.
pub trait MigrationAuthority {
    fn prepare(
        &mut self,
        manifest: &MigratedSessionState,
        cfg: &MigrationConfig,
    ) -> Result<MigrationRecord, MigError>;
    fn mint_source_proof(
        &mut self,
        ticket: &MigrationRecord,
        src_node_id: [u8; 16],
        dst_node_id: [u8; 16],
        batch_nonce: u64,
    ) -> Result<[u8; 32], MigError>;
    fn reclaim(
        &mut self,
        ticket: &MigrationRecord,
        batch: &TreclaimBatchHdr,
        entries: &[ReclaimSwapEntry],
        proof: &[u8; 32],
    ) -> Result<(RreclaimBatchHdr, Vec<ReclaimSwapResult>), MigError>;
    fn commit(&mut self, ticket: &MigrationRecord) -> Result<(), MigError>;
    /// Reconcile/abort the transaction.  `ticket` is `None` when Prepare did
    /// not return a ticket; the authority still reconciles its fixed request
    /// IDs.  Only `AbortOutcome::RolledBack` permits target rollback and
    /// source thaw.
    fn abort(&mut self, ticket: Option<&MigrationRecord>, cfg: &MigrationConfig) -> AbortOutcome;
    /// Called after quorum Commit and before destination activation, to fetch
    /// the post-Commit authoritative adoption state (active handles, rotated
    /// ownership, version).  Default preserves local test authorities.
    fn finalize_state(&mut self, _manifest: &mut MigratedSessionState) -> Result<(), MigError> {
        Ok(())
    }
}

/// Run the pre-certified five-phase engine path. Production `migd` exposes only `migrate_ticketed`; this function remains a host-test seam.
pub fn migrate<S: MigSource, T: MigTarget>(
    source: &mut S,
    target: &mut T,
    cfg: &MigrationConfig,
) -> Result<MigrationOutcome, MigError> {
    // Phase 1: preflight.
    let sec_flags = source.sec_flags();
    if sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
        return Err(MigError::NonMigratablePrivateProcess { proc_sec_flags: sec_flags });
    }
    if source.arch() != target.arch() {
        return Err(MigError::ArchMismatch { source: source.arch(), target: target.arch() });
    }
    let need_bytes = source.ram_pages().saturating_mul(PAGE_SIZE as u64);
    let need_mb = need_bytes.div_ceil(1024 * 1024);
    if target.free_ram_mb() < need_mb {
        return Err(MigError::InsufficientTargetRam { need_mb, have_mb: target.free_ram_mb() });
    }
    let sid = target.alloc_session();
    let begin = BeginRequest {
        arch: source.arch(),
        pid: source.pid(),
        sec_flags,
        mm_epoch: source.mm_epoch(),
        ram_pages: source.ram_pages(),
    };
    if let Err(e) = target.begin_session(sid, &begin) {
        let _ = target.abort(sid, "begin rejected");
        return Err(e);
    }

    match run_body(source, target, sid, cfg) {
        Ok(mut outcome) => {
            outcome.sid = sid;
            Ok(outcome)
        }
        Err(e) => {
            // Phase 5 rollback: abort the target session, scrub every staged
            // frame, then thaw the source.  The source process never dies.
            let _ = target.abort(sid, &e.to_string());
            if source.frozen() {
                let _ = source.thaw();
            }
            Err(e)
        }
    }
}

struct Body {
    rounds: u32,
    rekeys: u32,
    rekey_drained_pages: u64,
    venti_skipped_pages: u64,
    reclaim_status: u16,
    handoff_entries: u16,
    handoff_proof: Option<[u8; 32]>,
    target_pid: u32,
    source_reaped: bool,
}

fn run_body<S: MigSource, T: MigTarget>(
    source: &mut S,
    target: &mut T,
    sid: u32,
    cfg: &MigrationConfig,
) -> Result<MigrationOutcome, MigError> {
    // Phase 2: iterative pre-copy.
    source.enable_dirty_log()?;
    let mut key0 = source.lane_key(0)?;
    let res = target.install_key(sid, 0, key0);
    key0.fill(0);
    core::hint::black_box(&key0);
    res?;
    let mut generation = 0u32;
    let mut packet_seq = 0u64;
    let mut packets_since_rekey = 0u32;
    let mut tracker = ConvergenceTracker::new(cfg.max_rounds, cfg.page_threshold);
    let mut body = Body {
        rounds: 0,
        rekeys: 0,
        rekey_drained_pages: 0,
        venti_skipped_pages: 0,
        reclaim_status: RECLAIM_STATUS_COMMITTED,
        handoff_entries: 0,
        handoff_proof: None,
        target_pid: 0,
        source_reaped: false,
    };

    target.install_segments(sid, &source.segments_wire()?)?;
    let mut round0_pages = Vec::new();
    for segment in source.segments() {
        if segment.seg_flags & (SEG_FLAG_VENTI_BACKED | SEG_FLAG_WRITE) != 0 {
            continue;
        }
        let end = segment
            .base_page
            .checked_add(segment.page_count)
            .ok_or_else(|| MigError::Source("segment range overflow".into()))?;
        round0_pages.extend(segment.base_page..end);
    }
    if !round0_pages.is_empty() {
        stage_round(
            source,
            target,
            sid,
            &round0_pages,
            0,
            cfg,
            &mut generation,
            &mut packet_seq,
            &mut packets_since_rekey,
            &mut body,
        )?;
    }
    let mut round = 0u16;
    loop {
        round = round.saturating_add(1);
        let harvest = source.harvest_dirty(round, false)?;
        let pages = filter_dirty(source, &harvest, &mut body.venti_skipped_pages)?;
        stage_round(
            source,
            target,
            sid,
            &pages,
            round,
            cfg,
            &mut generation,
            &mut packet_seq,
            &mut packets_since_rekey,
            &mut body,
        )?;
        body.rounds = round as u32;
        match tracker.evaluate_round(pages.len() as u64) {
            PreCopyDecision::ContinuePreCopy => continue,
            PreCopyDecision::EnterStopAndCopyConverged
            | PreCopyDecision::EnterStopAndCopyBounded => break,
        }
    }

    // Phase 3: stop-and-copy freeze.
    source.freeze()?;
    let final_round = round.saturating_add(1);
    let final_harvest = source.harvest_dirty(final_round, true)?;
    if final_harvest.header.flags & DIRTY_FLAG_FROZEN_FINAL == 0 {
        return Err(MigError::MissingFrozenFinal);
    }
    let final_pages = filter_dirty(source, &final_harvest, &mut body.venti_skipped_pages)?;
    stage_round(
        source,
        target,
        sid,
        &final_pages,
        final_round,
        cfg,
        &mut generation,
        &mut packet_seq,
        &mut packets_since_rekey,
        &mut body,
    )?;
    let snapshot = source.snapshot()?;
    match source.snapshot_raw()? {
        Some(raw) => target.install_snapshot_raw(sid, &raw)?,
        None => {
            if snapshot.identity.is_empty() {
                return Err(MigError::Source("proc_mig: snapshot requires a login identity".into()));
            }
            target.install_snapshot(sid, &snapshot)?
        }
    }

    // Phase 4: Treclaim(LIVE_SWAP) handover, batched up to the wire ceiling.
    let entries = reclaim_entries(&snapshot);
    let mut offset = 0usize;
    while offset < entries.len() {
        let end = (offset + MAX_RECLAIM_BATCH as usize).min(entries.len());
        let chunk = &entries[offset..end];
        let mut batch = TreclaimBatchHdr {
            flags: RECLAIM_FLAG_LIVE_SWAP,
            entry_count: chunk.len() as u16,
            batch_nonce: cfg
                .handoff_nonce
                .wrapping_add((offset / MAX_RECLAIM_BATCH as usize) as u64),
            src_node_id: source.node_id(),
            dst_node_id: target.node_id(),
            handoff_proof: [0u8; 32],
        };
        batch.handoff_proof = batch.compute_handoff_proof(&cfg.handoff_key);
        batch.validate()?;
        let reply = target.reclaim(sid, &batch, chunk, &cfg.handoff_key)?;
        if reply.batch_nonce != batch.batch_nonce {
            return Err(MigError::Target("Rreclaim batch nonce mismatch".into()));
        }
        if reply.status != RECLAIM_STATUS_COMMITTED {
            return Err(MigError::ReclaimAborted {
                status: reply.status,
                first_failed_idx: reply.first_failed_idx,
            });
        }
        if reply.committed_count != chunk.len() as u16 {
            return Err(MigError::ReclaimMismatch {
                expected: chunk.len() as u16,
                got: reply.committed_count,
            });
        }
        body.reclaim_status = reply.status;
        body.handoff_entries = body.handoff_entries.saturating_add(chunk.len() as u16);
        body.handoff_proof = Some(batch.handoff_proof);
        offset = end;
    }

    // Phase 5: commit.  Nothing fallible may run between target commit and the
    // source reap, or a rollback would abort an already-live target.
    if cfg.fail_before_commit {
        return Err(MigError::Target("ROLLBACK-INJECTED".into()));
    }
    body.target_pid = target.commit(sid)?;
    body.source_reaped = source.commit_and_reap().is_ok();
    let status = target
        .session_status(sid)
        .ok_or_else(|| MigError::Target("committed session vanished".into()))?;
    let stats = source.source_stats();
    Ok(MigrationOutcome {
        sid,
        target_pid: body.target_pid,
        rounds: body.rounds,
        status,
        rekeys: body.rekeys,
        rekey_drained_pages: body.rekey_drained_pages,
        venti_skipped_pages: body.venti_skipped_pages,
        reclaim_status: body.reclaim_status,
        handoff_entries: body.handoff_entries,
        handoff_proof: body.handoff_proof,
        revokes: stats.revokes,
        source_reaped: body.source_reaped,
        ticket_id: None,
        ticket_fingerprint: None,
        migrated_state_digest: None,
    })
}

/// Run the five phases through the certified ticketed transaction: quiesce
/// and snapshot, quorum Prepare, source-proof minting, authoritative ticketed
/// LIVE_SWAP batches with full result validation, target validation, quorum
/// Commit, then prepared target activation and source reap.
pub fn migrate_ticketed<S: MigSource, T: MigTarget, A: MigrationAuthority>(
    source: &mut S,
    target: &mut T,
    cfg: &MigrationConfig,
    authority: &mut A,
) -> Result<MigrationOutcome, MigError> {
    if cfg.export_id == [0u8; 16]
        || cfg.logical_session_id == [0u8; 16]
        || cfg.session_version == 0
    {
        return Err(MigError::Unsupported(
            "ticketed migration requires stable export/session identity/version".into(),
        ));
    }
    let sec_flags = source.sec_flags();
    if sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
        return Err(MigError::NonMigratablePrivateProcess { proc_sec_flags: sec_flags });
    }
    if source.arch() != target.arch() {
        return Err(MigError::ArchMismatch { source: source.arch(), target: target.arch() });
    }
    let need_bytes = source.ram_pages().saturating_mul(PAGE_SIZE as u64);
    let need_mb = need_bytes.div_ceil(1024 * 1024);
    if target.free_ram_mb() < need_mb {
        return Err(MigError::InsufficientTargetRam { need_mb, have_mb: target.free_ram_mb() });
    }
    let sid = target.alloc_session();
    let begin = BeginRequest {
        arch: source.arch(),
        pid: source.pid(),
        sec_flags,
        mm_epoch: source.mm_epoch(),
        ram_pages: source.ram_pages(),
    };
    if let Err(e) = target.begin_session(sid, &begin) {
        let _ = target.abort(sid, "begin rejected");
        return Err(e);
    }
    let mut prepared_ticket: Option<MigrationRecord> = None;
    match run_body_ticketed(source, target, sid, cfg, authority, &mut prepared_ticket) {
        Ok(mut outcome) => {
            outcome.sid = sid;
            Ok(outcome)
        }
        Err(e) => {
            if matches!(e, MigError::RecoveryRequired(_)) {
                // A lost Commit reply or any post-Commit failure leaves
                // ownership with the quorum/destination; never enter rollback.
                return Err(e);
            }
            match authority.abort(prepared_ticket.as_ref(), cfg) {
                AbortOutcome::RolledBack => {
                    let _ = target.abort(sid, &e.to_string());
                    if source.frozen() {
                        let _ = source.thaw();
                    }
                    Err(e)
                }
                AbortOutcome::Committed => Err(MigError::RecoveryRequired(format!(
                    "migration quorum-committed despite local error: {e}"
                ))),
                AbortOutcome::Fenced | AbortOutcome::Indeterminate => Err(e),
            }
        }
    }
}

fn run_body_ticketed<S: MigSource, T: MigTarget, A: MigrationAuthority>(
    source: &mut S,
    target: &mut T,
    sid: u32,
    cfg: &MigrationConfig,
    authority: &mut A,
    prepared_ticket: &mut Option<MigrationRecord>,
) -> Result<MigrationOutcome, MigError> {
    // Phases 2-3: pre-copy and stop-and-copy snapshot.
    source.enable_dirty_log()?;
    let mut key0 = source.lane_key(0)?;
    let res = target.install_key(sid, 0, key0);
    key0.fill(0);
    core::hint::black_box(&key0);
    res?;
    let mut generation = 0u32;
    let mut packet_seq = 0u64;
    let mut packets_since_rekey = 0u32;
    let mut tracker = ConvergenceTracker::new(cfg.max_rounds, cfg.page_threshold);
    let mut body = Body {
        rounds: 0,
        rekeys: 0,
        rekey_drained_pages: 0,
        venti_skipped_pages: 0,
        reclaim_status: RECLAIM_STATUS_COMMITTED,
        handoff_entries: 0,
        handoff_proof: None,
        target_pid: 0,
        source_reaped: false,
    };
    target.install_segments(sid, &source.segments_wire()?)?;
    let mut round0_pages = Vec::new();
    for segment in source.segments() {
        if segment.seg_flags & (SEG_FLAG_VENTI_BACKED | SEG_FLAG_WRITE) != 0 {
            continue;
        }
        let end = segment
            .base_page
            .checked_add(segment.page_count)
            .ok_or_else(|| MigError::Source("segment range overflow".into()))?;
        round0_pages.extend(segment.base_page..end);
    }
    if !round0_pages.is_empty() {
        stage_round(
            source,
            target,
            sid,
            &round0_pages,
            0,
            cfg,
            &mut generation,
            &mut packet_seq,
            &mut packets_since_rekey,
            &mut body,
        )?;
    }
    let mut round = 0u16;
    loop {
        round = round.saturating_add(1);
        let harvest = source.harvest_dirty(round, false)?;
        let pages = filter_dirty(source, &harvest, &mut body.venti_skipped_pages)?;
        stage_round(
            source,
            target,
            sid,
            &pages,
            round,
            cfg,
            &mut generation,
            &mut packet_seq,
            &mut packets_since_rekey,
            &mut body,
        )?;
        body.rounds = round as u32;
        match tracker.evaluate_round(pages.len() as u64) {
            PreCopyDecision::ContinuePreCopy => continue,
            PreCopyDecision::EnterStopAndCopyConverged
            | PreCopyDecision::EnterStopAndCopyBounded => break,
        }
    }
    source.freeze()?;
    let final_round = round.saturating_add(1);
    let final_harvest = source.harvest_dirty(final_round, true)?;
    if final_harvest.header.flags & DIRTY_FLAG_FROZEN_FINAL == 0 {
        return Err(MigError::MissingFrozenFinal);
    }
    let final_pages = filter_dirty(source, &final_harvest, &mut body.venti_skipped_pages)?;
    stage_round(
        source,
        target,
        sid,
        &final_pages,
        final_round,
        cfg,
        &mut generation,
        &mut packet_seq,
        &mut packets_since_rekey,
        &mut body,
    )?;
    let snapshot = source.snapshot()?;
    match source.snapshot_raw()? {
        Some(raw) => target.install_snapshot_raw(sid, &raw)?,
        None => {
            if snapshot.identity.is_empty() {
                return Err(MigError::Source("proc_mig: snapshot requires a login identity".into()));
            }
            target.install_snapshot(sid, &snapshot)?
        }
    }

    // Quiesce complete: build the complete manifest and quorum-commit
    // Prepare before minting any source proof or touching the certified export.
    let mut manifest = MigratedSessionState::from_snapshot(
        cfg.export_id,
        cfg.logical_session_id,
        cfg.session_version,
        &snapshot.fds,
        source.migration_streams(),
        source.migration_leases(&snapshot),
        source.migration_quota(),
        source.migration_replay(),
    );
    source.apply_migration_state(&mut manifest)?;
    if source.certified_state_required() {
        if let Some(issue) = source.certified_state_issue() {
            return Err(MigError::Source(format!("certified production state: {issue}")));
        }
        if manifest.streams.is_empty()
            || manifest.leases.is_empty()
            || (manifest.quota.byte_debt == 0
                && manifest.quota.op_debt == 0
                && manifest.quota.reservation_id == [0u8; 16])
            || (manifest.replay.records.is_empty() && manifest.replay.high_water_mark == 0)
        {
            return Err(MigError::Source(
                "certified production state lacks required stream/lease/quota/replay state".into(),
            ));
        }
    }
    let state_digest = manifest.fid_stream_state_digest();
    let ticket = authority.prepare(&manifest, cfg)?;
    if ticket.state != MigrationState::Prepared
        || ticket.export_id != cfg.export_id
        || ticket.logical_session_id != cfg.logical_session_id
        || ticket.expected_session_version != cfg.session_version
        || ticket.fid_stream_state_digest != state_digest
        || ticket.batch_nonce != cfg.handoff_nonce
    {
        return Err(MigError::Target("migration ticket does not bind the manifest".into()));
    }
    *prepared_ticket = Some(ticket.clone());

    let entries = source.migration_entries(&snapshot)?;
    let mut offset = 0usize;
    let mut validated_results = Vec::new();
    while offset < entries.len() {
        let end = (offset + MAX_RECLAIM_BATCH as usize).min(entries.len());
        let chunk = &entries[offset..end];
        let mut batch = TreclaimBatchHdr {
            flags: RECLAIM_FLAG_LIVE_SWAP,
            entry_count: chunk.len() as u16,
            batch_nonce: cfg
                .handoff_nonce
                .wrapping_add((offset / MAX_RECLAIM_BATCH as usize) as u64),
            src_node_id: source.node_id(),
            dst_node_id: target.node_id(),
            handoff_proof: [0u8; 32],
        };
        batch.handoff_proof = authority.mint_source_proof(
            &ticket,
            source.node_id(),
            target.node_id(),
            batch.batch_nonce,
        )?;
        batch.validate()?;
        let (reply, results) = authority.reclaim(&ticket, &batch, chunk, &batch.handoff_proof)?;
        if reply.batch_nonce != batch.batch_nonce {
            return Err(MigError::Target("Rreclaim batch nonce mismatch".into()));
        }
        if reply.status != RECLAIM_STATUS_COMMITTED {
            return Err(MigError::ReclaimAborted {
                status: reply.status,
                first_failed_idx: reply.first_failed_idx,
            });
        }
        if reply.committed_count != chunk.len() as u16 || results.len() != chunk.len() {
            return Err(MigError::ReclaimMismatch {
                expected: chunk.len() as u16,
                got: reply.committed_count,
            });
        }
        for (entry, result) in chunk.iter().zip(results.iter()) {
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
        validated_results.extend(results);
        body.reclaim_status = reply.status;
        body.handoff_entries = body.handoff_entries.saturating_add(chunk.len() as u16);
        body.handoff_proof = Some(batch.handoff_proof);
        offset = end;
    }

    // Complete every fallible local validation before quorum Commit.
    target.validate_migration_state(sid, &manifest, &validated_results)?;
    if cfg.fail_before_commit {
        return Err(MigError::Target("ROLLBACK-INJECTED".into()));
    }
    authority.commit(&ticket)?;
    // After Commit: only prepared target activation and source reap.  Every
    // error here is recovery-required: never roll back a committed migration.
    let post_commit = |e: MigError| {
        MigError::RecoveryRequired(format!(
            "domstate Commit succeeded; destination/source ownership preserved: {e}"
        ))
    };
    authority
        .finalize_state(&mut manifest)
        .map_err(&post_commit)?;
    target
        .activate_migration_state(sid, &manifest)
        .map_err(&post_commit)?;
    body.target_pid = target.commit(sid).map_err(&post_commit)?;
    source.commit_and_reap().map_err(|e| {
        post_commit(MigError::Source(format!(
            "source reap failed (source_reaped=false): {e}"
        )))
    })?;
    body.source_reaped = true;
    let status = target
        .session_status(sid)
        .ok_or_else(|| MigError::Target("committed session vanished".into()))
        .map_err(&post_commit)?;
    let stats = source.source_stats();
    Ok(MigrationOutcome {
        sid,
        target_pid: body.target_pid,
        rounds: body.rounds,
        status,
        rekeys: body.rekeys,
        rekey_drained_pages: body.rekey_drained_pages,
        venti_skipped_pages: body.venti_skipped_pages,
        reclaim_status: body.reclaim_status,
        handoff_entries: body.handoff_entries,
        handoff_proof: body.handoff_proof,
        revokes: stats.revokes,
        source_reaped: body.source_reaped,
        ticket_id: Some(ticket.migration_id),
        ticket_fingerprint: Some(ticket.live_swap_request_fingerprint),
        migrated_state_digest: Some(state_digest),
    })
}

#[allow(clippy::too_many_arguments)]
fn stage_round<S: MigSource, T: MigTarget>(
    source: &mut S,
    target: &mut T,
    sid: u32,
    pages: &[u64],
    round: u16,
    cfg: &MigrationConfig,
    generation: &mut u32,
    packet_seq: &mut u64,
    packets_since_rekey: &mut u32,
    body: &mut Body,
) -> Result<(), MigError> {
    let batch_max = cfg.bulk_batch_max_pages.clamp(1, crate::policy::BULK_BATCH_MAX_PAGES);
    for run in coalesce_dirty_runs(pages) {
        let mut offset = 0usize;
        while offset < run.page_count {
            let count = (run.page_count - offset).min(batch_max);
            let seq_nonce = *packet_seq;
            *packet_seq = packet_seq.wrapping_add(1);
            for i in 0..count {
                let vpage = run
                    .start_vpage
                    .checked_add((offset + i) as u64)
                    .ok_or_else(|| MigError::Source("dirty vpage overflow".into()))?;
                let mut page = source.read_page(vpage)?;
                let seal = PageSeal {
                    vpage,
                    plaintext: &page,
                    session_id: sid,
                    key_generation: *generation,
                    seq_nonce,
                    pkt_page_idx: i as u16,
                    round,
                };
                let staged = target.stage_page(sid, seal);
                page.fill(0);
                core::hint::black_box(&page);
                staged?;
            }
            *packets_since_rekey = packets_since_rekey.saturating_add(1);
            if cfg.rekey_after_packets > 0 && *packets_since_rekey >= cfg.rekey_after_packets {
                let drained = target.materialize_retiring_generation(sid, *generation)?;
                body.rekey_drained_pages = body.rekey_drained_pages.saturating_add(drained as u64);
                let next = source.advance_lane_generation()?;
                if next != generation.wrapping_add(1) {
                    return Err(MigError::Source(format!(
                        "lane generation advanced to {next}, expected {}",
                        generation.wrapping_add(1)
                    )));
                }
                let mut next_key = source.lane_key(next)?;
                let installed = target.install_key(sid, next, next_key);
                next_key.fill(0);
                core::hint::black_box(&next_key);
                installed?;
                *generation = next;
                *packets_since_rekey = 0;
                body.rekeys = body.rekeys.saturating_add(1);
            }
            offset += count;
        }
    }
    Ok(())
}

fn filter_dirty<S: MigSource>(
    source: &S,
    harvest: &DirtyHarvest,
    skipped: &mut u64,
) -> Result<Vec<u64>, MigError> {
    harvest.header.validate()?;
    DirtySegmentDesc::validate_set(&harvest.segments)?;
    if harvest.header.segment_count as usize != harvest.segments.len() {
        return Err(MigError::Source("segment table length does not match header".into()));
    }
    if harvest.header.mm_epoch != source.mm_epoch() {
        return Err(MigError::Source("dirty map mm_epoch does not match".into()));
    }
    if harvest.header.proc_sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
        return Err(MigError::NonMigratablePrivateProcess {
            proc_sec_flags: harvest.header.proc_sec_flags,
        });
    }
    let segments = source.segments();
    DirtySegmentDesc::validate_set(segments)?;
    let mut venti_ranges = Vec::new();
    for segment in segments {
        if segment.seg_flags & SEG_FLAG_VENTI_BACKED != 0 {
            if !source.venti_score_valid(segment)? {
                return Err(MigError::VentiScoreMismatch { base_page: segment.base_page });
            }
            let end = segment
                .base_page
                .checked_add(segment.page_count)
                .ok_or_else(|| MigError::Source("segment range overflow".into()))?;
            venti_ranges.push((segment.base_page, end));
        }
    }
    let mut pages = Vec::with_capacity(harvest.dirty_vpages.len());
    for &vpage in &harvest.dirty_vpages {
        if venti_ranges.iter().any(|(start, end)| vpage >= *start && vpage < *end) {
            *skipped = skipped.saturating_add(1);
            continue;
        }
        pages.push(vpage);
    }
    pages.sort_unstable();
    pages.dedup();
    Ok(pages)
}

pub fn decode_snapshot_raw(raw: &[u8]) -> Result<ProcSnapshot, String> {
    if raw.len() < ProcSnapHeader::LEN {
        return Err("shorter than ProcSnapHeader".into());
    }
    let limit = MAX_SNAP_BYTES;
    if raw.len() > limit as usize {
        return Err(format!(
            "snapshot is {} bytes, over the {limit}-byte one-write limit",
            raw.len()
        ));
    }
    let (header, identity_len) = ProcSnapHeader::decode_with_identity(raw).map_err(|e| match e {
        port::migration_wire::MigWireError::NonMigratablePrivateProcess => {
            port::proc_mig::NON_MIGRATABLE.to_string()
        }
        _ => format!("{e:?}"),
    })?;
    let total = header.total_len(identity_len);
    if total > u64::from(limit) {
        return Err(format!(
            "snapshot is {total} bytes, over the {limit}-byte one-write limit"
        ));
    }
    if (raw.len() as u64) < total {
        return Err(format!(
            "snapshot is {total} bytes but the write carried {}; it must arrive in one write of at most {limit} bytes",
            raw.len()
        ));
    }
    let (data, _) = decode_proc_snap(raw).map_err(|e| e.to_string())?;
    let identity = snapshot_login(raw).map_err(|e| e.to_string())?.to_vec();
    snapshot_from_data(&header, raw, data, identity)
}

fn snapshot_from_data(
    header: &ProcSnapHeader,
    raw: &[u8],
    data: ProcSnapData,
    identity: Vec<u8>,
) -> Result<ProcSnapshot, String> {
    let ns_start = ProcSnapHeader::LEN
        .checked_add(header.ureg_blob_bytes as usize)
        .and_then(|at| at.checked_add(header.fd_count as usize * SnapFdRecord::LEN))
        .ok_or_else(|| "invalid snapshot envelope".to_string())?;
    let ns_end = ns_start
        .checked_add(header.ns_blob_bytes as usize)
        .ok_or_else(|| "invalid snapshot envelope".to_string())?;
    if ns_end > raw.len() || ns_end != header.data_len() as usize {
        return Err("invalid snapshot envelope".into());
    }
    let threads = data
        .threads
        .into_iter()
        .map(|t| ThreadUreg { tid: t.slot, ureg: t.regs, fpu: t.stack })
        .collect();
    Ok(ProcSnapshot {
        header: *header,
        threads,
        fds: data.fds,
        ns_blob: raw[ns_start..ns_end].to_vec(),
        gpu: None,
        vm: None,
        identity,
    })
}

pub fn encode_snapshot_raw(snapshot: &ProcSnapshot) -> Result<Vec<u8>, String> {
    let mut ns_mounts = Vec::with_capacity(snapshot.header.ns_mount_count as usize);
    let mut at = 0usize;
    for _ in 0..snapshot.header.ns_mount_count {
        if at >= snapshot.ns_blob.len() {
            return Err("truncated snapshot mounts".into());
        }
        let mount = NsMountEntry::decode(&snapshot.ns_blob[at..]).map_err(|e| e.to_string())?;
        at = at
            .checked_add(mount.wire_len())
            .ok_or_else(|| "invalid snapshot envelope".to_string())?;
        if at > snapshot.ns_blob.len() {
            return Err("truncated snapshot mounts".into());
        }
        ns_mounts.push(mount);
    }
    let ext = if at < snapshot.ns_blob.len() {
        Some(SnapProcExt::decode(&snapshot.ns_blob[at..])?)
    } else {
        None
    };
    let data = ProcSnapData {
        arch: snapshot.header.arch,
        pid: snapshot.header.pid,
        sec_flags: snapshot.header.proc_sec_flags,
        frozen: true,
        threads: snapshot
            .threads
            .iter()
            .map(|t| ProcSnapThread {
                slot: t.tid,
                regs: t.ureg.clone(),
                stack: t.fpu.clone(),
            })
            .collect(),
        fds: snapshot.fds.clone(),
        ns_mounts,
        ext,
    };
    encode_proc_snap(&data, &snapshot.identity).map_err(|e| e.to_string())
}

pub(crate) fn reclaim_entries(snapshot: &ProcSnapshot) -> Vec<ReclaimSwapEntry> {
    let mut entries = Vec::new();
    for record in &snapshot.fds {
        if let SnapFdPayload::Stateful { handle, lease_generation, volatility, .. } = record.payload
        {
            entries.push(ReclaimSwapEntry {
                fgrp_fd: record.fd,
                volatility,
                requested_lease_mode: 1,
                handle,
                expected_lease_gen: lease_generation,
            });
        }
    }
    entries
}
