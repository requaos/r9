//! sharedseg — a shared segment as one object with one page map (plan
//! 09-05b; the context's D-16 to D-18).  x86_64's `sharedseg.rs` is the
//! same design; what differs here is the leaves: a page goes into the
//! ACTIVE user table (`map_active_user`), a new frame is zeroed through
//! the kernel's alias before the map can name it, and another holder's
//! leaf is cleared as the evictor clears one (`map_to` an empty entry
//! under `PROC_TABLE`, a shootdown after).
//!
//! A `shared` segment attached by `segattach` is a slot in
//! [`SHARED_SEGMENTS`] holding its page map: a [`ProcLog`] from a page's
//! offset in the segment to its frame, frame-backed, as a process's
//! mapping log is.  Every process that holds the segment — the attacher
//! and the children of its forks — maps its pages at the same addresses
//! and finds the same frame at each, whichever holder touched the page
//! first.  Until this plan the fork materialised every page of a shared
//! segment; now a fork costs the pages resident in the parent, and a page
//! appears when it is touched.
//!
//! *The references.*  A shared segment's frame is counted in
//! [`SHARED_PAGES`](crate::proc::SHARED_PAGES): the segment holds one
//! reference a page and each mapping one.  Every count is taken or given
//! under that table's lock, each with a look at the page map:
//!
//! - the first touch of a page takes a frame, zeroes it, counts it for
//!   the segment and for its own mapping BEFORE the map can name it, and
//!   places the record lock-free ([`ProcLog::get_or_insert`]); a touch
//!   that finds the page there takes its mapping's reference only while
//!   the map still names the frame it saw;
//! - `segfree` takes each record of its span out and gives the segment's
//!   reference back in one section, so no later touch can take a
//!   reference on a frame the free is about to give;
//! - a touch whose mapping lands after a `segfree` passed under it finds
//!   the record gone at one re-check after its own record is published,
//!   undoes the mapping, and touches the page again (D-16).
//!
//! *Who frees.*  `segfree` clears every holder's leaf under `PROC_TABLE`,
//! the evictor's way, and one shootdown follows; then the mappings'
//! references go, and the frame with the last of them.  A holder that
//! detaches, execs or exits gives its mappings' references and its
//! handle back; the last handle's release scans the process table under
//! `PROC_TABLE`, finds no holder, and drains the map.
//!
//! aarch64 has no host page tables, so the leaf paths are the gates' to
//! prove (the aarch64 leg is plan 09-14's, D-13); what the host tests
//! cover is the slots, the release and the map's own bookkeeping.

use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(test)]
use core::cell::Cell;

use port::attach::SharedId;
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PAGE_SIZE_4K, PhysAddr};
use port::proclog::{ProcLog, Record};
use port::smp::LockRank;

use crate::fault::{map_active_user, map_kernel_alias, record_mapping};
use crate::maplog::{ArchFrames, Procs};
use crate::pagealloc;
use crate::proc::{PROC_TABLE, SHARED_PAGES, Proc, SegKind, unmap_user};
use crate::vm::{Entry, PageSize, PhysPageAllocator, RootPageTableType, VmTraitImpl};

/// One page of a shared segment: its offset from the segment's base and
/// its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRecord {
    pub offset: usize,
    pub frame: u64,
}

impl Record for PageRecord {
    fn page(&self) -> usize {
        self.offset
    }

    fn words(&self) -> [u64; 2] {
        [(self.offset >> 12) as u64, self.frame]
    }

    fn from_words(key: u64, word: u64) -> Self {
        PageRecord { offset: (key << 12) as usize, frame: word }
    }
}

/// A shared segment's page map.
pub type PageMap = ProcLog<PageRecord, ArchFrames, Procs>;

/// One shared segment: its generation in its slot and its page map.
pub struct SharedSegment {
    generation: u32,
    pages: PageMap,
}

/// A slot in the table: the generation rises each time the slot is taken,
/// so a handle left from an earlier segment names nothing.
struct Slot {
    generation: u32,
    segment: Option<Box<SharedSegment>>,
}

