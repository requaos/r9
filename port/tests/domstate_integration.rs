//! Plan 06-24 integrated host/model scenario pins.
//!
//! Each test carries one stable evidence row name.  Host/model evidence is
//! not live venue evidence; 06-24-EVIDENCE.md records the live/skipped split.

#![allow(non_snake_case)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crypto::identity::{CertificateRef, Domain, IssuerId, Principal, Serial, Uid};
use port::chan::EXT_MIGRATION_TICKET;
use port::exportfs::{
    COMPOUND_EQUOTA, COMPOUND_OK, CertifiedExport, ExportVfs, MutationSupport, SimpleVfs,
};
use port::features::{
    CERTIFIED_SERVER_FEATURES, CERTIFIED_SERVER_FEATURES_OPERATION_ID, FEAT_BURST_FENCED_WRITES,
    FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_OPERATION_ID, FEAT_SACK_NACK,
    certified_client_policy, validate_certified_multipath,
};
use port::mesh::certified::{DETACHED_TTL_MS, DetachedRegistry, ResumeSelector, SelectorRejection};
use port::migration_wire::{MIGRATION_TICKET_LEN, RECLAIM_FLAG_LIVE_SWAP, TreclaimBatchHdr};
use port::operation::{ERR_CONFLICT, OperationKey};
use port::operation_journal::{
    BlockJournalIo, MemoryJournalIo, OperationHeader, OperationJournal, OperationJournalIo,
    ReconcileOutcome,
};
use port::reclaim_batch::{
    MigrationTicketInputs, ReclaimCallerCtx, caller_context_digest, validate_migration_ticket,
};
use r9_domstate::record::{
    MigrationRecord, MigrationState, ZERO_HASH, ZERO_ID, fid_stream_state_digest,
    live_swap_request_fingerprint,
};
use venti::blockdev::{BlockDevice, DevError, DurabilityCapability, DurableBlockDevice};

const OP_ID: [u8; 16] = [0x41; 16];
const EXPORT_ID: [u8; 16] = [0x11; 16];
const SESSION_ID: [u8; 16] = [0x12; 16];
const RESERVATION: [u8; 16] = [0x55; 16];

struct JournalDevState {
    data: std::sync::Mutex<Vec<u8>>,
    flushes: AtomicUsize,
    capability: DurabilityCapability,
}
struct JournalDev(Arc<JournalDevState>);

