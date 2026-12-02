//! sharedseg — a shared segment as one object with one page map (plan
//! 09-05b; the context's D-16 to D-18).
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
//! - the first touch of a page takes a frame, counts it for the segment
//!   and for its own mapping BEFORE the map can name it, and places the
//!   record lock-free ([`ProcLog::get_or_insert`]); a touch that finds the
//!   page there takes its mapping's reference only while the map still
//!   names the frame it saw;
//! - `segfree` takes each record of its span out and gives the segment's
//!   reference back in one section, so no later touch can take a
//!   reference on a frame the free is about to give;
//! - a touch whose mapping lands after a `segfree` passed under it finds
//!   the record gone at one re-check after its own record is published,
//!   undoes the mapping, and touches the page again (D-16).
//!
//! *Who frees.*  `segfree` clears every holder's leaf under `PROC_TABLE`,
//! the evictor's first phase, and one shootdown follows; then the
//! mappings' references go, and the frame with the last of them.  A
//! holder that detaches, execs or exits gives its mappings' references
//! and its handle back; the last handle's release scans the process
//! table under `PROC_TABLE`, finds no holder, and drains the map.
//!
//! The slots' lock guards the list — attach, lookup, release — never a
//! page: a fault takes the segment's address under it and works through
//! the shared reference after, which stands while the caller holds the
//! handle, since a release finds no holder while one does.

use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(test)]
use core::cell::Cell;

use port::attach::SharedId;
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::PAGE_SIZE_4K;
use port::proclog::{ProcLog, Record};
use port::smp::LockRank;