// Test seam, per thread: armed, the next mapping's re-check meets a
// `segfree` that passed under it — the page's record is taken out of the
// map before the check, as the free's first section does.  One shot.
#[cfg(test)]
thread_local! {
    static A_FREE_PASSES_UNDER: Cell<bool> = const { Cell::new(false) };
}

/// The shared segments, by slot.  `VmShared`: taken briefly in a fault and
/// a syscall, with nothing else held and nothing taken under it (D-26).
static SHARED_SEGMENTS: IrqSpinLock<Vec<Slot>> =
    IrqSpinLock::new("segshared", LockRank::VmShared, Vec::new());

/// Take a slot for a new shared segment; the handle the attached segment
/// carries.  No frame is taken: the first page builds the map's table.
pub(crate) fn attach() -> Result<SharedId, &'static str> {
    // Built before the lock: no allocation under it.
    let mut segment = Box::new(SharedSegment { generation: 0, pages: ProcLog::new() });
    let node = LockNode::new();
    let mut slots = SHARED_SEGMENTS.lock(&node);
    let at = slots.iter().position(|slot| slot.segment.is_none()).unwrap_or(slots.len());
    if at >= usize::from(u16::MAX) {
        return Err("segattach: virtual memory exhausted");
    }
    if at == slots.len() {
        slots.push(Slot { generation: 0, segment: None });
    }
    let slot = &mut slots[at];
    slot.generation = slot.generation.wrapping_add(1);
    segment.generation = slot.generation;
    slot.segment = Some(segment);
    Ok(SharedId { slot: at as u16, generation: slot.generation })
}

/// The segment a handle names, for as long as the caller holds the handle.
pub(crate) fn segment(id: SharedId) -> Option<&'static SharedSegment> {
    let node = LockNode::new();
    let slots = SHARED_SEGMENTS.lock(&node);
    let found = slots
        .get(usize::from(id.slot))?
        .segment
        .as_deref()
        .filter(|segment| segment.generation == id.generation)?;
    let pointer = found as *const SharedSegment;
    // SAFETY: the box stands until `release` takes it, and only when the
    // scan finds no holder of the handle; the caller holds the handle (a
    // fault, a segfree, a detach).  While it stands nothing moves it: the
    // table holds the box by pointer.
    Some(unsafe { &*pointer })
}

/// Whether a process's attached list carries the handle.
fn carries(proc: &Proc, id: SharedId) -> bool {
    proc.segments.as_ref().is_some_and(|segments| segments.attached.iter().any(|seg| seg.segment == Some(id)))
}

/// Give one reference back under the count's lock; whether the frame is
/// nobody's now, and so went back to the allocator.
fn give(frame: u64) -> bool {
    let node = LockNode::new();
    if SHARED_PAGES.lock(&node).release(frame) {
        let _ = pagealloc::deallocate_physpage(PhysAddr::new(frame));
        return true;
    }
    false
}

/// Release a handle: with no holder left, the segment goes — its frames,
/// then its map's — and says so, in the exit sweep's style.  The caller
/// has taken the handle off its own list first.
pub(crate) fn release(id: SharedId) {
    {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        // A holder in flight has a parent in the table: a fork publishes
        // its child under this lock.  So once a scan finds no holder, none
        // can appear, and the take below needs no lock held over it.
        if table.procs.iter().flatten().any(|proc| carries(proc, id)) {
            return;
        }
    }
    // Not under PROC_TABLE: a lock is never taken under one of a higher
    // rank (D-26), and the scan above made this safe without it.
    let node = LockNode::new();
    let taken = SHARED_SEGMENTS
        .lock(&node)
        .get_mut(usize::from(id.slot))
        .filter(|slot| slot.generation == id.generation)
        .and_then(|slot| slot.segment.take());
    let Some(segment) = taken else { return };
    let generation = segment.generation;
    let mut pages = 0;
    let mut back = 0;
    segment.pages.for_each(|record| {
        pages += 1;
        if give(record.frame) {
            back += 1;
        }
    });
    drop(segment);
    crate::swap_arch::destroy_shared_seg(id);
    port::println!("shared segment {}.{generation}: released, pages {pages}, frames back {back}", id.slot);
}

