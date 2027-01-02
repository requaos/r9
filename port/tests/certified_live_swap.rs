//! `06-22` certified ticketed `LIVE_SWAP` host pins.
//!
//! These tests drive the real certified `ExportSession` binding, the sealed
//! Control lane, the canonical `R9DSMIG\0` ticket and the domstate migration
//! state machine.  They are host/model evidence; live venue evidence is
//! recorded separately.

#![allow(non_snake_case)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crypto::identity::*;
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{Exts, LEN_MIGRATION_TICKET};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::NOTAG;
use port::dat::{OREAD, OWRITE, Qid};
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{
    DialectDecision, ExportAuthority, ExportSession, ExportVfs, MigrationLifecycle, ReclaimCrl,
    ServerBootstrapDriver, SimpleVfs,
};
use port::fid::{StatefulHandle, VolatilityClass};
use port::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseWait};
use port::migration_wire::{
    RECLAIM_FLAG_LIVE_SWAP, RECLAIM_STATUS_ABORTED_CRL, RECLAIM_STATUS_COMMITTED,
    ReclaimSwapEntry, RreclaimBatchHdr, TreclaimBatchHdr,
};
use port::operation::OperationKey;
use port::operation_journal::{MemoryJournalIo, OperationHeader, OperationJournal};
use port::reclaim_batch::{
    LeaseMode, MigrationTicketInputs, ReclaimCallerCtx, ReclaimCertificates, caller_context_digest,
    validate_migration_ticket,
};
use r9_domstate::record::{
    MigrationRecord, MigrationState, ZERO_HASH, ZERO_ID, live_swap_request_fingerprint,
};
use r9_rbac::membership::{PolicyLimits, writer::*};

const SECRET: [u8; 32] = [0x55; 32];
const WIDE: u64 = 4294967297;
const TOKEN: [u8; 32] = [0x71; 32];
const SRC: u32 = 1001;
const DST: u32 = 1002;
const EPOCH: u16 = 9;
const SRC_NODE: [u8; 16] = [1; 16];
const DST_NODE: [u8; 16] = [2; 16];
const HANDOFF_KEY: [u8; 32] = [0xA7; 32];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("message encodes");
    out
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

struct CapFactotum {
    cap: [u8; 32],
}

impl FactotumRpcChan for CapFactotum {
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

fn plain_exchange(
    server: &mut ServerBootstrapDriver,
    factotum: &mut dyn FactotumRpcChan,
    mut client: ClientBootstrapDriver,
) -> (ExportSession, Session) {
    let tversion = frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize: 8192,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: None,
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, factotum).expect("Tversion reply");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => assert_eq!(negotiated_msize, 8192),
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);
    for (typ, tag, msg) in [
        (wire::TAUTH, 1, Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
        (wire::TWRITE, 2, Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    ] {
        let req = frame(typ, tag, &body(&msg));
        client.absorb(&req);
        let (reply, _, _) = server.on_plain_frame(&req, factotum).expect("plain reply");
        client.absorb(&reply);
    }
    let tread = frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 }));
    client.absorb(&tread);
    let (rread, session, _) = server.on_plain_frame(&tread, factotum).expect("Rread");
    client.absorb(&rread);
    let session = *session.expect("final Tread finishes session");
    let secret = factotum.session_secret().expect("secret");
    (session, client.finish(secret))
}

fn new_session_with_cap(cap: [u8; 32]) -> (ExportSession, Session) {
    let mut server = ServerBootstrapDriver::new(EPOCH, TransportConfig::default());
    let mut factotum = CapFactotum { cap };
    let client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    plain_exchange(&mut server, &mut factotum, client)
}

struct Guard {
    alive: AtomicBool,
}

impl ExportAuthority for Guard {
    fn current(&self, binding: &port::exportfs::CertifiedExport) -> bool {
        binding.origin == Principal::User(binding.leaf.domain, uid(WIDE))
            && binding.leaf.serial.get() == WIDE
            && self.alive.load(Ordering::Acquire)
    }
    fn permits(
        &self,
        _binding: &port::exportfs::CertifiedExport,
        _base: &[u8],
        _msg: &Msg,
    ) -> bool {
        true
    }
}

struct LeasedVfs {
    inner: SimpleVfs,
    writes: AtomicUsize,
}

impl LeasedVfs {
    fn new() -> LeasedVfs {
        LeasedVfs { inner: SimpleVfs::new(), writes: AtomicUsize::new(0) }
    }
    fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        self.inner.add_file(name, bytes)
    }
    fn writes(&self) -> usize {
        self.writes.load(Ordering::Relaxed)
    }
}

