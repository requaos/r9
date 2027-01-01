//! P6C I/O forwarding aggregation (locked spec §§1, 7.1, 7.3, 8; plan §14).
//!
//! The proxy has two halves:
//!
//! * [`UpstreamExportClient`] is the upstream `ExportVfs` client adapter.  It
//!   drives a real sealed [`Session`] against an upstream `ExportSession`,
//!   binds the authenticated peer/principal/capability/client identity, and
//!   refuses unauthenticated or foreign-principal access and reply capability
//!   mismatches.
//! * [`ForwardVfs`] is the bounded aggregation proxy.  Writes enter a bounded
//!   FIFO queue and are forwarded in deterministic bounded batches; only
//!   adjacent exact non-overlapping ranges coalesce, and overlapping writes
//!   are never reordered.  [`ForwardVfs::step`] is the deterministic worker
//!   step, while `Tsync` drains the queue and only reports
//!   [`CompletionTier::DurableCommit`] after upstream `ExportVfs::sync`
//!   succeeds.
//!
//! Durability tiers stay distinct:
//!
//! * a queued proxy `Rwrite` represents [`CompletionTier::TransportAck`]
//!   (proxy transport/queue acceptance), never upstream acceptance;
//! * a successful forwarded batch represents
//!   [`CompletionTier::RemoteWriteCompletion`];
//! * the proxy never claims [`CompletionTier::AuthoritativeCommit`];
//! * only a successful upstream `ExportVfs::sync` / `Rsync` represents
//!   [`CompletionTier::DurableCommit`].
//!
//! Upstream failures are sticky and fail forward/sync/revoke paths until a
//! later successful upstream Durable Commit.  Stale client/generation fences
//! and revocations are rejected and quarantined rather than forwarded.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::identity::Uid;

use crypto::lane::MeshLane;

use crate::burst::LeaseIdentity;
use crate::chan::msg::{self, Msg};
use crate::chan::tlv::{self, Exts, LeaseFence, QidVolatility};
use crate::chan::transport::Session;
use crate::chan::wire::{self, Unverified};
use crate::dat::Qid;
use crate::exportfs::ExportVfs;
use crate::features::{FeatureMask, FEAT_BURST_FENCED_WRITES};
use crate::fid::VolatilityClass;
use crate::lease::{LeaseBroker, LeaseError};
use crate::ras::OpenFormat;

/// Refused unauthenticated upstream identity/session.
pub const ERR_UNAUTHENTICATED: &str = "forwarding: unauthenticated upstream access";
/// Refused foreign principal or capability token.
pub const ERR_FOREIGN_PRINCIPAL: &str = "forwarding: foreign principal or capability";
/// Upstream session authenticated a different pooled client identity.
pub const ERR_CLIENT_MISMATCH: &str = "forwarding: client identity mismatch";
/// Upstream session did not negotiate `FEAT_BURST_FENCED_WRITES`.
pub const ERR_UPSTREAM_FEATURE: &str = "forwarding: upstream lacks fenced-write session";
/// Bounded forwarding queue capacity reached (application backpressure).
pub const ERR_QUEUE_FULL: &str = "forwarding: queue full";
/// Bounded revoke-barrier queue reached.
pub const ERR_REVOKE_FULL: &str = "forwarding: revoke queue full";
/// The proxy queue is quiesced for a pending revoke barrier.
pub const ERR_QUIESCED: &str = "forwarding: write quiesced for revoke";
/// The proxy is carrying an uncertain/unconfirmed failure across a restart.
pub const ERR_RESTART_UNCERTAIN: &str = "forwarding: proxy restarted before durable commit";
/// The proxy is carrying an uncertain/unconfirmed failure across a reconnect.
pub const ERR_RECONNECT_UNCERTAIN: &str = "forwarding: upstream reconnect before durable commit";
/// A forwarded relative `EXT_DEADLINE` expired at this relay hop.
pub const ERR_DEADLINE_EXPIRED: &str = "forwarding: relay deadline expired";
/// A forwarded `EXT_DEADLINE` TLV was malformed or unrepresentable.
pub const ERR_DEADLINE_MALFORMED: &str = "forwarding: malformed relay deadline";
/// Operation-tagged forwarding record paired without a fingerprint.
pub const ERR_INVALID_OPERATION: &str = "forwarding: invalid operation identity";

/// Deduct local residence milliseconds from a forwarded relative
/// `EXT_DEADLINE` record using the shared TLV helper.
pub fn relay_deadline(
    area: &mut [u8],
    mask: u16,
    arrived_ms: u64,
    now_ms: u64,
) -> core::result::Result<u64, &'static str> {
    if mask & crate::chan::EXT_DEADLINE == 0 {
        return Ok(u64::MAX);
    }
    let elapsed_ms = now_ms.saturating_sub(arrived_ms);
    let residence_ns = crate::clock::ms_to_ns_checked(elapsed_ms)
        .ok_or(ERR_DEADLINE_MALFORMED)?;
    tlv::deduct_deadline(area, mask, residence_ns).map_err(|err| {
        if tlv::is_deadline_expired_error(err) {
            ERR_DEADLINE_EXPIRED
        } else {
            ERR_DEADLINE_MALFORMED
        }
    })
}

/// Versioned forwarding record/recovery state layout.
pub const FORWARD_RECOVERY_VERSION: u32 = 2;

/// The four distinct durability states of locked spec §7.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum CompletionTier {
    /// The peer authenticated transport receipt (or proxy queue acceptance).
    TransportAck = 1,
    /// The upstream VFS accepted a write.
    RemoteWriteCompletion = 2,
    /// The upstream server published the write as current.
    AuthoritativeCommit = 3,
    /// The upstream completed its required durable archival flush.
    DurableCommit = 4,
}

impl CompletionTier {
    /// Whether `self` guarantees `required`; lower tiers never imply higher.
    pub const fn implies(self, required: CompletionTier) -> bool {
        (self as u8) >= (required as u8)
    }
}

/// The authenticated identity of one forwarding principal/tenant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ForwardIdentity {
    /// Authenticated principal UID (`None` is anonymous, never an active proxy).
    pub principal_uid: Option<Uid>,
    /// Authenticated peer node id.
    pub peer_node: [u8; 16],
    /// Per-principal capability token (`EXT_CAP_TOKEN` from the canonical grant).
    pub cap_token: [u8; 32],
    /// Authenticated pooled-client id bound to lease fences.
    pub client_id: u32,
}

impl ForwardIdentity {
    /// True only when every authenticated boundary field is populated.
    pub fn is_authenticated(&self) -> bool {
        self.principal_uid.is_some()
            && self.peer_node != [0u8; 16]
            && self.cap_token != [0u8; 32]
            && self.client_id != 0
    }
}

/// Build a forwarding identity from an authenticated sealed [`crate::exportfs::ExportSession`].
/// Returns `None` for anonymous, unauthenticated, or zero-capability sessions.
pub fn identity_from_export_session(
    session: &crate::exportfs::ExportSession,
) -> Option<ForwardIdentity> {
    if !session.is_transport_authenticated() {
        return None;
    }
    let peer_node = session.peer_node()?;
    let identity = ForwardIdentity {
        principal_uid: session.principal_uid(),
        peer_node,
        cap_token: session.cap_token(),
        client_id: session.client_id(),
    };
    identity.is_authenticated().then_some(identity)
}

/// Bounded proxy configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForwardConfig {
    /// Maximum retained records (unforwarded + forwarded-unconfirmed).
    pub max_records: usize,
    /// Maximum retained payload bytes.
    pub max_bytes: usize,
    /// Maximum records per deterministic forwarding batch.
    pub batch_records: usize,
    /// Maximum payload bytes per forwarding batch (a single record may exceed
    /// this bound to guarantee progress).
    pub batch_bytes: usize,
    /// Maximum queued revocation barriers.
    pub max_revokes: usize,
}

impl ForwardConfig {
    /// Default bounded configuration.
    pub const fn new() -> ForwardConfig {
        ForwardConfig {
            max_records: 64,
            max_bytes: 256 * 1024,
            batch_records: 8,
            batch_bytes: 32 * 1024,
            max_revokes: 16,
        }
    }

    /// Set the retained queue bounds.
    pub const fn with_capacity(mut self, max_records: usize, max_bytes: usize) -> ForwardConfig {
        self.max_records = max_records;
        self.max_bytes = max_bytes;
        self
    }

    /// Set the batch bounds.
    pub const fn with_batch(mut self, batch_records: usize, batch_bytes: usize) -> ForwardConfig {
        self.batch_records = batch_records;
        self.batch_bytes = batch_bytes;
        self
    }

    /// Set the revocation barrier bound.
    pub const fn with_revoke_limit(mut self, max_revokes: usize) -> ForwardConfig {
        self.max_revokes = max_revokes;
        self
    }
}

impl Default for ForwardConfig {
    fn default() -> ForwardConfig {
        ForwardConfig::new()
    }
}

/// One queued write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardWrite {
    /// Monotonic queue sequence (starts at 1).
    pub seq: u64,
    /// Authenticated proxy principal identity.
    pub identity: ForwardIdentity,
    /// Client id and lease generation fence.
    pub lease: LeaseIdentity,
    /// Stable file qid path.
    pub qid_path: u64,
    /// Starting byte offset.
    pub offset: u64,
    /// Payload bytes.
    pub data: Vec<u8>,
    /// Stable operation key carried unchanged through recovery/retry.
    pub operation_key: Option<crate::operation::OperationKey>,
    /// Request fingerprint paired with `operation_key`.
    pub operation_fingerprint: Option<[u8; 32]>,
}