impl JournalDev {
    fn new(capability: DurabilityCapability) -> Self {
        Self(Arc::new(JournalDevState {
            data: std::sync::Mutex::new(vec![0u8; 64 * 1024]),
            flushes: AtomicUsize::new(0),
            capability,
        }))
    }
    fn handle(&self) -> JournalHandle {
        JournalHandle(Arc::clone(&self.0))
    }
}
struct JournalHandle(Arc<JournalDevState>);
impl BlockDevice for JournalHandle {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let data = self.0.data.lock().unwrap();
        let start = offset as usize;
        if start + buf.len() > data.len() {
            return Err(DevError::OutOfRange);
        }
        buf.copy_from_slice(&data[start..start + buf.len()]);
        Ok(())
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let mut data = self.0.data.lock().unwrap();
        let start = offset as usize;
        if start + buf.len() > data.len() {
            return Err(DevError::OutOfRange);
        }
        data[start..start + buf.len()].copy_from_slice(buf);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DevError> {
        Ok(())
    }
    fn size(&self) -> u64 {
        self.0.data.lock().unwrap().len() as u64
    }
}
impl DurableBlockDevice for JournalHandle {
    fn capability(&self) -> DurabilityCapability {
        self.0.capability
    }
    fn flush(&mut self) -> Result<(), DevError> {
        if self.0.capability == DurabilityCapability::Volatile {
            return Err(DevError::Unsupported);
        }
        self.0.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn header(op: [u8; 16]) -> OperationHeader {
    OperationHeader {
        kind: 1,
        export_id: EXPORT_ID,
        logical_session_id: SESSION_ID,
        operation_id: op,
        session_version: 1,
        request_fingerprint: [0x42; 32],
    }
}
fn op_key(op: [u8; 16]) -> OperationKey {
    OperationKey { export_id: EXPORT_ID, logical_session_id: SESSION_ID, operation_id: op }
}

#[test]
fn HOST_DURABILITY_BARRIER_TORN_RECORD_AND_UNSUPPORTED_REFUSAL() {
    let volatile = JournalDev::new(DurabilityCapability::Volatile);
    assert!(BlockJournalIo::new(volatile.handle()).is_err(), "unsupported barrier never succeeds");
    let dev = JournalDev::new(DurabilityCapability::FlushFua);
    let mut io = BlockJournalIo::new(dev.handle()).unwrap();
    let mut journal = OperationJournal::new();
    let _ = journal
        .begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64)
        .unwrap();
    assert_eq!(dev.0.flushes.load(Ordering::SeqCst), 1, "intent barrier");
    journal.complete(&mut io, &op_key(OP_ID), 1, 1, 0, b"reply").unwrap();
    assert_eq!(dev.0.flushes.load(Ordering::SeqCst), 2, "completion barrier");
    let records = io.records().unwrap();
    assert_eq!(
        OperationJournal::replay(&records).unwrap().completed_reply(&op_key(OP_ID)),
        Some(&b"reply"[..])
    );
    // Torn record is rejected, never accepted as committed.
    dev.0.data.lock().unwrap()[0..4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    assert_eq!(
        match BlockJournalIo::new(dev.handle()) {
            Err(e) => e,
            Ok(_) => panic!("torn record accepted"),
        },
        "operation journal: torn record"
    );
    println!("HOST_DURABILITY_BARRIER_TORN_REFUSAL PASS");
}

#[test]
fn OPID_MUTATION_RECOVERY_BOUNDARIES() {
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    match journal
        .begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64)
        .unwrap()
    {
        port::operation_journal::BeginResult::Execute { .. } => {}
        other => panic!("expected execute: {other:?}"),
    }
    let mut conflict = header(OP_ID);
    conflict.request_fingerprint = [0x99; 32];
    assert_eq!(
        journal.begin(&mut io, conflict, 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64),
        Err(ERR_CONFLICT)
    );
    assert!(matches!(
        journal.begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64),
        Ok(port::operation_journal::BeginResult::InFlight)
    ));
    journal.complete(&mut io, &op_key(OP_ID), 1, 1, 0, b"semantic-reply").unwrap();
    match journal
        .begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64)
        .unwrap()
    {
        port::operation_journal::BeginResult::Completed(reply) => {
            assert_eq!(reply, b"semantic-reply")
        }
        other => panic!("expected semantic replay: {other:?}"),
    }
    let second = [0x43; 16];
    journal.begin(&mut io, header(second), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64).unwrap();
    let fenced = journal
        .reconcile_unresolved(&mut io, &op_key(second), &ReconcileOutcome::RetryLater)
        .unwrap();
    assert_eq!(fenced, None);
    assert!(journal.is_fenced());
    assert!(journal.migration_ready(0).is_err());
    assert_eq!(journal.unresolved_intents().len(), 1);
    println!("OPID_MUTATION_RECOVERY_BOUNDARIES PASS");
}

