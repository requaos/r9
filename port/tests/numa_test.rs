//! P4B NUMA-local allocation gates (locked spec §9).
//!
//! The tests simulate two firmware memory domains over a portable
//! `PageAlloc` and drive the pager bridge's out-of-place versus in-place
//! placement contract on the same topology.

use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crypto::key::Key;
use crypto::lane::{MeshLane, derive_lanes};
use ds::aead_pager::{AeadBackingTable, FaultResolution, PAGE_SIZE, SealedPageTicket};
use port::mcslock::{Lock, LockNode};
use port::mem::{PhysAddr, PhysRange};
use port::numa::{DEFAULT_DOMAIN, DomainHint, DomainId, NumaDomain, NumaTopology, PfnRange};
use port::pager_bridge::{
    ArchFaultCommit, BulkPagePager, IngressFrameSink, SealedSegmentPager,
};
use port::palloc::{
    BLOCK_SIZE, FRAME_SIZE, PageAlloc, phys_to_pfn,
};
use port::smp::LockRank;

const FRAMES_PER_DOMAIN: u32 = 16;

fn two_domain_topology(frames_per_domain: u32) -> NumaTopology {
    let split = frames_per_domain;
    NumaTopology::new(
        vec![
            NumaDomain { id: 0, ranges: vec![PfnRange { start: 0, end: split }] },
            NumaDomain { id: 1, ranges: vec![PfnRange { start: split, end: split * 2 }] },
        ],
        vec![0, 1],
    )
}

fn allocator_with(topo: &NumaTopology, frames: u32) -> PageAlloc {
    let alloc = PageAlloc::new();
    alloc
        .init_ranges_with_topology(
            PhysRange::with_end(0, u64::from(frames) * FRAME_SIZE as u64),
            core::iter::empty(),
            None,
            topo,
        )
        .unwrap();
    alloc
}

fn frame(n: u32) -> PhysAddr {
    PhysAddr::new(u64::from(n) * FRAME_SIZE as u64)
}

fn pfn_of(pa: PhysAddr) -> u32 {
    phys_to_pfn(pa).unwrap()
}

fn alloc_local(alloc: &PageAlloc, domain: DomainId) -> Result<PhysAddr, port::pagealloc::PageAllocError> {
    alloc.alloc_clean_in_domain(domain, |_| {}, |_| 0)
}

#[test]
fn numa_local_allocation_and_remote_fallback() {
    let topo = two_domain_topology(FRAMES_PER_DOMAIN);
    let alloc = allocator_with(&topo, FRAMES_PER_DOMAIN * 2);
    let zeroed = AtomicUsize::new(0);

    let mut local = Vec::new();
    for _ in 0..FRAMES_PER_DOMAIN {
        let pa = alloc
            .alloc_clean_in_domain(1, |_| { zeroed.fetch_add(1, Ordering::Relaxed); }, |_| 0)
            .unwrap();
        let pfn = pfn_of(pa);
        assert_eq!(alloc.domain_of_pfn(pfn), 1, "local-first allocation stays in domain 1");
        local.push(pfn);
    }
    assert!(
        zeroed.load(Ordering::Relaxed) > 0,
        "dirty frames are zeroed before hand-out"
    );

    // The local domain is empty.  The allocator must fall back to the remote
    // domain rather than reporting artificial OOM.
    let remote = alloc.alloc_clean_in_domain(1, |_| {}, |_| 0).unwrap();
    let remote_pfn = pfn_of(remote);
    assert_eq!(alloc.domain_of_pfn(remote_pfn), 0, "remote fallback serves domain 0");

    // A request local to domain 0 prefers the frame that belongs to domain 0.
    let d0 = alloc.alloc_clean_in_domain(0, |_| {}, |_| 0).unwrap();
    assert_eq!(alloc.domain_of_pfn(pfn_of(d0)), 0);
}

