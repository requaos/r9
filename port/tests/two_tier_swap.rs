//! Two-tier swap: Tier-1 zram overflow to an authenticated block device.
//!
//! The block tier runs over `RamSwapDisk`, so every assertion is about the
//! real `swap_blk` framing, MAC, generation, allocator, and discard path.

use std::alloc::{alloc, dealloc, Layout};
use std::sync::{Arc, Mutex, MutexGuard, Once};

use port::framestore::{Frames, NoFrame};
use port::mcslock::{IrqSpinLock, LockNode};
use port::smp::{LockRank, SmpArch, register_arch};
use port::swap::{
    ARENA_BYTES, Lz4ZramPool, PagerError, TieredSwapStore, ZramFrameOps, crc32c,
};
use port::swap_blk::{RamSwapDisk, SwapBlkError, SwapBlockDev};
use port::swapindex::{
    AnonKey, SpaceId, SwapEntry, SwapHandle, SwapIndex, TIER_BLOCK_SWAP, TIER_ZRAM_ARENA,
};

const PAGE: usize = 4096;

// ---------------------------------------------------------------------------
// Tier-1 mock RAM and arenas
// ---------------------------------------------------------------------------

struct MockMem {
    pages: Vec<[u8; PAGE]>,
    arenas: Vec<Option<Vec<u8>>>,
    live_arenas: usize,
    alloc_limit: Option<usize>,
}

static MOCK: Mutex<MockMem> = Mutex::new(MockMem {
    pages: Vec::new(),
    arenas: Vec::new(),
    live_arenas: 0,
    alloc_limit: None,
});

static TEST_LOCK: Mutex<()> = Mutex::new(());
static ARCH_INIT: Once = Once::new();

/// The stand-in arch: one cpu, no IRQ state, nothing to send.  Registered so
/// the debug rank stack (the lock-discipline test's probe) is live.
static ARCH: SmpArch = SmpArch {
    current_cpu_id: || 0,
    num_online_cpus: || 1,
    irq_save_disable: || 0,
    irq_restore: |_| {},
    send_resched_ipi: |_| {},
    send_shootdown_ipi: |_| {},
    local_tlb_flush: |_| {},
    ticks: || 0,
    cycles: || 0,
    prepare_block: || {},
};

fn test_guard() -> MutexGuard<'static, ()> {
    ARCH_INIT.call_once(|| register_arch(&ARCH));
    TEST_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn mock() -> MutexGuard<'static, MockMem> {
    MOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn reset_mock(num_pages: usize, alloc_limit: Option<usize>) {
    let mut m = mock();
    m.pages = vec![[0u8; PAGE]; num_pages];
    m.arenas.clear();
    m.live_arenas = 0;
    m.alloc_limit = alloc_limit;
}

fn mock_ops() -> ZramFrameOps {
    ZramFrameOps {
        current_core_id: || 0,
        read_phys_page: |pfn, dst| {
            let m = mock();
            dst.copy_from_slice(&m.pages[pfn]);
        },
        write_phys_page: |pfn, src| {
            let mut m = mock();
            m.pages[pfn].copy_from_slice(src);
        },
        alloc_arena_64k: || {
            let mut m = mock();
            if let Some(limit) = m.alloc_limit
                && m.live_arenas >= limit
            {
                return None;
            }
            let token = m.arenas.len();
            m.arenas.push(Some(vec![0u8; ARENA_BYTES]));
            m.live_arenas += 1;
            Some(token)
        },
        free_arena_64k: |token| {
            let mut m = mock();
            assert!(m.arenas[token].take().is_some(), "double free of arena {token}");
            m.live_arenas -= 1;
        },
        write_arena_slice: |token, off, src| {
            let mut m = mock();
            let buf = m.arenas[token].as_mut().expect("live arena");
            buf[off..off + src.len()].copy_from_slice(src);
        },
        read_arena_slice: |token, off, dst| {
            let m = mock();
            let buf = m.arenas[token].as_ref().expect("live arena");
            dst.copy_from_slice(&buf[off..off + dst.len()]);
        },
    }
}

/// Highly compressible but not a constant fill: stays out of Tier 0.
fn fill_compressible(page: &mut [u8; PAGE], seed: u32) {
    let tag = seed.to_le_bytes();
    for (i, b) in page.iter_mut().enumerate() {
        *b = if i < 64 || i % 32 < 4 { tag[i % 4] } else { 0x55 };
    }
}