/// Collect live `SharedId`s into `out` without allocating (used by pager Pass A).
pub(crate) fn collect_live_ids(out: &mut [Option<SharedId>]) -> usize {
    let node = LockNode::new();
    let table = SHARED_SEGMENTS.lock(&node);
    let mut n = 0usize;
    for (idx, slot) in table.iter().enumerate() {
        if n >= out.len() {
            break;
        }
        if slot.segment.is_some() {
            out[n] = Some(SharedId { slot: idx as u16, generation: slot.generation });
            n += 1;
        }
    }
    n
}

/// Run `f` with the live `SharedSegment`'s `PageMap` while holding
/// `SHARED_SEGMENTS(30)` so `f` may safely acquire `PROC_TABLE(50) -> PageOut(57)`
/// in ascending rank order without the segment disappearing underneath it.
pub(crate) fn with_segment_for_pass_a<R>(id: SharedId, f: impl FnOnce(&PageMap) -> R) -> Option<R> {
    let node = LockNode::new();
    let table = SHARED_SEGMENTS.lock(&node);
    let seg = table
        .get(usize::from(id.slot))
        .filter(|slot| slot.generation == id.generation)
        .and_then(|slot| slot.segment.as_deref())?;
    Some(f(&seg.pages))
}

/// Base virtual address where `proc` attaches shared segment `id`, if any.
pub(crate) fn attached_base(proc: &Proc, id: SharedId) -> Option<usize> {
    proc.segments
        .as_ref()?
        .attached
        .iter()
        .find(|seg| seg.segment == Some(id))
        .map(|seg| seg.base)
}

/// Publish a frame restored from swap into `SharedSegment` `id` at `page` and
/// map it into `proc` at `va` (plan 17-02 page-in).
pub(crate) fn install_restored_page(
    proc: &mut Proc,
    va: usize,
    kind: SegKind,
    id: SharedId,
    page: usize,
    frame: PhysAddr,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame.addr(), 2);
    }
    match segment.pages.get_or_insert(PageRecord { offset: page, frame: frame.addr() }) {
        Ok(found) if found.frame == frame.addr() => match settle(proc, segment, va, page, frame.addr(), kind) {
            Ok(Settled::Mapped) | Ok(Settled::Again) => Ok(()),
            Err(reason) => {
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                let ours = segment.pages.get(page) == Some(found) && segment.pages.remove(page).is_some();
                if ours {
                    counts.release(frame.addr());
                }
                let last = counts.release(frame.addr());
                drop(counts);
                if last {
                    let _ = pagealloc::deallocate_physpage(frame);
                }
                Err(reason)
            }
        },
        Ok(found) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            let still = segment.pages.get(page) == Some(found);
            if still {
                counts.share(found.frame);
            }
            counts.release(frame.addr());
            let _ = counts.release(frame.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physpage(frame);
            if still {
                let _ = settle(proc, segment, va, page, found.frame, kind)?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame.addr());
            let _ = counts.release(frame.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physpage(frame);
            Err(reason)
        }
    }
}

/// What a touch's mapping came to.
#[derive(PartialEq, Eq)]
enum Settled {
    /// The leaf is in and the record published, the page still the
    /// segment's.
    Mapped,
    /// A `segfree` passed under the mapping: it is undone, and the page is
    /// touched again.
    Again,
}