use crate::proc::fault::{map_user_leaf, record_mapping};
use crate::maplog::{ArchFrames, Procs};
use crate::proc::{
    PROC_TABLE, SHARED_PAGES, Proc, SegKind, free_phys_page, invlpg, pml4_leaf_slot, pml4_unmap_user,
    pte_swap_zero,
};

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
    // SAFETY: the box stands until `release` takes it, under PROC_TABLE,
    // and only when the scan finds no holder of the handle; the caller
    // holds the handle (a fault, a segfree, a detach), or holds PROC_TABLE
    // against every release.  While it stands nothing moves it: the table
    // holds the box by pointer.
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
        free_phys_page(frame);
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
    frame: u64,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame, 2);
    }
    match segment.pages.get_or_insert(PageRecord { offset: page, frame }) {
        Ok(found) if found.frame == frame => match settle(proc, segment, va, page, frame, kind) {
            Ok(Settled::Mapped) => Ok(()),
            Ok(Settled::Again) => Ok(()),
            Err(reason) => {
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                let ours = segment.pages.get(page) == Some(found) && segment.pages.remove(page).is_some();
                if ours {
                    counts.release(frame);
                }
                let last = counts.release(frame);
                drop(counts);
                if last {
                    free_phys_page(frame);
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
            counts.release(frame);
            let _ = counts.release(frame);
            drop(counts);
            free_phys_page(frame);
            if still {
                let _ = settle(proc, segment, va, page, found.frame, kind)?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame);
            let _ = counts.release(frame);
            drop(counts);
            free_phys_page(frame);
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
        {
            let node = LockNode::new();
            // The segment's reference and this mapping's, before the map
            // can name the frame.
            SHARED_PAGES.lock(&node).share_new(frame, 2);
        }
        let placed = segment.pages.get_or_insert(PageRecord { offset: page, frame });
        match placed {
            Ok(found) if found.frame == frame => {
                // This touch's frame, published now.
                match settle(proc, segment, va, page, frame, kind) {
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
                            counts.release(frame);
                        }
                        let last = counts.release(frame);
                        drop(counts);
                        if last {
                            free_phys_page(frame);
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
                counts.release(frame);
                let last = counts.release(frame);
                drop(counts);
                debug_assert!(last, "a frame the map never named has this touch's two references only");
                free_phys_page(frame);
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
                counts.release(frame);
                let last = counts.release(frame);
                drop(counts);
                debug_assert!(last);
                free_phys_page(frame);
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
    map_user_leaf(proc, va, frame, kind.pte())?;
    if let Err(reason) = record_mapping(proc, va, frame, kind) {
        pml4_unmap_user(proc.pml4_pa, va);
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
    pml4_unmap_user(proc.pml4_pa, va);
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
            free_phys_page(frame);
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
            if let Some(leaf) = pml4_leaf_slot(proc.pml4_pa, va) {
                pte_swap_zero(leaf);
                invlpg(va);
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
    use crate::proc::{ProcGuard, ProcState, Segments, frames_outstanding, free_dead_slot, new_user_proc};
    use port::attach::{Class, MAX_ATTACHED, attach as attach_segment};
    use port::mem::VirtRange;

    const P: usize = PAGE_SIZE_4K;
    const BASE: usize = 0x3000_0000;

    /// A process in the table, holding a shared segment of `pages` pages at
    /// `BASE` with its handle on its list — as a fork's child does.
    fn holder(name: &str, id: SharedId, pages: usize) -> ProcGuard {
        let mut proc = new_user_proc(name).expect("construction succeeds");
        let empty = VirtRange::with_end(0x1000_0000, 0x1000_0000);
        let mut segments = Segments {
            text: VirtRange::with_end(0x20_0000, 0x20_1000),
            data: VirtRange::with_end(0x40_0000, 0x40_1000),
            bss: VirtRange::with_end(0x40_1000, 0x40_2000),
            stack: VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            tos: empty.clone(),
            attached: Vec::new(),
        };
        assert!(segments.attached.len() < MAX_ATTACHED);
        let mut segment =
            attach_segment(&segments.image_ranges(), &[], Class::Shared, 0, BASE, pages * P, usize::MAX)
                .expect("the segment attaches");
        segment.segment = Some(id);
        segments.attached.push(segment);
        proc.segments = Some(segments);
        proc
    }

    /// A holder's exit: its mappings, its root table, its stack and its
    /// slot go back — the sweep's last step (plan 09-02).
    fn retire(proc: ProcGuard) {
        let pid = proc.pid;
        let mut proc = proc;
        proc.free_user_mappings();
        proc.state = ProcState::Moribund;
        let entry = proc.take_reap_record();
        free_phys_page(entry.pml4_pa);
        if entry.kstack_pa != 0 {
            crate::kstack::free(entry.kstack_pa);
        }
        free_dead_slot(entry.slot, pid);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// The leaf at `va`, as the table has it: 0 once cleared.
    fn leaf(proc: &Proc, va: usize) -> Option<u64> {
        pml4_leaf_slot(proc.pml4_pa, va).map(|slot| {
            // SAFETY: the slot is a leaf of this proc's table, named by the
            // walk of its own address; the read is 8 bytes inside it.
            unsafe { slot.read() }
        })
    }

    fn touch(proc: &mut Proc, id: SharedId, offset: usize) {
        first_touch(proc, BASE + offset, SegKind::Attached, id, offset).expect("the touch");
    }

    /// Two holders find one frame at a page, whichever touched it first,
    /// and the second touch takes a frame for its tables only.
    #[test]
    fn two_holders_find_one_frame_at_a_page() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("sharea", id, 4);
        let mut b = holder("shareb", id, 4);
        touch(&mut a, id, 0);
        let frame = a.mapping_log.get(BASE).expect("recorded").phys as u64;
        assert!(leaf(&a, BASE).is_some_and(|pte| pte != 0), "a's leaf is in");
        assert_eq!(sharers(frame), Some(2), "the segment's reference and a's mapping's");
        let (frames, tables) = (frames_outstanding(), b.mapping_tables.len());
        touch(&mut b, id, 0);
        assert_eq!(b.mapping_log.get(BASE).map(|record| record.phys as u64), Some(frame), "b finds a's frame");
        // b's first record builds its log's table as well: two frames.
        assert_eq!(
            frames_outstanding() - frames,
            b.mapping_tables.len() - tables + 2,
            "no page frame for b's touch: its leaf's tables and its log's first table only"
        );
        assert_eq!(sharers(frame), Some(3));
        // a's exit gives its mapping's reference; the segment stands for b.
        retire(a);
        assert_eq!(sharers(frame), Some(2));
        release(id);
        assert!(segment(id).is_some(), "b still holds the segment");
        // The last holder's exit: the segment goes, and every frame with it.
        retire(b);
        release(id);
        assert!(segment(id).is_none(), "released");
        assert_eq!(sharers(frame), None, "the page's frame is nobody's");
        assert_eq!(frames_outstanding(), before, "the pages, the map and the holders' own frames are all back");
    }

    /// `segfree` frees the span for every holder: each one's leaf and record
    /// go, the frames follow the last reference, and the pages outside the
    /// span stay.
    #[test]
    fn segfree_frees_the_span_for_every_holder() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("freea", id, 4);
        let mut b = holder("freeb", id, 4);
        for proc in [&mut a, &mut b] {
            touch(proc, id, 0);
            touch(proc, id, P);
        }
        let gone = a.mapping_log.get(BASE).expect("recorded").phys as u64;
        let kept = a.mapping_log.get(BASE + P).expect("recorded").phys as u64;
        let out = frames_outstanding();
        assert_eq!(free_span(id, BASE, BASE, BASE + P).expect("the free"), 2, "both holders' mappings went");
        for proc in [&a, &b] {
            assert!(proc.mapping_log.get(BASE).is_none(), "the record is out");
            assert_eq!(leaf(proc, BASE), Some(0), "the leaf is cleared");
            assert_eq!(proc.mapping_log.get(BASE + P).map(|record| record.phys as u64), Some(kept), "the page outside the span stays");
        }
        assert_eq!(sharers(gone), None, "the freed page's frame is nobody's");
        assert_eq!(sharers(kept), Some(3), "the other page's count is as it was");
        assert_eq!(frames_outstanding(), out - 1, "the freed page's frame went back and nothing else did");
        // The freed page is a fresh zero page at its next touch, for both
        // (the allocator may hand the same frame back: what is fresh is
        // the page's content).
        // SAFETY: the test seam's alias of a frame the test holds.
        unsafe { crate::proc::phys_ptr_mut(gone).cast::<u64>().write(0xfeed_face) };
        touch(&mut a, id, 0);
        let fresh = a.mapping_log.get(BASE).expect("recorded again").phys as u64;
        // SAFETY: as above.
        let read = unsafe { crate::proc::phys_ptr_mut(fresh).cast::<u64>().read() };
        assert_eq!(read, 0, "a fresh zero page");
        touch(&mut b, id, 0);
        assert_eq!(b.mapping_log.get(BASE).map(|record| record.phys as u64), Some(fresh));
        retire(a);
        retire(b);
        release(id);
        assert_eq!(frames_outstanding(), before);
    }

    /// A `segfree` that passes under a first touch: the re-check finds the
    /// record gone, the mapping is undone with its reference, and the page
    /// is touched again — a fresh frame, which the map names.
    #[test]
    fn a_free_passing_under_a_touch_undoes_the_mapping_and_the_touch_starts_again() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("again", id, 2);
        A_FREE_PASSES_UNDER.with(|armed| armed.set(true));
        touch(&mut a, id, 0);
        let record = a.mapping_log.get(BASE).expect("the touch ends in a mapping");
        let frame = record.phys as u64;
        assert_eq!(segment(id).expect("still held").pages.get(0).map(|found| found.frame), Some(frame), "the map names the frame the proc maps");
        assert_eq!(sharers(frame), Some(2));
        assert!(leaf(&a, BASE).is_some_and(|pte| pte != 0));
        retire(a);
        release(id);
        assert_eq!(frames_outstanding(), before);
    }

    /// A handle whose segment is gone names nothing: the touch refuses
    /// rather than map another's pages, and the release is nothing.
    #[test]
    fn a_stale_handle_names_nothing() {
        let id = attach().expect("a slot");
        let mut a = holder("gone", id, 1);
        touch(&mut a, id, 0);
        retire(a);
        release(id);
        assert!(segment(id).is_none());
        let mut c = holder("stale", id, 1);
        assert_eq!(first_touch(&mut c, BASE, SegKind::Attached, id, 0), Err("fault: segment gone"));
        assert!(c.mapping_log.get(BASE).is_none());
        release(id);
        retire(c);
    }
}