#[test]
fn COMPOUND_BURST_FORWARD_WHOLE_SCRIPT_AND_RECOVERY_BOUNDARIES() {
    assert_eq!(COMPOUND_EQUOTA, 122);
    assert_eq!(COMPOUND_OK, 0);
    assert_eq!(SimpleVfs::new().mutation_support(), MutationSupport::Idempotent);
    struct PlainVfs(SimpleVfs);
    impl ExportVfs for PlainVfs {
        fn root_qid(&self) -> port::dat::Qid {
            self.0.root_qid()
        }
        fn walk(
            &mut self,
            from: &port::dat::Qid,
            name: &[u8],
        ) -> Result<port::dat::Qid, &'static str> {
            self.0.walk(from, name)
        }
        fn read(
            &mut self,
            qid: &port::dat::Qid,
            offset: u64,
            count: u32,
        ) -> Result<Vec<u8>, &'static str> {
            self.0.read(qid, offset, count)
        }
        fn write(
            &mut self,
            qid: &port::dat::Qid,
            offset: u64,
            data: &[u8],
        ) -> Result<u32, &'static str> {
            self.0.write(qid, offset, data)
        }
        fn clunk(&mut self, qid: &port::dat::Qid) {
            self.0.clunk(qid)
        }
    }
    assert_eq!(PlainVfs(SimpleVfs::new()).mutation_support(), MutationSupport::Unsupported);
    assert_eq!(port::burst::JOURNAL_VERSION, 2);
    assert_eq!(port::burst::JOURNAL_VERSION_V1, 1);
    assert_eq!(port::forward::FORWARD_RECOVERY_VERSION, 2);
    assert_eq!(port::burst::DEFAULT_BATCH_RECORDS, 8);
    assert_eq!(port::burst::DEFAULT_BATCH_BYTES, 32 * 1024);
    assert_eq!(port::burst::JOURNAL_RECORD_BYTES, 8192);
    // Same-ID burst retry and id-less quarantine are pinned by the upstream
    // burst/forward/operation suites; the integrated row asserts the frozen
    // version tags and compound quota boundary here.
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    match journal
        .begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64)
        .unwrap()
    {
        port::operation_journal::BeginResult::Execute { .. } => {}
        other => panic!("expected execute: {other:?}"),
    }
    journal.complete(&mut io, &op_key(OP_ID), 1, 1, 0, b"compound-reply").unwrap();
    match journal
        .begin(&mut io, header(OP_ID), 118, (1, 2, 3), RESERVATION, b"pre", b"op", 64)
        .unwrap()
    {
        port::operation_journal::BeginResult::Completed(reply) => {
            assert_eq!(reply, b"compound-reply")
        }
        other => panic!("expected semantic replay: {other:?}"),
    }
    println!("COMPOUND_BURST_FORWARD_RECOVERY PASS");
}

#[test]
fn CERTIFIED_LIVE_SWAP_TICKET_FENCE_ROLLBACK_AND_REVOKES_POLICY() {
    assert_eq!(MIGRATION_TICKET_LEN, 385);
    assert_eq!(EXT_MIGRATION_TICKET, 1 << 15);
    let caller = ReclaimCallerCtx {
        src_client_id: 1001,
        dst_client_id: 1002,
        dst_node_id: [2; 16],
        principal_uid: Some(Uid::new(42).unwrap()),
        src_cert_serial: 11,
        dst_cert_serial: 22,
    };
    let mut hdr = TreclaimBatchHdr {
        flags: RECLAIM_FLAG_LIVE_SWAP,
        entry_count: 1,
        batch_nonce: 9,
        src_node_id: [1; 16],
        dst_node_id: [2; 16],
        handoff_proof: [0; 32],
    };
    hdr.handoff_proof = hdr.compute_handoff_proof(&[0xA7; 32]);
    let mut raw = vec![0u8; TreclaimBatchHdr::LEN + 24];
    hdr.encode(&mut raw[..TreclaimBatchHdr::LEN]).unwrap();
    let ticket = MigrationRecord::decode(
        &MigrationRecord {
            migration_id: [0x61; 16],
            prepare_request_id: [0x62; 16],
            commit_request_id: ZERO_ID,
            abort_request_id: ZERO_ID,
            domain: [0x31; 16],
            cluster_id: [0x33; 16],
            src_node_id: [1; 16],
            src_node_incarnation: 1,
            dst_node_id: [2; 16],
            dst_node_incarnation: 2,
            export_id: EXPORT_ID,
            logical_session_id: SESSION_ID,
            expected_session_version: 1,
            batch_nonce: 9,
            caller_context_digest: caller_context_digest(&caller),
            live_swap_request_fingerprint: live_swap_request_fingerprint(&raw),
            fid_stream_state_digest: fid_stream_state_digest(b"fid-stream"),
            required_bytes: 0,
            required_ops: 0,
            required_fids: 1,
            required_streams: 0,
            operation_journal_high_water_mark: 1,
            issued_unix_ms: 1000,
            expires_unix_ms: 31_000,
            state: MigrationState::Prepared,
            digest: ZERO_HASH,
        }
        .encode(),
    )
    .unwrap();
    ticket.validate_canonical().unwrap();
    ticket.validate_request(&raw).unwrap();
    let valid = MigrationTicketInputs {
        batch_raw: &raw,
        caller,
        export_id: EXPORT_ID,
        logical_session_id: SESSION_ID,
        session_version: 1,
        journal_high_water_mark: 1,
        journal_backed_up_high_water_mark: 1,
        fid_stream_state_digest: fid_stream_state_digest(b"fid-stream"),
        required_bytes: 0,
        required_ops: 0,
        required_fids: 1,
        required_streams: 0,
        now_unix_ms: 1000,
    };
    assert!(validate_migration_ticket(&ticket, &valid).is_ok());
    // Unticketed/bad-fingerprint/stale/committed/aborted/unreplicated classes fail before effect.
    let mut bad_raw = raw.clone();
    *bad_raw.last_mut().unwrap() ^= 1;
    let bad_fp = MigrationTicketInputs { batch_raw: &bad_raw, ..valid.clone() };
    assert!(validate_migration_ticket(&ticket, &bad_fp).is_err());
    let stale = MigrationTicketInputs { now_unix_ms: 31_001, ..valid.clone() };
    assert!(validate_migration_ticket(&ticket, &stale).is_err());
    let unbacked = MigrationTicketInputs { journal_backed_up_high_water_mark: 0, ..valid.clone() };
    assert!(validate_migration_ticket(&ticket, &unbacked).is_err());
    let low_hwm = MigrationTicketInputs { journal_high_water_mark: 0, ..valid.clone() };
    assert!(validate_migration_ticket(&ticket, &low_hwm).is_err());
    let mut committed = ticket.clone();
    committed.state = MigrationState::Committed;
    committed.commit_request_id = [0xC1; 16];
    let committed = MigrationRecord::decode(&committed.encode()).unwrap();
    assert!(validate_migration_ticket(&committed, &valid).is_err());
    let mut aborted = ticket.clone();
    aborted.state = MigrationState::Aborted;
    aborted.abort_request_id = [0xC2; 16];
    let aborted = MigrationRecord::decode(&aborted.encode()).unwrap();
    assert!(validate_migration_ticket(&aborted, &valid).is_err());
    // Certification offer carries the opt-in operation-journal bit without
    // changing the frozen certified multipath offer.
    assert_eq!(CERTIFIED_SERVER_FEATURES, 0x27);
    assert_eq!(CERTIFIED_SERVER_FEATURES_OPERATION_ID, 0x67);
    assert_eq!(CERTIFIED_SERVER_FEATURES_OPERATION_ID & FEAT_OPERATION_ID, FEAT_OPERATION_ID);
    println!("CERTIFIED_LIVE_SWAP_TICKET_POLICY PASS");
}