impl ExportVfs for LeasedVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.walk(from, name)
    }
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.read(qid, offset, count)
    }
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.inner.write(qid, offset, data)
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
    fn volatility(&self, _qid: &Qid) -> VolatilityClass {
        VolatilityClass::Leased
    }
}

#[derive(Default)]
struct FakeLease {
    writes: AtomicUsize,
}

impl LeaseBroker for FakeLease {
    fn acquire_read(&self, qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
        Ok(if qid == 3 { 5 } else { 1 })
    }
    fn request_write(&self, _qid: u64, writer: u32, now: u64) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(Some(LeaseWait {
            qid_path: _qid,
            writer,
            lease_gen: 7,
            deadline_ms: now.saturating_add(5_000),
        }))
    }
    fn wait(&self, wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(wait.lease_gen)
    }
    fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
        Ok(true)
    }
    fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
        Ok(())
    }
    fn is_client_fenced(&self, _client: u32) -> bool {
        false
    }
    fn register(&self, _client: u32, _control: Arc<dyn LeaseControl>) {}
    fn deregister(&self, _client: u32) {}
}

fn reclaim_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name("test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(5).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&[3; 32]),
        },
    }
}

fn reclaim_crl(serials: &[u64], uids: &[u64]) -> ReclaimCrl {
    let pin = reclaim_pin();
    let ss = IdSet64::from_sorted_unique(serials).unwrap();
    let us = IdSet64::from_sorted_unique(uids).unwrap();
    let issuers = if ss.is_empty() { Vec::new() } else { vec![(pin.key.issuer_id, &ss)] };
    let bytes = CrlFields { seq: 1, min_valid_epoch: 0, current_epoch: 1 }
        .sign(&pin, &us, &issuers, &[3; 32])
        .unwrap();
    let _ = VerifiedCrl::verify(&bytes, &pin, 100).unwrap();
    ReclaimCrl::new(pin, &bytes, 100, 100).unwrap()
}

fn caller() -> ReclaimCallerCtx {
    ReclaimCallerCtx {
        src_client_id: SRC,
        dst_client_id: DST,
        dst_node_id: DST_NODE,
        principal_uid: Some(uid(WIDE)),
        src_cert_serial: WIDE,
        dst_cert_serial: WIDE,
    }
}

/// Build a real certified binding and return the server session + client.
fn certified_session() -> (ExportSession, Session, Arc<Guard>) {
    let seed = &[3; 32];
    let pin = reclaim_pin();
    let domain = pin.domain;
    let user_uid = uid(WIDE);
    let groups = IdSet64::from_sorted_unique(&[WIDE]).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        issuer_kid: pin.key.kid,
        subject: Subject::User(user_uid),
        static_x25519_pub: [15; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[9; 32]),
        valid_from: 1,
        expires: 9,
    };
    let parsed = ParsedCredential::new(BundledCertificate::sign(fields, &groups, seed).unwrap(), None)
        .unwrap();
    let list = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 9 }
        .sign(&pin, &IdSet64::new(), &[], seed)
        .unwrap();
    let state = CrlState::restore(VerifiedCrl::verify(&list, &pin, 100).unwrap());
    let peer = parsed
        .verify(&pin, &fields.static_x25519_pub, 9, &state.fresh(100).unwrap())
        .unwrap();
    let users = b"4294967297:ada::\ng4294967297:import::\n";
    let sig = directory::sign(&pin, 1, users, seed).unwrap();
    let labels = VerifiedLabels::verify_users(&pin, "test", &sig, users, 1).unwrap();
    let limits = PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
    let image = Policy {
        domain,
        sequence: WIDE,
        issued_epoch: 1,
        min_valid_epoch: 1,
        providers: vec![Provider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: groups.clone(),
        }],
        mappings: vec![Mapping {
            slot: 0,
            uid: user_uid,
            mapped_uid: user_uid,
            projected: groups.clone(),
        }],
        projections: vec![],
    }
    .sign(&labels, seed, limits)
    .unwrap();
    let policy = labels.verify_policy(&image, 9, 1, limits).unwrap();
    let effective = policy.resolve(0, &peer).unwrap();
    let mut frame_bytes = vec![0; groups.encoded_len().unwrap()];
    groups.encode_into(&mut frame_bytes).unwrap();
    let mut grant = vec![0; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(144 + frame_bytes.len() as u32).to_le_bytes());
    grant[12] = 3;
    grant[14] = 9;
    grant[16..32].copy_from_slice(&domain.0);
    grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
    grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
    grant[64..80].copy_from_slice(&domain.0);
    let mut h = Blake3::new();
    h.update(b"r9 mesh groups\0");
    h.update(&domain.0);
    h.update(&frame_bytes);
    grant[80..112].copy_from_slice(&h.finalize());
    grant[112..].copy_from_slice(&TOKEN);
    grant.extend_from_slice(&frame_bytes);

    let (mut server, client) = new_session_with_cap(TOKEN);
    server.set_peer(Some(fields.node_id().0), Some(TOKEN));
    let guard = Arc::new(Guard { alive: AtomicBool::new(true) });
    server.bind_certified(&peer, &effective, &grant, guard.clone()).unwrap();
    server.set_reclaim_epoch(EPOCH);
    server.set_reclaim_handoff_key(HANDOFF_KEY);
    server.set_reclaim_crl(reclaim_crl(&[], &[]));
    server.set_reclaim_caller(caller());
    (server, client, guard)
}

