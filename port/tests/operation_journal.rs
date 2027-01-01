//! Plan 06-21 durable operation journal record and crash-boundary pins.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use port::operation::{OperationKey, ERR_CONFLICT};
use port::operation_journal::{
    BeginResult, BlockJournalIo, CompletionRecord, FenceRecord, IntentRecord, MemoryJournalIo,
    OperationHeader, OperationJournal, OperationJournalIo, OperationJournalRecord, ReconcileOutcome,
    KIND_COMPLETION, KIND_FENCE, KIND_INTENT,
    MAX_RECORDS, MAX_SINGLE_REPLY_BYTES,
};
use venti::blockdev::{
    BlockDevice, DevError, DurabilityCapability, DurableBlockDevice,
};

const GOLDEN_INTENT_HEX: &str = "523944534f50520001e1000000000000000000000000000001e20000000000000000000000000000020f1e2d3c4b5a69788796a5b4c3d2e1f0020000000000000096b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb3760003000000040000008877665544332211d1000000000000000000000000000001bfbef2144d2c4cb4ada8ed07e2c62181bf232cbc4fc76fa194ddc825f54b2154d20000000000000000000000000000024b000000e1000000000000000000000000000001e2000000000000000000000000000002010000000000000003000000040000008877665544332211020000000000000000000500000068656c6c6fe1bf954bd375cd978ee2239022db1445a562db04327b6ee61ab1b598e539227f";
const GOLDEN_COMPLETION_HEX: &str = "523944534f50520002e1000000000000000000000000000001e20000000000000000000000000000020f1e2d3c4b5a69788796a5b4c3d2e1f0020000000000000096b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb30500000000000000010000000000000000000000d10000000000000000000000000000011100000002000900000073656d616e7469632d080000007265706c792d6f6b2ab3e3966497ea060e7cebdcb9433cdd7105450b745d265a4fd9c98558b577f1";
const GOLDEN_FENCE_HEX: &str = "523944534f50520003e1000000000000000000000000000001e20000000000000000000000000000020f1e2d3c4b5a69788796a5b4c3d2e1f0020000000000000096b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb3e1bf954bd375cd978ee2239022db1445a562db04327b6ee61ab1b598e539227f02150000006261636b656e6420696e64657465726d696e6174654741e9fc188be55339101853f727b3dedfcfa1aae52f3cde4ebc35f673b853d7";
const OP_ID: [u8; 16] = [
    0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1, 0xf0,
];
const EXPORT_ID: [u8; 16] = [0xe1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];
const SESSION_ID: [u8; 16] = [0xe2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02];
const RESERVATION: [u8; 16] = [0xd1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01];