#[test]
fn numa_free_returns_to_origin_domain() {
    let topo = two_domain_topology(FRAMES_PER_DOMAIN);
    let alloc = allocator_with(&topo, FRAMES_PER_DOMAIN * 2);

    // Exhaust domain 1 so the next domain-1 request takes a remote domain-0 frame.
    for _ in 0..FRAMES_PER_DOMAIN {
        let pa = alloc_local(&alloc, 1).unwrap();
        assert_eq!(alloc.domain_of_pfn(pfn_of(pa)), 1);
    }
    let remote = alloc_local(&alloc, 1).unwrap();
    let remote_pfn = pfn_of(remote);
    assert_eq!(alloc.domain_of_pfn(remote_pfn), 0);

    let (_, d0_dirty_before) = alloc.domain_pool_lens(0).unwrap();
    let (_, d1_dirty_before) = alloc.domain_pool_lens(1).unwrap();
    alloc.free_frame(remote).unwrap();

    let (_, d0_dirty_after) = alloc.domain_pool_lens(0).unwrap();
    let (_, d1_dirty_after) = alloc.domain_pool_lens(1).unwrap();
    assert_eq!(d0_dirty_after, d0_dirty_before + 1, "freed frame returns to its origin domain");
    assert_eq!(d1_dirty_after, d1_dirty_before, "the requesting domain's pool is untouched");

    // Domain 1 still has no free frame, so another domain-1 request falls
    // back to domain 0 rather than taking a nonexistent local frame.
    let fallback = alloc_local(&alloc, 1).unwrap();
    assert_eq!(alloc.domain_of_pfn(pfn_of(fallback)), 0, "remote fallback while domain 1 is full");
    alloc.free_frame(fallback).unwrap();

    // Drain domain 0's free frames: the freed remote frame comes back from
    // domain 0, never from domain 1.
    let mut recovered_remote = false;
    while let Ok(pa) = alloc_local(&alloc, 0) {
        let pfn = pfn_of(pa);
        assert_eq!(alloc.domain_of_pfn(pfn), 0, "domain 0 only hands out domain-0 frames");
        recovered_remote |= pfn == remote_pfn;
    }
    assert!(recovered_remote, "domain 0 recovers its own freed frame");
}