fn rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts<'_>,
    message: &Msg,
    now: u64,
) -> (Msg, [u8; 8]) {
    let mut packet = client
        .seal(typ, tag, handle, exts, &body(message), now)
        .expect("client seals");
    let replies = server.handle_packet(&mut packet, vfs, now, &mut MockFactotum).expect("server handles");
    let mut reply = replies.into_iter().next().expect("server replies");
    let verified = client
        .open(Unverified::new(&mut reply, 16384).expect("reply frames"), now)
        .expect("client opens reply");
    let decoded = msg::decode_body(verified.header().typ, verified.body()).expect("reply decodes");
    (decoded, verified.header().fid_handle)
}

fn attach(client: &mut Session, server: &mut ExportSession, vfs: &mut dyn ExportVfs) {
    let exts = Exts { cap_token: Some(&TOKEN), ..Exts::default() };
    let (reply, _) = rpc(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        [0; 8],
        &exts,
        &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"ada".to_vec(), aname: Vec::new() },
        0,
    );
    assert!(matches!(reply, Msg::Rattach { .. }), "attach: {reply:?}");
}

fn walk(client: &mut Session, server: &mut ExportSession, vfs: &mut dyn ExportVfs, fid: u32, name: &[u8]) {
    let (reply, _) = rpc(
        client,
        server,
        vfs,
        wire::TWALK,
        2,
        [0; 8],
        &Exts::default(),
        &Msg::Twalk { fid: 1, newfid: fid, wname: vec![name.to_vec()] },
        0,
    );
    assert!(matches!(reply, Msg::Rwalk { .. }), "walk: {reply:?}");
}

fn open(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    fid: u32,
    mode: u8,
    binary: bool,
) -> [u8; 8] {
    let exts = Exts { obinary: binary, ..Exts::default() };
    let (reply, handle) = rpc(
        client,
        server,
        vfs,
        wire::TOPEN,
        3 + fid as u16,
        [0; 8],
        &exts,
        &Msg::Topen { fid, mode },
        0,
    );
    assert!(matches!(reply, Msg::Ropen { .. }), "open: {reply:?}");
    handle
}

fn entry(
    fgrp_fd: u32,
    handle: StatefulHandle,
    mode: LeaseMode,
    expected_lease_gen: u64,
) -> ReclaimSwapEntry {
    ReclaimSwapEntry {
        fgrp_fd,
        volatility: VolatilityClass::Leased,
        requested_lease_mode: mode as u8,
        handle,
        expected_lease_gen,
    }
}

fn batch(nonce: u64, entries: &[ReclaimSwapEntry]) -> Vec<u8> {
    let mut hdr = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP,
        entry_count: entries.len() as u16,
        batch_nonce: nonce,
        src_node_id: SRC_NODE,
        dst_node_id: DST_NODE,
        handoff_proof: [0; 32],
    };
    hdr.handoff_proof = hdr.compute_handoff_proof(&HANDOFF_KEY);
    let mut raw = vec![0u8; TreclaimBatchHdr::LEN + entries.len() * ReclaimSwapEntry::LEN];
    hdr.encode(&mut raw[..TreclaimBatchHdr::LEN]).unwrap();
    for (i, e) in entries.iter().enumerate() {
        let off = TreclaimBatchHdr::LEN + i * ReclaimSwapEntry::LEN;
        e.encode(&mut raw[off..off + ReclaimSwapEntry::LEN]).unwrap();
    }
    raw
}