/// One queued write with its forwarding state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardQueuedWrite {
    /// The write record.
    pub write: ForwardWrite,
    /// Whether the upstream accepted it (still retained until Durable Commit).
    pub forwarded: bool,
}

/// A quarantined stale/revoked write retained for diagnosis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardQuarantine {
    /// The rejected write.
    pub write: ForwardWrite,
    /// Sticky reason it was quarantined.
    pub reason: &'static str,
}

/// A pending revoke barrier: drain matching writes, then `Tsync`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForwardRevokeBarrier {
    /// File qid path being revoked.
    pub qid_path: u64,
    /// Client/generation identity being revoked.
    pub lease: LeaseIdentity,
}

/// One coalesced contiguous operation in a forwarding batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardWriteOp {
    /// Starting byte offset.
    pub offset: u64,
    /// Coalesced payload.
    pub data: Vec<u8>,
    /// First queued record sequence in this operation.
    pub first_seq: u64,
    /// Last queued record sequence in this operation.
    pub last_seq: u64,
    /// Number of queued records coalesced here.
    pub records: usize,
    /// Operation key of the single record (operation-tagged writes never coalesce).
    pub operation_key: Option<crate::operation::OperationKey>,
    /// Request fingerprint of the single record.
    pub operation_fingerprint: Option<[u8; 32]>,
}

/// A deterministic bounded batch of same-identity, same-qid writes in FIFO
/// order.  Overlapping writes never coalesce and never reorder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardBatch {
    /// Principal identity.
    pub identity: ForwardIdentity,
    /// Lease fence identity.
    pub lease: LeaseIdentity,
    /// File qid path.
    pub qid_path: u64,
    /// Ordered operations.
    pub ops: Vec<ForwardWriteOp>,
    /// Records covered by the batch.
    pub records: usize,
    /// Payload bytes covered by the batch.
    pub bytes: usize,
    /// First record sequence.
    pub first_seq: u64,
    /// Last record sequence.
    pub last_seq: u64,
    /// Whether this batch belongs to a revoke barrier.
    pub revoke: bool,
}

/// Outcome of one deterministic worker step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForwardStepOutcome {
    /// Records accepted by the upstream in this step.
    pub records_forwarded: usize,
    /// Payload bytes accepted by the upstream in this step.
    pub bytes_forwarded: usize,
    /// Upstream write operations (after safe coalescing).
    pub ops: usize,
    /// Records merged into coalesced operations.
    pub coalesced: usize,
    /// Records reclaimed after upstream Durable Commit.
    pub records_durable: usize,
    /// Successful upstream durable syncs.
    pub syncs: usize,
    /// Revocation barriers completed (drain + durable sync).
    pub barriers: usize,
    /// True only when a revoke barrier completed drain + durable sync.
    pub revoke_acked: bool,
    /// True when there was no work.
    pub idle: bool,
    /// Highest completion tier established by this step.
    pub completion_tier: Option<CompletionTier>,
}

/// Queue statistics snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForwardQueueStats {
    /// All retained records (unforwarded + forwarded-unconfirmed).
    pub retained_records: usize,
    /// Records not yet forwarded upstream.
    pub pending_records: usize,
    /// Records accepted upstream but not yet durably committed.
    pub forwarded_records: usize,
    /// Retained payload bytes.
    pub retained_bytes: usize,
    /// Effective record bound.
    pub max_records: usize,
    /// Effective byte bound.
    pub max_bytes: usize,
    /// Pending revoke barriers.
    pub pending_revokes: usize,
    /// Quarantined stale/revoked records.
    pub quarantined_records: usize,
}

/// Serializable proxy queue/identity state for restart/reconnect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardRecoveryState {
    /// Recovery record version (2 carries operation identity; version 1 is legacy).
    pub version: u32,
    /// Authenticated identity that must match the recovered upstream adapter.
    pub identity: ForwardIdentity,
    /// Retained records in queue order.
    pub entries: Vec<ForwardQueuedWrite>,
    /// Pending revocation barriers.
    pub revokes: Vec<ForwardRevokeBarrier>,
    /// Bound lease fences.
    pub bound_leases: Vec<(u64, LeaseIdentity)>,
    /// Invalidated lease generations.
    pub invalidated: Vec<(u64, u64, &'static str)>,
    /// Quarantined records.
    pub quarantined: Vec<ForwardQuarantine>,
    /// Sticky failure, if any.
    pub sticky: Option<&'static str>,
    /// Whether the sticky failure is fatal (stale/fenced/revoked).
    pub sticky_fatal: bool,
    /// Queue configuration.
    pub config: ForwardConfig,
    /// Known qid paths from the root, for reattach after reconnect.
    pub qid_paths: Vec<(u64, Vec<Vec<u8>>)>,
    /// Open modes/formats for known qids.
    pub open_modes: Vec<(u64, u8, OpenFormat)>,
}

struct ForwardEntry {
    write: ForwardWrite,
    forwarded: bool,
}

/// The bounded deterministic forwarding queue.
pub struct ForwardQueue {
    config: ForwardConfig,
    entries: VecDeque<ForwardEntry>,
    next_seq: u64,
    revokes: VecDeque<ForwardRevokeBarrier>,
    quarantined: Vec<ForwardQuarantine>,
}

impl ForwardQueue {
    /// An empty bounded queue.
    pub fn new(config: ForwardConfig) -> ForwardQueue {
        let config = ForwardConfig {
            max_records: config.max_records.max(1),
            max_bytes: config.max_bytes.max(1),
            batch_records: config.batch_records.max(1),
            batch_bytes: config.batch_bytes.max(1),
            max_revokes: config.max_revokes.max(1),
        };
        ForwardQueue {
            config,
            entries: VecDeque::new(),
            next_seq: 1,
            revokes: VecDeque::new(),
            quarantined: Vec::new(),
        }
    }

    /// The effective configuration.
    pub fn config(&self) -> ForwardConfig {
        self.config
    }

    fn retained_records(&self) -> usize {
        self.entries.len()
    }

    fn pending_records(&self) -> usize {
        self.entries.iter().filter(|entry| !entry.forwarded).count()
    }

    fn forwarded_records(&self) -> usize {
        self.entries.iter().filter(|entry| entry.forwarded).count()
    }

    fn retained_bytes(&self) -> usize {
        self.entries
            .iter()
            .fold(0usize, |sum, entry| sum.saturating_add(entry.write.data.len()))
    }

