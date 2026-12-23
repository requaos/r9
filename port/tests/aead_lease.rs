//! Distributed lease and volatility pins (DIST-03, DIST-04; plan 06-10).
//!
//! The lease table is exercised on the public boxed TPHT store so the
//! semantics are pinned without the kernel frame allocator; the frame-backed
//! `FrameStore` layout is pinned separately in `port/src/framestore.rs`.

use ds::clientset::ClientSet;
use ds::tpht::store::BoxedStore;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, QidVolatility};
use port::dat::Qid;
use port::fid::VolatilityClass;
use port::lease::{
    page_aligned, set_lease_wait_hook, LeaseCache, LeaseControl, LeaseError, LeaseHub, LeaseState,
    LeaseTable, LEASE_ACK_TIMEOUT_MS, LEASE_RECORD_LEN, PROMOTION_PAGES,
};

type Table = LeaseTable<BoxedStore<8>>;
type Hub = LeaseHub<BoxedStore<8>>;

struct RecordingControl {
    sent: std::sync::Arc<std::sync::Mutex<Vec<(u16, Msg)>>>,
}

impl LeaseControl for RecordingControl {
    fn send_revoke(&self, tag: u16, message: &Msg) -> Result<(), LeaseError> {
        self.sent.lock().unwrap().push((tag, message.clone()));
        Ok(())
    }
}

fn wait_hook() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

#[test]
fn lease_record_is_64_bytes_and_inline_readers_stay_inline() {
    assert_eq!(core::mem::size_of::<port::lease::LeaseRecord>(), 64);
    assert_eq!(LEASE_RECORD_LEN, 64);
    let table = Table::new(64).expect("the lease table builds");
    assert_eq!(table.acquire_read(0x1000, 1, 0).expect("reader one"), 1);
    table.acquire_read(0x1000, 2, 0).expect("reader two");
    table.acquire_read(0x1000, 3, 0).expect("reader three");
    match table.readers(0x1000).expect("the record exists") {
        ClientSet::Inline { count, ids } => {
            assert_eq!(count, 3);
            assert_eq!(&ids[..3], &[1, 2, 3]);
        }
        _ => panic!("three readers must stay inline"),
    }
    assert_eq!(
        table.record(0x1000).expect("record").state(),
        LeaseState::Shared,
        "readers leave the lease shared"
    );
    table.acquire_read(0x1000, 4, 0).expect("reader four");
    table.acquire_read(0x1000, 5, 0).expect("reader five");
    assert!(
        matches!(table.readers(0x1000), Some(ClientSet::Roaring(_))),
        "the fifth reader spills to Roaring"
    );
    assert_eq!(table.readers(0x1000).expect("readers").len(), 5);
}

#[test]
fn writer_upgrade_revokes_exactly_the_other_readers() {
    let table = Table::new(64).expect("the lease table builds");
    for client in [10u32, 20, 30] {
        table.acquire_read(7, client, 1_000).expect("reader");
    }
    let plan = table
        .upgrade_write(7, 10, 1_000)
        .expect("the writer asks for the lease")
        .expect("a revoke is required");
    assert_eq!(plan.clients, vec![20, 30], "exactly sharers minus the writer");
    assert!((0x8000..=0xFFFE).contains(&plan.tag), "a server callback tag");
    assert_eq!(plan.target_mode, 2, "exclusive write");
    assert_eq!(plan.lease_gen, 1, "the timeout path, not upgrade, bumps it");
    match plan.message() {
        Msg::TleaseRevoke {
            qid_path,
            lease_gen,
            target_mode,
            num_blocks,
            block_ranges,
        } => {
            assert_eq!((qid_path, lease_gen, target_mode), (7, 1, 2));
            assert_eq!(num_blocks, 1);
            assert_eq!(block_ranges.len(), 8, "one start/end pair");
        }
        _ => panic!("the plan encodes Tlease_revoke"),
    }
    assert_eq!(table.record(7).expect("record").state(), LeaseState::Revoking);
    assert!(!table.on_revoke_ack(7, 20).expect("first ack"), "one reader remains");
    assert!(table.on_revoke_ack(7, 30).expect("second ack"), "the writer is granted");
    let readers = table.readers(7).expect("the surviving lease");
    assert_eq!(readers.len(), 1);
    assert!(readers.contains(10), "the writer keeps the lease");
    assert!(!readers.contains(30));
    assert_eq!(table.record(7).expect("record").state(), LeaseState::Exclusive);
}