/// The page's first touch by this process, through the segment's map.
/// `offset` is the page's in the segment; `va` its address in this one.
pub(crate) fn first_touch(proc: &mut Proc, va: usize, kind: SegKind, id: SharedId, offset: usize) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    let page = offset & !(PAGE_SIZE_4K - 1);
    loop {
        // A page another holder touched is in the map: this mapping's
        // reference is taken only while the map still names the frame.
        if let Some(found) = segment.pages.get(page) {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            let still = segment.pages.get(page) == Some(found);
            if still {
                counts.share(found.frame);
            }
            drop(counts);
            // Not still: a segfree passed, and the next round allocates anew.
            if still && settle(proc, segment, va, page, found.frame, kind)? == Settled::Mapped {
                return Ok(());
            }
            continue;
        }
        if crate::swap_arch::try_page_in_shared(proc, va, kind, id, page)? {
            return Ok(());
        }
        if segment.pages.get(page).is_some() {
            continue;
        }
        let frame = crate::swap_arch::alloc_phys_page_for_fault(proc, va)?;
        // Zero before the map can name it: every holder finds a zero page.
        // SAFETY: the alias is one page of a frame this touch holds alone.
        unsafe { core::slice::from_raw_parts_mut(map_kernel_alias(frame)?, PAGE_SIZE_4K).fill(0) };
        {
            let node = LockNode::new();
            // The segment's reference and this mapping's, before the map
            // can name the frame.
            SHARED_PAGES.lock(&node).share_new(frame.addr(), 2);
        }
        let placed = segment.pages.get_or_insert(PageRecord { offset: page, frame: frame.addr() });
        match placed {
            Ok(found) if found.frame == frame.addr() => {
                // This touch's frame, published now.
                match settle(proc, segment, va, page, frame.addr(), kind) {
                    Ok(Settled::Mapped) => return Ok(()),
                    // The free passed and gave the segment's reference; the
                    // undo gave this mapping's.  The page is touched again.
                    Ok(Settled::Again) => continue,
                    Err(reason) => {
                        // Nothing maps the frame: the record comes out if
                        // it is still this one's, and the references go.
                        let node = LockNode::new();
                        let mut counts = SHARED_PAGES.lock(&node);
                        let ours = segment.pages.get(page) == Some(found) && segment.pages.remove(page).is_some();
                        if ours {
                            counts.release(frame.addr());
                        }
                        let last = counts.release(frame.addr());
                        drop(counts);
                        if last {
                            let _ = pagealloc::deallocate_physpage(frame);
                        }
                        return Err(reason);
                    }
                }
            }
            Ok(found) => {
                // Another holder's frame went in first: this one's two
                // references go and the frame back, and this mapping takes
                // a reference on that one — only while the map still names it.
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                let still = segment.pages.get(page) == Some(found);
                if still {
                    counts.share(found.frame);
                }
                counts.release(frame.addr());
                let last = counts.release(frame.addr());
                drop(counts);
                debug_assert!(last, "a frame the map never named has this touch's two references only");
                let _ = pagealloc::deallocate_physpage(frame);
                if !still {
                    continue;
                }
                if settle(proc, segment, va, page, found.frame, kind)? == Settled::Mapped {
                    return Ok(());
                }
            }
            Err(reason) => {
                // The map could not take the record: the frame is nobody's.
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                counts.release(frame.addr());
                let last = counts.release(frame.addr());
                drop(counts);
                debug_assert!(last);
                let _ = pagealloc::deallocate_physpage(frame);
                return Err(reason);
            }
        }
    }
}

/// Map `frame` at `va` with the kind's leaf, publish the record, and then
/// the re-check: a `segfree` may have passed under the mapping.  The
/// record still in the map, the mapping stands; gone, the mapping is
/// undone with its reference and the touch starts again.
fn settle(
    proc: &mut Proc,
    segment: &SharedSegment,
    va: usize,
    page: usize,
    frame: u64,
    kind: SegKind,
) -> Result<Settled, &'static str> {
    let pa = PhysAddr::new(frame);
    map_active_user(va, kind.entry().with_phys_addr(pa))?;
    if let Err(reason) = record_mapping(proc, va, pa, kind) {
        unmap_user(proc.root_table, va);
        return Err(reason);
    }
    #[cfg(test)]
    if A_FREE_PASSES_UNDER.with(|armed| armed.replace(false)) {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        if segment.pages.get(page).is_some_and(|found| found.frame == frame) && segment.pages.remove(page).is_some() {
            counts.release(frame);
        }
    }
    if segment.pages.get(page).is_some_and(|found| found.frame == frame) {
        return Ok(Settled::Mapped);
    }
    // The free passed: this mapping goes, with its reference.
    unmap_user(proc.root_table, va);
    proc.mapping_log.remove(va);
    give(frame);
    Ok(Settled::Again)
}