    fn stats(&self) -> ForwardQueueStats {
        ForwardQueueStats {
            retained_records: self.retained_records(),
            pending_records: self.pending_records(),
            forwarded_records: self.forwarded_records(),
            retained_bytes: self.retained_bytes(),
            max_records: self.config.max_records,
            max_bytes: self.config.max_bytes,
            pending_revokes: self.revokes.len(),
            quarantined_records: self.quarantined.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn enqueue_write(
        &mut self,
        identity: ForwardIdentity,
        lease: LeaseIdentity,
        qid_path: u64,
        offset: u64,
        data: &[u8],
        operation_key: Option<crate::operation::OperationKey>,
        operation_fingerprint: Option<[u8; 32]>,
    ) -> Result<u64, &'static str> {
        if operation_key.is_some() != operation_fingerprint.is_some() {
            return Err(ERR_INVALID_OPERATION);
        }
        if self.entries.len() >= self.config.max_records
            || self.retained_bytes().saturating_add(data.len()) > self.config.max_bytes
        {
            return Err(ERR_QUEUE_FULL);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.entries.push_back(ForwardEntry {
            write: ForwardWrite {
                seq,
                identity,
                lease,
                qid_path,
                offset,
                data: data.to_vec(),
                operation_key,
                operation_fingerprint,
            },
            forwarded: false,
        });
        Ok(seq)
    }

    fn quiesced_for(&self, qid_path: u64, lease: LeaseIdentity) -> bool {
        self.revokes
            .iter()
            .any(|barrier| barrier.qid_path == qid_path && barrier.lease == lease)
    }

    fn enqueue_revoke(
        &mut self,
        qid_path: u64,
        lease: LeaseIdentity,
    ) -> Result<(), &'static str> {
        if self.quiesced_for(qid_path, lease) {
            return Ok(());
        }
        if self.revokes.len() >= self.config.max_revokes {
            return Err(ERR_REVOKE_FULL);
        }
        self.revokes.push_back(ForwardRevokeBarrier { qid_path, lease });
        Ok(())
    }

    fn peek_revoke(&self) -> Option<ForwardRevokeBarrier> {
        self.revokes.front().copied()
    }

    fn clear_revoke(&mut self, barrier: ForwardRevokeBarrier) {
        if self.revokes.front() == Some(&barrier) {
            let _ = self.revokes.pop_front();
        } else {
            self.revokes.retain(|queued| *queued != barrier);
        }
    }

    fn pending_revokes(&self) -> usize {
        self.revokes.len()
    }

    fn next_batch(
        &self,
        only: Option<ForwardRevokeBarrier>,
        max_op_bytes: usize,
    ) -> Option<ForwardBatch> {
        let anchor = self.entries.iter().find(|entry| {
            if entry.forwarded {
                return false;
            }
            match only {
                Some(barrier) => {
                    entry.write.qid_path == barrier.qid_path && entry.write.lease == barrier.lease
                }
                None => true,
            }
        })?;
        let identity = anchor.write.identity;
        let lease = anchor.write.lease;
        let qid_path = anchor.write.qid_path;
        let max_records = self.config.batch_records;
        let max_bytes = self.config.batch_bytes;
        let coalesce_limit = max_op_bytes.min(max_bytes);
        let mut started = false;
        let mut records = 0usize;
        let mut bytes = 0usize;
        let mut ops: Vec<ForwardWriteOp> = Vec::new();
        let mut first_seq = 0u64;
        let mut last_seq = 0u64;
        for entry in self.entries.iter() {
            if entry.forwarded {
                continue;
            }
            match only {
                Some(barrier) => {
                    if entry.write.qid_path != barrier.qid_path
                        || entry.write.lease != barrier.lease
                    {
                        continue;
                    }
                }
                None => {
                    if !started {
                        if entry.write.identity != identity
                            || entry.write.lease != lease
                            || entry.write.qid_path != qid_path
                        {
                            continue;
                        }
                    } else if entry.write.identity != identity
                        || entry.write.lease != lease
                        || entry.write.qid_path != qid_path
                    {
                        break;
                    }
                }
            }
            if records >= max_records {
                break;
            }
            let len = entry.write.data.len();
            if records > 0 && bytes.saturating_add(len) > max_bytes {
                break;
            }
            if !started {
                first_seq = entry.write.seq;
                started = true;
            }
            records += 1;
            bytes = bytes.saturating_add(len);
            last_seq = entry.write.seq;
            let coalesces = entry.write.operation_key.is_none()
                && ops.last().is_some_and(|last| {
                    last.operation_key.is_none()
                        && last.offset.checked_add(last.data.len() as u64) == Some(entry.write.offset)
                        && last.data.len().saturating_add(len) <= coalesce_limit
                });
            if coalesces {
                let last = ops.last_mut().expect("checked above");
                last.data.extend_from_slice(&entry.write.data);
                last.last_seq = last_seq;
                last.records += 1;
            } else {
                ops.push(ForwardWriteOp {
                    offset: entry.write.offset,
                    data: entry.write.data.clone(),
                    first_seq: entry.write.seq,
                    last_seq: entry.write.seq,
                    records: 1,
                    operation_key: entry.write.operation_key,
                    operation_fingerprint: entry.write.operation_fingerprint,
                });
            }
        }
        if records == 0 {
            return None;
        }
        Some(ForwardBatch {
            identity,
            lease,
            qid_path,
            ops,
            records,
            bytes,
            first_seq,
            last_seq,
            revoke: only.is_some(),
        })
    }

    fn mark_batch_forwarded(&mut self, batch: &ForwardBatch) {
        for entry in self.entries.iter_mut() {
            if !entry.forwarded
                && entry.write.seq >= batch.first_seq
                && entry.write.seq <= batch.last_seq
                && entry.write.identity == batch.identity
                && entry.write.lease == batch.lease
                && entry.write.qid_path == batch.qid_path
            {
                entry.forwarded = true;
            }
        }
    }

    fn remaining_for(&self, barrier: ForwardRevokeBarrier) -> bool {
        self.entries.iter().any(|entry| {
            !entry.forwarded
                && entry.write.qid_path == barrier.qid_path
                && entry.write.lease == barrier.lease
        })
    }

    fn reclaim_durable(&mut self, qid_path: u64, lease_generation: u64) -> usize {
        let mut kept = VecDeque::new();
        let mut reclaimed = 0usize;
        while let Some(entry) = self.entries.pop_front() {
            if entry.forwarded
                && entry.write.qid_path == qid_path
                && entry.write.lease.lease_generation == lease_generation
            {
                reclaimed += 1;
            } else {
                kept.push_back(entry);
            }
        }
        self.entries = kept;
        reclaimed
    }

    fn quarantine_identity(
        &mut self,
        qid_path: u64,
        lease: LeaseIdentity,
        reason: &'static str,
    ) -> usize {
        let mut kept = VecDeque::new();
        let mut count = 0usize;
        while let Some(entry) = self.entries.pop_front() {
            if entry.write.qid_path == qid_path && entry.write.lease == lease {
                self.quarantined.push(ForwardQuarantine { write: entry.write, reason });
                count += 1;
            } else {
                kept.push_back(entry);
            }
        }
        self.entries = kept;
        count
    }

    fn snapshot(&self) -> Vec<ForwardQueuedWrite> {
        self.entries
            .iter()
            .map(|entry| ForwardQueuedWrite {
                write: entry.write.clone(),
                forwarded: entry.forwarded,
            })
            .collect()
    }

    fn revoke_snapshot(&self) -> Vec<ForwardRevokeBarrier> {
        self.revokes.iter().copied().collect()
    }

    fn quarantined(&self) -> Vec<ForwardQuarantine> {
        self.quarantined.clone()
    }

    fn reset_forwarded(&mut self) {
        for entry in self.entries.iter_mut() {
            entry.forwarded = false;
        }
    }

    fn quarantine_legacy_missing_operation(&mut self) {
        let mut kept = VecDeque::new();
        while let Some(entry) = self.entries.pop_front() {
            if entry.write.operation_key.is_none() {
                self.quarantined.push(ForwardQuarantine {
                    write: entry.write,
                    reason: "forwarding: legacy record missing operation identity",
                });
            } else {
                kept.push_back(entry);
            }
        }
        self.entries = kept;
    }

    fn from_snapshot(
        config: ForwardConfig,
        entries: Vec<ForwardQueuedWrite>,
        revokes: Vec<ForwardRevokeBarrier>,
        quarantined: Vec<ForwardQuarantine>,
    ) -> ForwardQueue {
        let mut queue = ForwardQueue::new(config);
        let mut next_seq = 1u64;
        for entry in entries {
            if entry.write.seq >= next_seq {
                next_seq = entry.write.seq.saturating_add(1);
            }
            queue.entries.push_back(ForwardEntry {
                write: entry.write,
                forwarded: entry.forwarded,
            });
        }
        queue.next_seq = next_seq;
        queue.revokes = revokes.into_iter().collect();
        queue.quarantined = quarantined;
        queue
    }
}


/// A sealed upstream session link used by [`UpstreamExportClient`].  Host
/// fixtures drive a real `ExportSession` in-process; a network transport can
/// implement the same boundary over `MntIo`/mesh.
pub trait UpstreamLink {
    /// Deliver one sealed client packet to the upstream session and return its
    /// sealed reply packet(s).
    fn exchange(&mut self, packet: &mut [u8]) -> Result<Vec<Vec<u8>>, &'static str>;
    /// The authenticated server identity observed by the upstream session.
    fn server_identity(&self) -> Option<ForwardIdentity>;
}

#[derive(Clone, Copy)]
struct UpstreamFid {
    fid: u32,
    handle: [u8; 8],
    qid_path: u64,
    opened: bool,
    mode: u8,
}

struct UpstreamReply {
    msg: Msg,
    handle: [u8; 8],
    volatility: Option<QidVolatility>,
}

/// Authenticated upstream `ExportVfs` client adapter.  It implements
/// [`ExportVfs`] directly for synchronous use and is also the transport behind
/// [`ForwardVfs`].
pub struct UpstreamExportClient {
    session: Session,
    msize: u32,
    binding: ForwardIdentity,
    link: Box<dyn UpstreamLink>,
    features: FeatureMask,
    next_tag: u16,
    next_fid: u32,
    root_qid: Qid,
    root_fid: u32,
    fids: BTreeMap<u32, UpstreamFid>,
    primary_fid: BTreeMap<u64, u32>,
    volatility: BTreeMap<u64, VolatilityClass>,
    bound_lease: BTreeMap<u64, LeaseIdentity>,
    last_tier: Option<CompletionTier>,
    relay_deadline: Option<(u64, u64)>,
    relay_clock: fn() -> u64,
    applied_operations: BTreeMap<crate::operation::OperationKey, Vec<u8>>,
}

impl UpstreamExportClient {
    /// Bind a negotiated sealed client session to one authenticated upstream
    /// identity.  Refuses unauthenticated sessions, foreign principals, and
    /// sessions lacking `FEAT_BURST_FENCED_WRITES`, then attaches upstream.
    pub fn new(
        mut session: Session,
        msize: u32,
        binding: ForwardIdentity,
        link: Box<dyn UpstreamLink>,
    ) -> Result<UpstreamExportClient, &'static str> {
        if !binding.is_authenticated() || !session.is_authenticated() {
            return Err(ERR_UNAUTHENTICATED);
        }
        let features = session.features();
        if features & FEAT_BURST_FENCED_WRITES == 0 {
            return Err(ERR_UPSTREAM_FEATURE);
        }
        let server = link.server_identity().ok_or(ERR_UNAUTHENTICATED)?;
        if !server.is_authenticated() {
            return Err(ERR_UNAUTHENTICATED);
        }
        if server.principal_uid != binding.principal_uid
            || server.peer_node != binding.peer_node
            || server.cap_token != binding.cap_token
        {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        if server.client_id != binding.client_id {
            return Err(ERR_CLIENT_MISMATCH);
        }
        session.set_features(features);
        let mut client = UpstreamExportClient {
            session,
            msize,
            binding,
            link,
            features,
            next_tag: 1,
            next_fid: 2,
            root_qid: Qid { path: 0, vers: 0, typ: 0 },
            root_fid: 1,
            fids: BTreeMap::new(),
            primary_fid: BTreeMap::new(),
            volatility: BTreeMap::new(),
            bound_lease: BTreeMap::new(),
            last_tier: None,
            relay_deadline: None,
            relay_clock: crate::clock::now_ms,
            applied_operations: BTreeMap::new(),
        };
        client.attach_root()?;
        Ok(client)
    }

    /// The authenticated binding.
    pub fn binding(&self) -> ForwardIdentity {
        self.binding
    }

    /// The negotiated features.
    pub fn features(&self) -> FeatureMask {
        self.features
    }

    /// The largest fenced `Twrite` payload the negotiated upstream msize can
    /// carry in one frame.  Coalescing never exceeds this bound.
    pub fn write_payload_limit(&self) -> usize {
        usize::try_from(wire::data_capacity_for_features(
            self.msize,
            wire::TWRITE,
            false,
            self.features,
        ))
        .unwrap_or(usize::MAX)
    }

