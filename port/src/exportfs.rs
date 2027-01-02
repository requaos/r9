//! exportfs — the real `9P2000.aead` responder (DIST-15 Part A,
//! `docs/factotum-mesh-bringup.md` §§10–11).
//!
//! [`ServerBootstrapDriver`] runs the cleartext half: a `Tversion` offer of
//! `"9P2000.aead"` is answered with `msize[4] version[] epoch[2]` (D-05),
//! every plain frame whole is absorbed into the bootstrap transcript, and the
//! afid exchange's final `Tread` finishes the `Noise_IKpsk2` exchange through
//! a [`FactotumRpcChan`] and produces an [`ExportSession`].  A plain
//! `"9P2000"` offer is delegated to the legacy gateway.
//!
//! [`ExportSession`] opens sealed packets, dispatches the base 9P operations
//! to an [`ExportVfs`], and seals the replies.  An attached canonical
//! `R9RBAC\0\0` policy gates walk/open/create/read/write/remove, including
//! hot-reload demotion of already-open fids; `Treclaim(LIVE_SWAP)` batches
//! dispatch to the revoke-free two-phase swap on the Control lane.
//! [`verify_active_cap_entry`] is the O(1) mid-session canonical revocation
//! recheck for leaf/parent certificate references and user UIDs.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::key::Key;
use crypto::lane::MeshLane;
use crypto::mac::Blake3;
use ds::clientset::ClientSet;
use ds::gcra::{CachedFeedbackCell, ClassFeedbackScales};
use crypto::identity::{
    Certificate, CertificateRef, CrlError, CrlState, CredentialError, FreshCrl, Revocations,
    RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use ds::idset64::IdSet64;
use r9_rbac::{
    DecodedPolicy, PermMask, PolicyScopeIndex, QuotaProfile, QuotaProfileId, ResolvedPrincipalCtx,
    resolve_child_scope_on_walk,
};

use crate::callback::{CallbackError, CallbackKind, PendingCallback, PendingCallbacks};
use crate::callback_pump::OrderedControlQueue;
use crate::chan::msg::{self, Msg};
use crate::chan::tlv::{self, Exts, LeaseFence, PageManifest, PageManifestEntry, QidVolatility};
use crate::chan::transport::{
    Closed, Handshake, RekeyIncoming, Role, Session, TransportConfig, is_rekey_traffic,
};
use crate::devmnt::{FactotumExchange, FactotumRpcChan, MntAuthError, MntIo};
use crate::features::{
    FeatureMask, ServerFeaturePolicy, FEAT_BURST_FENCED_WRITES, FEAT_DATAGRAM_WINDOW,
    FEAT_MULTIPATH, FEAT_OPERATION_ID, FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS, FEAT_SACK_NACK,
};
use crate::operation::{
    canonical_compound, canonical_generic, canonical_open, canonical_remove, canonical_write,
    classify_compound_ops, classify_message, fingerprint, validate_operation_record,
    OperationId, OperationKey, ERR_CONFLICT, ERR_INVALID, ERR_UNSUPPORTED,
};
use crate::operation_journal::{
    BeginResult, MemoryJournalIo, OperationHeader, OperationJournal, OperationJournalIo,
    ReconcileOutcome,
};
use crate::ras::{OpenFormat, RasEvent};
use crate::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseObjectId};
use crate::mcslock::{Lock, LockNode};
use crate::chan::wire::{self, Header, Unverified};
use crate::chan::{HEADER_LEN, MESH_ROUTE_HDR_LEN};
use crate::dat::Qid;
use crate::fid::{StatefulHandle, VolatilityClass};
use crate::migration_wire::{R9_TRECLAIM_MAGIC, RECLAIM_FLAG_LIVE_SWAP};
use crate::mesh_route::{
    AffinityKey, Endpoint, RouteId, RouteInfo, RouteTable, RoutedDatagram,
};
use crate::quota_enforcer::{
    ChargeReceipt, FidToken, PrincipalMeterTable, QuotaRejectReason, QuotaVerdict, RequestKind,
    VerifiedIdentity,
};
use crate::reclaim_batch::{
    FidSnapshot, LeaseMode as ReclaimLeaseMode, MigrationTicketInputs, ReclaimCallerCtx,
    ReclaimStore, ValidatedMigrationTicket, process_certified_live_swap_batch,
    process_live_swap_batch, validate_migration_ticket,
};

mod certified;
pub use certified::{CertifiedExport, ExportAuthority};
pub use crate::reclaim_batch::ReclaimCertificates;

/// A non-console boot-stage marker: the
/// live kernel cannot print once the console path is suspect, so each
/// bootstrap step publishes a number that `#m/status` serves.
pub(crate) static BOOT_STAGE: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(0);

fn production_now() -> u64 {
    crate::clock::now_ms()
}

/// A shared, hot-swappable canonical `R9RBAC\0\0` policy. The session
/// re-reads the policy sequence on every protected transaction, so an
/// in-place swap demotes an already-open fid on its next operation without a
/// reconnect.
pub type RbacPolicyHandle = Arc<Lock<DecodedPolicy>>;

/// The outcome of revalidating one session against a staged successor policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuccessorDisposition {
    /// All session/FID state survives unchanged or with updated metadata.
    Survived,
    /// The session survives with one or more write FIDs demoted to read.
    Demoted,
    /// The session survives but at least one writer could not acknowledge the
    /// write-to-read downgrade and was fenced (only that client is affected).
    Fenced,
    /// The session must close; identity/effective-set/credential changed or
    /// the staged policy no longer admits the principal.
    Close(&'static str),
}

impl SuccessorDisposition {
    /// Whether the caller must close the session.
    pub const fn requires_close(self) -> bool {
        matches!(self, Self::Close(_))
    }
}

/// A detached-session endorsement returned by a successful resume adoption.
pub struct ResumedExport {
    /// The surviving backend VFS adopted by the fresh session.
    pub vfs: alloc::boxed::Box<dyn ExportVfs>,
    /// The rotated selector emitted on the adoption `Rattach`.
    pub selector: [u8; 32],
}

/// The listener-owned detached-session adopter invoked by a fresh certified
/// session's `Tattach` carrying `EXT_RESUME_SELECTOR`.
pub trait ResumeAdopter: Send + Sync {
    /// Verify/fence/remove the detached entry named by `selector` under the
    /// exact certified `binding`, adopt its session state into `session`, and
    /// return the surviving VFS plus a rotated selector.
    fn adopt_resume(
        &self,
        session: &mut ExportSession,
        binding: &CertifiedExport,
        selector: [u8; 32],
        now: u64,
    ) -> crate::Result<ResumedExport>;
}

/// The canonical `Rerror` text for a lost export/VFS root.
pub const ROOT_LOST_ENAME: &str = "export root lost";

/// Classify a root-loss error marker/name from a backend or VFS hook.
pub fn is_root_lost_error(ename: &str) -> bool {
    ename == ROOT_LOST_ENAME
        || ename == "mesh: export root lost"
        || ename == "mesh: export root is not a directory"
}

/// Snapshot of one live FID's listener-visible metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FidMetadataSnapshot {
    pub fid: u32,
    pub path: Vec<u8>,
    pub scope_id: u16,
    pub object: ExportObjectId,
    pub lease_generation: u64,
    pub lease_mode: u8,
    pub opened: bool,
}

/// Callback for listener-wide metadata coordination (NamespaceIndex/RenameGate).
pub trait FidMetadataHook: Send + Sync {
    /// One FID's path/scope/object/lease metadata changed. The removed
    /// tombstone is signalled with an empty path (or via
    /// [`Self::fid_metadata_removed`]).
    #[allow(clippy::too_many_arguments)]
    fn fid_metadata_changed(
        &self,
        client_id: u32,
        fid: u32,
        path: &[u8],
        scope_id: u16,
        object: ExportObjectId,
        lease_generation: u64,
        lease_mode: u8,
    );

    /// One FID was removed/clunked/retired (tombstone).
    fn fid_metadata_removed(&self, client_id: u32, fid: u32) {
        self.fid_metadata_changed(
            client_id,
            fid,
            b"",
            0,
            ExportObjectId::default(),
            0,
            0,
        );
    }
}

/// One coordinated rename request presented to the listener coordinator.
#[derive(Clone, Copy, Debug)]
pub struct RenameRequest<'a> {
    pub client_id: u32,
    pub fid: u32,
    pub old_path: &'a [u8],
    pub new_path: &'a [u8],
    pub old_scope_id: u16,
    pub new_scope_id: u16,
    pub new_parent_scope_id: u16,
}

/// An in-flight coordinated rename. The implementation holds the exclusive
/// RenameGate until `commit` or `abort` consumes this transaction.
pub trait RenameTransaction: Send {
    /// Backend rename succeeded: install metadata across affected sessions and
    /// the listener index while the exclusive coordination is still held.
    fn commit(self: Box<Self>) -> crate::Result<()>;
    /// Backend rename failed or was aborted: release coordination without
    /// installing rename metadata.
    fn abort(self: Box<Self>);
}

/// Listener-supplied rename coordinator (exclusive RenameGate + cross-session
/// validation and metadata installation).
pub trait RenameCoordinator: Send + Sync {
    fn prepare_rename<'a>(
        &'a self,
        request: &RenameRequest<'_>,
    ) -> crate::Result<Box<dyn RenameTransaction + 'a>>;
    /// Shared side held by ordinary operations so a coordinated rename or
    /// successor transition cannot install metadata underneath them.
    fn shared_op_guard(&self) -> crate::Result<Option<Box<dyn core::any::Any>>> {
        Ok(None)
    }
}

/// The canonical CRL view a live-swap batch validates against.
pub struct ReclaimCrl {
    pin: RootPin,
    state: CrlState,
    now_unix: u64,
}

impl ReclaimCrl {
    /// Verify the exact canonical `R9CRL\0\0\0` bytes against the pinned root.
    pub fn new(
        pin: RootPin,
        bytes: &[u8],
        published_unix: u64,
        now_unix: u64,
    ) -> core::result::Result<Self, CrlError> {
        let verified = VerifiedCrl::verify(bytes, &pin, published_unix)?;
        Ok(Self { pin, state: CrlState::restore(verified), now_unix })
    }

    /// Use an already verified canonical list at the supplied trusted time.
    pub fn from_verified(pin: RootPin, verified: VerifiedCrl, now_unix: u64) -> Self {
        Self { pin, state: CrlState::restore(verified), now_unix }
    }

    pub fn pin(&self) -> RootPin {
        self.pin
    }

    pub fn fresh(&self) -> core::result::Result<FreshCrl<'_>, CrlError> {
        self.state.fresh(self.now_unix)
    }
}


#[derive(Clone, Debug)]
struct FidMeta {
    path: Vec<u8>,
    scope_id: u16,
    open_req_perms: PermMask,
    validated_policy_seq: u64,
    validated_perms: PermMask,
    validated_quota_id: Option<QuotaProfileId>,
    opened: bool,
    open_mode: u8,
    principal_uid: Option<Uid>,
    verified_identity: Option<VerifiedIdentity>,
    anonymous_child: Option<u8>,
    owner_client_id: u32,
    qid: Qid,
    object_id: ExportObjectId,
    volatility: VolatilityClass,
    lease_mode: u8,
    lease_generation: u64,
    handle: StatefulHandle,
    quota_fid_token: Option<FidToken>,
    quota_domain_fid: Option<crate::domain_quota::FidToken>,
}

#[derive(Clone)]
struct SessionLease {
    generation: u64,
    exclusive: Option<u32>,
    sharers: ClientSet,
    pins: BTreeMap<u32, u32>,
}

/// Explicit migration lifecycle for a certified session.  Ordinary detached
/// rebind never enters this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationLifecycle {
    Active,
    Quiescing,
    Fenced,
    Committed,
    Aborted,
}

/// One open FID's stable migration state (manifest view).
#[derive(Clone, Debug)]
pub struct MigrationFidState {
    pub fid: u32,
    pub handle: StatefulHandle,
    pub qid: Qid,
    pub object_id: ExportObjectId,
    pub opened: bool,
    pub open_mode: u8,
    pub open_format: OpenFormat,
    pub lease_mode: u8,
    pub lease_generation: u64,
    pub owner_client_id: u32,
    pub principal_uid: Option<u64>,
    pub quota_fid_token: Option<u64>,
    pub quota_domain_fid: Option<u64>,
}

/// One stream's committed migration state (manifest view).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationStreamState {
    pub stream_id: u32,
    pub qid_path: u64,
    pub fid: Option<u32>,
    pub object_path: Option<u64>,
    pub readable: bool,
    pub writable: bool,
    pub credit: u32,
    pub committed: u64,
}

/// One lease's generation and cohort state (manifest view).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationLeaseState {
    pub object: ExportObjectId,
    pub generation: u64,
    pub exclusive: Option<u32>,
    pub sharers: Vec<u32>,
    pub pins: Vec<(u32, u32)>,
}

/// Complete canonical migration manifest and resource vector for a session.
#[derive(Clone, Debug)]
pub struct MigrationManifest {
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub session_version: u64,
    pub required_bytes: u64,
    pub required_ops: u64,
    pub required_fids: u64,
    pub required_streams: u64,
    pub journal_high_water_mark: u64,
    pub journal_backed_up_high_water_mark: u64,
    pub fid_stream_state_digest: [u8; 32],
    pub open_fids: Vec<MigrationFidState>,
    pub streams: Vec<MigrationStreamState>,
    pub leases: Vec<MigrationLeaseState>,
    pub journal_records: Vec<Vec<u8>>,
    pub deferred_tags: Vec<u16>,
}

impl MigrationManifest {
    /// Canonical bytes hashed into `fid_stream_state_digest`.
    pub fn canonical_state_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"r9 migration manifest v1\0");
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        out.extend_from_slice(&self.session_version.to_le_bytes());
        out.extend_from_slice(&(self.open_fids.len() as u32).to_le_bytes());
        for fid in &self.open_fids {
            out.extend_from_slice(&fid.fid.to_le_bytes());
            out.extend_from_slice(&fid.handle.to_wire());
            out.extend_from_slice(&fid.qid.path.to_le_bytes());
            out.extend_from_slice(&fid.qid.vers.to_le_bytes());
            out.push(fid.qid.typ);
            out.extend_from_slice(&fid.object_id.dev.to_le_bytes());
            out.extend_from_slice(&fid.object_id.devno.to_le_bytes());
            out.extend_from_slice(&fid.object_id.qid_path.to_le_bytes());
            out.push(if fid.opened { 1 } else { 0 });
            out.push(fid.open_mode);
            let format = match fid.open_format {
                OpenFormat::Ascii => 0u16,
                OpenFormat::Binary { version } => version,
            };
            out.extend_from_slice(&format.to_le_bytes());
            out.push(fid.lease_mode);
            out.extend_from_slice(&fid.lease_generation.to_le_bytes());
            out.extend_from_slice(&fid.owner_client_id.to_le_bytes());
            match fid.principal_uid {
                Some(uid) => {
                    out.push(1);
                    out.extend_from_slice(&uid.to_le_bytes());
                }
                None => {
                    out.push(0);
                    out.extend_from_slice(&0u64.to_le_bytes());
                }
            }
            match fid.quota_fid_token {
                Some(token) => {
                    out.push(1);
                    out.extend_from_slice(&token.to_le_bytes());
                }
                None => {
                    out.push(0);
                    out.extend_from_slice(&0u64.to_le_bytes());
                }
            }
            match fid.quota_domain_fid {
                Some(token) => {
                    out.push(1);
                    out.extend_from_slice(&token.to_le_bytes());
                }
                None => {
                    out.push(0);
                    out.extend_from_slice(&0u64.to_le_bytes());
                }
            }
        }
        out.extend_from_slice(&(self.streams.len() as u32).to_le_bytes());
        for stream in &self.streams {
            out.extend_from_slice(&stream.stream_id.to_le_bytes());
            out.extend_from_slice(&stream.qid_path.to_le_bytes());
            match stream.fid {
                Some(fid) => {
                    out.push(1);
                    out.extend_from_slice(&fid.to_le_bytes());
                }
                None => {
                    out.push(0);
                    out.extend_from_slice(&0u32.to_le_bytes());
                }
            }
            out.extend_from_slice(&stream.object_path.unwrap_or(0).to_le_bytes());
            out.push(if stream.readable { 1 } else { 0 });
            out.push(if stream.writable { 1 } else { 0 });
            out.extend_from_slice(&stream.credit.to_le_bytes());
            out.extend_from_slice(&stream.committed.to_le_bytes());
        }
        out.extend_from_slice(&(self.leases.len() as u32).to_le_bytes());
        for lease in &self.leases {
            out.extend_from_slice(&lease.object.dev.to_le_bytes());
            out.extend_from_slice(&lease.object.devno.to_le_bytes());
            out.extend_from_slice(&lease.object.qid_path.to_le_bytes());
            out.extend_from_slice(&lease.generation.to_le_bytes());
            out.push(lease.exclusive.is_some() as u8);
            out.extend_from_slice(&lease.exclusive.unwrap_or(0).to_le_bytes());
            out.extend_from_slice(&(lease.sharers.len() as u32).to_le_bytes());
            for id in &lease.sharers {
                out.extend_from_slice(&id.to_le_bytes());
            }
            out.extend_from_slice(&(lease.pins.len() as u32).to_le_bytes());
            for (client, pins) in &lease.pins {
                out.extend_from_slice(&client.to_le_bytes());
                out.extend_from_slice(&pins.to_le_bytes());
            }
        }
        out.extend_from_slice(&(self.journal_records.len() as u32).to_le_bytes());
        for record in &self.journal_records {
            out.extend_from_slice(&(record.len() as u32).to_le_bytes());
            out.extend_from_slice(record);
        }
        out.extend_from_slice(&(self.deferred_tags.len() as u32).to_le_bytes());
        for tag in &self.deferred_tags {
            out.extend_from_slice(&tag.to_le_bytes());
        }
        out
    }
}

struct MigrationLocalRollback {
    fid_meta: BTreeMap<u32, FidMeta>,
    fid_generations: BTreeMap<(u8, u16), u16>,
    leases: BTreeMap<ExportObjectId, SessionLease>,
    open_formats: BTreeMap<u32, OpenFormat>,
}

#[derive(Clone, Copy, Debug)]
struct PendingLease {
    object: ExportObjectId,
    lease_mode: ReclaimLeaseMode,
    generation: u64,
}

/// One FID whose write lease must be downgraded or fenced by the staged
/// successor policy.
#[derive(Clone, Debug)]
pub struct SuccessorDemotion {
    pub fid: u32,
    pub qid: Qid,
    pub object_id: ExportObjectId,
    pub previous_generation: u64,
    pub sync_failed: bool,
}

/// Result of the session-local successor validation phase before lease
/// downgrade acknowledgements are awaited.
pub struct PreparedSuccessor {
    pub disposition: SuccessorDisposition,
    pub demotions: Vec<SuccessorDemotion>,
    pub updated_fids: Vec<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct CreateReservationKey {
    dev: u32,
    devno: u32,
    parent_qid_path: u64,
    name: Vec<u8>,
}

const MAX_CREATE_RESERVATIONS: usize = 4096;

struct CreateReservations {
    next_token: u64,
    entries: BTreeMap<CreateReservationKey, u64>,
}

static CREATE_RESERVATIONS: Lock<CreateReservations> = Lock::new(
    "exportfs-create-reservations",
    CreateReservations { next_token: 1, entries: BTreeMap::new() },
);

struct CreateReservation {
    key: CreateReservationKey,
    token: u64,
    active: bool,
}

impl CreateReservation {
    fn acquire(key: CreateReservationKey) -> core::result::Result<CreateReservation, &'static str> {
        let node = LockNode::new();
        let mut table = CREATE_RESERVATIONS.lock(&node);
        if table.entries.contains_key(&key) || table.entries.len() >= MAX_CREATE_RESERVATIONS {
            return Err("file exists");
        }
        let token = table.next_token;
        table.next_token = table.next_token.wrapping_add(1).max(1);
        table.entries.insert(key.clone(), token);
        drop(table);
        drop(node);
        Ok(CreateReservation { key, token, active: true })
    }

    fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let node = LockNode::new();
        let mut table = CREATE_RESERVATIONS.lock(&node);
        if table.entries.get(&self.key) == Some(&self.token) {
            table.entries.remove(&self.key);
        }
    }
}

impl Drop for CreateReservation {
    fn drop(&mut self) {
        self.release();
    }
}

enum FidAction {
    None,
    Attach { fid: u32, path: Vec<u8>, scope_id: u16 },
    Walk {
        fid: u32,
        newfid: u32,
        path: Vec<u8>,
        scope_id: u16,
        open_req_perms: PermMask,
        seq: u64,
        perms: PermMask,
        quota_id: Option<QuotaProfileId>,
        principal_uid: Option<Uid>,
        verified_identity: Option<VerifiedIdentity>,
    },
    Open {
        fid: u32,
        mode: u8,
        perms: PermMask,
        seq: u64,
        validated: PermMask,
        quota_id: Option<QuotaProfileId>,
    },
    Create {
        fid: u32,
        path: Vec<u8>,
        scope_id: u16,
        mode: u8,
        open_req_perms: PermMask,
        seq: u64,
        validated: PermMask,
        quota_id: Option<QuotaProfileId>,
        principal_uid: Option<Uid>,
        verified_identity: Option<VerifiedIdentity>,
    },
    Wstat {
        fid: u32,
        old_path: Vec<u8>,
        rename: Option<(Vec<u8>, u16)>,
        seq: u64,
        validated: PermMask,
        quota_id: Option<QuotaProfileId>,
    },
    Touch { fid: u32, seq: u64, validated: PermMask, quota_id: Option<QuotaProfileId> },
    Remove { fid: u32 },
}

fn attach_path(aname: &[u8]) -> Vec<u8> {
    if aname.is_empty() {
        return alloc::vec![b'/'];
    }
    let mut path = Vec::with_capacity(aname.len() + 1);
    if aname[0] != b'/' {
        path.push(b'/');
    }
    path.extend_from_slice(aname);
    path
}

fn push_path(path: &mut Vec<u8>, name: &[u8]) {
    if name.is_empty() {
        return;
    }
    if path.last() != Some(&b'/') {
        path.push(b'/');
    }
    path.extend_from_slice(name);
}

fn open_perms(mode: u8) -> PermMask {
    let mut perms = match mode & 0x03 {
        0 => PermMask::READ,
        1 => PermMask::WRITE,
        2 => PermMask::READ.union(PermMask::WRITE),
        _ => PermMask::EXEC,
    };
    if mode & crate::dat::OTRUNC as u8 != 0 {
        perms = perms.union(PermMask::WRITE);
    }
    perms
}

struct ParsedWstat<'a> {
    name: &'a [u8],
    length: Option<u64>,
}

fn parse_wstat_record(stat: &[u8]) -> core::result::Result<ParsedWstat<'_>, &'static str> {
    if stat.len() < 43 {
        return Err("exportfs: short wstat");
    }
    let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
    if inner != stat.len() - 2 {
        return Err("exportfs: malformed wstat");
    }
    let mut cursor = 41usize;
    let mut strings = [&[][..]; 4];
    for slot in &mut strings {
        let end = cursor.checked_add(2).ok_or("exportfs: malformed wstat")?;
        let len_bytes = stat.get(cursor..end).ok_or("exportfs: malformed wstat")?;
        let len = u16::from_le_bytes([len_bytes[0], len_bytes[1]]) as usize;
        let body_start = end;
        let body_end = body_start.checked_add(len).ok_or("exportfs: malformed wstat")?;
        *slot = stat.get(body_start..body_end).ok_or("exportfs: malformed wstat")?;
        cursor = body_end;
    }
    if cursor != stat.len() {
        return Err("exportfs: malformed wstat");
    }
    let name = strings[0];
    if !name.is_empty() {
        validate_component(name).map_err(|_| "exportfs: bad wstat name")?;
    }
    let raw_len = u64::from_le_bytes(stat[33..41].try_into().unwrap());
    let length = (raw_len != u64::MAX).then_some(raw_len);
    Ok(ParsedWstat { name, length })
}

fn path_parent(path: &[u8]) -> &[u8] {
    if path == b"/" {
        return b"/";
    }
    match path.iter().rposition(|&b| b == b'/') {
        Some(0) | None => b"/",
        Some(pos) => &path[..pos],
    }
}

fn path_basename(path: &[u8]) -> &[u8] {
    if path == b"/" {
        return b"";
    }
    path.rsplit(|&b| b == b'/').next().unwrap_or(b"")
}

fn replace_basename(path: &[u8], name: &[u8]) -> Vec<u8> {
    let parent = path_parent(path);
    let mut out = Vec::with_capacity(parent.len() + 1 + name.len());
    out.extend_from_slice(parent);
    if parent != b"/" {
        out.push(b'/');
    }
    out.extend_from_slice(name);
    out
}

fn same_certified_identity(a: &CertifiedExport, b: &CertifiedExport) -> bool {
    a.origin == b.origin
        && a.mapped == b.mapped
        && a.user == b.user
        && a.effective_digest == b.effective_digest
        && a.peer == b.peer
        && a.leaf == b.leaf
        && a.parent == b.parent
}

fn same_identity_binding(a: Option<&VerifiedIdentity>, b: Option<&VerifiedIdentity>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.provider_slot == b.provider_slot
                && a.principal_uid == b.principal_uid
                && a.mapped_uid == b.mapped_uid
                && a.auth_tier == b.auth_tier
                && a.anon_child_bucket == b.anon_child_bucket
                && a.granted_groups.len() == b.granted_groups.len()
                && a.granted_groups.iter().eq(b.granted_groups.iter())
        }
        _ => false,
    }
}

fn resolve_principal_ctx(
    policy: &DecodedPolicy,
    verified_identity: Option<&VerifiedIdentity>,
    uid: Option<Uid>,
) -> Option<ResolvedPrincipalCtx> {
    if let Some(identity) = verified_identity {
        if identity.validate().is_err() || identity.principal_uid != uid {
            return None;
        }
        if identity.is_anonymous() {
            return Some(policy.resolve_anonymous());
        }
        let principal_uid = identity.principal_uid?;
        let ctx =
            policy.resolve_principal(identity.provider_slot, principal_uid, &identity.granted_groups)?;
        if identity.mapped_uid.is_some_and(|mapped| Some(mapped) != ctx.mapped_uid) {
            return None;
        }
        return Some(ctx);
    }
    match uid {
        None => Some(policy.resolve_anonymous()),
        Some(uid) => policy.resolve_principal(0, uid, &IdSet64::new()),
    }
}

fn eval_policy_full(
    policy: &DecodedPolicy,
    verified_identity: Option<&VerifiedIdentity>,
    uid: Option<Uid>,
    scope_id: u16,
) -> Option<(PermMask, Option<QuotaProfileId>, QuotaProfile)> {
    let ctx = resolve_principal_ctx(policy, verified_identity, uid)?;
    let effective = policy.effective_permission(&ctx, scope_id).ok()?;
    Some((effective.perm_mask, effective.quota_id, effective.quota))
}

fn eval_policy_permission(
    policy: &DecodedPolicy,
    verified_identity: Option<&VerifiedIdentity>,
    uid: Option<Uid>,
    scope_id: u16,
) -> Option<(PermMask, Option<QuotaProfileId>)> {
    eval_policy_full(policy, verified_identity, uid, scope_id)
        .map(|(perms, quota_id, _)| (perms, quota_id))
}

/// Bound compound operations and interpret them iteratively on the kernel stack.
pub const MAX_COMPOUND_OPS: usize = 16;

fn decode_compound_ops(op_stream: &[u8]) -> Option<Vec<(u16, Msg)>> {
    let mut ops = Vec::new();
    let mut rest = op_stream;
    while !rest.is_empty() {
        if rest.len() < 7 {
            return None;
        }
        let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if size < 7 || size > rest.len() {
            return None;
        }
        let typ = rest[4];
        let tag = u16::from_le_bytes([rest[5], rest[6]]);
        let message = msg::decode_body(typ, &rest[7..size]).ok()?;
        ops.push((tag, message));
        rest = &rest[size..];
    }
    Some(ops)
}

struct PreparedOperation {
    key: OperationKey,
    header: OperationHeader,
    opcode: u16,
    object: (u32, u32, u64),
    reservation_id: [u8; 16],
    canonical: Vec<u8>,
    reply_budget: usize,
}

fn decode_replayed_compound(semantic: &[u8]) -> CompoundOutcome {
    if let Some((wire::RCOMPOUND, body)) = decode_semantic_reply(semantic) {
        if let Ok(Msg::Rcompound { num_completed, status, result_stream }) =
            msg::decode_body(wire::RCOMPOUND, body)
        {
            return CompoundOutcome {
                num_completed,
                status,
                result_stream,
                reply_fid: None,
                volatile: None,
                error: None,
            };
        }
    }
    CompoundOutcome {
        num_completed: 0,
        status: COMPOUND_EIO,
        result_stream: Vec::new(),
        reply_fid: None,
        volatile: None,
        error: None,
    }
}

/// Internal result of a prefix-atomic compound script, including the fid
/// whose handle-producing reply (if any) rides the Rcompound outer handle.
struct CompoundOutcome {
    num_completed: u16,
    status: u16,
    result_stream: Vec<u8>,
    reply_fid: Option<u32>,
    volatile: Option<QidVolatility>,
    error: Option<&'static str>,
}

fn compound_error(ename: &'static str) -> CompoundOutcome {
    CompoundOutcome {
        num_completed: 0,
        status: COMPOUND_EIO,
        result_stream: Vec::new(),
        reply_fid: None,
        volatile: None,
        error: Some(ename),
    }
}

/// A plain (single-fid) `Treclaim`: `handle[8] epoch[2] token[32]`.
pub const PLAIN_RECLAIM_LEN: usize = 42;

/// `Rcompound.status` values.  The RFC leaves the namespace to the
/// implementation; these are the 9P errno-shaped values the host pins assert.
pub const COMPOUND_OK: u16 = 0;
pub const COMPOUND_EINVAL: u16 = 22;
pub const COMPOUND_ENOENT: u16 = 2;
pub const COMPOUND_EIO: u16 = 5;
/// An op's write fence or open lease was refused (RFC §4.4's words, as the
/// plain `Twrite` and `Tread` answer them).
pub const COMPOUND_EACCES: u16 = 13;
/// Whole-compound quota or allowance refusal (`EDQUOT`).
pub const COMPOUND_EQUOTA: u16 = 122;

/// The current boot stage.
pub fn boot_stage() -> u8 {
    BOOT_STAGE.load(core::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn stage(n: u8) {
    BOOT_STAGE.store(n, core::sync::atomic::Ordering::Relaxed);
}

/// The responder's dialect decision after `Tversion` (D-08).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialectDecision {
    /// The peer speaks `9P2000.aead`; the reply carries this msize.
    NativeAead { negotiated_msize: u32 },
    /// A plain `9P2000` peer: hand it to the legacy gateway.
    DelegateLegacyGateway,
}

/// One open bulk stream's server state (RFC §6.3.2).
#[derive(Clone, Copy, Debug)]
struct StreamState {
    qid: Qid,
    fid: Option<u32>,
    object: Option<ExportObjectId>,
    readable: bool,
    writable: bool,
    credit: u32,
    committed: u64,
}

/// One `Tstream` outcome: the reply payload, the receiver's remaining credit
/// and the last committed byte offset.
pub(crate) struct StreamReply {
    pub data: Vec<u8>,
    pub credit: u32,
    pub committed: u64,
}

/// The shared server-side `Tstream` state machine (RFC §6.3.2).  The sealed
/// export session and the in-kernel loopback server both drive it, so the
/// open/data/credit/fin rules have exactly one implementation.
pub(crate) struct StreamEngine {
    base_ceiling: u32,
    ceiling: u32,
    streams: BTreeMap<u32, StreamState>,
    wakeups: u64,
}

impl StreamEngine {
    /// An engine whose initial and replenished window is `ceiling` bytes.
    pub(crate) fn new(ceiling: u32) -> StreamEngine {
        StreamEngine { base_ceiling: ceiling, ceiling, streams: BTreeMap::new(), wakeups: 0 }
    }

    pub(crate) fn base_ceiling(&self) -> u32 {
        self.base_ceiling
    }

    pub(crate) fn set_ceiling(&mut self, ceiling: u32) {
        let ceiling = ceiling.min(self.base_ceiling);
        if ceiling == self.ceiling {
            return;
        }
        let previous = self.ceiling;
        self.ceiling = ceiling;
        let mut woke = previous == 0 && ceiling > 0;
        for stream in self.streams.values_mut() {
            if previous == 0 && ceiling > 0 && stream.credit == 0 {
                stream.credit = ceiling;
                woke = true;
            } else if stream.credit > ceiling {
                stream.credit = ceiling;
            }
        }
        if woke {
            self.wakeups = self.wakeups.saturating_add(1);
        }
    }

    pub(crate) fn credit_wakeups(&self) -> u64 {
        self.wakeups
    }

    pub(crate) fn credit_of(&self, stream_id: u32) -> Option<u32> {
        self.streams.get(&stream_id).map(|stream| stream.credit)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    /// Serve one decoded `Tstream` against `qid`.  `Err` names the `Rerror`.
    pub(crate) fn serve(
        &mut self,
        message: &Msg,
        qid: Qid,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<StreamReply, &'static str> {
        self.serve_inner(message, qid, None, None, OpenFormat::Ascii, vfs)
    }

    /// Serve one FID-owned `Tstream`; the stream is bound to the exact FID
    /// and backend object, never just a shared qid path.
    pub(crate) fn serve_fid(
        &mut self,
        message: &Msg,
        fid: u32,
        qid: Qid,
        object: ExportObjectId,
        format: OpenFormat,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<StreamReply, &'static str> {
        self.serve_inner(message, qid, Some(fid), Some(object), format, vfs)
    }

    fn serve_inner(
        &mut self,
        message: &Msg,
        qid: Qid,
        fid: Option<u32>,
        object: Option<ExportObjectId>,
        read_format: OpenFormat,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<StreamReply, &'static str> {
        let Msg::Tstream { stream_id, flags, offset, count, data, .. } = message else {
            return Err("not a Tstream");
        };
        let open = flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE);
        if open != 0 && flags & (msg::STREAM_DATA | msg::STREAM_CREDIT) == 0 {
            if let Some(existing) = self.streams.get_mut(stream_id) {
                if existing.qid.path != qid.path
                    || (fid.is_some() && (existing.fid != fid || existing.object != object))
                {
                    return Err("stream already open");
                }
                if flags & msg::STREAM_OPEN_READ != 0 {
                    existing.readable = true;
                }
                if flags & msg::STREAM_OPEN_WRITE != 0 {
                    existing.writable = true;
                }
                return Ok(StreamReply {
                    data: Vec::new(),
                    credit: existing.credit,
                    committed: existing.committed,
                });
            }
            self.streams.insert(
                *stream_id,
                StreamState {
                    qid,
                    fid,
                    object,
                    readable: flags & msg::STREAM_OPEN_READ != 0,
                    writable: flags & msg::STREAM_OPEN_WRITE != 0,
                    credit: self.ceiling,
                    committed: *offset,
                },
            );
            return Ok(StreamReply {
                data: Vec::new(),
                credit: self.ceiling,
                committed: *offset,
            });
        }
        let stream = self.streams.get_mut(stream_id).ok_or("stream is not open")?;
        if stream.qid.path != qid.path
            || (fid.is_some() && stream.fid != fid)
            || (object.is_some() && stream.object != object)
        {
            return Err("stream file mismatch");
        }
        if flags & msg::STREAM_CREDIT != 0 {
            // An empty credit frame replenishes the full window; a nonzero
            // count extends it by that many bytes.
            let before = stream.credit;
            stream.credit = if *count == 0 {
                self.ceiling
            } else {
                stream.credit.saturating_add(*count).min(self.ceiling)
            };
            if before == 0 && stream.credit > 0 {
                self.wakeups = self.wakeups.saturating_add(1);
            }
            return Ok(StreamReply {
                data: Vec::new(),
                credit: stream.credit,
                committed: stream.committed,
            });
        }
        if flags & msg::STREAM_FIN != 0 {
            let stream = self.streams.remove(stream_id).ok_or("stream is not open")?;
            return Ok(StreamReply {
                data: Vec::new(),
                credit: 0,
                committed: stream.committed,
            });
        }
        if flags & msg::STREAM_DATA == 0 {
            return Err("stream flag has no data");
        }
        if *count > stream.credit {
            return Err("stream credit exceeded");
        }
        offset.checked_add(*count as u64).ok_or("stream offset overflow")?;
        let stream_fid = stream.fid;
        let volatility_qid = stream.qid;
        let volatile = match stream_fid {
            Some(fid) => vfs.volatility_fid(fid, &volatility_qid),
            None => vfs.volatility(&volatility_qid),
        } == VolatilityClass::Volatile;
        let batch = wire::data_capacity(self.base_ceiling, wire::RSTREAM, volatile)
            .min(crate::devmnt::BULK_BATCH_BYTES)
            .min((8 * crate::chan::PAGE_LEN) as u32);
        let (data, accepted) = if !data.is_empty() {
            if !stream.writable {
                return Err("stream is not open for writing");
            }
            if *offset != stream.committed {
                return Err("stream write cursor mismatch");
            }
            if data.len() != *count as usize {
                return Err("stream write count does not match the payload");
            }
            let chunk = &data[..data.len().min(crate::devmnt::BULK_BATCH_BYTES as usize)];
            let written = match stream_fid {
                Some(fid) => vfs.write_fid(fid, &stream.qid, *offset, chunk)?,
                None => vfs.write(&stream.qid, *offset, chunk)?,
            };
            if written as usize > chunk.len() {
                return Err("stream write exceeds requested count");
            }
            stream.committed += written as u64;
            (Vec::new(), written)
        } else {
            if !stream.readable {
                return Err("stream is not open for reading");
            }
            let want = (*count).min(batch);
            let data = match stream_fid {
                Some(fid) => vfs.read_fid(fid, &stream.qid, *offset, want, read_format)?,
                None => vfs.read(&stream.qid, *offset, want)?,
            };
            if data.len() > want as usize {
                return Err("stream read exceeds requested count");
            }
            let read = data.len() as u32;
            if !stream.writable && read != 0 {
                stream.committed = *offset + read as u64;
            }
            (data, read)
        };
        stream.credit -= accepted;
        // Piggyback a fresh window when the next full batch would no longer fit.
        if accepted != 0 && stream.credit < batch {
            stream.credit = self.ceiling;
        }
        Ok(StreamReply { data, credit: stream.credit, committed: stream.committed })
    }

    pub(crate) fn close_fid(&mut self, fid: u32) {
        self.streams.retain(|_, stream| stream.fid != Some(fid));
    }

    pub(crate) fn clear(&mut self) {
        self.streams.clear();
    }
}

pub use crate::fid::{ReclaimWindow, DEFAULT_RECLAIM_GRACE_MS};

/// The 20-byte `StreamParamBlock` the RFC pins for `Tstream`/`Rstream`.
pub const STREAM_PARAM_LEN: usize = 20;

/// `stream_id[4] offset[8] count[4] flags[2] reserved[2]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamParamBlock {
    pub stream_id: u32,
    pub offset: u64,
    pub count: u32,
    pub flags: u16,
    pub reserved: u16,
}

impl StreamParamBlock {
    /// The 20-byte wire form.
    pub fn to_bytes(&self) -> [u8; STREAM_PARAM_LEN] {
        let mut out = [0u8; STREAM_PARAM_LEN];
        out[0..4].copy_from_slice(&self.stream_id.to_le_bytes());
        out[4..12].copy_from_slice(&self.offset.to_le_bytes());
        out[12..16].copy_from_slice(&self.count.to_le_bytes());
        out[16..18].copy_from_slice(&self.flags.to_le_bytes());
        out[18..20].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    /// Decode the pinned 20-byte form.
    pub fn from_bytes(bytes: &[u8; STREAM_PARAM_LEN]) -> StreamParamBlock {
        StreamParamBlock {
            stream_id: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            offset: u64::from_le_bytes(bytes[4..12].try_into().expect("8")),
            count: u32::from_le_bytes(bytes[12..16].try_into().expect("4")),
            flags: u16::from_le_bytes(bytes[16..18].try_into().expect("2")),
            reserved: u16::from_le_bytes(bytes[18..20].try_into().expect("2")),
        }
    }
}

/// The canonical committed-page digest: `BLAKE3` over the valid prefix
/// followed by zeroes to the full 4 KiB page.
pub fn canonical_page_digest(data: &[u8]) -> [u8; 32] {
    let mut page = [0u8; crate::chan::PAGE_LEN];
    let n = data.len().min(page.len());
    page[..n].copy_from_slice(&data[..n]);
    let digest = crypto::mac::blake3_hash(&page);
    page.fill(0);
    digest
}

/// Explicit opt-in capability for an export authority that can produce
/// authoritative per-page digests.  `SimpleVfs` and mutable/default exports
/// do not implement this, so volatility alone never establishes content
/// addressing.
pub trait PageManifestCapability {
    /// Stable authority identifier bound into every manifest.
    fn manifest_authority_id(&self) -> u32;
    /// Authoritative valid length (`1..=4096`) of logical page `page_index`
    /// of `qid`, or `None` when this authority cannot digest that page.
    fn authoritative_page_len(&self, qid: &Qid, page_index: u64) -> Option<u32>;

    /// Produce the manifest for an eligible response.  The default validates
    /// the request/response shape and canonicalizes the digests; an authority
    /// may override, and the export session re-validates every field.
    fn page_manifest(
        &self,
        qid: &Qid,
        offset: u64,
        requested_count: u32,
        data: &[u8],
    ) -> Option<PageManifest> {
        canonical_page_manifest(self, qid, offset, requested_count, data).ok().flatten()
    }
}

/// Compute the canonical manifest for a response, or `None` when the
/// response is not manifest-eligible (unaligned, empty, too many pages,
/// transient short read, or no authoritative page length).
pub fn canonical_page_manifest<C: PageManifestCapability + ?Sized>(
    cap: &C,
    qid: &Qid,
    offset: u64,
    requested_count: u32,
    data: &[u8],
) -> core::result::Result<Option<PageManifest>, &'static str> {
    if !msg::page_manifest_eligible(crate::chan::wire::RREAD, offset, requested_count, data.len()) {
        return Ok(None);
    }
    let pages = data.len().div_ceil(crate::chan::PAGE_LEN);
    if !(1..=8).contains(&pages) {
        return Ok(None);
    }
    let first_page_index = offset / crate::chan::PAGE_LEN as u64;
    if first_page_index.checked_add(pages as u64).is_none() {
        return Err("exportfs: page index overflow");
    }
    let mut entries = [PageManifestEntry::default(); 8];
    for (i, entry) in entries.iter_mut().enumerate().take(pages) {
        let start = i * crate::chan::PAGE_LEN;
        let end = (start + crate::chan::PAGE_LEN).min(data.len());
        let chunk = &data[start..end];
        let page_index = first_page_index + i as u64;
        let Some(authoritative) = cap.authoritative_page_len(qid, page_index) else {
            return Ok(None);
        };
        if authoritative == 0 || authoritative > crate::chan::PAGE_LEN as u32 {
            return Err("exportfs: authoritative page length out of range");
        }
        if authoritative as usize != chunk.len() {
            // A short response is eligible only when its valid_len is the
            // authoritative object-page length; transient short reads are not.
            return Ok(None);
        }
        *entry = PageManifestEntry {
            valid_len: authoritative,
            page_blake3: canonical_page_digest(chunk),
        };
    }
    let manifest = PageManifest::from_entries(
        cap.manifest_authority_id(),
        qid.path,
        qid.vers,
        first_page_index,
        &entries[..pages],
    )
    .ok_or("exportfs: invalid page manifest")?;
    Ok(Some(manifest))
}

/// Validate a generated or received manifest against the capability, object
/// identity, request coordinates and response bytes.
pub fn validate_response_manifest<C: PageManifestCapability + ?Sized>(
    manifest: &PageManifest,
    cap: &C,
    qid: &Qid,
    offset: u64,
    requested_count: u32,
    data: &[u8],
) -> core::result::Result<(), &'static str> {
    if !msg::page_manifest_eligible(crate::chan::wire::RREAD, offset, requested_count, data.len()) {
        return Err("exportfs: manifest on ineligible response");
    }
    let pages = data.len().div_ceil(crate::chan::PAGE_LEN);
    if !(1..=8).contains(&pages) {
        return Err("exportfs: manifest page count out of range");
    }
    if manifest.authority_id != cap.manifest_authority_id() {
        return Err("exportfs: manifest authority mismatch");
    }
    if manifest.qid_path != qid.path || manifest.qid_vers != qid.vers {
        return Err("exportfs: manifest qid mismatch");
    }
    let first_page_index = offset / crate::chan::PAGE_LEN as u64;
    if manifest.first_page_index != first_page_index {
        return Err("exportfs: manifest page index mismatch");
    }
    if manifest.entries().len() != pages {
        return Err("exportfs: manifest entry count mismatch");
    }
    if manifest.first_page_index.checked_add(pages as u64).is_none() {
        return Err("exportfs: manifest page index overflow");
    }
    for (i, entry) in manifest.entries().iter().enumerate() {
        let start = i * crate::chan::PAGE_LEN;
        let end = (start + crate::chan::PAGE_LEN).min(data.len());
        let chunk = &data[start..end];
        if entry.valid_len == 0 || entry.valid_len > crate::chan::PAGE_LEN as u32 {
            return Err("exportfs: manifest valid_len out of range");
        }
        if entry.valid_len as usize != chunk.len() {
            return Err("exportfs: manifest valid_len mismatch");
        }
        let Some(authoritative) = cap.authoritative_page_len(qid, first_page_index + i as u64)
        else {
            return Err("exportfs: manifest page not authoritative");
        };
        if authoritative != entry.valid_len {
            return Err("exportfs: manifest valid_len not authoritative");
        }
        if canonical_page_digest(chunk) != entry.page_blake3 {
            return Err("exportfs: manifest digest mismatch");
        }
    }
    Ok(())
}

fn response_manifest(
    vfs: &dyn ExportVfs,
    features: FeatureMask,
    qid: &Qid,
    offset: u64,
    requested_count: u32,
    data: &[u8],
) -> core::result::Result<Option<PageManifest>, &'static str> {
    if features & FEAT_PAGE_MANIFEST == 0 {
        return Ok(None);
    }
    let Some(cap) = vfs.page_manifest_capability() else {
        return Ok(None);
    };
    let Some(manifest) = cap.page_manifest(qid, offset, requested_count, data) else {
        return Ok(None);
    };
    validate_response_manifest(&manifest, cap, qid, offset, requested_count, data)?;
    Ok(Some(manifest))
}

/// Stable backend object identity for export bookkeeping and leases.
/// `qid.vers` is a version/generation and deliberately excluded.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ExportObjectId {
    pub dev: u32,
    pub devno: u32,
    pub qid_path: u64,
}

impl ExportObjectId {
    pub const fn new(dev: u32, devno: u32, qid_path: u64) -> Self {
        ExportObjectId { dev, devno, qid_path }
    }

    pub fn from_qid(qid: &Qid) -> Self {
        ExportObjectId { dev: 0, devno: 0, qid_path: qid.path }
    }

    /// Convert to the lease-domain object identity.
    pub const fn to_lease_object(self) -> LeaseObjectId {
        LeaseObjectId { dev: self.dev, devno: self.devno, qid_path: self.qid_path }
    }
}

impl From<ExportObjectId> for LeaseObjectId {
    fn from(value: ExportObjectId) -> Self {
        value.to_lease_object()
    }
}

impl From<LeaseObjectId> for ExportObjectId {
    fn from(value: LeaseObjectId) -> Self {
        ExportObjectId { dev: value.dev, devno: value.devno, qid_path: value.qid_path }
    }
}

/// Maximum accepted export component name length.
pub const MAX_EXPORT_NAME_LEN: usize = 255;

fn validate_component(name: &[u8]) -> core::result::Result<(), &'static str> {
    if name.is_empty()
        || name == b"."
        || name == b".."
        || name.len() > MAX_EXPORT_NAME_LEN
        || name.contains(&b'/')
        || name.contains(&0)
        || core::str::from_utf8(name).is_err()
    {
        return Err("bad name");
    }
    Ok(())
}

/// Validate a canonical export-relative RBAC path (`/` or `/a/b`).
pub(super) fn validate_export_path(path: &[u8]) -> core::result::Result<(), &'static str> {
    if path.is_empty() || path[0] != b'/' || path.contains(&0) {
        return Err("bad path");
    }
    if path == b"/" {
        return Ok(());
    }
    if path.ends_with(b"/") {
        return Err("bad path");
    }
    for part in path[1..].split(|&b| b == b'/') {
        validate_component(part)?;
    }
    Ok(())
}

fn policy_scope_for_path(policy: &DecodedPolicy, path: &[u8]) -> Option<u16> {
    validate_export_path(path).ok()?;
    let text = core::str::from_utf8(path).ok()?;
    Some(policy.scope_by_path(text).map_or(0, |scope| scope.scope_id))
}

/// The file operations an export session serves.
pub trait ExportVfs {
    /// The tree's root qid.
    fn root_qid(&self) -> Qid;
    /// Walk one component from `from` (the fid's current qid).
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str>;
    /// Latch the per-open format at open time (`EXT_OBINARY`, OBIN-01).
    fn open(
        &mut self,
        _qid: &Qid,
        _mode: u8,
        _format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        Ok(())
    }
    /// Read `count` bytes at `offset`.
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str>;
    /// Read using the per-open format latched by `open` (ASCII by default).
    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        _format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.read(qid, offset, count)
    }
    /// Write `data` at `offset`, returning the byte count.
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str>;
    /// Stat one qid as a standalone stat(5) record (size prefix included).
    fn stat(&self, _qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        Err("exportfs: stat unsupported")
    }
    /// Apply a stat(5) wstat record to one qid.
    fn wstat(&mut self, _qid: &Qid, _stat: &[u8]) -> core::result::Result<(), &'static str> {
        Err("exportfs: wstat unsupported")
    }
    /// Forwarding relay hook: the request's relative `EXT_DEADLINE` budget
    /// and the relay's arrival timestamp in milliseconds.
    fn set_request_deadline(&mut self, _deadline_ns: Option<u64>, _arrived_ms: u64) {}
    /// Create `name` under `from`.  The default refuses.
    fn create(&mut self, _from: &Qid, _name: &[u8], _mode: u8) -> core::result::Result<Qid, &'static str> {
        Err("exportfs: create unsupported")
    }
    /// Remove `qid`.  The default refuses.
    fn remove(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
        Err("exportfs: remove unsupported")
    }
    /// Release a fid's server state.
    fn clunk(&mut self, _qid: &Qid) {}
    /// The qid's volatility class (RFC §7).  The boot tree is read-only, so
    /// the default is immutable; a mutable export overrides it.
    fn volatility(&self, _qid: &Qid) -> VolatilityClass {
        VolatilityClass::Immutable
    }
    /// Opaque backend state snapshot for certified migration adoption.
    fn migration_snapshot(&self) -> Option<Vec<u8>> {
        None
    }
    /// Restore an opaque backend state snapshot on a fresh destination.
    fn migration_restore(&mut self, _blob: &[u8]) -> core::result::Result<(), &'static str> {
        Err("exportfs: migration restore unsupported")
    }
    /// Optional explicit page-manifest capability.  `None` is the default so
    /// mutable/legacy exports never become content-addressed by volatility.
    fn page_manifest_capability(&self) -> Option<&dyn PageManifestCapability> {
        None
    }
    /// Whole-FID durable commit hook (P5A.5).  Successful `Rsync` is only
    /// emitted after this returns `Ok`.  The default refuses honestly.
    fn sync(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
        Err("exportfs: sync unsupported")
    }
    /// P6C forwarding hook: a validated `EXT_LEASE_FENCE` was supplied for a
    /// write/stream operation on `qid`.  The default preserves legacy VFSes.
    fn on_lease_fence(&mut self, _qid: &Qid, _fence: crate::chan::tlv::LeaseFence) {}
    /// P6C forwarding hook: whole-FID durable commit with the request's
    /// explicit lease generation.  Existing VFSes fall through to [`Self::sync`].
    fn sync_fenced(
        &mut self,
        qid: &Qid,
        _lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.sync(qid)
    }

    // ---- FID-aware hooks -------------------------------------------------
    // Existing QID-keyed implementors remain valid through these defaults.
    // A FID-owned namespace backend overrides them to carry source/destination
    // FID state, full create permissions and pre-effect reservations.
    fn attach_fid(&mut self, _fid: u32, _aname: &[u8]) -> core::result::Result<Qid, &'static str> {
        Ok(self.root_qid())
    }
    fn walk_fid(
        &mut self,
        _fid: u32,
        from: &Qid,
        _newfid: u32,
        name: &[u8],
    ) -> core::result::Result<Qid, &'static str> {
        self.walk(from, name)
    }
    /// Zero-name clone: create an independent backend FID for `newfid`
    /// naming the same object as `from_fid`.
    fn clone_fid(
        &mut self,
        _from_fid: u32,
        _newfid: u32,
        qid: &Qid,
    ) -> core::result::Result<Qid, &'static str> {
        Ok(*qid)
    }
    fn open_fid(
        &mut self,
        _fid: u32,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.open(qid, mode, format)
    }
    fn read_fid(
        &mut self,
        _fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.read_with_format(qid, offset, count, format)
    }
    fn write_fid(
        &mut self,
        _fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.write(qid, offset, data)
    }
    fn stat_fid(&self, _fid: u32, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        self.stat(qid)
    }
    fn wstat_fid(
        &mut self,
        _fid: u32,
        qid: &Qid,
        stat: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.wstat(qid, stat)
    }
    fn create_fid(
        &mut self,
        _fid: u32,
        from: &Qid,
        name: &[u8],
        _perm: u32,
        mode: u8,
        _format: OpenFormat,
    ) -> core::result::Result<Qid, &'static str> {
        self.create(from, name, mode)
    }
    fn rollback_create_fid(
        &mut self,
        _fid: u32,
        _parent: &Qid,
        _name: &[u8],
        qid: &Qid,
    ) -> core::result::Result<(), &'static str> {
        self.remove(qid)
    }
    /// Commit a successful FID-transforming create (release any retained
    /// parent state; never invoked on rollback).
    fn commit_create_fid(&mut self, _fid: u32, _qid: &Qid) {}
    fn remove_fid(&mut self, _fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.remove(qid)
    }
    fn clunk_fid(&mut self, _fid: u32, qid: &Qid) {
        self.clunk(qid)
    }
    /// Release an unserved/refused FID without invoking ORCLOSE removal.
    fn discard_fid(&mut self, fid: u32, qid: &Qid) {
        self.clunk_fid(fid, qid);
    }
    fn volatility_fid(&self, _fid: u32, qid: &Qid) -> VolatilityClass {
        self.volatility(qid)
    }
    fn sync_fid(&mut self, _fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.sync(qid)
    }
    fn sync_fid_fenced(
        &mut self,
        _fid: u32,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.sync_fenced(qid, lease_generation)
    }
    fn object_identity(&self, _fid: u32, qid: &Qid) -> ExportObjectId {
        ExportObjectId::from_qid(qid)
    }
    fn on_lease_fence_fid(
        &mut self,
        _fid: u32,
        qid: &Qid,
        fence: crate::chan::tlv::LeaseFence,
    ) {
        self.on_lease_fence(qid, fence);
    }
    /// Optional backend reservation acquired before a create effect.  The
    /// dispatcher also serializes creates through a process-wide parent/name
    /// reservation table.
    fn reserve_create(
        &mut self,
        _parent_fid: u32,
        _parent: &Qid,
        _name: &[u8],
    ) -> core::result::Result<(), &'static str> {
        Ok(())
    }
    fn release_create_reservation(&mut self, _parent_fid: u32, _parent: &Qid, _name: &[u8]) {}
    /// Optional backend reservation acquired before an existing-object open.
    fn reserve_open(
        &mut self,
        _fid: u32,
        _qid: &Qid,
        _write: bool,
    ) -> core::result::Result<(), &'static str> {
        Ok(())
    }
    fn release_open_reservation(&mut self, _fid: u32, _qid: &Qid) {}

    // ---- Operation-ID idempotency / reconciliation contract ------------
    /// Whether this backend can atomically associate `(export_id,
    /// logical_session_id, operation_id)` with a mutation and reconcile it.
    fn mutation_support(&self) -> MutationSupport {
        MutationSupport::Unsupported
    }
    /// Record the intent association before applying the backend effect.
    fn begin_operation(&mut self, _ctx: &BackendOperation<'_>) -> core::result::Result<(), &'static str> {
        Err(ERR_UNSUPPORTED)
    }
    /// Atomically record the semantic reply for an applied operation.
    fn finish_operation(
        &mut self,
        _ctx: &BackendOperation<'_>,
        _reply_type: u8,
        _semantic_reply: &[u8],
    ) -> core::result::Result<(), &'static str> {
        Err(ERR_UNSUPPORTED)
    }
    /// Authoritatively reconcile one unresolved operation.
    fn reconcile_operation(&mut self, _key: &OperationKey) -> ReconcileOutcome {
        ReconcileOutcome::RetryLater
    }
}

/// Mutable-backend idempotency capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationSupport {
    /// AEAD mutations under `FEAT_OPERATION_ID` refuse before effect.
    Unsupported,
    /// The backend implements begin/finish/reconcile for operation keys.
    Idempotent,
}

/// Operation context handed to an idempotent backend.
#[derive(Clone, Copy, Debug)]
pub struct BackendOperation<'a> {
    pub key: OperationKey,
    pub backend_token: [u8; 16],
    pub opcode: u16,
    pub canonical_operation: &'a [u8],
}

fn encode_semantic_reply(reply_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + body.len());
    out.push(reply_type);
    out.extend_from_slice(body);
    out
}

fn decode_semantic_reply(raw: &[u8]) -> Option<(u8, &[u8])> {
    let (typ, body) = raw.split_first()?;
    Some((*typ, body))
}

/// A tiny in-memory tree used by the host pins.
pub struct SimpleVfs {
    root: Qid,
    entries: BTreeMap<Vec<u8>, (Qid, Vec<u8>)>,
    volatility: BTreeMap<u64, VolatilityClass>,
    formats: BTreeMap<u64, OpenFormat>,
    next_path: u64,
    sync_fail: bool,
    sync_count: u64,
    synced_qids: Vec<u64>,
    operation_results: BTreeMap<OperationKey, Vec<u8>>,
    operation_pending: Option<OperationKey>,
    write_calls: u64,
}

impl SimpleVfs {
    /// An empty root.
    pub fn new() -> SimpleVfs {
        SimpleVfs {
            root: Qid { path: 1, vers: 0, typ: 0x80 },
            entries: BTreeMap::new(),
            volatility: BTreeMap::new(),
            formats: BTreeMap::new(),
            next_path: 2,
            sync_fail: false,
            sync_count: 0,
            synced_qids: Vec::new(),
            operation_results: BTreeMap::new(),
            operation_pending: None,
            write_calls: 0,
        }
    }

    /// Add a file.
    pub fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        let qid = Qid { path: self.next_path, vers: 0, typ: 0 };
        self.next_path += 1;
        self.entries.insert(name.to_vec(), (qid, bytes.to_vec()));
        qid
    }

    /// Override the volatility class reported for a qid path.
    pub fn set_volatility(&mut self, qid_path: u64, class: VolatilityClass) {
        self.volatility.insert(qid_path, class);
    }

    pub fn open_format_of(&self, qid_path: u64) -> Option<OpenFormat> {
        self.formats.get(&qid_path).copied()
    }

    /// Make the next durable hook fail with `durable sync failed`.
    pub fn set_sync_failure(&mut self, fail: bool) {
        self.sync_fail = fail;
    }

    /// Current bytes of a simple file (host test inspection seam).
    pub fn content_of(&self, qid_path: u64) -> Option<&[u8]> {
        self.by_id(qid_path).map(|(_, bytes)| bytes.as_slice())
    }

    /// Number of backend write calls (idempotency/replay proof).
    pub fn write_calls(&self) -> u64 {
        self.write_calls
    }

    /// Number of durable hook invocations.
    pub fn sync_count(&self) -> u64 {
        self.sync_count
    }

    /// Qid paths passed to the durable hook, in call order.
    pub fn synced_qids(&self) -> Vec<u64> {
        self.synced_qids.clone()
    }

    fn by_id(&self, id: u64) -> Option<&(Qid, Vec<u8>)> {
        self.entries.values().find(|(qid, _)| qid.path == id)
    }
}

impl ExportVfs for SimpleVfs {
    fn root_qid(&self) -> Qid {
        self.root
    }
    fn mutation_support(&self) -> MutationSupport {
        MutationSupport::Idempotent
    }
    fn begin_operation(&mut self, ctx: &BackendOperation<'_>) -> core::result::Result<(), &'static str> {
        self.operation_pending = Some(ctx.key);
        Ok(())
    }
    fn finish_operation(
        &mut self,
        ctx: &BackendOperation<'_>,
        reply_type: u8,
        semantic_reply: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.operation_results
            .insert(ctx.key, encode_semantic_reply(reply_type, semantic_reply));
        self.operation_pending = None;
        Ok(())
    }
    fn reconcile_operation(&mut self, key: &OperationKey) -> ReconcileOutcome {
        match self.operation_results.get(key) {
            Some(reply) => ReconcileOutcome::Applied(reply.clone()),
            None => ReconcileOutcome::NotApplied,
        }
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("exportfs: no such file");
        }
        self.entries.get(name).map(|(qid, _)| *qid).ok_or("exportfs: no such file")
    }
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
        let (_, bytes) = self.by_id(qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }
    fn open(
        &mut self,
        qid: &Qid,
        _mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        if self.by_id(qid.path).is_some() {
            self.formats.insert(qid.path, format);
            Ok(())
        } else if qid.path == self.root.path {
            Ok(())
        } else {
            Err("exportfs: no such file")
        }
    }
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
        const MAX_SIMPLE_FILE_BYTES: usize = 64 * 1024 * 1024;
        self.write_calls = self.write_calls.saturating_add(1);
        let (_, bytes) = self.entries.values_mut().find(|(q, _)| q.path == qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        let end = start.checked_add(data.len()).ok_or("exportfs: offset")?;
        if end > MAX_SIMPLE_FILE_BYTES {
            return Err("exportfs: offset");
        }
        if end > bytes.len() {
            bytes.resize(end, 0);
        }
        bytes[start..end].copy_from_slice(data);
        Ok(data.len() as u32)
    }
    fn create(&mut self, from: &Qid, name: &[u8], _mode: u8) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("exportfs: not a directory");
        }
        if self.entries.contains_key(name) {
            return Err("exportfs: file exists");
        }
        Ok(self.add_file(name, b""))
    }
    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let before = self.entries.len();
        self.entries.retain(|_, (q, _)| q.path != qid.path);
        if self.entries.len() == before {
            return Err("exportfs: no such file");
        }
        Ok(())
    }
    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        let (name, len, mode) = if qid.path == self.root.path {
            (b"".as_slice(), 0u64, 0x8000_0000 | 0o555)
        } else {
            let (name, (_, bytes)) = self
                .entries
                .iter()
                .find(|(_, (q, _))| q.path == qid.path)
                .ok_or("exportfs: no such file")?;
            (name.as_slice(), bytes.len() as u64, 0o644)
        };
        let need = 41 + (2 + name.len()) + 3 * (2 + 6);
        let mut buf = alloc::vec![0u8; need];
        let n = {
            let mut w = crate::dat::StatWriter::new(&mut buf);
            w.u16(0);
            w.u32(0);
            w.u8(qid.typ);
            w.u32(qid.vers);
            w.u64(qid.path);
            w.u32(mode);
            w.u32(0);
            w.u32(0);
            w.u64(len);
            w.string(name);
            w.string(b"glenda");
            w.string(b"glenda");
            w.string(b"glenda");
            w.finish() as usize
        };
        let _ = n;
        let used = 41 + (2 + name.len()) + 3 * (2 + 6);
        buf.truncate(used);
        Ok(buf)
    }
    fn wstat(&mut self, qid: &Qid, stat: &[u8]) -> core::result::Result<(), &'static str> {
        if stat.len() < 41 {
            return Err("exportfs: short wstat");
        }
        let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
        if inner != stat.len() - 2 {
            return Err("exportfs: malformed wstat");
        }
        let name_len = u16::from_le_bytes([stat[41], stat[42]]) as usize;
        let name_end = 43usize.checked_add(name_len).ok_or("exportfs: malformed wstat")?;
        let name = stat.get(43..name_end).ok_or("exportfs: malformed wstat")?;
        if name.contains(&b'/') || name.contains(&0) {
            return Err("exportfs: bad wstat name");
        }
        let new_len = u64::from_le_bytes(stat[33..41].try_into().unwrap());
        if qid.path == self.root.path {
            if !name.is_empty() {
                return Err("exportfs: cannot rename root");
            }
            return Ok(());
        }
        let Some((old_name, _)) = self.entries.iter().find(|(_, (q, _))| q.path == qid.path) else {
            return Err("exportfs: no such file");
        };
        let old_name = old_name.clone();
        if !name.is_empty() && name != old_name.as_slice() {
            if self.entries.contains_key(name) {
                return Err("exportfs: file exists");
            }
            let entry = self.entries.remove(&old_name).ok_or("exportfs: no such file")?;
            self.entries.insert(name.to_vec(), entry);
        }
        let (_, bytes) = self
            .entries
            .values_mut()
            .find(|(q, _)| q.path == qid.path)
            .ok_or("exportfs: no such file")?;
        let target = usize::try_from(new_len).map_err(|_| "exportfs: offset")?;
        if target > 64 * 1024 * 1024 {
            return Err("exportfs: offset");
        }
        bytes.resize(target, 0);
        Ok(())
    }
    fn clunk(&mut self, _qid: &Qid) {}
    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.volatility.get(&qid.path).copied().unwrap_or(VolatilityClass::Immutable)
    }
    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.sync_count = self.sync_count.saturating_add(1);
        self.synced_qids.push(qid.path);
        if self.sync_fail {
            return Err("durable sync failed");
        }
        Ok(())
    }
    fn migration_snapshot(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        out.extend_from_slice(b"R9SVFS1\0");
        out.extend_from_slice(&self.next_path.to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for (name, (qid, bytes)) in &self.entries {
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(&qid.path.to_le_bytes());
            out.extend_from_slice(&qid.vers.to_le_bytes());
            out.push(qid.typ);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        out.extend_from_slice(&(self.formats.len() as u32).to_le_bytes());
        for (path, format) in &self.formats {
            out.extend_from_slice(&path.to_le_bytes());
            let (binary, version) = match format {
                OpenFormat::Ascii => (0u8, 0u16),
                OpenFormat::Binary { version } => (1u8, *version),
            };
            out.push(binary);
            out.extend_from_slice(&version.to_le_bytes());
        }
        out.extend_from_slice(&(self.volatility.len() as u32).to_le_bytes());
        for (path, class) in &self.volatility {
            out.extend_from_slice(&path.to_le_bytes());
            out.push(class.as_byte());
        }
        Some(out)
    }

    fn migration_restore(&mut self, blob: &[u8]) -> core::result::Result<(), &'static str> {
        fn take<'a>(raw: &'a [u8], at: &mut usize, n: usize) -> core::result::Result<&'a [u8], &'static str> {
            if at.checked_add(n).is_none_or(|end| end > raw.len()) {
                return Err("simple vfs snapshot truncated");
            }
            let out = &raw[*at..*at + n];
            *at += n;
            Ok(out)
        }
        let mut at = 0usize;
        if take(blob, &mut at, 8)? != b"R9SVFS1\0" {
            return Err("simple vfs snapshot magic");
        }
        let next_path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
        let n = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        let mut entries = BTreeMap::new();
        for _ in 0..n {
            let name_len = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            let name = take(blob, &mut at, name_len)?.to_vec();
            let path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let vers = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let typ = take(blob, &mut at, 1)?[0];
            let len = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            let bytes = take(blob, &mut at, len)?.to_vec();
            entries.insert(name, (Qid { path, vers, typ }, bytes));
        }
        let fn_ = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        let mut formats = BTreeMap::new();
        for _ in 0..fn_ {
            let path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let binary = take(blob, &mut at, 1)?[0] != 0;
            let version = u16::from_le_bytes(take(blob, &mut at, 2)?.try_into().unwrap());
            formats.insert(path, if binary { OpenFormat::Binary { version } } else { OpenFormat::Ascii });
        }
        let vn = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        let mut volatility = BTreeMap::new();
        for _ in 0..vn {
            let path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let class = VolatilityClass::from_byte(take(blob, &mut at, 1)?[0])?;
            volatility.insert(path, class);
        }
        if at != blob.len() {
            return Err("simple vfs snapshot trailing bytes");
        }
        self.entries = entries;
        self.next_path = next_path;
        self.formats = formats;
        self.volatility = volatility;
        Ok(())
    }

}

mod segments;

/// The cleartext bootstrap for one server connection.
pub struct ServerBootstrapDriver {
    segments: Option<segments::Auth>,
    require_certified: bool,
    handshake: Handshake,
    epoch: u16,
    msize: u32,
    feature_policy: ServerFeaturePolicy,
    negotiated_features: FeatureMask,
    datagram_mesh: bool,
    session: Option<Session>,
    server_exchange: Vec<u8>,
}

impl ServerBootstrapDriver {
    /// A fresh server driver whose `Rversion` names `epoch`.
    pub fn new(epoch: u16, config: TransportConfig) -> ServerBootstrapDriver {
        ServerBootstrapDriver {
            segments: None,
            require_certified: false,
            handshake: Handshake::new(Role::Server, config),
            epoch,
            msize: config.msize,
            feature_policy: ServerFeaturePolicy::current(),
            negotiated_features: 0,
            datagram_mesh: config.datagram_mesh,
            session: None,
            server_exchange: Vec::new(),
        }
    }

    /// A fresh server driver with an explicit feature policy.
    pub fn with_feature_policy(
        epoch: u16,
        config: TransportConfig,
        policy: ServerFeaturePolicy,
    ) -> ServerBootstrapDriver {
        ServerBootstrapDriver { feature_policy: policy, ..Self::new(epoch, config) }
    }

    pub fn certified(epoch: u16, config: TransportConfig) -> Self {
        Self {
            require_certified: true,
            feature_policy: ServerFeaturePolicy {
                supported: crate::features::CERTIFIED_SERVER_FEATURES,
            },
            ..Self::new(epoch, config)
        }
    }

    pub fn segmented(epoch: u16, config: TransportConfig, user: &[u8]) -> Self {
        Self { segments: Some(segments::Auth::new(user)), ..Self::certified(epoch, config) }
    }

    /// Certified segmented server driver with an explicit feature policy.
    pub fn segmented_with_feature_policy(
        epoch: u16,
        config: TransportConfig,
        user: &[u8],
        policy: ServerFeaturePolicy,
    ) -> Self {
        Self {
            feature_policy: policy,
            ..Self::segmented(epoch, config, user)
        }
    }

    /// The epoch this driver answers with.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// The feature mask this server negotiated on `Tversion`.
    pub fn negotiated_features(&self) -> FeatureMask {
        self.negotiated_features
    }

    /// Alias for [`Self::negotiated_features`].
    pub fn feature_mask(&self) -> FeatureMask {
        self.negotiated_features
    }

    /// Handle one cleartext frame, returning the reply and (on the final
    /// `Tread`) the sealed session.
    pub fn on_plain_frame(
        &mut self,
        frame: &[u8],
        factotum: &mut dyn crate::devmnt::FactotumRpcChan,
    ) -> core::result::Result<
        (Vec<u8>, Option<alloc::boxed::Box<ExportSession>>, Option<DialectDecision>),
        MntAuthError,
    >
    {
        if frame.len() < 7 {
            return Err(MntAuthError::Protocol);
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        if let Some(auth) = &mut self.segments {
            match auth.step(frame, self.msize, factotum)? {
                segments::Step::Version => (),
                segments::Step::Reply(reply) => {
                    self.handshake.absorb_plain(frame);
                    self.handshake.absorb_plain(&reply);
                    return Ok((reply, None, None));
                }
                segments::Step::Finish(last) => self.server_exchange = last,
            }
        }
        stage(1);
        match typ {
            wire::TVERSION => {
                let Msg::Tversion { msize, version, feature_mask } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                if version != crate::chan::VERSION_AEAD {
                    if self.require_certified {
                        return Err(MntAuthError::Protocol);
                    }
                    self.negotiated_features = 0;
                    let reply = plain_frame(
                        wire::RVERSION,
                        tag,
                        &msg_body(&Msg::Rversion { msize: self.msize, version: b"9P2000".to_vec(), epoch: None, feature_mask: None })?,
                    );
                    self.handshake.absorb_plain(frame);
                    self.handshake.absorb_plain(&reply);
                    return Ok((reply, None, Some(DialectDecision::DelegateLegacyGateway)));
                }
                let answer = msize.min(self.msize);
                self.msize = answer;
                self.handshake.limit_msize(answer);
                let (negotiated, reply_mask) = match feature_mask {
                    None => (0, None),
                    Some(client_offer) => {
                        let negotiated = self.feature_policy.negotiate(client_offer);
                        (negotiated, Some(negotiated))
                    }
                };
                self.negotiated_features = negotiated;
                let reply = plain_aead_rversion(tag, answer, self.epoch, reply_mask)?;
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, Some(DialectDecision::NativeAead { negotiated_msize: answer })))
            }
            wire::TAUTH => {
                let reply = plain_frame(
                    wire::RAUTH,
                    tag,
                    &msg_body(&Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } })?,
                );
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, None))
            }
            wire::TWRITE => {
                stage(2);
                let Msg::Twrite { data, .. } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                stage(3);
                let reply = plain_frame(
                    wire::RWRITE,
                    tag,
                    &msg_body(&Msg::Rwrite { count: data.len() as u32 })?,
                );
                stage(4);
                self.server_exchange = factotum.exchange(&data)?;
                self.handshake.absorb_plain(frame);
                stage(5);
                self.handshake.absorb_plain(&reply);
                stage(6);
                Ok((reply, None, None))
            }
            wire::TREAD => {
                stage(7);
                let exchange = core::mem::take(&mut self.server_exchange);
                stage(8);
                let reply = plain_frame(wire::RREAD, tag, &msg_body(&Msg::Rread { data: exchange })?);
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                if self.negotiated_features & FEAT_MULTIPATH != 0
                    && (!self.datagram_mesh
                        || !crate::features::prerequisites_satisfied(self.negotiated_features)
                        || self.negotiated_features
                            & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                            != FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                {
                    return Err(MntAuthError::Protocol);
                }
                let secret = factotum.session_secret()?;
                let peer = factotum.peer_node();
                let cap = factotum.cap_token().unwrap_or([0u8; 32]);
                stage(9);
                let mut finished = self.handshake.finish(secret);
                finished.set_features(self.negotiated_features);
                self.session = Some(finished);
                let mut session = self.session.take().map(|session| {
                    alloc::boxed::Box::new(ExportSession {
                        session: alloc::boxed::Box::new(session),
                        msize: self.msize,
                        fids: BTreeMap::new(),
                        fid_meta: BTreeMap::new(),
                        fid_generations: BTreeMap::new(),
                        streams: StreamEngine::new(
                            self.msize
                                .saturating_sub(if self.negotiated_features & FEAT_SACK_NACK != 0 {
                                    tlv::RECORD_SACK_NACK as u32
                                } else {
                                    0
                                })
                                .saturating_sub(
                                    if self.negotiated_features & FEAT_PAGE_MANIFEST != 0 {
                                        tlv::RECORD_PAGE_MANIFEST_WORST as u32
                                    } else {
                                        0
                                    },
                                ),
                        ),
                        generation: 0,
                        lease: None,
                        client_id: 0,
                        lease_now: production_now,
                        rbac: None,
                        principal_uid: None,
                        verified_identity: None,
                        anonymous_child: None,
                        certified: None,
                        leases: BTreeMap::new(),
                        state_generation: 0,
                        reclaim_caller: None,
                        reclaim_crl: None,
                        reclaim_certificates: None,
                        reclaim_epoch: self.epoch,
                        reclaim_handoff_key: [0u8; 32],
                        migration_expected_src: None,
                        migration_expected_dst: None,
                        negotiated_features: self.negotiated_features,
                        datagram_mesh: self.datagram_mesh,
                        open_formats: BTreeMap::new(),
                        pending_callbacks: PendingCallbacks::new(64),
                        peer_node: peer,
                        cap_token: cap,
                        multipath: None,
                        multipath_offer_logged: false,
                        bulk_routes: BTreeMap::new(),
                        quota_table: None,
                        quota_domain: None,
                        quota_scales: ClassFeedbackScales::nominal(),
                        quota_scales_cell: None,
                        deferred: BTreeMap::new(),
                        resume_selector: None,
                        resume_adopter: None,
                        adopted_vfs: None,
                        fid_metadata_hook: None,
                        rename_coordinator: None,
                        reloading_ack_only: false,
                        export_id: derive_operation_id(b"r9 export id\0", cap, peer, self.epoch),
                        logical_session_id: derive_operation_id(b"r9 logical session id\0", cap, peer, self.epoch),
                        session_version: 1,
                        operation_journal: OperationJournal::new(),
                        operation_io: alloc::boxed::Box::new(MemoryJournalIo::default()),
                        operation_require_id: false,
                        migration_lifecycle: MigrationLifecycle::Active,
                        migration_ticket: None,
                        migration_committed_live_swap: None,
                        migration_rollback: None,
                        migration_dst_client_id: None,
                    })
                });
                if self.require_certified {
                    let export = session.as_deref_mut().ok_or(MntAuthError::Protocol)?;
                    factotum.certify_export(export)?;
                    if !export.certified.as_ref().is_some_and(|s| s.binding.epoch == self.epoch) {
                        return Err(MntAuthError::Protocol);
                    }
                }
                Ok((reply, session, None))
            }
            _ => Err(MntAuthError::Protocol),
        }
    }
}

fn quota_reason_ename(reason: QuotaRejectReason) -> &'static str {
    match reason {
        QuotaRejectReason::InvalidIdentity => "permission denied",
        QuotaRejectReason::InvalidProfile => "i/o error",
        QuotaRejectReason::TableFull => "quota table full",
        QuotaRejectReason::RateLimitExceeded => "rate limit exceeded",
        QuotaRejectReason::MetadataIopsExceeded => "metadata iops quota exceeded",
        QuotaRejectReason::StatefulFidLimitExceeded => "rbac stateful fid quota exceeded",
        QuotaRejectReason::BulkDeniedOnCongestion => {
            "link congested: scavenger bulk stream deferred"
        }
        QuotaRejectReason::AllowanceUnavailable => "quota allowance unavailable",
    }
}

fn message_quota_fid(message: &Msg) -> Option<u32> {
    match message {
        Msg::Tattach { fid, .. }
        | Msg::Topen { fid, .. }
        | Msg::Tcreate { fid, .. }
        | Msg::Tread { fid, .. }
        | Msg::Twrite { fid, .. }
        | Msg::Tstat { fid, .. }
        | Msg::Twstat { fid, .. } => Some(*fid),
        Msg::Twalk { fid, .. } => Some(*fid),
        _ => None,
    }
}

fn message_request_kind(message: &Msg) -> RequestKind {
    match message {
        Msg::Topen { .. } | Msg::Tcreate { .. } => {
            RequestKind::Metadata { mints_stateful_fid: true }
        }
        Msg::Tattach { .. } | Msg::Twalk { .. } | Msg::Tstat { .. } | Msg::Twstat { .. } => {
            RequestKind::Metadata { mints_stateful_fid: false }
        }
        Msg::Tread { count, .. } => {
            RequestKind::Data { bytes: *count, is_bulk_stream_open: false }
        }
        Msg::Twrite { data, .. } => RequestKind::Data {
            bytes: data.len().min(u32::MAX as usize) as u32,
            is_bulk_stream_open: false,
        },
        _ => RequestKind::ExemptControl,
    }
}

/// Bounded per-session deferred paced-request table.
pub const MAX_DEFERRED_REQUESTS: usize = 64;

#[derive(Clone, Debug)]
struct DeferredRequest {
    tag: u16,
    handle: [u8; 8],
    fid: Option<u32>,
    message: Msg,
    request_format: OpenFormat,
    read_volatile: bool,
    bulk_read: bool,
    lease_fence: Option<LeaseFence>,
    receipt: ChargeReceipt,
    due_ns: u64,
    deadline_ns: Option<u64>,
    policy_seq: u64,
    stream_bulk_layout: Option<ds::bulk::Layout>,
    congestion: bool,
    operation_id: Option<OperationId>,
}

enum QuotaAdmission {
    None,
    Allowed { receipt: ChargeReceipt },
    Paced {
        receipt: ChargeReceipt,
        now_ns: u64,
        wait_ns: u64,
        deadline_ns: Option<u64>,
        policy_seq: u64,
    },
    Rejected(&'static str),
}

fn derive_operation_id(label: &[u8], cap: [u8; 32], peer: Option<[u8; 16]>, epoch: u16) -> [u8; 16] {
    let mut h = Blake3::new();
    h.update(label);
    h.update(&cap);
    h.update(&peer.unwrap_or([0u8; 16]));
    h.update(&epoch.to_le_bytes());
    let digest = h.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    if id == [0u8; 16] {
        id[0] = 1;
    }
    id
}

/// One sealed server session.
pub struct ExportSession {
    certified: Option<certified::Scope>,
    session: alloc::boxed::Box<Session>,
    msize: u32,
    fids: BTreeMap<u32, Qid>,
    fid_meta: BTreeMap<u32, FidMeta>,
    fid_generations: BTreeMap<(u8, u16), u16>,
    streams: StreamEngine,
    generation: u32,
    pub(crate) lease: Option<Arc<dyn LeaseBroker>>,
    client_id: u32,
    lease_now: fn() -> u64,
    rbac: Option<RbacPolicyHandle>,
    principal_uid: Option<Uid>,
    verified_identity: Option<VerifiedIdentity>,
    anonymous_child: Option<u8>,
    leases: BTreeMap<ExportObjectId, SessionLease>,
    state_generation: u64,
    reclaim_caller: Option<ReclaimCallerCtx>,
    reclaim_crl: Option<ReclaimCrl>,
    reclaim_certificates: Option<ReclaimCertificates>,
    reclaim_epoch: u16,
    reclaim_handoff_key: [u8; 32],
    migration_expected_src: Option<([u8; 16], u64)>,
    migration_expected_dst: Option<([u8; 16], u64)>,
    negotiated_features: FeatureMask,
    /// Whether the session transport explicitly selected datagram semantics.
    datagram_mesh: bool,
    /// Per-open format latched at `Topen`/`Tcreate` (never renegotiated per read).
    open_formats: BTreeMap<u32, OpenFormat>,
    pending_callbacks: PendingCallbacks,
    peer_node: Option<[u8; 16]>,
    cap_token: [u8; 32],
    multipath: Option<RouteTable>,
    multipath_offer_logged: bool,
    bulk_routes: BTreeMap<u64, RouteId>,
    quota_table: Option<Arc<PrincipalMeterTable>>,
    quota_domain: Option<Arc<crate::domain_quota::DomainQuotaClient>>,
    quota_scales: ClassFeedbackScales,
    quota_scales_cell: Option<Arc<CachedFeedbackCell>>,
    deferred: BTreeMap<u16, DeferredRequest>,
    resume_selector: Option<[u8; 32]>,
    resume_adopter: Option<Arc<dyn ResumeAdopter>>,
    adopted_vfs: Option<alloc::boxed::Box<dyn ExportVfs>>,
    fid_metadata_hook: Option<Arc<dyn FidMetadataHook>>,
    rename_coordinator: Option<Arc<dyn RenameCoordinator>>,
    reloading_ack_only: bool,
    export_id: [u8; 16],
    logical_session_id: [u8; 16],
    session_version: u64,
    operation_journal: OperationJournal,
    operation_io: alloc::boxed::Box<dyn OperationJournalIo>,
    operation_require_id: bool,
    migration_lifecycle: MigrationLifecycle,
    migration_ticket: Option<r9_domstate::record::MigrationRecord>,
    migration_committed_live_swap: Option<([u8; 16], [u8; 32], Vec<u8>)>,
    migration_rollback: Option<MigrationLocalRollback>,
    migration_dst_client_id: Option<u32>,
}

impl ExportSession {
    /// The negotiated msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Stable service-issued export identity used in operation scope.
    pub fn export_id(&self) -> [u8; 16] {
        self.export_id
    }

    /// Stable logical session identity preserved across rebind/adoption.
    pub fn logical_session_id(&self) -> [u8; 16] {
        self.logical_session_id
    }

    /// Fencing session version (initial 1; increments on adoption).
    pub fn session_version(&self) -> u64 {
        self.session_version
    }

    /// Provision explicit nonzero stable operation identities (operator seam).
    pub fn set_operation_identity(
        &mut self,
        export_id: [u8; 16],
        logical_session_id: [u8; 16],
    ) -> core::result::Result<(), &'static str> {
        if export_id == [0u8; 16] || logical_session_id == [0u8; 16] {
            return Err("operation identity invalid");
        }
        self.export_id = export_id;
        self.logical_session_id = logical_session_id;
        Ok(())
    }

    /// The durable operation journal for this session.
    pub fn operation_journal(&self) -> &OperationJournal {
        &self.operation_journal
    }

    /// Mutable access for recovery/inspection tests.
    pub fn operation_journal_mut(&mut self) -> &mut OperationJournal {
        &mut self.operation_journal
    }

    /// Replace the journal backend (durable block journal or fault double).
    pub fn set_operation_journal_io(&mut self, io: alloc::boxed::Box<dyn OperationJournalIo>) {
        self.operation_io = io;
    }

    /// Replay durable operation records into this fresh session (rebind /
    /// restart recovery) while keeping the stable identity scope.
    pub fn replay_operation_journal(
        &mut self,
        records: &[Vec<u8>],
        io: alloc::boxed::Box<dyn OperationJournalIo>,
    ) -> core::result::Result<(), &'static str> {
        let journal = OperationJournal::replay(records)?;
        if !journal.scope_matches(self.export_id, self.logical_session_id) {
            return Err("operation journal: scope mismatch");
        }
        self.operation_journal = journal;
        self.operation_io = io;
        Ok(())
    }

    /// Access the active journal I/O backend.
    pub fn operation_journal_io_mut(&mut self) -> &mut dyn OperationJournalIo {
        &mut *self.operation_io
    }

    /// Require operation IDs for mutations even without negotiated bit 6.
    pub fn set_operation_require_id(&mut self, required: bool) {
        self.operation_require_id = required;
    }

    /// Whether mutation IDs are currently enforced.
    pub fn operation_ids_active(&self) -> bool {
        self.negotiated_features & FEAT_OPERATION_ID != 0 || self.operation_require_id
    }

    /// Current migration lifecycle for this session.
    pub fn migration_lifecycle(&self) -> MigrationLifecycle {
        self.migration_lifecycle
    }

    /// The currently installed migration ticket, when any.
    pub fn migration_ticket(&self) -> Option<&r9_domstate::record::MigrationRecord> {
        self.migration_ticket.as_ref()
    }

    /// Quiesce the source after draining deferred work and flushing the
    /// journal.  Unresolved intents, fenced journals, deferred requests or an
    /// unreplicated required journal prefix block migration closed.
    pub fn begin_migration_quiesce(
        &mut self,
        required_high_water_mark: u64,
    ) -> core::result::Result<(), &'static str> {
        if self.migration_lifecycle != MigrationLifecycle::Active {
            return Err("migration lifecycle not active");
        }
        if !self.deferred.is_empty() {
            return Err("exportfs: deferred requests block migration");
        }
        self.operation_journal.migration_ready(required_high_water_mark)?;
        self.migration_lifecycle = MigrationLifecycle::Quiescing;
        Ok(())
    }

    /// Install the explicit source fence before any destination effect.
    pub fn fence_migration_source(&mut self) -> core::result::Result<(), &'static str> {
        if self.migration_lifecycle != MigrationLifecycle::Quiescing {
            return Err("migration source is not quiescing");
        }
        self.migration_lifecycle = MigrationLifecycle::Fenced;
        Ok(())
    }

    /// Install a quorum-prepared ticket for the next certified LIVE_SWAP batch.
    pub fn install_migration_ticket(
        &mut self,
        ticket: r9_domstate::record::MigrationRecord,
    ) -> core::result::Result<(), &'static str> {
        if self.migration_lifecycle != MigrationLifecycle::Quiescing
            && self.migration_lifecycle != MigrationLifecycle::Fenced
        {
            return Err("migration session is not quiescing or fenced");
        }
        if ticket.validate_canonical().is_err() {
            return Err("migration ticket malformed");
        }
        if ticket.state != r9_domstate::record::MigrationState::Prepared {
            return Err("migration ticket not prepared");
        }
        if ticket.export_id != self.export_id
            || ticket.logical_session_id != self.logical_session_id
            || ticket.expected_session_version != self.session_version
        {
            return Err("migration ticket session mismatch");
        }
        self.migration_ticket = Some(ticket);
        Ok(())
    }

    /// Canonical manifest of open FIDs, streams, leases, journal and resource
    /// vector, plus its `fid_stream_state_digest`.
    pub fn migration_manifest(&mut self) -> MigrationManifest {
        let open_fids = self
            .fid_meta
            .iter()
            .map(|(fid, meta)| MigrationFidState {
                fid: *fid,
                handle: meta.handle,
                qid: meta.qid,
                object_id: meta.object_id,
                opened: meta.opened,
                open_mode: meta.open_mode,
                open_format: self
                    .open_formats
                    .get(fid)
                    .copied()
                    .unwrap_or(OpenFormat::Ascii),
                lease_mode: meta.lease_mode,
                lease_generation: meta.lease_generation,
                owner_client_id: meta.owner_client_id,
                principal_uid: meta.principal_uid.map(|uid| uid.get()),
                quota_fid_token: meta.quota_fid_token.map(|token| token.owner_key().uid),
                quota_domain_fid: meta.quota_domain_fid.map(|token| token.raw()),
            })
            .collect();
        let streams = self
            .streams
            .streams
            .iter()
            .map(|(stream_id, state)| MigrationStreamState {
                stream_id: *stream_id,
                qid_path: state.qid.path,
                fid: state.fid,
                object_path: state.object.map(|object| object.qid_path),
                readable: state.readable,
                writable: state.writable,
                credit: state.credit,
                committed: state.committed,
            })
            .collect();
        let leases = self
            .leases
            .iter()
            .map(|(object, lease)| MigrationLeaseState {
                object: *object,
                generation: lease.generation,
                exclusive: lease.exclusive,
                sharers: lease.sharers.iter().collect(),
                pins: lease.pins.iter().map(|(client, pins)| (*client, *pins)).collect(),
            })
            .collect();
        let journal_records = self.operation_io.records().unwrap_or_default();
        let deferred_tags: Vec<u16> = self.deferred.keys().copied().collect();
        let required_fids = self.fid_meta.len() as u64;
        let required_streams = self.streams.streams.len() as u64;
        let required_ops = self.operation_journal.unresolved_intents().len() as u64;
        let required_bytes = self.operation_journal.reply_bytes() as u64;
        let mut manifest = MigrationManifest {
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            session_version: self.session_version,
            required_bytes,
            required_ops,
            required_fids,
            required_streams,
            journal_high_water_mark: self.operation_journal.high_water_mark(),
            journal_backed_up_high_water_mark: self
                .operation_journal
                .backup_replicated_high_water_mark(),
            fid_stream_state_digest: [0u8; 32],
            open_fids,
            streams,
            leases,
            journal_records,
            deferred_tags,
        };
        let bytes = manifest.canonical_state_bytes();
        manifest.fid_stream_state_digest = r9_domstate::record::fid_stream_state_digest(&bytes);
        manifest
    }

    /// Validate a ticket against the complete manifest, journal high-water
    /// mark, caller context and canonical batch bytes.
    pub fn validate_migration_ticket(
        &mut self,
        ticket: &r9_domstate::record::MigrationRecord,
        batch_raw: &[u8],
        now_unix_ms: u64,
    ) -> core::result::Result<ValidatedMigrationTicket, &'static str> {
        if self.migration_lifecycle != MigrationLifecycle::Fenced {
            return Err("migration source is not fenced");
        }
        let Some(installed) = self.migration_ticket.as_ref() else {
            return Err("migration ticket not installed");
        };
        if installed.encode() != ticket.encode() {
            return Err("migration ticket mismatch");
        }
        if let Some((node, incarnation)) = self.migration_expected_src
            && (ticket.src_node_id != node || ticket.src_node_incarnation != incarnation)
        {
            return Err("migration ticket source node/incarnation mismatch");
        }
        if let Some((node, incarnation)) = self.migration_expected_dst
            && (ticket.dst_node_id != node || ticket.dst_node_incarnation != incarnation)
        {
            return Err("migration ticket destination node/incarnation mismatch");
        }
        let manifest = self.migration_manifest();
        let caller = self.reclaim_caller_ctx();
        let inputs = MigrationTicketInputs {
            batch_raw,
            caller,
            export_id: manifest.export_id,
            logical_session_id: manifest.logical_session_id,
            session_version: manifest.session_version,
            journal_high_water_mark: manifest.journal_high_water_mark,
            journal_backed_up_high_water_mark: manifest.journal_backed_up_high_water_mark,
            fid_stream_state_digest: manifest.fid_stream_state_digest,
            required_bytes: manifest.required_bytes,
            required_ops: manifest.required_ops,
            required_fids: manifest.required_fids,
            required_streams: manifest.required_streams,
            now_unix_ms,
        };
        validate_migration_ticket(ticket, &inputs)
    }

    /// Observe the quorum Commit and advance the session version exactly once.
    pub fn mark_migration_committed(&mut self) -> core::result::Result<(), &'static str> {
        match self.migration_lifecycle {
            MigrationLifecycle::Committed => return Ok(()),
            MigrationLifecycle::Fenced => {}
            _ => return Err("migration source is not fenced"),
        }
        let Some(ticket) = self.migration_ticket.as_ref() else {
            return Err("migration ticket not installed");
        };
        let next = ticket.expected_session_version.saturating_add(1).max(1);
        if self.session_version < next {
            self.session_version = next;
        }
        self.migration_lifecycle = MigrationLifecycle::Committed;
        self.migration_rollback = None;
        self.note_state_change();
        Ok(())
    }

    /// Abort an uncommitted migration: restore the exact source FID/lease
    /// state from the persisted rollback descriptor and thaw only the source.
    pub fn abort_migration(&mut self) -> core::result::Result<(), &'static str> {
        if self.migration_lifecycle == MigrationLifecycle::Committed {
            return Err("migration already committed");
        }
        if self.migration_lifecycle != MigrationLifecycle::Fenced {
            return Err("migration source is not fenced");
        }
        let Some(rollback) = self.migration_rollback.take() else {
            return Err("migration rollback descriptor missing");
        };
        self.fid_meta = rollback.fid_meta;
        self.fid_generations = rollback.fid_generations;
        self.leases = rollback.leases;
        self.open_formats = rollback.open_formats;
        self.migration_ticket = None;
        self.migration_committed_live_swap = None;
        self.migration_dst_client_id = None;
        self.migration_lifecycle = MigrationLifecycle::Active;
        self.note_state_change();
        let restored: Vec<u32> = self.fid_meta.keys().copied().collect();
        for fid in restored {
            self.notify_fid_metadata(fid);
        }
        Ok(())
    }

    /// Adopt a committed migration's complete state into a fresh destination
    /// session.  The source must already be quorum-committed and fenced;
    /// deferred/reservation/journal/replay state moves without cancellation or
    /// another mutation, and the session version is not bumped a second time.
    pub fn adopt_migrated_export_state(
        &mut self,
        source: ExportSession,
    ) -> core::result::Result<(), &'static str> {
        if source.migration_lifecycle != MigrationLifecycle::Committed {
            return Err("migration source is not committed");
        }
        if source.export_id == [0u8; 16] || source.logical_session_id == [0u8; 16] {
            return Err("migration identity invalid");
        }
        if self.principal_uid.is_some()
            && source.principal_uid.is_some()
            && self.principal_uid != source.principal_uid
        {
            return Err("migration principal mismatch");
        }
        if !self.fids.is_empty()
            || !self.fid_meta.is_empty()
            || !self.fid_generations.is_empty()
            || !self.leases.is_empty()
            || !self.open_formats.is_empty()
            || !self.streams.is_empty()
            || !self.deferred.is_empty()
            || !self.operation_journal.is_empty()
        {
            return Err("exportfs: session state already populated");
        }
        self.fids = source.fids;
        self.fid_meta = source.fid_meta;
        self.fid_generations = source.fid_generations;
        self.streams = source.streams;
        self.streams.ceiling = self.msize.min(self.streams.base_ceiling);
        self.leases = source.leases;
        self.open_formats = source.open_formats;
        self.deferred = source.deferred;
        self.pending_callbacks = source.pending_callbacks;
        if self.principal_uid.is_none() {
            self.principal_uid = source.principal_uid;
        }
        if self.verified_identity.is_none() {
            self.verified_identity = source.verified_identity;
        }
        if source.rbac.is_some() {
            self.rbac = source.rbac;
        }
        if source.quota_table.is_some() {
            self.quota_table = source.quota_table;
        }
        if source.quota_domain.is_some() {
            self.quota_domain = source.quota_domain;
        }
        self.quota_scales = source.quota_scales;
        if source.quota_scales_cell.is_some() {
            self.quota_scales_cell = source.quota_scales_cell;
        }
        if self.anonymous_child.is_none() {
            self.anonymous_child = source.anonymous_child;
        }
        if source.lease.is_some() {
            self.lease = source.lease;
            self.lease_now = source.lease_now;
        }
        self.client_id = source.migration_dst_client_id.unwrap_or(source.client_id);
        for meta in self.fid_meta.values_mut() {
            meta.owner_client_id = self.client_id;
        }
        self.operation_journal = source.operation_journal;
        self.operation_io = source.operation_io;
        self.export_id = source.export_id;
        self.logical_session_id = source.logical_session_id;
        self.session_version = source.session_version;
        if source.operation_require_id {
            self.operation_require_id = true;
        }
        self.migration_lifecycle = MigrationLifecycle::Active;
        self.migration_ticket = None;
        self.migration_committed_live_swap = None;
        self.migration_rollback = None;
        self.migration_dst_client_id = None;
        self.state_generation = self.state_generation.max(source.state_generation);
        self.resume_selector = None;
        self.note_state_change();
        let restored: Vec<u32> = self.fid_meta.keys().copied().collect();
        for fid in restored {
            self.notify_fid_metadata(fid);
        }
        Ok(())
    }

    /// Serialize this committed source session plus its VFS snapshot for a
    /// fresh destination session.  Used by the production certified
    /// migration authority after quorum Commit; never carries raw capability
    /// or Noise key material.
    pub fn export_adoption_blob(&mut self, vfs: &dyn ExportVfs) -> core::result::Result<Vec<u8>, &'static str> {
        if self.migration_lifecycle != MigrationLifecycle::Committed {
            return Err("migration source is not committed");
        }
        let vfs_blob = vfs.migration_snapshot().ok_or("migration VFS snapshot unsupported")?;
        let mut out = Vec::new();
        out.extend_from_slice(b"R9MADOPT1\0");
        out.extend_from_slice(&self.export_id);
        out.extend_from_slice(&self.logical_session_id);
        out.extend_from_slice(&self.session_version.to_le_bytes());
        out.extend_from_slice(&(self.fid_meta.len() as u32).to_le_bytes());
        for (fid, meta) in &self.fid_meta {
            out.extend_from_slice(&fid.to_le_bytes());
            out.extend_from_slice(&(meta.path.len() as u32).to_le_bytes());
            out.extend_from_slice(&meta.path);
            out.push(u8::from(meta.opened));
            out.push(meta.open_mode);
            out.push(meta.lease_mode);
            out.extend_from_slice(&meta.lease_generation.to_le_bytes());
            out.extend_from_slice(&meta.handle.to_wire());
            out.push(meta.volatility.as_byte());
            out.extend_from_slice(&meta.qid.path.to_le_bytes());
            out.extend_from_slice(&meta.qid.vers.to_le_bytes());
            out.push(meta.qid.typ);
            out.extend_from_slice(&meta.object_id.dev.to_le_bytes());
            out.extend_from_slice(&meta.object_id.devno.to_le_bytes());
            out.extend_from_slice(&meta.object_id.qid_path.to_le_bytes());
        }
        out.extend_from_slice(&(self.streams.streams.len() as u32).to_le_bytes());
        for (stream_id, stream) in &self.streams.streams {
            out.extend_from_slice(&stream_id.to_le_bytes());
            out.extend_from_slice(&stream.qid.path.to_le_bytes());
            out.extend_from_slice(&stream.qid.vers.to_le_bytes());
            out.push(stream.qid.typ);
            match stream.fid {
                Some(fid) => { out.push(1); out.extend_from_slice(&fid.to_le_bytes()); }
                None => { out.push(0); out.extend_from_slice(&0u32.to_le_bytes()); }
            }
            match stream.object {
                Some(object) => {
                    out.push(1);
                    out.extend_from_slice(&object.dev.to_le_bytes());
                    out.extend_from_slice(&object.devno.to_le_bytes());
                    out.extend_from_slice(&object.qid_path.to_le_bytes());
                }
                None => {
                    out.push(0);
                    out.extend_from_slice(&[0u8; 16]);
                }
            }
            out.push(u8::from(stream.readable));
            out.push(u8::from(stream.writable));
            out.extend_from_slice(&stream.credit.to_le_bytes());
            out.extend_from_slice(&stream.committed.to_le_bytes());
        }
        out.extend_from_slice(&(self.leases.len() as u32).to_le_bytes());
        for (object, lease) in &self.leases {
            out.extend_from_slice(&object.dev.to_le_bytes());
            out.extend_from_slice(&object.devno.to_le_bytes());
            out.extend_from_slice(&object.qid_path.to_le_bytes());
            out.extend_from_slice(&lease.generation.to_le_bytes());
            match lease.exclusive {
                Some(id) => { out.push(1); out.extend_from_slice(&id.to_le_bytes()); }
                None => { out.push(0); out.extend_from_slice(&0u32.to_le_bytes()); }
            }
            let sharers: Vec<u32> = lease.sharers.iter().collect();
            out.extend_from_slice(&(sharers.len() as u32).to_le_bytes());
            for id in sharers { out.extend_from_slice(&id.to_le_bytes()); }
            out.extend_from_slice(&(lease.pins.len() as u32).to_le_bytes());
            for (id, pins) in &lease.pins {
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&pins.to_le_bytes());
            }
        }
        out.extend_from_slice(&(self.open_formats.len() as u32).to_le_bytes());
        for (fid, format) in &self.open_formats {
            out.extend_from_slice(&fid.to_le_bytes());
            match format {
                OpenFormat::Ascii => { out.push(0); out.extend_from_slice(&0u16.to_le_bytes()); }
                OpenFormat::Binary { version } => { out.push(1); out.extend_from_slice(&version.to_le_bytes()); }
            }
        }
        let records = self.operation_io.records().unwrap_or_default();
        out.extend_from_slice(&(records.len() as u32).to_le_bytes());
        for record in &records {
            out.extend_from_slice(&(record.len() as u32).to_le_bytes());
            out.extend_from_slice(record);
        }
        out.extend_from_slice(&(vfs_blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&vfs_blob);
        Ok(out)
    }

    /// Adopt a committed source adoption blob into this fresh destination
    /// session.  The destination keeps its own authenticated binding and VFS
    /// handle, and receives the exact FID/stream/lease/journal state without
    /// another session-version bump.
    pub fn adopt_adoption_blob(
        &mut self,
        blob: &[u8],
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<(), &'static str> {
        if self.certified.is_none() {
            return Err("destination session is not certified");
        }
        if !self.fids.is_empty()
            || !self.fid_meta.is_empty()
            || !self.fid_generations.is_empty()
            || !self.leases.is_empty()
            || !self.open_formats.is_empty()
            || !self.streams.streams.is_empty()
        {
            return Err("exportfs: destination session state already populated");
        }
        fn take<'a>(raw: &'a [u8], at: &mut usize, n: usize) -> core::result::Result<&'a [u8], &'static str> {
            if at.checked_add(n).is_none_or(|end| end > raw.len()) {
                return Err("migration adoption blob truncated");
            }
            let out = &raw[*at..*at + n];
            *at += n;
            Ok(out)
        }
        let mut at = 0usize;
        let magic: &[u8] = b"R9MADOPT1\0";
        if take(blob, &mut at, magic.len())? != magic {
            return Err("migration adoption blob magic");
        }
        let mut export_id = [0u8; 16];
        export_id.copy_from_slice(take(blob, &mut at, 16)?);
        let mut logical_session_id = [0u8; 16];
        logical_session_id.copy_from_slice(take(blob, &mut at, 16)?);
        let session_version = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
        let fid_count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        if fid_count > 1_000_000 { return Err("migration adoption fids"); }
        let verified_policy_seq = self.verified_identity.as_ref().map(|v| v.policy_seq).unwrap_or(0);
        let principal_uid = self.principal_uid;
        let client_id = self.client_id;
        let mut fids = BTreeMap::new();
        let mut fid_meta = BTreeMap::new();
        for _ in 0..fid_count {
            let fid = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let path_len = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            let path = take(blob, &mut at, path_len)?.to_vec();
            let opened = take(blob, &mut at, 1)?[0] != 0;
            let open_mode = take(blob, &mut at, 1)?[0];
            let lease_mode = take(blob, &mut at, 1)?[0];
            let lease_generation = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let handle_bytes: [u8; 8] = take(blob, &mut at, 8)?.try_into().unwrap();
            let handle = StatefulHandle::from_wire(&handle_bytes).map_err(|_| "migration adoption handle")?;
            let volatility = VolatilityClass::from_byte(take(blob, &mut at, 1)?[0])?;
            let qid_path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let qid_vers = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let qid_typ = take(blob, &mut at, 1)?[0];
            let dev = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let devno = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let object_qid = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let qid = Qid { path: qid_path, vers: qid_vers, typ: qid_typ };
            let object_id = ExportObjectId { dev, devno, qid_path: object_qid };
            fids.insert(fid, qid);
            fid_meta.insert(fid, FidMeta {
                path,
                scope_id: 0,
                open_req_perms: PermMask::ALL_V1,
                validated_policy_seq: verified_policy_seq,
                validated_perms: PermMask::ALL_V1,
                validated_quota_id: None,
                opened,
                open_mode,
                principal_uid,
                verified_identity: self.verified_identity.clone(),
                anonymous_child: None,
                owner_client_id: client_id,
                qid,
                object_id,
                volatility,
                lease_mode,
                lease_generation,
                handle,
                quota_fid_token: None,
                quota_domain_fid: None,
            });
        }
        let stream_count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        if stream_count > 1_000_000 { return Err("migration adoption streams"); }
        let mut streams = BTreeMap::new();
        for _ in 0..stream_count {
            let stream_id = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let qid_path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let qid_vers = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let qid_typ = take(blob, &mut at, 1)?[0];
            let has_fid = take(blob, &mut at, 1)?[0] != 0;
            let fid = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let has_object = take(blob, &mut at, 1)?[0] != 0;
            let dev = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let devno = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let object_qid = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let readable = take(blob, &mut at, 1)?[0] != 0;
            let writable = take(blob, &mut at, 1)?[0] != 0;
            let credit = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let committed = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            streams.insert(stream_id, StreamState {
                qid: Qid { path: qid_path, vers: qid_vers, typ: qid_typ },
                fid: has_fid.then_some(fid),
                object: has_object.then_some(ExportObjectId { dev, devno, qid_path: object_qid }),
                readable,
                writable,
                credit,
                committed,
            });
        }
        let lease_count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        if lease_count > 1_000_000 { return Err("migration adoption leases"); }
        let mut leases = BTreeMap::new();
        for _ in 0..lease_count {
            let dev = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let devno = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let qid_path = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let generation = u64::from_le_bytes(take(blob, &mut at, 8)?.try_into().unwrap());
            let has_exclusive = take(blob, &mut at, 1)?[0] != 0;
            let _exclusive = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let n_sharers = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            let mut sharers = ClientSet::new();
            for _ in 0..n_sharers {
                let id = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
                if id == client_id || n_sharers > 0 {
                    sharers.insert(client_id);
                }
            }
            let n_pins = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            let mut pins = BTreeMap::new();
            for _ in 0..n_pins {
                let id = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
                let count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
                let _ = id;
                pins.insert(client_id, count);
            }
            leases.insert(
                ExportObjectId { dev, devno, qid_path },
                SessionLease {
                    generation,
                    exclusive: has_exclusive.then_some(client_id),
                    sharers,
                    pins,
                },
            );
        }
        let format_count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        if format_count > 1_000_000 { return Err("migration adoption formats"); }
        let mut open_formats = BTreeMap::new();
        for _ in 0..format_count {
            let fid = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap());
            let binary = take(blob, &mut at, 1)?[0] != 0;
            let version = u16::from_le_bytes(take(blob, &mut at, 2)?.try_into().unwrap());
            open_formats.insert(fid, if binary { OpenFormat::Binary { version } } else { OpenFormat::Ascii });
        }
        let record_count = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        if record_count > 1_000_000 { return Err("migration adoption journal"); }
        let mut records = Vec::with_capacity(record_count);
        for _ in 0..record_count {
            let len = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
            records.push(take(blob, &mut at, len)?.to_vec());
        }
        let vfs_len = u32::from_le_bytes(take(blob, &mut at, 4)?.try_into().unwrap()) as usize;
        let vfs_blob = take(blob, &mut at, vfs_len)?;
        if at != blob.len() { return Err("migration adoption trailing bytes"); }
        let journal = if records.is_empty() {
            OperationJournal::new()
        } else {
            OperationJournal::replay(&records)?
        };
        vfs.migration_restore(vfs_blob)?;
        self.export_id = export_id;
        self.logical_session_id = logical_session_id;
        self.session_version = session_version;
        self.fids = fids;
        self.fid_meta = fid_meta;
        self.fid_generations = BTreeMap::new();
        self.streams.streams = streams;
        self.streams.ceiling = self.msize.min(self.streams.base_ceiling);
        self.leases = leases;
        self.open_formats = open_formats;
        self.operation_journal = journal;
        self.operation_io = alloc::boxed::Box::new(MemoryJournalIo { records, ..Default::default() });
        self.deferred.clear();
        self.migration_lifecycle = MigrationLifecycle::Active;
        self.migration_ticket = None;
        self.migration_committed_live_swap = None;
        self.migration_rollback = None;
        self.migration_dst_client_id = None;
        self.resume_selector = None;
        self.note_state_change();
        for fid in self.fid_meta.keys().copied().collect::<Vec<_>>() {
            self.notify_fid_metadata(fid);
        }
        Ok(())
    }

    fn clunk_requires_operation(&self, fid: u32) -> bool {
        match self.fid_meta.get(&fid) {
            Some(meta) if meta.opened => meta.open_mode & 0x40 != 0,
            Some(_) => false,
            None => true,
        }
    }

    fn validate_operation_message(
        &self,
        message: &Msg,
        record: Option<OperationId>,
    ) -> core::result::Result<Option<OperationId>, &'static str> {
        let class = match message {
            Msg::Tclunk { fid } => {
                classify_message(message, self.clunk_requires_operation(*fid))
            }
            Msg::Tcompound { op_stream, .. } => {
                let ops = decode_compound_ops(op_stream).ok_or("bad compound")?;
                classify_compound_ops(&ops)
            }
            _ => classify_message(message, false),
        };
        if record.is_some() && self.negotiated_features & FEAT_OPERATION_ID == 0 {
            return Err(ERR_UNSUPPORTED);
        }
        if self.operation_ids_active() {
            validate_operation_record(self.negotiated_features, class, record)
        } else {
            Ok(None)
        }
    }

    /// The feature mask negotiated in the cleartext version exchange.
    pub fn feature_mask(&self) -> FeatureMask {
        self.negotiated_features
    }

    /// Alias for [`Self::feature_mask`].
    pub fn negotiated_features(&self) -> FeatureMask {
        self.negotiated_features
    }

    /// Whether this session's transport explicitly selected datagram semantics.
    pub fn datagram_mesh(&self) -> bool {
        self.datagram_mesh
    }

    /// Whether BulkPage multipath is negotiated over datagram transport.
    pub fn multipath_negotiated(&self) -> bool {
        self.datagram_mesh
            && self.negotiated_features & FEAT_MULTIPATH != 0
            && self.negotiated_features & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                == FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK
            && crate::features::prerequisites_satisfied(self.negotiated_features)
    }

    /// Whether this session negotiated the RAS callback subscription.
    pub fn ras_subscribed(&self) -> bool {
        self.negotiated_features & FEAT_RAS_CALLBACKS != 0
    }

    /// The per-open OBIN format latched for `fid` (ASCII default).
    pub fn open_format(&self, fid: u32) -> OpenFormat {
        self.open_formats.get(&fid).copied().unwrap_or_default()
    }

    /// Number of server callbacks awaiting acknowledgement.
    pub fn pending_callbacks_len(&self) -> usize {
        self.pending_callbacks.len()
    }

    /// Whether `tag` currently has a pending callback of any kind.
    pub fn callback_tag_pending(&self, tag: u16) -> bool {
        self.pending_callbacks.contains(tag)
    }

    /// The kind of the pending callback `tag`, if any.
    pub fn pending_callback_kind(&self, tag: u16) -> Option<CallbackKind> {
        self.pending_callbacks.get(tag).map(|entry| entry.kind)
    }

    /// Validate and retire an acknowledgement for a server callback.
    pub fn take_callback_ack(
        &mut self,
        kind: CallbackKind,
        tag: u16,
        qid_path: Option<u64>,
        lease_gen: Option<u64>,
    ) -> core::result::Result<PendingCallback, CallbackError> {
        match kind {
            CallbackKind::LeaseRevoke => {
                let (Some(qid_path), Some(lease_gen)) = (qid_path, lease_gen) else {
                    return Err(CallbackError::IdentityMismatch);
                };
                self.pending_callbacks.take_lease_ack(tag, qid_path, lease_gen)
            }
            CallbackKind::RasEvent => {
                if qid_path.is_some() || lease_gen.is_some() {
                    return Err(CallbackError::IdentityMismatch);
                }
                self.pending_callbacks.take_ras_ack(tag)
            }
        }
    }

    /// Convenience: validate and retire a lease revocation acknowledgement.
    pub fn take_lease_ack(
        &mut self,
        tag: u16,
        qid_path: u64,
        lease_gen: u64,
    ) -> core::result::Result<PendingCallback, CallbackError> {
        self.pending_callbacks.take_lease_ack(tag, qid_path, lease_gen)
    }

    /// The sealed transport session (the re-key seam and the host pins).
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Enable BulkPage multipath route tracking on this server session with
    /// a fixed four-route table of authenticated peer endpoints.  A session
    /// without the negotiated multipath closure, explicit datagram transport,
    /// or a non-empty validated route set clears any prior route state and
    /// fails closed.
    pub fn enable_multipath_routes(
        &mut self,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
    ) -> bool {
        let endpoints_ok = !endpoints.is_empty()
            && local_node != [0u8; 16]
            && peer_node != [0u8; 16]
            && endpoints
                .iter()
                .take(crate::mesh_route::MAX_ROUTES)
                .all(|ep| ep.port != 0 && ep.addr != [0u8; 16]);
        if !self.multipath_negotiated() || !endpoints_ok {
            self.multipath = None;
            self.bulk_routes.clear();
            return false;
        }
        let table = RouteTable::new(local_node, peer_node, endpoints);
        let active = table.route_count() > 0;
        if active {
            self.multipath = Some(table);
            self.bulk_routes.clear();
        } else {
            self.multipath = None;
            self.bulk_routes.clear();
        }
        active
    }

    /// Whether a route table is configured for this server session.
    pub fn multipath_enabled(&self) -> bool {
        self.multipath.is_some()
    }

    /// Snapshots of the server session's routes.
    pub fn route_infos(&self) -> Vec<RouteInfo> {
        self.multipath.as_ref().map(RouteTable::routes).unwrap_or_default()
    }

    /// The server session's local route/health/failover epoch.
    pub fn route_epoch(&self) -> u16 {
        self.multipath.as_ref().map(RouteTable::route_epoch).unwrap_or(0)
    }

    fn path_epoch(&self) -> u16 {
        self.session.generation() as u16
    }

    fn note_inbound_route(&mut self, src: Endpoint, now: u64) {
        let retained = self.session.retained_seqs();
        let mut routes = None;
        if let Some(table) = self.multipath.as_mut() {
            let _ = table.admit_authenticated(src, now);
            table.reconcile_retired(&retained, now);
            routes = Some(table.route_count());
        }
        if let Some(count) = routes
            && count >= 2
            && !self.multipath_offer_logged
            && self.multipath_negotiated()
        {
            self.multipath_offer_logged = true;
            crate::println!(
                "mesh: multipath offer=0x{:x} routes={}",
                self.negotiated_features,
                count
            );
        }
    }

    /// Route-aware server seal for all outbound replies.  Non-multipath and
    /// non-BulkPage frames keep the existing session behavior; BulkPage
    /// frames use stream/RPC affinity and the one-outstanding rule.
    #[allow(clippy::too_many_arguments)]
    fn seal_lane_outbound(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let multipath = self.multipath.is_some()
            && self.session.features() & FEAT_MULTIPATH != 0
            && lane == MeshLane::BulkPage;
        if !multipath {
            return self
                .session
                .seal_lane(lane, typ, tag, fid_handle, exts, body, now)
                .map_err(|_| MntAuthError::Protocol);
        }
        let key = AffinityKey::for_frame(typ, tag, body);
        let retained = self.session.retained_seqs();
        let route_id = {
            let table = self.multipath.as_mut().ok_or(MntAuthError::Protocol)?;
            table
                .prepare_send(key, &retained, now)
                .map_err(|_| MntAuthError::Protocol)?
        };
        let inner = self
            .session
            .try_seal_lane(lane, typ, tag, fid_handle, exts, body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        let Some(header) = inner_header(&inner) else {
            return Err(MntAuthError::Protocol);
        };
        if let Some(table) = self.multipath.as_mut() {
            table.record_sealed(key, header.seq, route_id, now);
        }
        self.bulk_routes.insert(header.seq, route_id);
        Ok(inner)
    }

    pub(crate) fn route_reply(&mut self, inner: Vec<u8>) -> core::result::Result<RoutedDatagram, MntAuthError> {
        let header = inner_header(&inner).ok_or(MntAuthError::Protocol)?;
        let path_epoch = self.path_epoch();
        let table = self.multipath.as_ref().ok_or(MntAuthError::Protocol)?;
        let primary = table.primary_route().ok_or(MntAuthError::Protocol)?;
        let bulk = matches!(header.typ, wire::RSTREAM)
            || (self.bulk_routes.contains_key(&header.seq)
                && matches!(header.typ, wire::RREAD | wire::RERROR));
        let (route_id, lane) = if bulk {
            let rid = self
                .bulk_routes
                .remove(&header.seq)
                .or_else(|| table.sent_route(header.seq))
                .unwrap_or(primary);
            (rid, MeshLane::BulkPage)
        } else if matches!(
            header.typ,
            wire::TACK
                | wire::RACK
                | wire::TCOMPOUND
                | wire::RCOMPOUND
                | wire::TSYNC
                | wire::RSYNC
        ) {
            (primary, MeshLane::Metadata)
        } else {
            (primary, MeshLane::Control)
        };
        let endpoint = table.endpoint_of(route_id).ok_or(MntAuthError::Protocol)?;
        let datagram = table
            .wrap(route_id, lane, path_epoch, &inner)
            .ok_or(MntAuthError::Protocol)?;
        Ok(RoutedDatagram { route_id, endpoint, datagram })
    }

    /// Bind the authenticated peer identity and its capability token.
    #[doc(hidden)]
    pub fn set_peer(&mut self, peer: Option<[u8; 16]>, cap: Option<[u8; 32]>) {
        self.peer_node = peer;
        if let Some(cap) = cap {
            self.cap_token = cap;
        }
    }

    /// The authenticated peer node, when the transport named one.
    #[doc(hidden)]
    pub fn peer_node(&self) -> Option<[u8; 16]> {
        self.peer_node
    }

    /// Adopt a fresh Noise transport from a reconnecting peer, keeping this
    /// session's fids, handles and grants (the non-certified `rebind` seam).
    #[doc(hidden)]
    pub fn adopt_transport(&mut self, other: ExportSession) -> crate::Result<()> {
        if self.certified.is_some() || other.certified.is_some() {
            return Err("exportfs: certified export requires a fresh authenticated attach");
        }
        if self.multipath_negotiated() && !other.multipath_negotiated() {
            return Err("exportfs: multipath downgrade refused");
        }
        let old_routes = self.multipath_routes();
        let ExportSession {
            mut session,
            msize,
            negotiated_features,
            datagram_mesh,
            peer_node,
            cap_token,
            principal_uid,
            verified_identity,
            anonymous_child,
            quota_domain,
            ..
        } = other;
        // Non-certified transport adoption intentionally ignores certified/adopter hooks.
        session.set_features(negotiated_features);
        self.session = session;
        self.msize = msize;
        self.negotiated_features = negotiated_features;
        self.datagram_mesh = datagram_mesh;
        self.peer_node = peer_node;
        self.cap_token = cap_token;
        self.principal_uid = principal_uid;
        self.verified_identity = verified_identity;
        if self.anonymous_child.is_none() {
            self.anonymous_child = anonymous_child;
        }
        if self.quota_domain.is_none() {
            self.quota_domain = quota_domain;
        }
        self.install_adopted_multipath(old_routes);
        self.streams.ceiling = msize.min(self.streams.base_ceiling);
        self.generation = 0;
        self.session_version = self.session_version.saturating_add(1).max(1);
        self.note_state_change();
        self.cancel_all_deferred(Self::quota_now_ns(crate::clock::now_ms()));
        Ok(())
    }

    fn multipath_routes(&self) -> Option<([u8; 16], [u8; 16], Vec<Endpoint>)> {
        self.multipath
            .as_ref()
            .map(|table| (table.local_node(), table.peer_node(), table.endpoints()))
    }

    fn install_adopted_multipath(
        &mut self,
        routes: Option<([u8; 16], [u8; 16], Vec<Endpoint>)>,
    ) {
        self.bulk_routes.clear();
        if !self.multipath_negotiated() {
            self.multipath = None;
            return;
        }
        self.multipath = routes.and_then(|(local_node, peer_node, endpoints)| {
            let table = RouteTable::new(local_node, peer_node, &endpoints);
            (table.route_count() > 0).then_some(table)
        });
    }

    /// Adopt a fresh certified transport into a detached session while
    /// preserving writable FIDs, streams, leases, quota debt and metadata.
    /// Full exported identity must match; the caller must fence the old
    /// transport before calling this method.
    pub fn adopt_certified_transport(
        &mut self,
        fresh: ExportSession,
    ) -> crate::Result<()> {
        let (Some(old), Some(new)) = (&self.certified, &fresh.certified) else {
            return Err("exportfs: certified identity required");
        };
        if !same_certified_identity(&old.binding, &new.binding)
            || self.principal_uid != fresh.principal_uid
            || !same_identity_binding(
                self.verified_identity.as_ref(),
                fresh.verified_identity.as_ref(),
            )
            || !fresh.fids.is_empty()
            || !fresh.fid_meta.is_empty()
            || !fresh.fid_generations.is_empty()
        {
            return Err("certified identity mismatch");
        }
        if self.multipath_negotiated() && !fresh.multipath_negotiated() {
            return Err("exportfs: multipath downgrade refused");
        }
        let old_routes = self.multipath_routes();
        let inherit_require_id = fresh.operation_require_id;
        let ExportSession {
            mut session,
            msize,
            negotiated_features,
            datagram_mesh,
            peer_node,
            cap_token,
            certified,
            principal_uid,
            verified_identity,
            anonymous_child,
            rbac,
            quota_table,
            quota_domain,
            ..
        } = fresh;
        session.set_features(negotiated_features);
        self.session = session;
        self.msize = msize;
        self.negotiated_features = negotiated_features;
        self.datagram_mesh = datagram_mesh;
        self.peer_node = peer_node;
        self.cap_token = cap_token;
        self.certified = certified;
        self.principal_uid = principal_uid;
        self.verified_identity = verified_identity;
        if self.anonymous_child.is_none() {
            self.anonymous_child = anonymous_child;
        }
        if self.rbac.is_none() {
            self.rbac = rbac;
        }
        if self.quota_table.is_none() {
            self.quota_table = quota_table;
        }
        if self.quota_domain.is_none() {
            self.quota_domain = quota_domain;
        }
        self.install_adopted_multipath(old_routes);
        self.streams.ceiling = msize.min(self.streams.base_ceiling);
        self.generation = 0;
        self.session_version = self.session_version.saturating_add(1).max(1);
        if inherit_require_id {
            self.operation_require_id = true;
        }
        self.note_state_change();
        self.cancel_all_deferred(Self::quota_now_ns(crate::clock::now_ms()));
        Ok(())
    }

    /// Adopt a detached session's VFS/FID/lease/quota state into this fresh
    /// certified session.  The caller must have fenced the detached transport.
    pub fn adopt_certified_export_state(
        &mut self,
        mut detached: ExportSession,
    ) -> crate::Result<()> {
        let (Some(old), Some(new)) = (&detached.certified, &self.certified) else {
            return Err("exportfs: certified identity required");
        };
        if !same_certified_identity(&old.binding, &new.binding)
            || self.principal_uid != detached.principal_uid
            || !same_identity_binding(
                self.verified_identity.as_ref(),
                detached.verified_identity.as_ref(),
            )
            || self.peer_node != detached.peer_node
        {
            return Err("certified identity mismatch");
        }
        if detached.multipath_negotiated() && !self.multipath_negotiated() {
            return Err("exportfs: multipath downgrade refused");
        }
        if detached.multipath.is_some() && !self.multipath_negotiated() {
            return Err("exportfs: multipath route state refused");
        }
        if !self.fids.is_empty()
            || !self.fid_meta.is_empty()
            || !self.fid_generations.is_empty()
            || !self.leases.is_empty()
            || !self.open_formats.is_empty()
            || !self.streams.is_empty()
            || !self.deferred.is_empty()
        {
            return Err("exportfs: session state already populated");
        }
        let old_routes = detached.multipath_routes();
        // Validation is complete: from here the empty fresh session takes the
        // detached state. Its fresh binding epoch/sequence/authority stay.
        detached.cancel_all_deferred(Self::quota_now_ns(crate::clock::now_ms()));
        self.install_adopted_multipath(old_routes);
        self.fids = detached.fids;
        self.fid_meta = detached.fid_meta;
        self.fid_generations = detached.fid_generations;
        self.streams = detached.streams;
        self.streams.ceiling = self.msize.min(self.streams.base_ceiling);
        self.leases = detached.leases;
        self.open_formats = detached.open_formats;
        if detached.quota_table.is_some() {
            self.quota_table = detached.quota_table;
        }
        if detached.quota_domain.is_some() {
            self.quota_domain = detached.quota_domain;
        }
        self.quota_scales = detached.quota_scales;
        if detached.quota_scales_cell.is_some() {
            self.quota_scales_cell = detached.quota_scales_cell;
        }
        if self.anonymous_child.is_none() {
            self.anonymous_child = detached.anonymous_child;
        }
        if self.rbac.is_none() {
            self.rbac = detached.rbac;
        }
        // Preserve the detached lease registration/client id unconditionally
        // when the detached session had one; C1 remaps the control sink.
        if detached.lease.is_some() {
            self.lease = detached.lease;
            self.client_id = detached.client_id;
            self.lease_now = detached.lease_now;
        } else if self.lease.is_none() {
            self.client_id = detached.client_id;
            self.lease_now = detached.lease_now;
        }
        if self.lease.is_some() && self.client_id != 0 {
            for meta in self.fid_meta.values_mut() {
                meta.owner_client_id = self.client_id;
            }
        }
        self.operation_journal = detached.operation_journal;
        self.operation_io = detached.operation_io;
        self.export_id = detached.export_id;
        self.logical_session_id = detached.logical_session_id;
        self.session_version = detached.session_version.saturating_add(1).max(1);
        if detached.operation_require_id {
            self.operation_require_id = true;
        }
        self.state_generation = self.state_generation.max(detached.state_generation);
        self.resume_selector = None;
        self.note_state_change();
        let restored: Vec<u32> = self.fid_meta.keys().copied().collect();
        for fid in restored {
            self.notify_fid_metadata(fid);
        }
        Ok(())
    }

    /// Release every live FID (and its lease/quota/stream state) through the
    /// FID-aware VFS hook.  Used by detached-session expiry and connection
    /// teardown.
    pub fn clunk_all_fids(&mut self, vfs: &mut dyn ExportVfs, now: u64) {
        self.cancel_deferred(now);
        let mut fids: Vec<u32> = self.fids.keys().chain(self.fid_meta.keys()).copied().collect();
        fids.sort_unstable();
        fids.dedup();
        for fid in fids {
            let qid = self.fids.remove(&fid);
            self.open_formats.remove(&fid);
            if let Some(qid) = qid {
                vfs.clunk_fid(fid, &qid);
            }
            self.retire_fid(fid);
        }
        self.streams.clear();
        self.fid_generations.clear();
        if let (Some(domain), Some(child)) = (&self.quota_domain, self.anonymous_child.take()) {
            let _ = domain.release_anonymous_child(child);
        }
        self.note_state_change();
    }

    /// The authenticated certified binding, when this is a certified export.
    pub fn certified_binding(&self) -> Option<CertifiedExport> {
        self.certified.as_ref().map(|scope| scope.binding.clone())
    }

    /// Whether this session carries a certified export binding.
    pub fn is_certified_export(&self) -> bool {
        self.certified.is_some()
    }

    /// Monotonic generation of export-side mutable state (FIDs, leases,
    /// streams, metadata) used by detached-session adoption fencing.
    pub fn export_state_generation(&self) -> u64 {
        self.state_generation
    }

    /// Alias for [`Self::export_state_generation`].
    pub fn export_generation(&self) -> u64 {
        self.state_generation
    }

    /// Alias for [`Self::export_state_generation`].
    pub fn capture_state_generation(&self) -> u64 {
        self.state_generation
    }

    /// Alias for [`Self::adopt_certified_transport`].
    pub fn adopt_certified(&mut self, fresh: ExportSession) -> crate::Result<()> {
        self.adopt_certified_transport(fresh)
    }

    /// Alias for [`Self::adopt_certified_export_state`].
    pub fn adopt_export_state(&mut self, detached: ExportSession) -> crate::Result<()> {
        self.adopt_certified_export_state(detached)
    }

    /// Advance the export-side state generation (successor/adoption seam).
    pub fn bump_export_state_generation(&mut self) -> u64 {
        self.note_state_change();
        self.state_generation
    }

    /// Revalidate this session and every live FID against a staged successor
    /// policy before the caller atomically installs that policy. Updates
    /// surviving FID scope/permission/quota metadata, stops write authority
    /// and performs an acknowledged write-to-read lease downgrade where
    /// `WRITE` was removed. Identity, effective-set, credential, or
    /// resolution changes require closing the session.
    pub fn recheck_successor(
        &mut self,
        staged: &DecodedPolicy,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<SuccessorDisposition, &'static str> {
        self.recheck_successor_with_publication(staged, None, vfs, now)
    }

    /// Successor revalidation with the exact staged publication snapshot.
    pub fn recheck_successor_with_publication(
        &mut self,
        staged: &DecodedPolicy,
        publication: Option<&crate::mesh::certified::PublicationSnapshot>,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<SuccessorDisposition, &'static str> {
        let prepared = self.prepare_successor(staged, publication, vfs, now)?;
        if prepared.demotions.is_empty() {
            return Ok(self.finalize_successor(prepared, &BTreeMap::new()));
        }
        if matches!(prepared.disposition, SuccessorDisposition::Close(_)) {
            return Ok(prepared.disposition);
        }
        let mut lease_results: BTreeMap<u32, (u8, u64)> = BTreeMap::new();
        for demotion in &prepared.demotions {
            let Some(meta) = self.fid_meta.get(&demotion.fid).cloned() else { continue };
            let lease_object = demotion.object_id.to_lease_object();
            let mut fenced = demotion.sync_failed;
            let mut generation = meta.lease_generation;
            if let Some(broker) = self.lease.clone() {
                match broker.request_downgrade_object(lease_object, self.client_id, now) {
                    Ok(None) => {
                        if let Some(current) = broker.lease_generation_object(lease_object) {
                            generation = current;
                        }
                        if broker.is_client_fenced(self.client_id)
                            || broker
                                .validate_fence_object(
                                    lease_object,
                                    self.client_id,
                                    generation,
                                    false,
                                )
                                .is_err()
                        {
                            fenced = true;
                        }
                    }
                    Ok(Some(wait)) => match broker.wait_object(
                        lease_object,
                        &wait,
                        &self.lease_now,
                    ) {
                        Ok(current) => {
                            generation = current;
                            if broker.is_client_fenced(self.client_id)
                                || broker
                                    .validate_fence_object(
                                        lease_object,
                                        self.client_id,
                                        generation,
                                        false,
                                    )
                                    .is_err()
                            {
                                fenced = true;
                            }
                        }
                        Err(_) => {
                            fenced = true;
                            if let Some(current) = broker.lease_generation_object(lease_object) {
                                generation = current;
                            }
                        }
                    },
                    Err(_) => {
                        fenced = true;
                        if let Some(current) = broker.lease_generation_object(lease_object) {
                            generation = current;
                        }
                    }
                }
            }
            let mode = if fenced { 0 } else { crate::lease::LEASE_MODE_READ };
            lease_results.insert(demotion.fid, (mode, generation));
        }
        Ok(self.finalize_successor(prepared, &lease_results))
    }

    /// Phase one of successor revalidation: identity/credential checks, FID
    /// reauthorization metadata updates, VFS flushes, and the list of write
    /// leases that must be downgraded or fenced. Holds no network operation.
    pub fn prepare_successor(
        &mut self,
        staged: &DecodedPolicy,
        publication: Option<&crate::mesh::certified::PublicationSnapshot>,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<PreparedSuccessor, &'static str> {
        // Deferred paced requests are canceled and their quota reservations
        // rolled back exactly once at the Reloading linearization point.
        self.cancel_deferred(now);
        let closed = |reason: &'static str| PreparedSuccessor {
            disposition: SuccessorDisposition::Close(reason),
            demotions: Vec::new(),
            updated_fids: Vec::new(),
        };
        if let Some(scope) = &self.certified {
            if self.check_certified_identity(scope).is_err()
                || !scope.authority.successor_current_with_snapshot(
                    &scope.binding,
                    staged,
                    publication,
                )
            {
                return Ok(closed("certified identity changed"));
            }
            let origin = match scope.binding.origin {
                crypto::identity::Principal::User(domain, _) => Some(domain),
                _ => None,
            };
            let mapped = match scope.binding.mapped {
                crypto::identity::Principal::User(domain, _) => Some(domain),
                _ => None,
            };
            if origin != Some(staged.domain()) || mapped != Some(staged.domain()) {
                return Ok(closed("credential domain changed"));
            }
        }
        if let Some(handle) = &self.rbac {
            let node = LockNode::new();
            let old = handle.lock(&node);
            if old.domain() != staged.domain() {
                return Ok(closed("policy domain changed"));
            }
        }
        if self.principal_uid.is_some() || self.verified_identity.is_some() {
            let Some(new_ctx) =
                resolve_principal_ctx(staged, self.verified_identity.as_ref(), self.principal_uid)
            else {
                return Ok(closed("principal unmapped"));
            };
            if let Some(handle) = &self.rbac {
                let node = LockNode::new();
                let old = handle.lock(&node);
                let old_ctx =
                    resolve_principal_ctx(&old, self.verified_identity.as_ref(), self.principal_uid);
                match old_ctx {
                    Some(old_ctx)
                        if old_ctx.mapped_uid == new_ctx.mapped_uid
                            && old_ctx.owner == new_ctx.owner
                            && old_ctx.effective_groups.len()
                                == new_ctx.effective_groups.len()
                            && old_ctx
                                .effective_groups
                                .iter()
                                .eq(new_ctx.effective_groups.iter()) => {}
                    _ => return Ok(closed("effective identity changed")),
                }
            }
        }
        if self.rbac.is_none() {
            return Ok(PreparedSuccessor {
                disposition: SuccessorDisposition::Survived,
                demotions: Vec::new(),
                updated_fids: Vec::new(),
            });
        }
        struct FidUpdate {
            fid: u32,
            scope_id: u16,
            open_req_perms: PermMask,
            validated_perms: PermMask,
            quota_id: Option<QuotaProfileId>,
            demote_lease: bool,
        }
        let seq = staged.header.policy_seq;
        let mut updates = Vec::with_capacity(self.fid_meta.len());
        for (fid, meta) in &self.fid_meta {
            if meta.owner_client_id != self.client_id {
                return Ok(closed("fid owner changed"));
            }
            if meta.principal_uid != self.principal_uid
                || !same_identity_binding(
                    meta.verified_identity.as_ref(),
                    self.verified_identity.as_ref(),
                )
            {
                return Ok(closed("fid identity changed"));
            }
            let Some(scope_id) = policy_scope_for_path(staged, &meta.path) else {
                return Ok(closed("invalid fid path"));
            };
            let Some(ctx) = resolve_principal_ctx(
                staged,
                meta.verified_identity.as_ref(),
                meta.principal_uid,
            ) else {
                return Ok(closed("principal unmapped"));
            };
            let Ok(effective) = staged.effective_permission(&ctx, scope_id) else {
                return Ok(closed("scope evaluation failed"));
            };
            let open_req_perms = if meta.opened {
                meta.open_req_perms.intersect(effective.perm_mask)
            } else {
                meta.open_req_perms
            };
            let write_removed = meta.opened
                && meta.open_req_perms.contains(PermMask::WRITE)
                && !effective.perm_mask.contains(PermMask::WRITE);
            let demote_lease = meta.lease_mode == crate::lease::LEASE_MODE_WRITE
                && (write_removed || !effective.perm_mask.contains(PermMask::WRITE));
            updates.push(FidUpdate {
                fid: *fid,
                scope_id,
                open_req_perms,
                validated_perms: effective.perm_mask,
                quota_id: effective.quota_id,
                demote_lease,
            });
        }
        for update in &updates {
            if let Some(meta) = self.fid_meta.get_mut(&update.fid) {
                meta.scope_id = update.scope_id;
                meta.open_req_perms = update.open_req_perms;
                meta.validated_policy_seq = seq;
                meta.validated_perms = update.validated_perms;
                meta.validated_quota_id = update.quota_id;
            }
        }
        let mut demotions = Vec::new();
        for update in &updates {
            if !update.demote_lease {
                continue;
            }
            let Some(meta) = self.fid_meta.get(&update.fid).cloned() else { continue };
            let sync_failed = vfs.sync_fid(update.fid, &meta.qid).is_err();
            demotions.push(SuccessorDemotion {
                fid: update.fid,
                qid: meta.qid,
                object_id: meta.object_id,
                previous_generation: meta.lease_generation,
                sync_failed,
            });
        }
        let updated_fids = updates.iter().map(|update| update.fid).collect();
        Ok(PreparedSuccessor {
            disposition: SuccessorDisposition::Survived,
            demotions,
            updated_fids,
        })
    }

    /// Phase three: install downgraded/fenced lease outcomes into the session
    /// metadata after acknowledgements or timeout fencing.
    pub fn finalize_successor(
        &mut self,
        prepared: PreparedSuccessor,
        lease_results: &BTreeMap<u32, (u8, u64)>,
    ) -> SuccessorDisposition {
        if let SuccessorDisposition::Close(reason) = prepared.disposition {
            return SuccessorDisposition::Close(reason);
        }
        let mut any_demoted = false;
        let mut any_fenced = false;
        for demotion in &prepared.demotions {
            let (mode, generation) = lease_results
                .get(&demotion.fid)
                .copied()
                .unwrap_or((0, 0));
            let fenced = mode == 0;
            if let Some(lease) = self.leases.get_mut(&demotion.object_id) {
                lease.generation = generation;
                if lease.exclusive == Some(self.client_id) {
                    lease.exclusive = None;
                }
                if fenced {
                    lease.sharers.remove(self.client_id);
                    lease.pins.remove(&self.client_id);
                } else {
                    lease.sharers.insert(self.client_id);
                    let pins = lease.pins.entry(self.client_id).or_insert(0);
                    *pins = pins.saturating_add(1);
                }
            }
            if let Some(meta) = self.fid_meta.get_mut(&demotion.fid) {
                meta.lease_mode = mode;
                meta.lease_generation = generation;
            }
            if fenced {
                any_fenced = true;
            } else {
                any_demoted = true;
            }
        }
        for fid in &prepared.updated_fids {
            self.notify_fid_metadata(*fid);
        }
        self.note_state_change();
        if any_fenced {
            SuccessorDisposition::Fenced
        } else if any_demoted {
            SuccessorDisposition::Demoted
        } else {
            SuccessorDisposition::Survived
        }
    }

    /// Restrict this session to successor lease-acknowledgement processing
    /// while the listener is in Reloading.
    pub fn set_reloading_ack_only(&mut self, eligible: bool) {
        self.reloading_ack_only = eligible;
    }

    /// Whether this session is restricted to successor lease ack processing.
    pub fn is_reloading_ack_only(&self) -> bool {
        self.reloading_ack_only
    }

    fn note_state_change(&mut self) {
        self.state_generation = self.state_generation.wrapping_add(1).max(1);
    }

    /// Number of live export FIDs.
    pub fn open_fid_count(&self) -> usize {
        self.fids.len().max(self.fid_meta.len())
    }

    /// Attach the shared lease broker and this connection's client id.
    #[doc(hidden)]
    pub fn set_lease(&mut self, lease: Arc<dyn LeaseBroker>, client_id: u32, now: fn() -> u64) {
        self.lease = Some(lease);
        self.client_id = client_id;
        self.lease_now = now;
    }

    /// Set or clear the advisory detached-session resume selector emitted on
    /// this certified session's `Rattach`.
    #[doc(hidden)]
    pub fn set_resume_selector(&mut self, selector: impl Into<Option<[u8; 32]>>) {
        self.resume_selector = selector.into();
    }

    /// Clear the session resume selector.
    #[doc(hidden)]
    pub fn clear_resume_selector(&mut self) {
        self.resume_selector = None;
    }

    /// The current detached-session resume selector, when set.
    pub fn resume_selector(&self) -> Option<[u8; 32]> {
        self.resume_selector
    }

    /// Install the listener adopter invoked by a rebind `Tattach` selector.
    pub fn set_resume_adopter(&mut self, adopter: Arc<dyn ResumeAdopter>) {
        self.resume_adopter = Some(adopter);
    }

    /// Remove a previously installed resume adopter.
    pub fn clear_resume_adopter(&mut self) {
        self.resume_adopter = None;
    }

    /// Take the VFS returned by a successful resume adoption, if any.
    pub fn take_adopted_vfs(&mut self) -> Option<alloc::boxed::Box<dyn ExportVfs>> {
        self.adopted_vfs.take()
    }

    /// Whether a resume adopter installed a surviving VFS on this session.
    pub fn has_adopted_vfs(&self) -> bool {
        self.adopted_vfs.is_some()
    }

    /// Install the listener metadata hook (NamespaceIndex/RenameGate mirror).
    pub fn set_fid_metadata_hook(&mut self, hook: Arc<dyn FidMetadataHook>) {
        self.fid_metadata_hook = Some(hook);
    }

    /// Alias for [`Self::set_fid_metadata_hook`].
    pub fn set_metadata_hook(&mut self, hook: Arc<dyn FidMetadataHook>) {
        self.set_fid_metadata_hook(hook);
    }

    /// Install the listener rename coordinator (exclusive RenameGate +
    /// cross-connection prepare/commit/abort).
    pub fn set_rename_coordinator(&mut self, coordinator: Arc<dyn RenameCoordinator>) {
        self.rename_coordinator = Some(coordinator);
    }

    /// Remove a previously installed rename coordinator.
    pub fn clear_rename_coordinator(&mut self) {
        self.rename_coordinator = None;
    }

    /// Snapshot all live FID metadata for listener index reconciliation.
    pub fn fid_metadata_snapshot(&self) -> Vec<FidMetadataSnapshot> {
        self.fid_meta
            .iter()
            .map(|(fid, meta)| FidMetadataSnapshot {
                fid: *fid,
                path: meta.path.clone(),
                scope_id: meta.scope_id,
                object: meta.object_id,
                lease_generation: meta.lease_generation,
                lease_mode: meta.lease_mode,
                opened: meta.opened,
            })
            .collect()
    }

    /// Atomically rewrite local FID paths/scopes for a coordinated rename.
    /// `new_parent_scope` is the destination parent path (validated); when a
    /// policy is attached the new per-FID scope ids are recomputed from the
    /// new paths, otherwise `new_parent_scope_id` is used. All matching FIDs
    /// (the renamed object and descendants) are updated before any mutation;
    /// cached authorization metadata is cleared so old paths can never be
    /// reused. Returns the updated FID ids.
    pub fn apply_rename_metadata(
        &mut self,
        old_prefix: &[u8],
        new_prefix: &[u8],
        new_parent_scope: &[u8],
        new_parent_scope_id: u16,
    ) -> core::result::Result<Vec<u32>, &'static str> {
        self.apply_rename_metadata_inner(
            old_prefix,
            new_prefix,
            new_parent_scope,
            new_parent_scope_id,
            true,
        )
    }

    /// Atomic rename metadata update without emitting hook notifications yet;
    /// for a coordinator that installs its listener index plan first and emits
    /// the notifications after commit while still holding coordination.
    pub fn apply_rename_metadata_quiet(
        &mut self,
        old_prefix: &[u8],
        new_prefix: &[u8],
        new_parent_scope: &[u8],
        new_parent_scope_id: u16,
    ) -> core::result::Result<Vec<u32>, &'static str> {
        self.apply_rename_metadata_inner(
            old_prefix,
            new_prefix,
            new_parent_scope,
            new_parent_scope_id,
            false,
        )
    }

    /// Emit current metadata notifications for every live FID (e.g. after a
    /// quiet coordinated rename commit).
    pub fn notify_all_fid_metadata(&self) {
        for fid in self.fid_meta.keys() {
            self.notify_fid_metadata(*fid);
        }
    }

    fn apply_rename_metadata_inner(
        &mut self,
        old_prefix: &[u8],
        new_prefix: &[u8],
        new_parent_scope: &[u8],
        new_parent_scope_id: u16,
        notify: bool,
    ) -> core::result::Result<Vec<u32>, &'static str> {
        if old_prefix == b"/" || new_prefix == b"/" {
            return Err("permission denied");
        }
        validate_export_path(old_prefix)?;
        validate_export_path(new_prefix)?;
        validate_export_path(new_parent_scope)?;
        if new_prefix.starts_with(old_prefix)
            && new_prefix.get(old_prefix.len()) == Some(&b'/')
        {
            return Err("bad rename destination");
        }
        struct RenameUpdate {
            fid: u32,
            path: Vec<u8>,
            scope_id: u16,
        }
        let rbac_active = self.rbac.is_some();
        let mut updates = Vec::new();
        for (fid, meta) in &self.fid_meta {
            let new_path = if meta.path == old_prefix {
                Some(new_prefix.to_vec())
            } else if meta.path.starts_with(old_prefix)
                && meta.path.get(old_prefix.len()) == Some(&b'/')
            {
                let mut next = new_prefix.to_vec();
                next.extend_from_slice(&meta.path[old_prefix.len()..]);
                Some(next)
            } else {
                None
            };
            let Some(path) = new_path else { continue };
            validate_export_path(&path)?;
            let scope_id = if rbac_active {
                self.scope_for_path(&path)
            } else {
                new_parent_scope_id
            };
            updates.push(RenameUpdate { fid: *fid, path, scope_id });
        }
        let mut updated = Vec::with_capacity(updates.len());
        for update in &updates {
            if let Some(meta) = self.fid_meta.get_mut(&update.fid) {
                meta.path = update.path.clone();
                meta.scope_id = update.scope_id;
                meta.validated_policy_seq = 0;
                meta.validated_perms = PermMask::EMPTY;
                meta.validated_quota_id = Some(QuotaProfileId::UNLIMITED);
                updated.push(update.fid);
            }
        }
        if !updated.is_empty() {
            self.note_state_change();
        }
        if notify {
            for fid in &updated {
                self.notify_fid_metadata(*fid);
            }
        }
        Ok(updated)
    }

    fn sync_fid_quiet(&mut self, fid: u32, vfs: &dyn ExportVfs) {
        let Some(qid) = self.fids.get(&fid).copied() else { return };
        let object_id = vfs.object_identity(fid, &qid);
        let volatility = vfs.volatility_fid(fid, &qid);
        if let Some(meta) = self.fid_meta.get_mut(&fid) {
            meta.qid = qid;
            meta.object_id = object_id;
            meta.volatility = volatility;
        }
    }

    fn notify_fid_metadata(&self, fid: u32) {
        let Some(hook) = &self.fid_metadata_hook else { return };
        let Some(meta) = self.fid_meta.get(&fid) else { return };
        hook.fid_metadata_changed(
            self.client_id,
            fid,
            &meta.path,
            meta.scope_id,
            meta.object_id,
            meta.lease_generation,
            meta.lease_mode,
        );
    }

    fn notify_fid_removed(&self, fid: u32) {
        if let Some(hook) = &self.fid_metadata_hook {
            hook.fid_metadata_removed(self.client_id, fid);
        }
    }

    /// The authenticated pooled-client id bound to this session.
    pub fn client_id(&self) -> u32 {
        self.client_id
    }

    /// The authenticated principal bound to this session.
    pub fn principal_uid(&self) -> Option<Uid> {
        self.principal_uid
    }

    /// The capability token bound to this session.
    pub fn cap_token(&self) -> [u8; 32] {
        self.cap_token
    }

    /// Whether the sealed transport absorbed both `Tauth` and `Rauth`.
    pub fn is_transport_authenticated(&self) -> bool {
        self.session.is_authenticated()
    }

    /// Per-fid `(lease_generation, granted_mode, owner_client_id)`.
    pub fn fid_lease_info(&self, fid: u32) -> Option<(u64, u8, u32)> {
        self.fid_meta
            .get(&fid)
            .map(|meta| (meta.lease_generation, meta.lease_mode, meta.owner_client_id))
    }

    fn pre_acquire_open_lease(
        &self,
        fid: u32,
        qid: &Qid,
        object: ExportObjectId,
        mode: u8,
        now: u64,
        vfs: &dyn ExportVfs,
    ) -> core::result::Result<Option<PendingLease>, &'static str> {
        if self.lease.is_none() {
            return Ok(None);
        }
        if vfs.volatility_fid(fid, qid) == VolatilityClass::Volatile {
            return Ok(None);
        }
        let write = open_perms(mode).contains(PermMask::WRITE);
        let lease_mode =
            if write { ReclaimLeaseMode::ExclusiveWrite } else { ReclaimLeaseMode::SharedRead };
        if self.rbac.is_some() {
            let open = open_perms(mode);
            let lease_perm = if write {
                PermMask::WRITE.union(PermMask::LEASE_WRITE)
            } else if open.contains(PermMask::EXEC) && !open.contains(PermMask::READ) {
                PermMask::EXEC.union(PermMask::LEASE_READ)
            } else {
                PermMask::READ.union(PermMask::LEASE_READ)
            };
            let required = open.union(lease_perm);
            self.check_fid_perm_for_lease(fid, &required)?;
        }
        self.request_object_lease(object, write, lease_mode, now)
    }

    fn request_object_lease(
        &self,
        object: ExportObjectId,
        write: bool,
        lease_mode: ReclaimLeaseMode,
        now: u64,
    ) -> core::result::Result<Option<PendingLease>, &'static str> {
        let Some(lease) = self.lease.clone() else { return Ok(None) };
        let lease_object = object.to_lease_object();
        let generation = if write {
            match lease.request_write_object(lease_object, self.client_id, now) {
                Ok(Some(wait)) => lease
                    .wait_object(lease_object, &wait, &self.lease_now)
                    .map_err(|_| "lease conflict")?,
                Ok(None) => lease
                    .acquire_read_object(lease_object, self.client_id, now)
                    .unwrap_or_else(|_| self.lease_generation_for(object).unwrap_or(0)),
                Err(_) => return Err("lease conflict"),
            }
        } else {
            match lease.request_read_object(lease_object, self.client_id, now) {
                Ok(grant) => match grant.wait {
                    Some(wait) => lease
                        .wait_object(lease_object, &wait, &self.lease_now)
                        .map_err(|_| "lease conflict")?,
                    None => grant.lease_gen,
                },
                Err(_) => return Err("lease conflict"),
            }
        };
        Ok(Some(PendingLease { object, lease_mode, generation }))
    }

    fn pre_acquire_create_lease(
        &self,
        fid: u32,
        qid: &Qid,
        object: ExportObjectId,
        mode: u8,
        action: &FidAction,
        now: u64,
        vfs: &dyn ExportVfs,
    ) -> core::result::Result<Option<PendingLease>, &'static str> {
        let Some(_) = &self.lease else { return Ok(None) };
        if vfs.volatility_fid(fid, qid) == VolatilityClass::Volatile {
            return Ok(None);
        }
        let write = open_perms(mode).contains(PermMask::WRITE);
        let lease_mode =
            if write { ReclaimLeaseMode::ExclusiveWrite } else { ReclaimLeaseMode::SharedRead };
        if self.rbac.is_some() {
            let lease_perm = if write {
                PermMask::WRITE.union(PermMask::LEASE_WRITE)
            } else {
                PermMask::READ.union(PermMask::LEASE_READ)
            };
            let validated = match action {
                FidAction::Create { validated, .. } => *validated,
                _ => PermMask::EMPTY,
            };
            if !validated.contains(lease_perm) {
                return Err("permission denied");
            }
        }
        self.request_object_lease(object, write, lease_mode, now)
    }

    fn check_fid_perm_for_lease(
        &self,
        fid: u32,
        required: &PermMask,
    ) -> core::result::Result<(), &'static str> {
        let meta = self.fid_meta.get(&fid).ok_or("bad fid")?;
        let _ = self.check_fid_perm(meta, *required)?;
        Ok(())
    }

    fn release_pending_lease(&self, pending: &PendingLease) {
        if let Some(lease) = &self.lease {
            let _ = lease.release_object(pending.object.to_lease_object(), self.client_id);
        }
    }

    fn validate_fence_meta_inner(
        &self,
        meta: &FidMeta,
        fence: crate::chan::tlv::LeaseFence,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        let client_id_ok = fence.client_id == self.client_id
            || (self.certified.is_some() && fence.client_id == 0);
        if !client_id_ok || meta.owner_client_id != self.client_id {
            return Err("permission denied");
        }
        let lease_object = meta.object_id.to_lease_object();
        if let Some(lease) = &self.lease {
            lease
                .validate_fence_object(
                    lease_object,
                    self.client_id,
                    fence.lease_generation,
                    write,
                )
                .map_err(lease_error_words)?;
        }
        let current = self
            .lease
            .as_ref()
            .and_then(|lease| lease.lease_generation_object(lease_object))
            .or_else(|| self.leases.get(&meta.object_id).map(|lease| lease.generation))
            .unwrap_or(meta.lease_generation);
        if fence.lease_generation < current {
            return Err("stale");
        }
        if fence.lease_generation > current {
            return Err("invalid lease generation");
        }
        if let Some(lease) = self.leases.get(&meta.object_id) {
            if let Some(owner) = lease.exclusive {
                if owner != self.client_id {
                    return Err("permission denied");
                }
            }
        }
        if write
            && self.lease.is_some()
            && meta.lease_mode != crate::lease::LEASE_MODE_WRITE
        {
            return Err("permission denied");
        }
        Ok(())
    }

    fn validate_fence_meta(
        &self,
        meta: &FidMeta,
        fence: crate::chan::tlv::LeaseFence,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        self.validate_fence_meta_inner(meta, fence, write)
    }

    /// Enforce the current lease grant on already-open FIDs for ordinary
    /// read/write operations, independent of whether the client negotiated the
    /// optional fenced-write feature.  A revoked, downgraded, or fenced FID
    /// cannot keep reading/writing against stale authority.
    fn check_open_lease(&self, message: &Msg) -> core::result::Result<(), &'static str> {
        let Some(lease) = &self.lease else { return Ok(()) };
        let (fid, write) = match message {
            Msg::Tread { fid, .. } => (*fid, false),
            Msg::Twrite { fid, .. } => (*fid, true),
            _ => return Ok(()),
        };
        let Some(meta) = self.fid_meta.get(&fid) else { return Ok(()) };
        if meta.lease_mode == 0 {
            return Ok(());
        }
        if write && meta.lease_mode != crate::lease::LEASE_MODE_WRITE {
            return Err("permission denied");
        }
        let object = meta.object_id.to_lease_object();
        let generation = lease
            .lease_generation_object(object)
            .unwrap_or(meta.lease_generation);
        lease
            .validate_fence_object(object, self.client_id, generation, write)
            .map_err(lease_error_words)?;
        if let Some(entry) = self.leases.get(&meta.object_id) {
            if let Some(owner) = entry.exclusive
                && owner != self.client_id
            {
                return Err("permission denied");
            }
        }
        Ok(())
    }

    fn validate_write_fence(
        &self,
        fid: u32,
        exts: &Exts<'_>,
    ) -> core::result::Result<(), &'static str> {
        if self.negotiated_features & FEAT_BURST_FENCED_WRITES == 0 {
            return Ok(());
        }
        let fence = exts.lease_fence.ok_or("lease fence required")?;
        let meta = self.fid_meta.get(&fid).ok_or("bad fid")?;
        self.validate_fence_meta(meta, fence, true)
    }

    /// Attach the hot-swappable canonical `R9RBAC\0\0` policy.
    #[doc(hidden)]
    pub fn set_rbac_policy(&mut self, policy: RbacPolicyHandle) {
        self.rbac = Some(policy);
        let now_ns = Self::quota_now_ns(crate::clock::now_ms());
        self.cancel_all_deferred(now_ns);
    }

    /// Whether this session already uses the exact shared policy handle.
    pub fn rbac_policy_matches(&self, policy: &RbacPolicyHandle) -> bool {
        self.rbac.as_ref().is_some_and(|active| Arc::ptr_eq(active, policy))
    }

    /// Share a bounded quota meter table with this session (M4.1/M4.2 seam).
    #[doc(hidden)]
    pub fn set_quota_table(&mut self, table: Arc<PrincipalMeterTable>) {
        self.quota_table = Some(table);
    }

    /// Share the serving authority's local domain allowance client.
    #[doc(hidden)]
    pub fn set_quota_domain(&mut self, domain: Arc<crate::domain_quota::DomainQuotaClient>) {
        self.quota_domain = Some(domain);
    }

    /// The shared local domain allowance client, when attached.
    #[doc(hidden)]
    pub fn quota_domain(&self) -> Option<Arc<crate::domain_quota::DomainQuotaClient>> {
        self.quota_domain.clone()
    }

    /// Install the current server feedback scales used for quota shaping.
    #[doc(hidden)]
    pub fn set_quota_scales(&mut self, scales: ClassFeedbackScales) {
        self.quota_scales = scales;
    }

    /// Attach the serving-node coherent feedback publication cell.
    #[doc(hidden)]
    pub fn set_quota_scales_cell(&mut self, cell: Arc<CachedFeedbackCell>) {
        self.quota_scales_cell = Some(cell);
    }

    /// Current feedback scales: the coherent node publication when attached,
    /// otherwise the locally installed copy.
    #[doc(hidden)]
    pub fn quota_scales_now(&self) -> ClassFeedbackScales {
        self.quota_scales_cell
            .as_ref()
            .map(|cell| cell.read_current())
            .unwrap_or(self.quota_scales)
    }

    /// Bind the domain-allocated anonymous fairness child for this connection.
    #[doc(hidden)]
    pub fn set_anonymous_child(&mut self, child: u8) -> core::result::Result<(), &'static str> {
        if child >= crate::domain_quota::MAX_ANONYMOUS_CHILDREN {
            return Err("bad anonymous child");
        }
        self.anonymous_child = Some(child);
        Ok(())
    }

    /// Current anonymous child, if this connection is anonymous and allocated.
    #[doc(hidden)]
    pub fn anonymous_child(&self) -> Option<u8> {
        self.anonymous_child
    }

    /// Allocate and bind this connection's domain-coordinated anonymous child.
    #[doc(hidden)]
    pub fn allocate_anonymous_child(
        &mut self,
        client: &crate::domain_quota::DomainQuotaClient,
    ) -> core::result::Result<u8, &'static str> {
        let child = client
            .allocate_anonymous_child()
            .map_err(|_| "anonymous quota unavailable")?;
        self.anonymous_child = Some(child);
        Ok(child)
    }

    /// Number of deferred paced requests awaiting their due timer.
    #[doc(hidden)]
    pub fn deferred_len(&self) -> usize {
        self.deferred.len()
    }

    /// The earliest instant at which [`Self::poll_deferred`] would answer one
    /// of this session's deferred requests: the time it falls due, or its
    /// deadline where that comes first.  `None` when nothing is deferred.
    #[doc(hidden)]
    pub fn next_ready_ns(&self) -> Option<u64> {
        self.deferred
            .values()
            .map(|entry| entry.due_ns.min(entry.deadline_ns.unwrap_or(u64::MAX)))
            .min()
    }

    /// Cancel and roll back every deferred request (connection teardown).
    #[doc(hidden)]
    pub fn cancel_deferred(&mut self, now: u64) {
        self.cancel_all_deferred(Self::quota_now_ns(now));
    }

    fn quota_now_ns(now_ms: u64) -> u64 {
        crate::clock::ms_to_ns_checked(now_ms).unwrap_or(u64::MAX)
    }

    fn attach_domain_receipt(
        &self,
        identity: &VerifiedIdentity,
        profile: &QuotaProfile,
        kind: RequestKind,
        receipt: ChargeReceipt,
        now_ms: u64,
    ) -> core::result::Result<ChargeReceipt, QuotaRejectReason> {
        let Some(domain) = &self.quota_domain else { return Ok(receipt) };
        if matches!(kind, RequestKind::ExemptControl) {
            return Ok(receipt);
        }
        let owner = identity.domain_owner().ok_or(QuotaRejectReason::InvalidIdentity)?;
        let (bytes, ops, mints_fid) = match kind {
            RequestKind::Metadata { mints_stateful_fid } => (0u64, 1u64, mints_stateful_fid),
            RequestKind::Data { bytes, .. } => (bytes as u64, 0u64, false),
            RequestKind::ExemptControl => return Ok(receipt),
        };
        let mut out = receipt;
        if bytes > 0 || ops > 0 {
            let reservation = domain
                .reserve_allowance(
                    owner,
                    crate::domain_quota::AllowanceRequest::Data { bytes, ops },
                    now_ms,
                )
                .map_err(|_| QuotaRejectReason::AllowanceUnavailable)?;
            out = out.with_domain_reservation(reservation);
        }
        if mints_fid {
            match domain.mint_fid(owner, now_ms, Some(u64::from(profile.max_stateful_fids))) {
                Ok(token) => out = out.with_domain_fid(token),
                Err(err) => {
                    if let Some(reservation) = out.domain_reservation() {
                        let _ = domain.cancel_reservation(reservation);
                    }
                    return Err(if err.0.starts_with("domain quota: fid")
                        || err.0.starts_with("domain quota: allowance")
                    {
                        QuotaRejectReason::StatefulFidLimitExceeded
                    } else {
                        QuotaRejectReason::AllowanceUnavailable
                    });
                }
            }
        }
        Ok(out)
    }

    fn settle_receipt(
        &mut self,
        mut receipt: ChargeReceipt,
        actual_bytes: Option<u32>,
        actual_ops: Option<u32>,
        open_target: Option<u32>,
        now_ns: u64,
    ) {
        if let Some(table) = &self.quota_table {
            if let Some(actual) = actual_bytes {
                receipt = table.reconcile_short_read(receipt, now_ns, actual);
            }
            if let Some(token) = table.commit_charge(receipt) {
                if let Some(fid) = open_target {
                    if let Some(meta) = self.fid_meta.get_mut(&fid) {
                        if let Some(old) = meta.quota_fid_token.replace(token) {
                            table.release_fid(old);
                        }
                    } else {
                        table.release_fid(token);
                    }
                } else {
                    table.release_fid(token);
                }
            }
        }
        if let Some(domain) = &self.quota_domain {
            if let Some(reservation) = receipt.domain_reservation() {
                let actual_b = actual_bytes.map(u64::from).unwrap_or(reservation.bytes);
                let actual_o = actual_ops.map(u64::from).unwrap_or(reservation.ops);
                let _ = domain.reconcile_reservation(reservation, actual_b, actual_o);
                let _ = domain.commit_reservation(reservation);
            }
            if let Some(token) = receipt.domain_fid() {
                if let Some(fid) = open_target {
                    if let Some(meta) = self.fid_meta.get_mut(&fid) {
                        if let Some(old) = meta.quota_domain_fid.replace(token) {
                            let _ = domain.clunk_fid(old);
                        }
                    } else {
                        let _ = domain.clunk_fid(token);
                    }
                } else {
                    let _ = domain.clunk_fid(token);
                }
            }
        }
    }

    fn quota_admit(
        &self,
        message: &Msg,
        now_ms: u64,
        soft_mount: bool,
        deadline_ns: Option<u64>,
    ) -> QuotaAdmission {
        let kind = message_request_kind(message);
        if matches!(kind, RequestKind::ExemptControl) {
            return QuotaAdmission::None;
        }
        let Some(handle) = &self.rbac else { return QuotaAdmission::None };
        let rid = message_quota_fid(message);
        let base = self.base_fid(rid.unwrap_or(0));
        let node = LockNode::new();
        let policy = handle.lock(&node);
        let identity = if let Some(identity) = base.verified_identity.clone() {
            if identity.validate().is_err() {
                return QuotaAdmission::Rejected("permission denied");
            }
            identity.with_policy_seq(policy.header.policy_seq)
        } else if base.principal_uid.is_none() {
            let Some(child) = base.anonymous_child else {
                return QuotaAdmission::Rejected("permission denied");
            };
            VerifiedIdentity::anonymous(child as u32, policy.header.policy_seq)
        } else {
            return QuotaAdmission::Rejected("permission denied");
        };
        let Some((_, quota_id, profile)) = eval_policy_full(
            &policy,
            base.verified_identity.as_ref(),
            base.principal_uid,
            base.scope_id,
        ) else {
            return QuotaAdmission::Rejected("permission denied");
        };
        let policy_seq = policy.header.policy_seq;
        drop(policy);
        let Some(table) = &self.quota_table else {
            return QuotaAdmission::Rejected("quota table unavailable");
        };
        let now_ns = Self::quota_now_ns(now_ms);
        let scales = self.quota_scales_now();
        match table.charge_request(
            &identity,
            &profile,
            quota_id,
            &scales,
            kind,
            now_ns,
            now_ms,
            soft_mount,
            deadline_ns,
        ) {
            QuotaVerdict::Allow { receipt } => match self.attach_domain_receipt(
                &identity, &profile, kind, receipt, now_ms,
            ) {
                Ok(receipt) => QuotaAdmission::Allowed { receipt },
                Err(reason) => {
                    table.rollback_charge(receipt, now_ns);
                    QuotaAdmission::Rejected(quota_reason_ename(reason))
                }
            },
            QuotaVerdict::Pace { wait_ns, receipt } => {
                let congestion = receipt.byte_delta_ns() == 0
                    && receipt.iops_delta_ns() == 0
                    && receipt.charged_bytes() == 0;
                let receipt = if congestion {
                    receipt
                } else {
                    match self.attach_domain_receipt(
                        &identity, &profile, kind, receipt, now_ms,
                    ) {
                        Ok(receipt) => receipt,
                        Err(reason) => {
                            table.rollback_charge(receipt, now_ns);
                            return QuotaAdmission::Rejected(quota_reason_ename(reason));
                        }
                    }
                };
                QuotaAdmission::Paced {
                    receipt,
                    now_ns,
                    wait_ns,
                    deadline_ns: deadline_ns.map(|d| now_ns.saturating_add(d)),
                    policy_seq,
                }
            }
            QuotaVerdict::Reject { reason } => QuotaAdmission::Rejected(quota_reason_ename(reason)),
        }
    }

    fn quota_meta_eval(
        &self,
        meta: &FidMeta,
    ) -> core::result::Result<
        Option<(VerifiedIdentity, Option<QuotaProfileId>, QuotaProfile, u64)>,
        &'static str,
    > {
        let Some(handle) = &self.rbac else { return Ok(None) };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        let identity = if let Some(identity) = meta.verified_identity.clone() {
            if identity.validate().is_err() {
                return Err("permission denied");
            }
            identity.with_policy_seq(policy.header.policy_seq)
        } else if meta.principal_uid.is_none() {
            let Some(child) = meta.anonymous_child else {
                return Err("permission denied");
            };
            VerifiedIdentity::anonymous(child as u32, policy.header.policy_seq)
        } else {
            return Err("permission denied");
        };
        let (_, quota_id, profile) = eval_policy_full(
            &policy,
            meta.verified_identity.as_ref(),
            meta.principal_uid,
            meta.scope_id,
        )
        .ok_or("permission denied")?;
        Ok(Some((identity, quota_id, profile, policy.header.policy_seq)))
    }

    /// Number of zero-to-positive stream credit wakeups installed by quota or
    /// replacement credit changes.
    #[doc(hidden)]
    pub fn stream_credit_wakeups(&self) -> u64 {
        self.streams.credit_wakeups()
    }

    fn defer_request(&mut self, entry: DeferredRequest) -> bool {
        if self.deferred.len() >= MAX_DEFERRED_REQUESTS || self.deferred.contains_key(&entry.tag) {
            return false;
        }
        self.deferred.insert(entry.tag, entry);
        true
    }

    fn rollback_receipt(&self, receipt: ChargeReceipt, now_ns: u64) {
        if let Some(table) = &self.quota_table {
            table.rollback_charge(receipt, now_ns);
        }
        if let Some(domain) = &self.quota_domain {
            if let Some(reservation) = receipt.domain_reservation() {
                let _ = domain.cancel_reservation(reservation);
            }
            if let Some(token) = receipt.domain_fid() {
                let _ = domain.clunk_fid(token);
            }
        }
    }

    fn cancel_deferred_tag(&mut self, tag: u16, now_ns: u64) -> bool {
        let Some(entry) = self.deferred.remove(&tag) else { return false };
        self.rollback_receipt(entry.receipt, now_ns);
        true
    }

    fn cancel_deferred_for_fid(&mut self, fid: u32, now_ns: u64) {
        let tags: Vec<u16> = self
            .deferred
            .iter()
            .filter(|(_, entry)| entry.fid == Some(fid))
            .map(|(tag, _)| *tag)
            .collect();
        for tag in tags {
            let _ = self.cancel_deferred_tag(tag, now_ns);
        }
    }

    fn cancel_all_deferred(&mut self, now_ns: u64) {
        let entries = core::mem::take(&mut self.deferred);
        for entry in entries.into_values() {
            self.rollback_receipt(entry.receipt, now_ns);
        }
    }

    /// Bind the authenticated local principal this session acts for.
    /// Unknown or unauthenticated peers stay anonymous (`None`).
    #[doc(hidden)]
    pub fn set_principal_uid(&mut self, principal_uid: Option<Uid>) {
        if self.principal_uid != principal_uid && !self.fid_meta.is_empty() {
            self.session.disable_lz4_bulk();
        }
        self.principal_uid = principal_uid;
        self.verified_identity = None;
    }

    /// Bind a verified provider/principal/groups identity for quota
    /// evaluation and session metadata.
    #[doc(hidden)]
    pub fn set_verified_identity(
        &mut self,
        identity: VerifiedIdentity,
    ) -> core::result::Result<(), &'static str> {
        identity.validate().map_err(|_| "invalid verified identity")?;
        if self.principal_uid != identity.principal_uid && !self.fid_meta.is_empty() {
            self.session.disable_lz4_bulk();
        }
        self.principal_uid = identity.principal_uid;
        self.verified_identity = Some(identity);
        Ok(())
    }

    /// The currently bound verified identity, with the active policy sequence.
    #[doc(hidden)]
    pub fn verified_identity(&self) -> Option<VerifiedIdentity> {
        let mut identity = self.verified_identity.clone()?;
        if let Some(handle) = &self.rbac {
            let node = LockNode::new();
            identity.policy_seq = handle.lock(&node).header.policy_seq;
        }
        Some(identity)
    }

    /// Attach the authenticated caller context for `Treclaim(LIVE_SWAP)`.
    #[doc(hidden)]
    pub fn set_reclaim_caller(&mut self, caller: ReclaimCallerCtx) {
        self.reclaim_caller = Some(caller);
    }

    /// Install the canonical CRL view live-swap validation checks.
    #[doc(hidden)]
    pub fn set_reclaim_crl(&mut self, crl: ReclaimCrl) {
        self.reclaim_crl = Some(crl);
    }

    /// Bind the complete leaf/parent certificate references for live-swap rechecks.
    #[doc(hidden)]
    pub fn set_reclaim_certificates(&mut self, certs: ReclaimCertificates) {
        self.reclaim_certificates = Some(certs);
    }

    /// Name the server epoch a stateful handle carries.
    #[doc(hidden)]
    pub fn set_reclaim_epoch(&mut self, epoch: u16) {
        self.reclaim_epoch = epoch;
    }

    /// Install the fallback capability key a live-swap proof is keyed by when
    /// the request carries no `EXT_CAP_TOKEN`.
    #[doc(hidden)]
    pub fn set_reclaim_handoff_key(&mut self, key: [u8; 32]) {
        self.reclaim_handoff_key = key;
    }

    /// Bind the authenticated serving-node incarnations expected by a
    /// migration ticket.  Production certified exports set both endpoints so
    /// a wrong-node or wrong-incarnation ticket is refused before effects.
    #[doc(hidden)]
    pub fn set_expected_migration_nodes(
        &mut self,
        src_node: [u8; 16],
        src_incarnation: u64,
        dst_node: [u8; 16],
        dst_incarnation: u64,
    ) {
        self.migration_expected_src = Some((src_node, src_incarnation));
        self.migration_expected_dst = Some((dst_node, dst_incarnation));
    }

    /// The server-assigned handle a client fid resolves to.
    #[doc(hidden)]
    pub fn fid_handle(&self, fid: u32) -> Option<StatefulHandle> {
        self.fid_meta.get(&fid).map(|meta| meta.handle)
    }

    /// The cached server-side quota profile id for a validated fid.
    #[doc(hidden)]
    pub fn fid_quota_id(&self, fid: u32) -> Option<QuotaProfileId> {
        self.fid_meta.get(&fid).and_then(|meta| meta.validated_quota_id)
    }

    /// The verified identity cached on a fid, if the transport bound one.
    #[doc(hidden)]
    pub fn fid_verified_identity(&self, fid: u32) -> Option<VerifiedIdentity> {
        self.fid_meta.get(&fid).and_then(|meta| meta.verified_identity.clone())
    }

    /// The pooled connection that currently owns `fid`.
    #[doc(hidden)]
    pub fn fid_owner(&self, fid: u32) -> Option<u32> {
        self.fid_meta.get(&fid).map(|meta| meta.owner_client_id)
    }

    /// The live lease generation for a full backend object identity.
    #[doc(hidden)]
    pub fn lease_generation_for(&self, object: ExportObjectId) -> Option<u64> {
        self.leases.get(&object).map(|lease| lease.generation)
    }

    /// The live lease generation for `qid_path`, or `None` when unleased.
    /// Prefers the default `(0,0,qid_path)` identity and falls back to a
    /// unique matching object when the backend supplies real dev/devno.
    #[doc(hidden)]
    pub fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        let default = ExportObjectId::new(0, 0, qid_path);
        if let Some(lease) = self.leases.get(&default) {
            return Some(lease.generation);
        }
        let mut found = None;
        for (object, lease) in &self.leases {
            if object.qid_path == qid_path {
                if found.is_some() {
                    return None;
                }
                found = Some(lease.generation);
            }
        }
        found
    }

    fn active_root_scope(&self) -> u16 {
        let Some(handle) = &self.rbac else { return 0 };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        policy.scope_by_path("/").map_or(0, |scope| scope.scope_id)
    }

    fn scope_for_path(&self, path: &[u8]) -> u16 {
        let Some(handle) = &self.rbac else { return 0 };
        let Ok(path) = core::str::from_utf8(path) else { return 0 };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        policy.scope_by_path(path).map_or(0, |scope| scope.scope_id)
    }

    fn peek_handle(&self, fid: u32) -> StatefulHandle {
        let key = ((fid >> 16) as u8, fid as u16);
        let generation = self.fid_generations.get(&key).copied().unwrap_or(1);
        StatefulHandle {
            slot_idx: fid as u16,
            r#gen: generation,
            shard_id: (fid >> 16) as u8,
            flags: 0,
            epoch: self.reclaim_epoch,
        }
    }

    fn base_fid(&self, fid: u32) -> FidMeta {
        if let Some(meta) = self.fid_meta.get(&fid) {
            return meta.clone();
        }
        let qid = self.fids.get(&fid).copied().unwrap_or(Qid { path: 0, vers: 0, typ: 0 });
        FidMeta {
            path: alloc::vec![b'/'],
            scope_id: self.active_root_scope(),
            open_req_perms: PermMask::EMPTY,
            validated_policy_seq: 0,
            validated_perms: PermMask::EMPTY,
            validated_quota_id: Some(QuotaProfileId::UNLIMITED),
            opened: false,
            open_mode: 0,
            principal_uid: self.principal_uid,
            verified_identity: self.verified_identity.clone(),
            anonymous_child: self.anonymous_child,
            owner_client_id: self.client_id,
            qid,
            object_id: ExportObjectId::from_qid(&qid),
            volatility: VolatilityClass::Immutable,
            lease_mode: 0,
            lease_generation: 0,
            handle: self.peek_handle(fid),
            quota_fid_token: None,
            quota_domain_fid: None,
        }
    }

    fn checked_fid(&self, fid: u32) -> core::result::Result<FidMeta, &'static str> {
        if !self.fids.contains_key(&fid) {
            return Err("bad fid");
        }
        let meta = self.fid_meta.get(&fid).ok_or("bad fid")?;
        if meta.owner_client_id != self.client_id || meta.principal_uid != self.principal_uid {
            return Err("permission denied");
        }
        if !same_identity_binding(meta.verified_identity.as_ref(), self.verified_identity.as_ref()) {
            return Err("permission denied");
        }
        Ok(meta.clone())
    }

    fn check_scope_perm(
        &self,
        base: &FidMeta,
        scope_id: u16,
        required: PermMask,
    ) -> core::result::Result<(u64, PermMask, Option<QuotaProfileId>), &'static str> {
        let Some(handle) = &self.rbac else {
            return Ok((
                base.validated_policy_seq,
                base.validated_perms,
                base.validated_quota_id,
            ));
        };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        let (perms, quota_id) = eval_policy_permission(
            &policy,
            base.verified_identity.as_ref(),
            base.principal_uid,
            scope_id,
        )
        .ok_or("permission denied")?;
        if !perms.contains(required) {
            return Err("permission denied");
        }
        Ok((policy.header.policy_seq, perms, quota_id))
    }

    fn check_fid_perm(
        &self,
        base: &FidMeta,
        required: PermMask,
    ) -> core::result::Result<(u64, PermMask, Option<QuotaProfileId>), &'static str> {
        let Some(handle) = &self.rbac else {
            return Ok((
                base.validated_policy_seq,
                base.validated_perms,
                base.validated_quota_id,
            ));
        };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        let seq = policy.header.policy_seq;
        if base.opened && base.validated_policy_seq == seq && !base.validated_perms.is_empty() {
            return if base.validated_perms.contains(required) {
                Ok((seq, base.validated_perms, base.validated_quota_id))
            } else {
                Err("permission denied")
            };
        }
        let (perms, quota_id) = eval_policy_permission(
            &policy,
            base.verified_identity.as_ref(),
            base.principal_uid,
            base.scope_id,
        )
        .ok_or("permission denied")?;
        if !perms.contains(required) {
            return Err("permission denied");
        }
        Ok((seq, perms, quota_id))
    }

    fn child_scope(&self, parent: u16, name: &[u8]) -> u16 {
        let Some(handle) = &self.rbac else { return parent };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        let index = PolicyScopeIndex::new(&policy);
        resolve_child_scope_on_walk(&index, parent, name)
    }

    fn scope_quota(
        &self,
        base: &FidMeta,
        scope_id: u16,
    ) -> core::result::Result<Option<QuotaProfileId>, &'static str> {
        let Some(handle) = &self.rbac else {
            return Ok(Some(QuotaProfileId::UNLIMITED));
        };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        eval_policy_permission(
            &policy,
            base.verified_identity.as_ref(),
            base.principal_uid,
            scope_id,
        )
        .map(|(_, quota_id)| quota_id)
        .ok_or("permission denied")
    }

    fn rbac_action(&self, message: &Msg) -> core::result::Result<FidAction, &'static str> {
        self.check_certified(message)?;
        match message {
            Msg::Tattach { fid, aname, .. } => {
                if self.fids.contains_key(fid) || self.fid_meta.contains_key(fid) {
                    return Err("fid in use");
                }
                if !aname.is_empty() {
                    return Err("bad attach aname");
                }
                let path = alloc::vec![b'/'];
                validate_export_path(&path)?;
                Ok(FidAction::Attach { fid: *fid, scope_id: self.scope_for_path(&path), path })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let base = self.checked_fid(*fid)?;
                if *newfid != *fid
                    && (self.fids.contains_key(newfid) || self.fid_meta.contains_key(newfid))
                {
                    return Err("fid in use");
                }
                for name in wname {
                    validate_component(name)?;
                }
                let mut path = base.path.clone();
                let mut scope_id = base.scope_id;
                let mut seq = base.validated_policy_seq;
                let mut perms = base.validated_perms;
                let mut quota_id = base.validated_quota_id;
                if let Some(handle) = &self.rbac {
                    let node = LockNode::new();
                    let policy = handle.lock(&node);
                    seq = policy.header.policy_seq;
                    let index = PolicyScopeIndex::new(&policy);
                    let (base_perms, base_quota) = eval_policy_permission(
                        &policy,
                        base.verified_identity.as_ref(),
                        base.principal_uid,
                        scope_id,
                    )
                    .ok_or("permission denied")?;
                    perms = base_perms;
                    quota_id = base_quota;
                    for name in wname {
                        let next = resolve_child_scope_on_walk(&index, scope_id, name);
                        let (next_perms, next_quota) = eval_policy_permission(
                            &policy,
                            base.verified_identity.as_ref(),
                            base.principal_uid,
                            next,
                        )
                        .ok_or("permission denied")?;
                        perms = next_perms;
                        quota_id = next_quota;
                        if !perms.contains(PermMask::WALK) {
                            return Err("permission denied");
                        }
                        scope_id = next;
                        push_path(&mut path, name);
                    }
                } else {
                    for name in wname {
                        push_path(&mut path, name);
                    }
                }
                validate_export_path(&path)?;
                let open_req_perms =
                    if *newfid == *fid { base.open_req_perms } else { PermMask::EMPTY };
                Ok(FidAction::Walk {
                    fid: *fid,
                    newfid: *newfid,
                    path,
                    scope_id,
                    open_req_perms,
                    seq,
                    perms,
                    quota_id,
                    principal_uid: base.principal_uid,
                    verified_identity: base.verified_identity,
                })
            }
            Msg::Topen { fid, mode } => {
                let base = self.checked_fid(*fid)?;
                let perms = open_perms(*mode);
                let (seq, validated, quota_id) = self.check_fid_perm(&base, perms)?;
                Ok(FidAction::Open { fid: *fid, mode: *mode, perms, seq, validated, quota_id })
            }
            Msg::Tcreate { fid, name, mode, .. } => {
                let base = self.checked_fid(*fid)?;
                if base.opened {
                    return Err("fid already open");
                }
                validate_component(name)?;
                let open_req_perms = open_perms(*mode);
                let (seq, _, _) = self.check_fid_perm(&base, PermMask::CREATE)?;
                let mut path = base.path.clone();
                push_path(&mut path, name);
                validate_export_path(&path)?;
                let scope_id = self.scope_for_path(&path);
                let (_, child_perms, quota_id) =
                    self.check_scope_perm(&base, scope_id, PermMask::EMPTY)?;
                Ok(FidAction::Create {
                    fid: *fid,
                    path,
                    scope_id,
                    mode: *mode,
                    open_req_perms,
                    seq,
                    validated: child_perms,
                    quota_id,
                    principal_uid: base.principal_uid,
                    verified_identity: base.verified_identity,
                })
            }
            Msg::Tread { fid, .. } => {
                let base = self.checked_fid(*fid)?;
                if self.rbac.is_some()
                    && base.opened
                    && !base.open_req_perms.contains(PermMask::READ)
                    && !base.open_req_perms.contains(PermMask::EXEC)
                {
                    return Err("permission denied");
                }
                // Exec page-in reads use the OEXEC fid; policy must grant both.
                let required = base.open_req_perms.union(PermMask::READ);
                let (seq, validated, quota_id) = self.check_fid_perm(&base, required)?;
                Ok(FidAction::Touch { fid: *fid, seq, validated, quota_id })
            }
            Msg::Twrite { fid, .. } => {
                let base = self.checked_fid(*fid)?;
                if self.rbac.is_some()
                    && base.opened
                    && !base.open_req_perms.contains(PermMask::WRITE)
                {
                    return Err("permission denied");
                }
                let required = base.open_req_perms.union(PermMask::WRITE);
                let (seq, validated, quota_id) = self.check_fid_perm(&base, required)?;
                Ok(FidAction::Touch { fid: *fid, seq, validated, quota_id })
            }
            Msg::Tremove { fid } => {
                let base = self.checked_fid(*fid)?;
                if base.path == b"/" {
                    return Err("permission denied");
                }
                let _ = self.check_fid_perm(&base, PermMask::REMOVE)?;
                let parent_scope = self.scope_for_path(path_parent(&base.path));
                if self.rbac.is_some() && parent_scope != base.scope_id {
                    let _ = self.check_scope_perm(&base, parent_scope, PermMask::REMOVE)?;
                }
                Ok(FidAction::Remove { fid: *fid })
            }
            Msg::Tstat { fid } => {
                let base = self.checked_fid(*fid)?;
                let (seq, validated, quota_id) = self.check_fid_perm(&base, PermMask::STAT)?;
                Ok(FidAction::Touch { fid: *fid, seq, validated, quota_id })
            }
            Msg::Twstat { fid, stat } => {
                let base = self.checked_fid(*fid)?;
                let parsed = parse_wstat_record(stat)?;
                let (seq, validated, quota_id) = self.check_fid_perm(&base, PermMask::WSTAT)?;
                let mut rename = None;
                if !parsed.name.is_empty() && parsed.name != path_basename(&base.path) {
                    if base.path == b"/" {
                        return Err("permission denied");
                    }
                    let parent_path = path_parent(&base.path);
                    let parent_scope = self.scope_for_path(parent_path);
                    let dest_path = replace_basename(&base.path, parsed.name);
                    validate_export_path(&dest_path)?;
                    let dest_scope = self.scope_for_path(&dest_path);
                    if self.rbac.is_some() {
                        let _ = self.check_scope_perm(&base, parent_scope, PermMask::CREATE)?;
                        let _ = self.check_scope_perm(&base, dest_scope, PermMask::WSTAT)?;
                    }
                    rename = Some((dest_path, dest_scope));
                }
                if parsed.length.is_some() {
                    let _ = self.check_fid_perm(&base, PermMask::WRITE)?;
                }
                Ok(FidAction::Wstat {
                    fid: *fid,
                    old_path: base.path,
                    rename,
                    seq,
                    validated,
                    quota_id,
                })
            }
            Msg::Tclunk { fid } => {
                let _ = self.checked_fid(*fid)?;
                Ok(FidAction::None)
            }
            _ => Ok(FidAction::None),
        }
    }

    fn execute_operation(
        &mut self,
        message: &Msg,
        action: FidAction,
        open_format: OpenFormat,
        lease_fence: Option<LeaseFence>,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<(u8, Msg), &'static str> {
        match message {
            Msg::Tattach { fid, aname, .. } => {
                let qid = vfs.attach_fid(*fid, aname)?;
                self.fids.insert(*fid, qid);
                self.open_formats.remove(fid);
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                Ok((wire::RATTACH, Msg::Rattach { qid }))
            }
            Msg::Twalk { fid, newfid, wname } => {
                let from = *self.fids.get(fid).ok_or("bad fid")?;
                let mut qids = Vec::with_capacity(wname.len());
                let mut cur = from;
                if wname.is_empty() {
                    if *newfid != *fid {
                        cur = match vfs.clone_fid(*fid, *newfid, &from) {
                            Ok(qid) => qid,
                            Err(ename) => return Err(ename),
                        };
                    }
                } else {
                    for (index, name) in wname.iter().enumerate() {
                        validate_component(name)?;
                        let step_src = if index == 0 { *fid } else { *newfid };
                        match vfs.walk_fid(step_src, &cur, *newfid, name) {
                            Ok(next) => {
                                qids.push(next);
                                cur = next;
                            }
                            Err(ename) => {
                                if *newfid != *fid && index > 0 {
                                    vfs.clunk_fid(*newfid, &cur);
                                }
                                return Err(if ename == "permission denied" {
                                    "permission denied"
                                } else {
                                    "no such file"
                                });
                            }
                        }
                    }
                }
                self.fids.insert(*newfid, cur);
                self.open_formats.remove(newfid);
                self.apply_fid_action(action);
                self.sync_fid(*newfid, vfs);
                Ok((wire::RWALK, Msg::Rwalk { wqid: qids }))
            }
            Msg::Topen { fid, mode } => {
                let qid = *self.fids.get(fid).ok_or("bad fid")?;
                let object = vfs.object_identity(*fid, &qid);
                let write = open_perms(*mode).contains(PermMask::WRITE);
                let pending =
                    self.pre_acquire_open_lease(*fid, &qid, object, *mode, now, vfs)?;
                if let Err(ename) = vfs.reserve_open(*fid, &qid, write) {
                    if let Some(pending) = &pending {
                        self.release_pending_lease(pending);
                    }
                    return Err(ename);
                }
                if let Err(ename) = vfs.open_fid(*fid, &qid, *mode, open_format) {
                    vfs.release_open_reservation(*fid, &qid);
                    if let Some(pending) = &pending {
                        self.release_pending_lease(pending);
                    }
                    return Err(ename);
                }
                vfs.release_open_reservation(*fid, &qid);
                self.open_formats.insert(*fid, open_format);
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                if let Some(pending) = pending {
                    self.record_lease(
                        *fid,
                        pending.object,
                        pending.lease_mode,
                        pending.generation,
                        self.client_id,
                    );
                }
                Ok((wire::ROPEN, Msg::Ropen { qid, iounit: self.msize }))
            }
            Msg::Tcreate { fid, name, perm, mode } => {
                let parent_qid = *self.fids.get(fid).ok_or("bad fid")?;
                validate_component(name)?;
                let parent_object = vfs.object_identity(*fid, &parent_qid);
                let key = CreateReservationKey {
                    dev: parent_object.dev,
                    devno: parent_object.devno,
                    parent_qid_path: parent_object.qid_path,
                    name: name.clone(),
                };
                let mut reservation = CreateReservation::acquire(key)?;
                if let Err(ename) = vfs.reserve_create(*fid, &parent_qid, name) {
                    reservation.release();
                    return Err(ename);
                }
                let new_qid = match vfs.create_fid(
                    *fid,
                    &parent_qid,
                    name,
                    *perm,
                    *mode,
                    open_format,
                ) {
                    Ok(qid) => qid,
                    Err(ename) => {
                        vfs.release_create_reservation(*fid, &parent_qid, name);
                        reservation.release();
                        return Err(ename);
                    }
                };
                let new_object = vfs.object_identity(*fid, &new_qid);
                let pending = match self.pre_acquire_create_lease(
                    *fid,
                    &new_qid,
                    new_object,
                    *mode,
                    &action,
                    now,
                    vfs,
                ) {
                    Ok(pending) => pending,
                    Err(ename) => {
                        let _ = vfs.rollback_create_fid(*fid, &parent_qid, name, &new_qid);
                        vfs.release_create_reservation(*fid, &parent_qid, name);
                        reservation.release();
                        return Err(ename);
                    }
                };
                match vfs.open_fid(*fid, &new_qid, *mode, open_format) {
                    Ok(()) => {}
                    Err(ename) => {
                        if let Some(pending) = &pending {
                            self.release_pending_lease(pending);
                        }
                        let _ = vfs.rollback_create_fid(*fid, &parent_qid, name, &new_qid);
                        vfs.release_create_reservation(*fid, &parent_qid, name);
                        reservation.release();
                        return Err(ename);
                    }
                }
                vfs.release_create_reservation(*fid, &parent_qid, name);
                reservation.release();
                vfs.commit_create_fid(*fid, &new_qid);
                self.fids.insert(*fid, new_qid);
                self.open_formats.insert(*fid, open_format);
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                if let Some(pending) = pending {
                    self.record_lease(
                        *fid,
                        pending.object,
                        pending.lease_mode,
                        pending.generation,
                        self.client_id,
                    );
                }
                Ok((wire::RCREATE, Msg::Rcreate { qid: new_qid, iounit: self.msize }))
            }
            Msg::Tread { fid, offset, count } => {
                let qid = *self.fids.get(fid).ok_or("bad fid")?;
                let want = (*count).min(self.msize);
                let format = self.open_formats.get(fid).copied().unwrap_or(open_format);
                let data = vfs.read_fid(*fid, &qid, *offset, want, format)?;
                if data.len() > want as usize {
                    return Err("read exceeds requested count");
                }
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                Ok((wire::RREAD, Msg::Rread { data }))
            }
            Msg::Twrite { fid, offset, data } => {
                let qid = *self.fids.get(fid).ok_or("bad fid")?;
                if let Some(fence) = lease_fence {
                    vfs.on_lease_fence_fid(*fid, &qid, fence);
                }
                let count = vfs.write_fid(*fid, &qid, *offset, data)?;
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                Ok((wire::RWRITE, Msg::Rwrite { count }))
            }
            Msg::Tstat { fid } => {
                let qid = *self.fids.get(fid).ok_or("bad fid")?;
                let stat = vfs.stat_fid(*fid, &qid)?;
                self.apply_fid_action(action);
                Ok((wire::RSTAT, Msg::Rstat { stat }))
            }
            Msg::Twstat { fid, stat } => {
                let qid = *self.fids.get(fid).ok_or("bad fid")?;
                let rename_info = match &action {
                    FidAction::Wstat {
                        old_path,
                        rename: Some((new_path, dest_scope)),
                        seq,
                        validated,
                        quota_id,
                        ..
                    } => Some((
                        old_path.clone(),
                        new_path.clone(),
                        *dest_scope,
                        *seq,
                        *validated,
                        *quota_id,
                    )),
                    _ => None,
                };
                if let Some((old_path, new_path, dest_scope, seq, validated, quota_id)) =
                    rename_info
                    && let Some(coordinator) = self.rename_coordinator.clone()
                {
                    let old_scope_id =
                        self.fid_meta.get(fid).map(|meta| meta.scope_id).unwrap_or(0);
                    let parent_scope_id = self.scope_for_path(path_parent(&new_path));
                    let request = RenameRequest {
                        client_id: self.client_id,
                        fid: *fid,
                        old_path: &old_path,
                        new_path: &new_path,
                        old_scope_id,
                        new_scope_id: dest_scope,
                        new_parent_scope_id: parent_scope_id,
                    };
                    let transaction = coordinator.prepare_rename(&request)?;
                    if let Err(ename) = vfs.wstat_fid(*fid, &qid, stat) {
                        transaction.abort();
                        return Err(ename);
                    }
                    let _ = (seq, validated, quota_id);
                    let updated = match self.apply_rename_metadata_inner(
                        &old_path,
                        &new_path,
                        path_parent(&new_path),
                        parent_scope_id,
                        false,
                    ) {
                        Ok(updated) => updated,
                        Err(ename) => {
                            transaction.abort();
                            return Err(ename);
                        }
                    };
                    // The renamed FID's cached authorization is cleared by
                    // apply_rename_metadata_inner; never restore the old
                    // source-scope permissions after a scope transition.
                    self.sync_fid_quiet(*fid, vfs);
                    transaction.commit()?;
                    self.note_state_change();
                    for updated_fid in updated {
                        self.notify_fid_metadata(updated_fid);
                    }
                    self.notify_fid_metadata(*fid);
                    return Ok((wire::RWSTAT, Msg::Rwstat));
                }
                vfs.wstat_fid(*fid, &qid, stat)?;
                self.apply_fid_action(action);
                self.sync_fid(*fid, vfs);
                Ok((wire::RWSTAT, Msg::Rwstat))
            }
            Msg::Tclunk { fid } => {
                let qid = self.fids.get(fid).copied().ok_or("bad fid")?;
                self.open_formats.remove(fid);
                self.fids.remove(fid);
                vfs.clunk_fid(*fid, &qid);
                self.retire_fid(*fid);
                Ok((wire::RCLUNK, Msg::Rclunk))
            }
            Msg::Tremove { fid } => {
                let qid = self.fids.get(fid).copied().ok_or("bad fid")?;
                self.open_formats.remove(fid);
                self.fids.remove(fid);
                let result = vfs.remove_fid(*fid, &qid);
                self.retire_fid(*fid);
                match result {
                    Ok(()) => Ok((wire::RREMOVE, Msg::Rremove)),
                    Err(ename) => Err(ename),
                }
            }
            _ => Err("unsupported"),
        }
    }

    fn abandon_remove_fid(&mut self, fid: u32, vfs: &mut dyn ExportVfs) {
        let qid = self.fids.remove(&fid);
        self.open_formats.remove(&fid);
        if let Some(qid) = qid {
            vfs.discard_fid(fid, &qid);
        }
        self.retire_fid(fid);
    }

    fn apply_fid_action(&mut self, action: FidAction) {
        match action {
            FidAction::None => {}
            FidAction::Attach { fid, path, scope_id } => {
                let Some(qid) = self.fids.get(&fid).copied() else { return };
                let meta = FidMeta {
                    path,
                    scope_id,
                    open_req_perms: PermMask::EMPTY,
                    validated_policy_seq: 0,
                    validated_perms: PermMask::EMPTY,
                    validated_quota_id: Some(QuotaProfileId::UNLIMITED),
                    opened: false,
                    open_mode: 0,
                    principal_uid: self.principal_uid,
                    verified_identity: self.verified_identity.clone(),
                    anonymous_child: self.anonymous_child,
                    owner_client_id: self.client_id,
                    qid,
                    object_id: ExportObjectId::from_qid(&qid),
                    volatility: VolatilityClass::Immutable,
                    lease_mode: 0,
                    lease_generation: 0,
                    handle: self.peek_handle(fid),
                    quota_fid_token: None,
            quota_domain_fid: None,
                };
                self.fid_meta.insert(fid, meta);
                self.note_state_change();
            }
            FidAction::Walk {
                fid,
                newfid,
                path,
                scope_id,
                open_req_perms,
                seq,
                perms,
                quota_id,
                principal_uid,
                verified_identity,
            } => {
                let Some(qid) = self.fids.get(&newfid).copied() else { return };
                let previous = if newfid == fid { self.fid_meta.get(&fid).cloned() } else { None };
                let mut opened = false;
                let (
                    handle,
                    owner_client_id,
                    lease_mode,
                    lease_generation,
                    principal,
                    verified,
                    previous_quota_token,
                    previous_domain_token,
                ) = match &previous {
                    Some(meta) => {
                        opened = meta.opened;
                        (
                            meta.handle,
                            meta.owner_client_id,
                            meta.lease_mode,
                            meta.lease_generation,
                            meta.principal_uid,
                            meta.verified_identity.clone(),
                            meta.quota_fid_token,
                            meta.quota_domain_fid,
                        )
                    }
                    None => (
                        self.peek_handle(newfid),
                        self.client_id,
                        0,
                        0,
                        principal_uid,
                        verified_identity,
                        None,
                        None,
                    ),
                };
                self.fid_meta.insert(
                    newfid,
                    FidMeta {
                        path,
                        scope_id,
                        open_req_perms,
                        validated_policy_seq: seq,
                        validated_perms: perms,
                        validated_quota_id: quota_id,
                        opened,
                        open_mode: 0,
                        principal_uid: principal,
                        verified_identity: verified,
                        anonymous_child: self.anonymous_child,
                        owner_client_id,
                        qid,
                        object_id: ExportObjectId::from_qid(&qid),
                        volatility: VolatilityClass::Immutable,
                        lease_mode,
                        lease_generation,
                        handle,
                        quota_fid_token: previous_quota_token,
                        quota_domain_fid: previous_domain_token,
                    },
                );
                self.note_state_change();
            }
            FidAction::Open { fid, mode, perms, seq, validated, quota_id } => {
                let Some(qid) = self.fids.get(&fid).copied() else { return };
                if let Some(meta) = self.fid_meta.get_mut(&fid) {
                    meta.qid = qid;
                    meta.object_id = ExportObjectId::from_qid(&qid);
                    meta.opened = true;
                    meta.open_mode = mode;
                    meta.open_req_perms = perms;
                    meta.validated_policy_seq = seq;
                    meta.validated_perms = validated;
                    meta.validated_quota_id = quota_id;
                }
                self.note_state_change();
            }
            FidAction::Create {
                fid,
                path,
                scope_id,
                mode,
                open_req_perms,
                seq,
                validated,
                quota_id,
                principal_uid,
                verified_identity,
            } => {
                let Some(qid) = self.fids.get(&fid).copied() else { return };
                let handle = self.peek_handle(fid);
                self.fid_meta.insert(
                    fid,
                    FidMeta {
                        path,
                        scope_id,
                        open_req_perms,
                        validated_policy_seq: seq,
                        validated_perms: validated,
                        validated_quota_id: quota_id,
                        opened: true,
                        open_mode: mode,
                        principal_uid,
                        verified_identity,
                        anonymous_child: self.anonymous_child,
                        owner_client_id: self.client_id,
                        qid,
                        object_id: ExportObjectId::from_qid(&qid),
                        volatility: VolatilityClass::Immutable,
                        lease_mode: 0,
                        lease_generation: 0,
                        handle,
                        quota_fid_token: None,
            quota_domain_fid: None,
                    },
                );
                self.note_state_change();
            }
            FidAction::Wstat { fid, old_path, rename, seq, validated, quota_id } => {
                let had_rename = rename.is_some();
                if let Some((new_path, dest_scope)) = rename {
                    let mut updates: Vec<(u32, Vec<u8>, u16)> = Vec::new();
                    for (other, meta) in &self.fid_meta {
                        if meta.path == old_path {
                            let scope = if *other == fid {
                                dest_scope
                            } else {
                                self.scope_for_path(&new_path)
                            };
                            updates.push((*other, new_path.clone(), scope));
                        } else if meta.path.starts_with(&old_path)
                            && meta.path.len() > old_path.len()
                            && meta.path[old_path.len()] == b'/'
                        {
                            let mut next = new_path.clone();
                            next.extend_from_slice(&meta.path[old_path.len()..]);
                            let scope = self.scope_for_path(&next);
                            updates.push((*other, next, scope));
                        }
                    }
                    let mut changed = Vec::with_capacity(updates.len());
                    for (other, path, scope_id) in updates {
                        if let Some(meta) = self.fid_meta.get_mut(&other) {
                            meta.path = path;
                            meta.scope_id = scope_id;
                            meta.validated_policy_seq = 0;
                            meta.validated_perms = PermMask::EMPTY;
                            meta.validated_quota_id = Some(QuotaProfileId::UNLIMITED);
                        }
                        changed.push(other);
                    }
                    for other in changed {
                        self.notify_fid_metadata(other);
                    }
                }
                if !had_rename
                    && let Some(meta) = self.fid_meta.get_mut(&fid)
                {
                    meta.validated_policy_seq = seq;
                    meta.validated_perms = validated;
                    meta.validated_quota_id = quota_id;
                }
                self.note_state_change();
                self.notify_fid_metadata(fid);
            }
            FidAction::Touch { fid, seq, validated, quota_id } => {
                if let Some(meta) = self.fid_meta.get_mut(&fid) {
                    meta.validated_policy_seq = seq;
                    meta.validated_perms = validated;
                    meta.validated_quota_id = quota_id;
                }
            }
            FidAction::Remove { fid } => self.retire_fid(fid),
        }
    }

    fn retire_fid(&mut self, fid: u32) {
        self.open_formats.remove(&fid);
        self.fids.remove(&fid);
        self.streams.close_fid(fid);
        let Some(meta) = self.fid_meta.remove(&fid) else {
            return;
        };
        let key = (meta.handle.shard_id, meta.handle.slot_idx);
        let next = if meta.handle.r#gen == u16::MAX { 1 } else { meta.handle.r#gen + 1 };
        self.fid_generations.insert(key, next);
        if let (Some(table), Some(token)) = (&self.quota_table, meta.quota_fid_token) {
            table.release_fid(token);
        }
        if let (Some(domain), Some(token)) = (&self.quota_domain, meta.quota_domain_fid) {
            let _ = domain.clunk_fid(token);
        }
        if meta.lease_mode != 0
            && let Some(lease) = &self.lease
        {
            let _ = lease.release_object(meta.object_id.to_lease_object(), meta.owner_client_id);
        }
        self.release_lease_meta(&meta);
        self.note_state_change();
        self.notify_fid_removed(fid);
    }

    fn sync_fid(&mut self, fid: u32, vfs: &dyn ExportVfs) {
        self.sync_fid_quiet(fid, vfs);
        self.notify_fid_metadata(fid);
    }

    fn record_lease(
        &mut self,
        fid: u32,
        object: ExportObjectId,
        mode: ReclaimLeaseMode,
        generation: u64,
        client_id: u32,
    ) {
        if let Some(meta) = self.fid_meta.get_mut(&fid) {
            meta.lease_mode = mode as u8;
            meta.lease_generation = generation;
            meta.object_id = object;
        }
        let lease = self.leases.entry(object).or_insert_with(|| SessionLease {
            generation,
            exclusive: None,
            sharers: ClientSet::new(),
            pins: BTreeMap::new(),
        });
        lease.generation = generation;
        match mode {
            ReclaimLeaseMode::None => {}
            ReclaimLeaseMode::SharedRead => {
                lease.sharers.insert(client_id);
                let pins = lease.pins.entry(client_id).or_insert(0);
                *pins = pins.saturating_add(1);
            }
            ReclaimLeaseMode::ExclusiveWrite => {
                lease.exclusive = Some(client_id);
                lease.sharers = ClientSet::new();
            }
        }
        self.note_state_change();
        self.notify_fid_metadata(fid);
    }

    fn release_lease_meta(&mut self, meta: &FidMeta) {
        if meta.lease_mode == 0 {
            return;
        }
        let Some(lease) = self.leases.get_mut(&meta.object_id) else { return };
        match meta.lease_mode {
            1 => {
                let remaining = lease
                    .pins
                    .get(&meta.owner_client_id)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(1);
                if remaining == 0 {
                    lease.pins.remove(&meta.owner_client_id);
                    lease.sharers.remove(meta.owner_client_id);
                } else {
                    lease.pins.insert(meta.owner_client_id, remaining);
                }
            }
            2 => {
                if lease.exclusive == Some(meta.owner_client_id) {
                    lease.exclusive = None;
                }
            }
            _ => {}
        }
    }

    fn reclaim_caller_ctx(&self) -> ReclaimCallerCtx {
        self.reclaim_caller.unwrap_or(ReclaimCallerCtx {
            src_client_id: self.client_id,
            dst_client_id: self.client_id,
            dst_node_id: [0u8; 16],
            principal_uid: self.principal_uid,
            src_cert_serial: 0,
            dst_cert_serial: 0,
        })
    }

    /// A plain, single-fid `Treclaim`: the connecting peer re-establishes
    /// one of its handles on a session that already holds the fid (the
    /// Noise transport was swapped by [`Self::adopt_transport`]).  The
    /// capability token is the peer's `done` token, issued on the fid's
    /// `Rattach`/`Rwalk` in `EXT_CAP_TOKEN`.
    fn handle_resume_attach(
        &mut self,
        message: &Msg,
        selector: [u8; 32],
        tag: u16,
        handle: [u8; 8],
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let Msg::Tattach { aname, .. } = message else {
            return Err(MntAuthError::Protocol);
        };
        if !aname.is_empty() {
            return self.seal_error(tag, handle, "bad attach aname", now);
        }
        let Some(scope) = self.certified.as_ref() else {
            return self.seal_error(tag, handle, "resume selector refused", now);
        };
        if let Err(ename) = self.check_certified_binding(scope) {
            return self.seal_error(tag, handle, ename, now);
        }
        if let Err(ename) = self.check_certified(message) {
            return self.seal_error(tag, handle, ename, now);
        }
        let binding = scope.binding.clone();
        let Some(adopter) = self.resume_adopter.clone() else {
            return self.seal_error(tag, handle, "resume selector refused", now);
        };
        let _ = vfs;
        match adopter.adopt_resume(self, &binding, selector, now) {
            Ok(resumed) => {
                let rotated = resumed.selector;
                if rotated == selector || rotated == self.cap_token || rotated == [0u8; 32] {
                    return self.seal_error(tag, handle, "resume selector invalid", now);
                }
                let qid = resumed.vfs.root_qid();
                let cap_token = self.cap_token;
                let reply = Msg::Rattach { qid };
                let mut exts =
                    reply_volatility_for(&reply, resumed.vfs.as_ref(), None, &cap_token, None);
                exts.resume_selector = Some(&rotated);
                let body = msg_body(&reply)?;
                self.resume_selector = Some(rotated);
                self.adopted_vfs = Some(resumed.vfs);
                let frame = self
                    .seal_lane_outbound(
                        MeshLane::Control,
                        wire::RATTACH,
                        tag,
                        handle,
                        &exts,
                        &body,
                        now,
                    )
                    .map_err(|_| MntAuthError::Protocol)?;
                Ok(frame)
            }
            Err(ename) => self.seal_error(tag, handle, ename, now),
        }
    }

    fn handle_plain_reclaim(
        &mut self,
        body: &[u8],
        tag: u16,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let old: [u8; 8] = body[..8].try_into().map_err(|_| MntAuthError::Protocol)?;
        let target_epoch = u16::from_le_bytes([body[8], body[9]]);
        let token: [u8; 32] = body[10..PLAIN_RECLAIM_LEN]
            .try_into()
            .map_err(|_| MntAuthError::Protocol)?;
        let (reply_handle, status) = plain_reclaim(&mut self.fid_meta, &self.cap_token, &old, &token, target_epoch);
        let mut reply = Vec::with_capacity(10);
        reply.extend_from_slice(&reply_handle);
        reply.extend_from_slice(&status.to_le_bytes());
        self.session
            .seal(wire::RRECLAIM, tag, [0u8; 8], &Exts::default(), &reply, now)
            .map_err(|_| MntAuthError::Protocol)
    }

    fn handle_live_swap(
        &mut self,
        body: &[u8],
        tag: u16,
        handle: [u8; 8],
        now: u64,
        handoff_key: &[u8; 32],
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let caller = self.reclaim_caller_ctx();
        let reply_body = {
            let mut store = SessionReclaimStore { session: self, caller };
            process_live_swap_batch(body, handoff_key, &mut store)
        };
        let frame = self
            .session
            .seal(wire::RRECLAIM, tag, handle, &Exts::default(), &reply_body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    /// Authoritative certified LIVE_SWAP batch application without the sealed
    /// wire wrapper.  The caller must present the exact canonical ticket and
    /// request body; every validation/duplicate/rollback rule is identical to
    /// the sealed path.  Used by the local production migration authority and
    /// by `handle_certified_live_swap`.
    pub fn apply_certified_migration_batch(
        &mut self,
        ticket: &r9_domstate::record::MigrationRecord,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        use r9_domstate::record::live_swap_request_fingerprint;
        if self.certified.is_none() {
            return Err("certified migration requires a certified export session");
        }
        ticket.validate_canonical().map_err(|_| "migration ticket malformed")?;
        let fingerprint = live_swap_request_fingerprint(body);
        if let Some((migration_id, stored_fingerprint, stored_reply)) =
            &self.migration_committed_live_swap
        {
            if *migration_id == ticket.migration_id {
                if *stored_fingerprint != fingerprint {
                    return Err("migration ticket request fingerprint mismatch");
                }
                return Ok(stored_reply.clone());
            }
        }
        let validated = self.validate_migration_ticket(ticket, body, now)?;
        let caller = self.reclaim_caller_ctx();
        let rollback = MigrationLocalRollback {
            fid_meta: self.fid_meta.clone(),
            fid_generations: self.fid_generations.clone(),
            leases: self.leases.clone(),
            open_formats: self.open_formats.clone(),
        };
        let handoff_key = self.reclaim_handoff_key;
        let reply_body = {
            let mut store = SessionReclaimStore { session: self, caller };
            process_certified_live_swap_batch(body, &handoff_key, &validated, &mut store)?
        };
        let reply_hdr = crate::migration_wire::RreclaimBatchHdr::decode(&reply_body)
            .map_err(|_| "malformed Rreclaim reply")?;
        if reply_hdr.status == crate::migration_wire::RECLAIM_STATUS_COMMITTED {
            self.migration_dst_client_id = Some(caller.dst_client_id);
            self.migration_rollback = Some(rollback);
            self.migration_committed_live_swap =
                Some((ticket.migration_id, fingerprint, reply_body.clone()));
            self.migration_lifecycle = MigrationLifecycle::Fenced;
        }
        Ok(reply_body)
    }

    fn handle_certified_live_swap(
        &mut self,
        body: &[u8],
        ticket_bytes: Option<&[u8; tlv::LEN_MIGRATION_TICKET]>,
        tag: u16,
        handle: [u8; 8],
        now: u64,
        _handoff_key: &[u8; 32],
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        use r9_domstate::record::MigrationRecord;
        let Some(ticket_raw) = ticket_bytes else {
            return Err(MntAuthError::Protocol);
        };
        let ticket = MigrationRecord::decode(ticket_raw).map_err(|_| MntAuthError::Protocol)?;
        let reply_body = self
            .apply_certified_migration_batch(&ticket, body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        let frame = self
            .session
            .seal(wire::RRECLAIM, tag, handle, &Exts::default(), &reply_body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    /// Serve one `Tstream` request (RFC §6.3.2): open, data, credit, fin.
    #[allow(clippy::too_many_arguments)]
    fn handle_stream(
        &mut self,
        message: &Msg,
        exts: &Exts<'_>,
        tag: u16,
        header_handle: [u8; 8],
        soft_mount: bool,
        precharged: Option<ChargeReceipt>,
        operation_id: Option<OperationId>,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let Msg::Tstream { fid_handle, stream_id, flags, offset, count, data, .. } = message else {
            return Err(MntAuthError::Protocol);
        };
        self.check_certified(message).map_err(|_| MntAuthError::Protocol)?;
        if let Err(ename) = self.validate_operation_message(message, operation_id) {
            return self.stream_error(tag, ename, now);
        }
        vfs.set_request_deadline(exts.deadline, now);
        let mut stream_meta: Option<FidMeta> = None;
        let mut stream_fid: Option<u32> = None;
        let qid = if header_handle == [0; 8] && self.fids.is_empty() && self.rbac.is_none() {
            // The unmounted test seam names the qid directly.
            Qid { path: u64::from_le_bytes(*fid_handle), vers: 0, typ: 0 }
        } else {
            let Some(fid) = StatefulHandle::from_wire(fid_handle)
                .ok()
                .filter(|_| *fid_handle == header_handle)
                .and_then(|handle| meta_fid(&self.fid_meta, handle))
            else {
                return self.stream_error(tag, "bad stream handle", now);
            };
            let meta = match self.checked_fid(fid) {
                Ok(meta) => meta,
                Err(ename) => {
                    self.session.disable_lz4_bulk();
                    return self.stream_error(tag, ename, now);
                }
            };
            let open_read = flags & msg::STREAM_OPEN_READ != 0;
            let open_write = flags & msg::STREAM_OPEN_WRITE != 0;
            let data_flag = flags & msg::STREAM_DATA != 0;
            let write_data = data_flag && !data.is_empty();
            let read_data = data_flag && data.is_empty();
            let needs_read = open_read || read_data;
            let needs_write = open_write || write_data;
            let mut denial = false;
            if needs_read && meta.opened && !meta.open_req_perms.contains(PermMask::READ) {
                denial = true;
            }
            if needs_write && meta.opened && !meta.open_req_perms.contains(PermMask::WRITE) {
                denial = true;
            }
            if !denial && needs_read
                && self
                    .check_fid_perm(&meta, PermMask::READ.union(PermMask::STREAM))
                    .is_err()
            {
                denial = true;
            }
            if !denial && needs_write
                && self
                    .check_fid_perm(&meta, PermMask::WRITE.union(PermMask::STREAM))
                    .is_err()
            {
                denial = true;
            }
            if !denial && !needs_read && !needs_write {
                let required = if meta.opened
                    && meta.open_req_perms.contains(PermMask::READ)
                    && meta.open_req_perms.contains(PermMask::WRITE)
                {
                    PermMask::READ
                        .union(PermMask::WRITE)
                        .union(PermMask::STREAM)
                } else if meta.opened && meta.open_req_perms.contains(PermMask::WRITE) {
                    PermMask::WRITE.union(PermMask::STREAM)
                } else {
                    PermMask::READ.union(PermMask::STREAM)
                };
                if self.check_fid_perm(&meta, required).is_err() {
                    denial = true;
                }
            }
            if denial {
                return self.stream_error(tag, "permission denied", now);
            }
            let qid = meta.qid;
            stream_meta = Some(meta);
            stream_fid = Some(fid);
            qid
        };
        if self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0
            && flags & msg::STREAM_DATA != 0
            && !data.is_empty()
        {
            let Some(meta) = &stream_meta else {
                return self.stream_error(tag, "lease fence required", now);
            };
            let Some(fence) = exts.lease_fence else {
                return self.stream_error(tag, "lease fence required", now);
            };
            if let Err(ename) = self.validate_fence_meta(meta, fence, true) {
                return self.stream_error(tag, ename, now);
            }
            if let Some(fid) = stream_fid {
                vfs.on_lease_fence_fid(fid, &qid, fence);
            }
        }
        let volatile = match stream_fid {
            Some(fid) => vfs.volatility_fid(fid, &qid),
            None => vfs.volatility(&qid),
        } == VolatilityClass::Volatile;
        if volatile && exts.bulk_layout.is_some() {
            return Err(MntAuthError::Protocol);
        }
        let stream_mutating = flags & msg::STREAM_DATA != 0 && !data.is_empty();
        let prepared: Option<PreparedOperation> = if stream_mutating
            && let Some(op_id) = operation_id
            && self.operation_ids_active()
        {
            let object = match (&stream_meta, stream_fid) {
                (Some(meta), Some(_)) => meta.object_id,
                _ => ExportObjectId::from_qid(&qid),
            };
            let format = stream_fid
                .and_then(|fid| self.open_formats.get(&fid).copied())
                .unwrap_or(OpenFormat::Ascii);
            match self.prepare_stream_operation(
                message,
                *fid_handle,
                stream_fid,
                qid,
                object,
                format,
                op_id,
            ) {
                Ok(prepared) => Some(prepared),
                Err(ename) => return self.stream_error(tag, ename, now),
            }
        } else {
            None
        };
        if let Some(prep) = &prepared {
            match self
                .operation_journal
                .lookup(&prep.key, prep.header.request_fingerprint)
            {
                Ok(crate::operation_journal::OperationLookup::Completed(semantic)) => {
                    return self.replay_stream_reply(tag, *stream_id, &semantic, now);
                }
                Ok(crate::operation_journal::OperationLookup::InFlight) => {
                    match self.resolve_unresolved_operation(prep, vfs) {
                        Ok(Some(semantic)) => {
                            return self.replay_stream_reply(tag, *stream_id, &semantic, now);
                        }
                        Ok(None) => {}
                        Err(ename) => return self.stream_error(tag, ename, now),
                    }
                }
                Ok(crate::operation_journal::OperationLookup::None) => {}
                Err(ename) => return self.stream_error(tag, ename, now),
            }
        }
        let mut quota_charge: Option<ChargeReceipt> = precharged;
        let quota_now_ns = Self::quota_now_ns(now);
        if let Some(meta) = &stream_meta {
            match self.quota_meta_eval(meta) {
                Ok(Some((identity, quota_id, profile, policy_seq))) => {
                    let ceiling = if profile.sustained_bps == 0 || profile.burst_bytes == 0 {
                        0
                    } else {
                        profile
                            .burst_bytes
                            .min(r9_rbac::quota::MAX_EXT_CREDIT_WIRE)
                            .min(self.streams.base_ceiling())
                    };
                    self.streams.set_ceiling(ceiling);
                    if quota_charge.is_none() {
                        let kind = if *flags & msg::STREAM_DATA != 0 {
                            RequestKind::Data {
                                bytes: if !data.is_empty() {
                                    data.len().min(u32::MAX as usize) as u32
                                } else {
                                    *count
                                },
                                is_bulk_stream_open: false,
                            }
                        } else if *flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE) != 0 {
                            RequestKind::Data { bytes: 0, is_bulk_stream_open: true }
                        } else {
                            RequestKind::ExemptControl
                        };
                        if !matches!(kind, RequestKind::ExemptControl) {
                            let Some(table) = &self.quota_table else {
                                return self.stream_error(tag, "quota table unavailable", now);
                            };
                            let scales = self.quota_scales_now();
                            match table.charge_request(
                                &identity,
                                &profile,
                                quota_id,
                                &scales,
                                kind,
                                quota_now_ns,
                                now,
                                soft_mount,
                                exts.deadline,
                            ) {
                                QuotaVerdict::Allow { receipt } => {
                                    match self.attach_domain_receipt(
                                        &identity, &profile, kind, receipt, now,
                                    ) {
                                        Ok(receipt) => quota_charge = Some(receipt),
                                        Err(reason) => {
                                            table.rollback_charge(receipt, quota_now_ns);
                                            return self.stream_error(
                                                tag,
                                                quota_reason_ename(reason),
                                                now,
                                            );
                                        }
                                    }
                                }
                                QuotaVerdict::Pace { receipt, wait_ns } => {
                                    let congestion = receipt.byte_delta_ns() == 0
                                        && receipt.iops_delta_ns() == 0
                                        && receipt.charged_bytes() == 0
                                        && scales.heavy_congestion;
                                    let receipt = if congestion {
                                        receipt
                                    } else {
                                        match self.attach_domain_receipt(
                                            &identity, &profile, kind, receipt, now,
                                        ) {
                                            Ok(receipt) => receipt,
                                            Err(reason) => {
                                                table.rollback_charge(receipt, quota_now_ns);
                                                return self.stream_error(
                                                    tag,
                                                    quota_reason_ename(reason),
                                                    now,
                                                );
                                            }
                                        }
                                    };
                                    let entry = DeferredRequest {
                                        tag,
                                        handle: header_handle,
                                        fid: stream_fid,
                                        message: message.clone(),
                                        request_format: OpenFormat::Ascii,
                                        read_volatile: false,
                                        bulk_read: false,
                                        lease_fence: exts.lease_fence,
                                        receipt,
                                        due_ns: quota_now_ns.saturating_add(wait_ns),
                                        deadline_ns: exts
                                            .deadline
                                            .map(|deadline| quota_now_ns.saturating_add(deadline)),
                                        policy_seq,
                                        stream_bulk_layout: exts.bulk_layout,
                                        congestion,
                                        operation_id: exts.operation_id.copied(),
                                    };
                                    if !self.defer_request(entry) {
                                        self.rollback_receipt(receipt, quota_now_ns);
                                        return self.stream_error(
                                            tag,
                                            "quota deferred table full",
                                            now,
                                        );
                                    }
                                    return Ok(Vec::new());
                                }
                                QuotaVerdict::Reject { reason } => {
                                    return self
                                        .stream_error(tag, quota_reason_ename(reason), now);
                                }
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(ename) => return self.stream_error(tag, ename, now),
            }
        }
        let mut stream_active_operation = false;
        let mut stream_intent_token = [0u8; 16];
        if let Some(prep) = &prepared {
            if vfs.mutation_support() != MutationSupport::Idempotent {
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return self.stream_error(tag, ERR_UNSUPPORTED, now);
            }
            match self.operation_journal.begin(
                &mut *self.operation_io,
                prep.header,
                prep.opcode,
                prep.object,
                prep.reservation_id,
                b"",
                &prep.canonical,
                prep.reply_budget,
            ) {
                Ok(BeginResult::Execute { backend_token, .. }) => {
                    stream_intent_token = backend_token;
                    let ctx = BackendOperation {
                        key: prep.key,
                        backend_token,
                        opcode: prep.opcode,
                        canonical_operation: &prep.canonical,
                    };
                    if let Err(ename) = vfs.begin_operation(&ctx) {
                        self.operation_journal.remove_unresolved(&prep.key);
                        if let Some(receipt) = quota_charge {
                            self.rollback_receipt(receipt, quota_now_ns);
                        }
                        return self.stream_error(tag, ename, now);
                    }
                    stream_active_operation = true;
                }
                Ok(BeginResult::Completed(semantic)) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return self.replay_stream_reply(tag, *stream_id, &semantic, now);
                }
                Ok(BeginResult::InFlight) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return self.stream_error(tag, ERR_CONFLICT, now);
                }
                Err(ename) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return self.stream_error(tag, ename, now);
                }
            }
        }
        let stream_result = match (stream_fid, stream_meta.as_ref()) {
            (Some(fid), Some(meta)) => {
                let object = meta.object_id;
                let format =
                    self.open_formats.get(&fid).copied().unwrap_or(OpenFormat::Ascii);
                self.streams.serve_fid(message, fid, qid, object, format, vfs)
            }
            _ => self.streams.serve(message, qid, vfs),
        };
        match stream_result {
            Ok(reply) => {
                if stream_active_operation && let Some(prep) = &prepared {
                    let semantic_reply = Msg::Rstream {
                        stream_id: *stream_id,
                        chunk_seq: reply.committed,
                        data: reply.data.clone(),
                    };
                    let body = match msg_body(&semantic_reply) {
                        Ok(body) => body,
                        Err(_) => {
                            return self.stream_error(tag, "invalid reply", now);
                        }
                    };
                    let ctx = BackendOperation {
                        key: prep.key,
                        backend_token: stream_intent_token,
                        opcode: prep.opcode,
                        canonical_operation: &prep.canonical,
                    };
                    if vfs.finish_operation(&ctx, wire::RSTREAM, &body).is_err() {
                        self.operation_journal.fence_local(&prep.key);
                        return self.stream_error(tag, "operation journal: session fenced", now);
                    }
                    let semantic = encode_semantic_reply(wire::RSTREAM, &body);
                    let actual = if data.is_empty() {
                        reply.data.len() as u64
                    } else {
                        reply.committed.saturating_sub(*offset)
                    };
                    if self
                        .operation_journal
                        .complete(
                            &mut *self.operation_io,
                            &prep.key,
                            actual,
                            1,
                            0,
                            &semantic,
                        )
                        .is_err()
                    {
                        return self.stream_error(tag, "operation journal: session fenced", now);
                    }
                }
                let manifest = if *flags & msg::STREAM_DATA != 0
                    && data.is_empty()
                    && !reply.data.is_empty()
                {
                    match response_manifest(
                        vfs,
                        self.session.features(),
                        &qid,
                        *offset,
                        *count,
                        &reply.data,
                    ) {
                        Ok(manifest) => manifest,
                        Err(_) => {
                            if let Some(receipt) = quota_charge {
                                self.rollback_receipt(receipt, quota_now_ns);
                            }
                            return self.stream_error(tag, "invalid page manifest", now);
                        }
                    }
                } else {
                    None
                };
                let actual = if *flags & msg::STREAM_DATA != 0 {
                    if data.is_empty() {
                        reply.data.len() as u32
                    } else {
                        reply.committed.saturating_sub(*offset) as u32
                    }
                } else {
                    0
                };
                let frames = match self.stream_reply(tag, *stream_id, reply, volatile, manifest, now) {
                    Ok(frames) => frames,
                    Err(err) => {
                        if let Some(receipt) = quota_charge {
                            self.rollback_receipt(receipt, quota_now_ns);
                        }
                        return Err(err);
                    }
                };
                if let Some(receipt) = quota_charge {
                    self.settle_receipt(receipt, Some(actual), None, None, quota_now_ns);
                }
                Ok(frames)
            }
            Err(ename) => {
                if stream_active_operation
                    && let Some(prep) = &prepared
                {
                    self.operation_journal.remove_unresolved(&prep.key);
                }
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                self.stream_error(tag, ename, now)
            }
        }
    }

    fn stream_reply(
        &mut self,
        tag: u16,
        stream_id: u32,
        reply: StreamReply,
        volatile: bool,
        manifest: Option<PageManifest>,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let credit = reply.credit;
        let reply = Msg::Rstream {
            stream_id,
            chunk_seq: reply.committed,
            data: reply.data,
        };
        let body = msg_body(&reply)?;
        let exts = Exts {
            stream_prio: Some((2u32 << 30) | credit),
            qid_volatility: volatile.then_some(QidVolatility {
                class: VolatilityClass::Volatile.as_byte(),
                lease_gen: 0,
                granted_mode: 0,
            }),
            page_manifest: manifest,
            ..Exts::default()
        };
        let frame = self
            .seal_lane_outbound(MeshLane::BulkPage, wire::RSTREAM, tag, [0u8; 8], &exts, &body, now)?;
        Ok(alloc::vec![frame])
    }

    fn stream_error(
        &mut self,
        tag: u16,
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        let frame = self
            .seal_lane_outbound(MeshLane::BulkPage, wire::RERROR, tag, [0u8; 8], &Exts::default(), &body, now)?;
        Ok(alloc::vec![frame])
    }

    /// Interpret one prefix-atomic `Tcompound` script (RFC §6.3.1).
    ///
    /// `op_stream` is a sequence of complete standard 9P request frames
    /// (`size[4] type[1] tag[2] body`) and `result_stream` is the matching
    /// sequence of complete reply frames.  The server's `CURRENT_FID`
    /// register is the `FID_CURRENT` key in the session's fid map; a
    /// handle-producing op whose `newfid` is `FID_CURRENT` updates it.
    pub fn handle_compound(
        &mut self,
        num_ops: u16,
        op_stream: &[u8],
        vfs: &mut dyn ExportVfs,
    ) -> (u16, u16, Vec<u8>) {
        let outcome = self.handle_compound_at(
            num_ops,
            op_stream,
            vfs,
            0,
            OpenFormat::Ascii,
            None,
            None,
        );
        (outcome.num_completed, outcome.status, outcome.result_stream)
    }

    /// `lease_fence` is the `EXT_LEASE_FENCE` of the compound's own frame: the
    /// inner frames are plain, so the one write a script may hold carries its
    /// fence there, and is refused without one on a fenced-write session.
    fn handle_compound_at(
        &mut self,
        num_ops: u16,
        op_stream: &[u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        open_format: OpenFormat,
        lease_fence: Option<LeaseFence>,
        operation_id: Option<OperationId>,
    ) -> CompoundOutcome {
        let fail = |completed: u16, status: u16, results: Vec<u8>| CompoundOutcome {
            num_completed: completed,
            status,
            result_stream: results,
            reply_fid: None,
            volatile: None,
            error: None,
        };
        if num_ops as usize > MAX_COMPOUND_OPS {
            return fail(0, COMPOUND_EINVAL, Vec::new());
        }
        let mut ops = Vec::new();
        let mut rest = op_stream;
        while !rest.is_empty() {
            if rest.len() < 7 {
                return fail(0, COMPOUND_EINVAL, Vec::new());
            }
            let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if size < 7 || size > rest.len() {
                return fail(0, COMPOUND_EINVAL, Vec::new());
            }
            let typ = rest[4];
            let tag = u16::from_le_bytes([rest[5], rest[6]]);
            let body = &rest[7..size];
            let Ok(message) = msg::decode_body(typ, body) else {
                return fail(0, COMPOUND_EINVAL, Vec::new());
            };
            ops.push((tag, message));
            rest = &rest[size..];
        }
        if ops.len() != num_ops as usize {
            return fail(0, COMPOUND_EINVAL, Vec::new());
        }
        // Prefix-atomic shape: (Twalk|Tstat)*, at most one mutator, then
        // (Tread|Tclunk) on FID_CURRENT.  The whole script is rejected before
        // any side effect when the shape is wrong.  Create+Write in one
        // compound is two mutators and is refused here.
        let mut seen_mutator = false;
        let mut trailing = false;
        for (_, message) in &ops {
            let is_prefix = matches!(message, Msg::Twalk { .. } | Msg::Tstat { .. });
            let is_mutator = matches!(
                message,
                Msg::Topen { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tremove { .. }
                    | Msg::Twstat { .. }
            );
            let is_trailing = matches!(
                message,
                Msg::Tread { fid, .. } | Msg::Tclunk { fid }
                    if *fid == crate::chan::FID_CURRENT
            );
            if !is_prefix && !is_mutator && !is_trailing {
                return fail(0, COMPOUND_EINVAL, Vec::new());
            }
            if is_trailing {
                trailing = true;
                continue;
            }
            if trailing {
                return fail(0, COMPOUND_EINVAL, Vec::new());
            }
            if is_mutator {
                if seen_mutator {
                    return fail(0, COMPOUND_EINVAL, Vec::new());
                }
                seen_mutator = true;
            } else if seen_mutator {
                // A prefix op after the mutator breaks the prefix shape.
                return fail(0, COMPOUND_EINVAL, Vec::new());
            }
        }
        if self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0
            && lease_fence.is_none()
            && ops.iter().any(|(_, op)| matches!(op, Msg::Twrite { .. }))
        {
            // A script that writes is stillborn without its fence: refuse it
            // here, before the prefix has changed any fid.
            return fail(0, COMPOUND_EINVAL, Vec::new());
        }
        if self.certified.is_some() && self.check_certified_current().is_err() {
            return fail(0, COMPOUND_EIO, Vec::new());
        }
        let quota_now_ns = Self::quota_now_ns(now);
        let mut compound_prep: Option<(OperationKey, OperationHeader, [u8; 16], Vec<u8>)> = None;
        if let Some(op_id) = operation_id
            && self.operation_ids_active()
        {
            if vfs.mutation_support() != MutationSupport::Idempotent {
                return compound_error(ERR_UNSUPPORTED);
            }
            let canonical = canonical_compound(
                &self.export_id,
                &self.logical_session_id,
                op_stream,
                [0u8; 4],
            );
            let request_fingerprint = fingerprint(wire::TCOMPOUND, &canonical);
            let key = OperationKey {
                export_id: self.export_id,
                logical_session_id: self.logical_session_id,
                operation_id: op_id,
            };
            let header = OperationHeader {
                kind: 1,
                export_id: self.export_id,
                logical_session_id: self.logical_session_id,
                operation_id: op_id,
                session_version: self.session_version.max(1),
                request_fingerprint,
            };
            match self.operation_journal.lookup(&key, request_fingerprint) {
                Ok(crate::operation_journal::OperationLookup::Completed(semantic)) => {
                    return decode_replayed_compound(&semantic);
                }
                Ok(crate::operation_journal::OperationLookup::InFlight) => {
                    match vfs.reconcile_operation(&key) {
                        ReconcileOutcome::NotApplied => {
                            self.operation_journal.remove_unresolved(&key);
                        }
                        ReconcileOutcome::Applied(reply) => {
                            match self.operation_journal.reconcile_unresolved(
                                &mut *self.operation_io,
                                &key,
                                &ReconcileOutcome::Applied(reply.clone()),
                            ) {
                                Ok(_) => return decode_replayed_compound(&reply),
                                Err(_) => {
                                    return compound_error("operation journal: session fenced");
                                }
                            }
                        }
                        ReconcileOutcome::RetryLater => {
                            self.operation_journal.fence_local(&key);
                            return compound_error("operation journal: session fenced");
                        }
                    }
                }
                Ok(crate::operation_journal::OperationLookup::None) => {}
                Err(ename) => return compound_error(ename),
            }
            let mut rh = Blake3::new();
            rh.update(b"r9 operation quota reservation\0");
            rh.update(&self.export_id);
            rh.update(&self.logical_session_id);
            rh.update(&op_id);
            let rdig = rh.finalize();
            let mut reservation_id = [0u8; 16];
            reservation_id.copy_from_slice(&rdig[..16]);
            if reservation_id == [0u8; 16] {
                reservation_id[0] = 1;
            }
            compound_prep = Some((key, header, reservation_id, canonical));
        }
        let saved_fids = self.fids.clone();
        let saved_meta = self.fid_meta.clone();
        let saved_formats = self.open_formats.clone();
        // Simulate the implicit FID_CURRENT cleanup without touching the
        // backend or hooks; restore the saved state after preflight so a
        // quota refusal leaves FID_CURRENT untouched.
        self.fids.remove(&crate::chan::FID_CURRENT);
        self.fid_meta.remove(&crate::chan::FID_CURRENT);
        self.open_formats.remove(&crate::chan::FID_CURRENT);
        let mut actions: Vec<Option<FidAction>> = Vec::with_capacity(ops.len());
        let mut receipts: Vec<Option<ChargeReceipt>> = Vec::with_capacity(ops.len());
        let mut quota_refused = false;
        let mut preflight_stopped = false;
        for (_, message) in &ops {
            if preflight_stopped {
                actions.push(None);
                receipts.push(None);
                continue;
            }
            let action = match self.rbac_action(message) {
                Ok(action) => action,
                Err(_) => {
                    preflight_stopped = true;
                    actions.push(None);
                    receipts.push(None);
                    continue;
                }
            };
            let receipt = match self.quota_admit(message, now, false, None) {
                QuotaAdmission::None => None,
                QuotaAdmission::Allowed { receipt } => Some(receipt),
                QuotaAdmission::Paced { receipt, now_ns, .. } => {
                    self.rollback_receipt(receipt, now_ns);
                    quota_refused = true;
                    break;
                }
                QuotaAdmission::Rejected(_) => {
                    quota_refused = true;
                    break;
                }
            };
            receipts.push(receipt);
            self.simulate_compound_action(&action);
            actions.push(Some(action));
        }
        self.fids = saved_fids;
        self.fid_meta = saved_meta;
        self.open_formats = saved_formats;
        if quota_refused {
            for receipt in receipts.into_iter().flatten() {
                self.rollback_receipt(receipt, quota_now_ns);
            }
            return fail(0, COMPOUND_EQUOTA, Vec::new());
        }

        let mut compound_operation: Option<(OperationKey, OperationHeader, [u8; 16], [u8; 16], Vec<u8>)> = None;
        if let Some((key, header, reservation_id, canonical)) = compound_prep {
            let reply_budget = (self.msize as usize).saturating_add(4096).min(16 * 1024 * 1024);
            match self.operation_journal.begin(
                &mut *self.operation_io,
                header,
                wire::TCOMPOUND as u16,
                (0, 0, 0),
                reservation_id,
                b"",
                &canonical,
                reply_budget,
            ) {
                Ok(BeginResult::Execute { backend_token, .. }) => {
                    let ctx = BackendOperation {
                        key,
                        backend_token,
                        opcode: wire::TCOMPOUND as u16,
                        canonical_operation: &canonical,
                    };
                    if vfs.begin_operation(&ctx).is_err() {
                        self.operation_journal.remove_unresolved(&key);
                        for receipt in receipts.into_iter().flatten() {
                            self.rollback_receipt(receipt, quota_now_ns);
                        }
                        return compound_error(ERR_UNSUPPORTED);
                    }
                    compound_operation = Some((key, header, reservation_id, backend_token, canonical));
                }
                Ok(BeginResult::Completed(semantic)) => {
                    for receipt in receipts.into_iter().flatten() {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return decode_replayed_compound(&semantic);
                }
                Ok(BeginResult::InFlight) => {
                    for receipt in receipts.into_iter().flatten() {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return compound_error(ERR_CONFLICT);
                }
                Err(ename) => {
                    for receipt in receipts.into_iter().flatten() {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return compound_error(ename);
                }
            }
        }

        self.clunk_current(vfs);
        let outcome = self.execute_compound_plan(
            ops,
            actions,
            receipts,
            vfs,
            now,
            open_format,
            lease_fence,
        );
        if let Some((key, _header, _reservation, backend_token, canonical)) = compound_operation {
            let reply = Msg::Rcompound {
                num_completed: outcome.num_completed,
                status: outcome.status,
                result_stream: outcome.result_stream.clone(),
            };
            let body = match msg_body(&reply) {
                Ok(body) => body,
                Err(_) => {
                    self.operation_journal.fence_local(&key);
                    return fail(0, COMPOUND_EIO, Vec::new());
                }
            };
            let ctx = BackendOperation {
                key,
                backend_token,
                opcode: wire::TCOMPOUND as u16,
                canonical_operation: &canonical,
            };
            if vfs.finish_operation(&ctx, wire::RCOMPOUND, &body).is_err() {
                self.operation_journal.fence_local(&key);
                return fail(0, COMPOUND_EIO, Vec::new());
            }
            let semantic = encode_semantic_reply(wire::RCOMPOUND, &body);
            if self
                .operation_journal
                .complete(
                    &mut *self.operation_io,
                    &key,
                    outcome.result_stream.len() as u64,
                    u64::from(outcome.num_completed),
                    0,
                    &semantic,
                )
                .is_err()
            {
                return fail(0, COMPOUND_EIO, Vec::new());
            }
        }
        outcome
    }

    fn simulate_compound_action(&mut self, action: &FidAction) {
        match action {
            FidAction::Attach { fid, path, scope_id } => {
                let qid = Qid { path: 1, vers: 0, typ: 0 };
                self.fids.entry(*fid).or_insert(qid);
                self.fid_meta.insert(
                    *fid,
                    FidMeta {
                        path: path.clone(),
                        scope_id: *scope_id,
                        open_req_perms: PermMask::EMPTY,
                        validated_policy_seq: 0,
                        validated_perms: PermMask::EMPTY,
                        validated_quota_id: Some(QuotaProfileId::UNLIMITED),
                        opened: false,
                        open_mode: 0,
                        principal_uid: self.principal_uid,
                        verified_identity: self.verified_identity.clone(),
                        anonymous_child: self.anonymous_child,
                        owner_client_id: self.client_id,
                        qid,
                        object_id: ExportObjectId::from_qid(&qid),
                        volatility: VolatilityClass::Immutable,
                        lease_mode: 0,
                        lease_generation: 0,
                        handle: self.peek_handle(*fid),
                        quota_fid_token: None,
                        quota_domain_fid: None,
                    },
                );
            }
            FidAction::Walk {
                fid,
                newfid,
                path,
                scope_id,
                open_req_perms,
                seq,
                perms,
                quota_id,
                principal_uid,
                verified_identity,
            } => {
                let base_qid = self.fids.get(fid).copied().unwrap_or(Qid { path: 1, vers: 0, typ: 0 });
                self.fids.insert(*newfid, base_qid);
                self.fid_meta.insert(
                    *newfid,
                    FidMeta {
                        path: path.clone(),
                        scope_id: *scope_id,
                        open_req_perms: *open_req_perms,
                        validated_policy_seq: *seq,
                        validated_perms: *perms,
                        validated_quota_id: *quota_id,
                        opened: false,
                        open_mode: 0,
                        principal_uid: *principal_uid,
                        verified_identity: verified_identity.clone(),
                        anonymous_child: self.anonymous_child,
                        owner_client_id: self.client_id,
                        qid: base_qid,
                        object_id: ExportObjectId::from_qid(&base_qid),
                        volatility: VolatilityClass::Immutable,
                        lease_mode: 0,
                        lease_generation: 0,
                        handle: self.peek_handle(*newfid),
                        quota_fid_token: None,
                        quota_domain_fid: None,
                    },
                );
            }
            FidAction::Open { fid, mode, perms, seq, validated, quota_id } => {
                if let Some(meta) = self.fid_meta.get_mut(fid) {
                    meta.opened = true;
                    meta.open_mode = *mode;
                    meta.open_req_perms = *perms;
                    meta.validated_policy_seq = *seq;
                    meta.validated_perms = *validated;
                    meta.validated_quota_id = *quota_id;
                }
            }
            FidAction::Create {
                fid,
                path,
                scope_id,
                mode,
                open_req_perms,
                seq,
                validated,
                quota_id,
                principal_uid,
                verified_identity,
            } => {
                let qid = self.fids.get(fid).copied().unwrap_or(Qid { path: 1, vers: 0, typ: 0 });
                self.fid_meta.insert(
                    *fid,
                    FidMeta {
                        path: path.clone(),
                        scope_id: *scope_id,
                        open_req_perms: *open_req_perms,
                        validated_policy_seq: *seq,
                        validated_perms: *validated,
                        validated_quota_id: *quota_id,
                        opened: true,
                        open_mode: *mode,
                        principal_uid: *principal_uid,
                        verified_identity: verified_identity.clone(),
                        anonymous_child: self.anonymous_child,
                        owner_client_id: self.client_id,
                        qid,
                        object_id: ExportObjectId::from_qid(&qid),
                        volatility: VolatilityClass::Immutable,
                        lease_mode: 0,
                        lease_generation: 0,
                        handle: self.peek_handle(*fid),
                        quota_fid_token: None,
                        quota_domain_fid: None,
                    },
                );
            }
            FidAction::Touch { fid, seq, validated, quota_id } => {
                if let Some(meta) = self.fid_meta.get_mut(fid) {
                    meta.validated_policy_seq = *seq;
                    meta.validated_perms = *validated;
                    meta.validated_quota_id = *quota_id;
                }
            }
            FidAction::Wstat { fid, old_path, rename, seq, validated, quota_id } => {
                if let Some(meta) = self.fid_meta.get_mut(fid) {
                    let _ = old_path;
                    if let Some((new_path, dest_scope)) = rename {
                        meta.path = new_path.clone();
                        meta.scope_id = *dest_scope;
                    }
                    meta.validated_policy_seq = *seq;
                    meta.validated_perms = *validated;
                    meta.validated_quota_id = *quota_id;
                }
            }
            FidAction::Remove { fid } => {
                self.fids.remove(fid);
                self.fid_meta.remove(fid);
                self.open_formats.remove(fid);
            }
            FidAction::None => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_compound_plan(
        &mut self,
        ops: Vec<(u16, Msg)>,
        mut actions: Vec<Option<FidAction>>,
        mut receipts: Vec<Option<ChargeReceipt>>,
        vfs: &mut dyn ExportVfs,
        now: u64,
        open_format: OpenFormat,
        lease_fence: Option<LeaseFence>,
    ) -> CompoundOutcome {
        let fail = |completed: u16, status: u16, results: Vec<u8>| CompoundOutcome {
            num_completed: completed,
            status,
            result_stream: results,
            reply_fid: None,
            volatile: None,
            error: None,
        };
        let mut results = Vec::new();
        let mut completed = 0u16;
        let mut reply_fid: Option<u32> = None;
        let mut volatile: Option<QidVolatility> = None;
        let quota_now_ns = Self::quota_now_ns(now);
        for (idx, (tag, message)) in ops.into_iter().enumerate() {
            if let Msg::Tread { fid, .. } = &message {
                if let Some(qid) = self.fids.get(fid).copied() {
                    let class = match self.fid_meta.get(fid) {
                        Some(_) => vfs.volatility_fid(*fid, &qid),
                        None => vfs.volatility(&qid),
                    };
                    if class == VolatilityClass::Volatile {
                        volatile = Some(QidVolatility {
                            class: class.as_byte(),
                            lease_gen: 0,
                            granted_mode: 0,
                        });
                    }
                }
            }
            let is_remove = matches!(&message, Msg::Tremove { .. });
            let action = match actions.get_mut(idx).and_then(Option::take) {
                Some(action) => action,
                None => match self.rbac_action(&message) {
                    Ok(action) => action,
                    Err(ename) => {
                        for receipt in receipts.iter_mut().skip(idx).filter_map(Option::take) {
                            self.rollback_receipt(receipt, quota_now_ns);
                        }
                        if is_remove
                            && let Msg::Tremove { fid } = &message
                            && self.fids.contains_key(fid)
                        {
                            self.abandon_remove_fid(*fid, vfs);
                        }
                        self.clunk_current(vfs);
                        let status = match ename {
                            "no such file" | "bad fid" | "fid in use" => COMPOUND_ENOENT,
                            _ => COMPOUND_EIO,
                        };
                        return fail(completed, status, results);
                    }
                },
            };
            let quota_charge = receipts.get_mut(idx).and_then(Option::take);
            let refused = match &message {
                Msg::Twrite { fid, .. } => {
                    let fence = if self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0 {
                        self.validate_write_fence(*fid, &Exts { lease_fence, ..Exts::default() })
                    } else {
                        Ok(())
                    };
                    fence.err().or_else(|| self.check_open_lease(&message).err())
                }
                Msg::Tread { .. } => self.check_open_lease(&message).err(),
                _ => None,
            };
            if let Some(_ename) = refused {
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                for receipt in receipts.iter_mut().skip(idx + 1).filter_map(Option::take) {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                self.clunk_current(vfs);
                return fail(completed, COMPOUND_EACCES, results);
            }
            let handle_producing = matches!(
                message,
                Msg::Twalk { .. } | Msg::Tattach { .. } | Msg::Topen { .. } | Msg::Tcreate { .. }
            );
            let reply_target = match &message {
                Msg::Twalk { newfid, .. } => Some(*newfid),
                Msg::Tattach { fid, .. }
                | Msg::Topen { fid, .. }
                | Msg::Tcreate { fid, .. } => Some(*fid),
                _ => None,
            };
            let removes_fid = match &message {
                Msg::Tclunk { fid } | Msg::Tremove { fid } => Some(*fid),
                _ => None,
            };
            match self.execute_operation(
                &message,
                action,
                open_format,
                if matches!(message, Msg::Twrite { .. }) { lease_fence } else { None },
                vfs,
                now,
            ) {
                Ok((rtype, reply)) => {
                    if let Some(receipt) = quota_charge {
                        let actual = match &reply {
                            Msg::Rread { data } => Some(data.len() as u32),
                            Msg::Rwrite { count } => Some(*count),
                            _ => None,
                        };
                        let target = match &reply {
                            Msg::Ropen { .. } | Msg::Rcreate { .. } => reply_target,
                            _ => None,
                        };
                        self.settle_receipt(receipt, actual, None, target, quota_now_ns);
                    }
                    if handle_producing {
                        if let Some(fid) = reply_target {
                            reply_fid = Some(fid);
                        }
                    }
                    if let Some(fid) = removes_fid {
                        if reply_fid == Some(fid) {
                            reply_fid = None;
                        }
                    }
                    let body = match msg_body(&reply) {
                        Ok(body) => body,
                        Err(_) => {
                            if let Some(receipt) = quota_charge {
                                self.rollback_receipt(receipt, quota_now_ns);
                            }
                            for receipt in receipts.iter_mut().skip(idx + 1).filter_map(Option::take) {
                                self.rollback_receipt(receipt, quota_now_ns);
                            }
                            self.clunk_current(vfs);
                            return fail(completed, COMPOUND_EIO, results);
                        }
                    };
                    results.extend_from_slice(&plain_frame(rtype, tag, &body));
                    completed += 1;
                }
                Err(ename) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    for receipt in receipts.iter_mut().skip(idx + 1).filter_map(Option::take) {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    if is_remove
                        && let Msg::Tremove { fid } = &message
                        && self.fids.contains_key(fid)
                    {
                        self.abandon_remove_fid(*fid, vfs);
                    }
                    self.clunk_current(vfs);
                    let status = match ename {
                        "no such file" | "bad fid" => COMPOUND_ENOENT,
                        _ => COMPOUND_EIO,
                    };
                    return fail(completed, status, results);
                }
            }
        }
        CompoundOutcome {
            num_completed: completed,
            status: COMPOUND_OK,
            result_stream: results,
            reply_fid,
            volatile,
            error: None,
        }
    }
    fn clunk_current(&mut self, vfs: &mut dyn ExportVfs) {
        let fid = crate::chan::FID_CURRENT;
        if let Some(qid) = self.fids.remove(&fid) {
            vfs.clunk_fid(fid, &qid);
        }
        self.open_formats.remove(&fid);
        self.retire_fid(fid);
    }

    /// Open one sealed request, dispatch it to `vfs`, and seal the reply.
    /// In-band re-key traffic goes to the session's exchange instead; it can
    /// produce several sealed packets, so the return is a list.
    /// Seal one server-initiated callback of `kind` on Control and record it
    /// in the per-session pending table for acknowledgement validation.
    fn callback_kind_fields(
        &self,
        kind: CallbackKind,
        tag: u16,
        message: &Msg,
    ) -> core::result::Result<(u8, Option<u64>, Option<u64>), MntAuthError> {
        match (kind, message) {
            (CallbackKind::LeaseRevoke, Msg::TleaseRevoke { qid_path, lease_gen, .. }) => {
                Ok((wire::TLEASE_REVOKE, Some(*qid_path), Some(*lease_gen)))
            }
            (CallbackKind::LeaseRevoke, _) => Err(MntAuthError::Protocol),
            (CallbackKind::RasEvent, Msg::TfaultEvent { event }) => {
                if self.negotiated_features & FEAT_RAS_CALLBACKS == 0
                    || !crate::chan::is_server_callback_tag(tag)
                {
                    return Err(MntAuthError::Protocol);
                }
                event.validate().map_err(|_| MntAuthError::Protocol)?;
                Ok((wire::TFAULT_EVENT, None, None))
            }
            (CallbackKind::RasEvent, _) => Err(MntAuthError::Protocol),
        }
    }

    fn seal_callback_packet(
        &mut self,
        typ: u8,
        tag: u16,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(message)?;
        self.session
            .seal(typ, tag, [0u8; 8], &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)
    }

    pub fn seal_callback_kind(
        &mut self,
        kind: CallbackKind,
        tag: u16,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        if self.pending_callbacks.contains(tag) {
            return Err(MntAuthError::Protocol);
        }
        let (typ, qid_path, lease_gen) = self.callback_kind_fields(kind, tag, message)?;
        let packet = self.seal_callback_packet(typ, tag, message, now)?;
        self.pending_callbacks
            .insert(tag, kind, qid_path, lease_gen)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(packet)
    }

    /// Seal a callback using `tag` when free, otherwise allocate a fresh
    /// per-session tag so LeaseRevoke and RasEvent never collide.  Returns
    /// the tag actually placed in the frame.
    pub fn seal_callback_auto_tag(
        &mut self,
        kind: CallbackKind,
        tag: u16,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<(u16, Vec<u8>), MntAuthError> {
        let (typ, qid_path, lease_gen) = self.callback_kind_fields(kind, tag, message)?;
        if self.pending_callbacks.contains(tag) {
            let fresh = self
                .pending_callbacks
                .alloc(kind, qid_path, lease_gen)
                .map_err(|_| MntAuthError::Protocol)?;
            let packet = match self.seal_callback_packet(typ, fresh, message, now) {
                Ok(packet) => packet,
                Err(err) => {
                    self.pending_callbacks.remove(fresh);
                    return Err(err);
                }
            };
            return Ok((fresh, packet));
        }
        let packet = self.seal_callback_packet(typ, tag, message, now)?;
        self.pending_callbacks
            .insert(tag, kind, qid_path, lease_gen)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok((tag, packet))
    }

    /// Allocate a per-session callback tag and seal one `Tfault_event`
    /// subscriber callback on Control.  Returns `(tag, sealed_packet)`.
    pub fn alloc_ras_callback(
        &mut self,
        event: RasEvent,
        now: u64,
    ) -> core::result::Result<(u16, Vec<u8>), MntAuthError> {
        if self.negotiated_features & FEAT_RAS_CALLBACKS == 0 {
            return Err(MntAuthError::Protocol);
        }
        event.validate().map_err(|_| MntAuthError::Protocol)?;
        let tag = self
            .pending_callbacks
            .alloc(CallbackKind::RasEvent, None, None)
            .map_err(|_| MntAuthError::Protocol)?;
        let body = match msg_body(&Msg::TfaultEvent { event }) {
            Ok(body) => body,
            Err(_) => {
                self.pending_callbacks.remove(tag);
                return Err(MntAuthError::Protocol);
            }
        };
        let packet = match self
            .session
            .seal(wire::TFAULT_EVENT, tag, [0u8; 8], &Exts::default(), &body, now)
        {
            Ok(packet) => packet,
            Err(_) => {
                self.pending_callbacks.remove(tag);
                return Err(MntAuthError::Protocol);
            }
        };
        Ok((tag, packet))
    }

    /// Legacy wrapper for lease-revoke callbacks.
    pub fn seal_callback(
        &mut self,
        tag: u16,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.seal_callback_kind(CallbackKind::LeaseRevoke, tag, message, now)
    }

    fn handle_ras_callback(
        &mut self,
        typ: u8,
        tag: u16,
        handle: [u8; 8],
        ext_mask: u16,
        tlvs: &[u8],
        body: &[u8],
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        if self.negotiated_features & FEAT_RAS_CALLBACKS == 0 {
            return Err(MntAuthError::Protocol);
        }
        if !crate::chan::is_server_callback_tag(tag) || handle != [0u8; 8] {
            return Err(MntAuthError::Protocol);
        }
        if ext_mask != 0 || !tlvs.is_empty() {
            return Err(MntAuthError::Protocol);
        }
        match typ {
            wire::RFAULT_ACK => {
                let Msg::RfaultAck { ack: _ } =
                    msg::decode_body(typ, body).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                // Matched by callback tag and kind; lease entries are untouched.
                let _ = self.pending_callbacks.take_ras_ack(tag);
                Ok(Vec::new())
            }
            // Tfault_event is server-to-client; a client never sends it here.
            wire::TFAULT_EVENT => Err(MntAuthError::Protocol),
            _ => Err(MntAuthError::Protocol),
        }
    }

    pub fn handle_packet(
        &mut self,
        packet: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        if self.multipath.is_some() {
            return Err(MntAuthError::Protocol);
        }
        let mut adopted = self.adopted_vfs.take();
        let result = match adopted.as_mut() {
            Some(target) => {
                let target: &mut dyn ExportVfs = &mut **target;
                self.handle_packet_with(packet, target, now, factotum)
            }
            None => self.handle_packet_with(packet, vfs, now, factotum),
        };
        if self.adopted_vfs.is_none() {
            self.adopted_vfs = adopted;
        }
        result
    }

    fn handle_packet_with(
        &mut self,
        packet: &mut [u8],
        target: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let mut replies = self.handle_packet_inner(packet, target, now, factotum)?;
        replies.append(&mut self.poll_deferred(target, now)?);
        if self.session.features() & FEAT_SACK_NACK != 0 {
            let mut extra = self
                .session
                .poll_timers(now)
                .map_err(|_| MntAuthError::Protocol)?;
            replies.append(&mut extra);
        }
        Ok(replies)
    }

    /// Handle one routed datagram: validate the untrusted outer route shim,
    /// authenticate the inner packet, admit/rebind the source endpoint only
    /// after full authentication, dispatch, and wrap replies on the selected
    /// affinity route with a fresh outer shim.
    pub fn handle_routed_packet(
        &mut self,
        src: Endpoint,
        datagram: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<RoutedDatagram>, MntAuthError> {
        if !self.multipath_negotiated() {
            return Err(MntAuthError::Protocol);
        }
        let route = {
            let table = self.multipath.as_ref().ok_or(MntAuthError::Protocol)?;
            table.validate_header(datagram).map_err(|_| MntAuthError::Protocol)?
        };
        let inner = &mut datagram[MESH_ROUTE_HDR_LEN..];
        if let Some(typ) = inner.get(4).copied()
            && route.lane != self.request_lane(typ) as u8
        {
            return Err(MntAuthError::Protocol);
        }
        let mut adopted = self.adopted_vfs.take();
        let result = match adopted.as_mut() {
            Some(target) => {
                let target: &mut dyn ExportVfs = &mut **target;
                self.handle_routed_with(inner, target, now, factotum, src)
            }
            None => self.handle_routed_with(inner, vfs, now, factotum, src),
        };
        if self.adopted_vfs.is_none() {
            self.adopted_vfs = adopted;
        }
        result
    }

    fn handle_routed_with(
        &mut self,
        inner: &mut [u8],
        target: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
        src: Endpoint,
    ) -> core::result::Result<Vec<RoutedDatagram>, MntAuthError> {
        let mut replies =
            self.handle_packet_inner_routed(inner, target, now, factotum, Some(src))?;
        replies.append(&mut self.poll_deferred(target, now)?);
        let mut out = Vec::with_capacity(replies.len());
        for reply in replies {
            out.push(self.route_reply(reply)?);
        }
        if self.session.features() & FEAT_SACK_NACK != 0 {
            let mut extra = self.poll_routed_reliability(now)?;
            out.append(&mut extra);
        }
        Ok(out)
    }

    /// Drive route-aware reliability timers: BulkPage retransmissions are
    /// rebound to a healthy alternate route with fresh outer shims, while
    /// standalone Metadata ACKs stay on the primary route.
    pub fn poll_routed_reliability(
        &mut self,
        now: u64,
    ) -> core::result::Result<Vec<RoutedDatagram>, MntAuthError> {
        if self.multipath.is_none() {
            let _ = self.session.poll_timers(now).map_err(|_| MntAuthError::Protocol)?;
            return Ok(Vec::new());
        }
        let timers = self
            .session
            .poll_timers_detailed(now)
            .map_err(|_| MntAuthError::Protocol)?;
        let retained = self.session.retained_seqs();
        let path_epoch = self.path_epoch();
        let multipath_features = self.session.features() & FEAT_MULTIPATH != 0;
        let mut out = Vec::new();
        for timer in timers {
            let inner = timer.packet;
            let header = inner_header(&inner).ok_or(MntAuthError::Protocol)?;
            match timer.kind {
                crate::chan::transport::TimerPacketKind::StandaloneAck => {
                    let table = self.multipath.as_ref().ok_or(MntAuthError::Protocol)?;
                    let route_id = table.primary_route().ok_or(MntAuthError::Protocol)?;
                    let endpoint = table.endpoint_of(route_id).ok_or(MntAuthError::Protocol)?;
                    let datagram = table
                        .wrap(route_id, MeshLane::Metadata, path_epoch, &inner)
                        .ok_or(MntAuthError::Protocol)?;
                    out.push(RoutedDatagram { route_id, endpoint, datagram });
                }
                crate::chan::transport::TimerPacketKind::TimeoutRetransmit
                | crate::chan::transport::TimerPacketKind::NackRetransmit => {
                    let timeout = timer.kind
                        == crate::chan::transport::TimerPacketKind::TimeoutRetransmit;
                    let route_id = {
                        let table = self.multipath.as_mut().ok_or(MntAuthError::Protocol)?;
                        if multipath_features {
                            match table.retransmit_route(header.seq, timeout, &retained, now) {
                                Some(route_id) => route_id,
                                None => table.primary_route().ok_or(MntAuthError::Protocol)?,
                            }
                        } else {
                            table.primary_route().ok_or(MntAuthError::Protocol)?
                        }
                    };
                    self.bulk_routes.remove(&header.seq);
                    let table = self.multipath.as_ref().ok_or(MntAuthError::Protocol)?;
                    let endpoint = table.endpoint_of(route_id).ok_or(MntAuthError::Protocol)?;
                    let datagram = table
                        .wrap(route_id, MeshLane::BulkPage, path_epoch, &inner)
                        .ok_or(MntAuthError::Protocol)?;
                    out.push(RoutedDatagram { route_id, endpoint, datagram });
                }
            }
        }
        Ok(out)
    }

    /// Drive reliability timers while the connection is otherwise idle.
    pub fn poll_reliability(&mut self, now: u64) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        self.session.poll_timers(now).map_err(|_| MntAuthError::Protocol)
    }

    fn handle_packet_inner(
        &mut self,
        packet: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        self.handle_packet_inner_routed(packet, vfs, now, factotum, None)
    }

    fn handle_packet_inner_routed(
        &mut self,
        packet: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
        routed_src: Option<Endpoint>,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let typ = packet.get(4).copied();
        let lane = match typ {
            Some(typ) => self.request_lane(typ),
            None => MeshLane::Control,
        };
        if routed_src.is_none()
            && lane == MeshLane::BulkPage
            && self.multipath_negotiated()
            && self.multipath.is_none()
            && (self.certified.is_some() || self.peer_node.is_some())
        {
            return Err(MntAuthError::Protocol);
        }
        let features = self.session.features();
        let verified = {
            let unverified = Unverified::new(packet, self.msize).map_err(|_| MntAuthError::Protocol)?;
            if features & FEAT_SACK_NACK != 0 && lane == MeshLane::BulkPage {
                match self.session.open_lane_lossy_detailed(lane, unverified, now, true) {
                    Ok(verified) => verified,
                    Err(reject) => {
                        if reject.stage == crate::chan::IngressStage::PayloadMac
                            && let (Some(src), Some(table)) = (routed_src, self.multipath.as_mut())
                        {
                            let _ = table.note_payload_failure_at(src, now);
                        }
                        return Ok(Vec::new());
                    }
                }
            } else {
                self.session
                    .open_lane(lane, unverified, now, true)
                    .map_err(|_| MntAuthError::Protocol)?
            }
        };
        if let Some(src) = routed_src {
            self.note_inbound_route(src, now);
        }
        let typ = verified.header().typ;
        let tag = verified.header().tag;
        let handle = verified.header().fid_handle;
        let ext_mask = verified.header().ext_mask;
        let soft_mount = verified.header().flags & wire::FrameFlags::SOFT_MOUNT != 0;
        let tlvs = verified.tlvs().to_vec();
        let body = verified.body();
        if matches!(typ, wire::TACK | wire::RACK) {
            let message = msg::decode_body(typ, body).map_err(|_| MntAuthError::Protocol)?;
            if !matches!(message, Msg::Tack | Msg::Rack) {
                return Err(MntAuthError::Protocol);
            }
            return Ok(Vec::new());
        }
        let parsed_exts = if ext_mask == 0 {
            Exts::default()
        } else {
            tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?
        };
        let request_operation_id = parsed_exts.operation_id.copied();
        if let Some(scope) = &self.certified {
            let magic_live_swap = typ == wire::TRECLAIM
                && body.len() >= 12
                && body[..8] == R9_TRECLAIM_MAGIC
                && u16::from_le_bytes([body[10], body[11]]) & RECLAIM_FLAG_LIVE_SWAP != 0;
            let plain_reclaim = typ == wire::TRECLAIM
                && body.len() == PLAIN_RECLAIM_LEN
                && !(body.len() >= 12 && body[..8] == R9_TRECLAIM_MAGIC);
            if (typ == wire::TRECLAIM && !plain_reclaim && !magic_live_swap)
                || !scope.authority.current(&scope.binding)
            {
                return Err(MntAuthError::Protocol);
            }
            if (typ == wire::TATTACH && parsed_exts.cap_token.is_none())
                || parsed_exts
                    .cap_token
                    .is_some_and(|token| !certified::same(token, &self.cap_token))
            {
                return Err(MntAuthError::Protocol);
            }
        } else if parsed_exts.resume_selector.is_some() {
            return Err(MntAuthError::Protocol);
        }
        if matches!(typ, wire::TFAULT_EVENT | wire::RFAULT_ACK) {
            return self.handle_ras_callback(typ, tag, handle, ext_mask, &tlvs, body);
        }
        if typ == wire::TRECLAIM && body.len() >= 12 && body[..8] == R9_TRECLAIM_MAGIC {
            let flags = u16::from_le_bytes([body[10], body[11]]);
            if flags & RECLAIM_FLAG_LIVE_SWAP != 0 {
                if self.certified.is_some() {
                    let handoff_key = self.reclaim_handoff_key;
                    return self.handle_certified_live_swap(
                        body,
                        parsed_exts.migration_ticket,
                        tag,
                        handle,
                        now,
                        &handoff_key,
                    );
                }
                let exts = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
                let handoff_key = exts.cap_token.copied().unwrap_or(self.reclaim_handoff_key);
                return self.handle_live_swap(body, tag, handle, now, &handoff_key);
            }
        }
        if typ == wire::TRECLAIM && body.len() == PLAIN_RECLAIM_LEN {
            return Ok(alloc::vec![self.handle_plain_reclaim(body, tag, now)?]);
        }
        if self.migration_lifecycle != MigrationLifecycle::Active {
            return Ok(alloc::vec![self.seal_error(tag, handle, "migration fenced", now)?]);
        }
        let message = match msg::decode_body(typ, body) {
            Ok(message) => message,
            Err(_) => return Err(MntAuthError::Protocol),
        };
        if !matches!(message, Msg::Tstream { .. } | Msg::Tcompound { .. }) {
            match self.validate_operation_message(&message, request_operation_id) {
                Ok(_) => {}
                Err(ename) => {
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
            }
        }
        if self.reloading_ack_only && !matches!(message, Msg::RleaseAck { .. }) {
            return Ok(alloc::vec![self.seal_error(tag, handle, "export reloading", now)?]);
        }
        if let Some(selector) = parsed_exts.resume_selector.copied() {
            if !matches!(message, Msg::Tattach { .. }) {
                return Err(MntAuthError::Protocol);
            }
            let reply =
                self.handle_resume_attach(&message, selector, tag, handle, vfs, now)?;
            return Ok(alloc::vec![reply]);
        }
        let request_format = if matches!(
            message,
            Msg::Topen { .. } | Msg::Tcreate { .. } | Msg::Tcompound { .. }
        ) {
            if ext_mask == 0 {
                OpenFormat::Ascii
            } else {
                let exts = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
                OpenFormat::from_obinary(exts.obinary)
            }
        } else {
            OpenFormat::Ascii
        };
        if let Msg::Tflush { oldtag } = &message {
            self.check_certified(&message).map_err(|_| MntAuthError::Protocol)?;
            let _ = self.cancel_deferred_tag(*oldtag, Self::quota_now_ns(now));
            let body = msg_body(&Msg::Rflush)?;
            let frame = self
                .session
                .seal(wire::RFLUSH, tag, handle, &Exts::default(), &body, now)
                .map_err(|_| MntAuthError::Protocol)?;
            return Ok(alloc::vec![frame]);
        }
        if let Msg::Tclunk { fid } | Msg::Tremove { fid } = &message {
            self.cancel_deferred_for_fid(*fid, Self::quota_now_ns(now));
        }
        if let Msg::RleaseAck { qid_path, lease_gen, client_status } = &message {
            if *client_status != crate::lease::LEASE_ACK_ACCEPTED {
                return Ok(Vec::new());
            }
            let matches_pending = self.pending_callbacks.get(tag).is_some_and(|entry| {
                entry.kind == CallbackKind::LeaseRevoke
                    && entry.qid_path == Some(*qid_path)
                    && entry.lease_gen == Some(*lease_gen)
            });
            if !matches_pending {
                return Ok(Vec::new());
            }
            let mut accepted = true;
            let matching: Vec<ExportObjectId> = self
                .leases
                .keys()
                .filter(|id| id.qid_path == *qid_path)
                .copied()
                .collect();
            let ack_object = if matching.len() == 1 {
                matching[0]
            } else {
                ExportObjectId::new(0, 0, *qid_path)
            };
            let lease_object = ack_object.to_lease_object();
            if let Some(lease) = &self.lease {
                match lease.validate_revoke_ack_object(
                    lease_object,
                    self.client_id,
                    *lease_gen,
                    *client_status,
                ) {
                    Ok(_) => {
                        let current = lease.lease_generation_object(lease_object);
                        if let Some(current) = current {
                            if let Some(entry) = self.leases.get_mut(&ack_object) {
                                entry.generation = current;
                            } else if let Some((_, entry)) =
                                self.leases.iter_mut().find(|(id, _)| id.qid_path == *qid_path)
                            {
                                entry.generation = current;
                            }
                        }
                        let generation = current.unwrap_or(*lease_gen);
                        let write_ok = lease
                            .validate_fence_object(
                                lease_object,
                                self.client_id,
                                generation,
                                true,
                            )
                            .is_ok();
                        let read_ok = lease
                            .validate_fence_object(
                                lease_object,
                                self.client_id,
                                generation,
                                false,
                            )
                            .is_ok();
                        for meta in self.fid_meta.values_mut() {
                            if meta.object_id == ack_object
                                || meta.object_id.qid_path == *qid_path
                            {
                                meta.lease_generation = generation;
                                if !write_ok {
                                    meta.lease_mode = if read_ok {
                                        crate::lease::LEASE_MODE_READ
                                    } else {
                                        0
                                    };
                                }
                            }
                        }
                    }
                    Err(_) => accepted = false,
                }
            }
            if accepted {
                let _ = self.pending_callbacks.take_lease_ack(tag, *qid_path, *lease_gen);
            }
            return Ok(Vec::new());
        }
        if let Some(lease) = &self.lease
            && lease.is_client_fenced(self.client_id)
        {
            return Ok(alloc::vec![self.seal_error(tag, handle, "client fenced", now)?]);
        }
        if let Msg::Tsync { lease_generation } = &message {
            return Ok(alloc::vec![self.handle_tsync(tag, handle, *lease_generation, vfs, now)?]);
        }
        let read_volatile = match &message {
            Msg::Tread { fid, .. } => match self.fids.get(fid).copied() {
                Some(qid) => match self.fid_meta.get(fid) {
                    Some(_) => vfs.volatility_fid(*fid, &qid) == VolatilityClass::Volatile,
                    None => vfs.volatility(&qid) == VolatilityClass::Volatile,
                },
                None => false,
            },
            _ => false,
        };
        // Select the lane by request; a short nonempty response stays on it.
        let bulk_read = match &message {
            Msg::Tread { offset, count, .. } => {
                (*offset % crate::chan::PAGE_LEN as u64 == 0
                    && *count >= crate::chan::PAGE_LEN as u32)
                    || (self.multipath.is_some()
                        && self.session.features() & crate::features::FEAT_MULTIPATH != 0)
            }
            _ => false,
        };
        if let Msg::Tcompound { num_ops, op_stream } = &message {
            // The inner frames are plain: the deadline and the fence a script
            // that writes needs both ride on this frame, and the compound asks
            // for the fence itself, of such a script.
            let frame_exts = if ext_mask == 0 {
                Exts::default()
            } else {
                tlv::parse(ext_mask, &tlvs).unwrap_or_default()
            };
            if let Err(ename) = self.validate_operation_message(&message, frame_exts.operation_id.copied()) {
                return Ok(alloc::vec![self.seal_error_lane(MeshLane::Metadata, tag, handle, ename, now)?]);
            }
            vfs.set_request_deadline(frame_exts.deadline, now);
            let lease_fence = (self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0)
                .then_some(frame_exts.lease_fence)
                .flatten();
            let outcome = self.handle_compound_at(
                *num_ops,
                op_stream,
                vfs,
                now,
                request_format,
                lease_fence,
                frame_exts.operation_id.copied(),
            );
            if let Some(ename) = outcome.error {
                return Ok(alloc::vec![
                    self.seal_error_lane(MeshLane::Metadata, tag, handle, ename, now)?
                ]);
            }
            let volatile = outcome.volatile;
            let reply = Msg::Rcompound {
                num_completed: outcome.num_completed,
                status: outcome.status,
                result_stream: outcome.result_stream,
            };
            let body = msg_body(&reply)?;
            let cap_token = self.cap_token;
            let mut exts = Exts::default();
            let mut reply_handle = handle;
            if let Some(fid) = outcome.reply_fid {
                if let Some(meta) = self.fid_meta.get(&fid) {
                    reply_handle = meta.handle.to_wire();
                    exts.cap_token = Some(&cap_token);
                    exts.qid_volatility = Some(QidVolatility {
                        class: vfs.volatility_fid(fid, &meta.qid).as_byte(),
                        lease_gen: meta.lease_generation,
                        granted_mode: meta.lease_mode,
                    });
                }
            }
            if let Some(volatile) = volatile {
                exts.qid_volatility = Some(volatile);
            }
            let frame = self
                .session
                .seal_lane(MeshLane::Metadata, wire::RCOMPOUND, tag, reply_handle, &exts, &body, now)
                .map_err(|_| MntAuthError::Protocol)?;
            return Ok(alloc::vec![frame]);
        }
        if let Msg::Tstream { .. } = &message {
            let exts = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
            return self.handle_stream(
                &message,
                &exts,
                tag,
                handle,
                soft_mount,
                None,
                request_operation_id,
                vfs,
                now,
            );
        }
        if is_rekey_traffic(tag, &message) {
            self.cancel_all_deferred(Self::quota_now_ns(now));
            let mut exchange = FactotumExchange::new(factotum, Role::Server);
            let mut replies = self
                .session
                .rekey_step_with_drain(
                    &mut exchange,
                    Some(RekeyIncoming { tag, message: &message }),
                    now,
                    &mut |generation, keys| {
                        crate::pager_bridge::drain_mount_generation(
                            crate::pager_bridge::DEFAULT_MOUNT_ID,
                            generation,
                            keys,
                        )
                        .map(|_| ())
                        .map_err(|_| Closed)
                    },
                )
                .map_err(|_| MntAuthError::Protocol)?;
            let mut extra = self
                .session
                .rekey_step(&mut exchange, None, now)
                .map_err(|_| MntAuthError::Protocol)?;
            replies.append(&mut extra);
            if self.session.generation() > self.generation {
                self.generation = self.session.generation();
                crate::println!("mesh: rekey server generation={}", self.generation);
            }
            return Ok(replies);
        }
        let mut message = message;
        let manifest_negotiated = self.session.features() & FEAT_PAGE_MANIFEST != 0;
        if let Msg::Tread { count, .. } = &mut message {
            let mut cap = wire::data_capacity_with_manifest(
                self.msize,
                wire::RREAD,
                read_volatile,
                manifest_negotiated,
            );
            if self.session.features() & FEAT_SACK_NACK != 0 {
                cap = cap.saturating_sub(tlv::RECORD_SACK_NACK as u32);
            }
            if manifest_negotiated {
                cap = cap.min((8 * crate::chan::PAGE_LEN) as u32);
            }
            *count = (*count).min(cap);
        }
        let lease_fence = if self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0 {
            if let Msg::Twrite { fid, .. } = &message {
                let fid = *fid;
                let parsed = if ext_mask == 0 {
                    Ok(Exts::default())
                } else {
                    tlv::parse(ext_mask, &tlvs)
                };
                match parsed {
                    Ok(exts) => match self.validate_write_fence(fid, &exts) {
                        Ok(()) => exts.lease_fence,
                        Err(ename) => {
                            return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                        }
                    },
                    Err(_) => {
                        return Ok(alloc::vec![
                            self.seal_error(tag, handle, "lease fence required", now)?
                        ]);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let deadline_ns = if ext_mask == 0 {
            None
        } else {
            tlv::parse(ext_mask, &tlvs).ok().and_then(|exts| exts.deadline)
        };
        return self.dispatch_admitted_request(
            message,
            handle,
            tag,
            request_format,
            read_volatile,
            bulk_read,
            lease_fence,
            soft_mount,
            deadline_ns,
            None,
            request_operation_id,
            now,
            vfs,
        );
    }

    fn prepare_operation_message(
        &self,
        message: &Msg,
        operation_id: OperationId,
        request_format: OpenFormat,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<PreparedOperation, &'static str> {
        let (fid, opcode) = match message {
            Msg::Topen { fid, .. } => (Some(*fid), wire::TOPEN),
            Msg::Tcreate { fid, .. } => (Some(*fid), wire::TCREATE),
            Msg::Twrite { fid, .. } => (Some(*fid), wire::TWRITE),
            Msg::Tremove { fid, .. } => (Some(*fid), wire::TREMOVE),
            Msg::Twstat { fid, .. } => (Some(*fid), wire::TWSTAT),
            Msg::Tclunk { fid, .. } => (Some(*fid), wire::TCLUNK),
            Msg::Tstream { .. } => (None, wire::TSTREAM),
            _ => return Err(ERR_INVALID),
        };
        let qid = fid.and_then(|fid| self.fids.get(&fid).copied());
        let object = match (fid, qid) {
            (Some(fid), Some(qid)) => vfs.object_identity(fid, &qid),
            (_, Some(qid)) => ExportObjectId::from_qid(&qid),
            _ => ExportObjectId::default(),
        };
        let handle = match fid {
            Some(fid) => self
                .fid_meta
                .get(&fid)
                .map(|meta| meta.handle.to_wire())
                .unwrap_or_else(|| self.peek_handle(fid).to_wire()),
            None => [0u8; 8],
        };
        let format_byte = match request_format {
            OpenFormat::Ascii => 0,
            OpenFormat::Binary { .. } => 1,
        };
        let canonical = match message {
            Msg::Topen { mode, .. } => canonical_open(
                &self.export_id,
                &self.logical_session_id,
                &handle,
                object,
                *mode,
                format_byte,
            ),
            Msg::Twrite { offset, data, fid, .. } => {
                let mode = self.fid_meta.get(fid).map(|meta| meta.open_mode).unwrap_or(0);
                let format = self
                    .open_formats
                    .get(fid)
                    .map(|format| match format {
                        OpenFormat::Ascii => 0,
                        OpenFormat::Binary { .. } => 1,
                    })
                    .unwrap_or(format_byte);
                canonical_write(
                    &self.export_id,
                    &self.logical_session_id,
                    &handle,
                    object,
                    mode,
                    format,
                    *offset,
                    data,
                )
            }
            Msg::Tremove { .. } => canonical_remove(
                &self.export_id,
                &self.logical_session_id,
                &handle,
                object,
            ),
            _ => {
                let mut extra = Vec::new();
                msg::encode_body(message, &mut extra).map_err(|_| "encode failed")?;
                canonical_generic(
                    &self.export_id,
                    &self.logical_session_id,
                    &handle,
                    object,
                    &extra,
                )
            }
        };
        let request_fingerprint = fingerprint(opcode as u8, &canonical);
        let key = OperationKey {
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            operation_id,
        };
        let header = OperationHeader {
            kind: 1,
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            operation_id,
            session_version: self.session_version.max(1),
            request_fingerprint,
        };
        let mut rh = Blake3::new();
        rh.update(b"r9 operation quota reservation\0");
        rh.update(&self.export_id);
        rh.update(&self.logical_session_id);
        rh.update(&operation_id);
        let rdig = rh.finalize();
        let mut reservation_id = [0u8; 16];
        reservation_id.copy_from_slice(&rdig[..16]);
        if reservation_id == [0u8; 16] {
            reservation_id[0] = 1;
        }
        let reply_budget = (self.msize as usize).saturating_add(4096).min(16 * 1024 * 1024);
        Ok(PreparedOperation {
            key,
            header,
            opcode: opcode as u16,
            object: (object.dev, object.devno, object.qid_path),
            reservation_id,
            canonical,
            reply_budget,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_stream_operation(
        &self,
        message: &Msg,
        fid_handle: [u8; 8],
        fid: Option<u32>,
        _qid: Qid,
        object: ExportObjectId,
        format: OpenFormat,
        operation_id: OperationId,
    ) -> core::result::Result<PreparedOperation, &'static str> {
        let Msg::Tstream { stream_id, flags, offset, count, data, .. } = message else {
            return Err(ERR_INVALID);
        };
        let handle = fid
            .and_then(|fid| self.fid_meta.get(&fid).map(|meta| meta.handle.to_wire()))
            .unwrap_or(fid_handle);
        let format_byte = match format {
            OpenFormat::Ascii => 0,
            OpenFormat::Binary { .. } => 1,
        };
        let mut extra = Vec::with_capacity(22 + data.len());
        extra.extend_from_slice(&stream_id.to_le_bytes());
        extra.extend_from_slice(&flags.to_le_bytes());
        extra.extend_from_slice(&offset.to_le_bytes());
        extra.extend_from_slice(&count.to_le_bytes());
        extra.extend_from_slice(&(data.len() as u32).to_le_bytes());
        extra.extend_from_slice(data);
        extra.push(format_byte);
        let canonical = canonical_generic(
            &self.export_id,
            &self.logical_session_id,
            &handle,
            object,
            &extra,
        );
        let request_fingerprint = fingerprint(wire::TSTREAM, &canonical);
        let key = OperationKey {
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            operation_id,
        };
        let header = OperationHeader {
            kind: 1,
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            operation_id,
            session_version: self.session_version.max(1),
            request_fingerprint,
        };
        let mut rh = Blake3::new();
        rh.update(b"r9 operation quota reservation\0");
        rh.update(&self.export_id);
        rh.update(&self.logical_session_id);
        rh.update(&operation_id);
        let rdig = rh.finalize();
        let mut reservation_id = [0u8; 16];
        reservation_id.copy_from_slice(&rdig[..16]);
        if reservation_id == [0u8; 16] {
            reservation_id[0] = 1;
        }
        let reply_budget = (self.msize as usize).saturating_add(4096).min(16 * 1024 * 1024);
        Ok(PreparedOperation {
            key,
            header,
            opcode: wire::TSTREAM as u16,
            object: (object.dev, object.devno, object.qid_path),
            reservation_id,
            canonical,
            reply_budget,
        })
    }

    fn replay_stream_reply(
        &mut self,
        tag: u16,
        stream_id: u32,
        semantic: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let Some((wire::RSTREAM, body)) = decode_semantic_reply(semantic) else {
            return self.stream_error(tag, "invalid semantic reply", now);
        };
        let credit = self.streams.credit_of(stream_id).unwrap_or(0);
        let exts = Exts {
            stream_prio: Some((2u32 << 30) | credit),
            ..Exts::default()
        };
        let frame = self
            .seal_lane_outbound(
                MeshLane::BulkPage,
                wire::RSTREAM,
                tag,
                [0u8; 8],
                &exts,
                body,
                now,
            )
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    fn replay_semantic_reply(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        semantic: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let Some((reply_type, body)) = decode_semantic_reply(semantic) else {
            return Ok(alloc::vec![self.seal_error(tag, handle, "invalid semantic reply", now)?]);
        };
        let frame = self
            .session
            .seal(reply_type, tag, handle, &Exts::default(), body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    fn resolve_unresolved_operation(
        &mut self,
        prep: &PreparedOperation,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<Option<Vec<u8>>, &'static str> {
        match vfs.reconcile_operation(&prep.key) {
            ReconcileOutcome::NotApplied => {
                self.operation_journal.remove_unresolved(&prep.key);
                Ok(None)
            }
            ReconcileOutcome::Applied(reply) => {
                let settled = self.operation_journal.reconcile_unresolved(
                    &mut *self.operation_io,
                    &prep.key,
                    &ReconcileOutcome::Applied(reply),
                )?;
                Ok(settled)
            }
            ReconcileOutcome::RetryLater => {
                self.operation_journal.fence_local(&prep.key);
                Err("operation journal: session fenced")
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_admitted_request(
        &mut self,
        message: Msg,
        handle: [u8; 8],
        tag: u16,
        request_format: OpenFormat,
        read_volatile: bool,
        bulk_read: bool,
        lease_fence: Option<LeaseFence>,
        soft_mount: bool,
        deadline_ns: Option<u64>,
        precharged: Option<ChargeReceipt>,
        operation_id: Option<OperationId>,
        now: u64,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        vfs.set_request_deadline(deadline_ns, now);
        let prepared: Option<PreparedOperation> = match operation_id {
            Some(op_id) if self.operation_ids_active() => match self.prepare_operation_message(
                &message,
                op_id,
                request_format,
                vfs,
            ) {
                Ok(prepared) => Some(prepared),
                Err(ename) => {
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
            },
            _ => None,
        };
        if let Some(prep) = &prepared {
            match self
                .operation_journal
                .lookup(&prep.key, prep.header.request_fingerprint)
            {
                Ok(crate::operation_journal::OperationLookup::Completed(semantic)) => {
                    return self.replay_semantic_reply(tag, handle, &semantic, now);
                }
                Ok(crate::operation_journal::OperationLookup::InFlight) => {
                    match self.resolve_unresolved_operation(prep, vfs) {
                        Ok(Some(semantic)) => {
                            return self.replay_semantic_reply(tag, handle, &semantic, now);
                        }
                        Ok(None) => {}
                        Err(ename) => {
                            return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                        }
                    }
                }
                Ok(crate::operation_journal::OperationLookup::None) => {}
                Err(ename) => {
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
            }
        }
        let open_fid = match &message {
            Msg::Topen { fid, .. } | Msg::Tcreate { fid, .. } => Some(*fid),
            _ => None,
        };
        let new_fid = match &message {
            Msg::Tattach { fid, .. } | Msg::Tcreate { fid, .. } => Some(*fid),
            Msg::Twalk { newfid, .. } => Some(*newfid),
            _ => None,
        };
        let quota_now_ns = Self::quota_now_ns(now);
        let action = match self.rbac_action(&message) {
            Ok(action) => action,
            Err(ename) => {
                if let Some(receipt) = precharged {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                if let Msg::Tremove { fid } = &message
                    && self.fids.contains_key(fid)
                {
                    self.abandon_remove_fid(*fid, vfs);
                }
                return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
            }
        };
        let is_rename = matches!(
            &action,
            FidAction::Wstat { rename: Some(_), .. }
        );
        let _rename_guard = if is_rename {
            None
        } else if let Some(coordinator) = &self.rename_coordinator {
            match coordinator.shared_op_guard() {
                Ok(guard) => guard,
                Err(ename) => {
                    if let Some(receipt) = precharged {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    if let Msg::Tremove { fid } = &message
                        && self.fids.contains_key(fid)
                    {
                        self.abandon_remove_fid(*fid, vfs);
                    }
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
            }
        } else {
            None
        };
        let was_tread = matches!(&message, Msg::Tread { .. });
        let was_twrite = matches!(&message, Msg::Twrite { .. });
        let quota_fid = message_quota_fid(&message);
        let remove_target = match &message {
            Msg::Tremove { fid } => Some(*fid),
            _ => None,
        };
        let mut quota_charge = precharged;
        if quota_charge.is_none() {
            match self.quota_admit(&message, now, soft_mount, deadline_ns) {
                QuotaAdmission::None => {}
                QuotaAdmission::Rejected(ename) => {
                    if let Msg::Tremove { fid } = &message
                        && self.fids.contains_key(fid)
                    {
                        self.abandon_remove_fid(*fid, vfs);
                    }
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
                QuotaAdmission::Allowed { receipt } => {
                    quota_charge = Some(receipt);
                }
                QuotaAdmission::Paced {
                    receipt,
                    now_ns,
                    wait_ns,
                    deadline_ns: deadline_abs,
                    policy_seq,
                } => {
                    let entry = DeferredRequest {
                        tag,
                        handle,
                        fid: quota_fid,
                        message,
                        request_format,
                        read_volatile,
                        bulk_read,
                        lease_fence,
                        receipt,
                        due_ns: now_ns.saturating_add(wait_ns),
                        deadline_ns: deadline_abs,
                        policy_seq,
                        stream_bulk_layout: None,
                        congestion: false,
                        operation_id,
                    };
                    if !self.defer_request(entry) {
                        self.rollback_receipt(receipt, now_ns);
                        if let Some(fid) = remove_target
                            && self.fids.contains_key(&fid)
                        {
                            self.abandon_remove_fid(fid, vfs);
                        }
                        return Ok(alloc::vec![
                            self.seal_error(tag, handle, "quota deferred table full", now)?
                        ]);
                    }
                    return Ok(Vec::new());
                }
            }
        }
        if let Err(ename) = self.check_open_lease(&message) {
            if let Some(receipt) = quota_charge {
                self.rollback_receipt(receipt, quota_now_ns);
            }
            if let Msg::Tremove { fid } = &message
                && self.fids.contains_key(fid)
            {
                self.abandon_remove_fid(*fid, vfs);
            }
            return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
        }
        let read_ctx = match &message {
            Msg::Tread { fid, offset, count } => {
                self.fids.get(fid).copied().map(|qid| (qid, *offset, *count))
            }
            _ => None,
        };
        let mut active_operation = false;
        let mut intent_token = [0u8; 16];
        if let Some(prep) = &prepared {
            if vfs.mutation_support() != MutationSupport::Idempotent {
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                if let Some(fid) = remove_target
                    && self.fids.contains_key(&fid)
                {
                    self.abandon_remove_fid(fid, vfs);
                }
                return Ok(alloc::vec![self.seal_error(tag, handle, ERR_UNSUPPORTED, now)?]);
            }
            let begin = self.operation_journal.begin(
                &mut *self.operation_io,
                prep.header,
                prep.opcode,
                prep.object,
                prep.reservation_id,
                b"",
                &prep.canonical,
                prep.reply_budget,
            );
            match begin {
                Ok(BeginResult::Execute { backend_token, .. }) => {
                    intent_token = backend_token;
                    active_operation = true;
                }
                Ok(BeginResult::Completed(semantic)) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return self.replay_semantic_reply(tag, handle, &semantic, now);
                }
                Ok(BeginResult::InFlight) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return Ok(alloc::vec![self.seal_error(tag, handle, ERR_CONFLICT, now)?]);
                }
                Err(ename) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    if let Some(fid) = remove_target
                        && self.fids.contains_key(&fid)
                    {
                        self.abandon_remove_fid(fid, vfs);
                    }
                    return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
                }
            }
            let ctx = BackendOperation {
                key: prep.key,
                backend_token: intent_token,
                opcode: prep.opcode,
                canonical_operation: &prep.canonical,
            };
            if let Err(ename) = vfs.begin_operation(&ctx) {
                self.operation_journal.remove_unresolved(&prep.key);
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                if let Some(fid) = remove_target
                    && self.fids.contains_key(&fid)
                {
                    self.abandon_remove_fid(fid, vfs);
                }
                return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
            }
        }
        let (reply_type, reply) = match self.execute_operation(
            &message,
            action,
            request_format,
            lease_fence,
            vfs,
            now,
        ) {
            Ok(pair) => pair,
            Err(ename) => {
                if active_operation
                    && let Some(prep) = &prepared
                {
                    self.operation_journal.remove_unresolved(&prep.key);
                }
                if let Msg::Tremove { fid } = &message
                    && self.fids.contains_key(fid)
                {
                    self.abandon_remove_fid(*fid, vfs);
                }
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
            }
        };
        let bulk_reply = bulk_read
            && !read_volatile
            && reply_type == wire::RREAD
            && matches!(&reply, Msg::Rread { data } if !data.is_empty());
        let manifest = if bulk_reply
            && let (Some((qid, offset, count)), Msg::Rread { data }) = (read_ctx, &reply)
        {
            match response_manifest(vfs, self.session.features(), &qid, offset, count, data) {
                Ok(manifest) => manifest,
                Err(_) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return Ok(alloc::vec![
                        self.seal_error(tag, handle, "invalid page manifest", now)?
                    ]);
                }
            }
        } else {
            None
        };
        let body = match msg_body(&reply) {
            Ok(body) => body,
            Err(err) => {
                if active_operation
                    && let Some(prep) = &prepared
                {
                    let _ = self.operation_journal.complete(
                        &mut *self.operation_io,
                        &prep.key,
                        0,
                        1,
                        0,
                        &encode_semantic_reply(wire::RERROR, b""),
                    );
                }
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return Err(err);
            }
        };
        if active_operation && let Some(prep) = &prepared {
            let ctx = BackendOperation {
                key: prep.key,
                backend_token: intent_token,
                opcode: prep.opcode,
                canonical_operation: &prep.canonical,
            };
            if let Err(_ename) = vfs.finish_operation(&ctx, reply_type, &body) {
                self.operation_journal.fence_local(&prep.key);
                return Ok(alloc::vec![
                    self.seal_error(tag, handle, "operation journal: session fenced", now)?
                ]);
            }
            let semantic = encode_semantic_reply(reply_type, &body);
            let actual_bytes = match &reply {
                Msg::Rwrite { count } => u64::from(*count),
                Msg::Rread { data } => data.len() as u64,
                _ => 0,
            };
            if self
                .operation_journal
                .complete(
                    &mut *self.operation_io,
                    &prep.key,
                    actual_bytes,
                    1,
                    0,
                    &semantic,
                )
                .is_err()
            {
                return Ok(alloc::vec![
                    self.seal_error(tag, handle, "operation journal: session fenced", now)?
                ]);
            }
        }
        let cap_token = self.cap_token;
        let reply_fid = match &reply {
            Msg::Rattach { .. } | Msg::Rwalk { .. } | Msg::Rcreate { .. } => new_fid,
            Msg::Ropen { .. } => open_fid,
            _ => None,
        };
        let reply_qid = match &reply {
            Msg::Rwalk { wqid } => wqid.last().copied(),
            Msg::Ropen { qid, .. } | Msg::Rcreate { qid, .. } => Some(*qid),
            Msg::Rattach { qid } => Some(*qid),
            _ => None,
        };
        let lease_info = reply_fid
            .and_then(|fid| self.fid_meta.get(&fid).map(|meta| (meta, fid)))
            .filter(|(meta, _)| Some(meta.qid.path) == reply_qid.map(|qid| qid.path))
            .map(|(meta, _)| (meta.lease_generation, meta.lease_mode))
            .filter(|(lease_gen, mode)| *lease_gen != 0 || *mode != 0)
            .or_else(|| {
                reply_qid.and_then(|qid| {
                    let default = ExportObjectId::new(0, 0, qid.path);
                    self.leases
                        .get(&default)
                        .or_else(|| {
                            self.leases
                                .iter()
                                .find(|(id, _)| id.qid_path == qid.path)
                                .map(|(_, lease)| lease)
                        })
                        .map(|lease| (lease.generation, 0))
                })
            });
        let selector_holder = self.resume_selector;
        let mut exts =
            reply_volatility_for(&reply, vfs, reply_fid, &cap_token, lease_info);
        if matches!(reply, Msg::Rattach { .. }) && self.certified.is_some() {
            if let Some(selector) = selector_holder.as_ref() {
                exts.resume_selector = Some(selector);
            }
        }
        if read_volatile {
            exts.qid_volatility = Some(QidVolatility {
                class: VolatilityClass::Volatile.as_byte(),
                lease_gen: 0,
                granted_mode: 0,
            });
        }
        exts.page_manifest = manifest;
        let reply_handle = match &reply {
            Msg::Rattach { .. } | Msg::Rwalk { .. } | Msg::Rcreate { .. } => {
                new_fid.map(|fid| self.peek_handle(fid).to_wire()).unwrap_or(handle)
            }
            _ => handle,
        };
        let lane = if bulk_reply { MeshLane::BulkPage } else { MeshLane::Control };
        let frame = match self
            .seal_lane_outbound(lane, reply_type, tag, reply_handle, &exts, &body, now)
        {
            Ok(frame) => frame,
            Err(err) => {
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return Err(err);
            }
        };
        if let Some(receipt) = quota_charge {
            let actual = if was_tread {
                match &reply {
                    Msg::Rread { data } => Some(data.len() as u32),
                    _ => None,
                }
            } else if was_twrite {
                match &reply {
                    Msg::Rwrite { count } => Some(*count),
                    _ => None,
                }
            } else {
                None
            };
            let target = match &reply {
                Msg::Ropen { .. } => open_fid,
                Msg::Rcreate { .. } => new_fid,
                _ => None,
            };
            self.settle_receipt(receipt, actual, None, target, quota_now_ns);
        }
        Ok(alloc::vec![frame])
    }


    fn stream_congestion_refuses(&self, entry: &DeferredRequest) -> bool {
        let Msg::Tstream { flags, .. } = &entry.message else { return false };
        if *flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE) == 0 {
            return false;
        }
        let Some(fid) = entry.fid else { return false };
        let Some(meta) = self.fid_meta.get(&fid) else { return false };
        match self.quota_meta_eval(meta) {
            Ok(Some((_, _, profile, _))) => {
                profile.deny_bulk_on_congestion() || profile.is_hard_reject()
            }
            _ => false,
        }
    }

    /// Advance deferred paced requests at `now`, emitting each reply exactly
    /// once or canceling on deadline/policy change.  Never sleeps.
    #[doc(hidden)]
    pub fn poll_deferred(
        &mut self,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let now_ns = Self::quota_now_ns(now);
        let tags: Vec<u16> = self.deferred.keys().copied().collect();
        let mut replies = Vec::new();
        for tag in tags {
            let ready = self.deferred.get(&tag).is_some_and(|entry| {
                entry.deadline_ns.is_some_and(|deadline| now_ns >= deadline)
                    || now_ns >= entry.due_ns
                    || (entry.congestion && !self.quota_scales_now().heavy_congestion)
            });
            if !ready {
                continue;
            }
            let Some(entry) = self.deferred.remove(&tag) else { continue };
            let current_seq = match &self.rbac {
                Some(handle) => {
                    let node = LockNode::new();
                    handle.lock(&node).header.policy_seq
                }
                None => 0,
            };
            if entry.policy_seq != current_seq {
                self.rollback_receipt(entry.receipt, now_ns);
                replies.push(self.seal_error(entry.tag, entry.handle, "permission denied", now)?);
                continue;
            }
            if entry.congestion && self.quota_scales_now().heavy_congestion {
                if now_ns < entry.due_ns {
                    self.deferred.insert(tag, entry);
                    continue;
                }
                if self.stream_congestion_refuses(&entry) {
                    replies.extend(self.stream_error(
                        entry.tag,
                        quota_reason_ename(QuotaRejectReason::BulkDeniedOnCongestion),
                        now,
                    )?);
                    continue;
                }
            }
            if let Some(deadline) = entry.deadline_ns
                && now_ns >= deadline
            {
                self.rollback_receipt(entry.receipt, now_ns);
                replies.push(self.seal_error(entry.tag, entry.handle, "deadline expired", now)?);
                continue;
            }
            let mut frames = if matches!(&entry.message, Msg::Tstream { .. }) {
                let exts = Exts {
                    lease_fence: entry.lease_fence,
                    bulk_layout: entry.stream_bulk_layout,
                    ..Exts::default()
                };
                self.handle_stream(
                    &entry.message,
                    &exts,
                    entry.tag,
                    entry.handle,
                    false,
                    if entry.congestion { None } else { Some(entry.receipt) },
                    entry.operation_id,
                    vfs,
                    now,
                )?
            } else {
                self.dispatch_admitted_request(
                    entry.message,
                    entry.handle,
                    entry.tag,
                    entry.request_format,
                    entry.read_volatile,
                    entry.bulk_read,
                    entry.lease_fence,
                    false,
                    None,
                    Some(entry.receipt),
                    entry.operation_id,
                    now,
                    vfs,
                )?
            };
            replies.append(&mut frames);
        }
        Ok(replies)
    }

    fn seal_error(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        self.session
            .seal(wire::RERROR, tag, handle, &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)
    }

    fn seal_error_lane(
        &mut self,
        lane: MeshLane,
        tag: u16,
        handle: [u8; 8],
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        self.seal_lane_outbound(lane, wire::RERROR, tag, handle, &Exts::default(), &body, now)
    }

    fn handle_tsync(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        lease_generation: u64,
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let Some(parsed) = StatefulHandle::from_wire(&handle).ok() else {
            return self.seal_error(tag, handle, "bad fid", now);
        };
        let Some(fid) = self
            .fid_meta
            .iter()
            .find(|(_, meta)| meta.handle == parsed)
            .map(|(fid, _)| *fid)
        else {
            return self.seal_error(tag, handle, "bad fid", now);
        };
        let meta = match self.checked_fid(fid) {
            Ok(meta) => meta,
            Err(ename) => return self.seal_error(tag, handle, ename, now),
        };
        let message = Msg::Tsync { lease_generation };
        if let Err(_) = self.check_certified_for_fid(&message, fid) {
            return self.seal_error(tag, handle, "certified scope refused", now);
        }
        if self.rbac.is_some() {
            let required = PermMask::WRITE.union(PermMask::LEASE_WRITE);
            if self.check_fid_perm(&meta, required).is_err() {
                return self.seal_error(tag, handle, "permission denied", now);
            }
        }
        if self.certified.is_none() && self.negotiated_features & FEAT_BURST_FENCED_WRITES == 0 {
            return self.seal_error(tag, handle, "lease fence required", now);
        }
        if meta.lease_mode != crate::lease::LEASE_MODE_WRITE {
            return self.seal_error(tag, handle, "permission denied", now);
        }
        let fence = crate::chan::tlv::LeaseFence {
            client_id: self.client_id,
            lease_generation,
        };
        if let Err(ename) = self.validate_fence_meta(&meta, fence, false) {
            return self.seal_error(tag, handle, ename, now);
        }
        vfs.set_request_deadline(None, now);
        match vfs.sync_fid_fenced(fid, &meta.qid, lease_generation) {
            Ok(()) => self
                .session
                .seal_lane(
                    MeshLane::Metadata,
                    wire::RSYNC,
                    tag,
                    handle,
                    &Exts::default(),
                    &[],
                    now,
                )
                .map_err(|_| MntAuthError::Protocol),
            Err(ename) => self.seal_error(tag, handle, ename, now),
        }
    }
}

fn inner_header(inner: &[u8]) -> Option<Header> {
    let bytes: &[u8; HEADER_LEN] = inner.get(..HEADER_LEN)?.try_into().ok()?;
    Some(Header::decode(bytes))
}

impl ExportSession {
    fn request_lane(&self, typ: u8) -> MeshLane {
        match typ {
            wire::TREAD | wire::TWRITE if self.multipath.is_some() => MeshLane::BulkPage,
            wire::TSTREAM => MeshLane::BulkPage,
            wire::TCOMPOUND | wire::TACK | wire::RACK | wire::TSYNC | wire::RSYNC => {
                MeshLane::Metadata
            }
            _ => MeshLane::Control,
        }
    }
}

/// The `EXT_QID_VOLATILITY` record an R-message carries, when it names a
/// qid: Rwalk (the last walked element), Ropen, Rcreate or Rattach.
pub(crate) fn reply_volatility<'a>(
    reply: &Msg,
    vfs: &dyn ExportVfs,
    cap_token: &'a [u8; 32],
    lease: Option<(u64, u8)>,
) -> Exts<'a> {
    reply_volatility_for(reply, vfs, None, cap_token, lease)
}

pub(crate) fn reply_volatility_for<'a>(
    reply: &Msg,
    vfs: &dyn ExportVfs,
    fid: Option<u32>,
    cap_token: &'a [u8; 32],
    lease: Option<(u64, u8)>,
) -> Exts<'a> {
    let qid = match reply {
        Msg::Rwalk { wqid } => wqid.last(),
        Msg::Ropen { qid, .. } => Some(qid),
        Msg::Rcreate { qid, .. } => Some(qid),
        Msg::Rattach { qid } => Some(qid),
        _ => None,
    };
    let named = matches!(
        reply,
        Msg::Rwalk { .. } | Msg::Ropen { .. } | Msg::Rcreate { .. } | Msg::Rattach { .. }
    );
    let class = qid.map(|qid| match fid {
        Some(fid) => vfs.volatility_fid(fid, qid),
        None => vfs.volatility(qid),
    });
    let lease = lease.filter(|_| class != Some(VolatilityClass::Volatile));
    let (lease_gen, granted_mode) = lease.unwrap_or((0, 0));
    Exts {
        cap_token: named.then_some(cap_token),
        qid_volatility: qid.map(|_| QidVolatility {
            class: class.unwrap_or(VolatilityClass::Immutable).as_byte(),
            lease_gen,
            granted_mode,
        }),
        ..Exts::default()
    }
}

fn lease_error_words(error: LeaseError) -> &'static str {
    match error {
        LeaseError::Stale | LeaseError::NotFound => "stale",
        LeaseError::Invalid => "invalid lease generation",
        LeaseError::Permission | LeaseError::Conflict | LeaseError::Fenced => "permission denied",
        LeaseError::Table(_) => "i/o error",
    }
}

/// The base 9P operation set, shared by the sealed [`ExportSession`] and the
/// cleartext legacy gateway.  `Err` names the `Rerror` text.
pub(crate) fn dispatch_base(
    message: Msg,
    fids: &mut BTreeMap<u32, Qid>,
    vfs: &mut dyn ExportVfs,
    msize: u32,
) -> core::result::Result<(u8, Msg), &'static str> {
    let mut formats = BTreeMap::new();
    dispatch_base_format(message, fids, &mut formats, vfs, msize, OpenFormat::Ascii)
}

pub(crate) fn dispatch_base_format(
    message: Msg,
    fids: &mut BTreeMap<u32, Qid>,
    formats: &mut BTreeMap<u32, OpenFormat>,
    vfs: &mut dyn ExportVfs,
    msize: u32,
    open_format: OpenFormat,
) -> core::result::Result<(u8, Msg), &'static str> {
    let pair = match message {
            Msg::Tattach { fid, aname, .. } => {
                if fids.contains_key(&fid) {
                    return Err("fid in use");
                }
                if !aname.is_empty() {
                    return Err("bad attach aname");
                }
                let qid = vfs.attach_fid(fid, &aname)?;
                fids.insert(fid, qid);
                formats.remove(&fid);
                (wire::RATTACH, Msg::Rattach { qid })
            }
            Msg::Twalk { fid, newfid, wname } => {
                if !fids.contains_key(&fid) {
                    return Err("bad fid");
                }
                if newfid != fid && fids.contains_key(&newfid) {
                    return Err("fid in use");
                }
                let mut qids = Vec::new();
                let mut from = fids[&fid];
                if wname.is_empty() {
                    if newfid != fid {
                        from = vfs.clone_fid(fid, newfid, &from)?;
                    }
                } else {
                    for (index, name) in wname.iter().enumerate() {
                        validate_component(name)?;
                        let step_src = if index == 0 { fid } else { newfid };
                        match vfs.walk_fid(step_src, &from, newfid, name) {
                            Ok(qid) => {
                                qids.push(qid);
                                from = qid;
                            }
                            Err(ename) => {
                                if newfid != fid && index > 0 {
                                    vfs.clunk_fid(newfid, &from);
                                }
                                return Err(if ename == "permission denied" {
                                    "permission denied"
                                } else {
                                    "no such file"
                                });
                            }
                        }
                    }
                }
                fids.insert(newfid, from);
                formats.remove(&newfid);
                (wire::RWALK, Msg::Rwalk { wqid: qids })
            }
            Msg::Topen { fid, mode } => {
                let qid = fids.get(&fid).copied().ok_or("bad fid")?;
                vfs.open_fid(fid, &qid, mode, open_format)?;
                formats.insert(fid, open_format);
                (wire::ROPEN, Msg::Ropen { qid, iounit: msize })
            }
            Msg::Tcreate { fid, name, perm, mode } => {
                let Some(from) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                validate_component(&name)?;
                let qid = vfs.create_fid(fid, &from, &name, perm, mode, open_format)?;
                match vfs.open_fid(fid, &qid, mode, open_format) {
                    Ok(()) => {}
                    Err(ename) => {
                        let _ = vfs.rollback_create_fid(fid, &from, &name, &qid);
                        return Err(ename);
                    }
                }
                vfs.commit_create_fid(fid, &qid);
                fids.insert(fid, qid);
                formats.insert(fid, open_format);
                (wire::RCREATE, Msg::Rcreate { qid, iounit: msize })
            }
            Msg::Tread { fid, offset, count } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let want = count.min(msize);
                let format = formats.get(&fid).copied().unwrap_or_default();
                let data = vfs.read_fid(fid, &qid, offset, want, format)?;
                if data.len() > want as usize {
                    return Err("read exceeds requested count");
                }
                (wire::RREAD, Msg::Rread { data })
            }
            Msg::Twrite { fid, offset, data } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let count = vfs.write_fid(fid, &qid, offset, &data)?;
                (wire::RWRITE, Msg::Rwrite { count })
            }
            Msg::Tstat { fid } => {
                let qid = fids.get(&fid).copied().ok_or("bad fid")?;
                let stat = vfs.stat_fid(fid, &qid)?;
                (wire::RSTAT, Msg::Rstat { stat })
            }
            Msg::Twstat { fid, stat } => {
                let qid = fids.get(&fid).copied().ok_or("bad fid")?;
                let parsed = parse_wstat_record(&stat)?;
                let _ = parsed;
                vfs.wstat_fid(fid, &qid, &stat)?;
                (wire::RWSTAT, Msg::Rwstat)
            }
            Msg::Tclunk { fid } => {
                let qid = fids.remove(&fid).ok_or("bad fid")?;
                formats.remove(&fid);
                vfs.clunk_fid(fid, &qid);
                (wire::RCLUNK, Msg::Rclunk)
            }
            Msg::Tremove { fid } => {
                formats.remove(&fid);
                let Some(qid) = fids.remove(&fid) else {
                    return Err("bad fid");
                };
                vfs.remove_fid(fid, &qid)?;
                (wire::RREMOVE, Msg::Rremove)
            }
            _ => return Err("unsupported"),
        };
        Ok(pair)
    }

/// A pooled connection's `Tlease_revoke` sink: seals the callback on
/// `MeshLane::Control` with the hub's tag and writes it through the
/// connection's writer half.  The mesh worker shares the session and writer
/// with the hub, so a revoke from another worker can reach this client
/// without touching the pooled session.
struct SessionControlInner {
    session: Arc<Lock<ExportSession>>,
    io_w: Arc<Lock<alloc::boxed::Box<dyn MntIo + Send>>>,
    queue: OrderedControlQueue,
    now: fn() -> u64,
}

impl SessionControlInner {
    fn write_packet(&self, packet: &[u8]) -> core::result::Result<(), LeaseError> {
        let node = LockNode::new();
        let mut io = self.io_w.lock(&node);
        let written = io.write_msg(packet).map_err(|_| LeaseError::Conflict)? as usize;
        if written != packet.len() {
            return Err(LeaseError::Conflict);
        }
        Ok(())
    }

    fn send_ras_event(&self, event: RasEvent) -> core::result::Result<u16, LeaseError> {
        self.queue.run(|| {
            let (tag, packet) = {
                let node = LockNode::new();
                let mut session = self.session.lock(&node);
                session
                    .alloc_ras_callback(event, (self.now)())
                    .map_err(|_| LeaseError::Conflict)?
            };
            self.write_packet(&packet)?;
            Ok(tag)
        })
    }
}

impl crate::ras::RasSink for SessionControlInner {
    fn deliver_ras_event(&self, event: RasEvent) -> bool {
        self.send_ras_event(event).is_ok()
    }
}

/// A pooled connection's Control callback sink: lease revocations and P3
/// RAS events share one ordered seal/write queue.  The mesh worker shares
/// the session and writer with the hub, so a revoke or proactive event from
/// another worker can reach this client without touching the pooled session.
pub struct SessionControl {
    inner: Arc<SessionControlInner>,
}

impl SessionControl {
    /// Wrap a shared export session and its writer half.
    pub fn new(
        session: Arc<Lock<ExportSession>>,
        io_w: Arc<Lock<alloc::boxed::Box<dyn MntIo + Send>>>,
        now: fn() -> u64,
    ) -> SessionControl {
        let inner = Arc::new(SessionControlInner {
            session,
            io_w,
            queue: OrderedControlQueue::new("exportfs-control-queue"),
            now,
        });
        let subscribed = {
            let node = LockNode::new();
            inner.session.lock(&node).ras_subscribed()
        };
        if subscribed {
            let sink: Arc<dyn crate::ras::RasSink> = Arc::clone(&inner) as _;
            crate::ras::register_ras_sink(sink);
        }
        SessionControl { inner }
    }

    /// Seal and write one server callback under the ordered Control queue.
    pub fn send_callback(
        &self,
        kind: CallbackKind,
        tag: u16,
        message: &Msg,
    ) -> core::result::Result<(), LeaseError> {
        self.inner.queue.run(|| {
            let (_tag, packet) = {
                let node = LockNode::new();
                let mut session = self.inner.session.lock(&node);
                session
                    .seal_callback_auto_tag(kind, tag, message, (self.inner.now)())
                    .map_err(|_| LeaseError::Conflict)?
            };
            self.inner.write_packet(&packet)
        })
    }

    /// Allocate a per-session callback tag and seal+write one proactive
    /// `Tfault_event` under the same ordered Control queue as lease revokes.
    pub fn send_ras_event(&self, event: RasEvent) -> core::result::Result<u16, LeaseError> {
        self.inner.send_ras_event(event)
    }
}

impl LeaseControl for SessionControl {
    fn send_revoke(&self, tag: u16, message: &Msg) -> core::result::Result<(), LeaseError> {
        self.send_callback(CallbackKind::LeaseRevoke, tag, message)
    }
}

/// The O(1) mid-session capability revocation recheck for canonical credentials:
/// leaf and parent full certificate references, user UID, validity and epoch floor.
pub fn verify_active_cap_entry<R: Revocations + ?Sized>(
    revocations: &R,
    leaf: &Certificate,
    parent: Option<&Certificate>,
) -> core::result::Result<(), CredentialError> {
    if leaf.fields.reference.domain != revocations.domain() {
        return Err(CredentialError::DomainMismatch);
    }
    if leaf.fields.valid_from < revocations.min_valid_epoch() {
        return Err(CredentialError::BelowEpochFloor);
    }
    if revocations.is_certificate_revoked(leaf.fields.reference) {
        return Err(CredentialError::RevokedCertificate(leaf.fields.reference));
    }
    if let Some(parent) = parent {
        if parent.fields.reference.domain != revocations.domain() {
            return Err(CredentialError::DomainMismatch);
        }
        if parent.fields.valid_from < revocations.min_valid_epoch() {
            return Err(CredentialError::BelowEpochFloor);
        }
        if revocations.is_certificate_revoked(parent.fields.reference) {
            return Err(CredentialError::RevokedCertificate(parent.fields.reference));
        }
    }
    if let Subject::User(uid) = leaf.fields.subject
        && revocations.is_user_revoked(leaf.fields.reference.domain, uid)
    {
        return Err(CredentialError::RevokedUser(leaf.fields.reference.domain, uid));
    }
    Ok(())
}

/// The `ReclaimStore` adapter over an [`ExportSession`]: its FID metadata,
/// session lease view and CRL.  Phase 2 rotates each slot's handle in place
/// and swaps the reader cohort with [`ClientSet::swap_client`]; it never
/// emits a revoke and never bumps a lease generation.
struct SessionReclaimStore<'a> {
    session: &'a mut ExportSession,
    caller: ReclaimCallerCtx,
}

impl SessionReclaimStore<'_> {
    fn fid_for_handle(&self, handle: StatefulHandle) -> Option<(&u32, &FidMeta)> {
        self.session
            .fid_meta
            .iter()
            .find(|(_, meta)| meta.handle == handle)
    }
}

impl ReclaimStore for SessionReclaimStore<'_> {
    fn server_epoch(&self) -> u16 {
        self.session.reclaim_epoch
    }

    fn caller(&self) -> ReclaimCallerCtx {
        self.caller
    }

    fn crl(&self) -> Option<FreshCrl<'_>> {
        self.session.reclaim_crl.as_ref()?.fresh().ok()
    }

    fn certificates(&self, caller: ReclaimCallerCtx) -> Option<ReclaimCertificates> {
        if let Some(certs) = self.session.reclaim_certificates {
            return Some(certs);
        }
        if let Some(scope) = &self.session.certified {
            return Some(ReclaimCertificates {
                src_leaf: scope.binding.leaf,
                src_parent: scope.binding.parent,
                dst_leaf: scope.binding.leaf,
                dst_parent: scope.binding.parent,
            });
        }
        let crl = self.session.reclaim_crl.as_ref()?;
        let pin = crl.pin();
        let serial = |value: u64| Serial::new(value).ok();
        Some(ReclaimCertificates {
            src_leaf: CertificateRef {
                domain: pin.domain,
                issuer_id: pin.key.issuer_id,
                serial: serial(caller.src_cert_serial)?,
            },
            src_parent: None,
            dst_leaf: CertificateRef {
                domain: pin.domain,
                issuer_id: pin.key.issuer_id,
                serial: serial(caller.dst_cert_serial)?,
            },
            dst_parent: None,
        })
    }

    fn inspect_fid(&self, handle: StatefulHandle) -> Option<FidSnapshot> {
        let (_, meta) = self.fid_for_handle(handle)?;
        Some(FidSnapshot {
            client_id: meta.owner_client_id,
            principal_uid: meta.principal_uid,
            qid_path: meta.qid.path,
            volatility: meta.volatility,
            lease_mode: meta.lease_mode,
            lease_generation: meta.lease_generation,
        })
    }

    fn is_write_fenced(&self, handle: StatefulHandle) -> bool {
        let Some((_, meta)) = self.fid_for_handle(handle) else {
            return true;
        };
        let lease = self.session.leases.get(&meta.object_id).or_else(|| {
            self.session
                .leases
                .iter()
                .find(|(id, _)| id.qid_path == meta.qid.path)
                .map(|(_, lease)| lease)
        });
        let Some(lease) = lease else {
            return false;
        };
        let unrelated_writer = lease.exclusive.is_some_and(|writer| writer != meta.owner_client_id);
        if self.session.migration_lifecycle == MigrationLifecycle::Active {
            return unrelated_writer;
        }
        // The authorized migration quiesce/fence is expected; an unrelated
        // active writer remains a conflict.
        unrelated_writer
    }

    fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        let default = ExportObjectId::new(0, 0, qid_path);
        self.session
            .leases
            .get(&default)
            .or_else(|| {
                self.session
                    .leases
                    .iter()
                    .find(|(id, _)| id.qid_path == qid_path)
                    .map(|(_, lease)| lease)
            })
            .map(|lease| lease.generation)
    }

    fn lease_conflicts(
        &self,
        qid_path: u64,
        mode: ReclaimLeaseMode,
        client_id: u32,
        expected_generation: u64,
        migrating_readers: u32,
    ) -> bool {
        let default = ExportObjectId::new(0, 0, qid_path);
        let Some(lease) = self
            .session
            .leases
            .get(&default)
            .or_else(|| {
                self.session
                    .leases
                    .iter()
                    .find(|(id, _)| id.qid_path == qid_path)
                    .map(|(_, lease)| lease)
            })
        else {
            return true;
        };
        if lease.generation != expected_generation {
            return true;
        }
        match mode {
            ReclaimLeaseMode::None => false,
            ReclaimLeaseMode::SharedRead => {
                lease.exclusive.is_some()
                    || !lease.sharers.contains(client_id)
                    || lease.pins.get(&client_id).copied().unwrap_or(0) < migrating_readers
            }
            ReclaimLeaseMode::ExclusiveWrite => {
                lease.exclusive != Some(client_id) || !lease.sharers.is_empty()
            }
        }
    }

    fn reader_pins(&self, qid_path: u64, client_id: u32) -> u32 {
        let default = ExportObjectId::new(0, 0, qid_path);
        self.session
            .leases
            .get(&default)
            .or_else(|| {
                self.session
                    .leases
                    .iter()
                    .find(|(id, _)| id.qid_path == qid_path)
                    .map(|(_, lease)| lease)
            })
            .and_then(|lease| lease.pins.get(&client_id))
            .copied()
            .unwrap_or(0)
    }

    fn transfer_fid(&mut self, old_handle: StatefulHandle, dst_client_id: u32) -> StatefulHandle {
        let Some(fid) = meta_fid(&self.session.fid_meta, old_handle) else {
            return old_handle;
        };
        let next = if old_handle.r#gen == u16::MAX { 1 } else { old_handle.r#gen + 1 };
        let key = (old_handle.shard_id, old_handle.slot_idx);
        self.session.fid_generations.insert(key, next);
        let new_handle = StatefulHandle { r#gen: next, ..old_handle };
        if let Some(meta) = self.session.fid_meta.get_mut(&fid) {
            meta.owner_client_id = dst_client_id;
            meta.handle = new_handle;
        }
        new_handle
    }

    fn commit_reader_swap(
        &mut self,
        qid_path: u64,
        src_client_id: u32,
        dst_client_id: u32,
        keep_src: bool,
    ) {
        let key = {
            let default = ExportObjectId::new(0, 0, qid_path);
            if self.session.leases.contains_key(&default) {
                default
            } else {
                let Some(key) = self
                    .session
                    .leases
                    .keys()
                    .find(|id| id.qid_path == qid_path)
                    .copied()
                else {
                    return;
                };
                key
            }
        };
        let Some(lease) = self.session.leases.get_mut(&key) else { return };
        let remaining = lease
            .pins
            .get(&src_client_id)
            .copied()
            .unwrap_or(0)
            .saturating_sub(1);
        if remaining == 0 {
            lease.pins.remove(&src_client_id);
        } else {
            lease.pins.insert(src_client_id, remaining);
        }
        let pins = lease.pins.entry(dst_client_id).or_insert(0);
        *pins = pins.saturating_add(1);
        let _ = lease.sharers.swap_client(src_client_id, dst_client_id, keep_src);
        let lease_object = key.to_lease_object();
        if let Some(broker) = self.session.lease.clone() {
            let _ = broker.acquire_read_object(lease_object, dst_client_id, 0);
            if !keep_src {
                let _ = broker.release_object(lease_object, src_client_id);
            }
        }
    }

    fn commit_writer_swap(&mut self, qid_path: u64, src_client_id: u32, dst_client_id: u32) {
        let default = ExportObjectId::new(0, 0, qid_path);
        let key = if self.session.leases.contains_key(&default) {
            Some(default)
        } else {
            self.session
                .leases
                .keys()
                .find(|id| id.qid_path == qid_path)
                .copied()
        };
        if let Some(lease) = key.and_then(|key| self.session.leases.get_mut(&key))
            && lease.exclusive == Some(src_client_id)
        {
            lease.exclusive = Some(dst_client_id);
        }
    }
}

fn meta_fid(fids: &BTreeMap<u32, FidMeta>, handle: StatefulHandle) -> Option<u32> {
    fids.iter()
        .find(|(_, meta)| meta.handle == handle)
        .map(|(fid, _)| *fid)
}

/// Decide one plain `Treclaim`: the peer's token must match the session
/// capability (or a seam session with no token), and the handle must name
/// a fid this session still holds.  Returns the adopted handle and the
/// `Rreclaim` status (0 ok, 1 token refused, 2 unknown handle).
fn plain_reclaim(
    fid_meta: &mut BTreeMap<u32, FidMeta>,
    cap_token: &[u8; 32],
    old: &[u8; 8],
    token: &[u8; 32],
    target_epoch: u16,
) -> ([u8; 8], u16) {
    let Ok(handle) = StatefulHandle::from_wire(old) else { return (*old, 2) };
    if *cap_token != [0u8; 32] && token != cap_token {
        return (*old, 1);
    }
    let found = fid_meta
        .iter()
        .find(|(_, meta)| {
            meta.handle.slot_idx == handle.slot_idx
                && meta.handle.r#gen == handle.r#gen
                && meta.handle.shard_id == handle.shard_id
        })
        .map(|(fid, _)| *fid);
    let Some(fid) = found else { return (*old, 2) };
    let Some(meta) = fid_meta.get_mut(&fid) else { return (*old, 2) };
    meta.handle.epoch = target_epoch;
    (meta.handle.to_wire(), 0)
}

/// Encode one message body.
fn msg_body(message: &Msg) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).map_err(|_| MntAuthError::Protocol)?;
    Ok(out)
}

/// Frame one cleartext message.
fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// The `Rversion` with the D-05 `epoch[2]` tail and an optional feature mask.
fn plain_aead_rversion(
    tag: u16,
    msize: u32,
    epoch: u16,
    feature_mask: Option<FeatureMask>,
) -> core::result::Result<Vec<u8>, MntAuthError> {
    let body = msg_body(&Msg::Rversion {
        msize,
        version: crate::chan::VERSION_AEAD.to_vec(),
        epoch: Some(epoch),
        feature_mask,
    })?;
    Ok(plain_frame(wire::RVERSION, tag, &body))
}

/// The `Key` type is named in the trait re-export for callers.
pub type SessionSecret = Key;

/// An inbound connection source: the kernel listener's accepted TCP pairs,
/// or an in-memory test queue.
pub trait ConnectionListener {
    /// Accept one connection: the read and write halves of its byte stream.
    fn accept(&mut self) -> Option<(alloc::boxed::Box<dyn crate::devmnt::MntIo>, alloc::boxed::Box<dyn crate::devmnt::MntIo>)>;
}

/// Serve one accepted connection: the plain bootstrap, then sealed requests
/// until the peer closes.
pub fn serve_connection(
    listener: &mut dyn ConnectionListener,
    factotum: &mut dyn FactotumRpcChan,
    vfs: &mut dyn ExportVfs,
    epoch: u16,
    now: u64,
) -> core::result::Result<(), MntAuthError> {
    let (mut io_r, mut io_w) = listener.accept().ok_or(MntAuthError::Protocol)?;
    let default = TransportConfig::default();
    let config = TransportConfig { msize: default.msize, datagram_mesh: false, ..default };
    let mut driver = ServerBootstrapDriver::new(epoch, config);
    let msize = config.msize;
    loop {
        let frame = read_frame(&mut *io_r, msize)?;
        let (reply, session, _) = driver.on_plain_frame(&frame, factotum)?;
        write_frame(&mut *io_w, &reply)?;
        if let Some(mut session) = session {
            loop {
                let mut packet = match read_frame(&mut *io_r, session.msize()) {
                    Ok(packet) => packet,
                    Err(_) => return Ok(()),
                };
                let replies = session.handle_packet(&mut packet, vfs, now, factotum)?;
                for reply in &replies {
                    write_frame(&mut *io_w, reply)?;
                }
            }
        }
    }
}

fn read_frame(io: &mut dyn crate::devmnt::MntIo, msize: u32) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut prefix = [0u8; 4];
    read_exact(io, &mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err(MntAuthError::Protocol);
    }
    let mut frame = alloc::vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact(io, &mut frame[4..])?;
    Ok(frame)
}

fn read_exact(io: &mut dyn crate::devmnt::MntIo, buf: &mut [u8]) -> core::result::Result<(), MntAuthError> {
    let mut got = 0;
    while got < buf.len() {
        let n = io.read_some(&mut buf[got..]).map_err(|_| MntAuthError::Protocol)? as usize;
        if n == 0 {
            return Err(MntAuthError::Protocol);
        }
        got += n;
    }
    Ok(())
}

fn write_frame(io: &mut dyn crate::devmnt::MntIo, frame: &[u8]) -> core::result::Result<(), MntAuthError> {
    let n = io.write_msg(frame).map_err(|_| MntAuthError::Protocol)? as usize;
    if n != frame.len() {
        return Err(MntAuthError::Protocol);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(handle: StatefulHandle, path: &[u8], qid_path: u64) -> FidMeta {
        FidMeta {
            path: path.to_vec(),
            scope_id: 0,
            open_req_perms: PermMask::EMPTY,
            validated_policy_seq: 0,
            validated_perms: PermMask::EMPTY,
            validated_quota_id: Some(QuotaProfileId::UNLIMITED),
            opened: true,
            open_mode: 0,
            principal_uid: None,
            verified_identity: None,
            anonymous_child: None,
            owner_client_id: 1,
            qid: Qid { path: qid_path, vers: 0, typ: 0 },
            object_id: ExportObjectId::new(0, 0, qid_path),
            volatility: VolatilityClass::Immutable,
            lease_mode: 0,
            lease_generation: 0,
            handle,
            quota_fid_token: None,
            quota_domain_fid: None,
        }
    }

    #[test]
    fn plain_reclaim_adopts_the_handle_on_the_same_session() {
        let handle = StatefulHandle { slot_idx: 0, r#gen: 1, shard_id: 0, flags: 0, epoch: 0 };
        let mut_meta = meta(handle, b"/lib/namespace", 7);
        let mut fids = BTreeMap::new();
        fids.insert(0u32, mut_meta.qid);
        let mut fid_meta = BTreeMap::new();
        fid_meta.insert(0u32, mut_meta);
        let cap = [0x33u8; 32];
        let (adopted, status) =
            plain_reclaim(&mut fid_meta, &cap, &handle.to_wire(), &cap, 2);
        assert_eq!(status, 0, "the same peer reclaims its own handle");
        assert_eq!(adopted, StatefulHandle { epoch: 2, ..handle }.to_wire());
        assert_eq!(fid_meta[&0].qid.path, 7, "the fid still names its qid");
        assert_eq!(fids[&0].path, 7, "the session fid table is untouched");
    }

    #[test]
    fn plain_reclaim_refuses_a_foreign_token_and_an_unknown_handle() {
        let handle = StatefulHandle { slot_idx: 0, r#gen: 1, shard_id: 0, flags: 0, epoch: 0 };
        let mut fid_meta = BTreeMap::new();
        fid_meta.insert(0u32, meta(handle, b"/", 1));
        let cap = [0x44u8; 32];
        let (_, status) = plain_reclaim(&mut fid_meta, &cap, &handle.to_wire(), &[0x55; 32], 0);
        assert_eq!(status, 1, "a different capability token never reclaims");
        let other = StatefulHandle { slot_idx: 9, r#gen: 3, shard_id: 0, flags: 0, epoch: 0 };
        let (_, status) = plain_reclaim(&mut fid_meta, &cap, &other.to_wire(), &cap, 0);
        assert_eq!(status, 2, "a handle this session never held is refused");
        let (_, status) = plain_reclaim(&mut fid_meta, &[0u8; 32], &handle.to_wire(), &[0u8; 32], 0);
        assert_eq!(status, 0, "a seam session with no capability accepts its handle");
    }

    #[test]
    fn export_paths_reject_traversal_empty_and_non_utf8_components() {
        assert!(validate_export_path(b"/").is_ok());
        assert!(validate_export_path(b"/a/b").is_ok());
        for bad in [b"".as_slice(), b"a", b"//a", b"/a/", b"/a//b", b"/a/../b", b"/a/./b", b"/a\0b", b"/\xff"] {
            assert!(validate_export_path(bad).is_err(), "{bad:?}");
        }
        let long = alloc::vec![b'x'; MAX_EXPORT_NAME_LEN + 1];
        for bad in [b"".as_slice(), b".", b"..", b"a/b", b"a\0b", long.as_slice()] {
            assert!(validate_component(bad).is_err(), "{bad:?}");
        }
        assert!(validate_component(b"file").is_ok());
    }

    fn wstat_fixture(name: &[u8], length: u64) -> Vec<u8> {
        let mut record = alloc::vec![0u8; 41];
        record[33..41].copy_from_slice(&length.to_le_bytes());
        for field in [name, b"", b"", b""] {
            record.extend_from_slice(&(field.len() as u16).to_le_bytes());
            record.extend_from_slice(field);
        }
        let size = (record.len() - 2) as u16;
        record[0..2].copy_from_slice(&size.to_le_bytes());
        record
    }

    #[test]
    fn wstat_parser_requires_exact_record_and_extracts_rename_and_length() {
        let record = wstat_fixture(b"moved", 12);
        let parsed = parse_wstat_record(&record).expect("valid wstat");
        assert_eq!(parsed.name, b"moved");
        assert_eq!(parsed.length, Some(12));
        let sentinel = wstat_fixture(b"", u64::MAX);
        let parsed = parse_wstat_record(&sentinel).expect("sentinel wstat");
        assert!(parsed.name.is_empty());
        assert_eq!(parsed.length, None);
        let mut trailing = record.clone();
        trailing.push(0);
        assert!(parse_wstat_record(&trailing).is_err());
        assert!(parse_wstat_record(&record[..record.len() - 1]).is_err());
        assert!(parse_wstat_record(&wstat_fixture(b"../x", 1)).is_err());
    }

    #[test]
    fn create_reservations_serialize_and_release_on_drop() {
        let key = CreateReservationKey {
            dev: 99,
            devno: 7,
            parent_qid_path: 1234,
            name: b"serialized".to_vec(),
        };
        let mut first = CreateReservation::acquire(key.clone()).expect("first reservation");
        assert!(CreateReservation::acquire(key.clone()).is_err());
        let other = CreateReservationKey { name: b"other".to_vec(), ..key.clone() };
        assert!(CreateReservation::acquire(other).is_ok());
        first.release();
        assert!(CreateReservation::acquire(key).is_ok());
    }
}

#[cfg(test)]
mod successor_resume_tests {
    use super::*;
    use crate::chan::msg::{self, Msg};
    use crate::chan::transport::{Role, Session, TransportConfig};
    use crate::chan::wire::{self, Unverified};
    use crate::chan::NOTAG;
    use crate::dat::{ORDWR, OREAD, Qid};
    use crate::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
    use crate::fid::StatefulHandle;
    use crate::lease::{
        set_lease_wait_hook, LeaseControl, LeaseError, LeaseHub, LeaseTable, LEASE_ACK_ACCEPTED,
        LEASE_MODE_READ, LEASE_MODE_WRITE,
    };
    use crate::mcslock::{Lock, LockNode};
    use core::sync::atomic::{AtomicU64, Ordering};
    use crypto::identity::{
        CertificateRef, Domain, IssuerId, Principal, Serial, Uid,
    };
    use crypto::key::Key;
    use ds::tpht::store::BoxedStore;
    use r9_rbac::wire::scope_path_hash64;
    use r9_rbac::{
        DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord,
        ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
    };

    const SECRET: [u8; 32] = [0x55; 32];

    struct TestFactotum {
        cap: [u8; 32],
    }

    impl FactotumRpcChan for TestFactotum {
        fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
            Ok(b"server exchange bytes".to_vec())
        }
        fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
            Ok(Key::from_bytes(SECRET))
        }
        fn cap_token(&mut self) -> Option<[u8; 32]> {
            Some(self.cap)
        }
    }

    fn body(message: &Msg) -> Vec<u8> {
        let mut out = Vec::new();
        msg::encode_body(message, &mut out).expect("message encodes");
        out
    }

    fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(7 + body.len());
        out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
        out.push(typ);
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    fn new_session(cap: [u8; 32]) -> (ExportSession, Session) {
        let mut server = ServerBootstrapDriver::new(9, TransportConfig::default());
        let mut factotum = TestFactotum { cap };
        let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
        let tversion = plain_frame(
            wire::TVERSION,
            NOTAG,
            &body(&Msg::Tversion {
                msize: 8192,
                version: crate::chan::VERSION_AEAD.to_vec(),
                feature_mask: None,
            }),
        );
        client.absorb(&tversion);
        let (rversion, _, _) = server.on_plain_frame(&tversion, &mut factotum).unwrap();
        client.absorb(&rversion);
        let tauth = plain_frame(
            wire::TAUTH,
            1,
            &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
        );
        client.absorb(&tauth);
        let (rauth, _, _) = server.on_plain_frame(&tauth, &mut factotum).unwrap();
        client.absorb(&rauth);
        let twrite = plain_frame(
            wire::TWRITE,
            2,
            &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
        );
        client.absorb(&twrite);
        let (rwrite, _, _) = server.on_plain_frame(&twrite, &mut factotum).unwrap();
        client.absorb(&rwrite);
        let tread = plain_frame(
            wire::TREAD,
            3,
            &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }),
        );
        client.absorb(&tread);
        let (rread, session, _) = server.on_plain_frame(&tread, &mut factotum).unwrap();
        client.absorb(&rread);
        let session = *session.expect("session");
        let secret = factotum.session_secret().unwrap();
        (session, client.finish(secret))
    }

    fn rpc(
        client: &mut Session,
        server: &mut ExportSession,
        vfs: &mut dyn ExportVfs,
        typ: u8,
        tag: u16,
        exts: &Exts<'_>,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<(Msg, Option<[u8; 32]>), MntAuthError> {
        let mut packet = client
            .seal(typ, tag, [0u8; 8], exts, &body(message), now)
            .expect("client seals");
        let mut factotum = TestFactotum { cap: [0u8; 32] };
        let replies = server.handle_packet(&mut packet, vfs, now, &mut factotum)?;
        let mut reply = replies.into_iter().next().expect("server replies");
        let verified = client
            .open(Unverified::new(&mut reply, 8192).expect("frame"), now)
            .expect("client opens");
        let reply_exts = if verified.header().ext_mask == 0 {
            Exts::default()
        } else {
            tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("reply tlv")
        };
        let selector = reply_exts.resume_selector.copied();
        let message = msg::decode_body(verified.header().typ, verified.body()).expect("decode");
        Ok((message, selector))
    }

    struct AllowAuthority;

    impl ExportAuthority for AllowAuthority {
        fn current(&self, _binding: &CertifiedExport) -> bool {
            true
        }
        fn permits(&self, binding: &CertifiedExport, _base: &[u8], message: &Msg) -> bool {
            match message {
                Msg::Tattach { uname, aname, .. } => {
                    uname == &binding.user && aname.is_empty()
                }
                _ => true,
            }
        }
    }

    fn uid(value: u64) -> Uid {
        Uid::new(value).unwrap()
    }

    fn binding(uid_value: u64, peer: [u8; 16]) -> CertifiedExport {
        let domain = Domain::from_name("test");
        CertifiedExport {
            origin: Principal::User(domain, uid(uid_value)),
            mapped: Principal::User(domain, uid(uid_value)),
            leaf: CertificateRef {
                domain,
                issuer_id: IssuerId::new([1; 16]).unwrap(),
                serial: Serial::new(uid_value).unwrap(),
            },
            parent: None,
            effective_digest: [3; 32],
            peer,
            user: b"alice".to_vec(),
            epoch: 1,
            sequence: 7,
        }
    }

    fn install_certified(
        session: &mut ExportSession,
        binding: CertifiedExport,
        cap: [u8; 32],
    ) {
        let Principal::User(_, user_uid) = binding.origin else { panic!("user") };
        let identity = VerifiedIdentity::domain_member(0, user_uid, user_uid, 7);
        session.set_peer(Some(binding.peer), Some(cap));
        session.set_verified_identity(identity).unwrap();
        session.certified = Some(certified::Scope::for_test(
            binding,
            Arc::new(AllowAuthority),
            0,
            IdSet64::new(),
        ));
    }

    fn fid_meta_for(path: &[u8], qid: Qid, handle: StatefulHandle) -> FidMeta {
        FidMeta {
            path: path.to_vec(),
            scope_id: 0,
            open_req_perms: PermMask::READ.union(PermMask::WRITE),
            validated_policy_seq: 7,
            validated_perms: PermMask::ALL_V1,
            validated_quota_id: Some(QuotaProfileId::UNLIMITED),
            opened: true,
            open_mode: 0,
            principal_uid: Some(uid(1001)),
            verified_identity: Some(VerifiedIdentity::domain_member(
                0,
                uid(1001),
                uid(1001),
                7,
            )),
            anonymous_child: None,
            owner_client_id: 1,
            qid,
            object_id: ExportObjectId::new(0, 0, qid.path),
            volatility: VolatilityClass::Immutable,
            lease_mode: 0,
            lease_generation: 0,
            handle,
            quota_fid_token: None,
            quota_domain_fid: None,
        }
    }

    struct TestAdopter {
        expected: [u8; 32],
        rotated: [u8; 32],
        calls: core::sync::atomic::AtomicUsize,
        fail: bool,
    }

    impl ResumeAdopter for TestAdopter {
        fn adopt_resume(
            &self,
            session: &mut ExportSession,
            _binding: &CertifiedExport,
            selector: [u8; 32],
            _now: u64,
        ) -> crate::Result<ResumedExport> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if selector != self.expected {
                return Err("selector mismatch");
            }
            if self.fail {
                return Err("selector expired");
            }
            session.clear_resume_selector();
            Ok(ResumedExport {
                vfs: alloc::boxed::Box::new(SimpleVfs::new()),
                selector: self.rotated,
            })
        }
    }

    #[test]
    fn adoption_rejects_identity_binding_and_populated_mismatches_and_preserves_state() {
        let b = binding(1001, [0x21; 16]);
        let cap = [0x44; 32];
        let authority: Arc<dyn ExportAuthority> = Arc::new(AllowAuthority);
        let table = Arc::new(PrincipalMeterTable::new());

        // Missing certification on either side.
        let (mut target, _c) = new_session(cap);
        let (detached, _c) = new_session(cap);
        assert_eq!(
            target.adopt_certified_export_state(detached).err(),
            Some("exportfs: certified identity required")
        );

        // Binding mismatch.
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, b.clone(), cap);
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, binding(1002, [0x21; 16]), cap);
        assert_eq!(
            target.adopt_certified_export_state(detached).err(),
            Some("certified identity mismatch")
        );

        // Identity mismatch under the same binding.
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, b.clone(), cap);
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, b.clone(), cap);
        detached.set_verified_identity(VerifiedIdentity::domain_member(
            0,
            uid(1002),
            uid(1002),
            7,
        ))
        .unwrap();
        assert_eq!(
            target.adopt_certified_export_state(detached).err(),
            Some("certified identity mismatch")
        );

        // Target must be empty.
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, b.clone(), cap);
        target.fids.insert(9, Qid { path: 9, vers: 0, typ: 0 });
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, b.clone(), cap);
        assert_eq!(
            target.adopt_certified_export_state(detached).err(),
            Some("exportfs: session state already populated")
        );

        // Valid transfer preserves FIDs, metadata, formats, leases and debt table.
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, b.clone(), cap);
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, b.clone(), cap);
        let qid = Qid { path: 77, vers: 3, typ: 0 };
        let handle = StatefulHandle { slot_idx: 2, r#gen: 1, shard_id: 0, flags: 0, epoch: 9 };
        detached.fids.insert(2, qid);
        detached
            .fid_meta
            .insert(2, fid_meta_for(b"/hello", qid, handle));
        detached.open_formats.insert(2, OpenFormat::BINARY_V1);
        let object = ExportObjectId::new(0, 0, 77);
        detached.leases.insert(
            object,
            SessionLease {
                generation: 5,
                exclusive: None,
                sharers: ClientSet::new(),
                pins: BTreeMap::new(),
            },
        );
        detached.quota_table = Some(Arc::clone(&table));
        detached.state_generation = 4;
        target.adopt_certified_export_state(detached).expect("adopt");
        let got = target.fids.get(&2).expect("fid");
        assert_eq!((got.path, got.vers, got.typ), (qid.path, qid.vers, qid.typ));
        assert_eq!(target.fid_meta.get(&2).unwrap().path, b"/hello");
        assert_eq!(target.open_formats.get(&2).copied(), Some(OpenFormat::BINARY_V1));
        assert_eq!(target.leases.get(&object).unwrap().generation, 5);
        assert!(target.quota_table.as_ref().is_some_and(|t| Arc::ptr_eq(t, &table)));
        assert!(target.state_generation >= 4);
        assert_eq!(target.resume_selector(), None);
        let _ = authority;
    }

    #[test]
    fn resume_selector_adopts_handshake_rotates_and_rejects_bad_contexts() {
        let b = binding(1001, [0x31; 16]);
        let cap = [0x45; 32];
        let old_selector = [0x11; 32];
        let rotated = [0x99; 32];
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        let adopter = Arc::new(TestAdopter {
            expected: old_selector,
            rotated,
            calls: core::sync::atomic::AtomicUsize::new(0),
            fail: false,
        });
        server.set_resume_adopter(Arc::clone(&adopter) as Arc<dyn ResumeAdopter>);
        let mut vfs = SimpleVfs::new();
        let attach = Msg::Tattach {
            fid: 5,
            afid: u32::MAX,
            uname: b"alice".to_vec(),
            aname: Vec::new(),
        };
        let exts = Exts {
            cap_token: Some(&cap),
            resume_selector: Some(&old_selector),
            ..Exts::default()
        };
        let (reply, selector) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &attach, 0)
                .expect("adoption replies");
        match reply {
            Msg::Rattach { qid } => {
                let root = SimpleVfs::new().root_qid();
                assert_eq!((qid.path, qid.vers, qid.typ), (root.path, root.vers, root.typ));
            }
            other => panic!("expected Rattach, got {other:?}"),
        }
        assert_eq!(selector, Some(rotated));
        assert_eq!(server.resume_selector(), Some(rotated));
        assert_eq!(adopter.calls.load(Ordering::Relaxed), 1);
        assert!(server.fids.is_empty(), "pure adoption handshake installs no fid");
        assert!(server.fid_meta.is_empty());
        let adopted = server.take_adopted_vfs().expect("adopted vfs");
        let adopted_root = adopted.root_qid();
        let root = SimpleVfs::new().root_qid();
        assert_eq!(
            (adopted_root.path, adopted_root.vers, adopted_root.typ),
            (root.path, root.vers, root.typ)
        );
        assert!(!server.has_adopted_vfs());

        // Nonempty aname is rejected without calling the adopter.
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        let adopter = Arc::new(TestAdopter {
            expected: old_selector,
            rotated,
            calls: core::sync::atomic::AtomicUsize::new(0),
            fail: false,
        });
        server.set_resume_adopter(Arc::clone(&adopter) as Arc<dyn ResumeAdopter>);
        let bad_attach = Msg::Tattach {
            fid: 5,
            afid: u32::MAX,
            uname: b"alice".to_vec(),
            aname: b"x".to_vec(),
        };
        let (reply, _) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &bad_attach, 0)
                .expect("error reply");
        match reply {
            Msg::Rerror { ename } => assert_eq!(ename, b"bad attach aname"),
            other => panic!("expected Rerror, got {other:?}"),
        }
        assert_eq!(adopter.calls.load(Ordering::Relaxed), 0);
        assert_eq!(server.resume_selector(), None);

        // Adopter rejection is returned as an Rerror.
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        let fail_adopter = Arc::new(TestAdopter {
            expected: old_selector,
            rotated,
            calls: core::sync::atomic::AtomicUsize::new(0),
            fail: true,
        });
        server.set_resume_adopter(Arc::clone(&fail_adopter) as Arc<dyn ResumeAdopter>);
        let (reply, _) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &attach, 0)
                .expect("error reply");
        match reply {
            Msg::Rerror { ename } => assert_eq!(ename, b"selector expired"),
            other => panic!("expected Rerror, got {other:?}"),
        }
        assert_eq!(server.resume_selector(), None);

        // A non-rotated selector is refused.
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        let same_adopter = Arc::new(TestAdopter {
            expected: old_selector,
            rotated: old_selector,
            calls: core::sync::atomic::AtomicUsize::new(0),
            fail: false,
        });
        server.set_resume_adopter(same_adopter as Arc<dyn ResumeAdopter>);
        let (reply, _) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &attach, 0)
                .expect("error reply");
        match reply {
            Msg::Rerror { ename } => assert_eq!(ename, b"resume selector invalid"),
            other => panic!("expected Rerror, got {other:?}"),
        }

        // Selector on non-Tattach is rejected.
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        let stat = Msg::Tstat { fid: 1 };
        let stat_exts = Exts { resume_selector: Some(&old_selector), ..Exts::default() };
        assert!(rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TSTAT,
            9,
            &stat_exts,
            &stat,
            0
        )
        .is_err());

        // Selector on an uncertified session is rejected.
        let (mut plain, mut plain_client) = new_session(cap);
        let plain_exts = Exts { resume_selector: Some(&old_selector), ..Exts::default() };
        assert!(rpc(
            &mut plain_client,
            &mut plain,
            &mut vfs,
            wire::TATTACH,
            1,
            &plain_exts,
            &attach,
            0
        )
        .is_err());
    }

    fn policy(seq: u64, allow: PermMask) -> DecodedPolicy {
        let domain_hash = [0u8; 16];
        let scopes = alloc::vec![ScopeRecord {
            scope_id: 0,
            parent_scope_id: 0,
            canon_path: "/".to_string(),
            path_hash64: scope_path_hash64(&domain_hash, "/"),
            scope_mode: ScopeMode::ExplicitAcl,
            stateless_epoch: 1,
            flags: 0,
        }];
        let rules = alloc::vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }];
        let principals = alloc::vec![PrincipalRecord {
            provider_slot: 0,
            flags: 1,
            uid: uid(1001),
            mapped_uid: uid(1001),
            projected_groups: IdSet64::new(),
            active_roles: alloc::vec![1],
            overrides: Vec::new(),
        }];
        let quota = QuotaPolicy::default();
        DecodedPolicy {
            header: DecodedRbacHeader {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 0,
                anon_perm_ceiling: PermMask::EMPTY,
                anon_flags: 0,
                anon_role_id: None,
                domain_hash,
                provider_count: 1,
                claim_count: 0,
                scope_count: 1,
                rule_count: 1,
                principal_count: 1,
                projection_count: 0,
                quota_profile_count: quota.profiles.len() as u32,
                quota_binding_count: quota.bindings.len() as u32,
                arena_byte_len: 0,
                issuer_id: IssuerId::new([1; 16]).unwrap(),
                body_blake3: [0u8; 32],
                ed25519_sig: [0u8; 64],
            },
            providers: alloc::vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes,
            scope_role_rules: rules,
            principals,
            projections: Vec::new(),
            quota,
            directory: DirectoryLabels {
                sequence: 1,
                digest: [0u8; 32],
                user_labels: Vec::new(),
                group_labels: Vec::new(),
                block_len: 56,
            },
        }
    }

    fn policy_handle(policy: DecodedPolicy) -> RbacPolicyHandle {
        Arc::new(Lock::new("successor-test-policy", policy))
    }

    fn open_write_fid(
        client: &mut Session,
        server: &mut ExportSession,
        vfs: &mut SimpleVfs,
    ) {
        let reply = rpc(
            client,
            server,
            vfs,
            wire::TATTACH,
            1,
            &Exts::default(),
            &Msg::Tattach {
                fid: 1,
                afid: 0,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rattach { .. }), "attach reply: {reply:?}");
        let reply = rpc(
            client,
            server,
            vfs,
            wire::TWALK,
            2,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 2, wname: alloc::vec![b"hello".to_vec()] },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rwalk { .. }));
        let reply = rpc(
            client,
            server,
            vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: ORDWR as u8 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Ropen { .. }));
    }

    type Hub = LeaseHub<BoxedStore<8>>;

    struct AutoAck {
        hub: Arc<Hub>,
        client: u32,
    }

    impl LeaseControl for AutoAck {
        fn send_revoke(&self, _tag: u16, message: &Msg) -> Result<(), LeaseError> {
            if let Msg::TleaseRevoke { qid_path, lease_gen, .. } = message {
                let _ = self.hub.validate_revoke_ack(
                    *qid_path,
                    self.client,
                    *lease_gen,
                    LEASE_ACK_ACCEPTED,
                );
            }
            Ok(())
        }
    }

    fn ack_now() -> u64 {
        1_000_000
    }

    static TIMEOUT_CLOCK: AtomicU64 = AtomicU64::new(20_000);
    fn timeout_now() -> u64 {
        TIMEOUT_CLOCK.fetch_add(6_000, Ordering::Relaxed)
    }
    fn yield_wait() {
        std::thread::yield_now();
    }

    #[test]
    fn create_on_open_fid_is_rejected_without_touching_lease_or_file() {
        let policy_arc = policy_handle(policy(7, PermMask::ALL_V1));
        let (mut server, mut client) = new_session([0; 32]);
        server.set_rbac_policy(Arc::clone(&policy_arc));
        server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
        server
            .set_verified_identity(VerifiedIdentity::domain_member(
                0,
                uid(1001),
                uid(1001),
                7,
            ))
            .unwrap();
        let hub = Arc::new(Hub::new(LeaseTable::new(64).expect("table")));
        let broker: Arc<dyn LeaseBroker> = hub.clone();
        server.set_lease(broker, 1, ack_now);
        hub.register(1, Arc::new(AutoAck { hub: Arc::clone(&hub), client: 1 }));
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"hello", b"hello");
        open_write_fid(&mut client, &mut server, &mut vfs);
        let before = server.fid_lease_info(2);
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TCREATE,
            4,
            &Exts::default(),
            &Msg::Tcreate {
                fid: 2,
                name: b"should-not-exist".to_vec(),
                perm: 0o600,
                mode: ORDWR as u8,
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rerror { .. }), "create on open fid: {:?}", reply);
        assert_eq!(server.fid_lease_info(2), before, "open lease metadata unchanged");
        let walk = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWALK,
            5,
            &Exts::default(),
            &Msg::Twalk {
                fid: 1,
                newfid: 3,
                wname: alloc::vec![b"should-not-exist".to_vec()],
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(walk, Msg::Rerror { .. }), "rejected create created nothing");
        let probe = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWRITE,
            6,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(probe, Msg::Rwrite { count: 1 }), "open fid still usable: {:?}", probe);
    }

    #[test]
    fn successor_demotes_write_updates_metadata_preserves_debt_and_fences_timeout() {
        let old_allow = PermMask::ALL_V1;
        let read_only = PermMask::WALK
            .union(PermMask::READ)
            .union(PermMask::STAT)
            .union(PermMask::LEASE_READ);
        let policy_arc = policy_handle(policy(7, old_allow));
        let (mut server, mut client) = new_session([0; 32]);
        server.set_rbac_policy(Arc::clone(&policy_arc));
        let table = Arc::new(PrincipalMeterTable::new());
        server.set_quota_table(Arc::clone(&table));
        server
            .set_verified_identity(VerifiedIdentity::domain_member(
                0,
                uid(1001),
                uid(1001),
                7,
            ))
            .unwrap();
        let hub = Arc::new(Hub::new(LeaseTable::new(64).expect("table")));
        let broker: Arc<dyn LeaseBroker> = hub.clone();
        server.set_lease(broker, 1, ack_now);
        hub.register(1, Arc::new(AutoAck { hub: Arc::clone(&hub), client: 1 }));
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"hello", b"hello");
        open_write_fid(&mut client, &mut server, &mut vfs);
        assert_eq!(server.fid_lease_info(2), Some((1, LEASE_MODE_WRITE, 1)));
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWRITE,
            4,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data: b"data".to_vec() },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rwrite { .. }));
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            5,
            &Exts::default(),
            &Msg::Tread { fid: 2, offset: 0, count: 4 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rread { .. }));

        let identity = VerifiedIdentity::domain_member(0, uid(1001), uid(1001), 7);
        let scales = ClassFeedbackScales::nominal();
        let before = table.snapshot(&identity, &scales, 1_000).expect("meter");
        assert_eq!(before.open_fids, 1);
        let debt_before = before.byte_tat_ns;

        // CRL/quota-only successor preserves the lease generation.
        let mut neutral = policy(8, old_allow);
        if let Some(profile) = neutral.quota.profiles.first_mut() {
            profile.sustained_bps = 500_000;
            profile.max_stateful_fids = 1;
        }
        let disposition = server
            .recheck_successor(&neutral, &mut vfs, 1_000_000)
            .expect("neutral successor");
        assert_eq!(disposition, SuccessorDisposition::Survived);
        assert_eq!(server.fid_lease_info(2), Some((1, LEASE_MODE_WRITE, 1)));
        let mid = table.snapshot(&identity, &scales, 1_000).expect("meter");
        assert_eq!(mid.open_fids, 1);
        assert_eq!(mid.byte_tat_ns, debt_before);

        let staged = policy(9, read_only);
        let disposition = server
            .recheck_successor(&staged, &mut vfs, 1_000_000)
            .expect("demoting successor");
        assert_eq!(disposition, SuccessorDisposition::Demoted);
        assert_eq!(server.fid_lease_info(2), Some((2, LEASE_MODE_READ, 1)));
        assert!(vfs.sync_count() >= 1, "demotion flushes dirty state first");
        let meta = server.fid_meta.get(&2).expect("fid meta");
        assert!(meta.open_req_perms.contains(PermMask::READ));
        assert!(!meta.open_req_perms.contains(PermMask::WRITE));
        assert_eq!(meta.validated_policy_seq, 9);
        assert_eq!(meta.validated_perms, read_only);
        assert!(meta.quota_fid_token.is_some(), "FID quota token stays balanced");
        let after = table.snapshot(&identity, &scales, 1_000).expect("meter");
        assert_eq!(after.open_fids, 1);
        assert_eq!(after.byte_tat_ns, debt_before, "debt preserved");
        assert!(Arc::ptr_eq(server.quota_table.as_ref().unwrap(), &table));

        {
            let node = LockNode::new();
            *policy_arc.lock(&node) = staged.clone();
        }
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREAD,
            6,
            &Exts::default(),
            &Msg::Tread { fid: 2, offset: 0, count: 4 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rread { .. }), "read survives demotion");
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWRITE,
            7,
            &Exts::default(),
            &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
            0,
        )
        .unwrap()
        .0;
        match reply {
            Msg::Rerror { ename } => assert_eq!(ename, b"permission denied"),
            other => panic!("expected permission denied, got {other:?}"),
        }

        // Silent writer times out: only that client is fenced and loses write authority.
        set_lease_wait_hook(yield_wait);
        let (mut silent_server, mut silent_client) = new_session([0; 32]);
        let silent_policy = policy_handle(policy(7, old_allow));
        silent_server.set_rbac_policy(Arc::clone(&silent_policy));
        silent_server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
        silent_server
            .set_verified_identity(VerifiedIdentity::domain_member(
                0,
                uid(1001),
                uid(1001),
                7,
            ))
            .unwrap();
        let silent_hub = Arc::new(Hub::new(LeaseTable::new(64).expect("table")));
        let silent_broker: Arc<dyn LeaseBroker> = silent_hub.clone();
        silent_server.set_lease(silent_broker, 2, timeout_now);
        let mut silent_vfs = SimpleVfs::new();
        silent_vfs.add_file(b"hello", b"hello");
        open_write_fid(&mut silent_client, &mut silent_server, &mut silent_vfs);
        assert_eq!(silent_server.fid_lease_info(2), Some((1, LEASE_MODE_WRITE, 2)));
        let disposition = silent_server
            .recheck_successor(&policy(9, read_only), &mut silent_vfs, 20_000)
            .expect("timeout successor");
        assert_eq!(disposition, SuccessorDisposition::Fenced);
        assert!(silent_hub.is_client_fenced(2));
        let info = silent_server.fid_lease_info(2).expect("info");
        assert_eq!(info.1, 0, "fenced writer loses write lease mode");
        assert!(info.0 > 1, "fence bumps generation");
    }
    #[test]
    fn normal_rattach_emits_resume_selector_only_when_set() {
        let b = binding(1001, [0x41; 16]);
        let cap = [0x47; 32];
        let selector = [0x77; 32];
        let mut vfs = SimpleVfs::new();
        let attach = Msg::Tattach {
            fid: 1,
            afid: u32::MAX,
            uname: b"alice".to_vec(),
            aname: Vec::new(),
        };
        let exts = Exts { cap_token: Some(&cap), ..Exts::default() };
        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b.clone(), cap);
        server.set_resume_selector(selector);
        let (reply, emitted) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &attach, 0)
                .expect("attach");
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(emitted, Some(selector));
        assert_eq!(server.resume_selector(), Some(selector));

        let (mut server, mut client) = new_session(cap);
        install_certified(&mut server, b, cap);
        let (reply, emitted) =
            rpc(&mut client, &mut server, &mut vfs, wire::TATTACH, 1, &exts, &attach, 0)
                .expect("attach");
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(emitted, None);
    }

    #[test]
    fn successor_identity_or_mapping_change_requires_close() {
        let old_allow = PermMask::ALL_V1;
        let policy_arc = policy_handle(policy(7, old_allow));
        let (mut server, _client) = new_session([0; 32]);
        server.set_rbac_policy(policy_arc);
        server
            .set_verified_identity(VerifiedIdentity::domain_member(
                0,
                uid(1001),
                uid(1001),
                7,
            ))
            .unwrap();
        let mut vfs = SimpleVfs::new();
        let mut staged = policy(8, old_allow);
        staged.principals[0].mapped_uid = uid(2002);
        let disposition = server
            .recheck_successor(&staged, &mut vfs, 1_000_000)
            .expect("recheck");
        assert!(disposition.requires_close(), "mapping change must close session");
        assert!(matches!(disposition, SuccessorDisposition::Close(_)));
    }

    #[derive(Default)]
    struct RecordingHook {
        changed: std::sync::Mutex<
            Vec<(u32, u32, Vec<u8>, u16, ExportObjectId, u64, u8)>,
        >,
        removed: std::sync::Mutex<Vec<(u32, u32)>>,
    }

    impl FidMetadataHook for RecordingHook {
        fn fid_metadata_changed(
            &self,
            client_id: u32,
            fid: u32,
            path: &[u8],
            scope_id: u16,
            object: ExportObjectId,
            lease_generation: u64,
            lease_mode: u8,
        ) {
            self.changed.lock().unwrap().push((
                client_id,
                fid,
                path.to_vec(),
                scope_id,
                object,
                lease_generation,
                lease_mode,
            ));
        }

        fn fid_metadata_removed(&self, client_id: u32, fid: u32) {
            self.removed.lock().unwrap().push((client_id, fid));
        }
    }

    #[derive(Default)]
    struct MockRenameState {
        attempts: core::sync::atomic::AtomicUsize,
        prepared: std::sync::Mutex<Vec<(u32, u32, Vec<u8>, Vec<u8>, u16, u16)>>,
        commits: core::sync::atomic::AtomicUsize,
        aborts: core::sync::atomic::AtomicUsize,
        fail_prepare: bool,
    }

    struct MockRenameCoordinator {
        state: Arc<MockRenameState>,
    }

    struct MockRenameTx {
        state: Arc<MockRenameState>,
    }

    impl RenameTransaction for MockRenameTx {
        fn commit(self: Box<Self>) -> crate::Result<()> {
            self.state.commits.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn abort(self: Box<Self>) {
            self.state.aborts.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl RenameCoordinator for MockRenameCoordinator {
        fn prepare_rename<'a>(
            &'a self,
            request: &RenameRequest<'_>,
        ) -> crate::Result<Box<dyn RenameTransaction + 'a>> {
            self.state.attempts.fetch_add(1, Ordering::Relaxed);
            if self.state.fail_prepare {
                return Err("rename gate busy");
            }
            self.state.prepared.lock().unwrap().push((
                request.client_id,
                request.fid,
                request.old_path.to_vec(),
                request.new_path.to_vec(),
                request.new_scope_id,
                request.new_parent_scope_id,
            ));
            Ok(Box::new(MockRenameTx { state: Arc::clone(&self.state) }))
        }
    }

    fn wstat_fixture(name: &[u8], length: u64) -> Vec<u8> {
        let mut record = alloc::vec![0u8; 41];
        record[33..41].copy_from_slice(&length.to_le_bytes());
        for field in [name, b"", b"", b""] {
            record.extend_from_slice(&(field.len() as u16).to_le_bytes());
            record.extend_from_slice(field);
        }
        let size = (record.len() - 2) as u16;
        record[0..2].copy_from_slice(&size.to_le_bytes());
        record
    }

    #[test]
    fn adoption_allows_successor_binding_rotation_and_preserves_detached_registration() {
        let b = binding(1001, [0x51; 16]);
        let mut fresh_b = b.clone();
        fresh_b.epoch = 9;
        fresh_b.sequence = 88;
        let cap = [0x46; 32];
        let detached_hub = Arc::new(Hub::new(LeaseTable::new(64).expect("hub")));
        let detached_broker: Arc<dyn LeaseBroker> = detached_hub.clone();
        let fresh_hub = Arc::new(Hub::new(LeaseTable::new(64).expect("hub")));
        let fresh_broker: Arc<dyn LeaseBroker> = fresh_hub.clone();
        let detached_table = Arc::new(PrincipalMeterTable::new());
        let fresh_table = Arc::new(PrincipalMeterTable::new());
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, fresh_b.clone(), cap);
        target.set_lease(fresh_broker, 20, timeout_now);
        target.set_quota_table(Arc::clone(&fresh_table));
        let hook = Arc::new(RecordingHook::default());
        target.set_fid_metadata_hook(Arc::clone(&hook) as Arc<dyn FidMetadataHook>);
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, b.clone(), cap);
        detached.set_lease(detached_broker.clone(), 10, ack_now);
        detached.set_quota_table(Arc::clone(&detached_table));
        let qid = Qid { path: 77, vers: 1, typ: 0 };
        let handle = StatefulHandle { slot_idx: 2, r#gen: 1, shard_id: 0, flags: 0, epoch: 9 };
        detached.fids.insert(2, qid);
        detached
            .fid_meta
            .insert(2, fid_meta_for(b"/hello", qid, handle));
        detached.fid_meta.get_mut(&2).unwrap().owner_client_id = 10;
        target.adopt_certified_export_state(detached).expect("successor adopt");
        let retained = target.certified_binding().expect("binding");
        assert_eq!(retained.epoch, 9, "fresh epoch is kept");
        assert_eq!(retained.sequence, 88, "fresh sequence is kept");
        assert_eq!(target.client_id(), 10, "detached client id is preserved");
        assert!((target.lease_now)() == ack_now(), "detached lease clock is preserved");
        assert!(Arc::ptr_eq(target.lease.as_ref().unwrap(), &detached_broker));
        assert!(target.quota_table.as_ref().is_some_and(|t| Arc::ptr_eq(t, &detached_table)));
        assert_eq!(target.fid_meta.get(&2).unwrap().owner_client_id, 10);
        assert!(hook
            .changed
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.1 == 2 && event.2 == b"/hello" && event.0 == 10));
        assert!(!target.has_adopted_vfs());
    }

    #[test]
    fn adoption_mismatch_leaves_target_state_preserved() {
        let b = binding(1001, [0x52; 16]);
        let cap = [0x47; 32];
        let (mut target, _c) = new_session(cap);
        install_certified(&mut target, b.clone(), cap);
        let qid = Qid { path: 9, vers: 0, typ: 0 };
        let handle = StatefulHandle { slot_idx: 9, r#gen: 1, shard_id: 0, flags: 0, epoch: 9 };
        target.fids.insert(9, qid);
        target.fid_meta.insert(9, fid_meta_for(b"/keep", qid, handle));
        let (mut detached, _c) = new_session(cap);
        install_certified(&mut detached, binding(1002, [0x52; 16]), cap);
        let before = target.fid_metadata_snapshot();
        assert_eq!(
            target.adopt_certified_export_state(detached).err(),
            Some("certified identity mismatch")
        );
        assert_eq!(target.fid_metadata_snapshot(), before);
    }

    #[test]
    fn fid_metadata_hook_covers_lifecycle_and_tombstones() {
        let (mut server, mut client) = new_session([0; 32]);
        let hook = Arc::new(RecordingHook::default());
        server.set_fid_metadata_hook(Arc::clone(&hook) as Arc<dyn FidMetadataHook>);
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"hello", b"hello");
        let attach = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TATTACH,
            1,
            &Exts::default(),
            &Msg::Tattach {
                fid: 1,
                afid: 0,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(attach, Msg::Rattach { .. }));
        let walk = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWALK,
            2,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 2, wname: alloc::vec![b"hello".to_vec()] },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(walk, Msg::Rwalk { .. }));
        let open = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TOPEN,
            3,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: OREAD as u8 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(open, Msg::Ropen { .. }));
        let clone = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWALK,
            4,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 3, wname: Vec::new() },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(clone, Msg::Rwalk { .. }));
        let create = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TCREATE,
            5,
            &Exts::default(),
            &Msg::Tcreate {
                fid: 3,
                name: b"new".to_vec(),
                perm: 0o666,
                mode: ORDWR as u8,
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(create, Msg::Rcreate { .. }));
        let changed = hook.changed.lock().unwrap().clone();
        assert!(changed.iter().any(|e| e.1 == 1 && e.2 == b"/"));
        assert!(changed.iter().any(|e| e.1 == 2 && e.2 == b"/hello"));
        assert!(changed.iter().any(|e| e.1 == 3 && e.2 == b"/new"));
        let clunk = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TCLUNK,
            6,
            &Exts::default(),
            &Msg::Tclunk { fid: 2 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(clunk, Msg::Rclunk));
        let remove = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TREMOVE,
            7,
            &Exts::default(),
            &Msg::Tremove { fid: 3 },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(remove, Msg::Rremove));
        let removed = hook.removed.lock().unwrap().clone();
        assert!(removed.iter().any(|&(_, fid)| fid == 2));
        assert!(removed.iter().any(|&(_, fid)| fid == 3));
        let snapshot = server.fid_metadata_snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].fid, 1);
        assert!(is_root_lost_error(ROOT_LOST_ENAME));
        assert!(is_root_lost_error("mesh: export root lost"));
        assert!(!is_root_lost_error("permission denied"));
    }

    #[test]
    fn rename_coordinator_prepare_commit_and_abort_paths() {
        let (mut server, mut client) = new_session([0; 32]);
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"hello", b"hello");
        vfs.add_file(b"target", b"occupied");
        let state = Arc::new(MockRenameState::default());
        server.set_rename_coordinator(Arc::new(MockRenameCoordinator {
            state: Arc::clone(&state),
        }));
        let attach = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TATTACH,
            1,
            &Exts::default(),
            &Msg::Tattach {
                fid: 1,
                afid: 0,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(attach, Msg::Rattach { .. }));
        let walk = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWALK,
            2,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 2, wname: alloc::vec![b"hello".to_vec()] },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(walk, Msg::Rwalk { .. }));
        let stat = wstat_fixture(b"moved", 1);
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWSTAT,
            3,
            &Exts::default(),
            &Msg::Twstat { fid: 2, stat: stat.clone() },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rwstat));
        assert_eq!(state.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(state.commits.load(Ordering::Relaxed), 1);
        assert_eq!(state.aborts.load(Ordering::Relaxed), 0);
        let prepared = state.prepared.lock().unwrap().clone();
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0].2, b"/hello");
        assert_eq!(prepared[0].3, b"/moved");
        let snapshot = server.fid_metadata_snapshot();
        assert_eq!(
            snapshot.iter().find(|entry| entry.fid == 2).unwrap().path,
            b"/moved"
        );

        // Backend failure aborts the transaction and leaves metadata untouched.
        let walk = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWALK,
            4,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 4, wname: alloc::vec![b"moved".to_vec()] },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(walk, Msg::Rwalk { .. }));
        let collide = wstat_fixture(b"target", 1);
        let reply = rpc(
            &mut client,
            &mut server,
            &mut vfs,
            wire::TWSTAT,
            5,
            &Exts::default(),
            &Msg::Twstat { fid: 4, stat: collide },
            0,
        )
        .unwrap()
        .0;
        assert!(matches!(reply, Msg::Rerror { .. }));
        assert_eq!(state.commits.load(Ordering::Relaxed), 1);
        assert_eq!(state.aborts.load(Ordering::Relaxed), 1);
        let snapshot = server.fid_metadata_snapshot();
        assert_eq!(
            snapshot.iter().find(|entry| entry.fid == 4).unwrap().path,
            b"/moved"
        );

        // Prepare failure rejects before any backend mutation.
        let (mut denied, mut denied_client) = new_session([0; 32]);
        let mut denied_vfs = SimpleVfs::new();
        denied_vfs.add_file(b"hello", b"hello");
        let denied_state = Arc::new(MockRenameState {
            fail_prepare: true,
            ..MockRenameState::default()
        });
        denied.set_rename_coordinator(Arc::new(MockRenameCoordinator {
            state: Arc::clone(&denied_state),
        }));
        let _ = rpc(
            &mut denied_client,
            &mut denied,
            &mut denied_vfs,
            wire::TATTACH,
            1,
            &Exts::default(),
            &Msg::Tattach {
                fid: 1,
                afid: 0,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            0,
        )
        .unwrap();
        let _ = rpc(
            &mut denied_client,
            &mut denied,
            &mut denied_vfs,
            wire::TWALK,
            2,
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: 2, wname: alloc::vec![b"hello".to_vec()] },
            0,
        )
        .unwrap();
        let reply = rpc(
            &mut denied_client,
            &mut denied,
            &mut denied_vfs,
            wire::TWSTAT,
            3,
            &Exts::default(),
            &Msg::Twstat { fid: 2, stat },
            0,
        )
        .unwrap()
        .0;
        match reply {
            Msg::Rerror { ename } => assert_eq!(ename, b"rename gate busy"),
            other => panic!("expected Rerror, got {other:?}"),
        }
        assert_eq!(denied_state.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(denied_state.commits.load(Ordering::Relaxed), 0);
        assert_eq!(denied_state.aborts.load(Ordering::Relaxed), 0);
        assert_eq!(
            denied
                .fid_metadata_snapshot()
                .iter()
                .find(|entry| entry.fid == 2)
                .unwrap()
                .path,
            b"/hello"
        );
    }

}
