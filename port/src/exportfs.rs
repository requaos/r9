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
//! to an [`ExportVfs`], and seals the replies.  An attached `R9RBAC01` policy
//! gates walk/open/create/read/write/remove, including hot-reload demotion of
//! already-open fids; `Treclaim(LIVE_SWAP)` batches dispatch to the revoke-free
//! two-phase swap on the Control lane.  [`verify_active_cap_entry`] is the
//! O(1) mid-session revocation check against a Roaring CRL.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::cert::{CertError, CrlChecker, MeshCert, NoRevocations, RoaringCrl};
use crypto::key::Key;
use crypto::lane::MeshLane;
use ds::clientset::ClientSet;
use ds::gcra::ClassFeedbackScales;
use r9_rbac::{
    ANON_UID, DecodedPolicy, DecodedPolicyV2, PermMask,
    PolicyScopeIndex, QuotaPolicy, QuotaProfile, QuotaProfileId, ResolvedPrincipalCtx,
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
    FeatureMask, ServerFeaturePolicy, FEAT_BURST_FENCED_WRITES, FEAT_MULTIPATH,
    FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS,
    FEAT_SACK_NACK,
};
use crate::ras::{OpenFormat, RasEvent};
use crate::lease::{LeaseBroker, LeaseControl, LeaseError};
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
    FidSnapshot, LeaseMode as ReclaimLeaseMode, ReclaimCallerCtx, ReclaimStore,
    process_live_swap_batch,
};

mod certified;
pub use certified::{CertifiedExport, ExportAuthority};

/// A non-console boot-stage marker: the
/// live kernel cannot print once the console path is suspect, so each
/// bootstrap step publishes a number that `#m/status` serves.
pub(crate) static BOOT_STAGE: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(0);

fn production_now() -> u64 {
    crate::clock::now_ms()
}

/// A shared, hot-swappable `R9RBAC01`/`R9RBAC02` policy.  The session
/// re-reads the policy sequence on every protected transaction, so an
/// in-place swap demotes an already-open fid on its next operation without a
/// reconnect.  Version-1 policies wrap the default unlimited/anon quota table
/// and stay on the unlimited quota profile.
pub type RbacPolicyHandle = Arc<Lock<DecodedPolicyV2>>;

/// Wrap a decoded v1 policy in the v2 quota-capable handle.
pub fn rbac_v1_policy(policy: DecodedPolicy) -> DecodedPolicyV2 {
    DecodedPolicyV2 { base: policy, quota: QuotaPolicy::default_v1() }
}

/// The CRL view a live-swap batch validates against.
pub type ReclaimCrl = Arc<dyn CrlChecker + Send + Sync>;

#[derive(Clone, Debug)]
struct FidMeta {
    path: Vec<u8>,
    scope_id: u16,
    open_req_perms: PermMask,
    validated_policy_seq: u64,
    validated_perms: PermMask,
    validated_quota_id: QuotaProfileId,
    opened: bool,
    principal_uid: u32,
    claims_mask: u64,
    verified_identity: Option<VerifiedIdentity>,
    owner_client_id: u32,
    qid: Qid,
    volatility: VolatilityClass,
    lease_mode: u8,
    lease_generation: u64,
    handle: StatefulHandle,
    quota_fid_token: Option<FidToken>,
}

struct SessionLease {
    generation: u64,
    exclusive: Option<u32>,
    sharers: ClientSet,
    pins: BTreeMap<u32, u32>,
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
        quota_id: QuotaProfileId,
        principal_uid: u32,
        claims_mask: u64,
        verified_identity: Option<VerifiedIdentity>,
    },
    Open {
        fid: u32,
        perms: PermMask,
        seq: u64,
        validated: PermMask,
        quota_id: QuotaProfileId,
    },
    Create {
        fid: u32,
        path: Vec<u8>,
        scope_id: u16,
        open_req_perms: PermMask,
        seq: u64,
        validated: PermMask,
        quota_id: QuotaProfileId,
        principal_uid: u32,
        claims_mask: u64,
        verified_identity: Option<VerifiedIdentity>,
    },
    Touch { fid: u32, seq: u64, validated: PermMask, quota_id: QuotaProfileId },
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

fn resolve_principal_ctx(
    policy: &DecodedPolicy,
    verified_identity: Option<VerifiedIdentity>,
    uid: u32,
    claims_mask: u64,
) -> Option<ResolvedPrincipalCtx> {
    if let Some(identity) = verified_identity {
        if identity.principal_uid != uid || identity.validate().is_err() {
            return None;
        }
        if identity.is_anonymous() {
            return Some(policy.resolve_anonymous());
        }
        let mut ctx = policy.resolve_principal(
            identity.provider_slot,
            identity.principal_uid,
            identity.claims_mask,
        )?;
        ctx.validated_policy_seq = policy.header.policy_seq;
        ctx.mapped_local_uid = identity.mapped_local_uid;
        return Some(ctx);
    }
    if uid == ANON_UID {
        return Some(policy.resolve_anonymous());
    }
    for principal in &policy.principals {
        if principal.principal_uid == uid || principal.mapped_local_uid == uid {
            return policy.resolve_principal(
                principal.provider_slot,
                principal.principal_uid,
                claims_mask,
            );
        }
    }
    None
}

fn eval_policy_full(
    policy: &DecodedPolicyV2,
    verified_identity: Option<VerifiedIdentity>,
    uid: u32,
    claims_mask: u64,
    scope_id: u16,
) -> Option<(PermMask, QuotaProfileId, QuotaProfile)> {
    let ctx = resolve_principal_ctx(&policy.base, verified_identity, uid, claims_mask)?;
    if policy.header.version < 2 {
        let index = PolicyScopeIndex::new(&policy.base);
        return Some((
            ctx.evaluate_scope(&index, scope_id),
            QuotaProfileId::UNLIMITED,
            QuotaProfile::unlimited(),
        ));
    }
    let effective = policy.effective_permission(&ctx, scope_id).ok()?;
    if effective.quota_id == QuotaProfileId::INVALID {
        return None;
    }
    Some((effective.perm_mask, effective.quota_id, effective.quota))
}

fn eval_policy_permission(
    policy: &DecodedPolicyV2,
    verified_identity: Option<VerifiedIdentity>,
    uid: u32,
    claims_mask: u64,
    scope_id: u16,
) -> Option<(PermMask, QuotaProfileId)> {
    eval_policy_full(policy, verified_identity, uid, claims_mask, scope_id)
        .map(|(perms, quota_id, _)| (perms, quota_id))
}

/// Bound compound operations and interpret them iteratively on the kernel stack.
pub const MAX_COMPOUND_OPS: usize = 16;