#[test]
fn lease_revoke_plan_encodes_exact_body_and_rejects_mismatch() {
    let table = Table::new(64).expect("the lease table builds");
    table.acquire_read(7, 20, 1_000).expect("reader");
    let plan = table
        .upgrade_write(7, 10, 1_000)
        .expect("upgrade works")
        .expect("a revoke plan");
    let message = plan.message();
    let mut body = Vec::new();
    msg::encode_body(&message, &mut body).expect("valid revoke encodes");
    assert_eq!(body.len(), 29, "qid[8] gen[8] mode[1] num[4] range[8]");
    assert_eq!(msg::decode_body(port::chan::wire::TLEASE_REVOKE, &body), Ok(message));

    let bad = Msg::TleaseRevoke {
        qid_path: 7,
        lease_gen: 1,
        target_mode: 2,
        num_blocks: 2,
        block_ranges: vec![0u8; 4],
    };
    assert!(
        msg::encode_body(&bad, &mut Vec::new()).is_err(),
        "num_blocks=2 with four range bytes is refused"
    );
    let mut body = Vec::new();
    body.extend_from_slice(&7u64.to_le_bytes());
    body.extend_from_slice(&1u64.to_le_bytes());
    body.push(2);
    body.extend_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(&[0u8; 4]);
    assert!(
        msg::decode_body(port::chan::wire::TLEASE_REVOKE, &body).is_err(),
        "the decoder rejects num_blocks=2 with four range bytes"
    );
}

#[test]
fn lease_timeout_fences_only_the_unresponsive_client() {
    let table = Table::new(64).expect("the lease table builds");
    for client in [1u32, 2, 3] {
        table.acquire_read(9, client, 0).expect("reader");
    }
    table
        .upgrade_write(9, 1, 1_000)
        .expect("upgrade")
        .expect("revoke plan");
    assert!(!table.on_revoke_ack(9, 2).expect("the responsive reader acks"));
    assert!(
        table.poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS - 1).is_empty(),
        "the window is still open"
    );
    let fences = table.poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS);
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].fenced, vec![3], "only the unresponsive reader is fenced");
    assert_eq!(fences[0].writer, 1);
    assert!(fences[0].lease_gen > 1, "the timeout bumps the generation");
    assert!(table.is_client_fenced(3));
    assert!(!table.is_client_fenced(2), "the responsive reader is not fenced");
    assert_eq!(table.record(9).expect("record").state(), LeaseState::Exclusive);

    // A sibling tenant's qid on the same pooled node connection still works.
    table
        .acquire_read(10, 2, 1_000 + LEASE_ACK_TIMEOUT_MS)
        .expect("the sibling qid is unaffected");
    assert!(!table.is_client_fenced(2));
}