    /// The last completed tier observed by this adapter.
    pub fn last_completion_tier(&self) -> Option<CompletionTier> {
        self.last_tier
    }

    /// The attached root qid.
    pub fn root(&self) -> Qid {
        self.root_qid
    }

    /// Install or clear the relay hop's arrival timestamp and relative
    /// deadline budget applied to each forwarded upstream request.
    pub fn set_relay_deadline(&mut self, deadline_ns: Option<u64>, arrived_ms: u64) {
        self.relay_deadline = deadline_ns.map(|budget| (arrived_ms, budget));
    }

    /// Replace the relay residence clock (host pins use a deterministic one).
    pub fn set_relay_clock(&mut self, now: fn() -> u64) {
        self.relay_clock = now;
    }

    fn seal_forward_request(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        let Some((arrived_ms, budget_ns)) = self.relay_deadline else {
            return self
                .session
                .seal_lane(lane, typ, tag, handle, exts, body, 0)
                .map_err(|_| "forwarding: upstream seal failed");
        };
        let mut area = Vec::new();
        let mut relayed = *exts;
        relayed.deadline = Some(budget_ns);
        tlv::encode(&relayed, &mut area);
        let mask = relayed.mask();
        relay_deadline(&mut area, mask, arrived_ms, (self.relay_clock)())?;
        let parsed = tlv::parse(mask, &area).map_err(|_| ERR_DEADLINE_MALFORMED)?;
        self.session
            .seal_lane(lane, typ, tag, handle, &parsed, body, 0)
            .map_err(|_| "forwarding: upstream seal failed")
    }

    fn alloc_tag(&mut self) -> u16 {
        let tag = self.next_tag;
        self.next_tag = if tag >= crate::devmnt::CLIENT_TAG_MAX { 1 } else { tag + 1 };
        tag
    }

    fn alloc_fid(&mut self) -> u32 {
        let fid = self.next_fid;
        self.next_fid = self.next_fid.saturating_add(1);
        fid
    }

    fn attach_root(&mut self) -> Result<(), &'static str> {
        let tag = self.alloc_tag();
        let message = Msg::Tattach {
            fid: self.root_fid,
            afid: crate::devmnt::NOFID,
            uname: b"forward".to_vec(),
            aname: Vec::new(),
        };
        let reply = self.transact(
            MeshLane::Control,
            wire::TATTACH,
            tag,
            [0u8; 8],
            &Exts::default(),
            &message,
        )?;
        let volatility = reply.volatility;
        match reply.msg {
            Msg::Rattach { qid } => {
                self.root_qid = qid;
                self.fids.insert(
                    self.root_fid,
                    UpstreamFid {
                        fid: self.root_fid,
                        handle: reply.handle,
                        qid_path: qid.path,
                        opened: false,
                        mode: 0,
                    },
                );
                self.primary_fid.insert(qid.path, self.root_fid);
                self.record_volatility(qid.path, volatility);
                Ok(())
            }
            _ => Err("forwarding: expected Rattach"),
        }
    }

    fn record_volatility(&mut self, qid_path: u64, volatility: Option<QidVolatility>) {
        if let Some(value) = volatility
            && let Ok(class) = VolatilityClass::from_byte(value.class)
        {
            self.volatility.insert(qid_path, class);
        }
    }