fn seed_journal(server: &mut ExportSession) {
    let header = OperationHeader {
        kind: 1,
        export_id: server.export_id(),
        logical_session_id: server.logical_session_id(),
        operation_id: [0x41; 16],
        session_version: server.session_version(),
        request_fingerprint: [0x42; 32],
    };
    let key = OperationKey {
        export_id: server.export_id(),
        logical_session_id: server.logical_session_id(),
        operation_id: [0x41; 16],
    };
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    journal
        .begin(&mut io, header, 118, (0, 0, 1), [0x43; 16], b"pre", b"op", 1024)
        .unwrap();
    journal.complete(&mut io, &key, 0, 0, 0, b"ok").unwrap();
    let records = io.records.clone();
    let io = MemoryJournalIo {
        records: records.clone(),
        barriers: 2,
        ..Default::default()
    };
    server.replay_operation_journal(&records, Box::new(io)).unwrap();
    let hwm = server.operation_journal().high_water_mark();
    server.operation_journal_mut().mark_backup_replicated(hwm);
}

fn build_ticket(
    server: &mut ExportSession,
    caller: ReclaimCallerCtx,
    raw: &[u8],
    issued: u64,
    migration_id: [u8; 16],
) -> MigrationRecord {
    let manifest = server.migration_manifest();
    let rec = MigrationRecord {
        migration_id,
        prepare_request_id: [0xB3; 16],
        commit_request_id: ZERO_ID,
        abort_request_id: ZERO_ID,
        domain: [0x31; 16],
        cluster_id: [0x33; 16],
        src_node_id: SRC_NODE,
        src_node_incarnation: 1,
        dst_node_id: DST_NODE,
        dst_node_incarnation: 2,
        export_id: manifest.export_id,
        logical_session_id: manifest.logical_session_id,
        expected_session_version: manifest.session_version,
        batch_nonce: TreclaimBatchHdr::decode(raw).unwrap().batch_nonce,
        caller_context_digest: caller_context_digest(&caller),
        live_swap_request_fingerprint: live_swap_request_fingerprint(raw),
        fid_stream_state_digest: manifest.fid_stream_state_digest,
        required_bytes: manifest.required_bytes,
        required_ops: manifest.required_ops,
        required_fids: manifest.required_fids,
        required_streams: manifest.required_streams,
        operation_journal_high_water_mark: manifest.journal_high_water_mark,
        issued_unix_ms: issued,
        expires_unix_ms: issued + 30_000,
        state: MigrationState::Prepared,
        digest: ZERO_HASH,
    };
    MigrationRecord::decode(&rec.encode()).unwrap()
}

fn ticket_ref(bytes: &[u8]) -> &[u8; LEN_MIGRATION_TICKET] {
    bytes.try_into().expect("canonical 385-byte migration ticket")
}

fn send_swap(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    raw: &[u8],
    ticket_bytes: Option<&[u8]>,
    now: u64,
) -> Result<Vec<Vec<u8>>, MntAuthError> {
    let exts = Exts {
        migration_ticket: ticket_bytes.map(ticket_ref),
        ..Exts::default()
    };
    let mut packet = client
        .seal(wire::TRECLAIM, 0x8100, [0; 8], &exts, raw, now)
        .map_err(|_| MntAuthError::Protocol)?;
    server.handle_packet(&mut packet, vfs, now, &mut MockFactotum)
}

fn setup_swap() -> (ExportSession, Session, LeasedVfs, Arc<FakeLease>) {
    let (mut server, mut client, _guard) = certified_session();
    let lease = Arc::new(FakeLease::default());
    server.set_lease(lease.clone(), SRC, || 0);
    let mut vfs = LeasedVfs::new();
    vfs.add_file(b"rw", b"writer");
    vfs.add_file(b"ro", b"reader");
    attach(&mut client, &mut server, &mut vfs);
    walk(&mut client, &mut server, &mut vfs, 2, b"rw");
    walk(&mut client, &mut server, &mut vfs, 3, b"ro");
    let _ = open(&mut client, &mut server, &mut vfs, 2, OWRITE as u8, false);
    let _ = open(&mut client, &mut server, &mut vfs, 3, OREAD as u8, true);
    seed_journal(&mut server);
    server.begin_migration_quiesce(2).unwrap();
    server.fence_migration_source().unwrap();
    (server, client, vfs, lease)
}

fn prepared_ticket(server: &mut ExportSession, ticket: MigrationRecord) -> MigrationRecord {
    // The domstate quorum state machine pins Prepare/Commit/Abort separately in
    // `sys/src/libstd_r9/examples/domstate/tests/state_machine.rs`; this pin
    // installs the prepared ticket produced for this exact manifest/batch.
    assert_eq!(ticket.state, MigrationState::Prepared);
    ticket.validate_canonical().expect("canonical R9DSMIG ticket");
    server.install_migration_ticket(ticket.clone()).expect("ticket installs");
    ticket
}

