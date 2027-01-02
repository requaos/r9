//! reclaim_batch — the revoke-free, two-phase `Treclaim(LIVE_SWAP)` batch
//! engine (ADR-008 Rev 2).
//!
//! Phase 1 validates the whole batch — header, keyed BLAKE3 `handoff_proof`,
//! the `revoked.roar` CRL, and every FID's ownership and lease precondition —
//! and mutates nothing.  Phase 2 is infallible: FID ownership and `ClientSet`
//! interests move from the source client to the destination client with the
//! exact `lease_generation` preserved and zero `Tlease_revoke` emissions.
//!
//! [`ReclaimStore`] is the only seam the server implements (over the FID slab
//! and the lease table); this module owns the wire protocol and the
//! validate-then-commit boundary.  The store supplies the lock discipline.
#![no_std]
#![allow(unused_attributes)] // `#![no_std]` documents the module contract; the crate root sets it.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crypto::identity::{
    AuthorityKey, CertificateRef, CrlError, CrlFields, CrlState, Domain, FreshCrl, IssuerId,
    KeyId, Revocations, RootPin, Serial, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use ds::clientset::ClientSet;
use ds::idset64::IdSet64;

use crate::fid::{StatefulHandle, VolatilityClass};
use crate::migration_wire::{
    RECLAIM_STATUS_ABORTED_CONFLICT, RECLAIM_STATUS_ABORTED_CRL, RECLAIM_STATUS_ABORTED_VALIDATION,
    RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, ReclaimSwapResult, RreclaimBatchHdr,
    TreclaimBatchHdr,
};

/// The lease interest a migrating FID holds; the same numbering as
/// [`ReclaimSwapEntry::requested_lease_mode`].
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LeaseMode {
    /// No lease (a `QTVOLATILE` handle).
    None = 0,
    /// A shared reader.
    SharedRead = 1,
    /// The exclusive writer.
    ExclusiveWrite = 2,
}

impl LeaseMode {
    /// The mode a wire byte names, or `None` for an unknown byte.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1 => Some(Self::SharedRead),
            2 => Some(Self::ExclusiveWrite),
            _ => None,
        }
    }
}

/// The authenticated Control-lane caller bound by the dispatcher.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ReclaimCallerCtx {
    /// The source node's pooled connection.
    pub src_client_id: u32,
    /// The destination node's pooled connection.
    pub dst_client_id: u32,
    /// The destination node id bound by the transport channel.
    pub dst_node_id: [u8; 16],
    /// The migrating principal, checked against every FID and the CRL.
    pub principal_uid: Option<Uid>,
    /// The source node's certificate serial (full-width).
    pub src_cert_serial: u64,
    /// The destination node's certificate serial (full-width).
    pub dst_cert_serial: u64,
}

/// Complete canonical certificate references for a live-swap caller. The leaf
/// and optional parent references are rechecked under fresh CRL state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReclaimCertificates {
    pub src_leaf: CertificateRef,
    pub src_parent: Option<CertificateRef>,
    pub dst_leaf: CertificateRef,
    pub dst_parent: Option<CertificateRef>,
}

/// The FID facts Phase 1 validates and Phase 2 rebinds.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FidSnapshot {
    /// The owning pooled connection.
    pub client_id: u32,
    /// The owning principal (`EXT_CAP_TOKEN` scope).
    pub principal_uid: Option<Uid>,
    /// The authoritative resource path.
    pub qid_path: u64,
    /// The FID's volatility class.
    pub volatility: VolatilityClass,
    /// `0`, `1` or `2` (see [`LeaseMode`]).
    pub lease_mode: u8,
    /// The lease generation the FID observed.
    pub lease_generation: u64,
}

/// The FID slab and lease table seam the server implements.
///
/// Phase 1 uses only the `&self` methods; Phase 2 uses the `&mut self`
/// methods, which are infallible because Phase 1 validated every entry.  No
/// implementation of this trait may emit a `Tlease_revoke` or bump a
/// `lease_generation` from a commit method.
pub trait ReclaimStore {
    /// The server generation epoch every handle must carry.
    fn server_epoch(&self) -> u16;

    /// The authenticated caller context for this request.
    fn caller(&self) -> ReclaimCallerCtx;