/// `segfree` on a shared segment: the span is freed for every holder.
/// The map's records in the span come out with the segment's references,
/// then every holder's leaf and record go under `PROC_TABLE`, one
/// shootdown follows, and then the mappings' references.  How many
/// holders' mappings went.
pub(crate) fn free_span(id: SharedId, base: usize, start: usize, end: usize) -> Result<usize, &'static str> {
    let Some(segment) = segment(id) else { return Err("segfree: segment gone") };
    let (from, to) = (start - base, end - base);
    crate::swap_arch::drain_shared_span(id, from, to);
    // The map's records in the span — a walk of the pages that exist, so
    // a terabyte freed with ten pages in it costs ten.
    let mut pairs: Vec<(usize, u64)> = Vec::new();
    segment.pages.for_each(|record| {
        if record.offset >= from && record.offset < to {
            pairs.push((record.offset, record.frame));
        }
    });
    for &(offset, frame) in &pairs {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        // The record out and the segment's reference back in one section:
        // no touch after this takes a reference on the frame.  A holder's
        // mapping still counts, so the frame stays until the mappings go.
        if segment.pages.remove(offset).is_some() && counts.release(frame) {
            let _ = pagealloc::deallocate_physpage(PhysAddr::new(frame));
        }
    }
    // Phase 1, the evictor's: every holder's leaf cleared and record
    // dropped under the table's lock.
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let mut mappings: Vec<u64> = Vec::new();
    for proc in table.procs.iter_mut().flatten() {
        if !carries(proc, id) {
            continue;
        }
        for &(offset, frame) in &pairs {
            let va = base + offset;
            if proc.mapping_log.get(va).is_none_or(|record| record.phys as u64 != frame) {
                continue;
            }
            // SAFETY: `proc.root_table` names this proc's pagealloc'd root
            // table (the construction invariant).  PROC_TABLE (50) is held,
            // so the proc cannot be started or swapped on another CPU; if
            // it is the current proc on this CPU, its TTBR0 is the table
            // map_to edits.  Clearing a leaf is the unmap; the shootdown
            // below covers every CPU before any frame goes.
            unsafe {
                let mut physalloc = PhysPageAllocator {};
                let mut vmt = VmTraitImpl {};
                let _ = (*proc.root_table).map_to(
                    &mut physalloc,
                    &mut vmt,
                    Entry::empty(),
                    va,
                    PageSize::Page4K,
                    RootPageTableType::User,
                );
            }
            proc.mapping_log.remove(va);
            mappings.push(frame);
        }
    }
    drop(table);
    if !mappings.is_empty() {
        port::smp::request_shootdown(None);
    }
    let freed = mappings.len();
    for frame in mappings {
        give(frame);
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{Proc, Segments, free_dead_slot, test_support::mock_in_table};
    use port::attach::{Class, MAX_ATTACHED, attach as attach_segment};
    use port::mem::VirtRange;

    const P: usize = PAGE_SIZE_4K;

    /// A process in the table holding a shared segment at `BASE`, `pages`
    /// pages, with its handle on its list — as a fork's child does.
    fn holder(name: &str, id: SharedId, pages: usize) -> (u16, u64) {
        let (slot, pid) = mock_in_table(name);
        let mut segments = Segments {
            text: VirtRange::with_end(0x20_0000, 0x20_1000),
            data: VirtRange::with_end(0x40_0000, 0x40_1000),
            bss: VirtRange::with_end(0x40_1000, 0x40_2000),
            stack: VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            tos: VirtRange::with_end(0x1000_0000, 0x1000_0000),
            attached: Vec::new(),
        };
        assert!(segments.attached.len() < MAX_ATTACHED);
        let mut segment =
            attach_segment(&segments.image_ranges(), &[], Class::Shared, 0, BASE, pages * P, usize::MAX)
                .expect("the segment attaches");
        segment.segment = Some(id);
        segments.attached.push(segment);
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let proc = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|proc| proc.pid == pid)
            .expect("the mock is in its slot");
        proc.segments = Some(segments);
        (slot, pid)
    }

    /// The holder's exit: its list goes, then its slot — the sweep's
    /// last step.
    fn retire(slot: u16, pid: u64) {
        // The mock is this test's alone: reached by pointer, with the
        // table's lock let go before the log's own lock is taken.
        let pointer = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let proc = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|proc| proc.pid == pid)
                .expect("the mock is in its slot");
            core::ptr::addr_of!(*proc) as *mut Proc
        };
        // SAFETY: the mock is this test's alone; no other thread touches it.
        let proc = unsafe { &mut *pointer };
        drop(proc.mapping_log.take());
        proc.segments = None;
        proc.state = crate::proc::ProcState::Moribund;
        free_dead_slot(slot, pid);
    }

    /// The test's own reference on a page, given back at the end: the
    /// frame numbers are the tests' own, and the table must not keep them.
    fn forget(frame: u64) {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).release(frame);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// A page in the segment's map with a frame of its own, counted for
    /// the segment and once for this test — so that a give on this host
    /// never reaches the allocator, which a test has none of (the free
    /// itself is the x86_64 seam's to prove).
    fn page(id: SharedId, offset: usize) -> u64 {
        // Frames of this segment's own — slot, generation, byte offset, high
        // to low — so neither the tests running beside each other nor a
        // segment that had the slot before share a number.
        let frame = (u64::from(id.slot) << 56) | (u64::from(id.generation) << 24) | offset as u64;
        segment(id).expect("held").pages.get_or_insert(PageRecord { offset, frame }).expect("placed");
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        counts.share_new(frame, 2);
        drop(counts);
        frame
    }

    const BASE: usize = 0x3000_0000;

    /// A slot is taken again with a new generation: a handle left from
    /// the segment that was there names nothing.  (The tests run beside
    /// each other on one table, so which slot is free when is not this
    /// test's to say; the generation is.)
    #[test]
    fn a_slot_taken_again_gets_a_new_generation() {
        let first = attach().expect("a slot");
        let second = attach().expect("a slot");
        assert_ne!(first, second, "two segments, two handles");
        release(first);
        assert!(segment(first).is_none(), "released: no holder");
        let third = attach().expect("a slot");
        assert_ne!(third, first, "a new handle, never the released one");
        if third.slot == first.slot {
            assert_eq!(third.generation, first.generation.wrapping_add(1), "the slot again, the next generation");
        }
        assert!(segment(first).is_none(), "the old handle still names nothing");
        assert!(segment(third).is_some());
        assert!(segment(second).is_some(), "the other stands");
        release(second);
        release(third);
        assert!(segment(third).is_none() && segment(second).is_none());
    }

    /// The release keeps the segment while a holder is in the table; with
    /// the last handle gone the map drains and the segment goes.
    #[test]
    fn release_keeps_the_segment_while_a_holder_is_in_the_table() {
        let id = attach().expect("a slot");
        let (slot, pid) = holder("sharea", id, 2);
        let frame = page(id, 0);
        assert_eq!(sharers(frame), Some(2), "the segment's and the test's");
        release(id);
        assert!(segment(id).is_some(), "held: nothing goes");
        assert_eq!(sharers(frame), Some(2), "and no reference moved");
        retire(slot, pid);
        release(id);
        assert!(segment(id).is_none(), "released with its last handle");
        assert_eq!(sharers(frame), Some(1), "the segment's reference went; the test's stays");
        forget(frame);
    }

    /// `segfree` takes the span's records out of the map — a walk of the
    /// pages that exist — and leaves the rest; a span with no holder's
    /// mapping clears no leaf.
    #[test]
    fn free_span_takes_the_spans_records_out_and_leaves_the_rest() {
        let id = attach().expect("a slot");
        let frames = [page(id, 0), page(id, P), page(id, 2 * P)];
        assert_eq!(free_span(id, BASE, BASE + P, BASE + 2 * P).expect("the free"), 0, "no holder maps a page");
        let map = segment(id).expect("held");
        assert!(map.pages.get(P).is_none(), "the span's record is out");
        assert!(map.pages.get(0).is_some() && map.pages.get(2 * P).is_some(), "the others stay");
        assert_eq!(sharers(frames[1]), Some(1), "the freed page's segment reference went");
        assert_eq!(sharers(frames[0]), Some(2), "the others' did not");
        release(id);
        assert!(segment(id).is_none());
        assert_eq!(sharers(frames[0]), Some(1), "the drain gave the segment's references");
        assert_eq!(sharers(frames[2]), Some(1));
        for frame in frames {
            forget(frame);
        }
    }
}