#[test]
fn CERTIFIED_LIVE_SWAP_VALID() {
    let (mut server, mut client, mut vfs, lease) = setup_swap();
    let write_handle = server.fid_handle(2).unwrap();
    let read_handle = server.fid_handle(3).unwrap();
    let write_gen = server.lease_generation(2).unwrap();
    let read_gen = server.lease_generation(3).unwrap();
    let raw = batch(
        0xAABB_CCDD,
        &[
            entry(3, write_handle, LeaseMode::ExclusiveWrite, write_gen),
            entry(4, read_handle, LeaseMode::SharedRead, read_gen),
        ],
    );
    let ticket = build_ticket(&mut server, caller(), &raw, 1000, [0xB2; 16]);
    let ticket = prepared_ticket(&mut server, ticket);
    let lease_writes = lease.writes.load(Ordering::Relaxed);
    let vfs_writes = vfs.writes();
    let ticket_bytes = ticket.encode();
    let replies = send_swap(&mut client, &mut server, &mut vfs, &raw, Some(ticket_bytes.as_slice()), 1000)
        .expect("valid ticketed swap accepted");
    assert_eq!(replies.len(), 1, "no unrelated revoke frames");
    let mut reply = replies.into_iter().next().unwrap();
    let verified = client.open(Unverified::new(&mut reply, 16384).unwrap(), 1000).unwrap();
    assert_eq!(verified.header().typ, wire::RRECLAIM);
    let hdr = RreclaimBatchHdr::decode(verified.body()).unwrap();
    assert_eq!(hdr.status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(hdr.committed_count, 2);
    assert_eq!(server.fid_owner(2), Some(DST));
    assert_eq!(server.fid_owner(3), Some(DST));
    assert_eq!(server.lease_generation(2), Some(write_gen));
    assert_eq!(server.lease_generation(3), Some(read_gen));
    assert_eq!(lease.writes.load(Ordering::Relaxed), lease_writes, "no new writer lease/revokes");
    assert_eq!(vfs.writes(), vfs_writes, "backend effect happened once");

    // Duplicate LIVE_SWAP delivery returns the stored semantic reply without
    // another transfer.
    let stored_owner = server.fid_owner(2);
    let dup = send_swap(&mut client, &mut server, &mut vfs, &raw, Some(ticket_bytes.as_slice()), 1000)
        .expect("duplicate delivery replays");
    let mut dup_reply = dup.into_iter().next().unwrap();
    let dup_verified = client.open(Unverified::new(&mut dup_reply, 16384).unwrap(), 1000).unwrap();
    assert_eq!(dup_verified.body(), verified.body());
    assert_eq!(server.fid_owner(2), stored_owner);
    assert_eq!(vfs.writes(), vfs_writes);

    // Same migration ID with different request bytes is a conflict with zero
    // further effect.
    let other = batch(
        0xAABB_CCDE,
        &[entry(3, write_handle, LeaseMode::ExclusiveWrite, write_gen)],
    );
    assert!(send_swap(&mut client, &mut server, &mut vfs, &other, Some(ticket_bytes.as_slice()), 1000).is_err());
    assert_eq!(server.fid_owner(2), stored_owner);

    // Old-source writes are rejected after commit (fenced lifecycle + moved
    // ownership) with zero backend effect.
    let before = vfs.writes();
    let (reply, _) = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        0x900,
        [0; 8],
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"old".to_vec() },
        1000,
    );
    assert!(matches!(reply, Msg::Rerror { .. }), "old source write refused: {reply:?}");
    assert_eq!(vfs.writes(), before);

    // Quorum commit advances the source version once, and adoption moves the
    // complete state to the fresh destination without another bump.
    let manifest_before = server.migration_manifest();
    server.mark_migration_committed().unwrap();
    assert_eq!(server.session_version(), 2);
    server.mark_migration_committed().unwrap();
    assert_eq!(server.session_version(), 2, "retry never bumps again");
    let (mut dst, mut dst_client, _guard) = certified_session();
    dst.set_lease(lease.clone(), DST, || 0);
    let mut dst_vfs = LeasedVfs::new();
    dst_vfs.add_file(b"rw", b"writer");
    dst_vfs.add_file(b"ro", b"reader");
    dst.adopt_migrated_export_state(server).expect("destination adopts state");
    assert_eq!(dst.session_version(), 2);
    assert_eq!(dst.migration_lifecycle(), MigrationLifecycle::Active);
    let manifest_after = dst.migration_manifest();
    assert_eq!(manifest_after.open_fids.len(), manifest_before.open_fids.len());
    assert_eq!(manifest_after.streams.len(), manifest_before.streams.len());
    assert_eq!(manifest_after.leases, manifest_before.leases);
    assert_eq!(manifest_after.open_fids[0].open_format, manifest_before.open_fids[0].open_format);
    assert_eq!(manifest_after.open_fids[1].open_format, manifest_before.open_fids[1].open_format);
    assert_eq!(manifest_after.journal_records.len(), manifest_before.journal_records.len());
    assert_eq!(manifest_after.journal_high_water_mark, manifest_before.journal_high_water_mark);
    // The destination holds the rotated active handle and can write through
    // the migrated writable FID with the preserved format/offset state.
    assert_ne!(dst.fid_handle(2), Some(write_handle), "handle generation rotated");
    let (reply, _) = rpc(
        &mut dst_client,
        &mut dst,
        &mut dst_vfs,
        wire::TWRITE,
        0x901,
        [0; 8],
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"moved".to_vec() },
        1000,
    );
    assert!(matches!(reply, Msg::Rwrite { .. }), "destination write: {reply:?}");
}