    /// The current fresh canonical `R9CRL\0\0\0` view, or `None` when missing/stale.
    fn crl(&self) -> Option<FreshCrl<'_>> {
        None
    }

    /// The full leaf/parent certificate references for the authenticated caller.
    fn certificates(&self, _caller: ReclaimCallerCtx) -> Option<ReclaimCertificates> {
        None
    }

    /// Resolve `handle` to its occupied slot, or `None` when the generation
    /// no longer matches (a stale source handle).
    fn inspect_fid(&self, handle: StatefulHandle) -> Option<FidSnapshot>;

    /// Whether an active writer fence conflicts with `handle`.
    fn is_write_fenced(&self, handle: StatefulHandle) -> bool;

    /// The lease generation for `qid_path`, or `None` when no lease exists.
    fn lease_generation(&self, qid_path: u64) -> Option<u64>;

    /// Whether the lease forbids moving one `client_id` interest of `mode`:
    /// a missing record, a stale `expected_generation`, pending revokes, a
    /// foreign writer, a missing reader, or too few pinned reader FIDs.
    fn lease_conflicts(
        &self,
        qid_path: u64,
        mode: LeaseMode,
        client_id: u32,
        expected_generation: u64,
        migrating_readers: u32,
    ) -> bool;

    /// The `client_id` reader FID pins on `qid_path`, including the FID being
    /// migrated; the source keeps its lease when this is greater than one.
    fn reader_pins(&self, qid_path: u64, client_id: u32) -> u32;

    /// Rebind the slot from its current owner to `dst_client_id` and rotate
    /// the handle generation (`65535 -> 1`, never `0`), fencing the old
    /// handle without freeing the slot.
    fn transfer_fid(&mut self, old_handle: StatefulHandle, dst_client_id: u32) -> StatefulHandle;

    /// Move one shared reader interest with [`ClientSet::swap_client`], which
    /// deduplicates the destination cohort; `lease_generation` is untouched.
    ///
    /// [`ClientSet::swap_client`]: ds::clientset::ClientSet::swap_client
    fn commit_reader_swap(
        &mut self,
        qid_path: u64,
        src_client_id: u32,
        dst_client_id: u32,
        keep_src: bool,
    );

    /// Move the exclusive writer to `dst_client_id`; the generation is
    /// untouched.
    fn commit_writer_swap(&mut self, qid_path: u64, src_client_id: u32, dst_client_id: u32);
}

/// Canonical byte sequence over the authenticated `ReclaimCallerCtx` that the
/// `R9DSMIG\0` ticket's `caller_context_digest` binds.
pub fn canonical_caller_context(ctx: &ReclaimCallerCtx) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + 4 + 16 + 1 + 8 + 8 + 8);
    out.extend_from_slice(b"r9 reclaim caller ctx v1\0");
    out.extend_from_slice(&ctx.src_client_id.to_le_bytes());
    out.extend_from_slice(&ctx.dst_client_id.to_le_bytes());
    out.extend_from_slice(&ctx.dst_node_id);
    match ctx.principal_uid {
        Some(uid) => {
            out.push(1);
            out.extend_from_slice(&uid.get().to_le_bytes());
        }
        None => {
            out.push(0);
            out.extend_from_slice(&0u64.to_le_bytes());
        }
    }
    out.extend_from_slice(&ctx.src_cert_serial.to_le_bytes());
    out.extend_from_slice(&ctx.dst_cert_serial.to_le_bytes());
    out
}

/// `BLAKE3("r9 domstate caller ctx\0" || canonical_caller_context(ctx))`.
pub fn caller_context_digest(ctx: &ReclaimCallerCtx) -> [u8; 32] {
    r9_domstate::record::caller_context_digest(&canonical_caller_context(ctx))
}

/// Inputs the certified export binds to a presented `R9DSMIG\0` ticket before
/// letting a magic-tagged `TRECLAIM(LIVE_SWAP)` batch reach the local commit.
#[derive(Clone, Debug)]
pub struct MigrationTicketInputs<'a> {
    pub batch_raw: &'a [u8],
    pub caller: ReclaimCallerCtx,
    pub export_id: [u8; 16],
    pub logical_session_id: [u8; 16],
    pub session_version: u64,
    pub journal_high_water_mark: u64,
    pub journal_backed_up_high_water_mark: u64,
    pub fid_stream_state_digest: [u8; 32],
    pub required_bytes: u64,
    pub required_ops: u64,
    pub required_fids: u64,
    pub required_streams: u64,
    pub now_unix_ms: u64,
}

/// A non-forgeable validated migration ticket bound to one canonical LIVE_SWAP
/// request fingerprint.  Only [`validate_migration_ticket`] constructs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedMigrationTicket {
    record: r9_domstate::record::MigrationRecord,
    batch_fingerprint: [u8; 32],
}

impl ValidatedMigrationTicket {
    pub fn record(&self) -> &r9_domstate::record::MigrationRecord {
        &self.record
    }