#[test]
fn numa_pin_highwater_eviction_and_zeroing_preserved() {
    static PAGE_CACHE_LOCK: Lock<()> =
        Lock::new_ranked("numa_test_page_cache", LockRank::PageCache, ());

    let topo = two_domain_topology(256);
    let alloc = allocator_with(&topo, 512);
    let pinned = [5u32, 260u32];
    for &pfn in &pinned {
        alloc.pin_frame(pfn).unwrap();
    }

    let zeroed = AtomicUsize::new(0);
    let moved = alloc.refill_clean_pool(|pa| {
        let pfn = pfn_of(pa);
        assert!(pfn != pinned[0] && pfn != pinned[1], "refill never zeroes a pinned frame");
        // Taking Rank 20 proves PAGE_ALLOC (Rank 70) was released for zeroing.
        let node = LockNode::new();
        let _page_cache = PAGE_CACHE_LOCK.lock(&node);
        zeroed.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(moved, alloc.target_clean());
    assert_eq!(zeroed.load(Ordering::Relaxed), moved);
    let (clean, dirty, active, pin_count) = alloc.pool_lens();
    assert_eq!(clean, moved as u64);
    assert_eq!(active, 0);
    assert_eq!(pin_count, 2);
    assert_eq!(dirty, 512 - moved as u64, "pinned frames stay in dirty");
    assert!(alloc.domain_pool_lens(0).unwrap().0 > 0, "domain 0 gets clean frames");
    assert!(alloc.domain_pool_lens(1).unwrap().0 > 0, "domain 1 gets clean frames");

    let evictable = alloc.evictable_dirty();
    for &pfn in &pinned {
        assert!(!evictable.contains(pfn), "pinned frame is never evictable");
        assert!(alloc.is_pinned(pfn));
        assert_eq!(alloc.free_frame(frame(pfn)), Err(port::pagealloc::PageAllocError::NotAllocated));
    }

    // Exhaust every allocatable frame (including the pinned ones refused).
    let mut allocated = Vec::new();
    loop {
        match alloc.alloc_clean_in_domain(0, |_| {}, |_| 0) {
            Ok(pa) => {
                let pfn = pfn_of(pa);
                assert!(pfn != pinned[0] && pfn != pinned[1], "a pinned frame is never handed out");
                allocated.push(pa);
            }
            Err(port::pagealloc::PageAllocError::OutOfSpace) => break,
            Err(other) => panic!("unexpected alloc error: {other:?}"),
        }
    }
    assert_eq!(allocated.len(), 510, "all non-pinned frames are allocatable");
    assert!(alloc.evictable_dirty().is_empty());
    assert_eq!(alloc.pool_lens().3, 2, "pins survive pressure");

    // Eviction runs without PAGE_ALLOC (Rank 70) held and returns the victim
    // to its origin domain; the retry then succeeds.
    let victim = allocated[0];
    let victim_pfn = pfn_of(victim);
    let victim_domain = alloc.domain_of_pfn(victim_pfn);
    let mut requested = 0usize;
    let got = alloc
        .alloc_clean_in_domain(
            victim_domain,
            |_| {},
            |batch| {
                requested = batch;
                let node = LockNode::new();
                let _page_cache = PAGE_CACHE_LOCK.lock(&node);
                alloc.free_frame(victim).expect("reclaim an unpinned active frame");
                1
            },
        )
        .expect("the reclaimed frame satisfies the retry");
    assert_eq!(requested, port::palloc::EVICT_BATCH_FRAMES);
    assert_eq!(pfn_of(got), victim_pfn);
    assert_eq!(alloc.pool_lens().3, 2);
    for &pfn in &pinned {
        assert!(alloc.is_pinned(pfn));
        alloc.unpin_frame(pfn).unwrap();
    }
    assert_eq!(alloc.pool_lens().3, 0);
}

#[test]
fn numa_superpage_never_spans_domains() {
    // A 2 MiB window split across two memory domains must never form a block.
    let split_topo = NumaTopology::new(
        vec![
            NumaDomain { id: 0, ranges: vec![PfnRange { start: 0, end: 256 }] },
            NumaDomain { id: 1, ranges: vec![PfnRange { start: 256, end: 512 }] },
        ],
        vec![0, 1],
    );
    let split = allocator_with(&split_topo, 512);
    assert_eq!(split.refill_clean_batch(512, |_| {}), 512);
    assert_eq!(split.pool_lens().0, 512, "every frame is clean");
    assert_eq!(split.free_blocks(), 0, "a split window never forms a block");
    assert_eq!(split.alloc_block(|_| {}), Err(port::pagealloc::PageAllocError::OutOfSpace));
    assert_eq!(
        split.alloc_block_in_domain(0, |_| {}),
        Err(port::pagealloc::PageAllocError::OutOfSpace)
    );

    // Two whole windows, one per domain: blocks form only inside one domain,
    // and demotion/refill reforms the same domain-local window.
    let aligned_topo = NumaTopology::new(
        vec![
            NumaDomain { id: 0, ranges: vec![PfnRange { start: 0, end: 512 }] },
            NumaDomain { id: 1, ranges: vec![PfnRange { start: 512, end: 1024 }] },
        ],
        vec![0, 1],
    );
    let alloc = allocator_with(&aligned_topo, 1024);
    assert_eq!(alloc.refill_clean_batch(1024, |_| {}), 1024);
    assert_eq!(alloc.free_blocks(), 2, "each whole single-domain window promotes");

    let block1 = alloc.alloc_block_in_domain(1, |_| {}).expect("domain-1 block");
    let base1 = pfn_of(block1);
    assert_eq!(base1, 512);
    assert_eq!(u64::from(base1) * FRAME_SIZE as u64, BLOCK_SIZE as u64);
    assert_eq!(alloc.domain_of_pfn(base1), 1);
    assert_eq!(alloc.domain_of_pfn(base1 + 511), 1, "all 512 frames belong to domain 1");
    assert_eq!(alloc.active_blocks(), 1);
    assert_eq!(alloc.free_blocks(), 1);

    alloc.demote_block(block1).unwrap();
    assert_eq!(alloc.active_blocks(), 0);
    for i in 0..512u32 {
        let pfn = base1 + i;
        assert_eq!(alloc.domain_of_pfn(pfn), 1);
        alloc.free_frame(frame(pfn)).unwrap();
    }
    let (_, d0_dirty) = alloc.domain_pool_lens(0).unwrap();
    let (_, d1_dirty) = alloc.domain_pool_lens(1).unwrap();
    assert_eq!(d0_dirty, 0, "demoted domain-1 frames never leak into domain 0");
    assert_eq!(d1_dirty, 512);
    assert_eq!(alloc.refill_clean_batch(512, |_| {}), 512);
    assert_eq!(alloc.free_blocks(), 2, "the demoted window reforms in its origin domain");
    let reformed = alloc.alloc_block_in_domain(1, |_| {}).expect("reformed domain-1 block");
    assert_eq!(pfn_of(reformed), 512);
    let block0 = alloc.alloc_block_in_domain(0, |_| {}).expect("domain-0 block");
    assert_eq!(pfn_of(block0), 0);
    assert_eq!(alloc.domain_of_pfn(0), 0);
    assert_eq!(alloc.domain_of_pfn(511), 0);
}

/// Two-domain consumer frame placement through the pager bridge.
struct TwoDomainArch {
    hint: DomainHint,
    frames: Mutex<Vec<[u8; PAGE_SIZE]>>,
    last_commit: Mutex<Option<(u32, DomainHint, bool)>>,
}

impl TwoDomainArch {
    fn new(hint: DomainHint) -> Arc<Self> {
        Arc::new(Self {
            hint,
            frames: Mutex::new(vec![[0u8; PAGE_SIZE]; 64]),
            last_commit: Mutex::new(None),
        })
    }

    fn write(&self, pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.frames.lock().unwrap()[pfn as usize].copy_from_slice(page);
    }

    fn read(&self, pfn: u32) -> [u8; PAGE_SIZE] {
        self.frames.lock().unwrap()[pfn as usize]
    }
}

impl ArchFaultCommit for TwoDomainArch {
    fn fault_domain_hint(&self) -> DomainHint {
        self.hint
    }

    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]) {
        *out_4k = self.read(cipher_pfn);
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.write(cipher_pfn, page);
    }

    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        _hot_cache_line: usize,
    ) {
        self.write(dst_pfn, plain_4k);
    }

    fn commit_plaintext_frame(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        hot_cache_line: usize,
        hint: DomainHint,
        out_of_place: bool,
    ) {
        *self.last_commit.lock().unwrap() = Some((dst_pfn, hint, out_of_place));
        self.commit_dual_path_and_scrub(dst_pfn, plain_4k, hot_cache_line);
    }
}