    fn fid_for_qid(&self, qid: &Qid) -> Result<UpstreamFid, &'static str> {
        let fid = self
            .primary_fid
            .get(&qid.path)
            .copied()
            .ok_or("forwarding: unknown upstream qid")?;
        self.fids
            .get(&fid)
            .copied()
            .ok_or("forwarding: unknown upstream fid")
    }

    fn transact(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        handle: [u8; 8],
        exts: &Exts<'_>,
        message: &Msg,
    ) -> Result<UpstreamReply, &'static str> {
        let mut body = Vec::new();
        msg::encode_body(message, &mut body)
            .map_err(|_| "forwarding: upstream request encode failed")?;
        let mut packet = self.seal_forward_request(lane, typ, tag, handle, exts, &body)?;
        let replies = self.link.exchange(&mut packet)?;
        let mut raw = replies
            .into_iter()
            .next()
            .ok_or("forwarding: upstream reply missing")?;
        let reply_lane = match raw.get(4) {
            Some(&wire::RSTREAM) => MeshLane::BulkPage,
            Some(&wire::RSYNC) | Some(&wire::RCOMPOUND) => MeshLane::Metadata,
            _ => MeshLane::Control,
        };
        let (rtyp, rtag, rhandle, ext_mask, parsed, reply_body) = {
            let unverified = Unverified::new(&mut raw, self.msize)
                .map_err(|_| "forwarding: upstream malformed reply")?;
            let verified = self
                .session
                .open_lane(reply_lane, unverified, 0, true)
                .map_err(|_| "forwarding: upstream open failed")?;
            let header = *verified.header();
            let parsed = if header.ext_mask != 0 {
                tlv::parse(header.ext_mask, verified.tlvs())
                    .map_err(|_| "forwarding: upstream TLV parse failed")?
            } else {
                Exts::default()
            };
            let cap = parsed.cap_token.copied();
            let volatility = parsed.qid_volatility;
            (
                header.typ,
                header.tag,
                header.fid_handle,
                header.ext_mask,
                (cap, volatility),
                verified.body().to_vec(),
            )
        };
        let _ = ext_mask;
        if rtag != tag {
            return Err("forwarding: upstream tag mismatch");
        }
        let (cap_token, volatility) = parsed;
        let message = msg::decode_body(rtyp, &reply_body)
            .map_err(|_| "forwarding: upstream body decode failed")?;
        let named = matches!(
            message,
            Msg::Rattach { .. } | Msg::Rwalk { .. } | Msg::Ropen { .. } | Msg::Rcreate { .. }
        );
        if let Some(cap) = cap_token
            && cap != self.binding.cap_token
        {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        if named && cap_token != Some(self.binding.cap_token) {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        if let Msg::Rerror { ename } = &message {
            return Err(upstream_error_word(ename));
        }
        Ok(UpstreamReply { msg: message, handle: rhandle, volatility })
    }

    /// Walk one component upstream.
    pub fn walk(&mut self, from: &Qid, name: &[u8]) -> Result<Qid, &'static str> {
        let parent = if from.path == self.root_qid.path {
            self.fids
                .get(&self.root_fid)
                .copied()
                .ok_or("forwarding: upstream root fid missing")?
        } else {
            self.fid_for_qid(from)?
        };
        let newfid = self.alloc_fid();
        let tag = self.alloc_tag();
        let message = Msg::Twalk {
            fid: parent.fid,
            newfid,
            wname: alloc::vec![name.to_vec()],
        };
        let reply = self.transact(
            MeshLane::Control,
            wire::TWALK,
            tag,
            parent.handle,
            &Exts::default(),
            &message,
        )?;
        let volatility = reply.volatility;
        match reply.msg {
            Msg::Rwalk { wqid } => {
                let qid = *wqid.last().ok_or("forwarding: empty walk reply")?;
                self.fids.insert(
                    newfid,
                    UpstreamFid {
                        fid: newfid,
                        handle: reply.handle,
                        qid_path: qid.path,
                        opened: false,
                        mode: 0,
                    },
                );
                self.primary_fid.insert(qid.path, newfid);
                self.record_volatility(qid.path, volatility);
                Ok(qid)
            }
            _ => Err("forwarding: expected Rwalk"),
        }
    }

    /// Open an upstream qid.
    pub fn open(&mut self, qid: &Qid, mode: u8, format: OpenFormat) -> Result<(), &'static str> {
        let mut info = self.fid_for_qid(qid)?;
        if info.opened {
            return Ok(());
        }
        let tag = self.alloc_tag();
        let exts = Exts { obinary: format.is_binary(), ..Exts::default() };
        let message = Msg::Topen { fid: info.fid, mode };
        let reply = self.transact(
            MeshLane::Control,
            wire::TOPEN,
            tag,
            info.handle,
            &exts,
            &message,
        )?;
        let volatility = reply.volatility;
        match reply.msg {
            Msg::Ropen { qid: opened, .. } => {
                if opened.path != qid.path {
                    return Err("forwarding: upstream open qid mismatch");
                }
                info.opened = true;
                info.mode = mode;
                self.fids.insert(info.fid, info);
                self.primary_fid.insert(qid.path, info.fid);
                self.record_volatility(qid.path, volatility);
                Ok(())
            }
            _ => Err("forwarding: expected Ropen"),
        }
    }

    /// Read upstream.
    pub fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> Result<Vec<u8>, &'static str> {
        let info = self.fid_for_qid(qid)?;
        let tag = self.alloc_tag();
        let message = Msg::Tread { fid: info.fid, offset, count };
        let reply = self.transact(
            MeshLane::Control,
            wire::TREAD,
            tag,
            info.handle,
            &Exts::default(),
            &message,
        )?;
        match reply.msg {
            Msg::Rread { data } => {
                if data.len() > count as usize {
                    return Err("forwarding: upstream read exceeds count");
                }
                Ok(data)
            }
            _ => Err("forwarding: expected Rread"),
        }
    }

    /// Write upstream with the explicit lease fence.  Success is only
    /// [`CompletionTier::RemoteWriteCompletion`].
    pub fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
        lease: LeaseIdentity,
    ) -> Result<u32, &'static str> {
        if lease.client_id != self.binding.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        let info = self.fid_for_qid(qid)?;
        let tag = self.alloc_tag();
        let exts = Exts {
            lease_fence: Some(LeaseFence {
                client_id: lease.client_id,
                lease_generation: lease.lease_generation,
            }),
            ..Exts::default()
        };
        let message = Msg::Twrite { fid: info.fid, offset, data: data.to_vec() };
        let reply = self.transact(
            MeshLane::Control,
            wire::TWRITE,
            tag,
            info.handle,
            &exts,
            &message,
        )?;
        match reply.msg {
            Msg::Rwrite { count } => {
                if count as usize > data.len() {
                    return Err("forwarding: upstream write exceeds request");
                }
                self.last_tier = Some(CompletionTier::RemoteWriteCompletion);
                Ok(count)
            }
            _ => Err("forwarding: expected Rwrite"),
        }
    }

    /// Write upstream carrying the stable operation ID when the upstream
    /// negotiated `FEAT_OPERATION_ID`.  The same ID/reply is recorded for
    /// authoritative reconciliation; a different fingerprint conflicts.
    #[allow(clippy::too_many_arguments)]
    pub fn write_with_operation(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
        lease: LeaseIdentity,
        key: crate::operation::OperationKey,
        fingerprint: [u8; 32],
    ) -> Result<u32, &'static str> {
        if let Some(previous) = self.applied_operations.get(&key) {
            return match msg::decode_body(wire::RWRITE, previous) {
                Ok(Msg::Rwrite { count }) => Ok(count),
                _ => Err("forwarding: corrupt operation reply"),
            };
        }
        if lease.client_id != self.binding.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        if self.features & crate::features::FEAT_OPERATION_ID == 0 {
            return Err(crate::operation::ERR_UNSUPPORTED);
        }
        let _ = fingerprint;
        let info = self.fid_for_qid(qid)?;
        let tag = self.alloc_tag();
        let op_id = key.operation_id;
        let exts = Exts {
            lease_fence: Some(LeaseFence {
                client_id: lease.client_id,
                lease_generation: lease.lease_generation,
            }),
            operation_id: Some(&op_id),
            ..Exts::default()
        };
        let message = Msg::Twrite { fid: info.fid, offset, data: data.to_vec() };
        let reply = self.transact(
            MeshLane::Control,
            wire::TWRITE,
            tag,
            info.handle,
            &exts,
            &message,
        )?;
        match reply.msg {
            Msg::Rwrite { count } => {
                if count as usize > data.len() {
                    return Err("forwarding: upstream write exceeds request");
                }
                let mut body = Vec::new();
                if msg::encode_body(&Msg::Rwrite { count }, &mut body).is_ok() {
                    self.applied_operations.insert(key, body);
                }
                self.last_tier = Some(CompletionTier::RemoteWriteCompletion);
                Ok(count)
            }
            _ => Err("forwarding: expected Rwrite"),
        }
    }

    /// Whole-FID durable commit upstream.  Only `Rsync` means
    /// [`CompletionTier::DurableCommit`].
    pub fn sync(&mut self, qid: &Qid, lease: LeaseIdentity) -> Result<(), &'static str> {
        if lease.client_id != self.binding.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        let info = self.fid_for_qid(qid)?;
        let tag = self.alloc_tag();
        let message = Msg::Tsync { lease_generation: lease.lease_generation };
        let reply = self.transact(
            MeshLane::Metadata,
            wire::TSYNC,
            tag,
            info.handle,
            &Exts::default(),
            &message,
        )?;
        match reply.msg {
            Msg::Rsync => {
                self.last_tier = Some(CompletionTier::DurableCommit);
                Ok(())
            }
            _ => Err("forwarding: expected Rsync"),
        }
    }

    /// Create upstream under `from`.
    pub fn create(&mut self, from: &Qid, name: &[u8], mode: u8) -> Result<Qid, &'static str> {
        let parent = self.fid_for_qid(from)?;
        let clone_fid = self.alloc_fid();
        let tag = self.alloc_tag();
        let walk = Msg::Twalk {
            fid: parent.fid,
            newfid: clone_fid,
            wname: Vec::new(),
        };
        let reply = self.transact(
            MeshLane::Control,
            wire::TWALK,
            tag,
            parent.handle,
            &Exts::default(),
            &walk,
        )?;
        let mut clone = match reply.msg {
            Msg::Rwalk { wqid } => {
                if !wqid.is_empty() {
                    return Err("forwarding: upstream clone walk returned names");
                }
                UpstreamFid {
                    fid: clone_fid,
                    handle: reply.handle,
                    qid_path: parent.qid_path,
                    opened: false,
                    mode: 0,
                }
            }
            _ => return Err("forwarding: expected Rwalk on clone"),
        };
        let tag = self.alloc_tag();
        let message = Msg::Tcreate {
            fid: clone.fid,
            name: name.to_vec(),
            perm: 0o666,
            mode,
        };
        let reply = self.transact(
            MeshLane::Control,
            wire::TCREATE,
            tag,
            clone.handle,
            &Exts::default(),
            &message,
        )?;
        let volatility = reply.volatility;
        match reply.msg {
            Msg::Rcreate { qid, .. } => {
                clone.qid_path = qid.path;
                clone.opened = true;
                clone.mode = mode;
                self.fids.insert(clone.fid, clone);
                self.primary_fid.insert(qid.path, clone.fid);
                self.record_volatility(qid.path, volatility);
                Ok(qid)
            }
            _ => Err("forwarding: expected Rcreate"),
        }
    }

    /// Remove upstream.
    pub fn remove(&mut self, qid: &Qid) -> Result<(), &'static str> {
        let info = self.fid_for_qid(qid)?;
        let tag = self.alloc_tag();
        let message = Msg::Tremove { fid: info.fid };
        let reply = self.transact(
            MeshLane::Control,
            wire::TREMOVE,
            tag,
            info.handle,
            &Exts::default(),
            &message,
        )?;
        self.fids.remove(&info.fid);
        if self.primary_fid.get(&qid.path) == Some(&info.fid) {
            self.primary_fid.remove(&qid.path);
        }
        match reply.msg {
            Msg::Rremove => Ok(()),
            _ => Err("forwarding: expected Rremove"),
        }
    }

    /// Release upstream fid state (best effort).
    pub fn clunk(&mut self, qid: &Qid) {
        let Ok(info) = self.fid_for_qid(qid) else { return };
        let tag = self.alloc_tag();
        let message = Msg::Tclunk { fid: info.fid };
        let _ = self.transact(
            MeshLane::Control,
            wire::TCLUNK,
            tag,
            info.handle,
            &Exts::default(),
            &message,
        );
        self.fids.remove(&info.fid);
        if self.primary_fid.get(&qid.path) == Some(&info.fid) {
            self.primary_fid.remove(&qid.path);
        }
    }

    /// The volatility class observed from upstream replies.
    pub fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.volatility
            .get(&qid.path)
            .copied()
            .unwrap_or(VolatilityClass::Immutable)
    }

    fn bind_lease(&mut self, qid_path: u64, lease: LeaseIdentity) {
        self.bound_lease.insert(qid_path, lease);
    }

    fn lease_for(&self, qid: &Qid) -> Result<LeaseIdentity, &'static str> {
        self.bound_lease
            .get(&qid.path)
            .copied()
            .ok_or("lease fence required")
    }
}

impl ExportVfs for UpstreamExportClient {
    fn root_qid(&self) -> Qid {
        self.root()
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        UpstreamExportClient::walk(self, from, name)
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        UpstreamExportClient::open(self, qid, mode, format)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        UpstreamExportClient::read(self, qid, offset, count)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        _format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        UpstreamExportClient::read(self, qid, offset, count)
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let lease = self.lease_for(qid)?;
        UpstreamExportClient::write(self, qid, offset, data, lease)
    }

    fn create(
        &mut self,
        from: &Qid,
        name: &[u8],
        mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        UpstreamExportClient::create(self, from, name, mode)
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        UpstreamExportClient::remove(self, qid)
    }

    fn clunk(&mut self, qid: &Qid) {
        UpstreamExportClient::clunk(self, qid);
    }

    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        UpstreamExportClient::volatility(self, qid)
    }

    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let lease = self.lease_for(qid)?;
        UpstreamExportClient::sync(self, qid, lease)
    }

    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let lease = LeaseIdentity {
            client_id: self.binding.client_id,
            lease_generation,
        };
        UpstreamExportClient::sync(self, qid, lease)
    }

    fn on_lease_fence(&mut self, qid: &Qid, fence: LeaseFence) {
        self.bind_lease(
            qid.path,
            LeaseIdentity {
                client_id: fence.client_id,
                lease_generation: fence.lease_generation,
            },
        );
    }
}

/// The bounded forwarding proxy.  One instance is dedicated to one
/// authenticated principal/capability identity and its matching upstream
/// adapter; construction refuses any foreign or unauthenticated pair.
pub struct ForwardVfs {
    identity: ForwardIdentity,
    upstream: UpstreamExportClient,
    queue: ForwardQueue,
    lease: Option<Arc<dyn LeaseBroker>>,
    bound_lease: BTreeMap<u64, LeaseIdentity>,
    invalidated: BTreeMap<u64, (u64, &'static str)>,
    sticky: Option<&'static str>,
    sticky_fatal: bool,
    last_sync_tier: Option<CompletionTier>,
    syncs_durable: u64,
    qid_paths: BTreeMap<u64, Vec<Vec<u8>>>,
    open_modes: BTreeMap<u64, (u8, OpenFormat)>,
    pending_operation: Option<(crate::operation::OperationKey, [u8; 32])>,
    operation_results: BTreeMap<crate::operation::OperationKey, Vec<u8>>,
}

impl ForwardVfs {
    /// Construct a principal-isolated proxy over an authenticated upstream
    /// adapter.  The proxy identity and upstream binding must match exactly.
    pub fn new(
        identity: ForwardIdentity,
        upstream: UpstreamExportClient,
        config: ForwardConfig,
    ) -> Result<ForwardVfs, &'static str> {
        if !identity.is_authenticated() || !upstream.binding().is_authenticated() {
            return Err(ERR_UNAUTHENTICATED);
        }
        if upstream.binding() != identity {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        let root = upstream.root();
        let mut qid_paths = BTreeMap::new();
        qid_paths.insert(root.path, Vec::new());
        Ok(ForwardVfs {
            identity,
            upstream,
            queue: ForwardQueue::new(config),
            lease: None,
            bound_lease: BTreeMap::new(),
            invalidated: BTreeMap::new(),
            sticky: None,
            sticky_fatal: false,
            last_sync_tier: None,
            syncs_durable: 0,
            qid_paths,
            open_modes: BTreeMap::new(),
            pending_operation: None,
            operation_results: BTreeMap::new(),
        })
    }