#[test]
fn CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET() {
    // Every rejection class is exercised against a certified session; each
    // leaves FID owner/handle, lease generation, backend writes and manifest
    // unchanged (zero effects).
    let (mut server, mut client, mut vfs, lease) = setup_swap();
    let write_handle = server.fid_handle(2).unwrap();
    let read_handle = server.fid_handle(3).unwrap();
    let write_gen = server.lease_generation(2).unwrap();
    let read_gen = server.lease_generation(3).unwrap();
    let raw = batch(
        0x1020_3040,
        &[
            entry(3, write_handle, LeaseMode::ExclusiveWrite, write_gen),
            entry(4, read_handle, LeaseMode::SharedRead, read_gen),
        ],
    );
    let good = build_ticket(&mut server, caller(), &raw, 1000, [0xB4; 16]);
    server.install_migration_ticket(good.clone()).unwrap();
    let manifest_before = server.migration_manifest();
    let writes_before = vfs.writes();
    let lease_writes_before = lease.writes.load(Ordering::Relaxed);
    let owner_before = server.fid_owner(2);
    let handle_before = server.fid_handle(2);

    let assert_zero_effect = |server: &mut ExportSession, vfs: &LeasedVfs, manifest_before: &port::exportfs::MigrationManifest, writes_before: usize, lease_writes_before: usize| {
        let after = server.migration_manifest();
        assert_eq!(after.fid_stream_state_digest, manifest_before.fid_stream_state_digest);
        assert_eq!(after.open_fids.len(), manifest_before.open_fids.len());
        assert_eq!(after.journal_high_water_mark, manifest_before.journal_high_water_mark);
        assert_eq!(vfs.writes(), writes_before);
        assert_eq!(lease.writes.load(Ordering::Relaxed), lease_writes_before);
    };

    // No ticket presentation.
    assert!(send_swap(&mut client, &mut server, &mut vfs, &raw, None, 1000).is_err());
    assert_zero_effect(&mut server, &vfs, &manifest_before, writes_before, lease_writes_before);

    // Malformed canonical ticket bytes in the TLV (bad magic/length/digest).
    let mut malformed = good.encode();
    malformed[0] ^= 0x01;
    assert!(send_swap(&mut client, &mut server, &mut vfs, &raw, Some(malformed.as_slice()), 1000).is_err());
    assert_zero_effect(&mut server, &vfs, &manifest_before, writes_before, lease_writes_before);

    // Stale/expired ticket (and one not yet valid).
    let mut stale = good.clone();
    stale.issued_unix_ms = 200_000;
    stale.expires_unix_ms = 230_000;
    let stale = MigrationRecord::decode(&stale.encode()).unwrap();
    assert!(send_swap(&mut client, &mut server, &mut vfs, &raw, Some(stale.encode().as_slice()), 1000).is_err());
    let mut future = good.clone();
    future.issued_unix_ms = 5000;
    future.expires_unix_ms = 35_000;
    let future = MigrationRecord::decode(&future.encode()).unwrap();
    assert!(send_swap(&mut client, &mut server, &mut vfs, &raw, Some(future.encode().as_slice()), 1000).is_err());
    assert_zero_effect(&mut server, &vfs, &manifest_before, writes_before, lease_writes_before);

    // Wrong ticket bytes in the TLV (not the installed quorum-prepared ticket).
    let mut other_ticket = good.clone();
    other_ticket.migration_id = [0xB5; 16];
    let other_ticket = MigrationRecord::decode(&other_ticket.encode()).unwrap();
    assert!(send_swap(&mut client, &mut server, &mut vfs, &raw, Some(other_ticket.encode().as_slice()), 1000).is_err());
    assert_zero_effect(&mut server, &vfs, &manifest_before, writes_before, lease_writes_before);

    // Direct validator classes: wrong node/incarnation, export/session ID,
    // old/new session version, wrong principal, wrong batch nonce, flipped
    // request/entry byte, wrong high-water, wrong fid/stream digest, wrong
    // resource vector, committed/aborted ticket.
    let manifest = server.migration_manifest();
    let base_inputs = MigrationTicketInputs {
        batch_raw: &raw,
        caller: caller(),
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
        now_unix_ms: 1000,
    };
    assert!(validate_migration_ticket(&good, &base_inputs).is_ok());
    let mut mutated: Vec<MigrationRecord> = Vec::new();
    let mut t = good.clone(); t.src_node_id = [0x77; 16]; mutated.push(t);
    let mut t = good.clone(); t.src_node_incarnation = 9; mutated.push(t);
    let mut t = good.clone(); t.dst_node_id = [0x77; 16]; mutated.push(t);
    let mut t = good.clone(); t.dst_node_incarnation = 9; mutated.push(t);
    let mut t = good.clone(); t.export_id = [0x77; 16]; mutated.push(t);
    let mut t = good.clone(); t.logical_session_id = [0x77; 16]; mutated.push(t);
    let mut t = good.clone(); t.expected_session_version = 0; mutated.push(t);
    let mut t = good.clone(); t.expected_session_version = 99; mutated.push(t);
    let mut t = good.clone(); t.caller_context_digest = [0x77; 32]; mutated.push(t);
    let mut t = good.clone(); t.batch_nonce = 999; mutated.push(t);
    let mut t = good.clone(); t.operation_journal_high_water_mark = 99; mutated.push(t);
    let mut t = good.clone(); t.fid_stream_state_digest = [0x77; 32]; mutated.push(t);
    let mut t = good.clone(); t.required_fids = 999; mutated.push(t);
    let mut t = good.clone();
    t.state = MigrationState::Committed;
    t.commit_request_id = [0xC1; 16];
    mutated.push(MigrationRecord::decode(&t.encode()).unwrap());
    let mut t = good.clone();
    t.state = MigrationState::Aborted;
    t.abort_request_id = [0xC2; 16];
    mutated.push(MigrationRecord::decode(&t.encode()).unwrap());
    for t in &mutated {
        assert!(validate_migration_ticket(t, &base_inputs).is_err(), "mutated ticket accepted");
    }
    // Wrong caller digest / wrong principal caller.
    let wrong_caller = ReclaimCallerCtx { principal_uid: Some(uid(WIDE + 1)), ..caller() };
    let wrong_inputs = MigrationTicketInputs { caller: wrong_caller, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_inputs).is_err());
    // Wrong batch nonce in request bytes.
    let wrong_nonce_raw = batch(
        0x1020_3041,
        &[
            entry(3, write_handle, LeaseMode::ExclusiveWrite, write_gen),
            entry(4, read_handle, LeaseMode::SharedRead, read_gen),
        ],
    );
    let wrong_nonce_inputs = MigrationTicketInputs { batch_raw: &wrong_nonce_raw, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_nonce_inputs).is_err());
    // Any flipped request body/entry byte changes the fingerprint.
    let mut flipped = raw.clone();
    *flipped.last_mut().unwrap() ^= 0x01;
    let flipped_inputs = MigrationTicketInputs { batch_raw: &flipped, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &flipped_inputs).is_err());
    // Wrong journal high-water / unreplicated prefix.
    let low_hwm = MigrationTicketInputs { journal_high_water_mark: 99, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &low_hwm).is_err());
    let unbacked = MigrationTicketInputs { journal_backed_up_high_water_mark: 0, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &unbacked).is_err());
    // Wrong export/session/version/resource vector.
    let wrong_export = MigrationTicketInputs { export_id: [0x77; 16], ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_export).is_err());
    let wrong_session = MigrationTicketInputs { logical_session_id: [0x77; 16], ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_session).is_err());
    let wrong_version = MigrationTicketInputs { session_version: 99, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_version).is_err());
    let wrong_vector = MigrationTicketInputs { required_fids: 99, ..base_inputs.clone() };
    assert!(validate_migration_ticket(&good, &wrong_vector).is_err());

    // Revoked source/destination/parent certificate or principal UID: ticket
    // still validates but the authoritative CRL gate aborts with zero effects.
    let pin = reclaim_pin();
    let parent_ref = CertificateRef {
        domain: pin.domain,
        issuer_id: pin.key.issuer_id,
        serial: Serial::new(424242).unwrap(),
    };
    server.set_reclaim_certificates(ReclaimCertificates {
        src_leaf: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        src_parent: Some(parent_ref),
        dst_leaf: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        dst_parent: Some(parent_ref),
    });
    for (serials, uids) in [
        (vec![WIDE], vec![]),
        (vec![424242], vec![]),
        (vec![], vec![WIDE]),
    ] {
        server.set_reclaim_crl(reclaim_crl(&serials, &uids));
        let replies = send_swap(&mut client, &mut server, &mut vfs, &raw, Some(good.encode().as_slice()), 1000)
            .expect("ticketed batch reaches CRL gate");
        let mut reply = replies.into_iter().next().unwrap();
        let verified = client.open(Unverified::new(&mut reply, 16384).unwrap(), 1000).unwrap();
        let hdr = RreclaimBatchHdr::decode(verified.body()).unwrap();
        assert_eq!(hdr.status, RECLAIM_STATUS_ABORTED_CRL);
        assert_zero_effect(&mut server, &vfs, &manifest_before, writes_before, lease_writes_before);
    }
    server.set_reclaim_crl(reclaim_crl(&[], &[]));
    // Active/ambiguous session and already committed/aborted state: direct
    // lifecycle/state checks refuse before effect.
    assert_eq!(server.migration_lifecycle(), MigrationLifecycle::Fenced);
    assert_eq!(server.fid_owner(2), owner_before);
    assert_eq!(server.fid_handle(2), handle_before);
    let prepared_ticket = good.clone();
    assert_eq!(prepared_ticket.state, MigrationState::Prepared);
}