impl IngressFrameSink for TwoDomainArch {
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
        self.write(cipher_pfn, page);
    }
}

fn sealed_backing(cipher_pfn: u32) -> Arc<AeadBackingTable<1>> {
    let backing = Arc::new(AeadBackingTable::<1>::new());
    assert!(backing.stage_verified_ciphertext(
        0,
        SealedPageTicket {
            mount_id: 1,
            lane_id: MeshLane::BulkPage as u8,
            flags: 0,
            key_gen: 0,
            packet_seq: 7,
            pkt_page_idx: 0,
            valid_len: PAGE_SIZE as u16,
            cipher_pfn,
        },
    ));
    backing
}

fn sealed_cipher_and_keys(
    arch: &TwoDomainArch,
    cipher_pfn: u32,
    plain: &[u8; PAGE_SIZE],
) -> [crypto::lane::LaneKeys; MeshLane::COUNT] {
    let keys = derive_lanes(&Key::from_bytes([0x5a; 32]), &[0u8; 32], 0);
    let rx = keys.s2c;
    let mut cipher = *plain;
    rx[MeshLane::BulkPage as usize]
        .keystream(7, 1, &mut cipher)
        .unwrap();
    ArchFaultCommit::write_cipher_frame(arch, cipher_pfn, &cipher);
    rx
}