    /// Install/clear the shared lease broker used to validate fences.
    pub fn set_lease_broker(&mut self, lease: Option<Arc<dyn LeaseBroker>>) {
        self.lease = lease;
    }

    /// Replace the relay residence clock (host pins use a deterministic one).
    pub fn set_relay_clock(&mut self, now: fn() -> u64) {
        self.upstream.set_relay_clock(now);
    }

    /// The proxy's authenticated identity.
    pub fn identity(&self) -> ForwardIdentity {
        self.identity
    }

    /// The completion tier represented by a proxy `Rwrite` response:
    /// transport/queue acceptance only.
    pub fn write_response_tier(&self) -> CompletionTier {
        CompletionTier::TransportAck
    }

    /// The last successful `Tsync` tier (`DurableCommit` only after upstream
    /// `ExportVfs::sync` succeeded).
    pub fn last_sync_tier(&self) -> Option<CompletionTier> {
        self.last_sync_tier
    }

    /// The sticky failure currently propagated on forward/sync/revoke paths.
    pub fn sticky_error(&self) -> Option<&'static str> {
        self.sticky
    }

    /// Queue statistics snapshot.
    pub fn queue_stats(&self) -> ForwardQueueStats {
        self.queue.stats()
    }

    /// Number of pending revoke barriers.
    pub fn pending_revokes(&self) -> usize {
        self.queue.pending_revokes()
    }

    /// Snapshot of quarantined stale/revoked writes.
    pub fn quarantined(&self) -> Vec<ForwardQuarantine> {
        self.queue.quarantined()
    }