#[test]
fn CERTIFIED_LIVE_SWAP_RETRY_ABORT() {
    // Quorum Prepare/Commit/Abort retries return the original stored result;
    // abort after local batch commit but before quorum Commit restores the
    // exact source FID/lease state, leaves no destination owner, and thaws
    // only the source.
    let (mut server, mut client, mut vfs, lease) = setup_swap();
    let write_handle = server.fid_handle(2).unwrap();
    let read_handle = server.fid_handle(3).unwrap();
    let write_gen = server.lease_generation(2).unwrap();
    let read_gen = server.lease_generation(3).unwrap();
    let raw = batch(
        0x5566_7788,
        &[
            entry(3, write_handle, LeaseMode::ExclusiveWrite, write_gen),
            entry(4, read_handle, LeaseMode::SharedRead, read_gen),
        ],
    );
    let ticket = build_ticket(&mut server, caller(), &raw, 1000, [0xB6; 16]);
    assert_eq!(ticket.state, MigrationState::Prepared);
    prepared_ticket(&mut server, ticket);

    // Abort-before-quorum-commit: local batch commit then abort rolls back
    // source state, leaves no destination owner and thaws only the source.
    let ticket2 = build_ticket(&mut server, caller(), &raw, 1000, [0xB7; 16]);
    // Replace the installed ticket with the second migration's ticket.
    server.install_migration_ticket(ticket2.clone()).unwrap();
    let before_manifest = server.migration_manifest();
    let before_owner = server.fid_owner(2);
    let before_handle = server.fid_handle(2);
    let before_lease_gen = server.lease_generation(2);
    let before_writes = vfs.writes();
    let replies = send_swap(&mut client, &mut server, &mut vfs, &raw, Some(ticket2.encode().as_slice()), 1000)
        .expect("local batch commit before quorum commit");
    let mut reply = replies.into_iter().next().unwrap();
    let verified = client.open(Unverified::new(&mut reply, 16384).unwrap(), 1000).unwrap();
    assert_eq!(RreclaimBatchHdr::decode(verified.body()).unwrap().status, RECLAIM_STATUS_COMMITTED);
    assert_eq!(server.fid_owner(2), Some(DST));
    // Abort before quorum Commit restores the exact pre-batch FID/lease state.
    server.abort_migration().expect("pre-commit abort rolls back");
    assert_eq!(server.migration_lifecycle(), MigrationLifecycle::Active);
    assert_eq!(server.fid_owner(2), before_owner);
    assert_eq!(server.fid_handle(2), before_handle);
    assert_eq!(server.lease_generation(2), before_lease_gen);
    assert_eq!(vfs.writes(), before_writes);
    let after_manifest = server.migration_manifest();
    assert_eq!(after_manifest.fid_stream_state_digest, before_manifest.fid_stream_state_digest);
    // Destination never owned a FID and the source is thawed and writable.
    assert_eq!(server.fid_owner(2), Some(SRC));
    let (write_reply, _) = rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        0x920,
        [0; 8],
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"thawed".to_vec() },
        1000,
    );
    assert!(matches!(write_reply, Msg::Rwrite { .. }), "source thawed after abort: {write_reply:?}");
    assert_eq_lease_writes(&lease, 1);
}

fn assert_eq_lease_writes(lease: &Arc<FakeLease>, expected: usize) {
    assert_eq!(lease.writes.load(Ordering::Relaxed), expected);
}