#[test]
fn numa_out_of_place_fault_frame_is_fault_local() {
    let topo = two_domain_topology(16);
    let alloc = allocator_with(&topo, 32);
    let arch = TwoDomainArch::new(DomainHint::new(1));

    let staging = alloc.alloc_clean_in_domain(0, |_| {}, |_| 0).unwrap();
    let cipher_pfn = pfn_of(staging);
    assert_eq!(alloc.domain_of_pfn(cipher_pfn), 0, "staging frame lives in domain 0");

    let plain: [u8; PAGE_SIZE] = core::array::from_fn(|i| (i as u8).wrapping_mul(13) ^ 0x5a);
    let rx = sealed_cipher_and_keys(&arch, cipher_pfn, &plain);
    let backing = sealed_backing(cipher_pfn);
    let pager = SealedSegmentPager::<1, TwoDomainArch>::new(
        1,
        0x1000,
        0,
        backing,
        0,
        rx,
        Arc::clone(&arch),
        false,
    );

    // The faulting CPU is in domain 1; its fault allocation carries that hint
    // and the out-of-place materialization lands in the allocated frame.
    let dst = alloc.alloc_clean_in_domain(1, |_| {}, |_| 0).unwrap();
    let dst_pfn = pfn_of(dst);
    assert_eq!(alloc.domain_of_pfn(dst_pfn), 1);
    let resolved = pager.resolve(0x1000, dst_pfn).unwrap();
    assert_eq!(resolved, FaultResolution::Materialized { plain_pfn: dst_pfn });
    assert_eq!(alloc.domain_of_pfn(dst_pfn), 1, "out-of-place frame is fault-local");
    assert_eq!(arch.read(dst_pfn), plain);
    assert_eq!(
        *arch.last_commit.lock().unwrap(),
        Some((dst_pfn, DomainHint::new(1), true)),
        "out-of-place materialization carries the consumer hint through ArchFaultCommit"
    );

    // In-place staging keeps its staging placement.  The fault allocation is
    // made in domain 1, but the in-place page stays in the domain-0 cipher
    // frame and is not covered by the fault-local guarantee.
    let staging2 = alloc.alloc_clean_in_domain(0, |_| {}, |_| 0).unwrap();
    let cipher_pfn2 = pfn_of(staging2);
    assert_eq!(alloc.domain_of_pfn(cipher_pfn2), 0);
    let arch2 = TwoDomainArch::new(DomainHint::new(1));
    let rx2 = sealed_cipher_and_keys(&arch2, cipher_pfn2, &plain);
    let pager2 = SealedSegmentPager::<1, TwoDomainArch>::new(
        1,
        0x2000,
        0,
        sealed_backing(cipher_pfn2),
        0,
        rx2,
        Arc::clone(&arch2),
        true,
    );
    let fault_dst = alloc.alloc_clean_in_domain(1, |_| {}, |_| 0).unwrap();
    let fault_dst_pfn = pfn_of(fault_dst);
    assert_eq!(alloc.domain_of_pfn(fault_dst_pfn), 1);
    let resolved2 = pager2.resolve(0x2000, fault_dst_pfn).unwrap();
    assert_eq!(resolved2, FaultResolution::Materialized { plain_pfn: cipher_pfn2 });
    assert_eq!(alloc.domain_of_pfn(cipher_pfn2), 0, "in-place stays at staging placement");
    assert_eq!(arch2.read(cipher_pfn2), plain);
    assert_eq!(
        *arch2.last_commit.lock().unwrap(),
        Some((cipher_pfn2, DomainHint::NONE, false)),
        "in-place pages are excluded from the fault-local guarantee"
    );
    // The unused fault-path frame returns to its own origin domain.
    let (_, d1_dirty_before) = alloc.domain_pool_lens(1).unwrap();
    alloc.free_frame(fault_dst).unwrap();
    assert_eq!(alloc.domain_pool_lens(1).unwrap().1, d1_dirty_before + 1);
}