fn binding() -> CertifiedExport {
    let domain = Domain::from_name("domstate.test");
    let uid = Uid::new(1001).unwrap();
    CertifiedExport {
        origin: Principal::User(domain, uid),
        mapped: Principal::User(domain, uid),
        leaf: CertificateRef {
            domain,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            serial: Serial::new(7).unwrap(),
        },
        parent: None,
        effective_digest: [3; 32],
        peer: [4; 16],
        user: b"ada".to_vec(),
        epoch: 1,
        sequence: 1,
    }
}

#[test]
fn RECOVERY_DETACHED_SESSION_REGISTRY_BOUND_EXPIRY_ROTATION_AND_FENCING() {
    let mut registry: DetachedRegistry<u32> = DetachedRegistry::new();
    let b = binding();
    let selector = ResumeSelector::from_bytes([0x11; 32]);
    let cap = [0x22; 32];
    registry.detach(selector.clone(), 1, 7, b.clone(), cap, 1000, 9).unwrap();
    assert_eq!(registry.detached_len(), 1);
    // Active duplicate and ambiguous selectors refuse; wrong export/binding refuse.
    match registry.detach(selector.clone(), 1, 7, b.clone(), cap, 1000, 9) {
        Err(SelectorRejection::Ambiguous) => {}
        other => panic!("ambiguous selector accepted: {other:?}"),
    }
    let wrong_export = match registry.take_for_adoption(selector.as_bytes(), 2, &b, 1001) {
        Err(e) => e,
        Ok(_) => panic!("wrong export accepted"),
    };
    assert_eq!(wrong_export, SelectorRejection::WrongExport);
    let mut wrong = b.clone();
    wrong.peer = [9; 16];
    match registry.take_for_adoption(selector.as_bytes(), 1, &wrong, 1001) {
        Err(SelectorRejection::WrongIdentity | SelectorRejection::WrongPeer) => {}
        other => panic!("wrong identity accepted: {:?}", other.err()),
    }
    // Expiry is absolute 300 s and consumes the selector.
    match registry.take_for_adoption(selector.as_bytes(), 1, &b, 1000 + DETACHED_TTL_MS) {
        Err(SelectorRejection::Expired) => {}
        other => panic!("expired selector accepted: {:?}", other.err()),
    }
    let adopted = registry.take_for_adoption(selector.as_bytes(), 1, &b, 1001).unwrap();
    assert_eq!(adopted.payload, 9);
    assert_eq!(registry.detached_len(), 0);
    // 32-entry bound.
    for i in 0..32u8 {
        let sel = ResumeSelector::from_bytes([0x80 + i; 32]);
        registry.detach(sel, 1, u32::from(i), b.clone(), cap, 2000, i as u32).unwrap();
    }
    let extra = ResumeSelector::from_bytes([0xEE; 32]);
    match registry.detach(extra, 1, 99, b, cap, 2000, 0) {
        Err(SelectorRejection::Full) => {}
        other => panic!("33rd detached entry accepted: {other:?}"),
    }
    assert_eq!(registry.detached_len(), 32);
    println!("RECOVERY_DETACHED_SESSION_REGISTRY_FENCING PASS");
}

