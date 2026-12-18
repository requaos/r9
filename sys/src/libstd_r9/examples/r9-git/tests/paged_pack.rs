mod common;

use std::fs;
use r9_git::paged_pack::{PAGE_SIZE, PagedFile};

#[test]
fn paged_pack_reads_across_64k_boundaries_within_bounded_lru_cache() {
    let dir = common::tmp_dir("paged");
    let path = dir.join("pack-test.bin");
    let len = PAGE_SIZE * 7 + 12345;
    let mut bytes = Vec::with_capacity(len);
    for i in 0..len {
        bytes.push(((i * 31 + (i >> 8) * 17 + 7) % 251) as u8);
    }
    fs::write(&path, &bytes).expect("write fixture");

    // Two 64 KiB pages only: reads spanning more pages must evict, never grow.
    let mut file = PagedFile::open_with_cache_bytes(&path, 2 * PAGE_SIZE)
        .expect("open paged file");
    let cap = file.telemetry().capacity_pages;
    assert_eq!(cap, 2, "bounded cache capacity: {cap}");

    // Repeated in-page reads should hit after the first miss.
    let mut head = vec![0u8; 100];
    file.read_exact_at(17, &mut head).expect("head read");
    assert_eq!(&head[..], &bytes[17..117]);
    let after_first = file.telemetry();
    assert_eq!(after_first.misses, 1);
    file.read_exact_at(1000, &mut head).expect("second head read");
    let after_hit = file.telemetry();
    assert_eq!(after_hit.hits, after_first.hits + 1);
    assert_eq!(after_hit.misses, after_first.misses);

    // One read crossing five 64 KiB page boundaries with a 2-page cap.
    let start = PAGE_SIZE - 100;
    let read_len = PAGE_SIZE * 5 + 777;
    let mut big = vec![0u8; read_len];
    file.read_exact_at(start as u64, &mut big).expect("cross-page read");
    assert_eq!(&big[..], &bytes[start..start + read_len]);

    // Bit-exact reads from several offsets crossing boundaries in both directions.
    for (off, n) in [
        (PAGE_SIZE * 3 + 5, PAGE_SIZE * 2 + 11),
        (PAGE_SIZE * 6 - 33, 4000),
        (0, 64),
    ] {
        let mut buf = vec![0u8; n];
        file.read_exact_at(off as u64, &mut buf).expect("offset read");
        assert_eq!(&buf[..], &bytes[off..off + n], "offset {off} len {n}");
    }

    let stats = file.telemetry();
    assert!(stats.misses >= 5);
    assert!(stats.hits >= 1);
    assert!(stats.evictions >= 1, "expected LRU evictions: {stats:?}");
    assert!(
        stats.pages_resident <= stats.capacity_pages,
        "cache exceeded cap: {stats:?}"
    );
    assert_eq!(stats.pages_resident, stats.capacity_pages.min(7));
    assert_eq_pages(stats, 2 * PAGE_SIZE);

    // 1 MiB cap => 16 pages; default cache is 16 MiB => 256 pages.
    let mib_open = PagedFile::open_with_cache_mib(&path, 1).expect("mib open");
    let m = mib_open.telemetry();
    assert_eq!(m.page_size, PAGE_SIZE);
    assert_eq!(m.capacity_pages, 16);
    assert_eq!(m.pages_resident, 0);
    let default_open = PagedFile::open(&path).expect("default open");
    let d = default_open.telemetry();
    assert_eq!(d.page_size, PAGE_SIZE);
    assert_eq!(d.capacity_pages, 256);
    assert_eq!(d.pages_resident, 0);
}

fn assert_eq_pages(stats: r9_git::paged_pack::CacheStats, cap_bytes: usize) {
    assert_eq!(stats.page_size, PAGE_SIZE);
    assert_eq!(stats.capacity_pages, cap_bytes / PAGE_SIZE);
}