/// Internal result of a prefix-atomic compound script, including the fid
/// whose handle-producing reply (if any) rides the Rcompound outer handle.
struct CompoundOutcome {
    num_completed: u16,
    status: u16,
    result_stream: Vec<u8>,
    reply_fid: Option<u32>,
    volatile: Option<QidVolatility>,
}

/// A plain (single-fid) `Treclaim`: `handle[8] epoch[2] token[32]`.
pub const PLAIN_RECLAIM_LEN: usize = 42;

/// `Rcompound.status` values.  The RFC leaves the namespace to the
/// implementation; these are the 9P errno-shaped values the host pins assert.
pub const COMPOUND_OK: u16 = 0;
pub const COMPOUND_EINVAL: u16 = 22;
pub const COMPOUND_ENOENT: u16 = 2;
pub const COMPOUND_EIO: u16 = 5;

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

    /// Serve one decoded `Tstream` against `qid`.  `Err` names the `Rerror`.
    pub(crate) fn serve(
        &mut self,
        message: &Msg,
        qid: Qid,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<StreamReply, &'static str> {
        let Msg::Tstream { stream_id, flags, offset, count, data, .. } = message else {
            return Err("not a Tstream");
        };
        let open = flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE);
        if open != 0 && flags & (msg::STREAM_DATA | msg::STREAM_CREDIT) == 0 {
            self.streams.insert(
                *stream_id,
                StreamState {
                    qid,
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
        if stream.qid.path != qid.path {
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
        let volatile = vfs.volatility(&stream.qid) == VolatilityClass::Volatile;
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
            let written = vfs.write(&stream.qid, *offset, chunk)?;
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
            let data = vfs.read(&stream.qid, *offset, want)?;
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
        Self { require_certified: true, ..Self::new(epoch, config) }
    }

    pub fn segmented(epoch: u16, config: TransportConfig, user: &[u8]) -> Self {
        Self { segments: Some(segments::Auth::new(user)), ..Self::certified(epoch, config) }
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
                        principal_uid: ANON_UID,
                        claims_mask: 0,
                        verified_identity: None,
                        certified: None,
                        leases: BTreeMap::new(),
                        reclaim_caller: None,
                        reclaim_crl: Arc::new(NoRevocations),
                        reclaim_epoch: self.epoch,
                        reclaim_handoff_key: [0u8; 32],
                        negotiated_features: self.negotiated_features,
                        open_formats: BTreeMap::new(),
                        pending_callbacks: PendingCallbacks::new(64),
                        peer_node: peer,
                        cap_token: cap,
                        multipath: None,
                        bulk_routes: BTreeMap::new(),
                        quota_table: None,
                        quota_scales: ClassFeedbackScales::nominal(),
                        deferred: BTreeMap::new(),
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
    lease: Option<Arc<dyn LeaseBroker>>,
    client_id: u32,
    lease_now: fn() -> u64,
    rbac: Option<RbacPolicyHandle>,
    principal_uid: u32,
    claims_mask: u64,
    verified_identity: Option<VerifiedIdentity>,
    leases: BTreeMap<u64, SessionLease>,
    reclaim_caller: Option<ReclaimCallerCtx>,
    reclaim_crl: ReclaimCrl,
    reclaim_epoch: u16,
    reclaim_handoff_key: [u8; 32],
    negotiated_features: FeatureMask,
    /// Per-open format latched at `Topen`/`Tcreate` (never renegotiated per read).
    open_formats: BTreeMap<u32, OpenFormat>,
    pending_callbacks: PendingCallbacks,
    peer_node: Option<[u8; 16]>,
    cap_token: [u8; 32],
    multipath: Option<RouteTable>,
    bulk_routes: BTreeMap<u64, RouteId>,
    quota_table: Option<Arc<PrincipalMeterTable>>,
    quota_scales: ClassFeedbackScales,
    deferred: BTreeMap<u16, DeferredRequest>,
}

impl ExportSession {
    /// The negotiated msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// The feature mask negotiated in the cleartext version exchange.
    pub fn feature_mask(&self) -> FeatureMask {
        self.negotiated_features
    }

    /// Alias for [`Self::feature_mask`].
    pub fn negotiated_features(&self) -> FeatureMask {
        self.negotiated_features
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
    /// a fixed four-route table of authenticated peer endpoints.
    pub fn enable_multipath_routes(
        &mut self,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
    ) -> bool {
        let table = RouteTable::new(local_node, peer_node, endpoints);
        let active = table.route_count() > 0;
        if active {
            self.multipath = Some(table);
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
        if let Some(table) = self.multipath.as_mut() {
            let _ = table.admit_authenticated(src, now);
            table.reconcile_retired(&retained, now);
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

    fn route_reply(&mut self, inner: Vec<u8>) -> core::result::Result<RoutedDatagram, MntAuthError> {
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
        } else if matches!(header.typ, wire::TACK | wire::RACK) {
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
    /// session's fids, handles and grants (the `rebind` seam).
    #[doc(hidden)]
    pub fn adopt_transport(&mut self, other: ExportSession) -> crate::Result<()> {
        if self.certified.is_some() || other.certified.is_some() {
            return Err("exportfs: v2 requires a fresh authenticated attach");
        }
        let ExportSession {
            mut session,
            msize,
            negotiated_features,
            peer_node,
            cap_token,
            principal_uid,
            claims_mask,
            verified_identity,
            ..
        } = other;
        session.set_features(negotiated_features);
        self.session = session;
        self.msize = msize;
        self.negotiated_features = negotiated_features;
        self.peer_node = peer_node;
        self.cap_token = cap_token;
        self.principal_uid = principal_uid;
        self.claims_mask = claims_mask;
        self.verified_identity = verified_identity;
        self.streams.ceiling = msize.min(self.streams.base_ceiling);
        self.generation = 0;
        self.cancel_all_deferred(Self::quota_now_ns(crate::clock::now_ms()));
        Ok(())
    }

    /// Attach the shared lease broker and this connection's client id.
    #[doc(hidden)]
    pub fn set_lease(&mut self, lease: Arc<dyn LeaseBroker>, client_id: u32, now: fn() -> u64) {
        self.lease = Some(lease);
        self.client_id = client_id;
        self.lease_now = now;
    }

    /// The authenticated pooled-client id bound to this session.
    pub fn client_id(&self) -> u32 {
        self.client_id
    }

    /// The authenticated principal bound to this session.
    pub fn principal_uid(&self) -> u32 {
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

    /// Acquire the lease grant for one durable `Topen`/`Tcreate` (both the
    /// ordinary request path and the compound prefix path use this so lease
    /// acquisition is preserved for `Tcompound(Walk -> Create)`).
    fn acquire_open_lease(
        &mut self,
        fid: u32,
        mode: u8,
        now: u64,
        vfs: &dyn ExportVfs,
    ) -> core::result::Result<Option<(u32, u64, ReclaimLeaseMode, u64)>, &'static str> {
        let Some(lease) = self.lease.clone() else { return Ok(None) };
        let Some(qid) = self.fids.get(&fid).copied() else { return Ok(None) };
        if vfs.volatility(&qid) == VolatilityClass::Volatile {
            return Ok(None);
        }
        let write = open_perms(mode).contains(PermMask::WRITE);
        let generation = if write {
            match lease.request_write(qid.path, self.client_id, now) {
                Ok(Some(wait)) => lease.wait(&wait, &self.lease_now).map_err(|_| "lease conflict")?,
                Ok(None) => lease
                    .acquire_read(qid.path, self.client_id, now)
                    .unwrap_or_else(|_| self.lease_generation(qid.path).unwrap_or(0)),
                Err(_) => return Err("lease conflict"),
            }
        } else {
            match lease.request_read(qid.path, self.client_id, now) {
                Ok(grant) => match grant.wait {
                    Some(wait) => lease.wait(&wait, &self.lease_now).map_err(|_| "lease conflict")?,
                    None => grant.lease_gen,
                },
                Err(_) => return Err("lease conflict"),
            }
        };
        let lease_mode = if write { ReclaimLeaseMode::ExclusiveWrite } else { ReclaimLeaseMode::SharedRead };
        Ok(Some((fid, qid.path, lease_mode, generation)))
    }

    fn validate_fence_meta(
        &self,
        meta: &FidMeta,
        fence: crate::chan::tlv::LeaseFence,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        if fence.client_id != self.client_id || meta.owner_client_id != self.client_id {
            return Err("permission denied");
        }
        let qid_path = meta.qid.path;
        if let Some(lease) = &self.lease {
            lease
                .validate_fence(qid_path, self.client_id, fence.lease_generation, write)
                .map_err(lease_error_words)?;
        }
        let current = self
            .lease
            .as_ref()
            .and_then(|lease| lease.lease_generation(qid_path))
            .or_else(|| self.leases.get(&qid_path).map(|lease| lease.generation))
            .unwrap_or(meta.lease_generation);
        if fence.lease_generation < current {
            return Err("stale");
        }
        if fence.lease_generation > current {
            return Err("invalid lease generation");
        }
        if let Some(lease) = self.leases.get(&qid_path) {
            if let Some(owner) = lease.exclusive {
                if owner != self.client_id {
                    return Err("permission denied");
                }
            }
            if write && self.lease.is_some() && meta.lease_mode != crate::lease::LEASE_MODE_WRITE {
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

    /// Attach the hot-swappable `R9RBAC01` policy.
    #[doc(hidden)]
    pub fn set_rbac_policy(&mut self, policy: RbacPolicyHandle) {
        self.rbac = Some(policy);
        if self.quota_table.is_none() {
            self.quota_table = Some(Arc::new(PrincipalMeterTable::new()));
        }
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

    /// Install the current server feedback scales used for quota shaping.
    #[doc(hidden)]
    pub fn set_quota_scales(&mut self, scales: ClassFeedbackScales) {
        self.quota_scales = scales;
    }

    /// Number of deferred paced requests awaiting their due timer.
    #[doc(hidden)]
    pub fn deferred_len(&self) -> usize {
        self.deferred.len()
    }

    /// Cancel and roll back every deferred request (connection teardown).
    #[doc(hidden)]
    pub fn cancel_deferred(&mut self, now: u64) {
        self.cancel_all_deferred(Self::quota_now_ns(now));
    }

    fn quota_now_ns(now_ms: u64) -> u64 {
        crate::clock::ms_to_ns_checked(now_ms).unwrap_or(u64::MAX)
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
        if policy.header.version < 2 {
            return QuotaAdmission::None;
        }
        let identity = if let Some(identity) = base.verified_identity {
            if identity.validate().is_err() {
                return QuotaAdmission::Rejected("permission denied");
            }
            VerifiedIdentity { policy_seq: policy.header.policy_seq, ..identity }
        } else if base.principal_uid == ANON_UID {
            VerifiedIdentity::anonymous(0, policy.header.policy_seq)
        } else {
            return QuotaAdmission::Rejected("permission denied");
        };
        let Some((_, quota_id, profile)) = eval_policy_full(
            &policy,
            base.verified_identity,
            base.principal_uid,
            base.claims_mask,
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
        match table.charge_request(
            &identity,
            &profile,
            quota_id,
            &self.quota_scales,
            kind,
            now_ns,
            now_ms,
            soft_mount,
            deadline_ns,
        ) {
            QuotaVerdict::Allow { receipt } => QuotaAdmission::Allowed { receipt },
            QuotaVerdict::Pace { wait_ns, receipt } => QuotaAdmission::Paced {
                receipt,
                now_ns,
                wait_ns,
                deadline_ns: deadline_ns.map(|d| now_ns.saturating_add(d)),
                policy_seq,
            },
            QuotaVerdict::Reject { reason } => QuotaAdmission::Rejected(quota_reason_ename(reason)),
        }
    }

    fn quota_meta_eval(
        &self,
        meta: &FidMeta,
    ) -> core::result::Result<Option<(VerifiedIdentity, QuotaProfileId, QuotaProfile, u64)>, &'static str> {
        let Some(handle) = &self.rbac else { return Ok(None) };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        if policy.header.version < 2 {
            return Ok(None);
        }
        let identity = if let Some(identity) = meta.verified_identity {
            if identity.validate().is_err() {
                return Err("permission denied");
            }
            VerifiedIdentity { policy_seq: policy.header.policy_seq, ..identity }
        } else if meta.principal_uid == ANON_UID {
            VerifiedIdentity::anonymous(0, policy.header.policy_seq)
        } else {
            return Err("permission denied");
        };
        let (_, quota_id, profile) = eval_policy_full(
            &policy,
            meta.verified_identity,
            meta.principal_uid,
            meta.claims_mask,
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

    /// Bind the authenticated principal this session acts for.  Unknown or
    /// unauthenticated peers stay [`ANON_UID`].  This legacy setter preserves
    /// UID-only lookup for v1 compatibility; quota enforcement uses
    /// [`Self::set_verified_identity`] with an explicit provider slot.
    #[doc(hidden)]
    pub fn set_principal_uid(&mut self, principal_uid: u32) {
        if self.principal_uid != principal_uid && !self.fid_meta.is_empty() {
            self.session.disable_lz4_bulk();
        }
        self.principal_uid = principal_uid;
        self.claims_mask = 0;
        self.verified_identity = None;
    }

    /// Bind a verified provider/principal/claims/tier identity for quota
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
        self.claims_mask = identity.claims_mask;
        self.verified_identity = Some(identity);
        Ok(())
    }

    /// The currently bound verified identity, with the active policy sequence.
    #[doc(hidden)]
    pub fn verified_identity(&self) -> Option<VerifiedIdentity> {
        let mut identity = self.verified_identity?;
        if let Some(handle) = &self.rbac {
            let node = LockNode::new();
            identity.policy_seq = handle.lock(&node).header.policy_seq;
        }
        Some(identity)
    }

    /// The raw authenticated group/volume claims mask bound to this session.
    #[doc(hidden)]
    pub fn claims_mask(&self) -> u64 {
        self.claims_mask
    }

    /// Bind the principal/claims/certificate serial carried by the Noise
    /// `CapGrant`.  A verified identity established by the transport is kept
    /// when the principal matches and its claims are refreshed.
    #[doc(hidden)]
    pub fn set_cap_grant(&mut self, grant: &crypto::noise_ik::CapGrant) {
        let uid = u32::from_le_bytes(grant.principal_uid_le);
        let claims = u64::from_le_bytes(grant.groups_mask_le);
        if self.principal_uid != uid && !self.fid_meta.is_empty() {
            self.session.disable_lz4_bulk();
        }
        self.principal_uid = uid;
        self.claims_mask = claims;
        self.verified_identity = match self.verified_identity {
            Some(identity) if identity.principal_uid == uid => {
                Some(VerifiedIdentity { claims_mask: claims, ..identity })
            }
            _ => None,
        };
    }

    /// Attach the authenticated caller context for `Treclaim(LIVE_SWAP)`.
    #[doc(hidden)]
    pub fn set_reclaim_caller(&mut self, caller: ReclaimCallerCtx) {
        self.reclaim_caller = Some(caller);
    }

    /// Install the `revoked.roar` view live-swap validation checks.
    #[doc(hidden)]
    pub fn set_reclaim_crl(&mut self, crl: ReclaimCrl) {
        self.reclaim_crl = crl;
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

    /// The server-assigned handle a client fid resolves to.
    #[doc(hidden)]
    pub fn fid_handle(&self, fid: u32) -> Option<StatefulHandle> {
        self.fid_meta.get(&fid).map(|meta| meta.handle)
    }

    /// The cached server-side quota profile id for a validated fid.
    #[doc(hidden)]
    pub fn fid_quota_id(&self, fid: u32) -> Option<QuotaProfileId> {
        self.fid_meta.get(&fid).map(|meta| meta.validated_quota_id)
    }

    /// The verified identity cached on a fid, if the transport bound one.
    #[doc(hidden)]
    pub fn fid_verified_identity(&self, fid: u32) -> Option<VerifiedIdentity> {
        self.fid_meta.get(&fid).and_then(|meta| meta.verified_identity)
    }

    /// The pooled connection that currently owns `fid`.
    #[doc(hidden)]
    pub fn fid_owner(&self, fid: u32) -> Option<u32> {
        self.fid_meta.get(&fid).map(|meta| meta.owner_client_id)
    }

    /// The live lease generation for `qid_path`, or `None` when unleased.
    #[doc(hidden)]
    pub fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        self.leases.get(&qid_path).map(|lease| lease.generation)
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
            validated_quota_id: QuotaProfileId::UNLIMITED,
            opened: false,
            principal_uid: self.principal_uid,
            claims_mask: self.claims_mask,
            verified_identity: self.verified_identity,
            owner_client_id: self.client_id,
            qid,
            volatility: VolatilityClass::Immutable,
            lease_mode: 0,
            lease_generation: 0,
            handle: self.peek_handle(fid),
            quota_fid_token: None,
        }
    }

    fn check_fid_perm(
        &self,
        base: &FidMeta,
        required: PermMask,
    ) -> core::result::Result<(u64, PermMask, QuotaProfileId), &'static str> {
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
            base.verified_identity,
            base.principal_uid,
            base.claims_mask,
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
        let index = PolicyScopeIndex::new(&policy.base);
        resolve_child_scope_on_walk(&index, parent, name)
    }

    fn scope_quota(&self, base: &FidMeta, scope_id: u16) -> Option<QuotaProfileId> {
        let Some(handle) = &self.rbac else { return Some(QuotaProfileId::UNLIMITED) };
        let node = LockNode::new();
        let policy = handle.lock(&node);
        eval_policy_permission(
            &policy,
            base.verified_identity,
            base.principal_uid,
            base.claims_mask,
            scope_id,
        )
        .map(|(_, quota_id)| quota_id)
    }

    fn rbac_action(&self, message: &Msg) -> core::result::Result<FidAction, &'static str> {
        self.check_certified(message)?;
        match message {
            Msg::Tattach { fid, aname, .. } => {
                let path = attach_path(aname);
                Ok(FidAction::Attach { fid: *fid, scope_id: self.scope_for_path(&path), path })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let base = self.base_fid(*fid);
                let mut path = base.path.clone();
                let mut scope_id = base.scope_id;
                let mut seq = base.validated_policy_seq;
                let mut perms = base.validated_perms;
                let mut quota_id = base.validated_quota_id;
                if let Some(handle) = &self.rbac {
                    let node = LockNode::new();
                    let policy = handle.lock(&node);
                    seq = policy.header.policy_seq;
                    let index = PolicyScopeIndex::new(&policy.base);
                    for name in wname {
                        let next = resolve_child_scope_on_walk(&index, scope_id, name);
                        let (next_perms, next_quota) = eval_policy_permission(
                            &policy,
                            base.verified_identity,
                            base.principal_uid,
                            base.claims_mask,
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
                    claims_mask: base.claims_mask,
                    verified_identity: base.verified_identity,
                })
            }
            Msg::Topen { fid, mode } => {
                let base = self.base_fid(*fid);
                let perms = open_perms(*mode);
                let (seq, validated, quota_id) = self.check_fid_perm(&base, perms)?;
                Ok(FidAction::Open { fid: *fid, perms, seq, validated, quota_id })
            }
            Msg::Tcreate { fid, name, mode, .. } => {
                let base = self.base_fid(*fid);
                let open_req_perms = open_perms(*mode);
                let (seq, validated, _) = self.check_fid_perm(&base, PermMask::CREATE)?;
                let mut path = base.path.clone();
                push_path(&mut path, name);
                let scope_id = self.child_scope(base.scope_id, name);
                let quota_id = self.scope_quota(&base, scope_id).ok_or("permission denied")?;
                Ok(FidAction::Create {
                    fid: *fid,
                    path,
                    scope_id,
                    open_req_perms,
                    seq,
                    validated,
                    quota_id,
                    principal_uid: base.principal_uid,
                    claims_mask: base.claims_mask,
                    verified_identity: base.verified_identity,
                })
            }
            Msg::Tread { fid, .. } => {
                let base = self.base_fid(*fid);
                if self.rbac.is_some()
                    && base.opened
                    && !base.open_req_perms.contains(PermMask::READ)
                {
                    return Err("permission denied");
                }
                let required = base.open_req_perms.union(PermMask::READ);
                let (seq, validated, quota_id) = self.check_fid_perm(&base, required)?;
                Ok(FidAction::Touch { fid: *fid, seq, validated, quota_id })
            }
            Msg::Twrite { fid, .. } => {
                let base = self.base_fid(*fid);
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
                let base = self.base_fid(*fid);
                let _ = self.check_fid_perm(&base, PermMask::REMOVE)?;
                Ok(FidAction::Remove { fid: *fid })
            }
            _ => Ok(FidAction::None),
        }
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
                    validated_quota_id: QuotaProfileId::UNLIMITED,
                    opened: false,
                    principal_uid: self.principal_uid,
                    claims_mask: self.claims_mask,
                    verified_identity: self.verified_identity,
                    owner_client_id: self.client_id,
                    qid,
                    volatility: VolatilityClass::Immutable,
                    lease_mode: 0,
                    lease_generation: 0,
                    handle: self.peek_handle(fid),
                    quota_fid_token: None,
                };
                self.fid_meta.insert(fid, meta);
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
                claims_mask,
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
                    claims,
                    verified,
                    previous_quota_token,
                ) = match &previous {
                    Some(meta) => {
                        opened = meta.opened;
                        (
                            meta.handle,
                            meta.owner_client_id,
                            meta.lease_mode,
                            meta.lease_generation,
                            meta.principal_uid,
                            meta.claims_mask,
                            meta.verified_identity,
                            meta.quota_fid_token,
                        )
                    }
                    None => (
                        self.peek_handle(newfid),
                        self.client_id,
                        0,
                        0,
                        principal_uid,
                        claims_mask,
                        verified_identity,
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
                        principal_uid: principal,
                        claims_mask: claims,
                        verified_identity: verified,
                        owner_client_id,
                        qid,
                        volatility: VolatilityClass::Immutable,
                        lease_mode,
                        lease_generation,
                        handle,
                        quota_fid_token: previous_quota_token,
                    },
                );
            }
            FidAction::Open { fid, perms, seq, validated, quota_id } => {
                let Some(qid) = self.fids.get(&fid).copied() else { return };
                if let Some(meta) = self.fid_meta.get_mut(&fid) {
                    meta.qid = qid;
                    meta.opened = true;
                    meta.open_req_perms = perms;
                    meta.validated_policy_seq = seq;
                    meta.validated_perms = validated;
                    meta.validated_quota_id = quota_id;
                }
            }
            FidAction::Create {
                fid,
                path,
                scope_id,
                open_req_perms,
                seq,
                validated,
                quota_id,
                principal_uid,
                claims_mask,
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
                        principal_uid,
                        claims_mask,
                        verified_identity,
                        owner_client_id: self.client_id,
                        qid,
                        volatility: VolatilityClass::Immutable,
                        lease_mode: 0,
                        lease_generation: 0,
                        handle,
                        quota_fid_token: None,
                    },
                );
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
        let Some(meta) = self.fid_meta.remove(&fid) else { return };
        let key = (meta.handle.shard_id, meta.handle.slot_idx);
        let next = if meta.handle.r#gen == u16::MAX { 1 } else { meta.handle.r#gen + 1 };
        self.fid_generations.insert(key, next);
        if let (Some(table), Some(token)) = (&self.quota_table, meta.quota_fid_token) {
            table.release_fid(token);
        }
        self.release_lease_meta(&meta);
    }

    fn sync_fid(&mut self, fid: u32, vfs: &dyn ExportVfs) {
        let Some(qid) = self.fids.get(&fid).copied() else { return };
        if let Some(meta) = self.fid_meta.get_mut(&fid) {
            meta.qid = qid;
            meta.volatility = vfs.volatility(&qid);
        }
    }

    fn record_lease(
        &mut self,
        fid: u32,
        qid_path: u64,
        mode: ReclaimLeaseMode,
        generation: u64,
        client_id: u32,
    ) {
        if let Some(meta) = self.fid_meta.get_mut(&fid) {
            meta.lease_mode = mode as u8;
            meta.lease_generation = generation;
        }
        let lease = self.leases.entry(qid_path).or_insert_with(|| SessionLease {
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
    }

    fn release_lease_meta(&mut self, meta: &FidMeta) {
        if meta.lease_mode == 0 {
            return;
        }
        let Some(lease) = self.leases.get_mut(&meta.qid.path) else { return };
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
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let Msg::Tstream { fid_handle, stream_id, flags, offset, count, data, .. } = message else {
            return Err(MntAuthError::Protocol);
        };
        self.check_certified(message).map_err(|_| MntAuthError::Protocol)?;
        vfs.set_request_deadline(exts.deadline, now);
        let mut stream_meta: Option<FidMeta> = None;
        let mut stream_fid: Option<u32> = None;
        let qid = if header_handle == [0; 8] && self.fids.is_empty() && self.rbac.is_none() {
            // The unmounted test seam names the qid directly.
            Qid { path: u64::from_le_bytes(*fid_handle), vers: 0, typ: 0 }
        } else {
            let Some(fid) = StatefulHandle::from_wire(fid_handle).ok()
                .filter(|_| *fid_handle == header_handle)
                .and_then(|handle| meta_fid(&self.fid_meta, handle))
            else {
                return self.stream_error(tag, "bad stream handle", now);
            };
            let meta = &self.fid_meta[&fid];
            if meta.principal_uid != self.principal_uid || meta.owner_client_id != self.client_id {
                self.session.disable_lz4_bulk();
                if exts.bulk_layout.is_some_and(|layout| layout.flags() & ds::bulk::LZ4 != 0) {
                    return Err(MntAuthError::Protocol);
                }
            }
            if flags & msg::STREAM_DATA != 0 {
                let access = if data.is_empty() { PermMask::READ } else { PermMask::WRITE };
                if (self.rbac.is_some() && meta.opened && !meta.open_req_perms.contains(access))
                    || self.check_fid_perm(meta, meta.open_req_perms.union(access)).is_err()
                {
                    return self.stream_error(tag, "permission denied", now);
                }
            }
            let qid = meta.qid;
            stream_meta = Some(meta.clone());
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
            vfs.on_lease_fence(&qid, fence);
        }
        let volatile = vfs.volatility(&qid) == VolatilityClass::Volatile;
        if volatile && exts.bulk_layout.is_some() {
            return Err(MntAuthError::Protocol);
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
                            match table.charge_request(
                                &identity,
                                &profile,
                                quota_id,
                                &self.quota_scales,
                                kind,
                                quota_now_ns,
                                now,
                                soft_mount,
                                exts.deadline,
                            ) {
                                QuotaVerdict::Allow { receipt } => quota_charge = Some(receipt),
                                QuotaVerdict::Pace { receipt, wait_ns } => {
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
        match self.streams.serve(message, qid, vfs) {
            Ok(reply) => {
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
                if let Some(receipt) = quota_charge
                    && let Some(table) = &self.quota_table
                {
                    let receipt = table.reconcile_short_read(receipt, quota_now_ns, actual);
                    if let Some(token) = table.commit_charge(receipt) {
                        table.release_fid(token);
                    }
                }
                Ok(frames)
            }
            Err(ename) => {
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
        let outcome =
            self.handle_compound_at(num_ops, op_stream, vfs, 0, OpenFormat::Ascii);
        (outcome.num_completed, outcome.status, outcome.result_stream)
    }

    fn handle_compound_at(
        &mut self,
        num_ops: u16,
        op_stream: &[u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        open_format: OpenFormat,
    ) -> CompoundOutcome {
        let fail = |completed: u16, status: u16, results: Vec<u8>| CompoundOutcome {
            num_completed: completed,
            status,
            result_stream: results,
            reply_fid: None,
            volatile: None,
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
        self.clunk_current(vfs);
        let mut results = Vec::new();
        let mut completed = 0u16;
        let mut reply_fid: Option<u32> = None;
        let mut volatile: Option<QidVolatility> = None;
        for (tag, message) in ops.into_iter() {
            if let Msg::Tread { fid, .. } = &message {
                if let Some(qid) = self.fids.get(fid).copied() {
                    let class = vfs.volatility(&qid);
                    if class == VolatilityClass::Volatile {
                        volatile = Some(QidVolatility {
                            class: class.as_byte(),
                            lease_gen: 0,
                            granted_mode: 0,
                        });
                    }
                }
            }
            let action = match self.rbac_action(&message) {
                Ok(action) => action,
                Err(_) => {
                    self.clunk_current(vfs);
                    return fail(completed, COMPOUND_EIO, results);
                }
            };
            let lease_open = match &message {
                Msg::Topen { fid, mode } | Msg::Tcreate { fid, mode, .. } => Some((*fid, *mode)),
                _ => None,
            };
            let lease_clunk = match &message {
                Msg::Tclunk { fid } | Msg::Tremove { fid } => self.fids.get(fid).copied().map(|qid| {
                    let owner = self
                        .fid_meta
                        .get(fid)
                        .map_or(self.client_id, |meta| meta.owner_client_id);
                    (qid, owner)
                }),
                _ => None,
            };
            let clunk_fid = match &message {
                Msg::Tclunk { fid } => Some(*fid),
                _ => None,
            };
            let sync_target = match &message {
                Msg::Tattach { fid, .. }
                | Msg::Topen { fid, .. }
                | Msg::Tcreate { fid, .. }
                | Msg::Tread { fid, .. }
                | Msg::Twrite { fid, .. } => Some(*fid),
                Msg::Twalk { newfid, .. } => Some(*newfid),
                _ => None,
            };
            let handle_producing = matches!(
                message,
                Msg::Twalk { .. } | Msg::Tattach { .. } | Msg::Topen { .. } | Msg::Tcreate { .. }
            );
            let removes_fid = match &message {
                Msg::Tclunk { fid } | Msg::Tremove { fid } => Some(*fid),
                _ => None,
            };
            match dispatch_base_format(
                message,
                &mut self.fids,
                &mut self.open_formats,
                vfs,
                self.msize,
                open_format,
            ) {
                Ok((rtype, reply)) => {
                    self.apply_fid_action(action);
                    if let Some(fid) = sync_target {
                        self.sync_fid(fid, vfs);
                    }
                    if let Some((fid, mode)) = lease_open {
                        match self.acquire_open_lease(fid, mode, now, vfs) {
                            Ok(Some((fid, qid_path, lease_mode, generation))) => {
                                self.record_lease(fid, qid_path, lease_mode, generation, self.client_id);
                            }
                            Ok(None) => {}
                            Err(_) => {
                                self.clunk_current(vfs);
                                return fail(completed, COMPOUND_EIO, results);
                            }
                        }
                    }
                    if let (Some(lease), Some((qid, owner))) = (&self.lease, lease_clunk) {
                        let _ = lease.release(qid.path, owner);
                    }
                    if let Some(fid) = clunk_fid {
                        self.retire_fid(fid);
                    }
                    if handle_producing {
                        if let Some(fid) = sync_target {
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
                            self.clunk_current(vfs);
                            return fail(completed, COMPOUND_EIO, results);
                        }
                    };
                    results.extend_from_slice(&plain_frame(rtype, tag, &body));
                    completed += 1;
                }
                Err(ename) => {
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
        }
    }

    fn clunk_current(&mut self, vfs: &mut dyn ExportVfs) {
        if let Some(qid) = self.fids.remove(&crate::chan::FID_CURRENT) {
            let owner = self
                .fid_meta
                .get(&crate::chan::FID_CURRENT)
                .map_or(self.client_id, |meta| meta.owner_client_id);
            if let Some(lease) = &self.lease {
                let _ = lease.release(qid.path, owner);
            }
            vfs.clunk(&qid);
        }
        self.open_formats.remove(&crate::chan::FID_CURRENT);
        self.retire_fid(crate::chan::FID_CURRENT);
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
        let mut replies = self.handle_packet_inner(packet, vfs, now, factotum)?;
        replies.append(&mut self.poll_deferred(vfs, now)?);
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
        {
            let table = self.multipath.as_ref().ok_or(MntAuthError::Protocol)?;
            let _ = table
                .validate_header(datagram)
                .map_err(|_| MntAuthError::Protocol)?;
        }
        let inner = &mut datagram[MESH_ROUTE_HDR_LEN..];
        let mut replies = self.handle_packet_inner_routed(inner, vfs, now, factotum, Some(src))?;
        replies.append(&mut self.poll_deferred(vfs, now)?);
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
            Some(wire::TSTREAM) => MeshLane::BulkPage,
            Some(wire::TCOMPOUND)
            | Some(wire::TACK)
            | Some(wire::RACK)
            | Some(wire::TSYNC)
            | Some(wire::RSYNC) => MeshLane::Metadata,
            _ => MeshLane::Control,
        };
        let features = self.session.features();
        let verified = {
            let unverified = Unverified::new(packet, self.msize).map_err(|_| MntAuthError::Protocol)?;
            if features & FEAT_SACK_NACK != 0 && lane == MeshLane::BulkPage {
                match self.session.open_lane_lossy_detailed(lane, unverified, now, true) {
                    Ok(verified) => verified,
                    Err(_) => return Ok(Vec::new()),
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
        if let Some(scope) = &self.certified {
            if typ == wire::TRECLAIM || !scope.authority.current(&scope.binding) {
                return Err(MntAuthError::Protocol);
            }
            let extensions = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
            if (typ == wire::TATTACH && extensions.cap_token.is_none())
                || extensions.cap_token.is_some_and(|token| !certified::same(token, &self.cap_token))
            {
                return Err(MntAuthError::Protocol);
            }
        }
        if matches!(typ, wire::TFAULT_EVENT | wire::RFAULT_ACK) {
            return self.handle_ras_callback(typ, tag, handle, ext_mask, &tlvs, body);
        }
        if typ == wire::TRECLAIM && body.len() >= 12 && body[..8] == R9_TRECLAIM_MAGIC {
            let flags = u16::from_le_bytes([body[10], body[11]]);
            if flags & RECLAIM_FLAG_LIVE_SWAP != 0 {
                let exts = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
                let handoff_key = exts.cap_token.copied().unwrap_or(self.reclaim_handoff_key);
                return self.handle_live_swap(body, tag, handle, now, &handoff_key);
            }
        }
        if typ == wire::TRECLAIM && body.len() == PLAIN_RECLAIM_LEN {
            return Ok(alloc::vec![self.handle_plain_reclaim(body, tag, now)?]);
        }
        let message = match msg::decode_body(typ, body) {
            Ok(message) => message,
            Err(_) => return Err(MntAuthError::Protocol),
        };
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
            if let Some(lease) = &self.lease {
                match lease.validate_revoke_ack(*qid_path, self.client_id, *lease_gen, *client_status) {
                    Ok(_) => {
                        if let Some(current) = lease.lease_generation(*qid_path) {
                            if let Some(entry) = self.leases.get_mut(qid_path) {
                                entry.generation = current;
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
        if let Msg::Tsync { lease_generation } = &message {
            if self.negotiated_features & FEAT_BURST_FENCED_WRITES == 0 {
                return Ok(alloc::vec![self.seal_error(tag, handle, "lease fence required", now)?]);
            }
            return Ok(alloc::vec![self.handle_tsync(tag, handle, *lease_generation, vfs, now)?]);
        }
        if let Some(lease) = &self.lease
            && lease.is_client_fenced(self.client_id)
        {
            return Ok(alloc::vec![self.seal_error(tag, handle, "client fenced", now)?]);
        }
        let read_volatile = match &message {
            Msg::Tread { fid, .. } => self
                .fids
                .get(fid)
                .is_some_and(|qid| vfs.volatility(qid) == VolatilityClass::Volatile),
            _ => false,
        };
        // Select the lane by request; a short nonempty response stays on it.
        let bulk_read = match &message {
            Msg::Tread { offset, count, .. } => *offset % crate::chan::PAGE_LEN as u64 == 0
                && *count >= crate::chan::PAGE_LEN as u32,
            _ => false,
        };
        if let Msg::Tcompound { num_ops, op_stream } = &message {
            let deadline_ns = if ext_mask == 0 {
                None
            } else {
                tlv::parse(ext_mask, &tlvs).ok().and_then(|exts| exts.deadline)
            };
            vfs.set_request_deadline(deadline_ns, now);
            let outcome =
                self.handle_compound_at(*num_ops, op_stream, vfs, now, request_format);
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
                        class: vfs.volatility(&meta.qid).as_byte(),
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
            now,
            vfs,
        );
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
        now: u64,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        vfs.set_request_deadline(deadline_ns, now);
        let lease_open = match &message {
            Msg::Topen { fid, mode } | Msg::Tcreate { fid, mode, .. } => Some((*fid, *mode)),
            _ => None,
        };
        let open_fid = match &message {
            Msg::Topen { fid, .. } | Msg::Tcreate { fid, .. } => Some(*fid),
            _ => None,
        };
        let new_fid = match &message {
            Msg::Tattach { fid, .. } | Msg::Tcreate { fid, .. } => Some(*fid),
            Msg::Twalk { newfid, .. } => Some(*newfid),
            _ => None,
        };
        let lease_clunk = match &message {
            Msg::Tclunk { fid } | Msg::Tremove { fid } => self.fids.get(fid).copied().map(|qid| {
                let owner = self.fid_meta.get(fid).map_or(self.client_id, |meta| meta.owner_client_id);
                (qid, owner)
            }),
            _ => None,
        };
        let clunk_fid = match &message {
            Msg::Tclunk { fid } => Some(*fid),
            _ => None,
        };
        let sync_target = match &message {
            Msg::Tattach { fid, .. }
            | Msg::Topen { fid, .. }
            | Msg::Tcreate { fid, .. }
            | Msg::Tread { fid, .. }
            | Msg::Twrite { fid, .. } => Some(*fid),
            Msg::Twalk { newfid, .. } => Some(*newfid),
            _ => None,
        };
        let action = match self.rbac_action(&message) {
            Ok(action) => action,
            Err(ename) => return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]),
        };
        let was_tread = matches!(&message, Msg::Tread { .. });
        let was_twrite = matches!(&message, Msg::Twrite { .. });
        let quota_fid = message_quota_fid(&message);
        let mut quota_charge = precharged;
        if quota_charge.is_none() {
            match self.quota_admit(&message, now, soft_mount, deadline_ns) {
                QuotaAdmission::None => {}
                QuotaAdmission::Rejected(ename) => {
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
                    };
                    if !self.defer_request(entry) {
                        self.rollback_receipt(receipt, now_ns);
                        return Ok(alloc::vec![
                            self.seal_error(tag, handle, "quota deferred table full", now)?
                        ]);
                    }
                    return Ok(Vec::new());
                }
            }
        }
        let quota_now_ns = Self::quota_now_ns(now);
        let read_ctx = match &message {
            Msg::Tread { fid, offset, count } => {
                self.fids.get(fid).copied().map(|qid| (qid, *offset, *count))
            }
            _ => None,
        };
        if let Some(fence) = lease_fence
            && let Msg::Twrite { fid, .. } = &message
            && let Some(qid) = self.fids.get(fid).copied()
        {
            vfs.on_lease_fence(&qid, fence);
        }
        let (reply_type, reply) = match dispatch_base_format(
            message,
            &mut self.fids,
            &mut self.open_formats,
            vfs,
            self.msize,
            request_format,
        ) {
            Ok(pair) => pair,
            Err(ename) => {
                // Per 9P2000 remove(5), Tremove clunks the fid even when removing
                // the underlying file fails; release any held lease and retire
                // fid_meta so handle generations and lease pins stay balanced.
                if let FidAction::Remove { fid } = action
                    && !self.fids.contains_key(&fid)
                {
                    if let (Some(lease), Some((qid, owner))) = (&self.lease, lease_clunk) {
                        let _ = lease.release(qid.path, owner);
                    }
                    self.retire_fid(fid);
                }
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]);
            }
        };
        let pending_lease = match lease_open {
            Some((fid, mode)) => match self.acquire_open_lease(fid, mode, now, vfs) {
                Ok(lease) => lease,
                Err(_) => {
                    if let Some(receipt) = quota_charge {
                        self.rollback_receipt(receipt, quota_now_ns);
                    }
                    return Ok(alloc::vec![self.seal_error(tag, handle, "lease conflict", now)?]);
                }
            },
            None => None,
        };
        self.apply_fid_action(action);
        if let Some(fid) = sync_target {
            self.sync_fid(fid, vfs);
        }
        if let Some((fid, qid_path, lease_mode, generation)) = pending_lease {
            self.record_lease(fid, qid_path, lease_mode, generation, self.client_id);
        }
        if let (Some(lease), Some((qid, owner))) = (&self.lease, lease_clunk) {
            let _ = lease.release(qid.path, owner);
        }
        if let Some(fid) = clunk_fid {
            self.retire_fid(fid);
        }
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
                if let Some(receipt) = quota_charge {
                    self.rollback_receipt(receipt, quota_now_ns);
                }
                return Err(err);
            }
        };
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
                    self.leases.get(&qid.path).map(|lease| (lease.generation, 0))
                })
            });
        let mut exts = reply_volatility(&reply, vfs, &cap_token, lease_info);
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
        if let Some(receipt) = quota_charge
            && let Some(table) = &self.quota_table
        {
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
            let receipt = if let Some(actual) = actual {
                table.reconcile_short_read(receipt, quota_now_ns, actual)
            } else {
                receipt
            };
            let token = table.commit_charge(receipt);
            if let Some(token) = token {
                let target = match &reply {
                    Msg::Ropen { .. } => open_fid,
                    Msg::Rcreate { .. } => new_fid,
                    _ => None,
                };
                if let Some(fid) = target {
                    if let Some(meta) = self.fid_meta.get_mut(&fid) {
                        meta.quota_fid_token = Some(token);
                    } else {
                        table.release_fid(token);
                    }
                } else {
                    table.release_fid(token);
                }
            }
        }
        Ok(alloc::vec![frame])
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
                    Some(entry.receipt),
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
        let Some(meta) = self.fid_meta.get(&fid).cloned() else {
            return self.seal_error(tag, handle, "bad fid", now);
        };
        if meta.owner_client_id != self.client_id {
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
        match vfs.sync_fenced(&meta.qid, lease_generation) {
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

/// The `EXT_QID_VOLATILITY` record an R-message carries, when it names a
/// qid: Rwalk (the last walked element), Ropen, Rcreate or Rattach.
pub(crate) fn reply_volatility<'a>(
    reply: &Msg,
    vfs: &dyn ExportVfs,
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
    let class = qid.map(|qid| vfs.volatility(qid));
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
            Msg::Tattach { fid, .. } => {
                let qid = vfs.root_qid();
                fids.insert(fid, qid);
                formats.remove(&fid);
                (wire::RATTACH, Msg::Rattach { qid })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let mut qids = Vec::new();
                let mut from = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                for name in &wname {
                    match vfs.walk(&from, name) {
                        Ok(qid) => {
                            qids.push(qid);
                            from = qid;
                        }
                        Err(_) => return Err("no such file"),
                    }
                }
                fids.insert(newfid, from);
                formats.remove(&newfid);
                (wire::RWALK, Msg::Rwalk { wqid: qids })
            }
            Msg::Topen { fid, mode } => {
                let qid = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                vfs.open(&qid, mode, open_format)?;
                formats.insert(fid, open_format);
                (wire::ROPEN, Msg::Ropen { qid, iounit: msize })
            }
            Msg::Tcreate { fid, name, mode, .. } => {
                let Some(from) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let qid = vfs.create(&from, &name, mode)?;
                vfs.open(&qid, mode, open_format)?;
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
                let data = vfs.read_with_format(&qid, offset, want, format)?;
                if data.len() > want as usize {
                    return Err("read exceeds requested count");
                }
                (wire::RREAD, Msg::Rread { data })
            }
            Msg::Twrite { fid, offset, data } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let count = vfs.write(&qid, offset, &data)?;
                (wire::RWRITE, Msg::Rwrite { count })
            }
            Msg::Tclunk { fid } => {
                formats.remove(&fid);
                if let Some(qid) = fids.remove(&fid) {
                    vfs.clunk(&qid);
                }
                (wire::RCLUNK, Msg::Rclunk)
            }
            Msg::Tremove { fid } => {
                formats.remove(&fid);
                let Some(qid) = fids.remove(&fid) else {
                    return Err("bad fid");
                };
                vfs.remove(&qid)?;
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

/// The O(1) mid-session capability revocation check (`verify_active_cap_entry`).
pub fn verify_active_cap_entry(crl: &RoaringCrl, cert: &MeshCert) -> core::result::Result<(), CertError> {
    let serial = cert.serial_id();
    if crl.is_serial_revoked(serial) {
        return Err(CertError::RevokedSerial(serial));
    }
    let uid = cert.principal_uid();
    if uid != 0 && crl.is_principal_revoked(uid) {
        return Err(CertError::RevokedPrincipal(uid));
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

    fn crl(&self) -> &dyn CrlChecker {
        self.session.reclaim_crl.as_ref()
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

    fn is_write_fenced(&self, _handle: StatefulHandle) -> bool {
        false
    }

    fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        self.session.leases.get(&qid_path).map(|lease| lease.generation)
    }

    fn lease_conflicts(
        &self,
        qid_path: u64,
        mode: ReclaimLeaseMode,
        client_id: u32,
        expected_generation: u64,
        migrating_readers: u32,
    ) -> bool {
        let Some(lease) = self.session.leases.get(&qid_path) else { return true };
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
        self.session
            .leases
            .get(&qid_path)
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
        let Some(lease) = self.session.leases.get_mut(&qid_path) else { return };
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
        if let Some(broker) = self.session.lease.clone() {
            let _ = broker.acquire_read(qid_path, dst_client_id, 0);
            if !keep_src {
                let _ = broker.release(qid_path, src_client_id);
            }
        }
    }

    fn commit_writer_swap(&mut self, qid_path: u64, src_client_id: u32, dst_client_id: u32) {
        if let Some(lease) = self.session.leases.get_mut(&qid_path)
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
            validated_quota_id: QuotaProfileId::UNLIMITED,
            opened: true,
            principal_uid: 0,
            claims_mask: 0,
            verified_identity: None,
            owner_client_id: 1,
            qid: Qid { path: qid_path, vers: 0, typ: 0 },
            volatility: VolatilityClass::Immutable,
            lease_mode: 0,
            lease_generation: 0,
            handle,
            quota_fid_token: None,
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
}