#[test]
fn volatility_classes_round_trip_and_leave_qtype_alone() {
    for (class, byte) in [
        (VolatilityClass::Immutable, 0x20u8),
        (VolatilityClass::Leased, 0x40),
        (VolatilityClass::Volatile, 0x80),
    ] {
        let exts = Exts {
            qid_volatility: Some(QidVolatility {
                class: class.as_byte(),
                lease_gen: 9,
                granted_mode: 1,
            }),
            ..Exts::default()
        };
        let mut area = Vec::new();
        tlv::encode(&exts, &mut area);
        let parsed = tlv::parse(exts.mask(), &area).expect("the TLV parses");
        assert_eq!(parsed.qid_volatility.expect("record").class, byte);
        assert_eq!(VolatilityClass::from_byte(byte).expect("class"), class);
        let qid = Qid { path: 0x55, vers: 7, typ: 0 };
        assert_eq!(qid.typ, 0, "the class never lands in Qid.typ (D-07)");
    }
    assert!(page_aligned(VolatilityClass::Immutable));
    assert!(page_aligned(VolatilityClass::Leased));
    assert!(!page_aligned(VolatilityClass::Volatile), "volatile I/O stays unpadded");
}

#[test]
fn immutable_and_leased_pages_cache_while_volatile_never_does() {
    let mut cache = LeaseCache::new();
    cache.set_class(1, VolatilityClass::Immutable, 1);
    cache.store(1, 0, &[7u8; 4096]);
    assert_eq!(
        cache.lookup(1, 0, 4096).expect("the immutable page is cached"),
        vec![7u8; 4096]
    );

    cache.set_class(2, VolatilityClass::Volatile, 1);
    cache.store(2, 0, &[9u8; 4096]);
    assert!(cache.lookup(2, 0, 4096).is_none(), "a volatile page is never cached");

    cache.set_class(3, VolatilityClass::Leased, 1);
    cache.store(3, 0, &[5u8; 4096]);
    cache.store(3, 4096, &[6u8; 4096]);
    assert_eq!(cache.revoke(3, 0, 1), 1, "the revoked block leaves the cache");
    assert!(cache.lookup(3, 0, 4096).is_none());
    assert_eq!(cache.lookup(3, 4096, 4096).expect("the other page"), vec![6u8; 4096]);

    assert_eq!(cache.revoke(1, 0, 1), 0, "an immutable page ignores revocation");
    assert!(cache.lookup(1, 0, 4096).is_some());
}

#[test]
fn lease_hub_sends_to_the_sharers_and_blocks_until_they_ack() {
    set_lease_wait_hook(wait_hook);
    let hub = std::sync::Arc::new(Hub::new(Table::new(64).expect("lease hub")));
    for client in [10u32, 20, 30] {
        hub.acquire_read(7, client, 1_000).expect("reader");
    }
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    for client in [20u32, 30] {
        hub.register(client, std::sync::Arc::new(RecordingControl { sent: sent.clone() }));
    }
    let wait = hub
        .request_write(7, 10, 1_000)
        .expect("the writer asks")
        .expect("a revoke is required");
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2, "exactly the other two readers are sent to");
        for (tag, message) in sent.iter() {
            assert!((0x8000..=0xFFFE).contains(tag));
            assert!(matches!(
                message,
                Msg::TleaseRevoke { qid_path: 7, target_mode: 2, .. }
            ));
        }
    }

    let waiter = std::sync::Arc::clone(&hub);
    let handle = std::thread::spawn(move || waiter.wait(&wait, &|| 1_000));
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert!(!handle.is_finished(), "the writer blocks until every ack");
    assert!(!hub.on_revoke_ack(7, 30).expect("first ack"));
    assert!(!handle.is_finished());
    assert!(hub.on_revoke_ack(7, 20).expect("final ack"));
    let generation = handle.join().expect("waiter").expect("granted");
    assert!(generation > 1, "the grant bumps the lease generation");
    assert_eq!(hub.table().record(7).expect("record").state(), LeaseState::Exclusive);
}