/// About 3 KiB of literals, so LZ4 lands in the 3,584-byte slot class.
fn fill_large_class(page: &mut [u8; PAGE], seed: u32) {
    let mut s = u64::from(seed) | 1;
    for b in page[..3000].iter_mut() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *b = (s >> 33) as u8;
    }
    page[3000..].fill(0);
}

fn fill_incompressible(page: &mut [u8; PAGE], mut s: u64) {
    for chunk in page.chunks_exact_mut(8) {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        chunk.copy_from_slice(&z.to_le_bytes());
    }
}

// ---------------------------------------------------------------------------
// Frame source for the cold swap index
// ---------------------------------------------------------------------------

struct TestFrames;

fn frame_layout() -> Layout {
    Layout::from_size_align(PAGE, PAGE).expect("a 4 KiB page layout is valid")
}

// SAFETY: `take` returns a freshly allocated, zeroed, page-aligned 4 KiB
// region that nobody else reaches; `give` returns exactly such a region once;
// `at` is that region's address while it is held.
unsafe impl Frames for TestFrames {
    fn take() -> Result<u64, NoFrame> {
        // SAFETY: the layout has non-zero size and is a valid allocation
        // layout; the pointer is checked before use.
        let ptr = unsafe { alloc(frame_layout()) };
        if ptr.is_null() {
            return Err(NoFrame);
        }
        // SAFETY: `ptr` names PAGE writable bytes just allocated.
        unsafe { ptr.write_bytes(0, PAGE) };
        Ok(ptr as u64)
    }

    fn give(pa: u64) {
        // SAFETY: `pa` came from `take`'s alloc with frame_layout's layout and
        // is returned once, as the Frames contract requires.
        unsafe { dealloc(pa as *mut u8, frame_layout()) };
    }

    fn at(pa: u64) -> *mut u8 {
        pa as *mut u8
    }
}

/// A device that takes a `SwapStore`-ranked lock on every transfer.  If the
/// store held any rank-55 lock across the device call, the rank checker
/// panics on the equal-rank acquisition.
struct ProbeDisk {
    inner: Arc<RamSwapDisk>,
    probe: Arc<IrqSpinLock<u32>>,
}

impl ProbeDisk {
    fn touch(&self) {
        let node = LockNode::new();
        *self.probe.lock(&node) += 1;
    }
}

impl SwapBlockDev for ProbeDisk {
    fn sector_size(&self) -> usize {
        self.inner.sector_size()
    }

    fn total_blocks(&self) -> u64 {
        self.inner.total_blocks()
    }

    fn read_block(&self, slot: u64, buf: &mut [u8]) -> Result<(), SwapBlkError> {
        self.touch();
        self.inner.read_block(slot, buf)
    }

    fn write_block(&self, slot: u64, buf: &[u8]) -> Result<(), SwapBlkError> {
        self.touch();
        self.inner.write_block(slot, buf)
    }

    fn discard_block(&self, slot: u64) -> Result<(), SwapBlkError> {
        self.inner.discard_block(slot)
    }
}

