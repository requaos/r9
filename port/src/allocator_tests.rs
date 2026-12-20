//! The allocator's test module: homed at the CRATE root so
//! `port::allocator` can carry #[forbid(unsafe_code)] — the pin tests'
//! arena constructions keep their unsafe blocks.  The pin
//! tests' BODIES are byte-verbatim from the pre-redesign module (the
//! zero-behavior-change proof); the later additions pin the index/arena
//! model's tripwire / exhaustion / realloc-stress behavior.

use crate::allocator::{Block, BumpAlloc, QuickFit};
use core::alloc::Layout;

/// Regression: the > MAX_QUICK_SIZE, non-power-of-two TAIL path
/// (devmnt's ~250 KB exec staging buffer tripped it).  Pre-fix the
/// BumpAlloc arg order ran `align_offset` on the SIZE ("align is not
/// a power-of-two" panic), and free_misc's fresh-header arm panicked
/// whenever the header malloc SUCCEEDED ("allocated header block").
#[test]
fn tail_alloc_big_nonpow2_free_and_realloc() {
    let mut arena = alloc::vec![0u8; 1024 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(200_000, 1).unwrap();
    let p = qf.malloc(layout);
    assert!(!p.is_null(), "a 200 KB non-pow2 tail allocation succeeds");
    // SAFETY: p is the non-null 200 KB allocation returned above by malloc.
    unsafe { p.write_bytes(0xA5, 200_000) };
    qf.free(p, layout);
    let p2 = qf.malloc(layout);
    assert!(!p2.is_null(), "the freed tail block is reallocatable");
    // SAFETY: p2 is the non-null 200 KB allocation returned above by malloc.
    unsafe { p2.write_bytes(0x5A, 200_000) };
    qf.free(p2, layout);
    // And a same-size triple cycle (the Vec-growth realloc pattern:
    // alloc bigger, free smaller, repeat).
    let small = Layout::from_size_align(100_000, 1).unwrap();
    let big = Layout::from_size_align(300_000, 1).unwrap();
    let a = qf.malloc(small);
    assert!(!a.is_null());
    let b = qf.malloc(big);
    assert!(!b.is_null());
    qf.free(a, small);
    qf.free(b, big);
}

/// Regression (the gate wedge's root cause):
/// unlink's mid-list removal returned the removed node as the list
/// head — the misc list then held a still-allocated header (a later
/// insert cycled it, and the next first-fit walk spun forever — the
/// restart-exec wedge at the ~130 KB staging growth), and a no-match
/// walk wiped the whole list (a permanent leak).  Pin both arms by
/// POINTER identity: blocks must be recycled from the free list,
/// never tail-bumped past a wipe.  (Pointer identity is
/// preserved in the index model — the materialized pointer is the
/// arena base + the recycled block's offset.)
#[test]
fn misc_midlist_removal_preserves_the_list() {
    let mut arena = alloc::vec![0u8; 1024 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);

    // Three misc blocks (all > MAX_QUICK_SIZE so they ride misc).
    let la = Layout::from_size_align(20_000, 1).unwrap();
    let lb = Layout::from_size_align(40_000, 1).unwrap();
    let lc = Layout::from_size_align(80_000, 1).unwrap();
    let a = qf.malloc(la);
    let b = qf.malloc(lb);
    let c = qf.malloc(lc);
    assert!(!a.is_null() && !b.is_null() && !c.is_null());

    // Arm 1 — the no-match wipe.  Free big→small → the LIFO misc
    // list is [a(20 000), b(40 000), c(80 000)].  A no-fit request
    // must leave the list untouched: the follow-on allocations come
    // BACK from the same blocks (the old shape wiped the list and
    // tail-bumped fresh memory instead — a ≠ a2 pointer split).
    qf.free(c, lc);
    qf.free(b, lb);
    qf.free(a, la);
    let huge = Layout::from_size_align(900_000, 1).unwrap();
    let h = qf.malloc(huge);
    assert!(!h.is_null(), "the no-fit request bumps the tail");
    let a2 = qf.malloc(la);
    let b2 = qf.malloc(lb);
    let c2 = qf.malloc(lc);
    assert_eq!(a2, a, "no-fit preserved the list: la reuses a's block");
    assert_eq!(b2, b, "no-fit preserved the list: lb reuses b's block");
    assert_eq!(c2, c, "no-fit preserved the list: lc reuses c's block");
    qf.free(a2, la);
    qf.free(b2, lb);
    qf.free(c2, lc);

    // Arm 2 — a two-deep first-fit removal.  Re-take the three
    // blocks (they come back from the misc list — pinned by
    // pointer), then free in the order big, small, mid so the LIFO
    // list is [q(40 000), r(20 000), p(80 000)]; a 60 000 request
    // skips the head AND the middle, matching the 80 000 tail node.
    // The skipped nodes must survive (the old shape returned the
    // removed node as the head — the survivors were orphaned, and
    // the removed node's header went back on the free list while
    // still hashed: the next insert cycled it).
    let p = qf.malloc(lc);
    let q = qf.malloc(lb);
    let r = qf.malloc(la);
    assert_eq!(p, c, "the recycled 80 000 block");
    assert_eq!(q, b, "the recycled 40 000 block");
    assert_eq!(r, a, "the recycled 20 000 block");
    qf.free(p, lc); // big first
    qf.free(r, la); // small
    qf.free(q, lb); // mid last → head: [q(40 000), r(20 000), p(80 000)]
    let big = Layout::from_size_align(60_000, 1).unwrap();
    let m = qf.malloc(big);
    assert_eq!(m, p, "two-deep first-fit removal matches the 80 000 node");
    let s = qf.malloc(la);
    assert_eq!(s, q, "the skipped head survived the removal");
    let t = qf.malloc(la);
    assert_eq!(t, r, "the skipped middle node survived the removal");
}

/// The tripwire (the safe-model equivalent): a cycled
/// index chain must panic LOUDLY (never the infinite-spin wedge).
/// The cfg(test) hook splices the cycle with pure index writes; a no-fit
/// first-fit request walks the cycle into the tripwire.
#[test]
#[should_panic(expected = "allocator: free-list cycle detected")]
fn free_list_cycle_tripwire_panics_loudly() {
    let mut arena = alloc::vec![0u8; 1024 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    // Two misc blocks on the free list (a two-node chain to splice).
    let la = Layout::from_size_align(20_000, 1).unwrap();
    let lb = Layout::from_size_align(40_000, 1).unwrap();
    let a = qf.malloc(la);
    let b = qf.malloc(lb);
    assert!(!a.is_null() && !b.is_null());
    qf.free(a, la);
    qf.free(b, lb);
    qf.test_hook_cycle_misc();
    // A request that fits NEITHER free block walks the (now cycled) misc
    // list to its end — the tripwire turns the infinite spin into the
    // loud panic.
    let huge = Layout::from_size_align(900_000, 1).unwrap();
    let _ = qf.malloc(huge);
}

/// Header-table exhaustion fails LOUDLY (the named
/// panic), never wraps, never corrupts.  More frees than slots (main +
/// reserve) trip it — each free of a fresh tail block consumes a slot.
/// The header table is not fixed any more: it grows in chunks carved
/// from the tail.  What stays pinned is the loud end: a free that needs
/// a slot when no chunk has room to be carved — here the tail is spent
/// on the blocks themselves — is the named panic, never a wrap.
#[test]
#[should_panic(expected = "allocator: header table exhausted")]
fn header_table_exhaustion_panics_loudly() {
    // 4000 min-size blocks are 250 KiB of a 256 KiB arena: the 6 KiB
    // left cannot hold a chunk (256 slots × 32 B = 8 KiB).
    let mut arena = alloc::vec![0u8; 256 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(64, 64).unwrap();
    let mut ptrs = alloc::vec::Vec::new();
    for _ in 0..4000 {
        let p = qf.malloc(layout);
        assert!(!p.is_null());
        ptrs.push(p);
    }
    // The first free needs a slot, and there is nothing to carve one from.
    for p in ptrs {
        qf.free(p, layout);
    }
}

/// The table grows with what is freed of it: more blocks freed at once
/// than the old fixed table ever held (4096 + 1024 slots), each freed
/// block parked on a quick list by its header, and every one of them
/// handed back by a later allocation.  The chunks come off the same
/// tail, so the count is bounded by the arena: with room for 20 chunks
/// (5120 slots) exactly 5120 blocks can be pooled at once, and the
/// 5121st free, with the tail spent, is the loud end.
#[test]
fn the_side_table_grows_in_chunks_carved_from_the_tail() {
    // 5000 blocks × 64 B = 312.5 KiB; 20 chunks × 8 KiB = 160 KiB.
    let mut arena = alloc::vec![0u8; 600 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(64, 64).unwrap();
    let mut ptrs = alloc::vec::Vec::new();
    for i in 0..5000u32 {
        let p = qf.malloc(layout);
        assert!(!p.is_null(), "block {i}");
        // SAFETY: the live 64-byte allocation is 64-byte aligned, sufficient for u32.
        unsafe { p.cast::<u32>().write(i) };
        ptrs.push(p);
    }
    for p in &ptrs {
        qf.free(*p, layout);
    }
    // Every one comes back, with its header's address right: the tag
    // written before the free is what the block reads as afterwards only
    // if the same bytes are handed out again (the lists are LIFO, so
    // walk them in reverse).
    let mut back = alloc::vec::Vec::new();
    for i in 0..5000u32 {
        let p = qf.malloc(layout);
        assert!(!p.is_null(), "block {i} again");
        back.push(p);
    }
    let mut seen = [false; 5000];
    for p in &back {
        // SAFETY: these aligned blocks retain the initialized u32 tags across pooling.
        let i = unsafe { p.cast::<u32>().read() };
        assert!(i < 5000 && !seen[i as usize], "each pooled block once, its contents kept");
        seen[i as usize] = true;
    }
    for p in &back {
        qf.free(*p, layout);
    }
    let (live, pooled) = qf.split_census();
    assert!(live.is_empty(), "nothing is allocated: {live:?}");
    assert_eq!(pooled, alloc::vec![(64, 5000)]);
}

/// The heap is more than its first arena: a block too large for the tail
/// is served from an extent added since, frees find the extent a block
/// is in, the lists recycle across extents, and the stats cover them all.
#[test]
fn an_added_extent_serves_what_the_first_cannot_and_frees_find_it() {
    let mut first = alloc::vec![0u8; 128 * 1024];
    let start = first.as_mut_ptr();
    let len = first.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    let big = Layout::from_size_align(100 * 1024, 8).unwrap();
    let other = Layout::from_size_align(64 * 1024, 8).unwrap();
    let a = qf.malloc(big);
    assert!(!a.is_null());
    assert!(qf.malloc(other).is_null(), "64 KiB do not fit the 28 KiB left in the first extent");
    // The cursor counts the 100 KiB and the bytes skipped to align the
    // block: the arena may start unaligned (a host allocator aligns a
    // byte vector to one byte).
    let align_to_8 = |at: usize| (8 - at % 8) % 8;
    assert_eq!(qf.arena_stats(), (100 * 1024 + align_to_8(start.addr()), 128 * 1024), "the first extent alone: its cursor and its size");

    let mut second = alloc::vec![0u8; 256 * 1024];
    // SAFETY: second's Vec owns the pointer for second.len() bytes through the test.
    let block = unsafe { Block::new_from_raw_parts(second.as_mut_ptr(), second.len()) };
    assert!(qf.add_extent(block));
    assert!(qf.can_grow());
    let b = qf.malloc(other);
    let (second_start, second_len) = (second.as_mut_ptr().addr(), second.len());
    let in_second = |p: *mut u8| (second_start..second_start + second_len).contains(&p.addr());
    assert!(in_second(b), "the new extent serves what the first could not");
    // SAFETY: b is the non-null 64 KiB allocation checked in the second extent above.
    unsafe { b.write_bytes(0x5A, 64 * 1024) };
    assert_eq!(qf.arena_stats().1, 384 * 1024, "both extents");
    // What the 64 KiB block took with its alignment: the tail may start
    // unaligned (a host allocator aligns a byte vector to one byte).
    let prefix = align_to_8(second.as_ptr() as usize);
    assert_eq!(qf.tail_room(), 256 * 1024 - 64 * 1024 - prefix);

    // Frees land on the lists whatever extent the block is in, and the
    // recycled blocks are the same bytes.  The misc list is first-fit
    // from its head: the 100 KiB block, freed last, serves the first
    // 64 KiB request; the second gets the second extent's own.
    qf.free(b, other);
    qf.free(a, big);
    let a2 = qf.malloc(other);
    assert_eq!(a2, a, "the first extent's block, the head of the misc list");
    let b2 = qf.malloc(other);
    assert_eq!(b2, b, "a freed block of the second extent is handed back from it");
    // SAFETY: b2 equals b, the non-null 64 KiB block written above.
    assert!(unsafe { b2.cast::<u8>().read() } == 0x5A, "and it is the same bytes: what was written before the free is still there");
    qf.free(a2, other);
    qf.free(b2, other);

    // What cannot be an extent: nothing, more than its address space, or
    // a 65th.
    // SAFETY: second's pointer is non-null; the zero length is refused before any access.
    assert!(!qf.add_extent(unsafe { Block::new_from_raw_parts(second.as_mut_ptr(), 0) }));
    // SAFETY: second's pointer is non-null; add_extent rejects the range before any access.
    assert!(!qf.add_extent(unsafe { Block::new_from_raw_parts(second.as_mut_ptr(), crate::allocator::EXTENT_SPACE + 8) }));
    let mut more = alloc::vec![0u8; 64 * 1024];
    for _ in 0..crate::allocator::MAX_EXTENTS - 2 {
        // SAFETY: this capacity test records the same non-null base repeatedly
        // but never allocates from or dereferences the overlapping extents.
        assert!(qf.add_extent(unsafe { Block::new_from_raw_parts(more.as_mut_ptr(), more.len()) }));
    }
    assert!(!qf.can_grow());
    // SAFETY: more's Vec owns its pointer for more.len() bytes through the test.
    assert!(!qf.add_extent(unsafe { Block::new_from_raw_parts(more.as_mut_ptr(), more.len()) }));
    assert_eq!(qf.arena_stats().1, 128 * 1024 + 256 * 1024 + 62 * 64 * 1024);
}

/// A pointer in no extent is refused loudly, on either side of them.
#[test]
#[should_panic(expected = "allocator: free outside the heap")]
fn a_free_outside_every_extent_is_a_loud_panic() {
    let mut arena = alloc::vec![0u8; 64 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(64, 64).unwrap();
    let mut elsewhere = alloc::vec![0u8; 4096];
    // SAFETY: the offset stays inside elsewhere's 4096-byte Vec; free only compares the address.
    qf.free(unsafe { elsewhere.as_mut_ptr().add(64) }, layout);
}

/// The side-table model's stress proof: the Vec-doubling
/// growth pattern from the staging-buffer regression — repeated
/// grow-by-realloc with content preservation (the copy-then-free order)
/// plus interleaved free/realloc churn across the quick/misc boundary.
#[test]
fn realloc_growth_stress_preserves_contents() {
    let mut arena = alloc::vec![0u8; 1024 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);

    // Vec-doubling: 64 → 128 → … → 64 KiB, doubling via realloc, with
    // the written pattern verified after every growth (the copy must
    // precede the free or the source bytes die).  The fill byte
    // alternates between iterations (0x5A / 0xA5).
    let mut layout = Layout::from_size_align(64, 64).unwrap();
    let mut p = qf.malloc(layout);
    assert!(!p.is_null());
    let mut n = 64usize;
    let mut fill = 0x5Au8;
    // SAFETY: p is the non-null 64-byte allocation above and n is 64.
    unsafe { p.write_bytes(fill, n) };
    while n < 65536 {
        let new_layout = Layout::from_size_align(n * 2, 64).unwrap();
        // SAFETY: p is the live allocation for layout and n * 2 is the grown size.
        let np = unsafe { qf.realloc(p, layout, n * 2) };
        assert!(!np.is_null(), "realloc to {} succeeds", n * 2);
        // The first n bytes survived the copy-then-free.
        // SAFETY: np is the non-null n * 2 allocation; reading n and writing n * 2 stay in bounds.
        unsafe {
            for i in 0..n {
                assert_eq!(np.add(i).read(), fill, "byte {} survived realloc to {}", i, n * 2);
            }
            fill = if fill == 0x5A { 0xA5 } else { 0x5A };
            np.write_bytes(fill, n * 2);
        }
        p = np;
        layout = new_layout;
        n *= 2;
    }
    qf.free(p, layout);

    // Interleaved churn across the quick/misc boundary (the
    // staging-buffer sizes): alloc bigger, free smaller, repeat.
    let small = Layout::from_size_align(100_000, 1).unwrap();
    let big = Layout::from_size_align(300_000, 1).unwrap();
    for _ in 0..8 {
        let a = qf.malloc(small);
        assert!(!a.is_null());
        let b = qf.malloc(big);
        assert!(!b.is_null());
        qf.free(a, small);
        qf.free(b, big);
    }
}

/// Sustained fork+exec-style
/// allocation ladders — a Vec<Record>'s doubling rungs plus per-page
/// read temps, all freed by iteration end — must reach a steady pool,
/// not strand one rung per class per iteration.  The kernel gate
/// measured ~4 parked blocks per exec cycle (live=0) until the header
/// side table exhausted; this is the host repro of that shape.
#[test]
fn churn_ladder_reaches_steady_pool() {
    let mut arena = alloc::vec![0u8; 1024 * 1024];
    let start = arena.as_mut_ptr();
    let len = arena.len();
    // SAFETY: arena's Vec owns start..start+len and is not moved or resized in this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(start, len) });
    let mut qf = QuickFit::new(tail);

    let rung = |n: usize| Layout::from_size_align(n * 40, 8).unwrap();
    let read_temp = Layout::from_size_align(4096, 1).unwrap();
    let mut final_cap = rung(4);
    let run_one_cycle = |qf: &mut QuickFit, final_cap: &mut Layout| {
        // The Vec-growth ladder: alloc the next rung, free the previous.
        let mut cur = qf.malloc(*final_cap);
        assert!(!cur.is_null());
        for &records in &[8usize, 16, 32, 64, 128] {
            let next = qf.malloc(rung(records));
            assert!(!next.is_null());
            qf.free(cur, *final_cap);
            cur = next;
            *final_cap = rung(records);
        }
        // Per-page read temps (blocksize read, freed each page).
        for _ in 0..6 {
            let t = qf.malloc(read_temp);
            assert!(!t.is_null());
            qf.free(t, read_temp);
        }
        // Cycle end: the final buffer dies.
        qf.free(cur, *final_cap);
    };

    // Warm 5 cycles, snapshot the census; 50 more; the pooled classes
    // must NOT keep climbing (live must be zero throughout).
    for _ in 0..5 {
        run_one_cycle(&mut qf, &mut final_cap);
    }
    let (live_a, pooled_a) = qf.split_census();
    let pooled_bytes_a: usize = pooled_a.iter().map(|&(s, n)| s * n).sum();
    assert!(live_a.is_empty(), "all cycle allocations are freed: live={live_a:?}");
    for _ in 0..50 {
        run_one_cycle(&mut qf, &mut final_cap);
    }
    let (live_b, pooled_b) = qf.split_census();
    let pooled_bytes_b: usize = pooled_b.iter().map(|&(s, n)| s * n).sum();
    assert!(live_b.is_empty(), "live must stay zero: {live_b:?}");
    assert!(
        pooled_bytes_b <= pooled_bytes_a + 4096,
        "the pool must reach steady state, not strand rungs per cycle: {pooled_bytes_a} -> {pooled_bytes_b} ({pooled_b:?})"
    );
}

static SUPPLIER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ClearSupplierOnDrop;
impl Drop for ClearSupplierOnDrop {
    fn drop(&mut self) {
        crate::globalalloc::GlobalQuickAlloc::clear_extent_supplier();
    }
}

#[test]
fn global_quick_alloc_shrink_realloc_via_extent_does_not_overrun_new_block() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static EXTENT_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
    static EXTENT_LEN: AtomicUsize = AtomicUsize::new(0);
    fn supply_extent(_bytes: usize) -> Option<Block> {
        let ptr = EXTENT_PTR.swap(core::ptr::null_mut(), Ordering::SeqCst);
        let len = EXTENT_LEN.load(Ordering::SeqCst);
        if ptr.is_null() {
            return None;
        }
        // SAFETY: test owns the static Vec slice handed out at most once here.
        Some(unsafe { Block::new_from_raw_parts(ptr, len) })
    }

    // First arena has room ONLY for one 20_000-byte misc block (aligned to 64),
    // leaving 0 bytes in the tail so shrinking to 64 bytes via QuickFit::realloc
    // fails in the first extent and falls back to GlobalQuickAlloc::allocate.
    let mut first = alloc::vec![0u8; 20_096];
    let mut second = alloc::vec![0xCCu8; 64 * 1024];
    EXTENT_LEN.store(second.len(), Ordering::SeqCst);
    EXTENT_PTR.store(second.as_mut_ptr(), Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(supply_extent);

    // SAFETY: first lives across qf and gqa for the duration of this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);

    let big = Layout::from_size_align(20_000, 64).unwrap();
    // SAFETY: big is a valid non-zero layout.
    let p = unsafe { gqa.alloc(big) };
    assert!(!p.is_null());
    // SAFETY: p is 20_000 live bytes.
    unsafe { p.write_bytes(0x5A, 20_000) };

    // Shrink 20_000 -> 64 when first extent has < 64 bytes left: triggers extent
    // fallback.  Must copy ONLY 64 bytes; even after quick.free carves one 8 KiB
    // header chunk from `second`, bytes 9_000..20_000 must stay 0xCC (never 0x5A).
    // SAFETY: p was allocated with big from gqa; 64 is a valid new_size.
    let shrunk = unsafe { gqa.realloc(p, big, 64) };
    assert!(!shrunk.is_null());
    let off = shrunk.addr() - second.as_ptr().addr();
    assert_eq!(&second[off..off + 64], &[0x5Au8; 64]);
    assert!(
        second[off + 9_000..off + 20_000].iter().all(|&b| b == 0xCC),
        "shrink realloc overwrote memory past the 64-byte destination allocation"
    );
}

#[test]
fn realloc_and_bump_alloc_reject_size_and_alignment_overflow_without_panic() {
    let mut arena = alloc::vec![0u8; 32 * 1024];
    // SAFETY: arena owns start..start+len for this test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(arena.as_mut_ptr(), arena.len()) });
    assert!(tail.try_alloc(usize::MAX, 64).is_none());
    assert!(tail.try_alloc(64, 0).is_none());
    assert!(tail.try_alloc(64, 3).is_none());

    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(64, 64).unwrap();
    let p = qf.malloc(layout);
    assert!(!p.is_null());
    // SAFETY: p is live with layout; overflowing new_size must return null without panicking.
    let bad = unsafe { qf.realloc(p, layout, usize::MAX) };
    assert!(bad.is_null());
    qf.free(p, layout);
}

/// Regression: mass `dealloc` when the tail has < CHUNK_BYTES must grow a new
/// extent via the supplier instead of panicking with "header table exhausted".
#[test]
fn dealloc_storm_grows_heap_instead_of_exhausting_header_table() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static EXTENT_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
    static EXTENT_LEN: AtomicUsize = AtomicUsize::new(0);
    fn supply_extent(_bytes: usize) -> Option<Block> {
        let ptr = EXTENT_PTR.swap(core::ptr::null_mut(), Ordering::SeqCst);
        let len = EXTENT_LEN.load(Ordering::SeqCst);
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `second` lives through the whole test and is handed out once.
        Some(unsafe { Block::new_from_raw_parts(ptr, len) })
    }

    // Fill the first 256 KiB arena with 4000 x 64 B blocks (leaving 6 KiB < 8 KiB chunk)
    // before installing the supplier, then free all 4000 blocks via GlobalQuickAlloc.
    let mut first = alloc::vec![0u8; 256 * 1024];
    let mut second = alloc::vec![0u8; 256 * 1024];
    // SAFETY: `first` lives across `qf` and `gqa`.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let layout = Layout::from_size_align(64, 64).unwrap();
    let mut ptrs = alloc::vec::Vec::with_capacity(4000);
    for _ in 0..4000 {
        let p = qf.malloc(layout);
        assert!(!p.is_null());
        ptrs.push(p);
    }
    assert!(qf.tail_room() < crate::allocator::CHUNK_BYTES);

    EXTENT_LEN.store(second.len(), Ordering::SeqCst);
    EXTENT_PTR.store(second.as_mut_ptr(), Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(supply_extent);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);

    for p in ptrs {
        // SAFETY: each `p` is a live 64-byte allocation from `qf`.
        unsafe { gqa.dealloc(p, layout) };
    }
    let (live, pooled) = gqa.split_census();
    assert!(live.is_empty());
    assert_eq!(pooled, alloc::vec![(64, 4000)]);
}

/// Regression: `alloc_tail -> free_prefix` must never panic inside `malloc` when
/// the tail has < CHUNK_BYTES remaining to carve a header chunk.
#[test]
fn alloc_tail_prefix_salvage_does_not_panic_when_tail_full() {
    let mut arena = alloc::vec![0u8; 64 * 1024];
    // SAFETY: `arena` lives through the whole test.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(arena.as_mut_ptr(), arena.len()) });
    let mut qf = QuickFit::new(tail);
    let small = Layout::from_size_align(64, 64).unwrap();
    let p0 = qf.malloc(small);
    assert!(!p0.is_null());
    // Consume most of the arena, then request a 16 KiB aligned block whose
    // alignment prefix is non-empty and whose tail remainder is < 8 KiB.
    let big_align = Layout::from_size_align(16 * 1024, 16 * 1024).unwrap();
    while !qf.malloc(big_align).is_null() {}
    // Requesting a misaligned tail allocation near EOF must either succeed or return null, never panic.
    let p = qf.malloc(Layout::from_size_align(4096, 4096).unwrap());
    if !p.is_null() {
        assert!(!p.is_null());
    }
}

/// Regression: `GlobalQuickAlloc::alloc` must grow before draining the final
/// 128 KiB tail reserve so `palloc` bookkeeping and concurrent `dealloc` never starve.
#[test]
fn alloc_protects_reserve_tail_before_growing() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static EXTENT_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
    static EXTENT_LEN: AtomicUsize = AtomicUsize::new(0);
    static SUPPLY_CALLS: AtomicUsize = AtomicUsize::new(0);
    fn supply_extent(_bytes: usize) -> Option<Block> {
        SUPPLY_CALLS.fetch_add(1, Ordering::SeqCst);
        let ptr = EXTENT_PTR.swap(core::ptr::null_mut(), Ordering::SeqCst);
        let len = EXTENT_LEN.load(Ordering::SeqCst);
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `second` lives through the whole test and is handed out once.
        Some(unsafe { Block::new_from_raw_parts(ptr, len) })
    }

    let mut first = alloc::vec![0u8; 2 * 1024 * 1024];
    let mut second = alloc::vec![0u8; 3 * 1024 * 1024];
    SUPPLY_CALLS.store(0, Ordering::SeqCst);
    EXTENT_LEN.store(second.len(), Ordering::SeqCst);
    EXTENT_PTR.store(second.as_mut_ptr(), Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(supply_extent);

    // SAFETY: `first` lives across `qf` and `gqa`.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);

    // A single 1.95 MiB allocation would leave < 128 KiB in the 2 MiB first extent;
    // the reserve floor forces growth first so `first` keeps its reserve untouched.
    let layout = Layout::from_size_align(1950 * 1024, 64).unwrap();
    // SAFETY: valid non-zero layout.
    let p = unsafe { gqa.alloc(layout) };
    assert!(!p.is_null());
    assert_eq!(SUPPLY_CALLS.load(Ordering::SeqCst), 1);
    let second_start = second.as_ptr().addr();
    assert!((second_start..second_start + second.len()).contains(&p.addr()));
}

/// Regression: `GlobalQuickAlloc::realloc` when fast `malloc` leaves < CHUNK_BYTES
/// must grow before freeing the old block instead of panicking inside `realloc`.
#[test]
fn realloc_when_tail_cannot_carve_chunk_grows_before_freeing() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static EXTENT_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
    static EXTENT_LEN: AtomicUsize = AtomicUsize::new(0);
    fn supply_extent(_bytes: usize) -> Option<Block> {
        let ptr = EXTENT_PTR.swap(core::ptr::null_mut(), Ordering::SeqCst);
        let len = EXTENT_LEN.load(Ordering::SeqCst);
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `second` lives through the whole test and is handed out once.
        Some(unsafe { Block::new_from_raw_parts(ptr, len) })
    }

    let mut first = alloc::vec![0u8; 64 * 1024];
    let mut second = alloc::vec![0u8; 64 * 1024];
    // SAFETY: `first` lives across `qf` and `gqa`.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let old_layout = Layout::from_size_align(24 * 1024, 64).unwrap();
    let old = qf.malloc(old_layout);
    assert!(!old.is_null());
    // SAFETY: `old` is 24 KiB live.
    unsafe { old.write_bytes(0x3C, 24 * 1024) };

    EXTENT_LEN.store(second.len(), Ordering::SeqCst);
    EXTENT_PTR.store(second.as_mut_ptr(), Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(supply_extent);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);

    // Growing 24 KiB -> 36 KiB fits in the remaining ~40 KiB of `first`, leaving
    // ~4 KiB (< 8 KiB chunk). Freeing `old` must grow `second` rather than panic.
    // SAFETY: `old` is live for `old_layout`.
    let grown = unsafe { gqa.realloc(old, old_layout, 36 * 1024) };
    assert!(!grown.is_null());
    // SAFETY: `grown` has the first 24 KiB copied from `old`.
    let copied = unsafe { core::slice::from_raw_parts(grown, 24 * 1024) };
    assert!(copied.iter().all(|&b| b == 0x3C));
}

/// Regression: physical fragmentation below EXTENT_BYTES falls back to smaller
/// extents down to MIN_FALLBACK_EXTENT_BYTES (2 MiB).
#[test]
fn grow_falls_back_to_smaller_extent_on_fragmentation() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static EXTENT_PTR: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
    static EXTENT_LEN: AtomicUsize = AtomicUsize::new(0);
    static ACCEPTED_REQ: AtomicUsize = AtomicUsize::new(0);
    fn supply_small_only(bytes: usize) -> Option<Block> {
        if bytes > 4 * 1024 * 1024 {
            return None;
        }
        let ptr = EXTENT_PTR.swap(core::ptr::null_mut(), Ordering::SeqCst);
        let len = EXTENT_LEN.load(Ordering::SeqCst);
        if ptr.is_null() {
            return None;
        }
        ACCEPTED_REQ.store(bytes, Ordering::SeqCst);
        // SAFETY: `second` lives through the whole test and is handed out once.
        Some(unsafe { Block::new_from_raw_parts(ptr, len) })
    }

    let mut first = alloc::vec![0u8; 64 * 1024];
    let mut second = alloc::vec![0u8; 256 * 1024];
    ACCEPTED_REQ.store(0, Ordering::SeqCst);
    EXTENT_LEN.store(second.len(), Ordering::SeqCst);
    EXTENT_PTR.store(second.as_mut_ptr(), Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(supply_small_only);

    // SAFETY: `first` lives across `qf` and `gqa`.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);

    let layout = Layout::from_size_align(128 * 1024, 64).unwrap();
    // SAFETY: valid layout.
    let p = unsafe { gqa.alloc(layout) };
    assert!(!p.is_null());
    assert_eq!(ACCEPTED_REQ.load(Ordering::SeqCst), 4 * 1024 * 1024);
}

/// Regression (SMP-2): two CPUs racing across a tail boundary with a slow extent
/// supplier must serialize growth (no duplicate abandoned extents) and never
/// panic on concurrent `dealloc` header-chunk carving.
#[test]
fn smp_concurrent_growth_serializes_extents_and_prevents_dealloc_exhaustion() {
    use crate::globalalloc::GlobalQuickAlloc;
    use alloc::alloc::GlobalAlloc;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    let _lock = SUPPLIER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clear = ClearSupplierOnDrop;

    static POOL: Mutex<alloc::vec::Vec<(usize, usize)>> = Mutex::new(alloc::vec::Vec::new());
    static GRANTED: AtomicUsize = AtomicUsize::new(0);
    fn slow_supply(_bytes: usize) -> Option<Block> {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (addr, len) = POOL.lock().unwrap().pop()?;
        GRANTED.fetch_add(1, Ordering::SeqCst);
        // SAFETY: backing Vecs in `extents` stay alive until both threads join.
        Some(unsafe { Block::new_from_raw_parts(addr as *mut u8, len) })
    }

    let mut first = alloc::vec![0u8; 2 * 1024 * 1024];
    let mut extents: alloc::vec::Vec<alloc::vec::Vec<u8>> =
        (0..6).map(|_| alloc::vec![0u8; 2 * 1024 * 1024]).collect();
    {
        let mut pool = POOL.lock().unwrap();
        pool.clear();
        for ext in &mut extents {
            pool.push((ext.as_mut_ptr().addr(), ext.len()));
        }
    }
    GRANTED.store(0, Ordering::SeqCst);
    GlobalQuickAlloc::set_extent_supplier(slow_supply);

    // SAFETY: `first` lives until after both worker threads join.
    let tail = BumpAlloc::new(unsafe { Block::new_from_raw_parts(first.as_mut_ptr(), first.len()) });
    let mut qf = QuickFit::new(tail);
    let gqa = GlobalQuickAlloc::new(&raw mut qf);
    let gqa_addr = (&raw const gqa).addr();
    let barrier = Arc::new(Barrier::new(2));

    let spawn_worker = |cpu: usize, barrier: Arc<Barrier>| {
        std::thread::spawn(move || {
            crate::smp::test_hooks::set_cpu_id(cpu);
            // SAFETY: `gqa` outlives both worker threads (joined before return).
            let gqa = unsafe { &*(gqa_addr as *const GlobalQuickAlloc) };
            let small = Layout::from_size_align(64, 64).unwrap();
            let med = Layout::from_size_align(16 * 1024, 16 * 1024).unwrap();
            barrier.wait();
            let mut held = alloc::vec::Vec::new();
            for _ in 0..80 {
                // SAFETY: valid layouts.
                let m = unsafe { gqa.alloc(med) };
                assert!(!m.is_null());
                held.push((m, med));
                for _ in 0..32 {
                    // SAFETY: valid layout.
                    let s = unsafe { gqa.alloc(small) };
                    assert!(!s.is_null());
                    held.push((s, small));
                }
            }
            for (p, l) in held {
                // SAFETY: every `(p, l)` was allocated from `gqa`.
                unsafe { gqa.dealloc(p, l) };
            }
        })
    };

    let t0 = spawn_worker(50, Arc::clone(&barrier));
    let t1 = spawn_worker(51, barrier);
    t0.join().expect("cpu 50 worker");
    t1.join().expect("cpu 51 worker");

    // Total allocated payload is ~3 MiB across two 2 MiB extents (2 MiB initial + 1-2 grown),
    // never 6 extents from unsynchronized duplicate growth.
    let granted = GRANTED.load(Ordering::SeqCst);
    assert!(
        (1..=3).contains(&granted),
        "expected serialized growth (1..=3 extents), got {granted}"
    );
    let (live, _) = gqa.split_census();
    assert!(live.is_empty(), "all blocks freed: live={live:?}");
    POOL.lock().unwrap().clear();
}