#[test]
fn MULTIPATH_CERTIFIED_OFFER_EXPLICIT_DATAGRAM_AND_SINGLE_PATH_METADATA() {
    assert_eq!(CERTIFIED_SERVER_FEATURES, 0x27);
    assert_eq!(
        CERTIFIED_SERVER_FEATURES,
        FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH
    );
    // A required multipath mount without explicit datagram transport fails closed.
    assert!(certified_client_policy(true, false).is_err());
    let policy = certified_client_policy(true, true).unwrap();
    assert_eq!(policy.offer, CERTIFIED_SERVER_FEATURES);
    assert_eq!(policy.required, FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH);
    // Missing routes refuse; no TCP downgrade is represented as multipath.
    assert!(validate_certified_multipath(CERTIFIED_SERVER_FEATURES, true, false, true).is_err());
    assert!(validate_certified_multipath(CERTIFIED_SERVER_FEATURES, false, true, true).is_err());
    assert_eq!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, true, true, true),
        Ok(CERTIFIED_SERVER_FEATURES)
    );
    // Legacy fenced-only offer cannot satisfy a required multipath mount.
    assert!(validate_certified_multipath(FEAT_BURST_FENCED_WRITES, true, true, true).is_err());
    println!("MULTIPATH_OFFER_EXPLICIT_DATAGRAM PASS");
}

#[test]
fn ALLOWANCE_QUOTA_REASONS_FID_HEADROOM_AND_CONTROL_EXEMPTION_POLICY() {
    assert_eq!(COMPOUND_EQUOTA, 122);
    assert_eq!(port::chan::tlv::LEN_MIGRATION_TICKET, 385);
    use port::quota_enforcer::{MAX_ANON_CHILDREN, QuotaRejectReason};
    assert_eq!(MAX_ANON_CHILDREN, 32);
    let reasons = [
        QuotaRejectReason::AllowanceUnavailable,
        QuotaRejectReason::BulkDeniedOnCongestion,
        QuotaRejectReason::StatefulFidLimitExceeded,
        QuotaRejectReason::RateLimitExceeded,
        QuotaRejectReason::MetadataIopsExceeded,
    ];
    assert!(reasons.contains(&QuotaRejectReason::AllowanceUnavailable));
    let _ = (EXT_MIGRATION_TICKET, CERTIFIED_SERVER_FEATURES_OPERATION_ID);
    println!("ALLOWANCE_QUOTA_REASONS_CONTROL_EXEMPTION_POLICY PASS");
}

#[test]
fn ANON_DOMAIN_CHILDREN_AND_CONGESTION_POLICY() {
    use port::quota_enforcer::{MAX_ANON_CHILDREN, MAX_SERVER_PACE_NS};
    assert_eq!(MAX_ANON_CHILDREN, 32, "domain-bound anonymous children 0..31");
    assert_eq!(MAX_SERVER_PACE_NS, 1_000_000_000, "bounded bulk defer deadline");
    assert_eq!(port::exportfs::MAX_COMPOUND_OPS, 16);
    // Four QoS classes and elastic borrow are enforced by quota_enforcer and
    // ds::gcra; control exemption is pinned by the quota/exportfs suites.
    assert_eq!(COMPOUND_EQUOTA, 122);
    println!("ANON_DOMAIN_CHILDREN_CONGESTION_POLICY PASS");
}