fn expect_corrupt(store: &TieredSwapStore, handle: SwapHandle, dst_pfn: usize) {
    let sentinel = [0xEEu8; PAGE];
    mock().pages[dst_pfn] = sentinel;
    assert_eq!(
        store.read_page_4k(handle, dst_pfn),
        Err(PagerError::Corrupt),
        "tampered unit must be refused"
    );
    assert_eq!(
        mock().pages[dst_pfn], sentinel,
        "a refused unit must never touch the destination frame"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn full_zram_spills_to_disk_and_every_page_faults_back_exactly() {
    let _lock = test_guard();
    reset_mock(2048, None);
    const PAGES: usize = 96;
    {
        let mut m = mock();
        for i in 0..PAGES {
            fill_large_class(&mut m.pages[i], i as u32 + 1);
        }
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, ARENA_BYTES));
    let index: SwapIndex<TestFrames> = SwapIndex::new();
    let space = SpaceId { slot: 7, generation: 1 };

    let mut tier1 = Vec::new();
    for vpn in 0..PAGES {
        match store.write_page_4k(vpn) {
            Ok(handle) if handle.tier() == TIER_ZRAM_ARENA => {
                index
                    .insert(AnonKey::private(space, vpn as u64), SwapEntry::Swapped(handle))
                    .expect("index insert");
                tier1.push((vpn, handle));
            }
            Ok(_) => {}
            Err(PagerError::SwapFull) => break,
            Err(err) => panic!("unexpected fill error for page {vpn}: {err:?}"),
        }
    }
    assert!(!tier1.is_empty(), "the one-arena zram pool held no large-class page");
    let before = store.stats();
    assert_eq!(before.tier2_used, 0, "no device was attached while filling");

    let disk = RamSwapDisk::new(4096);
    store
        .attach_authenticated_swap(disk.clone(), b"spill test entropy", 0x5EED)
        .expect("attach authenticated tier");

    let spilled = store.spill_cold_tier1(&index, tier1.len());
    assert_eq!(spilled, tier1.len(), "every cold Tier-1 unit spills");
    let after = store.stats();
    assert_eq!(after.zram_pages, 0, "spilled units left the RAM pool");
    assert_eq!(after.tier2_used, spilled);
    assert_eq!(after.tier2_spills, spilled as u64);

    for (vpn, old) in &tier1 {
        let key = AnonKey::private(space, *vpn as u64);
        let Some(SwapEntry::Swapped(handle)) = index.get(key) else {
            panic!("index entry for vpn {vpn} vanished");
        };
        assert_eq!(handle.tier(), TIER_BLOCK_SWAP);
        assert_ne!(handle, *old);
        let dst = 1500 + *vpn;
        store.read_page_4k(handle, dst).expect("fault from Tier 2");
        let m = mock();
        assert_eq!(m.pages[dst], m.pages[*vpn], "page {vpn} changed across the spill");
        drop(m);
        store.free_swap_slot(handle);
    }

    let done = store.stats();
    assert_eq!(done.tier2_used, 0);
    assert_eq!(done.tier2_faults, spilled as u64);
    assert_eq!(disk.discarded().len(), spilled, "every freed slot was trimmed");
}

#[test]
fn two_mib_unit_round_trips_all_512_pages_and_trims_the_run() {
    let _lock = test_guard();
    reset_mock(2048, None);
    {
        let mut m = mock();
        for i in 0..512 {
            fill_compressible(&mut m.pages[i], i as u32 + 1);
        }
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
    let disk = RamSwapDisk::new(1024);
    store
        .attach_authenticated_swap(disk.clone(), b"2m unit entropy", 2)
        .expect("attach authenticated tier");

    let src: Vec<usize> = (0..512).collect();
    let mut handles = vec![SwapHandle(0); 512];
    store.write_block_2m(&src, &mut handles).expect("2 MiB write");
    let first = (handles[0].0 & 0xFFFF_FFFF) as u32;
    for (i, handle) in handles.iter().enumerate() {
        assert_eq!(handle.tier(), TIER_BLOCK_SWAP);
        assert_eq!(port::swap::TieredSwapStore::decode_block_slot(*handle), Some(first + i as u32));
        assert_ne!(handle.0 & port::swap::TIER2_2M_FLAG, 0);
    }

    let dst: Vec<usize> = (512..1024).collect();
    store.read_block_2m(first, &dst).expect("2 MiB read");
    {
        let m = mock();
        for i in 0..512 {
            assert_eq!(m.pages[512 + i], m.pages[i], "2 MiB sub-page {i} changed");
        }
    }
    let st = store.stats();
    assert_eq!(st.tier2_used, 512);
    assert_eq!(st.tier2_spills, 512);
    assert_eq!(st.tier2_faults, 512);

    assert_eq!(store.free_block_2m(first), 512);
    assert_eq!(disk.discarded().len(), 512, "the whole run was trimmed");
    assert_eq!(store.stats().tier2_used, 0);
}

#[test]
fn disk_bytes_are_ciphertext_and_a_reused_slot_has_a_higher_generation() {
    let _lock = test_guard();
    reset_mock(8, None);
    let original = {
        let mut page = [0u8; PAGE];
        fill_large_class(&mut page, 0x1234_5678);
        mock().pages[0] = page;
        page
    };

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
    let disk = RamSwapDisk::new(64);
    store
        .attach_authenticated_swap(disk.clone(), b"ciphertext entropy", 3)
        .expect("attach authenticated tier");

    let first = store.write_page_4k(0).expect("spill to disk");
    assert_eq!(first.tier(), TIER_BLOCK_SWAP);
    let slot = (first.0 & 0xFFFF_FFFF) as u32;
    let block = disk.snapshot_block(slot).expect("written block");
    assert_eq!(&block[..4], b"R9SW", "the frame carries its format header");

    let mut dict = [0u16; ds::lz4::LZ4_HASH_ENTRIES];
    let mut compressed = [0u8; PAGE];
    let comp_len = ds::lz4::compress_4k(&original, &mut compressed, &mut dict)
        .expect("the test page compresses");
    let mut unit = Vec::with_capacity(comp_len + 4);
    unit.extend_from_slice(&compressed[..comp_len]);
    unit.extend_from_slice(&crc32c(&original).to_le_bytes());
    assert_ne!(
        &block[32..32 + unit.len()],
        &unit[..],
        "the on-disk payload must be ciphertext, not the compressed unit"
    );
    assert!(
        !block.windows(16).any(|window| window == &original[..16]),
        "plaintext must not survive in the frame"
    );

    let gen1 = u64::from_le_bytes(block[16..24].try_into().expect("eight bytes"));
    assert_eq!(store.tier2_generation(slot), Some(gen1));

    store.free_swap_slot(first);
    let second = store.write_page_4k(0).expect("rewrite after free");
    let slot2 = (second.0 & 0xFFFF_FFFF) as u32;
    assert_eq!(slot2, slot, "the freed slot is reused first");
    let gen2 = store.tier2_generation(slot2).expect("live generation");
    assert!(gen2 > gen1, "a slot overwrite must use a strictly higher generation");
    let block2 = disk.snapshot_block(slot2).expect("rewritten block");
    assert_eq!(u64::from_le_bytes(block2[16..24].try_into().expect("eight bytes")), gen2);
    store.free_swap_slot(second);
}

#[test]
fn ciphertext_metadata_replay_and_stale_generation_all_fail_closed() {
    let _lock = test_guard();
    reset_mock(16, None);
    {
        let mut m = mock();
        fill_large_class(&mut m.pages[0], 0xA);
        fill_large_class(&mut m.pages[1], 0xB);
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
    let disk = RamSwapDisk::new(64);
    store
        .attach_authenticated_swap(disk.clone(), b"tamper entropy", 4)
        .expect("attach authenticated tier");

    let a = store.write_page_4k(0).expect("page A");
    let b = store.write_page_4k(1).expect("page B");
    let slot_a = (a.0 & 0xFFFF_FFFF) as u32;
    let slot_b = (b.0 & 0xFFFF_FFFF) as u32;
    let saved_a = disk.snapshot_block(slot_a).expect("A written");
    let saved_b = disk.snapshot_block(slot_b).expect("B written");

    store.read_page_4k(a, 8).expect("clean A");
    store.read_page_4k(b, 9).expect("clean B");

    let errors_before = store.stats().tier2_mac_errors;

    // One flipped ciphertext bit.
    assert!(disk.poke(slot_a, 32 + 5, 0x01));
    expect_corrupt(&store, a, 10);
    disk.write_raw_block(slot_a, &saved_a);

    // One flipped metadata bit (payload length).
    assert!(disk.poke(slot_a, 24, 0x01));
    expect_corrupt(&store, a, 10);
    disk.write_raw_block(slot_a, &saved_a);

    // A moved slot id.
    assert!(disk.poke(slot_a, 8, 0x01));
    expect_corrupt(&store, a, 10);
    disk.write_raw_block(slot_a, &saved_a);

    // Replay A's valid frame into B's slot.
    disk.write_raw_block(slot_b, &saved_a);
    expect_corrupt(&store, b, 11);
    disk.write_raw_block(slot_b, &saved_b);

    // Replay an old valid frame into the same slot after a rewrite.
    store.free_swap_slot(a);
    let a2 = store.write_page_4k(0).expect("page A rewritten");
    assert_eq!((a2.0 & 0xFFFF_FFFF) as u32, slot_a);
    disk.write_raw_block(slot_a, &saved_a);
    expect_corrupt(&store, a2, 12);

    let errors_after = store.stats().tier2_mac_errors;
    assert!(
        errors_after >= errors_before + 5,
        "each forgery must count as a MAC/generation error ({errors_before} -> {errors_after})"
    );
    store.free_swap_slot(a2);
    store.free_swap_slot(b);
}

#[test]
fn high_watermark_sends_new_cold_pages_to_disk_before_zram_is_full() {
    let _lock = test_guard();
    reset_mock(128, None);
    {
        let mut m = mock();
        for i in 0..64 {
            fill_large_class(&mut m.pages[i], i as u32 + 1);
        }
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, ARENA_BYTES));
    let disk = RamSwapDisk::new(512);
    store
        .attach_authenticated_swap(disk.clone(), b"high water entropy", 5)
        .expect("attach authenticated tier");

    let mut handles = Vec::new();
    let mut disk_pages = 0usize;
    for pfn in 0..48 {
        let handle = store.write_page_4k(pfn).expect("store under pressure");
        if handle.tier() == TIER_BLOCK_SWAP {
            disk_pages += 1;
        }
        handles.push(handle);
    }
    assert!(disk_pages > 0, "pages above the watermark must go to Tier 2");
    let st = store.stats();
    assert!(st.zram_pages > 0 && st.zram_pages < handles.len());
    assert_eq!(st.tier2_used, disk_pages);
    assert_eq!(st.tier2_spills, disk_pages as u64);

    for handle in handles {
        store.free_swap_slot(handle);
    }
    let done = store.stats();
    assert_eq!(done.stored_pages, 0);
    assert_eq!(done.zram_pages, 0);
    assert_eq!(done.tier2_used, 0);
    assert!(done.zram_arenas == 0);
}

#[test]
fn status_line_reports_the_tier2_counters_and_no_device_keeps_old_errors() {
    let _lock = test_guard();
    reset_mock(8, None);
    {
        let mut m = mock();
        fill_incompressible(&mut m.pages[0], 0xCAFE);
        fill_compressible(&mut m.pages[1], 9);
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
    assert_eq!(store.write_page_4k(0), Err(PagerError::Incompressible));
    assert_eq!(store.write_page_4k(1), Err(PagerError::SwapFull));
    let st = store.stats();
    assert_eq!(st.tier2_used, 0);
    assert_eq!(st.tier2_cap, 0);
    assert_eq!(
        st.tier2_status_line(),
        b"tier2: used=0 cap=0 spills=0 faults=0 mac_errors=0 discards=0\n".to_vec()
    );

    let disk = RamSwapDisk::new(32);
    store
        .attach_authenticated_swap(disk, b"status entropy", 6)
        .expect("attach authenticated tier");
    let page = store.write_page_4k(1).expect("compressible page to Tier 2");
    assert_eq!(page.tier(), TIER_BLOCK_SWAP);
    let st = store.stats();
    assert_eq!(st.tier2_used, 1);
    assert_eq!(st.tier2_cap, 32);
    assert_eq!(st.tier2_spills, 1);
    let line = String::from_utf8(st.tier2_status_line()).expect("ASCII status");
    assert_eq!(line, "tier2: used=1 cap=32 spills=1 faults=0 mac_errors=0 discards=0\n");
    store.free_swap_slot(page);
}

#[test]
fn device_io_runs_with_no_swap_store_lock_held() {
    let _lock = test_guard();
    reset_mock(8, None);
    {
        let mut m = mock();
        fill_large_class(&mut m.pages[0], 0xFEED);
    }

    let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
    let disk = RamSwapDisk::new(32);
    let probe = Arc::new(IrqSpinLock::new("tier2_probe", LockRank::SwapStore, 0u32));
    let dev = Arc::new(ProbeDisk { inner: disk, probe: Arc::clone(&probe) });
    store
        .attach_authenticated_swap(dev, b"lock discipline entropy", 8)
        .expect("attach authenticated tier");

    let handle = store.write_page_4k(0).expect("device write");
    store.read_page_4k(handle, 4).expect("device read");
    {
        let node = LockNode::new();
        assert_eq!(*probe.lock(&node), 2, "both transfers reached the device");
    }
    store.free_swap_slot(handle);
}