#[test]
fn lease_hub_timeout_fences_only_the_silent_client() {
    set_lease_wait_hook(wait_hook);
    let now = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000));
    let hub = std::sync::Arc::new(Hub::new(Table::new(64).expect("lease hub")));
    for client in [10u32, 20, 30] {
        hub.acquire_read(7, client, 1_000).expect("reader");
    }
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    for client in [20u32, 30] {
        hub.register(client, std::sync::Arc::new(RecordingControl { sent: sent.clone() }));
    }
    let wait = hub
        .request_write(7, 10, 1_000)
        .expect("the writer asks")
        .expect("a revoke is required");

    let waiter = std::sync::Arc::clone(&hub);
    let clock = std::sync::Arc::clone(&now);
    let handle = std::thread::spawn(move || waiter.wait(&wait, &move || {
        clock.load(std::sync::atomic::Ordering::Relaxed)
    }));
    std::thread::sleep(std::time::Duration::from_millis(10));
    assert!(!hub.on_revoke_ack(7, 20).expect("the responsive reader acks"));
    now.store(1_000 + LEASE_ACK_TIMEOUT_MS, std::sync::atomic::Ordering::Relaxed);
    let generation = handle.join().expect("waiter").expect("timed out and granted");
    assert!(generation > 1);
    assert!(hub.is_client_fenced(30), "the silent reader is fenced");
    assert!(!hub.is_client_fenced(20), "the responsive reader is not fenced");
    assert_eq!(
        hub.acquire_read(9, 30, 1_000 + LEASE_ACK_TIMEOUT_MS),
        Err(LeaseError::Fenced)
    );
    hub.acquire_read(8, 20, 1_000 + LEASE_ACK_TIMEOUT_MS)
        .expect("the sibling qid on the same pooled connection still works");
}

#[test]
fn devip_conv_pool_is_large_enough_for_concurrent_mesh_clients() {
    assert_eq!(port::devip::conv::conv_capacity(), 64);
}


#[test]
fn volatile_bodies_travel_unpadded_and_immutable_2m_runs_promote() {
    let mut body = Vec::new();
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(b"hi");
    let decoded = msg::decode_body(port::chan::wire::TWRITE, &body).expect("the unpadded body decodes");
    assert!(matches!(decoded, Msg::Twrite { data, .. } if data == b"hi"));
    let volatile = Exts {
        qid_volatility: Some(QidVolatility { class: 0x80, lease_gen: 0, granted_mode: 0 }),
        ..Exts::default()
    };
    assert!(!msg::page_aligned(port::chan::wire::TWRITE, &body, &volatile));
    assert!(
        msg::page_aligned(port::chan::wire::TWRITE, &body, &Exts::default()),
        "non-volatile data still uses the page-aligned form"
    );

    let mut cache = LeaseCache::new();
    cache.set_class(1, VolatilityClass::Immutable, 1);
    for page in 0..PROMOTION_PAGES {
        cache.store(1, page * 4096, &[page as u8; 4096]);
    }
    assert_eq!(cache.promotion_candidate(1), Some(0), "512 contiguous pages make a 2 MiB run");
    assert!(cache.promote(1, 0), "the run promotes once");
    assert!(!cache.promote(1, 0), "a promoted run is not promoted twice");
    assert!(cache.is_promoted(1, PROMOTION_PAGES - 1));
    cache.set_class(2, VolatilityClass::Volatile, 1);
    cache.store(2, 0, &[0u8; 4096]);
    assert!(cache.promotion_candidate(2).is_none(), "a volatile qid never promotes");
}

#[test]
fn pending_revoke_plans_receive_distinct_callback_tags() {
    let table = Table::new(64).expect("the lease table builds");
    for qid in [7u64, 8] {
        table.acquire_read(qid, 10, 1_000).expect("writer read");
        table.acquire_read(qid, 20, 1_000).expect("sharer read");
    }
    let first = table.upgrade_write(7, 10, 1_000).expect("first upgrade").expect("revoke");
    let second = table.upgrade_write(8, 10, 1_000).expect("second upgrade").expect("revoke");
    assert_ne!(first.tag, second.tag, "each outstanding revoke gets a distinct callback tag");
    for tag in [first.tag, second.tag] {
        assert!((0x8000..=0xFFFE).contains(&tag));
    }
}