#[test]
fn numa_single_domain_fallback_is_unchanged() {
    let frames = 512u32;
    let no_topology = PageAlloc::new();
    no_topology
        .init_ranges(PhysRange::with_end(0, u64::from(frames) * FRAME_SIZE as u64), core::iter::empty(), None)
        .unwrap();

    let explicit = NumaTopology::single_domain(frames, 2);
    let single = PageAlloc::new();
    single
        .init_ranges_with_topology(
            PhysRange::with_end(0, u64::from(frames) * FRAME_SIZE as u64),
            core::iter::empty(),
            None,
            &explicit,
        )
        .unwrap();

    let empty = NumaTopology::new(Vec::new(), Vec::new());
    let fallback = PageAlloc::new();
    fallback
        .init_ranges_with_topology(
            PhysRange::with_end(0, u64::from(frames) * FRAME_SIZE as u64),
            core::iter::empty(),
            None,
            &empty,
        )
        .unwrap();

    for alloc in [&no_topology, &single, &fallback] {
        assert_eq!(alloc.total_managed(), frames as usize);
        assert_eq!(alloc.target_clean(), no_topology.target_clean());
        assert_eq!(alloc.low_water_mark(), no_topology.low_water_mark());
        assert_eq!(alloc.domain_of_pfn(0), DEFAULT_DOMAIN);
        assert_eq!(alloc.domain_of_pfn(frames - 1), DEFAULT_DOMAIN);
        assert_eq!(alloc.domain_of_cpu(0), DEFAULT_DOMAIN);
        assert_eq!(alloc.domain_of_cpu(99), DEFAULT_DOMAIN);
        assert_eq!(alloc.domain_hint_for_cpu(0), DomainHint::NONE);
    }

    // Pin one frame in each and observe identical allocation order, pool
    // accounting and fallback to the single domain.
    for alloc in [&no_topology, &single, &fallback] {
        alloc.pin_frame(3).unwrap();
    }
    for _ in 0..16 {
        let a = alloc_local(&no_topology, DEFAULT_DOMAIN).unwrap();
        let b = alloc_local(&single, DEFAULT_DOMAIN).unwrap();
        let c = alloc_local(&fallback, 7).unwrap();
        assert_eq!(pfn_of(b), pfn_of(a), "single-domain topology keeps the exact allocation order");
        assert_eq!(pfn_of(c), pfn_of(a), "unknown domain falls back to domain 0");
        assert_ne!(pfn_of(a), 3, "the pinned frame is skipped identically");
        assert_eq!(single.domain_of_pfn(pfn_of(b)), DEFAULT_DOMAIN);
        assert_eq!(no_topology.pool_lens(), single.pool_lens());
    }
    assert_eq!(no_topology.pool_lens(), fallback.pool_lens());

    // Block formation/promotion/demotion is identical with and without topology.
    let fresh_plain = allocator_with(&explicit, frames);
    let fresh_top = allocator_with(&explicit, frames);
    let fresh_empty = allocator_with(&empty, frames);
    for alloc in [&fresh_plain, &fresh_top, &fresh_empty] {
        assert_eq!(alloc.refill_clean_batch(frames as usize, |_| {}), frames as usize);
        assert_eq!(alloc.free_blocks(), 1);
        let block = alloc.alloc_block(|_| {}).expect("single-domain block");
        assert_eq!(pfn_of(block), 0);
        alloc.demote_block(block).unwrap();
        for pfn in 0..frames {
            alloc.free_frame(frame(pfn)).unwrap();
        }
        assert_eq!(alloc.refill_clean_batch(frames as usize, |_| {}), frames as usize);
        assert_eq!(alloc.free_blocks(), 1);
    }
}

#[test]
fn numa_two_domain_vertical_local_free_remote_tracer() {
    const PER_DOMAIN: u32 = 512;
    let topo = two_domain_topology(PER_DOMAIN);
    let alloc = allocator_with(&topo, PER_DOMAIN * 2);
    let free_in = |domain: DomainId| {
        let (clean, dirty) = alloc.domain_pool_lens(domain).unwrap();
        clean + dirty
    };

    let mut local = Vec::new();
    for _ in 0..PER_DOMAIN {
        let pfn = pfn_of(alloc_local(&alloc, 1).unwrap());
        assert_eq!(alloc.domain_of_pfn(pfn), 1, "local allocation");
        local.push(pfn);
    }
    let remote = alloc_local(&alloc, 1).unwrap();
    let remote_pfn = pfn_of(remote);
    assert_eq!(alloc.domain_of_pfn(remote_pfn), 0, "remote fallback after local exhaustion");

    let freed_local_pfn = local[0];
    let d1_before = free_in(1);
    alloc.free_frame(frame(freed_local_pfn)).unwrap();
    assert_eq!(free_in(1), d1_before + 1, "free returns to origin domain 1");

    let d0_before = free_in(0);
    alloc.free_frame(remote).unwrap();
    assert_eq!(free_in(0), d0_before + 1, "free returns to origin domain 0");

    let again = alloc_local(&alloc, 1).unwrap();
    assert_eq!(pfn_of(again), freed_local_pfn, "origin-domain reuse after free");
    let origin = alloc_local(&alloc, 0).unwrap();
    assert_eq!(alloc.domain_of_pfn(pfn_of(origin)), 0, "domain 0 allocates from domain 0");
}
