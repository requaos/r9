//! W2-T2B audit tests for `port::lease` (`LeaseCache`, `LeaseTable`, `LeaseHub`).

use ds::tpht::store::BoxedStore;
use port::chan::msg::Msg;
use port::fid::VolatilityClass;
use port::lease::{
    set_lease_wait_hook, LeaseCache, LeaseControl, LeaseError, LeaseHub, LeaseState, LeaseTable,
    LEASE_ACK_TIMEOUT_MS, PROMOTION_PAGES,
};

type Table = LeaseTable<BoxedStore<8>>;
type Hub = LeaseHub<BoxedStore<8>>;

#[test]
fn lease_cache_revoke_handles_inverted_and_high_block_ranges_without_panic_or_dirty_wipe() {
    let mut cache = LeaseCache::new();
    cache.set_class(42, VolatilityClass::Leased, 1);
    cache.store(42, 0, &[0x11u8; 4096]);
    cache.store(42, 10 * 4096, &[0x22u8; 4096]);
    cache.mark_dirty(42, 0); // dirty bit 0
    cache.mark_dirty(42, 5 * 4096); // dirty bit 5
    cache.mark_dirty(42, 12 * 4096); // dirty bit 12

    // Untrusted wire `Tlease_revoke` with `start_block >= 64` and `end_block < 64`
    // previously panicked on `1u64 << start_block`!
    assert_eq!(cache.revoke(42, 64, 0), 0);
    assert_eq!(cache.revoke(42, 20, 5), 0);
    assert!(cache.lookup(42, 0, 4096).is_some(), "empty/inverted revoke must keep page 0");
    assert_eq!(
        cache.dirty_blocks(42),
        (1 << 0) | (1 << 5) | (1 << 12),
        "inverted revoke must not touch dirty bitmap"
    );

    // Revoking `[10, 70)` (`end_block >= 64`) must clear dirty bit 12 (`>= 10`)
    // WITHOUT wiping dirty bits 0 and 5 (`< 10`).
    assert_eq!(cache.revoke(42, 10, 70), 1);
    assert!(cache.lookup(42, 10 * 4096, 4096).is_none());
    assert!(cache.lookup(42, 0, 4096).is_some());
    assert_eq!(
        cache.dirty_blocks(42),
        (1 << 0) | (1 << 5),
        "revoke [10, 70) must preserve dirty blocks below start_block"
    );

    // Revoking `[70, 80)` (`start_block >= 64`) must leave all 0..64 dirty bits intact.
    assert_eq!(cache.revoke(42, 70, 80), 0);
    assert_eq!(cache.dirty_blocks(42), (1 << 0) | (1 << 5));
}

#[test]
fn lease_cache_invalidate_empty_or_inverted_range_preserves_promoted_superpage() {
    let mut cache = LeaseCache::new();
    cache.set_class(7, VolatilityClass::Immutable, 1);
    for page in 0..PROMOTION_PAGES {
        cache.store(7, page * 4096, &[page as u8; 4096]);
    }
    assert!(cache.promote(7, 0));
    assert!(cache.is_promoted(7, 0));

    // Inverted/empty range `[10, 5)` invalidates 0 pages and must not demote `[0, 512)`.
    assert_eq!(cache.invalidate(7, 10, 5), 0);
    assert!(cache.is_promoted(7, 0), "empty/inverted invalidate must keep promoted run");
}

#[test]
fn lease_cache_store_ignores_unaligned_and_partial_chunks_preventing_page_poisoning() {
    let mut cache = LeaseCache::new();
    cache.set_class(99, VolatilityClass::Immutable, 1);

    let mut page0 = [0u8; 4096];
    for (i, b) in page0.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }

    // Simulate `devmnt::read` chunking a 4096-byte read at `rpc_data_cap(8192) = 4072`:
    // chunk 1 is `0..4072` (short of 4096), chunk 2 is `4072..4096` (unaligned offset 4072).
    cache.store(99, 0, &page0[..4072]);
    cache.store(99, 4072, &page0[4072..]);
    assert!(
        cache.lookup(99, 0, 16).is_none(),
        "partial/unaligned chunks must not poison page 0 with tail bytes"
    );

    // Even when page 0 IS validly cached, an unaligned cross-page read at offset 4072
    // must never overwrite cached page 0!
    cache.store(99, 0, &page0);
    assert_eq!(cache.lookup(99, 0, 16).as_deref(), Some(&page0[..16]));
    cache.store(99, 4072, &[0xFFu8; 64]);
    assert_eq!(
        cache.lookup(99, 0, 16).as_deref(),
        Some(&page0[..16]),
        "unaligned store at 4072 must not overwrite valid page 0"
    );
}