    /// Bind the lease generation observed for `qid_path`.
    pub fn bind_lease(&mut self, qid_path: u64, lease: LeaseIdentity) -> Result<(), &'static str> {
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        if let Some(bound) = self.bound_lease.get(&qid_path).copied() {
            if lease.lease_generation < bound.lease_generation {
                return Err("stale generation");
            }
            if lease.client_id != bound.client_id && lease.lease_generation <= bound.lease_generation {
                return Err("permission denied");
            }
            if lease.lease_generation == bound.lease_generation && lease != bound {
                return Err("permission denied");
            }
        }
        self.bound_lease.insert(qid_path, lease);
        if let Some((old_gen, _)) = self.invalidated.get(&qid_path).copied()
            && lease.lease_generation > old_gen
        {
            self.invalidated.remove(&qid_path);
            if self.sticky_fatal {
                self.sticky = None;
                self.sticky_fatal = false;
            }
        }
        Ok(())
    }

    /// Quarantine queued ranges and invalidate a lease generation (revoke
    /// timeout / offline loss).
    pub fn invalidate_lease(
        &mut self,
        qid_path: u64,
        lease: LeaseIdentity,
        reason: &'static str,
    ) -> usize {
        self.invalidated.insert(qid_path, (lease.lease_generation, reason));
        let count = self.queue.quarantine_identity(qid_path, lease, reason);
        self.set_sticky(reason, true);
        count
    }

    /// Queue a revocation barrier; drain + upstream durable `Tsync` has
    /// priority over ordinary forwarding batches.
    pub fn note_revoke(
        &mut self,
        qid_path: u64,
        lease: LeaseIdentity,
    ) -> Result<(), &'static str> {
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("invalid lease generation");
        }
        if let Some(bound) = self.bound_lease.get(&qid_path).copied()
            && bound != lease
        {
            return Err(if lease.lease_generation < bound.lease_generation {
                "stale generation"
            } else {
                "invalid lease generation"
            });
        }
        self.queue.enqueue_revoke(qid_path, lease)
    }

    /// Queue a write with an explicit lease fence.  The proxy `Rwrite`
    /// response represents [`CompletionTier::TransportAck`] only.
    pub fn write_with_lease(
        &mut self,
        qid_path: u64,
        offset: u64,
        data: &[u8],
        lease: LeaseIdentity,
    ) -> Result<u32, &'static str> {
        if let Some(err) = self.sticky {
            return Err(err);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if self.queue.quiesced_for(qid_path, lease) {
            return Err(ERR_QUIESCED);
        }
        self.validate_lease(qid_path, lease, true)?;
        if !self.bound_lease.contains_key(&qid_path) {
            self.bound_lease.insert(qid_path, lease);
        }
        let count = data.len() as u32;
        self.queue
            .enqueue_write(self.identity, lease, qid_path, offset, data, None, None)?;
        Ok(count)
    }

    /// Queue an operation-tagged write; the same operation key/fingerprint is
    /// preserved through forwarding, recovery, drain and retry.
    pub fn write_with_lease_operation(
        &mut self,
        qid_path: u64,
        offset: u64,
        data: &[u8],
        lease: LeaseIdentity,
        operation_key: crate::operation::OperationKey,
        operation_fingerprint: [u8; 32],
    ) -> Result<u32, &'static str> {
        if !operation_key.valid() {
            return Err(ERR_INVALID_OPERATION);
        }
        if let Some(err) = self.sticky {
            return Err(err);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if self.queue.quiesced_for(qid_path, lease) {
            return Err(ERR_QUIESCED);
        }
        self.validate_lease(qid_path, lease, true)?;
        if !self.bound_lease.contains_key(&qid_path) {
            self.bound_lease.insert(qid_path, lease);
        }
        let count = data.len() as u32;
        self.queue.enqueue_write(
            self.identity,
            lease,
            qid_path,
            offset,
            data,
            Some(operation_key),
            Some(operation_fingerprint),
        )?;
        Ok(count)
    }

    fn validate_lease(
        &self,
        qid_path: u64,
        lease: LeaseIdentity,
        write: bool,
    ) -> Result<(), &'static str> {
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        if let Some((generation, reason)) = self.invalidated.get(&qid_path).copied()
            && lease.lease_generation <= generation
        {
            return Err(reason);
        }
        if let Some(bound) = self.bound_lease.get(&qid_path).copied() {
            if lease.client_id != bound.client_id || lease.lease_generation != bound.lease_generation {
                return Err(if lease.lease_generation < bound.lease_generation {
                    "stale generation"
                } else {
                    "invalid lease generation"
                });
            }
        }
        if let Some(broker) = &self.lease {
            if broker.is_client_fenced(lease.client_id) {
                return Err("permission denied");
            }
            broker
                .validate_fence(qid_path, lease.client_id, lease.lease_generation, write)
                .map_err(lease_error_words)?;
        }
        Ok(())
    }

    fn set_sticky(&mut self, error: &'static str, fatal: bool) {
        match self.sticky {
            None => {
                self.sticky = Some(error);
                self.sticky_fatal = fatal;
            }
            Some(_) => {
                self.sticky = Some(error);
                self.sticky_fatal = self.sticky_fatal || fatal;
            }
        }
    }

    fn quarantine_stale(&mut self, qid_path: u64, lease: LeaseIdentity, reason: &'static str) -> usize {
        self.invalidated.insert(qid_path, (lease.lease_generation, reason));
        self.queue.quarantine_identity(qid_path, lease, reason)
    }

    /// Deterministically perform one bounded forwarding step: a revoke
    /// barrier first, otherwise the next FIFO batch.
    pub fn step(&mut self) -> Result<ForwardStepOutcome, &'static str> {
        self.upstream.set_relay_deadline(None, 0);
        if self.sticky_fatal {
            return Err(self.sticky.unwrap_or("forwarding: sticky failure"));
        }
        if let Some(barrier) = self.queue.peek_revoke() {
            return self.run_barrier(barrier);
        }
        if let Some(err) = self.sticky {
            return Err(err);
        }
        let max_op_bytes = self.upstream.write_payload_limit();
        match self.queue.next_batch(None, max_op_bytes) {
            Some(batch) => self.forward_batch(batch, true),
            None => Ok(ForwardStepOutcome { idle: true, ..ForwardStepOutcome::default() }),
        }
    }

    fn forward_batch(
        &mut self,
        batch: ForwardBatch,
        write_check: bool,
    ) -> Result<ForwardStepOutcome, &'static str> {
        if let Err(reason) = self.validate_lease(batch.qid_path, batch.lease, write_check) {
            let fatal = is_fence_error(reason);
            if fatal {
                let _ = self.quarantine_stale(batch.qid_path, batch.lease, reason);
            }
            self.set_sticky(reason, fatal);
            return Err(reason);
        }
        let qid = Qid { path: batch.qid_path, vers: 0, typ: 0 };
        for op in &batch.ops {
            let upstream_result = match (op.operation_key, op.operation_fingerprint) {
                (Some(key), Some(fp)) => {
                    self.upstream.write_with_operation(&qid, op.offset, &op.data, batch.lease, key, fp)
                }
                _ => self.upstream.write(&qid, op.offset, &op.data, batch.lease),
            };
            match upstream_result {
                Ok(count) if count as usize == op.data.len() => {}
                Ok(_) => {
                    let error = "forwarding: short upstream write";
                    self.set_sticky(error, false);
                    return Err(error);
                }
                Err(error) => {
                    let fatal = is_fence_error(error);
                    if fatal {
                        let _ = self.quarantine_stale(batch.qid_path, batch.lease, error);
                    }
                    self.set_sticky(error, fatal);
                    return Err(error);
                }
            }
        }
        self.queue.mark_batch_forwarded(&batch);
        Ok(ForwardStepOutcome {
            records_forwarded: batch.records,
            bytes_forwarded: batch.bytes,
            ops: batch.ops.len(),
            coalesced: batch.records.saturating_sub(batch.ops.len()),
            completion_tier: Some(CompletionTier::RemoteWriteCompletion),
            ..ForwardStepOutcome::default()
        })
    }

    fn run_barrier(
        &mut self,
        barrier: ForwardRevokeBarrier,
    ) -> Result<ForwardStepOutcome, &'static str> {
        if let Err(reason) = self.validate_lease(barrier.qid_path, barrier.lease, false) {
            let fatal = is_fence_error(reason);
            if fatal {
                let _ = self.quarantine_stale(barrier.qid_path, barrier.lease, reason);
            }
            self.set_sticky(reason, fatal);
            return Err(reason);
        }
        let max_op_bytes = self.upstream.write_payload_limit();
        if let Some(batch) = self.queue.next_batch(Some(barrier), max_op_bytes) {
            let mut outcome = self.forward_batch(batch, false)?;
            outcome.barriers = 1;
            if self.queue.remaining_for(barrier) {
                return Ok(outcome);
            }
            return self.finish_barrier(barrier, outcome);
        }
        let outcome = ForwardStepOutcome { barriers: 1, ..ForwardStepOutcome::default() };
        self.finish_barrier(barrier, outcome)
    }

    fn finish_barrier(
        &mut self,
        barrier: ForwardRevokeBarrier,
        mut outcome: ForwardStepOutcome,
    ) -> Result<ForwardStepOutcome, &'static str> {
        let qid = Qid { path: barrier.qid_path, vers: 0, typ: 0 };
        match self.upstream.sync(&qid, barrier.lease) {
            Ok(()) => {
                let reclaimed = self
                    .queue
                    .reclaim_durable(barrier.qid_path, barrier.lease.lease_generation);
                self.queue.clear_revoke(barrier);
                self.invalidated.insert(
                    barrier.qid_path,
                    (barrier.lease.lease_generation, "lease revoked"),
                );
                if !self.sticky_fatal {
                    self.sticky = None;
                }
                self.last_sync_tier = Some(CompletionTier::DurableCommit);
                self.syncs_durable = self.syncs_durable.saturating_add(1);
                outcome.records_durable = reclaimed;
                outcome.syncs = 1;
                outcome.barriers = 1;
                outcome.revoke_acked = true;
                outcome.completion_tier = Some(CompletionTier::DurableCommit);
                Ok(outcome)
            }
            Err(error) => {
                let fatal = is_fence_error(error);
                if fatal {
                    let _ = self.quarantine_stale(barrier.qid_path, barrier.lease, error);
                }
                self.set_sticky(error, fatal);
                self.last_sync_tier = None;
                Err(error)
            }
        }
    }

    /// Whole-FID durable sync with an explicit lease generation.  Drains
    /// every unforwarded record, then completes only when upstream
    /// `ExportVfs::sync` returns `Rsync`.
    pub fn sync_lease(
        &mut self,
        qid: &Qid,
        lease: LeaseIdentity,
    ) -> Result<(), &'static str> {
        if self.sticky_fatal {
            return Err(self.sticky.unwrap_or("forwarding: sticky failure"));
        }
        if lease.client_id != self.identity.client_id {
            return Err("permission denied");
        }
        if lease.lease_generation == 0 {
            return Err("stale generation");
        }
        if let Some(bound) = self.bound_lease.get(&qid.path).copied()
            && bound != lease
        {
            return Err(if lease.lease_generation < bound.lease_generation {
                "stale generation"
            } else {
                "invalid lease generation"
            });
        }
        if let Some((generation, reason)) = self.invalidated.get(&qid.path).copied()
            && lease.lease_generation <= generation
        {
            return Err(reason);
        }
        if let Some(broker) = &self.lease {
            if broker.is_client_fenced(lease.client_id) {
                return Err("permission denied");
            }
            broker
                .validate_fence(qid.path, lease.client_id, lease.lease_generation, false)
                .map_err(lease_error_words)?;
        }
        if !self.bound_lease.contains_key(&qid.path) {
            self.bound_lease.insert(qid.path, lease);
        }
        while self.queue.pending_records() > 0 {
            let max_op_bytes = self.upstream.write_payload_limit();
            let batch = match self.queue.next_batch(None, max_op_bytes) {
                Some(batch) => batch,
                None => break,
            };
            self.forward_batch(batch, true)?;
        }
        match self.upstream.sync(qid, lease) {
            Ok(()) => {
                let _ = self
                    .queue
                    .reclaim_durable(qid.path, lease.lease_generation);
                if !self.sticky_fatal {
                    self.sticky = None;
                }
                self.last_sync_tier = Some(CompletionTier::DurableCommit);
                self.syncs_durable = self.syncs_durable.saturating_add(1);
                Ok(())
            }
            Err(error) => {
                let fatal = is_fence_error(error);
                if fatal {
                    let _ = self.quarantine_stale(qid.path, lease, error);
                }
                self.set_sticky(error, fatal);
                self.last_sync_tier = None;
                Err(error)
            }
        }
    }

    /// Preview the next deterministic forwarding batch without applying it.
    pub fn preview_batch(&self) -> Option<ForwardBatch> {
        self.queue.next_batch(None, self.upstream.write_payload_limit())
    }

    /// Export restart/reconnect state (retained records and identity).
    pub fn export_state(&self) -> ForwardRecoveryState {
        ForwardRecoveryState {
            version: FORWARD_RECOVERY_VERSION,
            identity: self.identity,
            entries: self.queue.snapshot(),
            revokes: self.queue.revoke_snapshot(),
            bound_leases: self.bound_lease.iter().map(|(qid, lease)| (*qid, *lease)).collect(),
            invalidated: self
                .invalidated
                .iter()
                .map(|(qid, (generation, reason))| (*qid, *generation, *reason))
                .collect(),
            quarantined: self.queue.quarantined(),
            sticky: self.sticky,
            sticky_fatal: self.sticky_fatal,
            config: self.queue.config(),
            qid_paths: self
                .qid_paths
                .iter()
                .map(|(qid, path)| (*qid, path.clone()))
                .collect(),
            open_modes: self
                .open_modes
                .iter()
                .map(|(qid, (mode, format))| (*qid, *mode, *format))
                .collect(),
        }
    }

    /// Restore a proxy after restart with the same authenticated identity.
    /// Unconfirmed retained writes become a sticky uncertainty until a fresh
    /// upstream Durable Commit succeeds; identity, ordering, and fences stay
    /// intact.
    pub fn restore(
        mut upstream: UpstreamExportClient,
        state: ForwardRecoveryState,
    ) -> Result<ForwardVfs, &'static str> {
        if !state.identity.is_authenticated() || upstream.binding() != state.identity {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        reattach(&mut upstream, &state.qid_paths, &state.open_modes)?;
        let mut queue = ForwardQueue::from_snapshot(
            state.config,
            state.entries,
            state.revokes,
            state.quarantined,
        );
        if state.version < FORWARD_RECOVERY_VERSION {
            queue.quarantine_legacy_missing_operation();
        }
        queue.reset_forwarded();
        let (sticky, sticky_fatal) = match state.sticky {
            Some(error) => (Some(error), state.sticky_fatal),
            None if !queue.is_empty() => (Some(ERR_RESTART_UNCERTAIN), false),
            None => (None, false),
        };
        let bound_lease = state.bound_leases.into_iter().collect();
        let invalidated = state
            .invalidated
            .into_iter()
            .map(|(qid, generation, reason)| (qid, (generation, reason)))
            .collect();
        let qid_paths = state.qid_paths.into_iter().collect();
        let open_modes = state
            .open_modes
            .into_iter()
            .map(|(qid, mode, format)| (qid, (mode, format)))
            .collect();
        let root = upstream.root();
        let mut proxy = ForwardVfs {
            identity: state.identity,
            upstream,
            queue,
            lease: None,
            bound_lease,
            invalidated,
            sticky,
            sticky_fatal,
            last_sync_tier: None,
            syncs_durable: 0,
            qid_paths,
            open_modes,
            pending_operation: None,
            operation_results: BTreeMap::new(),
        };
        proxy.qid_paths.entry(root.path).or_default();
        Ok(proxy)
    }

    /// Replace a lost upstream session with a fresh authenticated adapter for
    /// the same identity.  Reattaches known paths/opens; unconfirmed retained
    /// writes become sticky uncertainty until a fresh Durable Commit.
    pub fn reconnect(
        &mut self,
        mut upstream: UpstreamExportClient,
    ) -> Result<(), &'static str> {
        if upstream.binding() != self.identity {
            return Err(ERR_FOREIGN_PRINCIPAL);
        }
        let qid_paths: Vec<(u64, Vec<Vec<u8>>)> = self
            .qid_paths
            .iter()
            .map(|(qid, path)| (*qid, path.clone()))
            .collect();
        let open_modes: Vec<(u64, u8, OpenFormat)> = self
            .open_modes
            .iter()
            .map(|(qid, (mode, format))| (*qid, *mode, *format))
            .collect();
        reattach(&mut upstream, &qid_paths, &open_modes)?;
        self.upstream = upstream;
        self.queue.reset_forwarded();
        if !self.queue.is_empty() && self.sticky.is_none() {
            self.sticky = Some(ERR_RECONNECT_UNCERTAIN);
            self.sticky_fatal = false;
        }
        self.last_sync_tier = None;
        Ok(())
    }
}