    pub fn migration_id(&self) -> [u8; 16] {
        self.record.migration_id
    }

    pub fn batch_fingerprint(&self) -> [u8; 32] {
        self.batch_fingerprint
    }

    pub fn batch_nonce(&self) -> u64 {
        self.record.batch_nonce
    }

    pub fn src_node_id(&self) -> [u8; 16] {
        self.record.src_node_id
    }

    pub fn dst_node_id(&self) -> [u8; 16] {
        self.record.dst_node_id
    }

    pub fn expected_session_version(&self) -> u64 {
        self.record.expected_session_version
    }

    pub fn operation_journal_high_water_mark(&self) -> u64 {
        self.record.operation_journal_high_water_mark
    }
}

/// Validate a quorum-prepared ticket against the complete request, session,
/// caller, journal high-water mark, FID/stream state digest and resource
/// vector.  Every failure is a closed refusal before any store mutation.
pub fn validate_migration_ticket(
    ticket: &r9_domstate::record::MigrationRecord,
    inputs: &MigrationTicketInputs<'_>,
) -> Result<ValidatedMigrationTicket, &'static str> {
    use r9_domstate::record::{MigrationState, live_swap_request_fingerprint};
    ticket.validate_canonical().map_err(|_| "migration ticket malformed")?;
    match ticket.state {
        MigrationState::Prepared => {}
        MigrationState::Committed => return Err("migration ticket already committed"),
        MigrationState::Aborted => return Err("migration ticket aborted"),
    }
    if ticket.issued_unix_ms == 0
        || inputs.now_unix_ms < ticket.issued_unix_ms
        || inputs.now_unix_ms > ticket.expires_unix_ms
    {
        return Err("migration ticket expired or not yet valid");
    }
    if ticket.export_id != inputs.export_id
        || ticket.logical_session_id != inputs.logical_session_id
    {
        return Err("migration ticket session mismatch");
    }
    if ticket.expected_session_version != inputs.session_version {
        return Err("migration ticket session version mismatch");
    }
    if ticket.caller_context_digest != caller_context_digest(&inputs.caller) {
        return Err("migration ticket caller mismatch");
    }
    let hdr = TreclaimBatchHdr::decode(inputs.batch_raw)
        .map_err(|_| "migration ticket batch invalid")?;
    let fingerprint = live_swap_request_fingerprint(inputs.batch_raw);
    if ticket.live_swap_request_fingerprint != fingerprint {
        return Err("migration ticket request fingerprint mismatch");
    }
    if hdr.batch_nonce != ticket.batch_nonce {
        return Err("migration ticket batch nonce mismatch");
    }
    if hdr.src_node_id != ticket.src_node_id || hdr.dst_node_id != ticket.dst_node_id {
        return Err("migration ticket node mismatch");
    }
    if inputs.journal_high_water_mark != ticket.operation_journal_high_water_mark {
        return Err("migration ticket journal high-water mismatch");
    }
    if inputs.journal_backed_up_high_water_mark < ticket.operation_journal_high_water_mark {
        return Err("migration journal prefix unreplicated");
    }
    if inputs.fid_stream_state_digest != ticket.fid_stream_state_digest {
        return Err("migration ticket fid/stream state mismatch");
    }
    if inputs.required_bytes != ticket.required_bytes
        || inputs.required_ops != ticket.required_ops
        || inputs.required_fids != ticket.required_fids
        || inputs.required_streams != ticket.required_streams
    {
        return Err("migration ticket resource vector mismatch");
    }
    Ok(ValidatedMigrationTicket { record: ticket.clone(), batch_fingerprint: fingerprint })
}

/// Executes one `Treclaim(LIVE_SWAP)` request body and returns the serialized
/// `Rreclaim (137)` body.
///
/// Phase 1 rejects the batch before any mutation: a decode or ownership
/// failure reports [`RECLAIM_STATUS_ABORTED_VALIDATION`], a CRL hit reports
/// [`RECLAIM_STATUS_ABORTED_CRL`], and a lease or fence conflict reports
/// [`RECLAIM_STATUS_ABORTED_CONFLICT`], each with the first failing entry
/// index.  Phase 2 commits every entry and replies
/// [`RECLAIM_STATUS_COMMITTED`], echoing each `fgrp_fd`, the rotated active
/// handle, the preserved `lease_generation` and the granted mode.
pub fn process_live_swap_batch(
    raw_req: &[u8],
    handoff_key: &[u8; 32],
    store: &mut dyn ReclaimStore,
) -> Vec<u8> {
    process_live_swap_batch_inner(raw_req, handoff_key, store)
}