#[test]
fn roaring_sharer_keeps_read_access_during_revoking_and_survives_256_plus_readers() {
    let table = Table::new(64).expect("lease table");
    // 6 sharers -> spills inline [4] into RoaringBitmap.
    for client in 1..=6u32 {
        table.acquire_read(0x2000, client, 100).expect("initial shared read");
    }
    let plan = table
        .upgrade_write(0x2000, 1, 100)
        .expect("writer upgrade")
        .expect("revoke plan");
    assert_eq!(plan.clients.len(), 5);
    assert_eq!(table.record(0x2000).expect("record").state(), LeaseState::Revoking);

    // Existing sharer #6 re-reading while Revoking must still be recognized in RoaringBitmap,
    // while an outsider (#99) is rejected with Conflict.
    table
        .acquire_read(0x2000, 6, 101)
        .expect("existing Roaring sharer must still hold read lease while Revoking");
    assert_eq!(table.acquire_read(0x2000, 99, 101), Err(LeaseError::Conflict));

    // Now test >255 concurrent readers: `reader_count` is u8, so 260 readers saturate u8 at 255.
    // Releasing 255 of them must NOT drop the lease while 5 readers (256..=260) remain!
    for client in 1..=260u32 {
        table.acquire_read(0x3000, client, 200).expect("acquire 260 readers");
    }
    for client in 1..=255u32 {
        table.release(0x3000, client).expect("release first 255 readers");
    }
    assert_eq!(
        table.readers(0x3000).expect("remaining readers must still exist").len(),
        5,
        "releasing 255 of 260 readers must not drop the active Roaring lease"
    );
    // An exclusive write request by an outsider (#500) must still require revoking 256..=260!
    let plan260 = table
        .upgrade_write(0x3000, 500, 201)
        .expect("upgrade_write with 5 remaining high readers")
        .expect("must emit revoke plan for remaining readers 256..=260");
    assert_eq!(plan260.clients, vec![256, 257, 258, 259, 260]);
}

struct FailingControl;
impl LeaseControl for FailingControl {
    fn send_revoke(&self, _tag: u16, _message: &Msg) -> Result<(), LeaseError> {
        Err(LeaseError::Conflict)
    }
}

struct RecordingControl {
    sent: std::sync::Arc<std::sync::Mutex<Vec<(u16, Msg)>>>,
}
impl LeaseControl for RecordingControl {
    fn send_revoke(&self, tag: u16, message: &Msg) -> Result<(), LeaseError> {
        self.sent.lock().unwrap().push((tag, message.clone()));
        Ok(())
    }
}

#[test]
fn lease_hub_request_write_continues_fanout_when_one_sharer_sink_fails() {
    set_lease_wait_hook(|| std::thread::yield_now());
    let hub = Hub::new(Table::new(64).expect("lease table"));
    for client in [10u32, 20, 30] {
        hub.acquire_read(0x4000, client, 1_000).expect("reader");
    }
    // Client 20's control socket is dead; client 30 is healthy.
    let healthy_sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    hub.register(20, std::sync::Arc::new(FailingControl));
    hub.register(30, std::sync::Arc::new(RecordingControl { sent: healthy_sent.clone() }));

    let wait = hub
        .request_write(0x4000, 10, 1_000)
        .expect("dead sharer sink must not abort request_write or wedge Revoking")
        .expect("revoke wait");
    assert_eq!(
        healthy_sent.lock().unwrap().len(),
        1,
        "healthy sharer #30 must still receive Tlease_revoke despite #20 failing"
    );

    // Healthy sharer #30 acks; dead sharer #20 is fenced when the deadline expires.
    assert!(!hub.on_revoke_ack(0x4000, 30).expect("healthy ack"));
    let granted_gen = hub
        .wait(&wait, &|| 1_000 + LEASE_ACK_TIMEOUT_MS)
        .expect("writer granted after fencing dead sharer");
    assert!(granted_gen > 1);
    assert!(hub.is_client_fenced(20), "dead sharer #20 is fenced");
    assert!(!hub.is_client_fenced(30), "healthy sharer #30 is not fenced");
}