fn hex_decode(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn header() -> OperationHeader {
    OperationHeader {
        kind: KIND_INTENT,
        export_id: EXPORT_ID,
        logical_session_id: SESSION_ID,
        operation_id: OP_ID,
        session_version: 2,
        request_fingerprint: hex_decode("96b67e48a43e57bd4b159ade14ed9a94def66beb323008c81e5d91a99053cdb3")
            .try_into()
            .unwrap(),
    }
}

fn key(op: [u8; 16]) -> OperationKey {
    OperationKey { export_id: EXPORT_ID, logical_session_id: SESSION_ID, operation_id: op }
}

fn canonical_write() -> Vec<u8> {
    hex_decode("e1000000000000000000000000000001e2000000000000000000000000000002010000000000000003000000040000008877665544332211020000000000000000000500000068656c6c6f")
}

#[test]
fn golden_intent_completion_and_fence_records_roundtrip() {
    let intent_raw = hex_decode(GOLDEN_INTENT_HEX);
    let intent = IntentRecord::decode(&intent_raw).expect("intent decodes");
    assert_eq!(intent.header.kind, KIND_INTENT);
    assert_eq!(intent.header.operation_id, OP_ID);
    assert_eq!(intent.header.session_version, 2);
    assert_eq!(intent.header.request_fingerprint, header().request_fingerprint);
    assert_eq!(intent.opcode, 118);
    assert_eq!((intent.dev, intent.devno, intent.qid_path), (3, 4, 0x1122_3344_5566_7788));
    assert_eq!(intent.quota_reservation_id, RESERVATION);
    assert_eq!(intent.backend_token, TryInto::<[u8; 16]>::try_into(hex_decode("d2000000000000000000000000000002")).unwrap());
    assert_eq!(intent.canonical_operation, canonical_write());
    assert_eq!(hex(&intent.encode()), GOLDEN_INTENT_HEX);
    assert_eq!(hex(&intent.digest), "e1bf954bd375cd978ee2239022db1445a562db04327b6ee61ab1b598e539227f");

    let completion_raw = hex_decode(GOLDEN_COMPLETION_HEX);
    let completion = CompletionRecord::decode(&completion_raw).expect("completion decodes");
    assert_eq!(completion.header.kind, KIND_COMPLETION);
    assert_eq!(completion.header.operation_id, OP_ID);
    assert_eq!((completion.actual_bytes, completion.actual_ops, completion.actual_fid_delta), (5, 1, 0));
    assert_eq!(completion.quota_reservation_id, RESERVATION);
    assert_eq!(completion.reply, b"semantic-reply-ok");
    assert_eq!(completion.chunks, vec![b"semantic-".to_vec(), b"reply-ok".to_vec()]);
    assert_eq!(hex(&completion.encode()), GOLDEN_COMPLETION_HEX);

    let fence_raw = hex_decode(GOLDEN_FENCE_HEX);
    let fence = FenceRecord::decode(&fence_raw).expect("fence decodes");
    assert_eq!(fence.header.kind, KIND_FENCE);
    assert_eq!(fence.unresolved_intent_digest, intent.digest);
    assert_eq!(fence.reason, 2);
    assert_eq!(fence.detail, "backend indeterminate");
    assert_eq!(hex(&fence.encode()), GOLDEN_FENCE_HEX);

    // Constructed records match the golden bytes exactly.
    let built = IntentRecord::new(
        header(),
        118,
        (3, 4, 0x1122_3344_5566_7788),
        RESERVATION,
        b"fixture-preconditions-v1",
        hex_decode("d2000000000000000000000000000002").try_into().unwrap(),
        canonical_write(),
    )
    .unwrap();
    assert_eq!(hex(&built.encode()), GOLDEN_INTENT_HEX);
    let built_c = CompletionRecord::new(
        header(),
        5,
        1,
        0,
        RESERVATION,
        b"semantic-reply-ok".to_vec(),
    )
    .unwrap();
    assert_eq!(built_c.reply, b"semantic-reply-ok");
    assert_eq!(CompletionRecord::decode(&built_c.encode()).unwrap().reply, b"semantic-reply-ok");
    let built_f = FenceRecord::new(header(), intent.digest, 2, "backend indeterminate").unwrap();
    assert_eq!(hex(&built_f.encode()), GOLDEN_FENCE_HEX);
}

#[test]
fn journal_records_reject_corruption_and_tamper() {
    let good = hex_decode(GOLDEN_INTENT_HEX);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        ({ let mut r = good.clone(); r[0] = b'X'; r }, "bad magic"),
        ({ let mut r = good.clone(); r[8] = 0; r }, "bad kind"),
        ({ let mut r = good.clone(); r[41..57].fill(0); r }, "operation_id"),
        ({ let mut r = good.clone(); r[97..99].copy_from_slice(&116u16.to_le_bytes()); r }, "nonmutating opcode"),
        ({ let mut r = good.clone(); r[115..131].fill(0); r }, "quota_reservation_id"),
        ({ let mut r = good.clone(); r[163..179].fill(0); r }, "backend_token"),
        ({ let mut r = good.clone(); let n = r.len(); r[n - 1] ^= 1; r }, "trailing digest mismatch"),
    ];
    for (raw, want) in cases {
        let err = match OperationJournalRecord::decode(&raw) {
            Err(e) => e,
            Ok(_) => panic!("accepted corrupt record: {want}"),
        };
        assert!(err.contains(want), "error {err:?} expected {want:?}");
    }
    // Zero canonical length / trailing bytes.
    let mut zero_len = good.clone();
    zero_len[179..183].copy_from_slice(&0u32.to_le_bytes());
    assert!(IntentRecord::decode(&zero_len).unwrap_err().contains("canonical_operation_len"));
    let mut trailing = good.clone();
    trailing.push(0);
    assert!(IntentRecord::decode(&trailing).unwrap_err().contains("exact length mismatch"));

    let completion = hex_decode(GOLDEN_COMPLETION_HEX);
    let mut sum = completion.clone();
    sum[133..137].copy_from_slice(&18u32.to_le_bytes());
    assert!(CompletionRecord::decode(&sum).unwrap_err().contains("chunk lengths do not sum"));
    let mut too_large = completion.clone();
    too_large[139..143].copy_from_slice(&65_537u32.to_le_bytes());
    assert!(CompletionRecord::decode(&too_large).unwrap_err().contains("chunk"));
    let mut zero_res = completion.clone();
    zero_res[117..133].fill(0);
    assert!(CompletionRecord::decode(&zero_res).unwrap_err().contains("quota_reservation_id"));
    let mut comp_tamper = completion.clone();
    let n = comp_tamper.len();
    comp_tamper[n - 1] ^= 1;
    assert!(CompletionRecord::decode(&comp_tamper).unwrap_err().contains("trailing digest mismatch"));

    let fence = hex_decode(GOLDEN_FENCE_HEX);
    let mut zero_digest = fence.clone();
    zero_digest[97..129].fill(0);
    assert!(FenceRecord::decode(&zero_digest).unwrap_err().contains("unresolved_intent_digest"));
    let mut bad_reason = fence.clone();
    bad_reason[129] = 5;
    assert!(FenceRecord::decode(&bad_reason).unwrap_err().contains("bad reason"));
    let mut detail_len = fence.clone();
    detail_len[130..134].copy_from_slice(&1025u32.to_le_bytes());
    assert!(FenceRecord::decode(&detail_len).unwrap_err().contains("detail_len"));
    let mut fence_trailing = fence.clone();
    fence_trailing.push(0);
    assert!(FenceRecord::decode(&fence_trailing).unwrap_err().contains("exact length mismatch"));
    let mut fence_tamper = fence.clone();
    let n = fence_tamper.len();
    fence_tamper[n - 1] ^= 1;
    assert!(FenceRecord::decode(&fence_tamper).unwrap_err().contains("trailing digest mismatch"));
}