/// Certified-export variant: requires a validated quorum-prepared ticket
/// bound to these exact request bytes before entering Phase 1.
pub fn process_certified_live_swap_batch(
    raw_req: &[u8],
    handoff_key: &[u8; 32],
    ticket: &ValidatedMigrationTicket,
    store: &mut dyn ReclaimStore,
) -> Result<Vec<u8>, &'static str> {
    use r9_domstate::record::{MigrationState, live_swap_request_fingerprint};
    if ticket.record.state != MigrationState::Prepared {
        return Err("migration ticket not prepared");
    }
    if live_swap_request_fingerprint(raw_req) != ticket.batch_fingerprint
        || ticket.record.live_swap_request_fingerprint != ticket.batch_fingerprint
    {
        return Err("migration ticket request fingerprint mismatch");
    }
    let hdr = TreclaimBatchHdr::decode(raw_req).map_err(|_| "migration ticket batch invalid")?;
    if hdr.batch_nonce != ticket.record.batch_nonce
        || hdr.src_node_id != ticket.record.src_node_id
        || hdr.dst_node_id != ticket.record.dst_node_id
    {
        return Err("migration ticket node/nonce mismatch");
    }
    Ok(process_live_swap_batch_inner(raw_req, handoff_key, store))
}

fn process_live_swap_batch_inner(
    raw_req: &[u8],
    handoff_key: &[u8; 32],
    store: &mut dyn ReclaimStore,
) -> Vec<u8> {
    let caller = store.caller();
    let epoch = store.server_epoch();

    let hdr = match TreclaimBatchHdr::decode(raw_req) {
        Ok(hdr) => hdr,
        Err(_) => return abort_reply(RECLAIM_STATUS_ABORTED_VALIDATION, 0, epoch, 0),
    };
    let count = hdr.entry_count as usize;
    let needed_bytes = TreclaimBatchHdr::LEN + count * ReclaimSwapEntry::LEN;
    if raw_req.len() != needed_bytes
        || caller.src_client_id == caller.dst_client_id
        || hdr.dst_node_id != caller.dst_node_id
    {
        return abort_reply(RECLAIM_STATUS_ABORTED_VALIDATION, 0, epoch, hdr.batch_nonce);
    }

    // Constant-time keyed BLAKE3 proof over the authenticated handoff tuple.
    if hdr.verify_handoff_proof(handoff_key).is_err() {
        return abort_reply(RECLAIM_STATUS_ABORTED_VALIDATION, 0, epoch, hdr.batch_nonce);
    }

    // Fail-closed fresh CRL gate over complete canonical references and UID.
    let Some(principal_uid) = caller.principal_uid else {
        return abort_reply(RECLAIM_STATUS_ABORTED_VALIDATION, 0, epoch, hdr.batch_nonce);
    };
    let Some(crl) = store.crl() else {
        return abort_reply(RECLAIM_STATUS_ABORTED_CRL, 0, epoch, hdr.batch_nonce);
    };
    let Some(certs) = store.certificates(caller) else {
        return abort_reply(RECLAIM_STATUS_ABORTED_CRL, 0, epoch, hdr.batch_nonce);
    };
    let domain = crl.domain();
    if certs.src_leaf.domain != domain
        || certs.dst_leaf.domain != domain
        || certs.src_parent.is_some_and(|p| p.domain != domain)
        || certs.dst_parent.is_some_and(|p| p.domain != domain)
        || crl.is_certificate_revoked(certs.src_leaf)
        || certs.src_parent.is_some_and(|p| crl.is_certificate_revoked(p))
        || crl.is_certificate_revoked(certs.dst_leaf)
        || certs.dst_parent.is_some_and(|p| crl.is_certificate_revoked(p))
        || crl.is_user_revoked(domain, principal_uid)
    {
        return abort_reply(RECLAIM_STATUS_ABORTED_CRL, 0, epoch, hdr.batch_nonce);
    }

    // ------------------------------------------------------------------
    // Phase 1: validate every entry before mutating any store state.
    // ------------------------------------------------------------------
    let mut entries: Vec<ReclaimSwapEntry> = Vec::with_capacity(count);
    for index in 0..count {
        let offset = TreclaimBatchHdr::LEN + index * ReclaimSwapEntry::LEN;
        let entry = match ReclaimSwapEntry::decode(&raw_req[offset..offset + ReclaimSwapEntry::LEN])
        {
            Ok(entry) => entry,
            Err(_) => {
                return abort_reply(
                    RECLAIM_STATUS_ABORTED_VALIDATION,
                    index as u16,
                    epoch,
                    hdr.batch_nonce,
                );
            }
        };
        if entry.handle.epoch != epoch {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        if entries.iter().any(|prev: &ReclaimSwapEntry| {
            prev.handle.shard_id == entry.handle.shard_id
                && prev.handle.slot_idx == entry.handle.slot_idx
        }) {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        entries.push(entry);
    }

    let mut resolved: Vec<(u64, LeaseMode)> = Vec::with_capacity(count);
    let mut reader_fids_per_qid: Vec<(u64, u32)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(fid) = store.inspect_fid(entry.handle) else {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        };
        if fid.client_id != caller.src_client_id
            || fid.principal_uid != Some(principal_uid)
            || fid.volatility != entry.volatility
        {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        if fid.lease_mode != entry.requested_lease_mode {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_CONFLICT,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        let Some(mode) = LeaseMode::from_u8(entry.requested_lease_mode) else {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        };
        match (entry.volatility, mode) {
            (VolatilityClass::Immutable, _) => {
                return abort_reply(
                    RECLAIM_STATUS_ABORTED_VALIDATION,
                    index as u16,
                    epoch,
                    hdr.batch_nonce,
                );
            }
            (VolatilityClass::Leased, LeaseMode::SharedRead | LeaseMode::ExclusiveWrite) => {}
            (VolatilityClass::Volatile, LeaseMode::None) => {}
            _ => {
                return abort_reply(
                    RECLAIM_STATUS_ABORTED_VALIDATION,
                    index as u16,
                    epoch,
                    hdr.batch_nonce,
                );
            }
        }
        if mode != LeaseMode::None && fid.lease_generation != entry.expected_lease_gen {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_CONFLICT,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        if store.is_write_fenced(entry.handle) {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_CONFLICT,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
        if mode == LeaseMode::SharedRead {
            match reader_fids_per_qid.binary_search_by_key(&fid.qid_path, |&(qid, _)| qid) {
                Ok(at) => reader_fids_per_qid[at].1 += 1,
                Err(at) => reader_fids_per_qid.insert(at, (fid.qid_path, 1)),
            }
        }
        resolved.push((fid.qid_path, mode));
    }

    // Lease preconditions are checked as a second pass so every entry is
    // judged against the same untouched table, whatever order Phase 2
    // commits in.
    for (index, entry) in entries.iter().enumerate() {
        let (qid_path, mode) = resolved[index];
        if mode == LeaseMode::None {
            continue;
        }
        let migrating_readers = reader_fids_per_qid
            .binary_search_by_key(&qid_path, |&(qid, _)| qid)
            .map(|at| reader_fids_per_qid[at].1)
            .unwrap_or(0);
        if store.lease_conflicts(
            qid_path,
            mode,
            caller.src_client_id,
            entry.expected_lease_gen,
            migrating_readers,
        ) {
            return abort_reply(
                RECLAIM_STATUS_ABORTED_CONFLICT,
                index as u16,
                epoch,
                hdr.batch_nonce,
            );
        }
    }

    // ------------------------------------------------------------------
    // Phase 2: infallible commit.  No revokes, no generation bumps.
    // ------------------------------------------------------------------
    let mut out = alloc::vec![0u8; RreclaimBatchHdr::LEN + count * ReclaimSwapResult::LEN];
    let reply_hdr = RreclaimBatchHdr {
        status: RECLAIM_STATUS_COMMITTED,
        committed_count: count as u16,
        first_failed_idx: 0,
        server_epoch: epoch,
        batch_nonce: hdr.batch_nonce,
    };
    reply_hdr.encode(&mut out[..RreclaimBatchHdr::LEN]).expect("the reply header buffer is exact");

    for (index, entry) in entries.iter().enumerate() {
        let (qid_path, mode) = resolved[index];
        let active_handle = store.transfer_fid(entry.handle, caller.dst_client_id);
        let inherited_lease_gen = match mode {
            LeaseMode::None => entry.expected_lease_gen,
            LeaseMode::SharedRead => {
                let keep_src = store.reader_pins(qid_path, caller.src_client_id) > 1;
                store.commit_reader_swap(
                    qid_path,
                    caller.src_client_id,
                    caller.dst_client_id,
                    keep_src,
                );
                store.lease_generation(qid_path).expect("validated in Phase 1")
            }
            LeaseMode::ExclusiveWrite => {
                store.commit_writer_swap(qid_path, caller.src_client_id, caller.dst_client_id);
                store.lease_generation(qid_path).expect("validated in Phase 1")
            }
        };
        let result = ReclaimSwapResult {
            fgrp_fd: entry.fgrp_fd,
            granted_lease_mode: mode as u8,
            active_handle,
            inherited_lease_gen,
        };
        let offset = RreclaimBatchHdr::LEN + index * ReclaimSwapResult::LEN;
        result
            .encode(&mut out[offset..offset + ReclaimSwapResult::LEN])
            .expect("the result buffer is exact");
    }
    out
}

fn abort_reply(status: u16, first_failed_idx: u16, server_epoch: u16, batch_nonce: u64) -> Vec<u8> {
    let mut out = alloc::vec![0u8; RreclaimBatchHdr::LEN];
    RreclaimBatchHdr { status, committed_count: 0, first_failed_idx, server_epoch, batch_nonce }
        .encode(&mut out)
        .expect("the abort header buffer is exact");
    out
}

struct MemoryFid {
    generation: u16,
    ownership: FidSnapshot,
}

struct MemoryLease {
    generation: u64,
    exclusive_owner: Option<u32>,
    sharers: ClientSet,
    pending_revokes: u32,
    reader_pins: BTreeMap<u32, u32>,
}

const DEFAULT_CRL_SEED: [u8; 32] = [0x5A; 32];
const DEFAULT_CRL_PUBLISHED: u64 = 100;
const DEFAULT_CRL_NOW: u64 = 100;

fn default_crl_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name("reclaim.test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&DEFAULT_CRL_SEED),
        },
    }
}

/// A deterministic in-memory [`ReclaimStore`] over canonical CRL state.
pub struct MemoryReclaimStore {
    caller: ReclaimCallerCtx,
    server_epoch: u16,
    crl_pin: RootPin,
    crl_seed: [u8; 32],
    crl_fields: CrlFields,
    crl_uids: IdSet64,
    crl_serials: BTreeMap<IssuerId, IdSet64>,
    crl_state: CrlState,
    crl_published_unix: u64,
    crl_now_unix: u64,
    certificates: Option<ReclaimCertificates>,
    fids: BTreeMap<(u8, u16), MemoryFid>,
    leases: BTreeMap<u64, MemoryLease>,
    fenced: BTreeSet<(u8, u16)>,
    revokes_emitted: u32,
}

impl MemoryReclaimStore {
    /// An empty store bound to one authenticated caller with a fresh empty CRL.
    pub fn new(caller: ReclaimCallerCtx, server_epoch: u16) -> Self {
        let pin = default_crl_pin();
        let fields = CrlFields { seq: 1, current_epoch: 1, min_valid_epoch: 0 };
        let mut store = Self {
            caller,
            server_epoch,
            crl_pin: pin,
            crl_seed: DEFAULT_CRL_SEED,
            crl_fields: fields,
            crl_uids: IdSet64::new(),
            crl_serials: BTreeMap::new(),
            crl_state: CrlState::default(),
            crl_published_unix: DEFAULT_CRL_PUBLISHED,
            crl_now_unix: DEFAULT_CRL_NOW,
            certificates: None,
            fids: BTreeMap::new(),
            leases: BTreeMap::new(),
            fenced: BTreeSet::new(),
            revokes_emitted: 0,
        };
        store.rebuild_crl();
        store
    }

    /// Install a canonical CRL fixture signed by `pin` at `published_unix`.
    pub fn set_canonical_crl(
        &mut self,
        pin: RootPin,
        bytes: &[u8],
        published_unix: u64,
        now_unix: u64,
    ) -> core::result::Result<(), CrlError> {
        let verified = VerifiedCrl::verify(bytes, &pin, published_unix)?;
        let state = CrlState::restore(verified);
        let _ = state.fresh(now_unix)?;
        self.crl_pin = pin;
        self.crl_state = state;
        self.crl_published_unix = published_unix;
        self.crl_now_unix = now_unix;
        Ok(())
    }

    /// Override the full certificate references checked by the CRL gate.
    pub fn set_certificates(&mut self, certificates: ReclaimCertificates) {
        self.certificates = Some(certificates);
    }

    fn rebuild_crl(&mut self) {
        let mut sets: Vec<(IssuerId, IdSet64)> = Vec::new();
        for (issuer, set) in &self.crl_serials {
            if !set.is_empty() {
                sets.push((*issuer, set.clone()));
            }
        }
        sets.sort_by_key(|(issuer, _)| *issuer);
        let issuers: Vec<(IssuerId, &IdSet64)> =
            sets.iter().map(|(issuer, set)| (*issuer, set)).collect();
        let bytes = self
            .crl_fields
            .sign(&self.crl_pin, &self.crl_uids, &issuers, &self.crl_seed)
            .expect("in-memory canonical CRL signs");
        let verified = VerifiedCrl::verify(&bytes, &self.crl_pin, self.crl_published_unix)
            .expect("in-memory canonical CRL verifies");
        self.crl_state = CrlState::restore(verified);
    }

    /// Inserts a `QTVOLATILE` FID with no lease.
    pub fn insert_volatile(
        &mut self,
        handle: StatefulHandle,
        qid_path: u64,
        client_id: u32,
        principal_uid: Option<Uid>,
    ) {
        self.insert_fid(
            handle,
            FidSnapshot {
                client_id,
                principal_uid,
                qid_path,
                volatility: VolatilityClass::Volatile,
                lease_mode: LeaseMode::None as u8,
                lease_generation: 0,
            },
        );
    }

    /// Inserts one shared-reader FID and its pin on the lease.
    pub fn insert_leased_reader(
        &mut self,
        handle: StatefulHandle,
        qid_path: u64,
        client_id: u32,
        principal_uid: Option<Uid>,
        lease_generation: u64,
    ) {
        let lease = self.lease_mut(qid_path, lease_generation);
        lease.sharers.insert(client_id);
        let pins = lease.reader_pins.entry(client_id).or_insert(0);
        *pins = pins.saturating_add(1);
        self.insert_fid(
            handle,
            FidSnapshot {
                client_id,
                principal_uid,
                qid_path,
                volatility: VolatilityClass::Leased,
                lease_mode: LeaseMode::SharedRead as u8,
                lease_generation,
            },
        );
    }

    /// Inserts the exclusive-writer FID for `qid_path`.
    pub fn insert_leased_writer(
        &mut self,
        handle: StatefulHandle,
        qid_path: u64,
        client_id: u32,
        principal_uid: Option<Uid>,
        lease_generation: u64,
    ) {
        let lease = self.lease_mut(qid_path, lease_generation);
        lease.exclusive_owner = Some(client_id);
        self.insert_fid(
            handle,
            FidSnapshot {
                client_id,
                principal_uid,
                qid_path,
                volatility: VolatilityClass::Leased,
                lease_mode: LeaseMode::ExclusiveWrite as u8,
                lease_generation,
            },
        );
    }

    /// Marks `handle` as carrying a conflicting active write fence.
    pub fn fence_handle(&mut self, handle: StatefulHandle) {
        self.fenced.insert(Self::key(handle));
    }

    /// Revokes a certificate serial under the default issuer in the canonical CRL.
    pub fn revoke_serial(&mut self, serial: impl Into<u64>) {
        let issuer = self.crl_pin.key.issuer_id;
        let set = self.crl_serials.entry(issuer).or_insert_with(IdSet64::new);
        if set.insert(serial.into()) {
            self.crl_fields.seq = self.crl_fields.seq.saturating_add(1).max(1);
            self.rebuild_crl();
        }
    }

    /// Revokes a complete issuer-qualified certificate reference.
    pub fn revoke_certificate(&mut self, reference: CertificateRef) {
        let set = self.crl_serials.entry(reference.issuer_id).or_insert_with(IdSet64::new);
        if set.insert(reference.serial.get()) {
            self.crl_fields.seq = self.crl_fields.seq.saturating_add(1).max(1);
            self.rebuild_crl();
        }
    }

    /// Revokes a principal UID in the canonical CRL.
    pub fn revoke_principal(&mut self, principal_uid: Uid) {
        if self.crl_uids.insert(principal_uid.get()) {
            self.crl_fields.seq = self.crl_fields.seq.saturating_add(1).max(1);
            self.rebuild_crl();
        }
    }

    /// The `Tlease_revoke` frames this store has emitted (always zero for the
    /// live-swap path).
    pub fn revokes_emitted(&self) -> u32 {
        self.revokes_emitted
    }

    /// Whether `handle` still resolves (its generation was not rotated).
    pub fn fid_live(&self, handle: StatefulHandle) -> bool {
        self.inspect_fid(handle).is_some()
    }

    /// The current owner of the slot `handle` names, ignoring the generation.
    pub fn fid_owner(&self, handle: StatefulHandle) -> Option<u32> {
        self.fids.get(&Self::key(handle)).map(|fid| fid.ownership.client_id)
    }

    /// The reader cohort of `qid_path`.
    pub fn sharers(&self, qid_path: u64) -> Option<&ClientSet> {
        self.leases.get(&qid_path).map(|lease| &lease.sharers)
    }

    fn key(handle: StatefulHandle) -> (u8, u16) {
        (handle.shard_id, handle.slot_idx)
    }

    fn insert_fid(&mut self, handle: StatefulHandle, ownership: FidSnapshot) {
        self.fids.insert(Self::key(handle), MemoryFid { generation: handle.r#gen, ownership });
    }

    fn lease_mut(&mut self, qid_path: u64, generation: u64) -> &mut MemoryLease {
        let lease = self.leases.entry(qid_path).or_insert_with(|| MemoryLease {
            generation,
            exclusive_owner: None,
            sharers: ClientSet::new(),
            pending_revokes: 0,
            reader_pins: BTreeMap::new(),
        });
        lease.generation = generation;
        lease
    }
}

impl ReclaimStore for MemoryReclaimStore {
    fn server_epoch(&self) -> u16 {
        self.server_epoch
    }

    fn caller(&self) -> ReclaimCallerCtx {
        self.caller
    }

    fn crl(&self) -> Option<FreshCrl<'_>> {
        self.crl_state.fresh(self.crl_now_unix).ok()
    }

    fn certificates(&self, caller: ReclaimCallerCtx) -> Option<ReclaimCertificates> {
        if let Some(certs) = self.certificates {
            return Some(certs);
        }
        let domain = self.crl_pin.domain;
        let issuer_id = self.crl_pin.key.issuer_id;
        let serial = |value: u64| Serial::new(value).ok();
        Some(ReclaimCertificates {
            src_leaf: CertificateRef { domain, issuer_id, serial: serial(caller.src_cert_serial)? },
            src_parent: None,
            dst_leaf: CertificateRef { domain, issuer_id, serial: serial(caller.dst_cert_serial)? },
            dst_parent: None,
        })
    }

    fn inspect_fid(&self, handle: StatefulHandle) -> Option<FidSnapshot> {
        let fid = self.fids.get(&Self::key(handle))?;
        if fid.generation != handle.r#gen {
            return None;
        }
        Some(fid.ownership)
    }

    fn is_write_fenced(&self, handle: StatefulHandle) -> bool {
        self.fenced.contains(&Self::key(handle))
    }

    fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        self.leases.get(&qid_path).map(|lease| lease.generation)
    }

    fn lease_conflicts(
        &self,
        qid_path: u64,
        mode: LeaseMode,
        client_id: u32,
        expected_generation: u64,
        migrating_readers: u32,
    ) -> bool {
        let Some(lease) = self.leases.get(&qid_path) else { return true };
        if lease.pending_revokes != 0 || lease.generation != expected_generation {
            return true;
        }
        match mode {
            LeaseMode::None => false,
            LeaseMode::SharedRead => {
                lease.exclusive_owner.is_some()
                    || !lease.sharers.contains(client_id)
                    || lease.reader_pins.get(&client_id).copied().unwrap_or(0) < migrating_readers
            }
            LeaseMode::ExclusiveWrite => {
                lease.exclusive_owner != Some(client_id) || !lease.sharers.is_empty()
            }
        }
    }

    fn reader_pins(&self, qid_path: u64, client_id: u32) -> u32 {
        self.leases
            .get(&qid_path)
            .and_then(|lease| lease.reader_pins.get(&client_id))
            .copied()
            .unwrap_or(0)
    }

    fn transfer_fid(&mut self, old_handle: StatefulHandle, dst_client_id: u32) -> StatefulHandle {
        let fid = self.fids.get_mut(&Self::key(old_handle)).expect("Phase 1 validated the slot");
        debug_assert_eq!(fid.generation, old_handle.r#gen);
        fid.generation = if fid.generation == u16::MAX { 1 } else { fid.generation + 1 };
        fid.ownership.client_id = dst_client_id;
        StatefulHandle { r#gen: fid.generation, ..old_handle }
    }

    fn commit_reader_swap(
        &mut self,
        qid_path: u64,
        src_client_id: u32,
        dst_client_id: u32,
        keep_src: bool,
    ) {
        let Some(lease) = self.leases.get_mut(&qid_path) else { return };
        let remaining =
            lease.reader_pins.get(&src_client_id).copied().unwrap_or(0).saturating_sub(1);
        if remaining == 0 {
            lease.reader_pins.remove(&src_client_id);
        } else {
            lease.reader_pins.insert(src_client_id, remaining);
        }
        let pins = lease.reader_pins.entry(dst_client_id).or_insert(0);
        *pins = pins.saturating_add(1);
        let _ = lease.sharers.swap_client(src_client_id, dst_client_id, keep_src);
    }

    fn commit_writer_swap(&mut self, qid_path: u64, src_client_id: u32, dst_client_id: u32) {
        if let Some(lease) = self.leases.get_mut(&qid_path) {
            debug_assert_eq!(lease.exclusive_owner, Some(src_client_id));
            lease.exclusive_owner = Some(dst_client_id);
        }
    }
}
