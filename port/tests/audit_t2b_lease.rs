//! W2-T2B audit tests for `port::lease` (`LeaseCache`, `LeaseTable`, `LeaseHub`).

use port::fid::VolatilityClass;
use port::lease::{LeaseCache, PROMOTION_PAGES};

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