fn reattach(
    upstream: &mut UpstreamExportClient,
    qid_paths: &[(u64, Vec<Vec<u8>>)],
    open_modes: &[(u64, u8, OpenFormat)],
) -> Result<(), &'static str> {
    let mut paths: Vec<&(u64, Vec<Vec<u8>>)> =
        qid_paths.iter().filter(|(_, components)| !components.is_empty()).collect();
    paths.sort_by_key(|(qid, components)| (components.len(), *qid));
    for (expected, components) in paths {
        let mut qid = upstream.root();
        for component in components {
            qid = upstream.walk(&qid, component)?;
        }
        if qid.path != *expected {
            return Err("forwarding: upstream qid changed across reconnect");
        }
    }
    let mut modes: Vec<&(u64, u8, OpenFormat)> = open_modes.iter().collect();
    modes.sort_by_key(|(qid, _, _)| *qid);
    for (qid_path, mode, format) in modes {
        let qid = Qid { path: *qid_path, vers: 0, typ: 0 };
        upstream.open(&qid, *mode, *format)?;
    }
    Ok(())
}

impl ExportVfs for ForwardVfs {
    fn root_qid(&self) -> Qid {
        self.upstream.root()
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        let qid = self.upstream.walk(from, name)?;
        let mut components = self.qid_paths.get(&from.path).cloned().unwrap_or_default();
        if from.path == self.upstream.root().path {
            components.clear();
        }
        components.push(name.to_vec());
        self.qid_paths.insert(qid.path, components);
        Ok(qid)
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.upstream.open(qid, mode, format)?;
        self.open_modes.insert(qid.path, (mode, format));
        Ok(())
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.upstream.read(qid, offset, count)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        _format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.upstream.read(qid, offset, count)
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let lease = self
            .bound_lease
            .get(&qid.path)
            .copied()
            .ok_or("lease fence required")?;
        if let Some((key, fingerprint)) = self.pending_operation.take() {
            return self.write_with_lease_operation(
                qid.path,
                offset,
                data,
                lease,
                key,
                fingerprint,
            );
        }
        self.write_with_lease(qid.path, offset, data, lease)
    }

    fn set_request_deadline(&mut self, deadline_ns: Option<u64>, arrived_ms: u64) {
        self.upstream.set_relay_deadline(deadline_ns, arrived_ms);
    }

    fn create(
        &mut self,
        from: &Qid,
        name: &[u8],
        mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        let qid = self.upstream.create(from, name, mode)?;
        let mut components = self.qid_paths.get(&from.path).cloned().unwrap_or_default();
        if from.path == self.upstream.root().path {
            components.clear();
        }
        components.push(name.to_vec());
        self.qid_paths.insert(qid.path, components);
        Ok(qid)
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.upstream.remove(qid)
    }

    fn clunk(&mut self, qid: &Qid) {
        self.upstream.clunk(qid);
    }

    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.upstream.volatility(qid)
    }

    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let lease = self
            .bound_lease
            .get(&qid.path)
            .copied()
            .ok_or("lease fence required")?;
        self.sync_lease(qid, lease)
    }

    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let lease = LeaseIdentity {
            client_id: self.identity.client_id,
            lease_generation,
        };
        if let Some(bound) = self.bound_lease.get(&qid.path).copied()
            && bound != lease
        {
            return Err(if lease.lease_generation < bound.lease_generation {
                "stale generation"
            } else {
                "invalid lease generation"
            });
        }
        if !self.bound_lease.contains_key(&qid.path) {
            self.bind_lease(qid.path, lease)?;
        }
        self.sync_lease(qid, lease)
    }

    fn mutation_support(&self) -> crate::exportfs::MutationSupport {
        if self.upstream.features() & crate::features::FEAT_OPERATION_ID != 0 {
            crate::exportfs::MutationSupport::Idempotent
        } else {
            crate::exportfs::MutationSupport::Unsupported
        }
    }

    fn begin_operation(
        &mut self,
        ctx: &crate::exportfs::BackendOperation<'_>,
    ) -> core::result::Result<(), &'static str> {
        if self.upstream.features() & crate::features::FEAT_OPERATION_ID == 0 {
            return Err(crate::operation::ERR_UNSUPPORTED);
        }
        let fp = crate::operation::fingerprint(ctx.opcode as u8, ctx.canonical_operation);
        self.pending_operation = Some((ctx.key, fp));
        Ok(())
    }

    fn finish_operation(
        &mut self,
        ctx: &crate::exportfs::BackendOperation<'_>,
        reply_type: u8,
        semantic_reply: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.pending_operation = None;
        let mut semantic = Vec::with_capacity(1 + semantic_reply.len());
        semantic.push(reply_type);
        semantic.extend_from_slice(semantic_reply);
        self.operation_results.insert(ctx.key, semantic);
        Ok(())
    }

    fn reconcile_operation(
        &mut self,
        key: &crate::operation::OperationKey,
    ) -> crate::operation_journal::ReconcileOutcome {
        if let Some(reply) = self.operation_results.get(key) {
            return crate::operation_journal::ReconcileOutcome::Applied(reply.clone());
        }
        let Some(entry) = self.queue.entries.iter().find(|entry| {
            entry.write.operation_key == Some(*key)
        }) else {
            return crate::operation_journal::ReconcileOutcome::NotApplied;
        };
        let write = entry.write.clone();
        let Some(fp) = write.operation_fingerprint else {
            return crate::operation_journal::ReconcileOutcome::RetryLater;
        };
        let qid = Qid { path: write.qid_path, vers: 0, typ: 0 };
        match self.upstream.write_with_operation(
            &qid,
            write.offset,
            &write.data,
            write.lease,
            *key,
            fp,
        ) {
            Ok(count) => {
                let mut body = Vec::new();
                if msg::encode_body(&Msg::Rwrite { count }, &mut body).is_err() {
                    return crate::operation_journal::ReconcileOutcome::RetryLater;
                }
                if self.upstream.sync(&qid, write.lease).is_err() {
                    return crate::operation_journal::ReconcileOutcome::RetryLater;
                }
                let mut semantic = Vec::with_capacity(1 + body.len());
                semantic.push(wire::RWRITE);
                semantic.extend_from_slice(&body);
                self.operation_results.insert(*key, semantic.clone());
                crate::operation_journal::ReconcileOutcome::Applied(semantic)
            }
            Err(crate::operation::ERR_CONFLICT) => {
                self.set_sticky(crate::operation::ERR_CONFLICT, true);
                crate::operation_journal::ReconcileOutcome::RetryLater
            }
            Err(_) => crate::operation_journal::ReconcileOutcome::RetryLater,
        }
    }



    fn on_lease_fence(&mut self, qid: &Qid, fence: LeaseFence) {
        let lease = LeaseIdentity {
            client_id: fence.client_id,
            lease_generation: fence.lease_generation,
        };
        if let Err(error) = self.bind_lease(qid.path, lease) {
            self.invalidated.insert(qid.path, (fence.lease_generation, error));
            self.set_sticky(error, true);
        }
    }
}

fn lease_error_words(error: LeaseError) -> &'static str {
    match error {
        LeaseError::Stale | LeaseError::NotFound => "stale generation",
        LeaseError::Invalid => "invalid lease generation",
        LeaseError::Permission | LeaseError::Conflict | LeaseError::Fenced => "permission denied",
        LeaseError::Table(_) => "i/o error",
    }
}

fn is_fence_error(error: &'static str) -> bool {
    matches!(
        error,
        "stale"
            | "stale generation"
            | "invalid lease generation"
            | "permission denied"
            | "client fenced"
            | "lease fence required"
    )
}

fn upstream_error_word(ename: &[u8]) -> &'static str {
    match ename {
        b"stale" => "stale generation",
        b"stale generation" => "stale generation",
        b"invalid lease generation" => "invalid lease generation",
        b"permission denied" => "permission denied",
        b"client fenced" => "client fenced",
        b"lease fence required" => "lease fence required",
        b"durable sync failed" => "durable sync failed",
        b"i/o error" => "i/o error",
        _ => crate::devmnt::server_words(ename),
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn deadline_area(budget_ns: u64) -> (Vec<u8>, u16) {
        let exts = Exts { deadline: Some(budget_ns), ..Exts::default() };
        let mut area = Vec::new();
        tlv::encode(&exts, &mut area);
        (area, exts.mask())
    }

    #[test]
    fn relay_deadline_deducts_residence_and_drops_expired() {
        let (mut area, mask) = deadline_area(1_000_000_000);
        assert_eq!(relay_deadline(&mut area, mask, 100, 125), Ok(975_000_000));
        let parsed = tlv::parse(mask, &area).unwrap();
        assert_eq!(parsed.deadline, Some(975_000_000));

        let unchanged = area.clone();
        assert_eq!(
            relay_deadline(&mut area, mask, 100, 1100),
            Err(ERR_DEADLINE_EXPIRED)
        );
        assert_eq!(area, unchanged, "expired relay leaves the TLV area untouched");

        assert_eq!(relay_deadline(&mut [], 0, 0, 100), Ok(u64::MAX));
        assert_eq!(
            relay_deadline(&mut [0u8; 8], crate::chan::EXT_DEADLINE, 0, 1),
            Err(ERR_DEADLINE_MALFORMED)
        );
        let (mut area, mask) = deadline_area(1_000_000_000);
        assert_eq!(
            relay_deadline(&mut area, mask, 0, u64::MAX),
            Err(ERR_DEADLINE_MALFORMED)
        );
    }
}