#[test]
fn journal_two_barriers_single_flight_replay_conflict_and_reconcile() {
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    let op_key = key(OP_ID);
    // Intent append + barrier before effect.
    let begin = journal
        .begin(
            &mut io,
            header(),
            118,
            (3, 4, 0x1122_3344_5566_7788),
            RESERVATION,
            b"fixture-preconditions-v1",
            &canonical_write(),
            64,
        )
        .unwrap();
    let token = match begin {
        BeginResult::Execute { backend_token, intent_digest } => {
            assert_ne!(intent_digest, [0u8; 32]);
            backend_token
        }
        other => panic!("expected execute, got {other:?}"),
    };
    assert_ne!(token, [0u8; 16]);
    assert_eq!(io.barriers, 1);
    assert_eq!(io.records.len(), 1);
    assert_eq!(journal.len(), 1);
    assert_eq!(journal.unresolved_intents().len(), 1);

    // Duplicate while live joins without a second intent/barrier.
    assert_eq!(
        journal.begin(
            &mut io,
            header(),
            118,
            (3, 4, 0x1122_3344_5566_7788),
            RESERVATION,
            b"fixture-preconditions-v1",
            &canonical_write(),
            64,
        ).unwrap(),
        BeginResult::InFlight
    );
    assert_eq!(io.barriers, 1);

    // Same ID with different fingerprint conflicts before effect.
    let mut other_header = header();
    other_header.request_fingerprint[0] ^= 1;
    assert_eq!(
        journal.begin(
            &mut io,
            other_header,
            118,
            (3, 4, 0x1122_3344_5566_7788),
            RESERVATION,
            b"fixture-preconditions-v1",
            &canonical_write(),
            64,
        ).unwrap_err(),
        ERR_CONFLICT
    );
    assert_eq!(io.records.len(), 1);

    // Completion gets its own second barrier.
    journal.complete(&mut io, &op_key, 5, 1, 0, b"semantic-reply-ok").unwrap();
    assert_eq!(io.barriers, 2);
    assert_eq!(io.records.len(), 2);
    assert_eq!(journal.completed_reply(&op_key), Some(&b"semantic-reply-ok"[..]));
    assert_eq!(journal.reply_bytes(), 17);
    assert_eq!(journal.unresolved_intents().len(), 0);
    assert_eq!(journal.drain_backup_batch(64, 4096).len(), 2);

    // Semantic replay under a fresh journal (and same ID) returns the stored
    // reply without another intent barrier; fingerprint conflict still fails.
    let mut replay = OperationJournal::replay(&io.records).unwrap();
    assert_eq!(replay.completed_reply(&op_key), Some(&b"semantic-reply-ok"[..]));
    let before = io.barriers;
    assert_eq!(
        replay
            .begin(
                &mut io,
                header(),
                118,
                (3, 4, 0x1122_3344_5566_7788),
                RESERVATION,
                b"fixture-preconditions-v1",
                &canonical_write(),
                64,
            )
            .unwrap(),
        BeginResult::Completed(b"semantic-reply-ok".to_vec())
    );
    assert_eq!(io.barriers, before);
    assert_eq!(
        replay
            .begin(
                &mut io,
                other_header,
                118,
                (3, 4, 0x1122_3344_5566_7788),
                RESERVATION,
                b"fixture-preconditions-v1",
                &canonical_write(),
                64,
            )
            .unwrap_err(),
        ERR_CONFLICT
    );

    // NotApplied clears an unresolved intent so the same id retries; Applied
    // completes without reapplying; RetryLater fences and keeps unresolved.
    let op_key2 = key([0x22; 16]);
    let mut h2 = header();
    h2.operation_id = [0x22; 16];
    let _ = journal.begin(&mut io, h2, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    assert_eq!(
        journal.reconcile_unresolved(&mut io, &op_key2, &ReconcileOutcome::NotApplied).unwrap(),
        None
    );
    assert!(!journal.unresolved_intents().iter().any(|(k, _)| *k == op_key2));
    let _ = journal.begin(&mut io, h2, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    let applied = journal
        .reconcile_unresolved(&mut io, &op_key2, &ReconcileOutcome::Applied(b"ok".to_vec()))
        .unwrap();
    assert_eq!(applied, Some(b"ok".to_vec()));
    assert_eq!(journal.completed_reply(&op_key2), Some(&b"ok"[..]));

    let op_key3 = key([0x33; 16]);
    let mut h3 = header();
    h3.operation_id = [0x33; 16];
    let _ = journal.begin(&mut io, h3, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    assert_eq!(
        journal.reconcile_unresolved(&mut io, &op_key3, &ReconcileOutcome::RetryLater).unwrap(),
        None
    );
    assert!(journal.is_fenced());
    assert!(journal.is_fenced_key(&op_key3));
    assert!(journal.unresolved_intents().iter().any(|(k, _)| *k == op_key3));
    assert_eq!(journal.unresolved_intents().len(), 1);
    // Fenced sessions refuse new mutations.
    let mut h4 = header();
    h4.operation_id = [0x44; 16];
    assert_eq!(
        journal.begin(&mut io, h4, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap_err(),
        "operation journal: session fenced"
    );
}

#[test]
fn journal_failure_cuts_retain_or_fence_unresolved_intents() {
    // Intent append failure prevents effect and leaves nothing behind.
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    io.fail_next_append = true;
    let mut h = header();
    h.operation_id = [0x51; 16];
    assert!(journal.begin(&mut io, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).is_err());
    assert_eq!(journal.len(), 0);
    assert_eq!(io.records.len(), 0);

    // Crash after intent barrier: replay has unresolved intent; backend
    // NotApplied permits one retry under the same id.
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    let _ = journal.begin(&mut io, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    let crash_records = io.records[..io.last_barrier_records].to_vec();
    let mut recovered = OperationJournal::replay(&crash_records).unwrap();
    let k = key([0x51; 16]);
    assert_eq!(recovered.unresolved_intents(), vec![(k, recovered.unresolved_intents()[0].1)]);
    let mut io2 = MemoryJournalIo { records: crash_records.clone(), ..Default::default() };
    assert_eq!(recovered.reconcile_unresolved(&mut io2, &k, &ReconcileOutcome::NotApplied).unwrap(), None);
    assert!(recovered.unresolved_intents().is_empty());
    let retry = recovered.begin(&mut io2, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    assert!(matches!(retry, BeginResult::Execute { .. }));

    // Crash after effect/before reply barrier: completion barrier failure
    // fences the live session, keeps unresolved intent, and does not roll back.
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    let _ = journal.begin(&mut io, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    io.fail_next_barrier = true;
    assert!(journal.complete(&mut io, &k, 5, 1, 0, b"applied-reply").is_err());
    assert!(journal.is_fenced());
    assert!(journal.is_fenced_key(&k));
    assert_eq!(journal.unresolved_intents().len(), 1);
    assert!(journal.completed_reply(&k).is_none());
    // Durable crash state is intent-only; backend Applied settles the reply.
    let crash_records = io.records[..io.last_barrier_records].to_vec();
    let mut recovered = OperationJournal::replay(&crash_records).unwrap();
    let mut io3 = MemoryJournalIo { records: crash_records, ..Default::default() };
    assert_eq!(
        recovered.reconcile_unresolved(&mut io3, &k, &ReconcileOutcome::Applied(b"applied-reply".to_vec())).unwrap(),
        Some(b"applied-reply".to_vec())
    );
    assert_eq!(recovered.completed_reply(&k), Some(&b"applied-reply"[..]));
    assert_eq!(io3.barriers, 1);

    // Completion record present but response not returned: replay completes
    // from the stored reply without applying again.
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    let _ = journal.begin(&mut io, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    journal.complete(&mut io, &k, 5, 1, 0, b"applied-reply").unwrap();
    let recovered = OperationJournal::replay(&io.records).unwrap();
    assert_eq!(recovered.completed_reply(&k), Some(&b"applied-reply"[..]));
}

#[test]
fn journal_bounds_and_durable_block_barriers() {
    let mut io = MemoryJournalIo::default();
    let mut journal = OperationJournal::new();
    let mut h = header();
    h.operation_id = [0x61; 16];
    assert_eq!(
        journal.begin(&mut io, h, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), MAX_SINGLE_REPLY_BYTES + 1).unwrap_err(),
        "operation journal full"
    );
    assert_eq!(journal.len(), 0);
    // Fill to 4096 records; next refuses before effect without eviction.
    for i in 1..=MAX_RECORDS {
        let mut op = [0u8; 16];
        op[0..8].copy_from_slice(&(i as u64).to_le_bytes());
        op[15] = 0x61;
        let mut hh = header();
        hh.operation_id = op;
        assert!(matches!(
            journal.begin(&mut io, hh, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 16).unwrap(),
            BeginResult::Execute { .. }
        ));
    }
    assert_eq!(journal.len(), MAX_RECORDS);
    let mut extra = header();
    extra.operation_id = [0x62; 16];
    assert_eq!(
        journal.begin(&mut io, extra, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 16).unwrap_err(),
        "operation journal full"
    );
    assert_eq!(journal.len(), MAX_RECORDS);

    // Durable block journal: each intent/reply is one append + explicit
    // flush; reopening replays the same records.
    struct DevState {
        data: std::sync::Mutex<Vec<u8>>,
        flushes: AtomicUsize,
        fail_flush: AtomicBool,
        capability: DurabilityCapability,
    }
    struct TestDev {
        state: Arc<DevState>,
    }
    impl TestDev {
        fn new() -> Self {
            Self {
                state: Arc::new(DevState {
                    data: std::sync::Mutex::new(vec![0u8; 64 * 1024]),
                    flushes: AtomicUsize::new(0),
                    fail_flush: AtomicBool::new(false),
                    capability: DurabilityCapability::FlushFua,
                }),
            }
        }
        fn handle(&self) -> SharedDev {
            SharedDev(Arc::clone(&self.state))
        }
    }
    struct SharedDev(Arc<DevState>);
    impl BlockDevice for SharedDev {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
            let d = self.0.data.lock().unwrap();
            let start = offset as usize;
            if start + buf.len() > d.len() { return Err(DevError::OutOfRange); }
            buf.copy_from_slice(&d[start..start + buf.len()]);
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
            let mut d = self.0.data.lock().unwrap();
            let start = offset as usize;
            if start + buf.len() > d.len() { return Err(DevError::OutOfRange); }
            d[start..start + buf.len()].copy_from_slice(buf);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DevError> { Ok(()) }
        fn size(&self) -> u64 { self.0.data.lock().unwrap().len() as u64 }
    }
    impl DurableBlockDevice for SharedDev {
        fn capability(&self) -> DurabilityCapability { self.0.capability }
        fn flush(&mut self) -> Result<(), DevError> {
            if self.0.fail_flush.load(Ordering::SeqCst) { return Err(DevError::Io); }
            self.0.flushes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    // Volatile device refused.
    struct VolatileDev;
    impl BlockDevice for VolatileDev {
        fn read_at(&self, _: u64, _: &mut [u8]) -> Result<(), DevError> { Err(DevError::Unsupported) }
        fn write_at(&mut self, _: u64, _: &[u8]) -> Result<(), DevError> { Err(DevError::Unsupported) }
        fn flush(&mut self) -> Result<(), DevError> { Ok(()) }
        fn size(&self) -> u64 { 4096 }
    }
    impl DurableBlockDevice for VolatileDev {
        fn capability(&self) -> DurabilityCapability { DurabilityCapability::Volatile }
        fn flush(&mut self) -> Result<(), DevError> { Err(DevError::Unsupported) }
    }
    assert!(BlockJournalIo::new(VolatileDev).is_err());

    let dev = TestDev::new();
    let mut bio = BlockJournalIo::new(dev.handle()).unwrap();
    let mut journal = OperationJournal::new();
    let mut h2 = header();
    h2.operation_id = [0x71; 16];
    let _ = journal.begin(&mut bio, h2, 118, (3, 4, 5), RESERVATION, b"p", &canonical_write(), 64).unwrap();
    assert_eq!(dev.state.flushes.load(Ordering::SeqCst), 1);
    journal.complete(&mut bio, &key([0x71; 16]), 5, 1, 0, b"reply").unwrap();
    assert_eq!(dev.state.flushes.load(Ordering::SeqCst), 2);
    let records = bio.records().unwrap();
    assert_eq!(records.len(), 2);
    let replayed = OperationJournal::replay(&records).unwrap();
    assert_eq!(replayed.completed_reply(&key([0x71; 16])), Some(&b"reply"[..]));
    // Torn record refusal: corrupt a length prefix inside the append area.
    dev.state.data.lock().unwrap()[0..4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    assert_eq!(match BlockJournalIo::new(dev.handle()) { Err(e) => e, Ok(_) => panic!("torn accepted") }, "operation journal: torn record");
}
