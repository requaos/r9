//! Per-process roots and guarded stacks, syscall state and the scheduler. The
//! timer preempts running processes; blocked contexts resume via `swtch` from
//! a per-CPU scheduler stack.
//!
//! Locking discipline (`port::smp::LockRank`):
//! - PROC_TABLE (IrqSpinLock, LockRank::ProcTable = 50) is taken only
//!   briefly in process/boot/trap context — NEVER across the fault
//!   handler or a pagealloc call that could recurse, and never across a
//!   swtch (the resumed proc may lock it).  Every Blocked↔Ready state
//!   transition runs under it, so a waker on one CPU and a block() on
//!   another serialize on the one lock.
//! - Trap-context code reads the current proc through `current_proc()`'s
//!   raw pointer, stored per CPU in `smp::PerCpu::current_proc`
//!   (TPIDR_EL1-indexed, SMP-02).  Invariant: the pointer for a CPU is
//!   written only by that CPU's process/boot/trap context, and every
//!   reader runs on the CPU whose slot it reads (IRQ-masked or
//!   PROC_TABLE-held), so the pointer is stable for the reader's
//!   lifetime.
//! - `PerCpu::cur_kstack`/`cur_frame` (the trap.S entry-stack/live-frame
//!   slots at TPIDR_EL1) are written only by the owning CPU — under the
//!   PROC_TABLE lock (the scheduler's swap) or by trap.S in IRQ-masked
//!   trap context; cur_frame is read by trap.S at entry/return on the
//!   same CPU.  cur_kstack is proc.rs's record of the per-process
//!   entry-stack invariant (the value SP_EL1 holds at every EL0 trap
//!   entry). The return tail restores SP_EL1 as frame+288. The scheduler
//!   checks other CPUs' stack records before claiming a stack.
//! - Lost wakeups: the waker sets `wake_pending` with Release ordering
//!   inside its PROC_TABLE critical section, together with the
//!   Blocked→Ready transition; `block()` consumes it
//!   (`swap(false, AcqRel)`) under the same lock BEFORE marking Blocked
//!   and returns without sleeping when a wake already landed.  Waiters
//!   whose condition lives behind a SUBSYSTEM lock (devpipe, devcons,
//!   devip, the sem registry) call `port::smp::prepare_block()` under
//!   that lock BEFORE registering, per the port-side contract.
//! - Run-queue invariant: a proc is schedulable IFF its pid is
//!   in some CPU's run queue.  Every Ready-producing transition
//!   (construction seed, wake, preemption) enqueues exactly once;
//!   `pick_next` pops via `RUN_QUEUES.pop_or_steal` and skips stale
//!   entries (a pid whose proc is no longer Ready).
//! - Kernel-stack ownership: `Proc::on_cpu` marks a stack and saved context
//!   owned by a CPU. `pick_next` never starts an `on_cpu`
//!   proc, and the token is cleared only by the owning CPU's sched-loop
//!   `release_left_proc` — which runs on the scheduler stack, after the
//!   CPU has left the proc's kstack.  A preempted proc is therefore NOT
//!   published Ready by `reschedule()` itself (which parks with swtch):
//!   `release_left_proc` marks it Ready + enqueues it.  Two CPUs must
//!   never run on one kstack — overlapping frames corrupt the console
//!   MCS queue's stack-resident LockNodes (the observed deadlock);
//!   `pick_next`'s debug tripwire panics if another CPU's `cur_kstack`
//!   still names the candidate.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use port::Result;
use port::attach::AttachedSeg;
use port::dat::Chan;
use port::devenv::EnvGroup;
use port::fdgrp::FdGroup;
use port::mcslock::{IrqSpinLock, Lock, LockNode};
use port::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange, VirtRange};
use port::paqfs::PaqDir;
use port::pagecache::{EvictOutcome, EvictionCandidate, PageKey, RmapEntry, rmap_entries_live};
use port::pgrp::Pgrp;
use port::println;
use port::rendez::RendezGroup;
use port::smp::LockRank;

use crate::kmem::{from_ptr_to_physaddr_offset_from_kzero, physaddr_as_ptr_mut_offset_from_kzero};
use crate::kstack;
use crate::maplog::MappingLog;
use crate::pagealloc;
use crate::param::KZERO;
use crate::swtch;
use crate::trap::TrapFrame;
use crate::vm::{
    self, Entry, PageSize, PhysPageAllocator, RootPageTable, RootPageTableType, VaMapping,
    VmTraitImpl,
};

/// Keep the executable's final path component up to PATHMAX bytes. Truncate
/// at a character boundary so the result remains valid UTF-8.
pub const KNAMELEN: usize = port::namec::PATHMAX;
/// Plan 9 ERRMAX (sys/include/libc.h) — errstr and note-message buffers
/// (port's: the swap ERRSTR(41) makes is written against it).
pub const ERRMAX: usize = port::errstr::ERRMAX;
/// Maximum simultaneous processes. `reap` returns a dead process's slot only
/// after the CPU has switched to its scheduler stack.
#[cfg(not(dev_churn))]
pub const MAX_PROCS: usize = 512;
/// The churn profile reserves more table slots and stack VA windows. Stack
/// frames are allocated only while the slot is occupied.
#[cfg(dev_churn)]
pub const MAX_PROCS: usize = 2048;
// Every kernel waiter set in `port` is sized to one slot per process;
// keep the two definitions locked together across every cfg profile.
const _: () = assert!(port::MAX_WAITERS == MAX_PROCS);
/// The fd table's hard limit (fds 0..MAX_FDS). The table itself starts at
/// DELTAFD slots and grows in DELTAFD steps (port/src/fdgrp.rs).
pub const MAX_FDS: usize = port::fdgrp::FD_LIMIT;
/// A 64 KiB slot includes a low guard page and 60 KiB of usable stack. The
/// in-kernel `#M` loopback nests the 9P server and sealed transport inside a
/// live client syscall. The mesh bootstrap also decodes a full message and
/// performs its Noise exchange on this stack. Size for those paths, not just
/// trap entry.
pub(crate) const KSTACK_PAGES: usize = 16;
/// Only the pages above the guard get leaves in the stack window.
pub(crate) const KSTACK_MAPPED_PAGES: usize = KSTACK_PAGES - 1;
/// Queued-notes capacity (the note delivery path fills it).
pub const NOTE_QUEUE_CAP: usize = 8;
/// The exec-recorded argv's byte bound (the /proc/N/args
/// content — ps reads 256 bytes max, ps.c:63).  NUL-joined per arg.
pub const ARGV_CAP: usize = 256;

/// The note-group id allocator (the donor's
/// `Ref noteidalloc` — 9k proc.c:13; fresh id per newproc, inherited or
/// split per the rfork RFNOTEG rules).
static NEXT_NOTEID: AtomicU64 = AtomicU64::new(1);

/// User segment kinds — the fault handler's classification and the mapping
/// log's tag (rfork-copy/exit-free walk the log by kind).
///
/// The last two are plan 09-05's attached segments (`segattach`): a
/// record names its own leaf, so the read-only attribute is a kind of
/// its own — the fork's copy arm and the share arm map by the record's
/// kind, and the evictor, `brk` and the residency path read kinds
/// without the segment list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    Text,
    /// File bytes nobody may write or execute: `.rodata`,
    /// which an ELF's program headers name and an a.out cannot — there
    /// they ride the text.  Like text in the log, the swap and the
    /// evictor's care, and it needs no I-cache clean; its own leaf, with
    /// no execute.
    Rodata,
    Data,
    Bss,
    Stack,
    Tos,
    /// A page of an attached segment anyone may write: demand-zero.
    Attached,
    /// A page of an `SG_RONLY` attached segment: demand-zero, mapped
    /// read-only — the guard page below a thread stack.
    AttachedReadOnly,
}

impl SegKind {
    /// The leaf a demand-zero page of this kind maps with: read-only
    /// for an `SG_RONLY` attached segment's page or a rodata page,
    /// read-write for every other zero-filled kind.  (Text and an
    /// untouched data page have their own leaves, set where they are
    /// paged in from the image.)
    pub(crate) fn entry(self) -> Entry {
        match self {
            SegKind::Rodata | SegKind::AttachedReadOnly => Entry::ro_user_data(),
            _ => Entry::rw_user_data(),
        }
    }
}

/// One user mapping — recorded by exec (seed pages), the fault handler
/// (demand pages) and the fork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappingRecord {
    pub va: usize,
    pub phys: usize,
    pub size: usize,
    pub kind: SegKind,
}

impl MappingRecord {
    /// The record of one user page: `va` is the page's address.
    pub const fn at(va: usize, phys: usize, kind: SegKind) -> Self {
        Self { va, phys, size: PAGE_SIZE_4K, kind }
    }

    /// The record of one 2 MiB user block: `va` and `phys` are 2 MiB-aligned.
    pub const fn at_2m(va: usize, phys: usize, kind: SegKind) -> Self {
        Self { va, phys, size: port::mem::PAGE_SIZE_2M, kind }
    }
}

/// A proc's user VA map (r9 owns stack-top/growth policy; the image's
/// loads come from its header — exec.rs records them here).
#[derive(Clone, Debug)]
pub struct Segments {
    /// The image's loadable segments: what an a.out header
    /// or an ELF64's program headers state about every page.
    pub image: port::image::Image,
    /// The heap, `[base, break)`: the one range a break moves.  An
    /// a.out's is its bss, beginning where the data's bytes end; an
    /// ELF's begins at the page after the image.
    pub heap: VirtRange,
    pub stack: VirtRange,
    pub tos: VirtRange,
    /// The attached segments (`segattach`), at most
    /// [`MAX_ATTACHED`]; empty for every process until it attaches one.
    pub attached: Vec<AttachedSeg>,
}

/// The most attached segments one process holds.
pub const MAX_ATTACHED: usize = port::attach::MAX_ATTACHED;

/// PROC-04's pure note-stack validation (safe code, no user memory
/// touched until a plan passes).
#[path = "notes.rs"]
pub(crate) mod notes;

impl Segments {
    /// Classify a user VA: what backs its page.  The image answers from
    /// its table — a file page the process may execute, a
    /// read-only one, a writable page holding file bytes, or zeros — with
    /// the heap beside it, byte for byte, since a break may cut it.
    /// The answer is the PAGE's kind: the page holding the
    /// end of a segment's file bytes and the zeros after them is a file
    /// page whole, whichever of its bytes faulted first — a bss-first
    /// fault on that page would otherwise map it zeroed and the file bytes
    /// at its head would never load (silent userland data corruption).
    /// Empty segments classify nothing.  The stack range IS the 16 MiB
    /// growth bound, so a Stack hit is always in-bounds.
    pub fn classify(&self, va: usize) -> Option<SegKind> {
        match self.image.classify(va, &self.heap) {
            Some(port::image::ImageKind::Exec) => return Some(SegKind::Text),
            Some(port::image::ImageKind::Rodata) => return Some(SegKind::Rodata),
            Some(port::image::ImageKind::Data) => return Some(SegKind::Data),
            Some(port::image::ImageKind::Bss) => return Some(SegKind::Bss),
            None => {}
        }
        self.classify_beyond_image(va)
    }

    /// Behind the image: the Tos, the stack, and an attached segment,
    /// which answers by its attribute — the kind is the leaf the page
    /// maps with.
    fn classify_beyond_image(&self, va: usize) -> Option<SegKind> {
        if self.tos.0.contains(&va) {
            return Some(SegKind::Tos);
        }
        if self.stack.0.contains(&va) {
            return Some(SegKind::Stack);
        }
        self.attached
            .iter()
            .find(|seg| seg.contains(va))
            .map(|seg| if seg.ronly { SegKind::AttachedReadOnly } else { SegKind::Attached })
    }

    /// The attached segment containing `va`, if any.
    pub fn attached_at(&self, va: usize) -> Option<AttachedSeg> {
        self.attached.iter().copied().find(|seg| seg.contains(va))
    }

    /// The page cache's key for one of this proc's mapping records, or
    /// `None` for a kind the cache never holds: zeros (bss, stack, tos)
    /// and the attached kinds are never cached or evicted.  An image
    /// page's key is its table's (`port::image::Image::cache_key`): a
    /// read-only page that is one whole page of the image is every
    /// process's, and every other page is the proc's own, salted by pid
    /// and exec generation.  The fault path, the fork and exit's ownership
    /// test read it here, so they cannot disagree.
    pub(crate) fn page_key(
        &self,
        image_id: u32,
        pid: u64,
        exec_gen: u32,
        rec: &MappingRecord,
    ) -> Option<PageKey> {
        match rec.kind {
            SegKind::Text | SegKind::Rodata | SegKind::Data => {
                self.image.cache_key(image_id, pid, exec_gen, rec.va)
            }
            SegKind::Bss
            | SegKind::Stack
            | SegKind::Tos
            | SegKind::Attached
            | SegKind::AttachedReadOnly => None,
        }
    }

    /// Whether `[start, end)` is the process's memory whole — what a
    /// syscall buffer must be.  Its extents are the image's (each load by
    /// the table's rule), the heap's, the stack window's, the Tos's and
    /// every attached segment's, each by its bytes; a buffer may run from
    /// one into the next where they meet — the data's into the heap's, one
    /// load's into the next — and no further.
    pub fn covers(&self, start: usize, end: usize) -> bool {
        port::image::together_cover(start, end, |at| {
            let holding = |range: &VirtRange| range.0.contains(&at).then_some(range.end());
            self.image
                .reach(at)
                .into_iter()
                .chain(holding(&self.heap))
                .chain(holding(&self.stack))
                .chain(holding(&self.tos))
                .chain(
                    self.attached
                        .iter()
                        .filter(|seg| seg.base <= at && at < seg.top)
                        .map(|seg| seg.top),
                )
                .max()
        })
    }

    /// What a new exec's overlap test and `segattach`'s hole search for
    /// `va == 0` take as taken: the image's pages as its table states them
    /// (plan 09-18), the heap's, the stack window's and the Tos's.
    pub fn image_ranges(&self) -> Vec<VirtRange> {
        self.image.taken_ranges(&self.heap, &self.stack, &self.tos)
    }
}

/// One loadable segment, for the tests' tables.
#[cfg(test)]
pub(crate) fn image_seg(
    va: usize,
    mem_len: usize,
    file_off: usize,
    file_len: usize,
    exec: bool,
    write: bool,
) -> port::image::ImageSeg {
    port::image::ImageSeg { va, mem_len, file_off, file_len, exec, write }
}

/// A segments map in an a.out's shape, for the tests: what an exec builds
/// for three ranges — the table (the text's bytes the image's first, the
/// data's after them, both whole; the bss the heap), and the stack
/// window and its Tos.  An empty range is no segment.
#[cfg(test)]
pub(crate) fn aout_shaped(
    text: VirtRange,
    data: VirtRange,
    bss: VirtRange,
    stack: VirtRange,
    tos: VirtRange,
) -> Segments {
    use port::image::{Image, ImageSeg};

    let mut segs = Vec::new();
    if text.size() > 0 {
        segs.push(ImageSeg {
            va: text.start(),
            mem_len: text.size(),
            file_off: 0,
            file_len: text.size(),
            exec: true,
            write: false,
        });
    }
    if data.size() > 0 {
        segs.push(ImageSeg {
            va: data.start(),
            mem_len: data.size(),
            file_off: text.size(),
            file_len: data.size(),
            exec: false,
            write: true,
        });
    }
    let image = if segs.is_empty() {
        Image::empty()
    } else {
        Image::new(&segs, text.start(), (text.size() + data.size()) as u64, usize::MAX)
            .expect("an a.out's shape stands")
    };
    Segments { image, heap: bss, stack, tos, attached: Vec::new() }
}

/// Whether `palloc.hash` owns the frame of `rec` for a proc running the
/// image `segments` names: a shared text or rodata page, or an untouched
/// data copy the proc registered.  Such a frame is not the proc's to free
/// — the evictor is the only path that frees it.  A data page the proc has
/// written is not in the cache any more (`PageCache::mark_data_dirty`), so
/// this is false for it.
pub(crate) fn frame_is_cached(
    segments: Option<&Segments>,
    image_id: Option<u32>,
    pid: u64,
    exec_gen: u32,
    rec: &MappingRecord,
) -> bool {
    match (crate::pagealloc::page_cache(), image_id, segments) {
        (Some(cache), Some(image_id), Some(segments)) => segments
            .page_key(image_id, pid, exec_gen, rec)
            .and_then(|key| cache.lookup(key))
            .is_some_and(|page| page.pa.addr() == rec.phys as u64),
        _ => false,
    }
}

/// The demand-page byte source's backing.
#[derive(Clone)]
pub enum ByteBacking {
    /// devroot binaries: the initrd image + the file's paqfs entry
    /// (demand-paged reads index the image by file offset).
    Paq { dir: PaqDir, image: &'static [u8] },
    /// devmnt binaries (the /bin union crossing): the WHOLE file,
    /// read eagerly at exec through the 9P client — syscall context can
    /// block on RPCs; the trap-context pager NEVER can (a fault can't
    /// block on the server), so the bytes are kernel-owned from exec on.
    /// Arc-shared across rfork (the source-handle clone).
    Mnt { file: Arc<Vec<u8>> },
    /// Chunked devmnt staging for arbitrarily large mounted binaries.
    MntChunked { file: Arc<port::devmnt::StagedExecBytes> },
    /// The header/program-header window an exec parses before staging
    /// (its nominal `len` stands in for the file length).
    MntProbe { file: Arc<Vec<u8>>, len: u64 },
    /// A mounted exec image whose Exec/Rodata whole pages arrived as
    /// sealed `BulkPage` frames; `file` holds every other byte.
    MntSealed {
        file: Arc<Vec<u8>>,
        pages: Vec<port::pager_bridge::SealedImagePage>,
        mnt: Arc<port::devmnt::Mnt>,
    },
}

impl ByteBacking {
    /// Read the file's bytes at `file_off` into `dst` (exec + the pager's
    /// shared byte window), clamped to the backing's length; returns the byte
    /// count (0 at/past EOF).
    pub fn read_at(&self, file_off: u64, dst: &mut [u8]) -> Result<usize> {
        match self {
            ByteBacking::Paq { dir, image } => {
                let fs = port::paqfs::Paqfs::open_image(image)?;
                fs.read_at(dir, file_off, dst)
            }
            ByteBacking::Mnt { file }
            | ByteBacking::MntProbe { file, .. }
            | ByteBacking::MntSealed { file, .. } => {
                if file_off >= file.len() as u64 {
                    return Ok(0);
                }
                let start = file_off as usize;
                let n = (file.len() - start).min(dst.len());
                dst[..n].copy_from_slice(&file[start..start + n]);
                Ok(n)
            }
            ByteBacking::MntChunked { file } => Ok(file.read_at(file_off, dst)),
        }
    }

    /// The backing file's total length (the truncated-binary check):
    /// the paqfs entry's recorded length, the probe's nominal length, or the
    /// staged buffer's length.
    pub fn file_len(&self) -> u64 {
        match self {
            ByteBacking::Paq { dir, .. } => u64::from(dir.length),
            ByteBacking::MntProbe { len, .. } => *len,
            ByteBacking::Mnt { file } | ByteBacking::MntSealed { file, .. } => file.len() as u64,
            ByteBacking::MntChunked { file } => file.len() as u64,
        }
    }

    /// The exec pages staged through sealed `BulkPage` frames.
    pub fn sealed_pages(&self) -> &[port::pager_bridge::SealedImagePage] {
        match self {
            ByteBacking::MntSealed { pages, .. } => pages,
            _ => &[],
        }
    }

    /// The mounted session whose pager registration runs the first cutover.
    pub fn sealed_mnt(&self) -> Option<&Arc<port::devmnt::Mnt>> {
        match self {
            ByteBacking::MntSealed { mnt, .. } => Some(mnt),
            _ => None,
        }
    }
}

/// Count shared physical frames across per-process page tables. The first
/// fork share counts parent and child; a frame born shared starts at its
/// holder count. Only the last release may free it.
///
/// `LockRank::VmShared` (30) precedes `ProcTable` (50). Drop PROC_TABLE
/// before taking SHARED_PAGES and never nest it with another VmShared lock.
/// Local IRQ masking does not exclude a peer CPU.
pub(crate) static SHARED_PAGES: IrqSpinLock<SharedPages> =
    IrqSpinLock::new("rfmem", LockRank::VmShared, SharedPages::new());

/// Index counts by PA to avoid a linear scan per page of a large segment.
pub(crate) struct SharedPages {
    map: BTreeMap<u64, usize>,
}

impl SharedPages {
    const fn new() -> Self {
        Self { map: BTreeMap::new() }
    }

    /// Record one more sharer of `pa` (rfork's RFMEM arm; a later
    /// holder of a shared segment's page): the first share inserts at 2
    /// (parent + child); a later share increments.
    pub(crate) fn share(&mut self, pa: u64) {
        // One put in, then raised: the first share is two sharers.
        *self.map.entry(pa).or_insert(1) += 1;
    }

    /// Insert a page BORN shared by `count` procs (the rfork bss-sweep,
    /// the brk_ family-growth arm and a shared segment's first touch: a
    /// fresh page mapped into every member at once).  The page must be
    /// absent — a re-share of a live page goes through share().
    pub(crate) fn share_new(&mut self, pa: u64, count: usize) {
        debug_assert!(count >= 2, "share_new with fewer than two sharers");
        debug_assert!(!self.map.contains_key(&pa), "share_new on a page the table already counts");
        self.map.insert(pa, count);
    }

    /// Drop one sharer of `pa`.  Returns true when the caller must FREE
    /// the page — either it was never shared (absent from the table: an
    /// ordinary per-proc page, the pre-RFMEM free behavior) or this
    /// release was the last sharer.  False = sibling sharers still map
    /// the page: the caller unmaps it from the exiting proc's table but
    /// must NOT return it to the allocator.
    /// How many sharers the table counts for a frame (tests).
    #[cfg(test)]
    pub(crate) fn sharers(&self, pa: u64) -> Option<usize> {
        self.map.get(&pa).copied()
    }

    pub(crate) fn release(&mut self, pa: u64) -> bool {
        let Some(count) = self.map.get_mut(&pa) else {
            return true;
        };
        *count -= 1;
        if *count == 0 {
            self.map.remove(&pa);
            return true;
        }
        false
    }
}

/// rfork's RFMEM arm: record the child sharing the parent's page.
pub(crate) fn share_user_page(pa: u64) {
    let node = LockNode::new();
    SHARED_PAGES.lock(&node).share(pa);
}

/// The rfork bss-sweep and sys_brk_ family arm: record a page BORN
/// shared by `count` members (never a re-share of a live page).
pub(crate) fn share_new_user_page(pa: u64, count: usize) {
    let node = LockNode::new();
    SHARED_PAGES.lock(&node).share_new(pa, count);
}

/// The free-side pivot (free_user_mappings + rfork's mid-copy unwind):
/// true = deallocate the page (never shared, or this was the last
/// sharer); false = siblings still map it (unmap only).
pub(crate) fn release_user_page(pa: u64) -> bool {
    let node = LockNode::new();
    SHARED_PAGES.lock(&node).release(pa)
}

impl Proc {
    /// True while the proc is inside its own wait for a frame
    /// ([`Proc::frame_wait`]): the pager's second chance and the clean
    /// sweep keep its accessed pages meanwhile.
    pub fn waiting_for_frame(&self) -> bool {
        self.frame_wait.load(Ordering::Relaxed) != 0
    }
}

/// Reclaim holds PageCache (20) while this callback takes ProcTable (50).
/// Every reverse mapping must match a published log record for this frame. A
/// missing record can mean installation or teardown is in progress, so skip
/// the victim rather than guessing the mapping is gone. Invalidate
/// translations before recycling a dropped frame.
pub(crate) fn evict_user_frame(candidate: &EvictionCandidate) -> EvictOutcome {
    let pa = candidate.pa.addr();
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);

    let live = |entry: &RmapEntry| {
        table.procs.get(usize::from(entry.proc_slot)).is_some_and(|slot| {
            slot.as_ref().is_some_and(|proc| {
                proc.mapping_log.get(entry.page_va).is_some_and(|rec| rec.phys as u64 == pa)
            })
        })
    };
    if !rmap_entries_live(&candidate.rmaps, live) {
        return EvictOutcome::Skipped;
    }
    // A process blocked waiting for a frame keeps a page it has accessed:
    // it runs that page first when the frame comes (the pager's second
    // chance, `swap_arch::check_and_clear_af_on_proc`, for the clean sweep).
    let mut kept = false;
    for entry in &candidate.rmaps {
        let Some(proc) = table.procs.get_mut(usize::from(entry.proc_slot)).and_then(|slot| slot.as_mut()) else {
            continue;
        };
        if proc.waiting_for_frame() && !proc.root_table.is_null() {
            // SAFETY: `proc.root_table` names this proc's pagealloc'd root
            // table (the construction invariant).  PROC_TABLE (50) is held,
            // so the proc cannot be started or swapped on another CPU, and
            // the walk allocates nothing.
            kept |= unsafe {
                (*proc.root_table).with_user_leaf_mut(entry.page_va, |leaf| leaf.valid() && leaf.accessed())
            } == Some(true);
        }
    }
    if kept {
        return EvictOutcome::Skipped;
    }
    // Phase 0: every leaf is marked — left valid — before one more look at
    // the pins (`swap_arch::ENTRY_RETIRING` has the protocol).  A pin taken
    // since the sweep's first look holds the page: the marks come off and
    // the frame stays cached.  The sweep's first look at the pins came
    // before this function; the pin reads its leaf past its count, so
    // whichever of the two reads came second sees the other.
    for entry in &candidate.rmaps {
        let Some(proc) = table.procs.get(usize::from(entry.proc_slot)).and_then(|slot| slot.as_ref()) else {
            continue;
        };
        crate::swap_arch::leaf_retire(proc, entry.page_va, pa);
    }
    if crate::swap_arch::pinned_after_mark(pa, false) {
        for entry in &candidate.rmaps {
            let Some(proc) = table.procs.get(usize::from(entry.proc_slot)).and_then(|slot| slot.as_ref()) else {
                continue;
            };
            crate::swap_arch::leaf_unretire(proc, entry.page_va);
        }
        return EvictOutcome::Skipped;
    }
    for entry in &candidate.rmaps {
        let Some(proc) = table.procs.get_mut(usize::from(entry.proc_slot)).and_then(|slot| slot.as_mut()) else {
            continue;
        };
        // Clearing a leaf is the unmap; the evictor shoots the TLB down
        // before freeing the frame.
        crate::swap_arch::leaf_clear_retiring(proc, entry.page_va);
        // The record was published after its leaf; it goes now that the
        // leaf is gone.
        proc.mapping_log.remove(entry.page_va);
    }
    EvictOutcome::Dropped(None)
}

/// RFMEM groups share Data/Bss and move their break together. Fork
/// establishes the group, `rfmem_brk_set` maps growth into each member, and
/// exec or exit removes a member. RFSTACK separately controls stack sharing;
/// Tos remains private. The registry uses VmShared (30).
static RFMEM_FAMILIES: IrqSpinLock<Vec<(u64, u64)>> =
    IrqSpinLock::new("rfmemfam", LockRank::VmShared, Vec::new());

/// The family-id allocator (fresh id per first RFMEM fork in a family).
static NEXT_RFMEM_FAMILY: AtomicU64 = AtomicU64::new(1);

/// The Proc field is `rfmem_family: Option<u64>`.
/// Join the caller's family (or found one when the parent forks its
/// first RFMEM child).  Runs ONLY after a successful rfork_copy (the
/// unwind path has no family state to tear down).
pub(crate) fn rfmem_join(parent: &mut Proc, child: &mut Proc) {
    let family = match parent.rfmem_family {
        Some(f) => f,
        None => {
            let f = NEXT_RFMEM_FAMILY.fetch_add(1, Ordering::Relaxed);
            parent.rfmem_family = Some(f);
            let node = LockNode::new();
            RFMEM_FAMILIES.lock(&node).push((f, parent.pid));
            f
        }
    };
    child.rfmem_family = Some(family);
    let node = LockNode::new();
    RFMEM_FAMILIES.lock(&node).push((family, child.pid));
}

/// Dissolve the proc's membership (exec/exit via free_user_mappings —
/// the address space the family co-owns is gone).  The pages themselves
/// are released by the mapping_log walk's refcount pivot; this drops
/// only the membership record.  Returns whether the proc was in a
/// family: the caller then waits out the arms in flight
/// (`rfmem_wait_arms`) before it touches the address space the family
/// shares.
pub(crate) fn rfmem_leave(proc: &mut Proc) -> bool {
    let Some(family) = proc.rfmem_family.take() else { return false };
    let node = LockNode::new();
    let mut families = RFMEM_FAMILIES.lock(&node);
    if let Some(pos) = families.iter().position(|&(f, pid)| f == family && pid == proc.pid) {
        families.swap_remove(pos);
    }
    true
}

/// The brk arms in flight through an RFMEM family, on any CPU (plan
/// 09-03's audit, hazard 2; the x86_64 sweep's).  An arm
/// (`rfmem_family_members`, used by `rfmem_brk_set`) holds the members
/// as pointers and works on them WITHOUT the process table's lock — a
/// mapping step may take a frame, and a record goes into a member's log
/// through the lock itself — so a member must not be left to exit or
/// exec under an arm: its user mappings are cleared first and its root
/// page goes back at the reap, and the arm would map pages into a table
/// that is gone, or edit the break of whatever takes the slot.
///
/// The order that closes it: the arm raises the count BEFORE it reads
/// the family, and a leaving member leaves the family (so no arm started
/// after that holds it) and THEN reads the count.  So every arm that can
/// hold the member has raised the count by the time the member reads
/// it, and has not lowered it: the member waits until the arm is done.
/// An arm never waits on the member — it runs on its own CPU through
/// frame allocations and the table's lock, neither of which the waiting
/// member holds — so the wait ends.
///
/// An arm never overlaps a join either ([`FAMILY_JOINS`]): its entry
/// ([`rfmem_arm_enter`]) waits the joins in flight out.
static FAMILY_ARMS: AtomicUsize = AtomicUsize::new(0);

/// Fork and attach are joins. Exclude family break updates for their
/// duration: a child must inherit a consistent break and page map, and an
/// attachment must not appear between the overlap check and mapping.
static FAMILY_JOINS: AtomicUsize = AtomicUsize::new(0);

/// An arm's entry, before the family is read: the count goes up under the
/// registry's lock, and only when no join is in flight.  The two entries
/// (`rfmem_join_enter`) each read the other's count and raise their own
/// under that one lock, so no arm starts inside a join and no join inside
/// an arm.  A spinner holds nothing the side it waits for needs, and
/// services a remote TLB shootdown (as `rfmem_wait_arms` does), so that
/// side ends.
fn rfmem_arm_enter() {
    loop {
        {
            let node = LockNode::new();
            let _families = RFMEM_FAMILIES.lock(&node);
            if FAMILY_JOINS.load(Ordering::Acquire) == 0 {
                FAMILY_ARMS.fetch_add(1, Ordering::AcqRel);
                return;
            }
        }
        port::smp::poll_shootdown_if_pending();
        core::hint::spin_loop();
    }
}

/// A join in flight: made by [`rfmem_join_enter`]; dropping it lowers
/// [`FAMILY_JOINS`].
pub struct FamilyJoin(());

impl Drop for FamilyJoin {
    fn drop(&mut self) {
        FAMILY_JOINS.fetch_sub(1, Ordering::Release);
    }
}

/// The tests that hold an arm or a join, one at a time: the two counts
/// are the kernel's one pair, and a test that reads them reads its own
/// alone only while no other test holds one.
#[cfg(test)]
static GATE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The tests' lock (`GATE_TESTS`), held for the test's body.
#[cfg(test)]
pub(crate) fn gate_tests_alone() -> std::sync::MutexGuard<'static, ()> {
    GATE_TESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A join's entry, for a member: held from before the member's mappings
/// are read (the attach's test, the fork's copy) to after they are
/// settled (the segment on the list, the child in the family).  A process
/// outside every family takes no gate: no arm can hold it — an arm takes
/// a family's members — so the callers ask for a member's alone.
pub fn rfmem_join_enter() -> FamilyJoin {
    loop {
        {
            let node = LockNode::new();
            let _families = RFMEM_FAMILIES.lock(&node);
            if FAMILY_ARMS.load(Ordering::Acquire) == 0 {
                FAMILY_JOINS.fetch_add(1, Ordering::AcqRel);
                return FamilyJoin(());
            }
        }
        port::smp::poll_shootdown_if_pending();
        core::hint::spin_loop();
    }
}

/// Wait until no brk arm is in flight (a leaving RFMEM member, after
/// `rfmem_leave`).  A spin, the way the kernel's locks wait.  The loop
/// services a remote TLB shootdown (port/src/smp.rs, Pitfall 1): it runs
/// with IRQs masked — from a syscall, or from the fault handler's kill —
/// and an arm's frame allocation runs the evictor, whose shootdown waits
/// for every CPU's ack; a spinner that never acked would hold the arm it
/// is waiting for.
pub(crate) fn rfmem_wait_arms() {
    while FAMILY_ARMS.load(Ordering::Acquire) != 0 {
        port::smp::poll_shootdown_if_pending();
        core::hint::spin_loop();
    }
}

/// Grow an RFMEM family with one zeroed frame per new page shared by all
/// members. A lone survivor grows lazily, like a private process. This family
/// path lowers the break on shrink without releasing pages.
///
/// Check every member's attachments under the family arm: a sibling can
/// retain a stack segment after the caller detaches its own copy. A join must
/// not introduce an overlap between the check and the mappings.
///
/// Failure hygiene: a mid-arm failure (OOM) unmaps everything this call
/// mapped and releases the published refcounts (the last release frees)
/// — the family is left exactly as at entry.
pub fn rfmem_brk_set(family: u64, old_end: usize, new_end: usize) -> Result<()> {
    // The arm: its members are this proc's to edit for as long as `arm`
    // lives (FAMILY_ARMS), and no longer.
    let arm = rfmem_family_members(family);
    let members = arm.members();
    if arm.break_meets_a_member_segment(old_end, new_end) {
        return Err("brk: segments overlap");
    }
    if members.len() < 2 {
        if let Some(&m) = members.first() {
            // SAFETY: `m` is a member of a live arm (FAMILY_ARMS): a
            // member leaves its family before it touches its own mappings
            // and then waits every arm out, so the Proc `m` names is alive
            // and in place for the arm's life.  The write is a single
            // aligned usize store to the member's bss end, which cannot
            // tear on aarch64 (aligned word atomicity); a member running
            // on another CPU reads either the old or the new break in its
            // fault path — both are valid break states (the grown pages
            // are mapped below only for multi-member families).
            unsafe {
                if let Some(segs) = (*m).segments.as_mut() {
                    segs.heap.0.end = new_end;
                }
            }
        }
        return Ok(());
    }
    let mut done: Vec<(usize, u64)> = Vec::new();
    let mut va = old_end.next_multiple_of(PAGE_SIZE_4K);
    let limit = new_end.next_multiple_of(PAGE_SIZE_4K);
    while va < limit {
        let Ok(pa) = pagealloc::allocate_physpage() else {
            break;
        };
        if map_kernel_alias(pa.addr()).is_err() {
            let _ = pagealloc::deallocate_physpage(pa);
            break;
        }
        // SAFETY: the page's KZERO+PA alias was just (re)mapped r/w in
        // the kernel table above; one full fresh page, owned.
        unsafe {
            ptr::write_bytes(physaddr_as_ptr_mut_offset_from_kzero::<u8>(pa), 0, PAGE_SIZE_4K);
        }
        let entry = Entry::rw_user_data().with_phys_addr(pa);
        let mut mapped: Vec<*mut Proc> = Vec::new();
        let mut failed = false;
        for &m in members {
            // SAFETY: a member of a live arm (FAMILY_ARMS — the lone
            // member's argument above): alive and in place for the arm's
            // life.  map_to edits the member's table
            // (ACTIVE for the caller, INACTIVE for its siblings) adding a
            // VA that was previously INVALID for every member: no CPU's
            // TLB can hold a stale translation for it (a translation for
            // an invalid entry is never installed, and every proc switch
            // fully invalidates the TLB at the TTBR0 write), so the
            // per-write TLB invalidate on this CPU suffices and no
            // cross-CPU shootdown is needed.
            unsafe {
                let p = &mut *m;
                let mut physalloc = PhysPageAllocator {};
                let mut vmt = VmTraitImpl {};
                if (*p.root_table)
                    .map_to(&mut physalloc, &mut vmt, entry, va, PageSize::Page4K, RootPageTableType::User)
                    .is_err()
                {
                    failed = true;
                    break;
                }
                // In the unwind's reach before the record: a member whose
                // record cannot be had has the mapping still.
                mapped.push(m);
                // Through the log's own insert, from any CPU: it takes
                // the process table's lock and builds the member's next
                // table outside it.
                if p.mapping_log.insert(MappingRecord::at(va, pa.addr() as usize, SegKind::Bss)).is_err() {
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            // This page never published a refcount: unmap it from the
            // members that took it, drop their records, free the page.
            for &m in &mapped {
                // SAFETY: `m` is a member of the live arm (FAMILY_ARMS),
                // taken from `mapped`, the list this growth just built.
                // The VA being removed is above every member's
                // CURRENT break (breaks move only after the whole growth
                // completes, below), so no member can legitimately hold a
                // translation for it on any CPU — a wild member touching
                // it would fault-kill itself regardless — and every proc
                // switch fully invalidates the TLB at the TTBR0 write.
                unsafe {
                    let p = &mut *m;
                    let mut physalloc = PhysPageAllocator {};
                    let mut vmt = VmTraitImpl {};
                    let _ = (*p.root_table).map_to(
                        &mut physalloc,
                        &mut vmt,
                        Entry::empty(),
                        va,
                        PageSize::Page4K,
                        RootPageTableType::User,
                    );
                    p.mapping_log.remove(va);
                }
            }
            let _ = pagealloc::deallocate_physpage(pa);
            break;
        }
        share_new_user_page(pa.addr(), members.len());
        done.push((va, pa.addr()));
        va += PAGE_SIZE_4K;
    }
    let completed_all = va >= limit;
    if !completed_all {
        // Unwind the completed pages: unmap from every member and release
        // per member — each page's count runs members.len() → 0, the
        // last release freeing it.
        for &(done_va, done_pa) in &done {
            for &m in members {
                // SAFETY: a member of the live arm (FAMILY_ARMS).  As in the
                // growth arm above: done_va sits above every member's
                // CURRENT break (breaks move only after a fully
                // successful growth; this is the failure unwind), so no
                // member can legitimately hold a translation for it on
                // any CPU, and every proc switch fully invalidates the
                // TLB at the TTBR0 write — map_to's per-write invalidate
                // on this CPU covers the caller's active table.
                unsafe {
                    let p = &mut *m;
                    let mut physalloc = PhysPageAllocator {};
                    let mut vmt = VmTraitImpl {};
                    let _ = (*p.root_table).map_to(
                        &mut physalloc,
                        &mut vmt,
                        Entry::empty(),
                        done_va,
                        PageSize::Page4K,
                        RootPageTableType::User,
                    );
                    p.mapping_log.remove(done_va);
                }
                // The LAST release (count → 0) frees: the return is the
                // free verdict — ignoring it leaked every completed page
                // of a failed growth (WR-03).
                if release_user_page(done_pa) {
                    let _ = pagealloc::deallocate_physpage(PhysAddr::new(done_pa));
                }
            }
        }
        return Err("brk: out of memory");
    }
    // Move every member's break (shrink included — ends only).
    for &m in members {
        // SAFETY: as above — a member of the live arm (FAMILY_ARMS); the
        // write is a single aligned usize store that cannot
        // tear on aarch64, and every grown VA was mapped into this
        // member's table by the loop above BEFORE its break moves (the
        // family invariant), so no member's fault path can fault on a
        // VA in [old break, new break) after this store.
        unsafe {
            if let Some(segs) = (*m).segments.as_mut() {
                segs.heap.0.end = new_end;
            }
        }
    }
    Ok(())
}

/// A brk arm through an RFMEM family: the members as raw pointers, for
/// the arm's life.  Dropping it lowers [`FAMILY_ARMS`], which it raised
/// before the family was read.
pub struct FamilyArm {
    members: Vec<*mut Proc>,
}

impl FamilyArm {
    /// The members: pointers to edit through until the arm drops.
    pub fn members(&self) -> &[*mut Proc] {
        &self.members
    }

    /// Whether a break grown from `old_end` to `addr` would run into an
    /// attached segment of any member: the family's test.  Under the
    /// process table's lock, where the lists change (`sharedseg.rs`) and
    /// where the members were found; a member with no segments meets
    /// nothing.
    pub fn break_meets_a_member_segment(&self, old_end: usize, addr: usize) -> bool {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        table
            .procs
            .iter()
            .flatten()
            .filter(|p| self.members.contains(&(ptr::addr_of!(**p) as *mut Proc)))
            .any(|p| {
                p.segments.as_ref().is_some_and(|segments| {
                    port::attach::break_meets_segment(&segments.attached, old_end, addr)
                })
            })
    }
}

impl Drop for FamilyArm {
    fn drop(&mut self) {
        FAMILY_ARMS.fetch_sub(1, Ordering::Release);
    }
}

/// The proc's family siblings as raw Proc pointers (sys_brk_'s growth
/// arm edits every member), held for an arm's life.  The count goes up
/// under the registry's lock before the family is read — the order
/// `rfmem_leave` depends on (FAMILY_ARMS) — and no join is in flight
/// then (`rfmem_arm_enter`).  PROC_TABLE-brief; the caller's mutation
/// discipline (rfmem_brk_set's add-above-the-break /
/// unwound-before-break-move invariants) is what makes the raw edits
/// sound under SMP.
pub fn rfmem_family_members(family: u64) -> FamilyArm {
    rfmem_arm_enter();
    let node = LockNode::new();
    let pids: Vec<u64> = {
        let families = RFMEM_FAMILIES.lock(&node);
        families.iter().filter(|&&(f, _)| f == family).map(|&(_, pid)| pid).collect()
    };
    let table = PROC_TABLE.lock(&node);
    let mut members = Vec::new();
    for p in table.procs.iter().flatten() {
        if pids.contains(&p.pid) && p.state != ProcState::Moribund {
            members.push(ptr::addr_of!(*p) as *mut Proc);
        }
    }
    FamilyArm { members }
}

// ---------------------------------------------------------------------------
// SEMACQUIRE/SEMRELEASE (37/38) — the semaphore wait registry.
// The semaphore WORD lives in user memory (libc Lock.sem); the waiters
// are keyed by the word's PHYSICAL address so an RFMEM family — whose
// members map the same PA — contends on ONE queue, while unrelated
/// procs reusing the same VA name different PAs and never meet.
// ---------------------------------------------------------------------------

/// (word PA, waiter pid) pairs.  Small and scanned at fork/lock rates:
/// the contended-lock wait set of the whole system.
/// IrqSpinLock at LockRank::VmShared (30).
static SEM_WAITERS: IrqSpinLock<Vec<(u64, u64)>> =
    IrqSpinLock::new("sem", LockRank::VmShared, Vec::new());

/// sys_semacquire's contended arm: record the caller as a waiter on the
/// word's PA.  Idempotent (the contains check) — the acquire loop
/// RE-registers before every block: sem_wake consumes registrations as
/// it picks its wakers, so a woken waiter that loses the unit race
/// re-registers on its next block (the wakeup-loss-free shape).
pub fn sem_register_waiter(pa: u64, pid: u64) {
    let node = LockNode::new();
    let mut waiters = SEM_WAITERS.lock(&node);
    if !waiters.contains(&(pa, pid)) {
        waiters.push((pa, pid));
    }
}

/// Acquired (or erroring out): the caller leaves the wait set.  An
/// ORDER-PRESERVING remove: sem_wake picks each word's waiters in
/// registration order, and every word shares this one Vec, so
/// swap_remove (the Vec's last entry moved into the freed slot) reordered
/// OTHER words' waiters — a deregister on word A turned word B's
/// [21, 22] into [22, 21].  That broke B's FIFO wake order, and it was the
/// ~1/500 flake of the parallel sem tests (two tests' words in one Vec).
pub fn sem_deregister_waiter(pa: u64, pid: u64) {
    let node = LockNode::new();
    let mut waiters = SEM_WAITERS.lock(&node);
    if let Some(pos) = waiters.iter().position(|&e| e == (pa, pid)) {
        waiters.remove(pos);
    }
}

/// Remove up to `delta` waiters by physical word under VmShared (30), then
/// release it before taking ProcTable (50). Wake blocked processes and set
/// `wake_pending` for a registered process still between its last failed
/// attempt and `block`. Otherwise the last release could be lost. A waiter
/// that loses the race for the unit registers again.
pub fn sem_wake(pa: u64, delta: u64) {
    if delta == 0 {
        return;
    }
    let node = LockNode::new();
    let picked: Vec<u64> = {
        let mut waiters = SEM_WAITERS.lock(&node);
        let mut picked = Vec::new();
        let mut i = 0;
        while i < waiters.len() && (picked.len() as u64) < delta {
            if waiters[i].0 == pa {
                picked.push(waiters[i].1);
                waiters.remove(i);
            } else {
                i += 1;
            }
        }
        picked
    };
    if picked.is_empty() {
        return;
    }
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if picked.contains(&p.pid) {
            wake_locked(p);
        }
    }
}

/// The demand-page byte source for the image: the backing (the paqfs
/// image entry for devroot binaries; the staged whole file for devmnt
/// ones), and the image's identity (the table says where a page's bytes
/// are).  Clone for rfork (the child mirrors the parent's source handles;
/// the Mnt variant Arc-shares the staged bytes).
#[derive(Clone)]
pub struct ByteSource {
    pub backing: ByteBacking,
    /// A stable identity for the executable image: the paqfs qid
    /// mixed with the image base on devroot, a content hash on devmnt.  Two
    /// processes running the same binary share text frames under it.
    pub image_id: u32,
}

impl ByteSource {
    /// Build a byte source and derive its image identity.
    pub fn new(backing: ByteBacking) -> Self {
        let image_id = derive_image_id(&backing);
        Self { backing, image_id }
    }

    /// The pager's read path (fault.rs) — delegates to the backing.
    pub fn read_at(&self, file_off: u64, dst: &mut [u8]) -> Result<usize> {
        self.backing.read_at(file_off, dst)
    }
}

/// FNV-1a over the whole file (devmnt binaries: their staged buffer is the
/// only stable identity available).
fn content_image_id(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in bytes {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// A non-zero image identity for a backing.
fn derive_image_id(backing: &ByteBacking) -> u32 {
    let id = match backing {
        ByteBacking::Paq { dir, image } => {
            dir.qid ^ (image.as_ptr() as usize as u32).rotate_left(16)
        }
        ByteBacking::Mnt { file }
        | ByteBacking::MntProbe { file, .. }
        | ByteBacking::MntSealed { file, .. } => content_image_id(file),
        ByteBacking::MntChunked { file } => file.content_hash(),
    };
    if id == 0 { 1 } else { id }
}

/// A queued note message (delivered at the return-to-EL0 boundary).
pub struct Note {
    pub buf: [u8; ERRMAX],
    pub len: usize,
}

/// Exit/wait record slot (the exits/await path fills and consumes).
pub struct WaitRecord {
    pub pid: u64,
    pub msg: [u8; ERRMAX],
    pub msg_len: usize,
}

/// A child's parent: the parent's table slot and its pid, read together
/// where the wait record is posted (plan 09-03, the x86_64 sweep's
/// audit).  Neither names a process alone — a slot is used again once its
/// process has been swept out of it, and pids are never given twice — so
/// a child whose parent is gone finds no process here, where a pointer
/// to the slot would find the next one to occupy it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentRef {
    pub slot: u16,
    pub pid: u64,
}

impl ParentRef {
    /// The reference to `proc`.
    pub fn of(proc: &Proc) -> Self {
        ParentRef { slot: proc.table_slot, pid: proc.pid }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcState {
    Ready,
    Running,
    /// Blocked mid-syscall (AWAIT) — holds a saved kernel context
    /// (blocked_in_kernel) and resumes via the sched loop's swtch.
    Blocked,
    Moribund,
}

/// The proc owns its root table and kernel stack. Construction failure can
/// release them directly; exit defers reclamation until the scheduler has
/// switched away from both. A saved trap frame lives on that stack.
pub struct Proc {
    pub pid: u64,
    /// This proc's index in `PROC_TABLE`: its page-cache reverse-map slot
    /// (`rmap_slot`) and its kernel-stack window's (kstack.rs).  A slot
    /// names one process at a time: it is used again only after the exit
    /// sweep took the last one out (`free_dead_slot`), with every
    /// reverse-map entry of that one already removed.
    pub table_slot: u16,
    pub name: Vec<u8>,
    pub state: ProcState,
    /// The cross-CPU wake flag (SMP-03, D-22, Pitfall 4): a waker
    /// publishes `true` (Release) inside its PROC_TABLE critical section
    /// together with the wake-condition mutation and the Blocked→Ready
    /// transition; `block()` consumes it (`swap(false, AcqRel)`) under
    /// the same lock before marking Blocked, returning without sleeping
    /// when a wake already landed.  `prepare_block_current()` (the arch
    /// half of `port::smp::prepare_block()`) clears it before a
    /// subsystem-lock registration.  Per proc (not per CPU): the flag
    /// travels with the proc whichever CPU it blocks on.
    pub wake_pending: AtomicBool,
    /// True while a CPU owns this proc's kernel stack (and, for a proc
    /// parked mid-syscall, its saved kernel context): set by the cpu
    /// that starts the proc (pick_next / activate_first), cleared ONLY
    /// by that cpu's sched-loop release step — which runs on the
    /// scheduler stack, i.e. after the cpu has left the proc's kstack.
    ///
    /// The invariant `pick_next` enforces: a proc is never started on a
    /// cpu while `on_cpu` is set, so two cpus can never share one
    /// kernel stack.  This is the HVF `-smp 2` fork/exec-sweep
    /// corruption's root-cause fix: `reschedule` used to publish a
    /// preempted proc Ready + enqueued while the preempting cpu still
    /// ran on its kstack (through the `sched: switch` console print, a
    /// long window on real hardware), so a sibling cpu could steal it
    /// and take a trap on the same stack — overlapping kernel frames,
    /// a corrupted console MCS queue, and the observed `paqfs...s`
    /// deadlock.  The block() window (a wake readying a proc whose cpu
    /// has not yet reached its swtch) is covered by the same token.
    pub on_cpu: AtomicBool,
    /// Depth of this process's waits for a free frame. Reclaim gives its accessed
    /// pages a second chance so a faulting thread can make progress instead of
    /// trading its text page for the faulting page. Only the owner updates this
    /// advisory counter.
    pub frame_wait: AtomicUsize,
    /// Exclusive upper bound of this proc's guarded kernel-stack window.
    pub kstack_top: usize,
    /// Physical frames in window order. Construction records even the first
    /// frame, which has no stack leaf, so the reap can release the entire set.
    pub kstack_pas: [u64; KSTACK_PAGES],
    /// Per-process root page table (one pagealloc'd page, recursive slot-511
    /// self-entry written at construction).  NEVER the vm.rs user-table
    /// static singleton — one shared table would give every process the same
    /// address space.
    pub root_table: *mut RootPageTable,
    /// fd group: the slots live in a SHAREABLE
    /// group object (the donor's Fgrp; fdgrp.rs) behind the mcslock
    /// idiom, so rfork's fd semantics are real per fork(2)/sysproc.c:
    /// RFPROC with NEITHER RFFDG nor RFCFDG SHARES this handle (Arc
    /// clone); RFFDG gives the child a fresh table COPIED slot-by-slot
    /// (pipe chans clone their Arc — the same queue); RFCFDG a fresh
    /// EMPTY table.  (libc
    /// fork() = rfork(RFPROC|RFFDG|RFREND) = COPY, which connectembed's
    /// dup/close choreography requires.)  fd 0/1/2 are devcons chans,
    /// preopened at construction (Plan 9 convention).  The group
    /// Lock is a LEAF (syscall context only, briefly; never from IRQ
    /// context, never held across a blocking pipe op — the ops ride
    /// op-references, fdgrp.rs). On exit, `release_fd_group` claims the
    /// final strong reference and closes the drained channels unlocked.
    pub fd_group: Arc<Lock<FdGroup<MAX_FDS>>>,
    /// User mappings, exec/fault-appended — rfork-copy/exit-free walk this.
    /// The proc's user mappings, by page: a growing TPHT in frames
    /// (`maplog.rs`), found by address.
    pub mapping_log: MappingLog,
    /// The a.out-derived VA map; None until exec.
    pub segments: Option<Segments>,
    /// paqfs byte source for demand page-in; None until exec.
    pub text_source: Option<ByteSource>,
    /// Monotonic per-proc exec generation.  Mixed into the untouched-data
    /// page-cache key so a re-exec of the same binary never aliases a dead
    /// image's cached frame (MEM-15/MEM-16).
    pub exec_gen: u32,
    /// The stashed trap frame on this proc's kernel stack (the forkret seed
    /// at exec; trap save/restore rides it from then on).  Read by the
    /// CURFRAME reload at trap return — written by the scheduler's locked
    /// swap and by reschedule's stash.
    pub frame: *mut TrapFrame,
    /// Kernel-context switch state — valid only while blocked_in_kernel
    /// (sched() saved it mid-syscall); the sched loop swtch'es it
    /// back in.  Preempted-at-EL0 procs carry no kernel context — they
    /// resume through the CURFRAME/trap_return path only.
    pub context: swtch::Context,
    /// True while `context` holds a live saved kernel context (the proc
    /// blocked mid-syscall).  The sched loop resumes such procs via swtch;
    /// every other Ready proc resumes via trap_return on `frame`.
    pub blocked_in_kernel: bool,
    /// True for a kernel-only process created via [`kproc_create`] (MEM-20,
    /// D-05/D-16): no user mappings, no fds, no segments, never enters EL0.
    pub is_kproc: bool,
    /// The user FP/SIMD state (q0-q31, FPCR, FPSR) while the proc does
    /// not own the registers; stale while it does (fpu.rs's LIVE_OWNER
    /// invariant).  Installed at every switch-in (activate_first,
    /// pick_next, reschedule), parked at every switch-out (sched,
    /// reschedule) and by a kernel SIMD section; rfork seeds a child's
    /// from the parent's current state, exec zeroes it.
    pub fpsave: crate::fpu::FpState,
    /// The interrupted code's FP/SIMD state while a note handler runs
    /// (the donor's notify-time fpsave): trap.rs's deliver_notes records
    /// it, NOTED's NCONT/NRSTR put it back, so a handler that uses FP
    /// cannot clobber the code it interrupted.  Meaningful only while
    /// note_ureg != 0.
    pub note_fpsave: crate::fpu::FpState,
    /// The rfork parent, by table slot and pid — EXITS posts its wait
    /// record there.  `None` for the staged init and for the churn
    /// driver's first proc (their exits post nothing).
    pub parent: Option<ParentRef>,
    /// Who waits for this proc's exit through `#p/<pid>/ctl`'s
    /// `waitstop` (plan 09-13, ported here by plan 09-14): the waiter's
    /// table slot and pid, kept as a parent's are.  `None` for none —
    /// and taken by the exit that wakes it.
    pub exit_waiter: Option<ParentRef>,
    /// rfork'd children not yet reaped by AWAIT (live or with a pending
    /// wait record) — AWAIT's block-vs-"no children" pivot.  RFNOWAIT
    /// children are excluded: they post no record and are
    /// invisible to AWAIT, donor-style.
    pub children_live: usize,
    /// rfork(RFNOWAIT) child: EXITS posts no wait record and wakes nobody.
    pub nowait: bool,
    pub note_queue: VecDeque<Note>,
    pub notify_handler: Option<u64>,
    /// The saved-Ureg user VA of the most recently delivered note (
    /// donor `up->noteureg`): set by trap.rs's deliver_notes, which also
    /// writes the previous value into the word just below the new saved
    /// Ureg (the donor's chain); NOTED NCONT/NRSTR pop back through that
    /// word, NSAVE keeps it (a later NRSTR returns through it).  0 = no
    /// saved Ureg.
    pub note_ureg: u64,
    /// The donor's `up->notified`: a note handler is running, so further
    /// notes stay queued.  Set at delivery; NOTED's NCONT/NRSTR/NSAVE
    /// clear it (NSAVE re-enables notes inside its trampoline).
    pub notified: bool,
    /// The writable stack extent the last delivered note frame rests in
    /// (PROC-04): NOTED reads the saved Ureg only from this band, so a
    /// tampered `note_ureg` cannot name memory off the stack.  `None`
    /// until a delivery, and reset by exec.
    pub note_stack: Option<notes::StackRange>,
    /// The last delivered note's bytes (donor `up->lastnote`) —
    /// NOTED's NDFLT arm exits with this message.
    pub last_note: [u8; ERRMAX],
    pub last_note_len: usize,
    /// Posted child-exit records (one per exited child, consumed by
    /// AWAIT in post order).
    pub wait_records: VecDeque<WaitRecord>,
    pub errstr: [u8; ERRMAX],
    /// The namespace group handle (the mount table; pgrp.rs).
    /// rfork flag semantics per fork(2): RFPROC with NEITHER RFNAMEG nor
    /// RFCNAMEG shares this handle (Arc clone); RFNAMEG deep-copies
    /// (pgrpcpy); RFCNAMEG starts clean (the newns wipe).
    /// The Lock serializes bind/unmount against namec walks; taken only
    /// from syscall context, briefly, never from IRQ context.
    pub pgrp: Arc<Lock<Pgrp>>,
    /// The environment group handle (devenv.rs).  rfork
    /// flag semantics per fork(2) + 9k sysproc.c: RFPROC with NEITHER
    /// RFENVG nor RFCENVG SHARES this handle (Arc clone); RFENVG
    /// deep-copies (envcpy); RFCENVG starts EMPTY.  (fork(2)/sysproc.c
    /// govern the two flags.)
    /// The Lock serializes setenv/create against reads; a LEAF lock
    /// (syscall context only, never IRQ context).
    pub env_group: Arc<Lock<EnvGroup>>,
    /// The process root and current-directory chans (donor up->slash /
    /// up->dot).  exec_bootstrap sets both to the devroot attach before the
    /// first EL0 entry; rfork inherits (value-dup); exec preserves them
    /// (Plan 9 convention).  None only pre-exec.
    pub slash: Option<Chan>,
    pub dot: Option<Chan>,
    /// The note-group id — the donor's `noteid` (9k
    /// portdat.h: "equivalent of note group").  A FRESH group id is
    /// assigned at construction (donor newproc's incref(&noteidalloc));
    /// rfork(RFPROC) WITHOUT RFNOTEG has the child INHERIT the parent's
    /// group (9k sysproc.c:183 `if((flag&RFNOTEG) == 0) p->noteid =
    /// up->noteid`), and non-RFPROC rfork(RFNOTEG) re-groups the CALLER
    /// (init's fexec child does this before exec'ing rc — the shell's
    /// console-DEL interrupts never reach init).  The console DEL posts
    /// "interrupt" to the console readers' groups via
    /// post_note_group_of_members (devcons.rs's foreground-group scoping).
    pub noteid: u64,
    /// True while the proc is parked in a devcons read
    /// (set/cleared by the cons_block_current hook around block()).  The
    /// tick's cons_input_wake readies cons-waiting Blocked procs when the
    /// PL011 RX ring holds bytes; the reader's post-wake drain re-checks
    /// (a spurious wake re-blocks).
    pub cons_waiting: bool,
    /// Sleep deadline on the 1 kHz clock, or zero when not sleeping.
    pub sleep_until: u64,
    /// sys_alarm's expiry deadline in TICKS (0 = disarmed — the
    /// donor's up->alarm; alarm(0) clears, a fresh arm replaces).  On
    /// expiry tick_timeouts posts the "alarm" note (donor alarmkproc's
    /// postnote arm) and disarms.
    pub alarm_at: u64,
    /// The exec-recorded argv — NUL-joined, bounded at
    /// ARGV_CAP (the donor's `p->args`; the truncation rule is
    /// documented on record_argv).  exec.rs's install_image fills it at
    /// EVERY exec (the bootstrap exec_into and exec_replace paths share
    /// install_image), replacing the prior image's record; a proc that
    /// never exec'd has an EMPTY record, so devproc's /proc/N/args reads
    /// EOF, never garbage (ps.c's Noargs arm).  rfork does NOT inherit
    /// it (a fork child's args are empty until its own exec — donor
    /// newproc shape).
    pub argv: Vec<u8>,
    /// Priority set via the process's `pri N` control file. Recorded for
    /// reporting; the round-robin scheduler does not use it.
    pub pri: u32,
    /// Records a `private` control write; the flag alone enforces no access check.
    pub privatemem: bool,
    /// `rfork(RFNOLEGACY)` (D-10): inherited across rfork, preserved
    /// across exec.  A flagged process may not walk, open, bind or mount
    /// a chan whose `untrusted_wire` is set.
    pub no_legacy: bool,
    /// The rendezvous group handle (port::rendez; 9k's Rgrp).  rfork
    /// flag semantics per fork(2)/9k sysproc.c: RFPROC WITH RFREND gives
    /// the child a FRESH empty group; WITHOUT it the child SHARES this
    /// handle (Arc clone); the non-RFPROC RFREND arm re-groups the
    /// CALLER (rfork_rendez_split).  rendezvous(34) parks/searches the
    /// group's sleeper table — measured into the dispatch set by the
    /// 06-07 tier-1 trace (hfactotum's libthread start).  The Lock is a
    /// LEAF (syscall context only, briefly; never IRQ context, dropped
    /// before the block's block()).
    pub rgrp: Arc<Lock<RendezGroup>>,
    /// The value a rendezvous peer left for us (9k's up->rendval): the
    /// second caller by tag overwrites it before readying us; our own
    /// stored offer rides the group's sleeper entry.
    pub rendval: u64,
    /// The RFMEM family id (the donor's shared-segment group — see
    /// RFMEM_FAMILIES).  Some only after an RFMEM rfork (the parent's
    /// existing family joined, or a fresh family founded); None at
    /// construction, after exec/exit (free_user_mappings dissolves the
    /// membership), and for every non-RFMEM fork child.
    pub rfmem_family: Option<u64>,
    /// `#p` `dirtylog on` armed software dirty tracking.
    pub dirty_tracking: AtomicBool,
    /// Dirty-harvest generation (`DirtyMapHeader.generation`).
    pub dirty_generation: AtomicU32,
    /// Address-space layout epoch (`DirtyMapHeader.mm_epoch`), bumped by
    /// `dirtylog on`.
    pub mm_epoch: AtomicU64,
    /// `#p` `freeze` state (`proc_mig::FROZEN_*`): 0 none, 1 parked by
    /// freeze (thaw wakes), 2 already blocked, 3 running (the preemption
    /// release parks it).
    pub frozen: AtomicU8,
    /// A frozen process parked with `blocked_in_kernel == false`.
    pub freeze_interrupt: AtomicBool,
    /// A console read unwound by a freeze: the syscall restarts at EL0.
    pub freeze_restart: bool,
    /// Remaining sleep time recorded when a freeze interrupt wakes `sleep`.
    pub sleep_rem_ms: u64,
    /// True while blocked inside `sys_sleep`.
    pub in_sleep: bool,
    /// Migration target container: frozen before `commit_mig_container`.
    pub is_mig_container: bool,
    /// Sealed lazy-decrypt pages staged for a migration container.
    pub mig_aead_stage: Option<Arc<Lock<crate::proc_mig::MigAeadStageTable>>>,
    /// Dirty segment descriptors installed for a migration container.
    pub mig_segments: Option<Vec<port::migration_wire::DirtySegmentDesc>>,
    /// An `rfork(RFSTACK)` made this proc's stack-segment
    /// pages one frame in two tables — its child's, or its parent's: the
    /// pager never swaps a `Stack` page of this proc while the flag
    /// stands (the copy a swap frees would be one sharer's mapping of
    /// another's page).  Set on both at the fork, cleared at exec and
    /// never at a child's exit: a page left to one holder is only the
    /// poorer for never being swapped.
    pub(crate) stack_shared: bool,
    /// Private address-space id for swapped private pages.
    pub(crate) private_space: Option<port::swapindex::SpaceId>,
    /// Shared address-space id for RFMEM-shared `Data`/`Bss` pages.
    pub(crate) shared_data_space: Option<port::swapindex::SpaceId>,
    /// The proc's user (donor `up->user`): seeded `glenda` at
    /// construction, fork-copied, served by #c/user through the devcons
    /// hooks, and MUTATED by devcap's capuse success path (the donor's
    /// `kstrdup(&up->user, to)`).  No trailing newline (the readstr
    /// serve rule).  An owned Vec per proc — fork copies, never shares.
    pub user: Vec<u8>,
    /// The donor's `Proc_exitme` after a `kill` ctl: the next note
    /// delivery exits with `sys: killed`, handler or not.
    pub killed: bool,
}

impl Proc {
    fn new(
        pid: u64,
        table_slot: u16,
        name: &str,
        kstack_top: usize,
        kstack_pas: [u64; KSTACK_PAGES],
        root_table: *mut RootPageTable,
    ) -> Proc {
        let mut proc = Proc {
            pid,
            table_slot,
            name: Vec::new(),
            state: ProcState::Ready,
            wake_pending: AtomicBool::new(false),
            on_cpu: AtomicBool::new(false),
            frame_wait: AtomicUsize::new(0),
            kstack_top,
            kstack_pas,
            root_table,
            fd_group: Arc::new(Lock::new("fdgrp", FdGroup::new())),
            mapping_log: MappingLog::new(),
            segments: None,
            text_source: None,
            exec_gen: 0,
            frame: ptr::null_mut(),
            context: swtch::Context {
                x19: 0,
                x20: 0,
                x21: 0,
                x22: 0,
                x23: 0,
                x24: 0,
                x25: 0,
                x26: 0,
                x27: 0,
                x28: 0,
                x29: 0,
                x30: 0,
                sp: 0,
                spsr: 0,
            },
            note_queue: VecDeque::with_capacity(NOTE_QUEUE_CAP),
            notify_handler: None,
            note_ureg: 0,
            notified: false,
            note_stack: None,
            last_note: [0; ERRMAX],
            last_note_len: 0,
            blocked_in_kernel: false,
            is_kproc: false,
            fpsave: crate::fpu::FpState::ZERO,
            note_fpsave: crate::fpu::FpState::ZERO,
            parent: None,
            exit_waiter: None,
            children_live: 0,
            nowait: false,
            wait_records: VecDeque::new(),
            errstr: [0; ERRMAX],
            pgrp: Arc::new(Lock::new("pgrp", Pgrp::new())),
            // Fresh EMPTY env group at construction; the first
            // proc's SEEDED root group is assigned by exec_bootstrap
            // (the slash/dot seeding's twin), and rfork derives every
            // later group from its parent.
            env_group: Arc::new(Lock::new("env", EnvGroup::new())),
            slash: None,
            dot: None,
            // A fresh note group per proc (donor newproc's
            // incref(&noteidalloc)); rfork may overwrite with the parent's.
            noteid: NEXT_NOTEID.fetch_add(1, Ordering::Relaxed),
            cons_waiting: false,
            sleep_until: 0,
            alarm_at: 0,
            argv: Vec::new(),
            pri: 0,
            privatemem: false,
            no_legacy: false,
            rgrp: Arc::new(Lock::new("rendez", RendezGroup::new())),
            rendval: 0,
            rfmem_family: None,
            dirty_tracking: AtomicBool::new(false),
            dirty_generation: AtomicU32::new(0),
            mm_epoch: AtomicU64::new(1),
            frozen: AtomicU8::new(0),
            freeze_interrupt: AtomicBool::new(false),
            freeze_restart: false,
            sleep_rem_ms: 0,
            in_sleep: false,
            is_mig_container: false,
            mig_aead_stage: None,
            mig_segments: None,
            stack_shared: false,
            private_space: None,
            shared_data_space: None,
            // The donor seeds the first proc's user from eve (k10
            // main.c: `kstrdup(&p->user, eve)`); r9's sane-default era
            // seeds glenda directly — every #c/user consumer (init's
            // readenv, devcap's eve gate) sees the same bytes the
            // const-serve era produced.
            user: b"glenda".to_vec(),
            killed: false,
        };
        proc.set_name(name);
        proc
    }

    /// Set the name, whole up to `KNAMELEN`.  Past the bound the cut
    /// steps back to a character boundary, so the name still reads as
    /// itself.
    pub fn set_name(&mut self, name: &str) {
        self.name.clear();
        self.name.extend_from_slice(&name.as_bytes()[..name.floor_char_boundary(KNAMELEN)]);
    }

    /// The process's name as a string (a non-UTF-8 byte reads as "?").
    pub fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("?")
    }

    /// Which swap [`SpaceId`] owns a page of `kind` in this process (`Data`/`Bss`
    /// use `shared_data_space` when in an RFMEM family so sibling stacks at the
    /// same VA never collide; plan 17-02, Task 8).
    pub(crate) fn swap_space_for(&self, kind: SegKind) -> Option<port::swapindex::SpaceId> {
        if matches!(kind, SegKind::Data | SegKind::Bss) && self.shared_data_space.is_some() {
            self.shared_data_space
        } else {
            self.private_space
        }
    }

    /// Record the exec argv (NUL-joined, the donor's
    /// `p->args` shape) for devproc's /proc/N/args.  Called by exec.rs's
    /// install_image at EVERY exec (both paths share it), replacing the
    /// prior image's record.  Truncation rule:
    /// args append NUL-terminated while the result stays ≤ ARGV_CAP; the
    /// first arg that would overflow ends the record (the argv tail is
    /// dropped, never half-written — except a FIRST arg longer than
    /// ARGV_CAP-1, which is byte-truncated to fit with its terminator).
    pub fn record_argv(&mut self, args: &[&[u8]]) {
        self.argv.clear();
        for (i, a) in args.iter().enumerate() {
            if self.argv.len() + a.len() + 1 > ARGV_CAP {
                if i == 0 {
                    // A single oversize first arg: keep ARGV_CAP-1 bytes.
                    self.argv.extend_from_slice(&a[..ARGV_CAP - 1]);
                    self.argv.push(0);
                }
                break;
            }
            self.argv.extend_from_slice(a);
            self.argv.push(0);
        }
    }

    /// Seed stdin, stdout and stderr with console channels.
    fn preopen_cons_fds(&mut self) {
        use port::dat::{DEV_CONS, OREAD, OWRITE};
        // Qid path 1 identifies the console file.
        let cons_qid = port::dat::Qid { path: 1, vers: 0, typ: 0 };
        let node = LockNode::new();
        let mut g = self.fd_group.lock(&node);
        for (slot, mode) in [(0, OREAD), (1, OWRITE), (2, OWRITE)] {
            let mut c = Chan::new(DEV_CONS, cons_qid, mode);
            c.mark_open();
            g.store(slot, c);
        }
    }

    // -------------------------------------------------------------------
    // fd ops (fdgrp.rs's header): an op on an open fd rides an
    // op-reference and the slot keeps its chan (fd_op_ref/fd_op_done), so
    // a blocking pipe op never holds the group lock.  fd_take/fd_store
    // are close's pop and the two syscalls that transform a chan in
    // place, fversion and mount (move semantics, no open-count
    // effects); ref_clone is the reference-creating dup (Chan::dup's
    // pipe rule); close dispatch (namec::close_chan) fires when an open
    // chan leaves a slot.
    // -------------------------------------------------------------------

    /// Take the chan OUT of fd's slot (close, and the checkout of the
    /// two syscalls that transform a chan).  None for
    /// out-of-range/closed (callers map that to errstr + -1).
    pub fn fd_take(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).take(fd)
    }

    /// Put a checked-out chan BACK (fversion's and mount's return
    /// half).  A slot occupied meanwhile — a sibling thread's open or
    /// dup landed in it while it stood empty — has that chan
    /// close-dispatched defensively, and the anomaly is logged, loudly.
    pub fn fd_store(&mut self, fd: u64, c: Chan) {
        let node = LockNode::new();
        if let Some(evicted) = self.fd_group.lock(&node).store(fd, c) {
            println!("proc: fd {fd} occupied at write-back — closing the evicted chan");
            port::namec::close_chan(&evicted);
        }
    }

    /// A REFERENCE clone of the chan at fd (Chan::dup — an open pipe
    /// end's count bumps).  sys_dup / devsrv's store / devdup's resolve
    /// ride this.
    pub fn fd_ref_clone(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).ref_clone(fd)
    }

    /// The transient op-reference pair for the syscalls that operate on
    /// an open fd (pread/pwrite, fstat/fwstat/seek): the slot keeps its
    /// chan (a sibling thread's concurrent op on the same fd never sees
    /// an emptied slot, and no sibling's install lands in it) and the op
    /// rides a clone that holds only a devip conv reference.  fdgrp.rs's
    /// op_ref/op_finish.
    pub fn fd_op_ref(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).op_ref(fd)
    }

    /// The op-ref's return half (offset merge + release); a device whose
    /// fds closed mid-op runs its last close here, after the lock.
    pub fn fd_op_done(&mut self, fd: u64, c: Chan) {
        let c = {
            let node = LockNode::new();
            self.fd_group.lock(&node).op_finish(fd, c)
        };
        c.release_op_open();
    }

    /// The chan's walked path at fd (sys_fd2path's source) — a read, not
    /// a checkout.
    pub fn fd_path(&mut self, fd: u64) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.fd_group.lock(&node).get(fd).map(|c| c.path.clone())
    }

    /// Install `c` at the lowest free slot.  On a full table the chan is
    /// close-dispatched HERE (an opened-but-never-installed pipe end's
    /// count must not leak) and None returns — the caller names the
    /// error ("open: no free fd" etc.).
    pub fn fd_install_lowest(&mut self, c: Chan) -> Option<u64> {
        let mut c = Some(c);
        let fd = port::fdgrp::install_lowest(&self.fd_group, &mut c);
        if let Some(c) = c {
            port::namec::close_chan(&c);
        }
        fd
    }

    /// sys_dup's onto-arm: install `c` at `fd`, returning the EVICTED
    /// chan for the caller to close (the donor's "close after dup'ing,
    /// so date > #d/1 works" — the swap happens first).  An out-of-range
    /// target close-dispatches `c` HERE (same leak rule) and returns
    /// None (the caller names the error).
    pub fn fd_install_at(&mut self, fd: u64, c: Chan) -> Option<Option<Chan>> {
        install_fd_at(&self.fd_group, fd, c)
    }

    /// sys_pipe's pair (donor newfd2): the two lowest free slots found
    /// AND filled under the one lock.  The table is a family's threads'
    /// one, so slots found under one lock and filled under another were
    /// free to a sibling's open or dup in between — that chan was then
    /// replaced without a close, and its fd named a pipe end (a
    /// one-slot table still fails the pipe without consuming an fd).  On
    /// a table without two free slots both chans are close-dispatched
    /// HERE, after the lock (an opened-but-never-installed end's count
    /// must not leak), and None returns.
    pub fn fd_install_pair(&mut self, c0: Chan, c1: Chan) -> Option<(usize, usize)> {
        let (mut e0, mut e1) = (Some(c0), Some(c1));
        let pair = port::fdgrp::install_pair(&self.fd_group, &mut e0, &mut e1);
        // Refused: each Option still holds its end.  Close-dispatched
        // here, the lock gone.
        if let Some(end) = e0.take() {
            port::namec::close_chan(&end);
        }
        if let Some(end) = e1.take() {
            port::namec::close_chan(&end);
        }
        pair
    }

    /// Store the NUL-terminated error returned through ERRSTR alongside a
    /// syscall's -1 result. Reserve the last byte for the terminator.
    pub fn set_errstr(&mut self, msg: &str) {
        let bytes = msg.as_bytes();
        let n = bytes.len().min(ERRMAX - 1);
        self.errstr = [0; ERRMAX];
        self.errstr[..n].copy_from_slice(&bytes[..n]);
    }

    /// Copy pre-formatted `Words` straight into the proc's errstr buffer.
    pub fn set_errstr_words(&mut self, words: &port::errstr::Words) {
        self.errstr = words.to_buf();
    }

    /// Check overflow and segment coverage only. Adjacent extents may cover one
    /// buffer, and an empty buffer needs no mapping. `_writable` is ignored.
    /// `usermem` calls `fault::ensure_user_resident` to check write access,
    /// promote clean data and page in cold buffers before pinning each frame.
    pub fn validate_user_range(&self, va: u64, len: u64, _writable: bool) -> Result<()> {
        let Some(end) = va.checked_add(len) else {
            return Err("user range overflows");
        };
        if len == 0 {
            return Ok(());
        }
        let Some(segs) = &self.segments else {
            return Err("proc has no segments");
        };
        if segs.covers(va as usize, end as usize) { Ok(()) } else { Err("bad user address") }
    }

    /// Reverse maps use the table slot, not the low 16 bits of the pid. Reuse
    /// follows removal of the old process's reverse mappings.
    pub fn rmap_slot(&self) -> u16 {
        self.table_slot
    }

    /// EXEC/EXITS: unmap and free every user mapping (the
    /// mapping_log walk), then drop the segment map and the demand-page
    /// byte source.  Each leaf entry is cleared BEFORE its phys page goes
    /// back to the allocator — a stale translation pointing at a recycled
    /// page would be silent corruption.  map_to's per-write TLB invalidate
    /// covers the removal.  The caller's TTBR0 is this table (EXEC/EXITS
    /// run in the proc's syscall context), and map_to's dance edits active
    /// and inactive tables alike.
    ///
    /// A frame still owned by `palloc.hash` (shared text or a cached
    /// untouched data page) is NOT returned to the allocator — the cache may
    /// hand the same frame to another process, and the live evictor is the
    /// only path that frees it.  The proc's reverse-map entries are removed.
    /// A written data page left the cache at its first write, so it is the
    /// proc's, and is freed here like any private page.
    pub fn free_user_mappings(&mut self) {
        // DIST-16: drop this process's sealed exec pages from the pager
        // registry first.  The pagers' frames that a mapping owns are freed
        // by the walk below; frames still sealed are released at pager drop.
        port::pager_bridge::unregister_process(self.pid);
        // An RFMEM member leaves its family BEFORE anything of its address
        // space goes, and waits the brk arms out (FAMILY_ARMS): a brk on a
        // sibling CPU edits the members through pointers, without the
        // process table's lock, and must find this one whole until it is
        // done.  The pages themselves are released by the refcount pivot
        // below.
        if rfmem_leave(self) {
            rfmem_wait_arms();
        }
        // The stack pages go with the rest: what an exec seeds next are
        // this image's alone (RFSTACK, `Proc::stack_shared`).
        self.stack_shared = false;
        crate::sharedseg::wait_ops_idle_for_segments(self.segments.as_ref());
        // The log leaves the proc first, under PROC_TABLE: brk's family
        // arm and the evictor on another CPU reach a log through the
        // table, so once this returns nobody else can be in the old one,
        // and they must find this one empty while its frames go back.
        // The taken log drops, and frees them, at the end of the walk.
        let records = self.mapping_log.take();
        let slot = self.rmap_slot();
        let cache = crate::pagealloc::page_cache();
        let image_id = self.text_source.as_ref().map(|source| source.image_id);
        let segments = self.segments.as_ref();
        records.for_each(|rec| {
            if rec.size == port::mem::PAGE_SIZE_2M {
                unmap_user_2m(self.root_table, rec.va);
                if release_user_page(rec.phys as u64)
                    && let Err(err) =
                        pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                {
                    println!("proc: deallocate user block {:#x}: {err:?}", rec.phys);
                }
                return;
            }
            let cached = frame_is_cached(segments, image_id, self.pid, self.exec_gen, &rec);
            // SAFETY: self.root_table names this proc's pagealloc'd root
            // table (the construction invariant) — written through its
            // KZERO+PA alias.  The table is the CURRENT proc's, active on
            // this CPU only (a proc is current on exactly one CPU at a
            // time — the scheduler's locked swap moves it), and map_to's
            // per-write TLB invalidate covers this CPU's TLB.
            unsafe {
                let mut physalloc = PhysPageAllocator {};
                let mut vmt = VmTraitImpl {};
                (*self.root_table)
                    .map_to(
                        &mut physalloc,
                        &mut vmt,
                        Entry::empty(),
                        rec.va,
                        PageSize::Page4K,
                        RootPageTableType::User,
                    )
                    .unwrap_or_else(|err| {
                        panic!("proc: user unmap failed at {:#x}: {err:?}", rec.va)
                    });
            }
            // RFMEM: an RFMEM-shared page's leaf is cleared above, but the
            // PHYS page goes back to the allocator only when this release
            // is the last sharer's (the donor's Segment `ref` hitting 0);
            // siblings keep mapping it until their own exit/exec.
            if !cached && release_user_page(rec.phys as u64) {
                if let Err(err) =
                    pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
                {
                    println!("proc: deallocate user page {:#x}: {err:?}", rec.phys);
                }
            }
        });
        drop(records);
        // The entries go AFTER the walk, and that order is the evictor's:
        // while a record of this proc's is gone but its entry remains, the
        // evictor keeps the frame; with the last entry gone the frame is
        // reclaimed as unmapped.  A frame still cached above was NOT freed
        // here, so exactly one of this path and the evictor frees a frame.
        if let Some(cache) = cache {
            cache.remove_proc_rmaps(slot);
        }
        // Detach and invalidate the user half before recycling intermediate tables.
        // Exec reuses the root; exit defers its release. Host mocks can have no
        // root.
        if !self.root_table.is_null() {
            // SAFETY: `self.root_table` names this proc's pagealloc'd root
            // table (the construction invariant), and this runs on the
            // proc's own cpu (exit and exec do) — the one whose TTBR0 names it.
            unsafe {
                (*self.root_table).free_user_tables(&mut |pa| {
                    if let Err(err) = pagealloc::deallocate_physpage(pa) {
                        println!("proc: deallocate user table {:#x}: {err:?}", pa.addr());
                    }
                });
            }
        }
        self.segments = None;
        self.text_source = None;
        crate::swap_arch::release_proc_spaces(self);
    }

    /// The records of the pages in `[start, end)`, each off the log — the
    /// pages `segdetach` names, `segfree`'s span, or those of an attached
    /// segment an exec leaves in place.  A page not resident has none.
    /// Their leaves and frames are the caller's to deal with.
    fn take_records(&mut self, start: usize, end: usize) -> Vec<MappingRecord> {
        let mut records = Vec::new();
        let mut va = start;
        while va < end {
            if let Some(rec) = self.mapping_log.remove(va) {
                records.push(rec);
            }
            va += PAGE_SIZE_4K;
        }
        records
    }

    /// Release the frames of the records in `[start, end)` — `segdetach`'s
    /// whole segment, or `segfree`'s span — each leaf cleared before its
    /// frame goes back (a shared segment's through the RFMEM pivot: the
    /// last sharer frees).  The caller has checked that every record in
    /// the span is a zero-filled page's; pages not resident have nothing
    /// to release.  How many pages went back.
    pub fn release_pages(&mut self, start: usize, end: usize) -> usize {
        crate::swap_arch::drain_proc_span(self, start, end);
        let records = self.take_records(start, end);
        let mut released = 0usize;
        for rec in &records {
            if rec.size == port::mem::PAGE_SIZE_2M {
                unmap_user_2m(self.root_table, rec.va);
                if release_user_page(rec.phys as u64)
                    && let Err(err) =
                        pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                {
                    println!("proc: deallocate user block {:#x}: {err:?}", rec.phys);
                }
                released += port::palloc::FRAMES_PER_BLOCK;
                continue;
            }
            unmap_user(self.root_table, rec.va);
            self.reclaim_emptied_l3(rec.va);
            if release_user_page(rec.phys as u64)
                && let Err(err) = pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
            {
                println!("proc: deallocate user page {:#x}: {err:?}", rec.phys);
            }
            released += 1;
        }
        released
    }

    /// Give back the Level 3 table that releasing `va` may have
    /// emptied — a demoted window's is one — on the release paths alone: a
    /// window whose leaves the pager paged out keeps its table until its
    /// pages come back or go.  The first look takes no lock; the unlink is
    /// made under `PROC_TABLE`, which every walker of these tables on
    /// another CPU holds; the page goes back after the lock.  A host test
    /// has no page tables, and nothing is reclaimed there.
    fn reclaim_emptied_l3(&mut self, va: usize) {
        // SAFETY: `self.root_table` names the current proc's root table (the
        // construction invariant); the walkers take what the edit needs
        // themselves, as `unmap_user` does.
        let root = unsafe { &mut *self.root_table };
        if root.with_user_l3_table_mut(va, |l3| l3.entries.iter().all(|e| !e.valid())) != Some(true) {
            return;
        }
        let l3 = {
            let node = LockNode::new();
            let _table = PROC_TABLE.lock(&node);
            let saved_irq = port::smp::irq_save_disable();
            let mut vmt = VmTraitImpl {};
            let l3 = root.reclaim_empty_l3(&mut vmt, RootPageTableType::User, va);
            port::smp::irq_restore(saved_irq);
            l3
        };
        if let Some(pa) = l3
            && let Err(err) = pagealloc::deallocate_physpage(pa)
        {
            println!("proc: deallocate emptied l3 table {:#x}: {err:?}", pa.addr());
        }
    }

    /// Exec's first half for the attached segments a new image leaves in
    /// place: their records come off the log and their
    /// leaves out of the table — the FRAMES STAY — so `free_user_mappings`
    /// frees everything else and never sees them.  The records, to map
    /// again once the new image's tables stand (`remap_attached_pages`).
    pub fn detach_attached_pages(&mut self, kept: &[AttachedSeg]) -> Vec<MappingRecord> {
        let mut records = Vec::new();
        for seg in kept {
            for rec in self.take_records(seg.base, seg.top) {
                if rec.size == port::mem::PAGE_SIZE_2M {
                    unmap_user_2m(self.root_table, rec.va);
                } else {
                    unmap_user(self.root_table, rec.va);
                }
                records.push(rec);
            }
        }
        records
    }

    /// Give back the frames of records `detach_attached_pages` took out,
    /// for an exec that failed after the old image was freed: the dying
    /// process's teardown will not see them (they are off its log).
    pub fn free_detached_pages(&mut self, records: &[MappingRecord]) {
        for rec in records {
            if release_user_page(rec.phys as u64) {
                if rec.size == port::mem::PAGE_SIZE_2M {
                    if let Err(err) =
                        pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                    {
                        println!("proc: deallocate user block {:#x}: {err:?}", rec.phys);
                    }
                } else if let Err(err) =
                    pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
                {
                    println!("proc: deallocate user page {:#x}: {err:?}", rec.phys);
                }
            }
        }
    }

    /// Exec's second half: the pages `detach_attached_pages` took out go
    /// back into the new image's tables, each with its own leaf, and
    /// their records into the log.
    pub fn remap_attached_pages(&mut self, records: &[MappingRecord]) -> Result<()> {
        let root = self.root_table;
        self.remap_attached_pages_with(
            records,
            |rec| {
                let entry = rec.kind.entry().with_phys_addr(PhysAddr::new(rec.phys as u64));
                if rec.size == port::mem::PAGE_SIZE_2M {
                    if let Some(l3) = crate::fault::map_active_user_2m(rec.va, entry)? {
                        crate::swap_arch::quarantine_frame(l3.addr(), port::smp::request_epoch());
                    }
                } else {
                    crate::fault::map_active_user(rec.va, entry)?;
                }
                Ok(())
            },
            |rec| {
                if rec.size == port::mem::PAGE_SIZE_2M {
                    if !root.is_null() {
                        let mut vmt = VmTraitImpl {};
                        // SAFETY: `root` names this proc's own user root table on
                        // the executing CPU during `exec_replace`.
                        let _ = unsafe { (*root).unmap_2m(&mut vmt, RootPageTableType::User, rec.va) };
                    }
                } else {
                    let _ = crate::fault::map_active_user(rec.va, Entry::empty());
                }
            },
        )
    }

    fn remap_attached_pages_with(
        &mut self,
        records: &[MappingRecord],
        mut map_one: impl FnMut(&MappingRecord) -> Result<()>,
        mut unmap_one: impl FnMut(&MappingRecord),
    ) -> Result<()> {
        for (idx, rec) in records.iter().enumerate() {
            if let Err(err) = map_one(rec) {
                for prev in &records[..idx] {
                    unmap_one(prev);
                    self.mapping_log.remove(prev.va);
                }
                return Err(err);
            }
            if self.mapping_log.insert(*rec).is_err() {
                unmap_one(rec);
                for prev in &records[..idx] {
                    unmap_one(prev);
                    self.mapping_log.remove(prev.va);
                }
                return Err("exec: attached page record failed");
            }
        }
        Ok(())
    }

    /// Unwind a never-run fork child from the parent's stack. Invalidate all
    /// `KSTACK_MAPPED_PAGES` leaves across CPUs before returning the frames. The
    /// root's direct-map alias belongs to the frame and stays mapped. For an
    /// exiting process the scheduler performs this work after `swtch`.
    pub fn free_root_table_and_kstack(&mut self) {
        kstack::unmap(self.table_slot);
        let root_pa = from_ptr_to_physaddr_offset_from_kzero(self.root_table);
        if let Err(err) = pagealloc::deallocate_physpage(root_pa) {
            println!("proc: deallocate root table {:#x}: {err:?}", root_pa.addr());
        }
        for pa in self.kstack_pas {
            if let Err(err) = pagealloc::deallocate_physpage(PhysAddr::new(pa)) {
                println!("proc: deallocate kstack page {pa:#x}: {err:?}");
            }
        }
        self.kstack_pas = [0; KSTACK_PAGES];
    }

    /// Defer release until the scheduler has left this stack and switched away
    /// from the root. A sibling CPU could reuse either frame immediately once
    /// returned to the allocator.
    pub fn defer_root_kstack_reap(&mut self) {
        let entry = self.take_reap_record();
        let slot = crate::smp::this_cpu().moribund_reap.get();
        // SAFETY: per-CPU slot — written only on the owning CPU in
        // IRQ-masked context (here) and taken in this CPU's sched loop
        // (reap_moribund), so no concurrent access is possible.
        unsafe {
            debug_assert!(
                (*slot).is_none(),
                "proc: moribund reap slot occupied — the sched loop drains it between exits"
            );
            *slot = Some(entry);
        }
    }

    /// Take what the deferred reap will free: the root table's page, the
    /// kernel stack's frames (cleared here, so nothing frees them twice),
    /// the table slot and the pid.  The caller is on the proc's own CPU,
    /// in its exit.
    pub(crate) fn take_reap_record(&mut self) -> MoribundReap {
        MoribundReap {
            root_pa: from_ptr_to_physaddr_offset_from_kzero(self.root_table).addr(),
            kstack_pas: self.kstack_pas,
            slot: self.table_slot,
            pid: self.pid,
        }
    }
}

/// Hold the root and stack frames until this CPU switches to the scheduler.
/// Verify the slot's pid before releasing it for reuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoribundReap {
    pub(crate) root_pa: u64,
    pub(crate) kstack_pas: [u64; KSTACK_PAGES],
    pub(crate) slot: u16,
    pub(crate) pid: u64,
}

/// Free this CPU's deferred moribund pages (05-22): runs from the sched
/// loop's iteration top, after the exiting CPU's hand-off swtch — this
/// CPU no longer runs on the dead kstack, and the dead TTBR0 table is
/// never walked here (kernel text is TTBR1-side; the next pick's
/// vm::switch replaces TTBR0 and flushes).  No lock is held here;
/// deallocate_physpage takes PageAlloc (70) itself.
fn reap_moribund() {
    let slot = crate::smp::this_cpu().moribund_reap.get();
    // SAFETY: per-CPU slot — taken only on the owning CPU's sched loop
    // (IRQ-masked); exit_tail's write is the owning CPU's too.
    let entry = unsafe { (*slot).take() };
    if let Some(entry) = entry {
        reap(entry);
    }
}

/// What the deferred reap does for one dead proc (`reap_moribund`, on
/// the CPU that ran its exit): the stack's window goes first, while the
/// slot is still taken and no other process can be mapping into it; then
/// the root table's page and the stack's frames go back; then the slot.
fn reap(entry: MoribundReap) {
    kstack::unmap(entry.slot);
    if let Err(err) = pagealloc::deallocate_physpage(PhysAddr::new(entry.root_pa)) {
        println!("proc: deallocate root table {:#x}: {err:?}", entry.root_pa);
    }
    for pa in entry.kstack_pas {
        if let Err(err) = pagealloc::deallocate_physpage(PhysAddr::new(pa)) {
            println!("proc: deallocate kstack page {pa:#x}: {err:?}");
        }
    }
    free_dead_slot(entry.slot, entry.pid);
}

/// Return the slot after discarding the old mappings. Check the pid under
/// PROC_TABLE so a stale reap cannot remove another process.
///
/// It runs where `reap` runs: on the CPU that ran the exit, from its
/// scheduler stack — after `release_left_proc` consumed that CPU's
/// current-proc pointer and the hand-off swtch left the kernel stack,
/// whose window `reap` took down just above.  That is what makes the slot
/// free to use again.  The references to a process that outlive the
/// table's lock are: the owning CPU's own (gone by now, and a proc is
/// made `Moribund` only by the CPU that runs it); a pointer `pick_next`
/// returned (that proc is `Running`, and only its own CPU can sweep it,
/// after the swtch or the trap_return that follows); a child's
/// `ParentRef` (checked against the pid where it is used); and a brk
/// arm's member pointers (a member leaves its family and waits the arms
/// out before its exit gets as far as its mappings: `FAMILY_ARMS`).  The
/// audit is plan 09-03's summary, task 1.
///
/// Everything else was let go before, in `exit_tail`: every user page
/// and the root table's entries, every reverse-map entry of the slot
/// (`PageCache::remove_proc_rmaps`), the log's records, the fd group,
/// the groups and chans.  The log and the reverse map are asserted empty
/// here.
///
/// The pid is checked in every build: the record is the dead proc's own,
/// and a slot found holding another process is never that one's to free.
/// The `Proc` is TAKEN under the lock and dropped after it: the slot is
/// empty the moment the lock releases, nothing can reach the taken
/// value, and its heap frees run with no lock held.
pub(crate) fn free_dead_slot(slot: u16, pid: u64) {
    // The reverse map is behind PAGE_CACHE (20): asked before the table's
    // lock, never under it — the evictor holds that one on its way to this.
    #[cfg(debug_assertions)]
    if let Some(cache) = crate::pagealloc::page_cache() {
        let left = cache.rmap_count_for(slot);
        debug_assert!(left == 0, "proc: pid {pid} left {left} mappings in the reverse map");
    }
    let at = usize::from(slot);
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(proc) = table.procs.get_mut(at).and_then(|entry| entry.as_mut()) else {
        println!("proc: exit sweep of pid {pid}: slot {slot} is already free");
        return;
    };
    if proc.pid != pid {
        println!("proc: exit sweep of pid {pid}: slot {slot} holds pid {} — left alone", proc.pid);
        return;
    }
    debug_assert!(
        proc.state == ProcState::Moribund,
        "proc: exit sweep of pid {pid} in state {}",
        state_name(proc.state)
    );
    debug_assert!(
        proc.mapping_log.is_empty(),
        "proc: pid {pid} left {} records in its mapping log",
        proc.mapping_log.len()
    );
    let taken = table.procs[at].take();
    drop(table);
    drop(taken);
}

/// The process table — a small fixed array behind the IRQ-safe ranked
/// lock (SMP-03, D-22: IrqSpinLock at LockRank::ProcTable = 50).  Every
/// Blocked↔Ready transition runs under it (the wake/block contract, the
/// module header), so a waker on one CPU and a block() on another
/// serialize on the one lock.
pub struct ProcTable {
    pub(crate) procs: [Option<Proc>; MAX_PROCS],
    next_pid: u64,
}

pub static PROC_TABLE: IrqSpinLock<ProcTable> = IrqSpinLock::new(
    "proc",
    LockRank::ProcTable,
    ProcTable { procs: [const { None }; MAX_PROCS], next_pid: 1 },
);

/// The per-CPU work-stealing run queues:
/// `port::sched::RunQueues` holds one IrqSpinLock<VecDeque>-per-CPU at
/// LockRank::RunQueue (60 — taken only while PROC_TABLE (50) is held or
/// no lock is held, never the reverse nest), local FIFO pop, neighbor
/// steal via try_lock, and the idle-mask re-check that pairs with
/// `enqueue`'s idle-CPU report (which make_ready/wake turn into the
/// SGI 0 reschedule IPI).  Ready ⟺ enqueued: every Ready-producing
/// transition enqueues exactly once (the module header).
static RUN_QUEUES: port::sched::RunQueues<64> = port::sched::RunQueues::new();

/// Queue on the waker's CPU. Idle peers can steal; signal the idle CPU
/// identified by the enqueue result when SMP hooks are installed.
pub(crate) fn enqueue_ready(pid: u64) {
    let num = port::smp::num_online_cpus();
    let target = port::smp::current_cpu_id();
    if let Some(idle) = RUN_QUEUES.enqueue(target, pid, num) {
        port::smp::send_resched_ipi(idle);
    }
}

/// The calling CPU's runnable count for the tick's load sample:
/// the pids queued for it (lock-free — the tick path takes no lock) plus
/// one when a proc is running (the CPU is not in its idle window).
pub(crate) fn runnable_count() -> u64 {
    let cpu = port::smp::current_cpu_id();
    RUN_QUEUES.runnable_for_cpu(cpu) + u64::from(!port::smp::is_idle())
}

/// The wake critical section under PROC_TABLE (SMP-03, D-22, Pitfall 4) —
/// the plan's `wake(pid)` half, shared by every pid-keyed wake path
/// (sem_wake, pipe_wake, rendez_wake, cons_input_wake, tick_timeouts,
/// push_note, post_wait_record): publish `wake_pending` (Release) FIRST,
/// so a block() that already passed its registration sees the flag under
/// this same lock; then the Blocked → Ready transition enqueues the pid
/// (Ready ⟺ enqueued).  A wake of a not-yet-Blocked proc leaves the flag
/// for its block() to consume — the 2-CPU lost-wakeup fix.  The
/// wake_pending store and the state transition share one critical section
/// with block()'s flag-consume and Blocked-set, so no interleave can lose
/// the wake (an unlocked store BEFORE the lock would re-open the
/// consumed-flag/queued-record race this pairing closes).
fn wake_locked(p: &mut Proc) {
    p.wake_pending.store(true, Ordering::Release);
    // A frozen member stays parked: thaw makes it runnable.  The pending
    // flag keeps the wake from being lost across the freeze window.
    if p.frozen.load(Ordering::Acquire) != 0 {
        return;
    }
    if p.state == ProcState::Blocked {
        p.state = ProcState::Ready;
        enqueue_ready(p.pid);
    }
}

/// The arch half of `port::smp::prepare_block()`:
/// clear the current proc's `wake_pending` (Release) BEFORE the
/// caller's pid becomes wake-targetable (the port-side
/// register-under-subsystem-lock contract).  No-op when no proc is
/// current (early boot).  Registered on `SmpArch::prepare_block` by
/// aarch64/src/smp.rs; the port-side callers already invoke it through
/// `port::smp::prepare_block()`.
pub(crate) fn prepare_block_current() {
    if let Some(cur) = current() {
        cur.wake_pending.store(false, Ordering::Release);
    }
}

/// The current-proc pointer lives in the CPU's own `PerCpu` slot
/// (TPIDR_EL1-indexed, SMP-02) — written only by the owning CPU's
/// process/boot/trap context, so a load on this CPU is stable for the
/// reader's lifetime (the module header's invariant).  Returns null
/// before the first exec.
pub fn current_proc() -> *mut Proc {
    crate::smp::this_cpu().current_proc.load(Ordering::Relaxed)
}

/// Install the current-process pointer for THIS CPU (the exec/switch
/// path only).
pub(crate) fn set_current_proc(p: *mut Proc) {
    crate::smp::this_cpu().current_proc.store(p, Ordering::Relaxed)
}

/// The ONE guarded entry point for
/// dereferencing the current process — every former `&mut *current_proc()`
/// site in proc.rs/trap.rs/fault.rs/syscall.rs/main.rs goes through here.
/// The raw-pointer deref lives ONLY in ProcGuard's Deref/DerefMut impls,
/// behind the module-header invariant (the CPU's own slot, written only
/// by this CPU's process/boot/trap context and read on this CPU, so it
/// cannot change under a reader).  None before the first exec.
pub fn current() -> Option<ProcGuard> {
    let p = current_proc();
    if p.is_null() { None } else { Some(ProcGuard(p)) }
}

/// Whether `p` keeps the boot alive: a user process that has not exited.
/// Kernel workers (the pager) never do — they park once their work is moot
/// — so the all-exited halt is EL0's last process, not the last table
/// entry (the churn probe's `!is_kproc` rule below).
fn user_proc_active(p: &Proc) -> bool {
    !p.is_kproc && p.state != ProcState::Moribund
}

/// True while any non-Moribund USER process exists (the EXITS path: when
/// none remain, the `all user processes exited` marker and the clean halt
/// follow — the end-of-userspace).  A parked kernel worker (the pager)
/// does not keep a userspace boot alive.
pub fn any_active_procs() -> bool {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table.procs.iter().flatten().any(user_proc_active)
}

/// 20-09 (dev_churn, the x86_64 17-02 twin): the drain probe — true
/// while any proc OTHER than `my_pid` is non-Moribund (the churn
/// driver's final wait: every nowait contention generation's
/// contenders gone before the end sample).  any_active_procs minus
/// self, the table-private-field read living here beside its sibling.
#[cfg(dev_churn)]
pub fn any_other_active_procs(my_pid: u64) -> bool {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table
        .procs
        .iter()
        .flatten()
        .any(|p| !p.is_kproc && p.pid != my_pid && p.state != ProcState::Moribund)
}

/// The shared mid-construction unwind for new_user_proc — free the
/// root-table page and the already-allocated kstack pages (the caller
/// passes exactly the live prefix, kstack_pas[..n]).  The kernel-side VA
/// mappings stay, per the free_root_table_and_kstack convention.  Never
/// called with a lock held (the module discipline: the table lock is never
/// held across a pagealloc call).
fn unwind_new_proc(root_pa: PhysAddr, live_kstack_pas: &[u64], context: &'static str) {
    if let Err(err) = pagealloc::deallocate_physpage(root_pa) {
        println!("proc: {context} deallocate root table {:#x}: {err:?}", root_pa.addr());
    }
    for &pa in live_kstack_pas {
        if let Err(err) = pagealloc::deallocate_physpage(PhysAddr::new(pa)) {
            println!("proc: {context} deallocate kstack page {pa:#x}: {err:?}");
        }
    }
}

/// Allocate and register a fresh user process: pid, guarded kernel stack and
/// a per-process root page table with the recursive slot-511 self-entry.
/// The proc starts with no segments, no byte source, and an empty mapping
/// log; fd 0/1/2 are the devcons preopen (filled at construction).
///
/// Allocate a process-table slot, empty user root page table (kernel half in
/// TTBR1), and kernel stack.  Shared by [`new_user_proc`] (`is_kproc = false`,
/// preopens console fds) and [`kproc_create`] (`is_kproc = true`, no fds, no
/// user mappings/segments).
fn alloc_proc(name: &str, is_kproc: bool) -> Result<ProcGuard> {
    alloc_proc_mode(name, is_kproc, !is_kproc, false)
}

/// Allocate a frozen migration-target container: fresh root table and
/// kstack, empty groups, never enqueued and blocked before execution.
pub(crate) fn new_mig_container() -> Result<u64> {
    let proc = alloc_proc_mode("mig-container", false, false, true)?;
    Ok(proc.pid)
}

fn alloc_proc_mode(
    name: &str,
    is_kproc: bool,
    preopen_cons: bool,
    mig_container: bool,
) -> Result<ProcGuard> {
    // Allocate the per-process root page table first (BEFORE taking the
    // table lock — the lock is never held across a pagealloc call): one
    // pagealloc'd page, mapped at KZERO+PA in the kernel table (the
    // initrd convention).  Construction writes go through that direct
    // physical alias — the table is not active yet, and
    // init_empty_root_page_table computes the self-entry's PA from exactly
    // this KZERO-offset pointer.
    let root_pa =
        pagealloc::allocate_physpage().map_err(|_| "proc: root table page alloc failed")?;
    {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        if vm::kernel_pagetable()
            .map_phys_range(
                &mut physalloc,
                &mut vmt,
                "procroot",
                &PhysRange::with_pa_len(root_pa, PAGE_SIZE_4K),
                VaMapping::Offset(KZERO),
                Entry::rw_kernel_data(),
                PageSize::Page4K,
                RootPageTableType::Kernel,
            )
            .is_err()
        {
            let _ = pagealloc::deallocate_physpage(root_pa);
            return Err("proc: root table map failed");
        }
    }
    let root_ptr = physaddr_as_ptr_mut_offset_from_kzero::<RootPageTable>(root_pa);
    // SAFETY: root_pa's KZERO+PA alias was just mapped r/w in the kernel
    // table above; the page is owned (fresh pagealloc) and gets its
    // recursive slot-511 entry before any use.
    unsafe {
        ptr::write_bytes(root_ptr, 0, 1);
        vm::init_empty_root_page_table(&mut *root_ptr);
    }

    // Kernel stack: KSTACK_PAGES frames of the process's own (the first is
    // the guard's: owned and recorded with the rest, never mapped — the
    // overflow guard, KSTACK_PAGES's doc), mapped into the process's
    // TABLE SLOT's window of kernel addresses once the slot is known
    // (kstack.rs).  The PAs are recorded (kstack_pas): the window says
    // nothing about its backing pages, and the sweep frees by PA.  Every
    // mid-construction failure funnels through unwind_new_proc (the
    // root-table page + the frames taken so far) — no kernel pages leak
    // per failed rfork/exec attempt.
    let mut kstack_pas = [0u64; KSTACK_PAGES];
    for i in 0..KSTACK_PAGES {
        let pa = match pagealloc::allocate_physpage() {
            Ok(pa) => pa,
            Err(_) => {
                unwind_new_proc(root_pa, &kstack_pas[..i], "kstack-alloc");
                return Err("proc: kernel stack page alloc failed");
            }
        };
        // Recorded before the map so the map-failure unwind covers it.
        kstack_pas[i] = pa.addr();
    }

    // The table slot comes BEFORE the stack is mapped: the window is the
    // slot's.  The slot is reserved (BUILDING) and the process installed
    // in it once its stack stands — under two brief takes of the lock,
    // never across the page-table work.
    let Some(at) = reserve_slot() else {
        // The table-full path must give the root-table page and the
        // frames back — they are otherwise leaked.  The kernel-side VA
        // mappings stay, per the free_root_table_and_kstack convention;
        // the burned pid is harmless (none is taken before the install).
        unwind_new_proc(root_pa, &kstack_pas, "table-full");
        return Err("proc: table full");
    };
    if let Err(msg) = kstack::map(at as u16, &kstack_pas) {
        // The window maps nothing again (kstack::map took its part down).
        unwind_new_proc(root_pa, &kstack_pas, "kstack-map");
        unreserve_slot(at);
        return Err(msg);
    }

    let private_space = if is_kproc { None } else { crate::swap_arch::alloc_space() };

    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let pid = table.next_pid;
    table.next_pid += 1;
    let mut proc = Proc::new(pid, at as u16, name, kstack::top_va(at as u16), kstack_pas, root_ptr);
    proc.is_kproc = is_kproc;
    proc.private_space = private_space;
    if preopen_cons {
        proc.preopen_cons_fds();
    }
    if mig_container {
        proc.state = ProcState::Blocked;
        proc.frozen.store(crate::proc_mig::FROZEN_PARKED, Ordering::Release);
        proc.is_mig_container = true;
        proc.blocked_in_kernel = false;
        proc.on_cpu.store(false, Ordering::Release);
    }
    table.procs[at] = Some(proc);
    BUILDING[at].store(false, Ordering::Release);
    // The table is a fixed static, and a slot is given back only by the
    // sweep, on the CPU that ran the proc's exit or in the unwind of a
    // child that never ran, so the handle stays valid after the guard
    // drops (the module header's locking discipline; the proc is NOT yet
    // enqueued — construction-Ready with a null frame is not schedulable
    // until exec_into/rfork_clone/seed_kernel_context seeds it and calls
    // enqueue_ready, SMP-11).
    Ok(ProcGuard(ptr::from_mut(table.procs[at].as_mut().unwrap())))
}

/// Returns a ProcGuard, never a `&'static mut Proc`.
pub fn new_user_proc(name: &str) -> Result<ProcGuard> {
    alloc_proc(name, false)
}

/// Create and enqueue a kernel-only process (`MEM-20`, D-05, D-16, plan 17-02
/// task 2): a process-table slot, a kernel stack, an empty user root page
/// table (kernel half in TTBR1), `is_kproc = true`, no preopened fds, no
/// segments, seeded to enter `entry` on its next pick.  Returns its PID.
pub fn kproc_create(name: &str, entry: fn() -> !) -> Result<u64> {
    let mut proc = alloc_proc(name, true)?;
    let pid = proc.pid;
    seed_kernel_context(&mut proc, entry);
    println!("kproc: {name} pid={pid}");
    Ok(pid)
}

/// The table slots being built.  `new_user_proc` reserves a slot
/// (`reserve_slot`) before it maps the slot's kernel-stack window and
/// installs the process when the stack stands (`BUILDING` cleared at the
/// install, or at `unreserve_slot` on a failure) — so two CPUs never
/// build into one slot, and never map one window twice.  Read and written
/// under PROC_TABLE.  No other reader cares: every other reader looks
/// for a process, and a slot being built holds none.
static BUILDING: [AtomicBool; MAX_PROCS] = [const { AtomicBool::new(false) }; MAX_PROCS];

/// The lowest table slot that is free and not being built, reserved.
/// Under PROC_TABLE, briefly; the caller installs into it or unreserves
/// it.  `None` when the table is full.
fn reserve_slot() -> Option<usize> {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let at = table
        .procs
        .iter()
        .enumerate()
        .position(|(at, slot)| slot.is_none() && !BUILDING[at].load(Ordering::Relaxed))?;
    BUILDING[at].store(true, Ordering::Release);
    Some(at)
}

/// Give a reserved slot back when nothing was installed in it.
fn unreserve_slot(at: usize) {
    let node = LockNode::new();
    let _table = PROC_TABLE.lock(&node);
    BUILDING[at].store(false, Ordering::Release);
}

/// A guard handle to a PROC_TABLE-resident Proc
/// (new_user_proc never hands out a `&'static mut`).  Deref/DerefMut
/// reach the proc; a slot is emptied only by the sweep — on the CPU that
/// ran the proc's exit, after its hand-off swtch — or in the unwind of a
/// child that never ran, so the target memory stays valid.  A handle is
/// used only on the CPU whose context created it (boot/syscall context —
/// IRQ-masked, or under PROC_TABLE), so no cross-CPU aliasing arises for
/// the guard's lifetime.  A child under construction is its builder's
/// alone until it is enqueued, and the builder's unwind is what empties it.
pub struct ProcGuard(*mut Proc);

impl Deref for ProcGuard {
    type Target = Proc;

    fn deref(&self) -> &Proc {
        // SAFETY: new_user_proc's invariant — the Proc lives in a static
        // PROC_TABLE slot that is emptied only by the sweep (never moved),
        // and never while this CPU holds the guard (the type's doc).
        unsafe { &*self.0 }
    }
}

impl DerefMut for ProcGuard {
    fn deref_mut(&mut self) -> &mut Proc {
        // SAFETY: Deref's invariant; the caller holds no other live handle
        // to this proc (construction/rfork/exec orchestration context).
        unsafe { &mut *self.0 }
    }
}

// ---------------------------------------------------------------------------
// The scheduler: tick-driven preemptive round-robin over PROC_TABLE
// plus the swtch-based kernel-context path for procs blocked mid-syscall,
// with per-CPU work-stealing run queues (port::sched::RunQueues, SMP-11).
//
// Two resume paths, never mixed (the experiment's documented limit):
// - Ready procs with NO kernel context (fresh from rfork, or preempted at
//   EL0) resume through trap_return on their `frame` — the ONLY way EL0 is
//   entered.  The trap.S tail reloads the frame base from this CPU's
//   PerCpu cur_frame and, on EL0t-bound returns, reconstructs SP_EL1 as
//   frame+288, so both are switched under the PROC_TABLE lock BEFORE the
//   resume (the checker ordering assignment: one locked step covering
//   current-proc, cur_kstack, cur_frame and TTBR0).
// - Procs blocked mid-syscall (AWAIT) hold a saved kernel `context` and
//   resume via swtch from the sched loop; their syscall handler then
//   returns through the normal trap-return tail (which reads the same
//   cur_frame the locked swap installed).
//
// The virt generic timer supplies the 1 kHz preemption tick (1 ms).
// ---------------------------------------------------------------------------

/// Trap entry saves the live frame at TPIDR_EL1 + 0. The return path restores
/// SP_EL1 from the frame size so it needs no scratch register after restoring
/// user registers. The owning CPU updates these records with IRQs masked
/// during a trap or under PROC_TABLE during a switch.
fn read_curframe() -> *mut TrapFrame {
    // The owning CPU's own slot (TPIDR_EL1): written only by this CPU
    // (trap.S entry, or the locked scheduler swap below), so a read on
    // this CPU under IRQ mask or PROC_TABLE observes a stable value.
    crate::smp::this_cpu().cur_frame.load(Ordering::Relaxed) as *mut TrapFrame
}

/// The live trap frame the trap_return tail will restore (the
/// note-delivery boundary reads it): after a mid-trap preemption swap this
/// is the NEW current proc's frame, not the one the entry built — the
/// return-to-EL0 boundary must operate on the frame actually restored.
pub(crate) fn current_frame() -> *mut TrapFrame {
    read_curframe()
}

fn write_curframe(frame: *mut TrapFrame) {
    // read_curframe's discipline (this CPU's slot, PROC_TABLE-held or
    // IRQ-masked context; trap.S is the only other writer, at entry).
    crate::smp::this_cpu().cur_frame.store(frame as u64, Ordering::Relaxed);
}

fn write_curkstack(top: usize) {
    // write_curframe's discipline.
    crate::smp::this_cpu().cur_kstack.store(top as u64, Ordering::Relaxed);
}

/// The legacy interrupt stack's top (trap.S's reservation): the pre-process
/// cur_kstack default AND CPU 0's scheduler-context stack.
/// `interruptstacksz` is an absolute (.equ) symbol — its "address" IS the
/// size value.
fn interrupt_stack_top() -> usize {
    unsafe extern "C" {
        static interruptstackbase: u8;
        static interruptstacksz: u8;
    }
    // SAFETY: trap.S reserves the interrupt stack and defines
    // interruptstacksz as an absolute (.equ) symbol — its "address" IS the
    // size value; only the symbols' addresses are read (the link-sym
    // class), never their contents.
    unsafe { &interruptstackbase as *const u8 as usize + &interruptstacksz as *const u8 as usize }
}

/// Initialise this CPU's cur_kstack to the legacy interrupt stack (the
/// pre-process entry-stack record; proc.rs's invariant bookkeeping — the
/// trap_return tail no longer reads it).  main9 calls this right after
/// trap::init, before IRQs can unmask (and after smp::init_bsp, so
/// TPIDR_EL1 already names this CPU's PerCpu).
pub fn init_trap_stacks() {
    write_curkstack(interrupt_stack_top());
}

/// First activation (exec_bootstrap's only call): publish the proc as
/// current + Running and record its kstack as the trap-entry stack — the
/// trap_return tail leaves SP_EL1 at frame+288 (= this kstack top) on the
/// EL0t-bound return into the seeded frame.  Takes the kstack-ownership
/// token (`Proc::on_cpu`): this CPU owns the stack until it swtiches off
/// it into its scheduler context.
pub fn activate_first(p: &mut Proc) {
    p.state = ProcState::Running;
    p.on_cpu.store(true, Ordering::Release);
    set_current_proc(p);
    write_curkstack(p.kstack_top);
    // Install: the proc's user FP/SIMD state (exec zeroed it) goes live.
    crate::fpu::install(&mut p.fpsave);
}

/// Seed a freshly built proc's KERNEL entry (MEM-20, D-16; lifted out of
/// `dev_churn` in plan 17-02 task 2): the per-CPU sched_context seeding shape
/// re-keyed onto a proc.  The context resume `ret`s into `entry` on the proc's
/// own kstack (sp 16 bytes under the top, AAPCS64-aligned); no TrapFrame,
/// never EL0.  aarch64's pick_next resumes a Ready proc through swtch only
/// when blocked_in_kernel is set (everything else trap_returns into its frame,
/// and alloc_proc leaves that frame null), so the flag routes the first pick
/// to `entry`.  SMP-11: the seed is the moment the proc becomes schedulable,
/// so it enters the run queue here (Ready ⟺ enqueued).
pub(crate) fn seed_kernel_context(p: &mut Proc, entry: fn() -> !) {
    p.context.set_return(entry as *const () as u64);
    p.context.set_stack_pointer(p.kstack_top.saturating_sub(16) as u64);
    p.blocked_in_kernel = true;
    enqueue_ready(p.pid);
}

/// Park the boot context into the scheduler loop — the one-way handoff
/// for a CPU whose boot context never resumes (its save lands in this
/// CPU's park_context scratch slot — nothing reads it), entering
/// sched_loop on this CPU's seeded scheduler stack.  Two callers:
/// 20-09's dev_churn bootstrap (the churn driver is the first "process",
/// a kernel-context orchestrator — the x86_64 17-02 shape) and 05-22's
/// secondary_main (CPU 1's bring-up tail ends here; sched_stack_top
/// names the secondary's own boot-stack slot, set just before the call).
pub(crate) fn enter_sched_loop_from_boot() -> ! {
    // SAFETY: runs once from the boot context on this CPU (IRQ-masked,
    // driver already Ready); this CPU's PerCpu park_context is never
    // read again, and sched_context()'s per-CPU seed-once discipline
    // covers the target.
    unsafe { swtch::swtch(&mut *crate::smp::this_cpu().park_context.get(), &*sched_context()) }
    unreachable!("the boot context parked into the scheduler loop")
}

/// The timer-tick preemption entry.  Acts only when the current
/// proc is Running — i.e. the IRQ interrupted EL0 (kernel syscall/trap
/// context runs IRQ-masked; the sched loop's idle wfi finds current
/// Blocked/Moribund and its own post-wfi re-scan dispatches instead).
pub fn preempt(interrupted_user: bool) {
    // SMP (05-22): this CPU's PerCpu `current` is STALE while idle — it
    // still names the last proc this CPU ran.  Under SMP that proc can
    // have been woken and be Running on ANOTHER CPU, and the state check
    // alone cannot tell "Running here" from "Running elsewhere": a
    // reschedule then would stash this CPU's idle cur_frame over the
    // proc's LIVE frame and re-enqueue it mid-run (the double-run tear).
    // The EL0-origin gate closes it: preempt acts only when the IRQ
    // interrupted a user proc on THIS CPU.  An idle CPU's SGI 0/tick
    // (EL1h, the sched loop's wfi window) passes false and its loop
    // simply re-pops after the eret — the wake is delivered by the
    // enqueue, not by this IRQ.
    if !interrupted_user {
        return;
    }
    let Some(cur) = current() else {
        return;
    };
    if cur.state != ProcState::Running {
        return;
    }
    reschedule();
}

/// Round-robin reschedule from the tick (IRQ-from-EL0: the live frame sits
/// on the current proc's kstack, recorded in this CPU's PerCpu cur_frame
/// by the trap entry) or from a yield (sys_sleep).
///
/// THE HANDOFF RULE (the HVF `-smp 2` corruption's fix): the preempted
/// proc must NOT be published Ready/enqueued while this CPU is still
/// running on its kernel stack.  This function therefore only PARKS the
/// CPU's kernel context on the current proc's kstack (`swtch` to this
/// CPU's scheduler context) and lets the sched loop perform the actual
/// switch: the loop's `release_left_proc` runs on the scheduler stack —
/// after this CPU has left the proc's kstack — and only there is the proc
/// marked Ready and enqueued (see `Proc::on_cpu`).  The pre-fix shape
/// published it here, then went on to print `sched: switch` and unwind
/// the trap on that same kstack; a sibling CPU could pick the proc in
/// that window and take a trap on the shared stack (overlapping frames,
/// the corrupted console MCS queue, the `paqfs...s` deadlock).
///
/// The caller's kernel frames (tick / syscall) stay on the proc's kstack
/// and are resumed by the sched loop's swtch when the proc is picked
/// again — the same mid-kernel resume shape `block()` uses, which is why
/// `blocked_in_kernel` is set: `pick_next` must resume this context via
/// `Resume::Switch`, never by trap-returning the user frame over it.
pub fn reschedule() {
    // The guard's None arm replaces a bare deref (a null
    // current here was previously silent UB; unreachable in practice —
    // preempt() gates on Running).
    let Some(mut cur) = current() else { return };
    // Fast path: nothing is waiting on the run queues, so there is no
    // switch to make — keep this proc on the CPU without a scheduler
    // round trip (the pre-fix no-target arm, minus its pop/requeue
    // churn).  A stale queue entry can make this probe say yes
    // needlessly; the sched loop then discards it (pick_next's Ready
    // check) and re-picks this proc.  A frozen proc always parks:
    // `trackdirty freeze` needs its CPU off the proc even when no other
    // work is queued.
    if cur.frozen.load(Ordering::Acquire) == 0
        && !RUN_QUEUES.any_enqueued(port::smp::num_online_cpus())
    {
        return;
    }
    // Stash the live frame (this trap's frame on the proc's kstack) —
    // pick_next hands it back through PerCpu.cur_frame on the resume.
    cur.frame = read_curframe();
    // The resume form: the sched loop swtches back into this context
    // (mid-reschedule, on this kstack) and it unwinds normally.
    cur.blocked_in_kernel = true;
    // Leave: the live FP/SIMD registers are cur's user state (the kernel
    // never touches them) — park them here; the next proc's install
    // happens in pick_next, on the sched loop.
    crate::fpu::leave(&mut cur.fpsave);
    // SAFETY: sched_context()'s per-CPU seed-once discipline (this CPU's
    // IRQ-masked trap context); cur's context field is PROC_TABLE-resident
    // (a stable address across the switch: a slot is emptied only by this
    // CPU's own sweep, from its scheduler stack, after the switch below).
    // No lock is held; the resumed path returns to the caller
    // (tick / sys_sleep) and continues its normal unwind.
    unsafe { swtch::swtch(&mut cur.context, &*sched_context()) };
}

/// The sched loop's publish step: this CPU has just swtched off the proc
/// named by `PerCpu::current_proc` onto its scheduler stack, so the proc's
/// kernel stack is no longer in use and it may become runnable elsewhere.
/// Clears `on_cpu` (the kstack-ownership token `pick_next` enforces) and,
/// for a PREEMPTED proc (state still Running — `reschedule` deliberately
/// left the state alone), marks it Ready and enqueues it (SMP-11:
/// Ready ⟺ enqueued) so the loop's pick can run it again.  A Blocked proc
/// stays Blocked (a waker owns its readiness; one that woke inside the
/// block window already sits Ready+enqueued, so nothing is repeated), and
/// a Moribund proc is left alone (the deferred reap frees its pages).
///
/// Runs on the owning CPU only (PerCpu/current are this CPU's), under
/// PROC_TABLE — so the state write, the on_cpu clear and the enqueue are
/// one atomic step for every picker — and before `reap_moribund` (which
/// frees an exiting proc's kstack).  Consuming `PerCpu::current_proc`
/// makes it a no-op on every loop iteration that did not follow a
/// swtch-off (an idle period, a resumed-switch return): only the CPU
/// that just left a proc can publish it.
fn release_left_proc() {
    let cur = current_proc();
    if cur.is_null() {
        return;
    }
    // SAFETY: the per-CPU current pointer names a PROC_TABLE-resident
    // Proc and is read on the owning CPU; the slot it names is emptied
    // only by this CPU's own sweep, later in this loop iteration
    // (reap_moribund, after this step), and the pid field is a plain u64
    // write-once at construction.
    let cur_pid = unsafe { (*cur).pid };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    // The release is strictly OWNER-scoped: consume this CPU's current
    // pointer in the same critical section.  It is the token that says
    // "this CPU just left that proc", and clearing it is what keeps a
    // later loop iteration — after the CPU went idle with a stale
    // `current_proc` naming a proc that has since migrated to another
    // CPU — from releasing (and re-enqueueing!) a proc that CPU is
    // actively running.
    set_current_proc(ptr::null_mut());
    let Some(p) = table.procs.iter_mut().flatten().find(|q| q.pid == cur_pid) else {
        return;
    };
    if !p.on_cpu.swap(false, Ordering::AcqRel) {
        return; // never started, or already released: nothing to publish
    }
    // This CPU no longer names the proc's kstack: retract the live-frame/
    // kstack records the ownership tripwire in pick_next reads.  The next
    // pick republishes both for the proc it runs.
    write_curkstack(0);
    write_curframe(ptr::null_mut());
    if p.state == ProcState::Running {
        if p.frozen.load(Ordering::Acquire) != 0 {
            // `trackdirty freeze` marked this proc while it ran: park it
            // instead of re-publishing it (thaw wakes it through its frame).
            p.state = ProcState::Blocked;
            p.blocked_in_kernel = false;
        } else {
            // Preempted (reschedule parks a Running proc).  Publish it now —
            // the CPU is off its stack — and remember the switch's source for
            // pick_next's `sched: switch` marker (the gate's preemption
            // evidence).
            p.state = ProcState::Ready;
            crate::smp::this_cpu().sched_from.store(p.pid, Ordering::Relaxed);
            enqueue_ready(p.pid);
        }
    }
}

/// How the sched loop resumes the picked proc: swtch into its saved kernel
/// context (blocked mid-syscall), trap_return into its frame (everything
/// else), or — when a note is queued for a non-blocked proc — through the
/// proc's own kstack so the note boundary runs before EL0 (WINDOWS #70).
/// Raw pointers escape the PROC_TABLE guard by design — the lock is
/// never held across a swtch (the resumed proc's syscall handler may lock
/// it), and what keeps them valid is the state they leave with: the proc
/// was made `Running` with its kstack token under the lock (a stale queue
/// entry is filtered by the Ready check in pick_next before any pointer
/// escapes), only the CPU that runs a proc can exit it, and only that CPU
/// sweeps its slot — after the swtch, or the trap_return, that follows.
enum Resume {
    Switch(*mut swtch::Context),
    Return(*mut TrapFrame),
    ReturnWithNotes(*mut TrapFrame),
}

/// The scheduler context — a per-CPU kernel-context switch target
/// running sched_loop (on the legacy interrupt stack for CPU 0; on the
/// secondary's own stack from 05-22).  Lives in the CPU's `PerCpu` slot
/// (TPIDR_EL1-indexed, SMP-02); seeded once per CPU on first use;
/// accessed only from the owning CPU's IRQ-masked contexts.
fn sched_context() -> *mut swtch::Context {
    let cpu = crate::smp::this_cpu();
    if !cpu.sched_seeded.load(Ordering::Acquire) {
        let ctx = cpu.sched_context.get();
        // SAFETY: per-CPU seed-once — only this CPU writes its own
        // sched_context, here, before sched_seeded publishes (Release);
        // every later access is this CPU's swtch source/target (block/
        // sched_from_moribund/sched_loop itself), so no concurrent access
        // is possible.
        unsafe {
            (*ctx).set_return(sched_loop as *const () as u64);
            let sp = cpu.sched_stack_top.load(Ordering::Relaxed);
            (*ctx).set_stack_pointer(if sp != 0 { sp } else { interrupt_stack_top() as u64 });
        }
        cpu.sched_seeded.store(true, Ordering::Release);
    }
    cpu.sched_context.get()
}

/// Block the CURRENT proc mid-syscall and switch to this CPU's scheduler
/// context (the AWAIT path).  Returns when the sched loop swtch'es back —
/// i.e. after the proc was woken (Blocked → Ready by a waker) and picked
/// off this CPU's run queue (or stolen onto it).  EL0 entry/exit never
/// rides this path.
///
/// SMP-03 (D-22, Pitfall 4): the wake_pending consume and the Blocked
/// transition run in ONE PROC_TABLE critical section, so a concurrent
/// wake on another CPU either (a) landed before this section — its
/// wake_pending store is consumed here and we return WITHOUT sleeping —
/// or (b) lands after — its waker sees Blocked and readies + enqueues
/// us.  No interleave can park the proc past its wake.
pub fn block() {
    block_for(0);
}

/// Zero preserves the caller's existing sleep deadline.
pub fn block_for(ticks: u64) {
    let mut cur = current().expect("block with no current process");
    {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        if cur.wake_pending.swap(false, Ordering::AcqRel) {
            // A wake landed between this proc's prepare_block() /
            // registration and here — return without sleeping; the
            // caller's loop re-checks its condition.
            return;
        }
        if ticks != 0 {
            cur.sleep_until = port::smp::ticks().saturating_add(ticks);
        }
        cur.state = ProcState::Blocked;
        cur.blocked_in_kernel = true;
        // Preserve the live trap frame for any blocking path entered from a
        // trap (including EL0 data/instruction abort in plan 17-02): pick_next
        // reinstalls cur.frame into PerCpu.cur_frame upon resume.
        if !cur.is_kproc {
            let cf = read_curframe();
            if !cf.is_null() {
                cur.frame = cf;
            }
        }
        // Leave: park the user FP/SIMD state — the sched loop installs
        // the next proc's (possibly this one again, from this save).
        crate::fpu::leave(&mut cur.fpsave);
    }
    // SAFETY: sched_context()'s per-CPU seed-once discipline (this CPU's
    // IRQ-masked syscall context); cur's context field is
    // PROC_TABLE-resident (a stable address across the switch).  The
    // Blocked transition ran under PROC_TABLE above (the lock is never
    // held across a swtch — the resumed proc may lock it).
    unsafe {
        swtch::swtch(&mut cur.context, &*sched_context());
    }
    // Resumed inside the syscall handler; the caller re-checks its wait
    // records and returns up the trap-return tail.
    if ticks != 0 {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        cur.sleep_until = 0;
    }
}

/// EL0 return boundary: a frozen thread parks off-CPU with
/// `blocked_in_kernel == false`, so thaw resumes through its trap frame.
pub fn park_if_frozen_el0() {
    #[cfg(not(test))]
    {
        let Some(mut cur) = current() else { return };
        if cur.is_kproc || cur.frozen.load(Ordering::Acquire) == 0 {
            return;
        }
        {
            let node = LockNode::new();
            let _table = PROC_TABLE.lock(&node);
            if cur.frozen.load(Ordering::Acquire) == 0 {
                return;
            }
            let cf = read_curframe();
            if !cf.is_null() {
                cur.frame = cf;
            }
            cur.state = ProcState::Blocked;
            cur.blocked_in_kernel = false;
            crate::fpu::leave(&mut cur.fpsave);
        }
        // SAFETY: `sched_context()` is seeded per CPU; `cur`'s context is
        // PROC_TABLE-resident and no lock is held across the swtch.  The
        // frozen proc resumes through `Resume::Return(cur.frame)` after
        // thaw because `blocked_in_kernel` is false.
        unsafe { swtch::swtch(&mut cur.context, &*sched_context()) };
    }
}

/// The scheduler loop (entered via swtch on the legacy interrupt stack —
/// CPU 0; a secondary's own stack from 05-22): pop the next pid off this
/// CPU's run queue (stealing a neighbor's when empty — pick_next wraps
/// `RUN_QUEUES.pop_or_steal`), apply the cur_kstack + cur_frame + TTBR0 +
/// current-proc swap under the PROC_TABLE lock BEFORE the resume, then
/// resume per its kind.  Every queue empty → wfi with IRQs briefly
/// unmasked: the tick fires, re-arms, and (current not Running) skips
/// preemption; the loop then re-pops.  A waker that enqueues onto an
/// idle CPU's queue sends the SGI 0 reschedule IPI (enqueue_ready), so
/// the idle CPU's wfi wakes without waiting for the next tick.  Stateless
/// between scans — re-entry from the seed (after a Resume::Return
/// abandoned the loop mid-iteration) is as correct as resumption after a
/// swtch-out.
fn sched_loop() -> ! {
    // The scheduler contract: this loop runs with IRQs MASKED.  Every
    // caller but one is already masked (a trap entry, block()'s swtch
    // from IRQ-masked syscall context), but secondary_main used to unmask
    // before parking here — and an IRQ taken inside the
    // pick_next→trap_return handoff (or mid-tail) rewrites PerCpu
    // cur_frame with an EL1h frame on the SCHEDULER stack, which the
    // tail then restores instead of the picked proc's frame: SP_EL1
    // lands inside a kstack the CPU does not own and the next traps
    // corrupt it (the HVF-only fork-sweep tear).  Mask defensively so
    // the contract holds however this CPU entered; the idle arm's
    // `idle_wait` is the one deliberate unmask window.
    crate::trap::mask_irq();
    // gatedbg: consecutive idle iterations with
    // a blocked cons reader while RX bytes pend, and with ALL live procs
    // blocked.  The idle arm runs between proc contexts (no syscall holds
    // Console across a sched boundary), so dumping from here follows the
    // PROC_TABLE → Console nesting order.
    // The cons-rx dump arms are cfg(dev_exec) like the pl011 cons_rx_*
    // fns they call — an unconditional arm breaks every non-dev_exec
    // profile build.
    #[cfg(dev_exec)]
    let mut cons_wedge = 0u32;
    static SCHED_ACTIVITY: AtomicU64 = AtomicU64::new(0);
    let mut last_activity = SCHED_ACTIVITY.load(Ordering::Relaxed);
    let mut all_blocked = 0u32;
    loop {
        // Publish the proc this CPU just left (block/reschedule/moribund
        // swtch): clear its kstack-ownership token and, for a preempted
        // proc, re-enqueue it.  Runs on the scheduler stack — after the
        // CPU has left the proc's kstack — which is the whole point of
        // the handoff rule (see reschedule's doc).
        release_left_proc();
        // Free any proc this CPU exited since the last iteration (the
        // deferred moribund reap, 05-22) — the hand-off swtch already
        // moved this CPU off the dead kstack.
        reap_moribund();
        let picked = pick_next();
        if picked.is_some() {
            // A context switch (`#c/sysstat`): this cpu takes a proc to run.
            port::smp::count(port::smp::CpuEvent::ContextSwitch);
            last_activity = SCHED_ACTIVITY.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            all_blocked = 0;
            #[cfg(dev_exec)]
            {
                cons_wedge = 0;
            }
        }
        match picked {
            // SAFETY: sched_context() is seeded (its own per-CPU
            // discipline); ctx names the picked proc's PROC_TABLE-resident
            // saved context — the pointer escaped the lock with the proc
            // Running and its kstack token set under it (pick_next's
            // discipline): only the CPU that runs a proc can exit it, and
            // only that CPU sweeps its slot — after the swtch that follows
            // here.
            Some(Resume::Switch(ctx)) => unsafe { swtch::swtch(&mut *sched_context(), &*ctx) },
            // SAFETY: frame names the picked proc's kstack-resident trap
            // frame (pick_next installed this CPU's cur_frame/cur_kstack
            // under the lock just above); trap_return erets into it and
            // diverges.
            Some(Resume::Return(frame)) => unsafe { crate::trap::trap_return(frame) },
            // SAFETY: frame names the picked proc's kstack-resident trap
            // frame and the note trampoline (trap.S) moves SP onto that
            // same kstack below the frame before running deliver_notes —
            // never the scheduler stack.  pick_next installed
            // cur_frame/cur_kstack and claimed the kstack token under the
            // lock; PROC_TABLE is released here and IRQs stay masked, as
            // at every other deliver_notes call site.
            Some(Resume::ReturnWithNotes(frame)) => unsafe {
                crate::trap::resume_el0_notes_exec(frame)
            },
            None => {
                #[cfg(dev_exec)]
                {
                    let reader_blocked = cons_reader_blocked();
                    let rx_pending = crate::platform::pl011::cons_rx_pending()
                        || crate::platform::pl011::cons_rx_fifo_pending() == Some(true);
                    if reader_blocked && rx_pending {
                        cons_wedge += 1;
                        if cons_wedge == 2000 {
                            println!("wedgedbg: idle with a blocked cons reader + pending RX — dumping");
                            dump_proc_states();
                            port::devcons::debug_dump_input();
                            let (h, t) = crate::platform::pl011::cons_rx_ring_pos();
                            println!("wedgedbg: cons ring head={} tail={} fifo_pending={:?}", h, t, crate::platform::pl011::cons_rx_fifo_pending());
                        }
                    } else {
                        cons_wedge = 0;
                    }
                }
                let act = SCHED_ACTIVITY.load(Ordering::Relaxed);
                if act != last_activity {
                    last_activity = act;
                    all_blocked = 0;
                } else {
                    all_blocked += 1;
                }
                if all_blocked == 200_000 && crate::debugflags::take_wedge_dump() {
                    println!("wedgedbg: ~100s fully idle — dumping (pipe-RPC wedge shape)");
                    dump_proc_states();
                    port::devcons::debug_dump_input();
                }
                // The consolidated idle-wait primitive
                // (briefly unmasked wfi — the tick fires and re-arms).
                crate::trap::idle_wait();
            }
        }
    }
}

/// gatedbg: any live proc Blocked in a cons read (cons_waiting).
#[cfg(dev_exec)]
fn cons_reader_blocked() -> bool {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table
        .procs
        .iter()
        .flatten()
        .any(|p| p.state == ProcState::Blocked && p.cons_waiting && p.state != ProcState::Moribund)
}

/// gatedbg: one wire line per live proc (pid, state, cons_waiting,
/// blocked_in_kernel, sleep_until, name) — the wedge autopsy.  Holds
/// PROC_TABLE while printing: PROC_TABLE → Console is the documented
/// nesting order (reschedule's switch print is the precedent).
/// pub(crate): fault.rs's unresolvable kill dumps the table too (a wild
/// read's family tree is the first post-mortem fact after the name).
pub(crate) fn dump_proc_states() {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    for p in table.procs.iter().flatten() {
        if p.state == ProcState::Moribund {
            continue;
        }
        let name = p.name_str();
        // The parent pid + the exec-recorded argv (the spawn topology
        // distinguishes a libthread proccreate child from a
        // fork+exec'd command).  The parent is a ParentRef — a pid and a
        // table slot, read off the locked payload, never a pointer to
        // follow — so a corrupt one cannot take the dump down with it.
        let parent_pid = p.parent.map_or(0, |id| id.pid);
        let argv_str = core::str::from_utf8(&p.argv).unwrap_or("?");
        println!(
            "wedgedbg: pid={} state={} cons_wait={} blocked_in_kernel={} sleep_until={} name={} parent={} argv={}",
            p.pid,
            state_name(p.state),
            p.cons_waiting,
            p.blocked_in_kernel,
            p.sleep_until,
            name,
            parent_pid,
            argv_str
        );
    }
}

/// Pop the next pid off this CPU's run queue (stealing a neighbor's when
/// empty — `RUN_QUEUES.pop_or_steal`, SMP-11), resolve it under
/// PROC_TABLE, and apply the full switch as one PROC_TABLE-locked step
/// (the ordering assignment: state, current-proc pointer, cur_kstack,
/// cur_frame, TTBR0) so the resumed proc's trap-return tail reloads its
/// OWN frame, never the previous proc's.  None when every queue is empty
/// (the caller's idle arm then wfi's; a wake's enqueue IPIs an idle CPU).
///
/// Stale entries are skipped, never fatal: a pid whose proc is no longer
/// Ready (already Running on a CPU — e.g. a proc reschedule() switched to
/// directly, which leaves its queue entry behind by design; or unwound to
/// Moribund mid-rfork) carries a stale entry that the state check filters.
/// The converse never happens: Ready ⟺ enqueued (every Ready transition
/// routes through enqueue_ready), so a genuinely Ready proc always has an
/// entry to be found by.
///
/// The FIFO-per-CPU pop preserves the local ordering the old table scan
/// had (a proc that blocks via block() REMAINS the current proc while the
/// sched loop runs, and its wake enqueues it — the pop finds it; the old
/// skip-current scan bug of the cons read path has no analogue here).
/// Run queues: the static table, or a host test's private copy so one
/// test's enqueues never meet another's on the global queues (tests run
/// in parallel).
/// The marker's budget: a few cross-process switches print `sched: switch`
/// (the gates' and xtask's preemption proof).  Same-pid tick re-picks are
/// silent, and the per-byte port write under the console lock would otherwise
/// stall boot at 115200 baud; an unbounded marker becomes the eight-CPU tick
/// convoy, so steady-state switches stay silent.
const SWITCH_MARKER_LIMIT: u64 = 4;
static SWITCH_MARKERS: AtomicU64 = AtomicU64::new(0);

fn switch_marker_logged() -> bool {
    SWITCH_MARKERS.fetch_add(1, Ordering::Relaxed) < SWITCH_MARKER_LIMIT
}

fn pick_next() -> Option<Resume> {
    pick_next_from(&RUN_QUEUES, port::smp::current_cpu_id(), port::smp::num_online_cpus())
}

/// `pick_next`'s body, with this CPU's run queues and identity named:
/// production passes `RUN_QUEUES`; the host tests pass a private queue
/// (the global `RUN_QUEUES` is shared by parallel tests).  (The on_cpu
/// skip arm's requeue still targets the global queue; a test never takes
/// that arm.)
fn pick_next_from(
    queues: &port::sched::RunQueues<64>,
    my_cpu: usize,
    num: usize,
) -> Option<Resume> {
    let mut first_skipped: Option<u64> = None;
    loop {
        let pid = queues.pop_or_steal(my_cpu, num)?;
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(p) = table.procs.iter_mut().flatten().find(|q| q.pid == pid) else {
            continue; // stale entry: the proc unwound to Moribund mid-rfork
        };
        if p.state != ProcState::Ready {
            continue; // stale entry: already Running/picked elsewhere
        }
        if p.on_cpu.load(Ordering::Acquire) {
            // The kstack-ownership token: a cpu still owns this proc's
            // kernel stack (it has not reached its sched-loop release
            // yet — the block() window's waker raced its swtch).  NEVER
            // start it here; requeue and try another.  Two racing picks
            // of the same proc would be caught by the tripwire below
            // failing, but the token makes it impossible by construction
            // (the HVF -smp 2 fork/exec-sweep fix).
            if first_skipped == Some(pid) {
                // Cycled every queue; this proc's owner will release it
                // (and its enqueue may IPI this cpu) — idle instead of
                // spinning on the same entry.
                enqueue_ready(pid);
                return None;
            }
            first_skipped = first_skipped.or(Some(pid));
            enqueue_ready(pid);
            continue;
        }
        // Tripwire: no OTHER cpu may still name this proc's kernel stack.
        // `on_cpu` is the authoritative token (checked above); this
        // cross-check catches a publish path that forgot the token — the
        // exact pre-fix shape, where `reschedule` enqueued a proc while
        // its cpu was still printing on the stack.  Both records are
        // written under PROC_TABLE, so a read under the lock is a
        // consistent snapshot.
        #[cfg(debug_assertions)]
        {
            let n = num.min(crate::smp::MAX_CPUS);
            let mut c = 0;
            while c < n {
                if c != my_cpu
                    && crate::smp::PER_CPU[c].cur_kstack.load(Ordering::Acquire) == p.kstack_top as u64
                {
                    panic!(
                        "sched: pid {} picked while cpu {c} still names its kernel stack {:#x} — two cpus on one kstack (a preempt/block publish raced the stack handoff)",
                        p.pid, p.kstack_top
                    );
                }
                c += 1;
            }
        }
        p.state = ProcState::Running;
        p.on_cpu.store(true, Ordering::Release);
        // The per-CPU records trap.S reads.  A host test drives this
        // decision without a TPIDR_EL1, so they are kernel-only.
        #[cfg(not(test))]
        {
            set_current_proc(p);
            write_curkstack(p.kstack_top);
            write_curframe(p.frame);
        }
        // Install: the proc's saved user FP/SIMD state goes live (every
        // path into the sched loop parked or dropped the previous one).
        crate::fpu::install(&mut p.fpsave);
        // SAFETY: p's root table is fully built (construction invariant)
        // and owned by the table slot; the switch runs under the
        // PROC_TABLE lock in IRQ-masked context.
        unsafe { vm::switch(&*p.root_table, RootPageTableType::User) };
        // The boot gates' preemption evidence: release_left_proc stored
        // the preempted proc's pid when it published this switch's
        // source.  PROC_TABLE → Console is the documented nesting order.
        let from = take_sched_from();
        if from != 0 && from != p.pid && switch_marker_logged() {
            println!("sched: switch {from}->{}", p.pid);
        }
        return Some(if p.blocked_in_kernel {
            p.blocked_in_kernel = false;
            Resume::Switch(&mut p.context as *mut swtch::Context)
        } else if p.note_queue.is_empty() || p.notified {
            // The fast path: nothing to deliver — a bare trap_return.
            Resume::Return(p.frame)
        } else {
            // A note was posted while this proc was Ready and off-CPU
            // (the fork child's first run, WINDOWS #70): deliver it on
            // the proc's own kstack before EL0, not at the next tick,
            // syscall or demand fault.
            Resume::ReturnWithNotes(p.frame)
        });
    }
}

/// The preemption source release_left_proc recorded for the switch marker
/// (0 in a host test: there is no PerCpu).
fn take_sched_from() -> u64 {
    #[cfg(not(test))]
    {
        crate::smp::this_cpu().sched_from.swap(0, Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        0
    }
}

/// Switch permanently to the scheduler. The exiting CPU is still on this
/// stack; only the scheduler may reap it after the hand-off.
pub fn sched_from_moribund() -> ! {
    let cur = current();
    // SAFETY: IRQs are masked; this CPU owns its seeded scheduler context and
    // the current proc's live stack and context until the switch.
    unsafe {
        let ctx = sched_context();
        if let Some(mut cur) = cur {
            // The dead proc's live FP/SIMD state is dropped, unsaved.
            crate::fpu::discard(&mut cur.fpsave);
            swtch::swtch(&mut cur.context, &*ctx);
        }
    }
    unreachable!("sched: moribund process resumed");
}

/// Non-RFPROC rfork's namespace-group half (9k sysproc.c's
/// non-RFPROC branch): the CALLER's group becomes a fresh deep COPY when
/// `copy` is set (RFNAMEG — pgrpcpy; boot(8)'s `rfork(RFNAMEG)` "leave
/// existing subprocs in own namespace") or a fresh EMPTY group otherwise
/// (RFCNAMEG — the newns wipe).  Flag validation stays in sys_rfork.
pub fn rfork_namespace_split(proc: &mut Proc, copy: bool) {
    let next = {
        let node = LockNode::new();
        let old = proc.pgrp.lock(&node);
        if copy { old.deep_copy() } else { old.new_inheriting() }
    };
    let fresh = Arc::new(Lock::new("pgrp", next));
    release_pgrp(&mut proc.pgrp, fresh, port::namec::close_chan);
}

/// Non-RFPROC rfork's env-group half (9k sysproc.c's
/// non-RFPROC branch — the newns rfork(RFENVG|RFCNAMEG) shape): the
/// CALLER's group becomes a fresh deep COPY when `copy` is set (RFENVG —
/// envcpy; per-login user=/home= overrides never leak back into init's
/// group) or a fresh EMPTY group otherwise (RFCENVG).  Flag validation
/// stays in sys_rfork.
pub fn rfork_env_split(proc: &mut Proc, copy: bool) {
    let next = if copy {
        let node = LockNode::new();
        proc.env_group.lock(&node).deep_copy()
    } else {
        EnvGroup::new()
    };
    proc.env_group = Arc::new(Lock::new("env", next));
}

/// devenv's current-group hook: the CURRENT proc's
/// env-group handle — the donor devenv.c envgrp()'s `up->egrp` shape
/// (every #e op resolves against the OPERATING process's group, never a
/// group captured at attach).  None before the first proc exists (no #e
/// op can happen then).  Reads this CPU's current-proc pointer under the
/// module header's per-CPU invariant (syscall context on the owning CPU).
pub fn current_env_group() -> Option<Arc<Lock<EnvGroup>>> {
    Some(current()?.env_group.clone())
}

/// devpipe's block/wake hooks (the connectembed substrate —
/// the port crate cannot see PROC_TABLE, so these are injected at boot:
/// the devproc.rs set_post_hook idiom).
///
/// The calling proc's pid (waiter registration).  Syscall context only —
/// a pipe op always has a current proc.
pub fn pipe_current_pid() -> u64 {
    current().expect("devpipe op with no current process").pid
}

/// Park the calling proc mid-syscall until a pipe write/close wakes it —
/// the AWAIT shape (the wake_pending consume + Blocked transition under
/// PROC_TABLE, then swtch to this CPU's scheduler context; resumes when
/// pipe_wake readies us).  The port-side caller ran
/// `port::smp::prepare_block()` and registered the pid under the Pipe
/// lock before dropping it (the devpipe.rs SMP-03 contract).
pub fn pipe_block_current() {
    block();
}

/// Wake the procs blocked on a pipe queue (devpipe's write/close calls
/// with the queue's waiter list): the wake critical section per pid —
/// wake_pending published (Release) and Blocked → Ready + run-queue
/// enqueue under PROC_TABLE (blocked_in_kernel stays set — the sched
/// loop resumes them via swtch, the post_wait_record pattern).
/// PROC_TABLE-brief.
pub fn pipe_wake(pids: &[u64]) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if pids.contains(&p.pid) {
            wake_locked(p);
        }
    }
}

/// Park a contending mount RPC for one tick before retrying. The expiry sweep
/// wakes the waiter even if the mount supplies no explicit wake.
#[cfg(dev_exec)]
pub fn mnt_contention_wait() {
    {
        let mut cur = current().expect("mnt contention wait with no current process");
        cur.sleep_until = crate::platform::timer::ticks() + 1;
    }
    block();
}

/// Timed sleep for a kernel process or blocking kernel path (`MEM-20`,
/// plan 17-02): park for at least `ms` milliseconds on the 1 kHz virt tick
/// (1 ms/tick, minimum 1 tick), wakeable early via [`pipe_wake`].
pub fn kproc_sleep_ms(ms: u64) {
    #[cfg(all(dev_exec, any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
    {
        port::smp::prepare_block();
        let deadline = crate::platform::timer::ticks().saturating_add(ms.max(1));
        if let Some(mut cur) = current() {
            cur.sleep_until = deadline;
        }
        block();
    }
    #[cfg(not(all(dev_exec, any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))))]
    {
        let _ = ms;
        block();
    }
}

/// The kproc registry's `yield_now` (sys_sleep(0)'s reschedule).  A kernel
/// process is never preempted, and a frozen proc keeps its CPU to the
/// syscall's end, as without the yield.
pub fn kproc_yield() {
    let runs_on = current()
        .is_some_and(|p| !p.is_kproc && p.frozen.load(Ordering::Acquire) == 0);
    if runs_on {
        reschedule();
    }
}

/// `Proc::fd_install_at`'s table half: an out-of-range `fd` closes `c` and returns None.
pub fn install_fd_at(group: &Lock<FdGroup<MAX_FDS>>, fd: u64, c: Chan) -> Option<Option<Chan>> {
    let mut c = Some(c);
    let evicted = port::fdgrp::install_at(group, fd, &mut c);
    if let Some(c) = c {
        port::namec::close_chan(&c);
    }
    evicted
}

/// Share a single empty fd group among exiting processes until their slots
/// are reaped. A live process splitting its group needs a private table
/// instead.
pub fn empty_fdgroup() -> Arc<Lock<FdGroup<MAX_FDS>>> {
    let node = LockNode::new();
    let mut guard = EMPTY_FDGROUP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("fdgrp", FdGroup::<MAX_FDS>::new())));
    }
    guard.as_ref().unwrap().clone()
}

/// The one shared empty fd group (lazily built at the first exit — a
/// Vec allocation, so not const-constructible).
static EMPTY_FDGROUP: Lock<Option<Arc<Lock<FdGroup<MAX_FDS>>>>> = Lock::new("emptyfdgrp", None);

/// The exit sweep's fd-group half (the donor pexit's closefgrp): swap the
/// dying proc's group in `slot` for `empty`, and only when this proc was
/// the group's LAST sharer drain every occupied slot and hand each chan
/// to `close` (exit_tail passes namec::close_chan — devpipe's open-count
/// decrement, devmnt's clunk_if_last).  The close dispatch runs AFTER
/// the group lock drops (the fdgrp leaf-lock rule; a close can block).
/// A non-last sharer only gives up its reference.
///
/// Return before `exit_tail` diverges so every detached Arc drops. A leaked
/// reference prevents the last sharer draining the group and can leave a pipe
/// writer open forever. Drop each drained Chan before closing the next so
/// `clunk_if_last` sees the final duplicate.
///
/// `Arc::into_inner` selects one final owner. A separate strong-count
/// check could let two exiting sharers each leave the drain to the other.
pub(crate) fn release_fd_group(
    slot: &mut Arc<Lock<FdGroup<MAX_FDS>>>,
    empty: Arc<Lock<FdGroup<MAX_FDS>>>,
    mut close: impl FnMut(&Chan),
) {
    let detached = core::mem::replace(slot, empty);
    if let Some(group) = Arc::into_inner(detached) {
        let mut drained = {
            let node = LockNode::new();
            group.lock(&node).drain_all()
        };
        for c in drained.drain(..) {
            close(&c);
            drop(c);
        }
    }
}

/// The non-RFPROC rfork fd-group split (donor sysproc.c: `ofg =
/// up->fgrp; up->fgrp = dupfgrp(copy ? ofg : nil); closefgrp(ofg)`):
/// re-group the CALLER in place — `copy` (RFFDG) gives it a private
/// slot-by-slot copy, otherwise (RFCFDG) a FRESH empty table — then
/// release the old handle exactly as an exit does (release_fd_group:
/// the last holder drains and close-dispatches it; a shared table just
/// loses this reference).
///
/// The fresh table is never empty_fdgroup(): that singleton is the exit
/// husks' shared replacement, so a LIVE proc handed it would install
/// its later fds in a table every husk and every other RFCFDG caller
/// shares, and no exit would ever drain it (its count is never 1).
/// And the old handle is never just dropped: a private table's chans
/// would then skip close_chan — after RFFDG every pipe end keeps the
/// copy's extra open count (its peer never sees hangup), after RFCFDG
/// none of them closes at all.
pub(crate) fn split_fd_group_in_place(
    slot: &mut Arc<Lock<FdGroup<MAX_FDS>>>,
    copy: bool,
    close: impl FnMut(&Chan),
) {
    let fresh = if copy {
        Arc::new(Lock::new("fdgrp", port::fdgrp::copy_of(slot)))
    } else {
        Arc::new(Lock::new("fdgrp", FdGroup::new()))
    };
    release_fd_group(slot, fresh, close);
}

/// Release the old namespace without allocating another group for a process
/// that cannot use it. Only exiting processes may share this empty
/// replacement.
pub fn empty_pgrp() -> Arc<Lock<Pgrp>> {
    let node = LockNode::new();
    let mut guard = EMPTY_PGRP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("pgrp", Pgrp::new())));
    }
    guard.as_ref().unwrap().clone()
}

static EMPTY_PGRP: Lock<Option<Arc<Lock<Pgrp>>>> = Lock::new("emptypgrp", None);

/// The exit sweep's shared EMPTY env group (husks only; see empty_pgrp).
pub fn empty_env_group() -> Arc<Lock<EnvGroup>> {
    let node = LockNode::new();
    let mut guard = EMPTY_ENVGROUP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("env", EnvGroup::new())));
    }
    guard.as_ref().unwrap().clone()
}

static EMPTY_ENVGROUP: Lock<Option<Arc<Lock<EnvGroup>>>> = Lock::new("emptyenvgrp", None);

/// The exit sweep's shared EMPTY rendezvous group (husks only; see
/// empty_pgrp).
pub fn empty_rendez_group() -> Arc<Lock<RendezGroup>> {
    let node = LockNode::new();
    let mut guard = EMPTY_RENDEZGROUP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("rendez", RendezGroup::new())));
    }
    guard.as_ref().unwrap().clone()
}

static EMPTY_RENDEZGROUP: Lock<Option<Arc<Lock<RendezGroup>>>> = Lock::new("emptyrgrp", None);

/// The donor closepgrp, mount half included (x86_64 ab0a977, 19-10
/// cont 6): swap the namespace group in `slot` for `fresh` and, only
/// when this holder had the LAST reference, close-dispatch every
/// mount-table chan (each point's `from` and its whole chain) one at a
/// time, outside the group lock (a Tclunk can park).  A plain Arc drop
/// never Tclunks them: every mounted tree's root/attach fid leaks
/// server-side (rio's wsys attach carries a window reference, so a
/// window whose shell exits never deletes).
pub(crate) fn release_pgrp(slot: &mut Arc<Lock<Pgrp>>, fresh: Arc<Lock<Pgrp>>, mut close: impl FnMut(&Chan)) {
    let detached = core::mem::replace(slot, fresh);
    if let Some(group) = Arc::into_inner(detached) {
        let mut chans = {
            let node = LockNode::new();
            group.lock(&node).take_mount_chans()
        };
        for c in chans.drain(..) {
            close(&c);
            drop(c);
        }
    }
}

/// Release group handles before the scheduler reaps the process slot. Close
/// mount channels for the last namespace holder. Drop slash and dot without
/// dispatching a blocking clunk during teardown; the server can retain those
/// fids until it exits.
pub fn sweep_husk_payloads(proc: &mut Proc) {
    release_pgrp(&mut proc.pgrp, empty_pgrp(), port::namec::close_chan);
    proc.env_group = empty_env_group();
    proc.rgrp = empty_rendez_group();
    let _ = proc.slash.take();
    let _ = proc.dot.take();
}


/// devproc-lite's write hook: append the note to the
/// ADDRESSED pid's queue — no broadcast, no group semantics.  The write is
/// the whole posting path (libc postnote(PNPROC) lands here via
/// /proc/N/note); delivery happens at the target's next return-to-EL0
/// boundary (trap.rs's deliver_notes).  PROC_TABLE-brief.  Registered with
/// port::devproc at boot (main.rs under dev_exec).
pub fn post_note(pid: u64, msg: &[u8]) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    push_note(p, msg)
}

// ---------------------------------------------------------------------------
// devproc's proc-table hooks — the ps(1) data source
// (list/info) and init's ctl priority record (set_pri).  The note-post
// hook's siblings; registered with port::devproc at boot (main.rs under
// dev_exec).  All PROC_TABLE-brief.
// ---------------------------------------------------------------------------

/// The donor statename string for a ProcState (9k devproc.c's statename[]
/// subset — r9's ProcState has exactly these four variants).
fn state_name(s: ProcState) -> &'static str {
    match s {
        ProcState::Ready => "Ready",
        ProcState::Running => "Running",
        ProcState::Blocked => "Blocked",
        ProcState::Moribund => "Moribund",
    }
}

/// devproc's root-listing hook: the LIVE (non-Moribund) pids,
/// ascending by table slot (ps's dirreadall content).  A Moribund slot
/// is swept on its CPU's next scheduler pass; until the sweep it stayed
/// pinned and dead, and the filter read the same — the donor's dir
/// listing skips Dead procs the same way.
pub fn proc_list_live() -> Vec<u64> {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table
        .procs
        .iter()
        .flatten()
        .filter(|p| p.state != ProcState::Moribund)
        .map(|p| p.pid)
        .collect()
}

/// devproc's per-pid info hook: the status/args data, LENT — the
/// name, the donor-statename state, the exec-recorded argv (NUL-joined;
/// empty for a never-exec'd proc) and the recorded ctl priority.  The
/// name and the arguments are this proc's own, good only inside the
/// call (PROC_TABLE is held meanwhile), so a `ps` line copies them out
/// and clones nothing.  False for a missing or Moribund pid (the
/// donor's Eprocdied shape — devproc maps it to "no such process").
pub fn proc_info(pid: u64, lend: &mut dyn FnMut(port::devproc::ProcInfo<'_>)) -> bool {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
        return false;
    };
    if p.state == ProcState::Moribund {
        return false;
    }
    lend(port::devproc::ProcInfo {
        name: &p.name,
        user: &p.user,
        state: state_name(p.state),
        args: &p.argv,
        pri: p.pri,
    });
    true
}

/// devproc's `kill` ctl (the donor's CMkill): mark the process and queue
/// `sys: killed` past the queue's cap, waking it, so its next return to
/// EL0 exits whatever handler it has.
pub fn proc_kill(pid: u64) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    if p.state == ProcState::Moribund {
        return Err("devproc: no such process");
    }
    const KILLED: &[u8] = b"sys: killed";
    let mut note = Note { buf: [0; ERRMAX], len: KILLED.len() };
    note.buf[..KILLED.len()].copy_from_slice(KILLED);
    p.killed = true;
    p.note_queue.push_front(note);
    if p.state == ProcState::Blocked {
        p.sleep_until = 0;
        wake_locked(p);
    }
    Ok(())
}

/// devproc's `ns` hook: the pid's mount table and the name of its dot,
/// lent with PROC_TABLE released (the group has its own lock).
pub fn proc_ns(pid: u64, lend: &mut dyn FnMut(&Pgrp, &[u8])) -> bool {
    let (pgrp, dot) = {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let Some(p) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
            return false;
        };
        if p.state == ProcState::Moribund {
            return false;
        }
        (p.pgrp.clone(), p.dot.as_ref().map(|c| c.path.clone()).unwrap_or_default())
    };
    let node = LockNode::new();
    lend(&pgrp.lock(&node), &dot);
    true
}

/// Record `pri N` on the addressed process. Missing and moribund targets are
/// rejected.
pub fn proc_set_pri(pid: u64, pri: u32) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    if p.state == ProcState::Moribund {
        return Err("devproc: no such process");
    }
    p.pri = pri;
    Ok(())
}

/// devproc's ctl hook: record the "private" write on the ADDRESSED pid
/// (the donor CMprivate's p->privatemem = 1) — the x86_64 sibling's
/// shape, so the port hook surface stays arch-uniform.
pub fn proc_set_private(pid: u64) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    if p.state == ProcState::Moribund {
        return Err("devproc: no such process");
    }
    p.privatemem = true;
    Ok(())
}

/// What a `waitstop` writer finds, under PROC_TABLE: the
/// process is gone (or going — Moribund), the writer is recorded on it, or
/// another writer is recorded there still.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitExit {
    Gone,
    Waiting,
    InUse,
}

/// `waitstop`'s writer's half, on the table the caller holds: the writer
/// `waiter` is recorded on the process `pid`, unless that process is gone
/// or going, or another writer that is still there is recorded on it (the
/// donor's `p->pdbg`, one debugger: its Einuse).  A writer that is itself
/// gone left its place, as far as this can see: found by table slot AND
/// pid, as a parent is.
fn record_exit_waiter(table: &mut ProcTable, pid: u64, waiter: ParentRef) -> WaitExit {
    let live = |id: ParentRef| {
        table
            .procs
            .get(usize::from(id.slot))
            .and_then(|slot| slot.as_ref())
            .is_some_and(|p| p.pid == id.pid && p.state != ProcState::Moribund)
    };
    let Some(index) = table.procs.iter().position(|p| p.as_ref().is_some_and(|p| p.pid == pid))
    else {
        return WaitExit::Gone;
    };
    let target = table.procs[index].as_ref().expect("the index is of a proc");
    if target.state == ProcState::Moribund {
        return WaitExit::Gone;
    }
    if let Some(first) = target.exit_waiter
        && first.pid != waiter.pid
        && live(first)
    {
        return WaitExit::InUse;
    }
    table.procs[index].as_mut().expect("the index is of a proc").exit_waiter = Some(waiter);
    WaitExit::Waiting
}

/// `waitstop`'s writer's retreat: a writer that is not waiting after all
/// (a note came) takes its record off the process `pid`.
fn forget_exit_waiter(table: &mut ProcTable, pid: u64, waiter: ParentRef) {
    if let Some(target) =
        table.procs.iter_mut().flatten().find(|p| p.pid == pid && p.exit_waiter == Some(waiter))
    {
        target.exit_waiter = None;
    }
}

/// devproc's ctl hook: `waitstop` on `pid` — the writer blocks until the
/// process has exited, however it exits (the donor's `procstopwait`, whose
/// verb also returns on a stop; r9 has no stop).  The writer is recorded
/// on the process it waits for, and `exit_tail` wakes it: every death goes
/// through there, a thread's by a fault or a kill no less than a return's.
/// The wait is level-triggered — the record and the state it is read
/// against share PROC_TABLE with the wake — so a writer that comes after
/// the exit finds the process gone and returns at once.  The lost-wakeup
/// contract is the table's: the flag is cleared before the record, and
/// `block` consumes it under the lock.  A note is answered before the wait
/// is taken again, as every blocking loop's is; a process does not wait
/// for itself (the donor's would sleep for ever).
///
/// The x86_64 half is plan 09-13's; this is its port, plan 09-14's — its
/// proof is the suite's in a guest (aarch64 has no host-runnable
/// MockStack).
pub fn proc_wait_stop(pid: u64) -> Result<()> {
    let me = {
        let me = current().ok_or("devproc: no current process")?;
        ParentRef::of(&me)
    };
    if pid == me.pid {
        return Err("devproc: a process cannot wait for itself");
    }
    loop {
        port::smp::prepare_block();
        let found = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            record_exit_waiter(&mut table, pid, me)
        };
        match found {
            WaitExit::Gone => return Ok(()),
            WaitExit::InUse => return Err("devproc: wait in use"),
            WaitExit::Waiting => {}
        }
        if note_pending() {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            forget_exit_waiter(&mut table, pid, me);
            return Err("interrupted");
        }
        block();
    }
}

/// `waitstop`'s other end: the process in table slot `slot`
/// with `pid` is exiting — the writer recorded on it, if one is, is found
/// by table slot AND pid (as a parent is) and woken in the wake critical
/// section; the record is taken under the lock a writer records under, so
/// one that landed before is seen and one that lands after finds the
/// process going.  The donor's `pexit`: `if(up->pdbg) wakeup(&up->pdbg->sleep)`.
pub fn wake_exit_waiter(slot: u16, pid: u64) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(waiter) = table
        .procs
        .get_mut(usize::from(slot))
        .and_then(|entry| entry.as_mut())
        .filter(|p| p.pid == pid)
        .and_then(|p| p.exit_waiter.take())
    else {
        return;
    };
    let Some(p) = table
        .procs
        .get_mut(usize::from(waiter.slot))
        .and_then(|entry| entry.as_mut())
        .filter(|p| p.pid == waiter.pid && p.state != ProcState::Moribund)
    else {
        return;
    };
    wake_locked(p);
}

/// The note-queue append shared by post_note (per-pid) and the
/// note-group post: Moribund targets and full queues are skipped per the
/// donor's postnote failure shape (the caller's group post ignores
/// individual failures — pgrpnote's waserror skip).  A Blocked target is
/// READIED (the donor postnote's ready(p)): the note must reach a proc
/// parked in an indefinite device read — the read's loop re-runs on
/// wake, sees the pending note, and errors "interrupted" (the
/// note-interruptible blocking-IO contract; without the wake, a kill
/// note to a parked reader sits queued forever and the reader's session
/// never tears down — the 19-08 session-exit variance).
fn push_note(p: &mut Proc, msg: &[u8]) -> Result<()> {
    if p.state == ProcState::Moribund {
        return Err("devproc: no such process");
    }
    if p.note_queue.len() >= NOTE_QUEUE_CAP {
        return Err("devproc: note queue full");
    }
    let mut note = Note { buf: [0; ERRMAX], len: msg.len().min(ERRMAX - 1) };
    note.buf[..note.len].copy_from_slice(&msg[..note.len]);
    p.note_queue.push_back(note);
    if p.state == ProcState::Blocked {
        p.sleep_until = 0;
    }
    wake_locked(p);
    Ok(())
}

/// The current proc has a queued note (the blocking-IO loops' interrupt
/// probe — the donor's `if(!notepending())` around every sleep).
pub fn note_pending() -> bool {
    match current() {
        Some(p) => !p.note_queue.is_empty(),
        None => false,
    }
}

/// devcons's migration-freeze probe: unwind a console read so its syscall
/// restarts at the frozen EL0 boundary.
pub fn cons_freeze_pending() -> bool {
    match current() {
        Some(p) => p.freeze_restart,
        None => false,
    }
}

/// devproc's notepg latch: a live pid's note group.
pub fn proc_noteid(pid: u64) -> Result<u64> {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table
        .procs
        .iter()
        .flatten()
        .find(|p| p.pid == pid && p.state != ProcState::Moribund)
        .map(|p| p.noteid)
        .ok_or("devproc: no such process")
}

/// devproc's notepg write (the donor's pgrpnote): the note to every live
/// user process of group `noteid` but the writer; Moribund members and
/// full queues are skipped (push_note's refusals).
pub fn post_note_group(noteid: u64, msg: &[u8]) {
    post_note_group_except(noteid, msg, current().map(|p| p.pid));
}

fn post_note_group_except(noteid: u64, msg: &[u8], writer: Option<u64>) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if p.noteid == noteid && !p.is_kproc && Some(p.pid) != writer {
            let _ = push_note(p, msg);
        }
    }
}

/// Post the console interrupt note to the groups of the supplied readers.
pub fn post_note_group_of_members(readers: &[u64], msg: &[u8]) {
    let node = LockNode::new();
    let mut groups: Vec<u64> = Vec::new();
    {
        let table = PROC_TABLE.lock(&node);
        for p in table.procs.iter().flatten() {
            if readers.contains(&p.pid)
                && p.state != ProcState::Moribund
                && !groups.contains(&p.noteid)
            {
                groups.push(p.noteid);
            }
        }
    }
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if groups.contains(&p.noteid) {
            let _ = push_note(p, msg);
        }
    }
}

/// The calling proc's pid (devcons's `current` hook — the generic
/// twin of pipe_current_pid, which stays named for devpipe's registration
/// site).  Syscall context only — a device op always has a current proc.
pub fn current_pid() -> u64 {
    current().expect("device op with no current process").pid
}

/// The calling proc's user bytes (devcons's UserHooks.current — the
/// #c/user serve, devcap's eve gate and user-match read).
pub fn current_user() -> Vec<u8> {
    current().expect("user read with no current process").user.clone()
}

#[cfg(dev_cap)]
pub fn principal_issuer() -> bool {
    let Some(p) = current() else { return false };
    if !p.privatemem || !p.no_legacy {return false}
    let Some(source) = p.text_source.clone() else {return false};
    drop(p);
    port::devcap::issuer_image(b"arm64",source.backing.file_len(),|off,buf|source.read_at(off,buf)).unwrap_or(false)
}

/// Mutate the calling proc's user (devcons's UserHooks.set — devcap
/// capuse's success path, the donor's `kstrdup(&up->user, to)`).
pub fn set_current_user(user: Vec<u8>) {
    current().expect("user set with no current process").user = user;
}

/// Harvey port/proc.c `renameuser(old, new)`: every proc whose user is
/// exactly `old` becomes `new` (devcons's rename hook, run by a
/// `#c/hostowner` write; the writer is one of them).
///
/// PROC_TABLE's lock is held without allocating or freeing.  Each round
/// counts the matches under the lock, drops it, allocates one copy of
/// `new` per match (plus room for the displaced names), then retakes the
/// lock and swaps a copy into every proc that STILL matches.
///
/// In between, the table can change:
/// - A matching proc that exited or changed user (`capuse`) is skipped by
///   the re-check.  Its unused copy is freed after the lock drops.
/// - A proc that appeared with the old user (an rfork copy) can leave the
///   round one copy short.  The round then stops, frees what it displaced
///   outside the lock, and the loop counts again.
///
/// The loop ends only after a locked pass in which every proc still
/// matching was renamed, so at that point no proc carries the old name.
/// The displaced names are freed after the lock drops.
pub fn rename_user(old: &[u8], new: &[u8]) {
    rename_user_with(old, new, || {});
}

/// `rename_user` with a seam run while the lock is dropped between a
/// round's count and its assignment (the race tests use it).
fn rename_user_with(old: &[u8], new: &[u8], mut between: impl FnMut()) {
    let mut spare: Vec<Vec<u8>> = Vec::new();
    loop {
        let need = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            table.procs.iter().flatten()
                .filter(|p| p.user.as_slice() == old && port::principal::of(p.pid).is_none()).count()
        };
        while spare.len() < need {
            spare.push(new.to_vec());
        }
        let mut displaced: Vec<Vec<u8>> = Vec::with_capacity(spare.len());
        between();
        let short = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let mut short = false;
            for p in table.procs.iter_mut().flatten() {
                if p.user.as_slice() != old || port::principal::of(p.pid).is_some() {
                    continue;
                }
                let Some(name) = spare.pop() else {
                    short = true;
                    break;
                };
                // Within the reserved capacity: no allocation.
                displaced.push(core::mem::replace(&mut p.user, name));
            }
            short
        };
        drop(displaced);
        if !short {
            return;
        }
    }
}

/// The calling proc's `RFNOLEGACY` bit (namec's containment hook, D-10).
/// A context with no current process is not flagged.
pub fn current_no_legacy() -> bool {
    current().map(|p| p.no_legacy).unwrap_or(false)
}

/// The calling proc's mount-table handle (`#m`'s dial seam, DIST-15).
pub fn current_pgrp() -> Option<Arc<Lock<Pgrp>>> {
    current().map(|p| p.pgrp.clone())
}

/// The calling proc's root chan (`#m`'s dial seam).
pub fn current_slash() -> Option<Chan> {
    current().and_then(|p| p.slash.as_ref().map(|c| c.dup()))
}

/// The calling proc's dot chan (`#m`'s dial seam).
pub fn current_dot() -> Option<Chan> {
    current().and_then(|p| p.dot.as_ref().map(|c| c.dup()))
}

/// devcons's block hook: park the calling proc in its cons
/// read until the tick's cons_input_wake readies it (input pending).  The
/// register-then-block order cannot lose a wake: cons_waiting
/// is set before block(), and cons_input_wake's PROC_TABLE critical
/// section publishes wake_pending + the Ready transition against it —
/// block()'s flag consume under the same lock either sees a wake that
/// landed mid-window (returns without sleeping) or blocks first and is
/// readied.  The flag clears on resume — the
/// reader's post-wake drain re-checks the ring regardless (a spurious
/// wake re-blocks).
pub fn cons_block_current() {
    let mut cur = current().expect("cons read with no current process");
    cur.cons_waiting = true;
    block();
    // Resumed inside the syscall handler by the sched loop's swtch; this
    // proc is current again (the blocked_in_kernel resume path).
    cur.cons_waiting = false;
    if cur.freeze_interrupt.swap(false, Ordering::AcqRel) {
        cur.freeze_restart = true;
    }
}

/// The tick's cons wake: ready every cons-waiting Blocked proc —
/// the caller (timer.rs) has already seen the PL011 RX ring non-empty via
/// the lock-free peek.  PROC_TABLE from tick (trap) context is the
/// reschedule() precedent: the lock is IRQ-safe (IrqSpinLock, rank 50) and
/// only ever held briefly.  wake_locked publishes wake_pending even for a
/// cons-waiting proc caught mid-block-window (still Running), so its
/// block() returns without parking (SMP-03, Pitfall 4).
pub fn cons_input_wake() {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if p.cons_waiting {
            wake_locked(p);
        }
    }
}

/// Non-RFPROC rfork(RFNOTEG)'s note-group half (9k sysproc.c:82 —
/// `if(flag & RFNOTEG) up->noteid = incref(&noteidalloc)`): the CALLER
/// joins a fresh note group.  init's fexec child does this before exec'ing
/// rc, so a console DEL interrupts the shell's group and never init.
pub fn rfork_noteg_split(proc: &mut Proc) {
    proc.noteid = NEXT_NOTEID.fetch_add(1, Ordering::Relaxed);
}

/// Non-RFPROC rfork(RFREND)'s rendezvous-group half (9k sysproc.c:69-72
/// — `if(flag & RFREND) { org = up->rgrp; up->rgrp = newrgrp(); ... }`):
/// the CALLER joins a fresh empty group.
pub fn rfork_rendez_split(proc: &mut Proc) {
    proc.rgrp = Arc::new(Lock::new("rendez", RendezGroup::new()));
}

/// The rendezvous wake half (9k sysrendezvous's found arm): the sleeper
/// named by `pid` is handed the waker's value (its block() returns it via
/// proc.rendval) and readied.  Caller MUST already have taken the sleeper
/// entry off its group.  The PROC_TABLE idiom (post_wait_record's shape):
/// table-resident procs, briefly locked, never from IRQ context (the
/// syscall handler is the only caller).  rendval is written in the SAME
/// critical section as the wake_pending publish + Blocked→Ready
/// transition, so the woken (or about-to-block, flag-consuming) sleeper
/// reads a fully-written value after its block()'s lock acquire pairs
/// with this section's release.
///
/// No 9k `while(p->mach != 0)` spin: with the wake critical section under
/// PROC_TABLE and block()'s flag-consume + Blocked-set under the same
/// lock, the waker either readies a fully-blocked sleeper or leaves
/// wake_pending for its block() to consume — no handshake spin either way.
pub fn rendez_wake(pid: u64, value: u64) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return; // died between the park and the wake (the exit sweep removes it)
    };
    p.rendval = value;
    wake_locked(p);
}

/// Exit-time rendezvous sweep (9k's pexit removes the proc from the
/// rendezvous hash the same way): a killed/exited sleeper must never
/// linger as a wake target in its group.
pub fn rendez_remove(proc: &mut Proc) {
    let rgrp = proc.rgrp.clone();
    let node = LockNode::new();
    rgrp.lock(&node).remove_pid(proc.pid);
}

/// The tick's timeout sweep (the donor's tsleep wakeup + alarm.c's
/// alarmkproc expiry arm, plus the note-interruptible sleep):
/// per proc, the ALARM expiry arm runs FIRST (posting the "alarm" note
/// and disarming — the donor's `rp->alarm = 0`), THEN the sleep wake arm
/// readies a Blocked sleeper whose deadline passed OR whose note_queue is
/// non-empty (a posted note interrupts the sleep — the donor tsleep
/// shape; the sleeper's sys_sleep discriminates early-wake-vs-expiry
/// against its local deadline copy, so this arm's alarm-first ordering
/// makes an alarm fired at the same tick interrupt a sleep that would
/// otherwise expire).  sleep_until clears either way.  Notes append via
/// push_note (Moribund/full-queue skips are the donor pgrpnote's
/// waserror shape); delivery rides the return-to-EL0 boundary
/// unchanged.  PROC_TABLE from tick (trap) context — the reschedule()
/// precedent (the module header's locking discipline: IrqSpinLock, rank
/// 50, brief sections).
///
/// SMP-03 (Pitfall 4): the expiry condition is evaluated REGARDLESS of
/// the proc's state — a sleeper caught mid-block-window (still Running,
/// its block() not yet under this lock) gets `wake_pending` published
/// (Release) without the Ready transition, so its block() consumes the
/// flag and returns without parking past its expiry.
pub fn tick_timeouts(now: u64) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if p.alarm_at != 0 && now >= p.alarm_at {
            p.alarm_at = 0;
            let _ = push_note(p, b"alarm");
        }
        if p.sleep_until != 0 && (now >= p.sleep_until || !p.note_queue.is_empty()) {
            p.sleep_until = 0;
            wake_locked(p);
        }
    }
}

/// devdup/devsrv's fd resolver hook: the CALLING proc's fd N as
/// a reference clone (the donor fdtochan incref shape — a pipe end's
/// open count bumps, so the resolved chan is a real second reference the
/// close dispatch balances).  None before the first proc exists.
pub fn current_fd_resolve(fd: u64) -> Option<Chan> {
    current()?.fd_ref_clone(fd)
}

/// devdup's listing hook: the CALLING proc's open fds as
/// (fd, mode) pairs (the `#d` root directory read).
pub fn current_fd_list() -> Vec<(u64, u32)> {
    let Some(p) = current() else {
        return Vec::new();
    };
    let node = LockNode::new();
    p.fd_group.lock(&node).list_open()
}

/// Find the parent and post the wait record under PROC_TABLE. A matching slot
/// with a different pid belongs to a new process and must not receive this
/// child's status.
///
/// SMP-03 (D-22, Pitfall 4): the record push, the wake_pending publish
/// (Release) and the Blocked→Ready transition share ONE PROC_TABLE
/// critical section, paired with the parent's block() flag-consume +
/// Blocked-set under the same lock — so an AWAITing parent either
/// consumes the flag and re-checks (finding the record) or is readied
/// here.  (Setting the flag BEFORE the lock, as the plan's shorthand
/// suggests, would re-open the race: the parent could consume the flag,
/// re-check before the push is visible to it, and re-block past the
/// queued record.)
pub fn post_wait_record(parent: Option<ParentRef>, pid: u64, msg: &[u8]) {
    let Some(id) = parent else { return };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(parent) = table
        .procs
        .get_mut(usize::from(id.slot))
        .and_then(|slot| slot.as_mut())
        .filter(|p| p.pid == id.pid && p.state != ProcState::Moribund)
    else {
        return;
    };
    push_wait_record(parent, pid, msg);
}

/// The wait record and its wake, on a parent the caller holds the table
/// lock for (post_wait_record's body, apart from the finding).
fn push_wait_record(parent: &mut Proc, pid: u64, msg: &[u8]) {
    let mut rec = WaitRecord { pid, msg: [0; ERRMAX], msg_len: msg.len().min(ERRMAX) };
    rec.msg[..rec.msg_len].copy_from_slice(&msg[..rec.msg_len]);
    parent.wait_records.push_back(rec);
    wake_locked(parent);
}

/// Create a child with its own root and kernel stack. `rfork_copy` selects
/// private or shared mappings and groups from the flags. Seed x0 = 0 in the
/// child's trap frame and enqueue it only after setup succeeds. The parent
/// receives the child's pid.
///
/// The namespace group + slash/dot inheritance per fork(2)
/// and 9k sysproc.c sysrfork — RFPROC with NEITHER RFNAMEG nor RFCNAMEG
/// SHARES the parent's pgrp (Arc clone); RFNAMEG gives the child a fresh
/// COPY (pgrpcpy); RFCNAMEG gives the child a fresh EMPTY group (the
/// newns wipe).  slash/dot are value-dup'd (donor incref shape).
pub fn rfork_clone(
    parent: &mut Proc,
    frame: &TrapFrame,
    flag: u64,
    child_sp: Option<usize>,
) -> Result<u64> {
    // A member's fork is a join (`FAMILY_JOINS`): the gate is held from
    // before the parent's mappings and break are read, to after the child
    // is in the family — no arm moves either meanwhile.  The parent that
    // founds a family takes none: it is in no family until the copy is
    // done, so no arm holds it.
    let _join = parent.rfmem_family.is_some().then(rfmem_join_enter);
    let nowait = flag & port::rfork::RFNOWAIT != 0;
    let name = core::str::from_utf8(&parent.name).unwrap_or("fork");
    let mut child = new_user_proc(name)?;
    // The copy is in flight from here to the child's enqueue: the pager
    // keeps the heavy floor the fork began with meanwhile
    // (`swap_arch::FORK_IN_FLIGHT`).
    let _fork = crate::swap_arch::ForkInFlight::enter(parent.pid, parent.mapping_log.len());

    // Everything from here is fallible, and the child is already
    // PROC_TABLE-resident (new_user_proc inserts it Ready with a null
    // frame).  A mid-copy Err that just returned would leave the
    // half-built child Runnable in the table — the scheduler's pick_next
    // would eventually pick it and trap_return on CURFRAME = 0 (an EL1h
    // abort from an ordinary OOM) — and leak its pages.  Unwind instead:
    // mark Moribund, free the pages already copied, then the root-table
    // page and kstack by their recorded PAs.
    let image_id = parent.text_source.as_ref().map(|source| source.image_id);
    let undo = flag & port::rfork::RFSTACK != 0;
    if let Err(msg) = rfork_copy(parent, &mut child, frame, flag, child_sp) {
        if undo {
            rfstack_undo(parent, frame.sp as usize);
        }
        child.state = ProcState::Moribund;
        // The child never exits through the exit tail, so its reverse-map
        // entries go here: an entry whose record is gone makes the evictor
        // keep that frame until the end of the boot.
        if let Some(cache) = crate::pagealloc::page_cache() {
            cache.remove_proc_rmaps(child.rmap_slot());
        }
        // The copied pages' child-table entries die with the root-table
        // page below; the kernel-side KZERO+PA aliases stay mapped, per
        // the free_root_table_and_kstack convention.  The release pivot
        // keeps RFMEM-shared pages alive (the parent still holds its
        // share) while the fresh copies free as before.
        // The child is mid-construction and was never enqueued, so nobody
        // else can be in its log: taken and dropped on this CPU.
        let log = child.mapping_log.take();
        let segments = parent.segments.as_ref();
        log.for_each(|rec| {
            // A frame owned by the image cache may still be mapped by the parent. Remove
            // the child's reverse mappings but leave reclamation to the cache.
            if frame_is_cached(segments, image_id, child.pid, child.exec_gen, &rec) {
                return;
            }
            if release_user_page(rec.phys as u64) {
                if rec.size == port::mem::PAGE_SIZE_2M {
                    if let Err(err) =
                        pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                    {
                        println!("rfork: unwind deallocate user block {:#x}: {err:?}", rec.phys);
                    }
                } else if let Err(err) =
                    pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
                {
                    println!("rfork: unwind deallocate user page {:#x}: {err:?}", rec.phys);
                }
            }
        });
        drop(log);
        crate::swap_arch::release_proc_spaces(&mut child);
        child.free_root_table_and_kstack();
        // The slot goes back here too: this child is freed
        // in place and never reaches a CPU's deferred reap.  The guard is
        // not touched from here on.
        free_dead_slot(child.table_slot, child.pid);
        return Err(msg);
    }
    // The copy succeeded — under RFMEM the pair now co-owns the shared
    // Data/Bss pages: record the family membership (the donor's shared
    // segment GROUP) so brk_'s family arm keeps the members' breaks and
    // mappings identical from here on.
    if flag & port::rfork::RFMEM != 0 {
        rfmem_join(parent, &mut child);
    }
    // The child starts with the parent's user FP/SIMD state — the live
    // registers when the parent owns them (it is on the CPU in its own
    // rfork syscall), its fpsave otherwise; the child is off the CPU, so
    // the copy lands in its fpsave, which its first install restores.
    child.fpsave = crate::fpu::snapshot(&parent.fpsave);
    // An RFNOWAIT child posts no wait record at EXITS and is never
    // reaped by AWAIT, so it must not count toward the parent's AWAIT
    // block-vs-"no children" pivot (Plan 9: an RFNOWAIT child is invisible
    // to pwait).  Counting it left children_live elevated for the rest of
    // the parent's life; the parent's next AWAIT with no queued records
    // then blocked in block() with nothing left to ever wake it.
    if !nowait {
        parent.children_live += 1;
    }
    // The copy succeeded and the child's frame is seeded — enter
    // it into the run queues (Ready ⟺ enqueued; an idle CPU is IPI'd).
    // Before this point the construction-Ready child has a null frame
    // only while no other CPU can pick it (it was never enqueued).
    let child_pid = child.pid;
    enqueue_ready(child_pid);
    Ok(child_pid)
}

/// RFMEM's share arm, for one parent mapping: no copy, no kernel alias —
/// the parent's PA maps straight into the child's INACTIVE root table at
/// the same VA (map_to's temp-recursive dance edits inactive tables), then
/// the refcount records the second sharer.  The parent's mapping stays
/// exactly as it was.  (The sweep in rfork_copy shares the pages it pages
/// in through here too.)
pub(crate) fn rfork_share_mapping(child: &mut Proc, rec: &MappingRecord) -> Result<()> {
    // A 2 MiB block already covering this 4 KiB VA supersedes it.
    if rec.size == PAGE_SIZE_4K {
        let va_win = rec.va & !(port::mem::PAGE_SIZE_2M - 1);
        if child
            .mapping_log
            .get(va_win)
            .is_some_and(|r| r.size == port::mem::PAGE_SIZE_2M)
        {
            return Ok(());
        }
    }
    // A shared RFMEM data page is logically writable by both procs: it
    // must never be selected by the evictor (MEM-15/D-14).
    if rec.kind == SegKind::Data {
        if let Some(cache) = crate::pagealloc::page_cache() {
            cache.mark_data_dirty(PhysAddr::new(rec.phys as u64));
        }
    }
    // The record's own leaf: executable read-only for text, read-only for
    // a shared `SG_RONLY` segment's page, read-write for the RFMEM kinds.
    let entry = match rec.kind {
        SegKind::Text => Entry::ro_user_text(),
        _ => rec.kind.entry(),
    }
    .with_phys_addr(PhysAddr::new(rec.phys as u64));
    // SAFETY: child.root_table names the child's pagealloc'd root table
    // (the construction invariant) — an INACTIVE table edited through its
    // KZERO+PA alias via map_to's temp-recursive dance.  The child is
    // mid-construction: not enqueued on any run queue (rfork_clone
    // enqueues it only after the copy returns), so no CPU's TLB can hold
    // its entries.  The shared page's PA is the parent's live page —
    // refcounted below before any free path can see the child's record.
    unsafe {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        if rec.size == port::mem::PAGE_SIZE_2M {
            let replaced = (*child.root_table)
                .map_user_2m_replacing_l3(
                    &mut physalloc,
                    &mut vmt,
                    entry,
                    rec.va,
                    RootPageTableType::User,
                )
                .map_err(|_| "rfork: child shared 2m map failed")?;
            if let Some(l3) = replaced {
                let _ = pagealloc::deallocate_physpage(l3);
            }
            for i in 0..port::palloc::FRAMES_PER_BLOCK {
                let pva = rec.va + i * PAGE_SIZE_4K;
                if let Some(old) = child.mapping_log.get(pva)
                    && old.size == PAGE_SIZE_4K
                {
                    child.mapping_log.remove(pva);
                    if release_user_page(old.phys as u64) {
                        let _ = pagealloc::deallocate_physpage(PhysAddr::new(old.phys as u64));
                    }
                }
            }
        } else {
            (*child.root_table)
                .map_to(
                    &mut physalloc,
                    &mut vmt,
                    entry,
                    rec.va,
                    PageSize::Page4K,
                    RootPageTableType::User,
                )
                .map_err(|_| "rfork: child shared map failed")?;
        }
    }
    share_user_page(rec.phys as u64);
    if child.mapping_log.insert(*rec).is_err() {
        // No record, no mapping and no share: the unwind walks records,
        // so a page kept without one would never be released.
        if rec.size == port::mem::PAGE_SIZE_2M {
            unmap_user_2m(child.root_table, rec.va);
        } else {
            unmap_user(child.root_table, rec.va);
        }
        release_user_page(rec.phys as u64);
        return Err("rfork: child mapping record failed");
    }
    Ok(())
}

/// Clear the 4 KiB user leaf at `va` in `root_table`, a proc's own root
/// table (the construction invariant): the fork's unwinds on a child
/// under construction, and `release_pages` and `detach_attached_pages`
/// on the CURRENT proc's table, where map_to's per-write TLB invalidate
/// covers this CPU.
pub(crate) fn unmap_user(root_table: *mut RootPageTable, va: usize) {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    // SAFETY: `root_table` names a proc's pagealloc'd root table (the
    // construction invariant), written through its KZERO+PA alias; map_to
    // takes whatever the edit needs itself.
    unsafe {
        let _ = (*root_table)
            .map_to(&mut physalloc, &mut vmt, Entry::empty(), va, PageSize::Page4K, RootPageTableType::User);
    }
}

/// Clear the 2 MiB Level 2 block descriptor at 2 MiB-aligned `va` in `root_table`.
pub(crate) fn unmap_user_2m(root_table: *mut RootPageTable, va: usize) {
    if root_table.is_null() {
        return;
    }
    let mut vmt = VmTraitImpl {};
    // SAFETY: `root_table` names a proc's pagealloc'd root table.
    unsafe {
        let _ = (*root_table).unmap_2m(&mut vmt, RootPageTableType::User, va);
    }
}

/// The read-only arm of the fork, for one parent mapping.  MEM-16: user
/// text — and the image's other read-only pages — is SHARED
/// through `palloc.hash`, not copied: the child maps the parent's cached
/// frame read-only and joins the reverse map, and a later fault by either
/// process hits the same frame.  A page the cache does not hold — no
/// cache, or evicted since — takes the copy arm.  So does a page no whole
/// page of the image: the parent keeps such a page under a key of its
/// own, and the child's copy is a page of its own (the copy arm's).
fn rfork_share_image_page(
    parent: &Proc,
    child: &mut Proc,
    rec: &MappingRecord,
    text_copy: &mut crate::textcopy::TextCopy,
) -> Result<()> {
    let file_page = parent.segments.as_ref().and_then(|segments| {
        let page = segments.image.page(rec.va)?;
        (page.read.len > 0).then_some(page.read.file_page()).flatten()
    });
    let (Some(cache), Some(source), Some(file_page)) =
        (crate::pagealloc::page_cache(), parent.text_source.as_ref(), file_page)
    else {
        return rfork_copy_mapping(parent, child, rec, text_copy);
    };
    let key = PageKey::new(source.image_id, file_page);
    // The lookup and the child's reverse-map entry are ONE critical
    // section (`claim`): no eviction that begins after it can miss the
    // child's mapping, however long the map below takes.  The record is
    // published last.
    let rmap = RmapEntry { proc_slot: child.rmap_slot(), page_va: rec.va };
    let Some(page) = cache.claim(key, rmap) else {
        return rfork_copy_mapping(parent, child, rec, text_copy);
    };
    let leaf = crate::fault::page_entry(rec.kind).with_phys_addr(page.pa);
    // SAFETY: child.root_table names the child's pagealloc'd root table
    // (the construction invariant); the child is mid-construction and not
    // enqueued, and map_to's temp-recursive dance edits inactive tables.
    let mapped = unsafe {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        (*child.root_table)
            .map_to(&mut physalloc, &mut vmt, leaf, rec.va, PageSize::Page4K, RootPageTableType::User)
    };
    if mapped.is_err() {
        // Not installed: the entry must not outlive it, or the evictor
        // would keep the frame for good.
        cache.remove_rmap(key, rmap);
        return Err("rfork: child shared text map failed");
    }
    if child.mapping_log.insert(MappingRecord::at(rec.va, page.pa.addr() as usize, rec.kind)).is_err() {
        // A mapping without its record must not stand: the entry and the
        // leaf go, or the evictor would keep the frame for a mapping no
        // exit walk of the child's ever finds.
        cache.remove_rmap(key, rmap);
        unmap_user(child.root_table, rec.va);
        return Err("rfork: child mapping record failed");
    }
    Ok(())
}

/// Copy private pages, including Tos, non-shared stacks and uncached image
/// pages. Access both frames through their KZERO+PA kernel
/// aliases (map_to REPLACES existing entries, so re-mapping the
/// exec/fault-side alias is idempotent); the child's fresh page maps into
/// its INACTIVE root table at the same VA with the same segment kind, and
/// the record goes in last.  A failure after the page is taken gives the
/// page back, and a mapping that gets no record is unmapped first.
/// RAII frame pin holding a parent page resident across `allocate_physpage()`
/// and `copy_page` inside `rfork_copy_mapping`.
struct FramePin(Option<u64>);

impl FramePin {
    fn pin(pa: u64) -> Self {
        #[cfg(not(test))]
        if pagealloc::pin_frame(pa).is_ok() {
            return Self(Some(pa));
        }
        #[cfg(test)]
        let _ = pa;
        Self(None)
    }
}

impl Drop for FramePin {
    fn drop(&mut self) {
        #[cfg(not(test))]
        if let Some(pa) = self.0 {
            let _ = pagealloc::unpin_frame(pa);
        }
    }
}

/// How many times a source page is asked for again under the pager before
/// the fork gives up, as a syscall's pin asks again (`usermem::PIN_TRIES`).
const FORK_PIN_TRIES: usize = 4;

/// A source page of the fork — copied into the child, or shared with it —
/// with its frame pinned and the pin confirmed, as a syscall's pin confirms
/// its own (`usermem::pin_page`): the leaf read back valid, mapping the
/// frame and unmarked, and read before the pin as well.  x86_64's
/// `proc::pin_source` is the pair, and carries the finding: a pin taken
/// after the pager's look at the counts stood on a page the pager was about
/// to commit, and the frame was lost to the pool for the pin.
///
/// A marked or cleared leaf means the pager has the page: the pager is
/// waited out (every taker holds `PROC_TABLE` from its mark to its clear or
/// its let-go), the page is made resident again by the fault path's own
/// settle, and it is asked for again.  No pin is taken on such a leaf: the
/// pager's commit keeps the record until it frees the frame, and a pin
/// taken in that window is one this arm gives back a moment later — a
/// moment the commit's free can land inside.  `Ok(None)`: the record is
/// gone — the pager committed the page, and the alias arm takes it after
/// the walk.  (A host test's mock has a record and no leaf: there the
/// record stands for the leaf, as in `fault::leaf_holds`.)
fn pin_source(parent: &Proc, rec: &MappingRecord) -> Result<Option<FramePin>> {
    for _ in 0..FORK_PIN_TRIES {
        // A stale record is not pinned for: the frame may be another's by now.
        if parent.mapping_log.get(rec.va) != Some(*rec) {
            return Ok(None);
        }
        if !crate::fault::leaf_holds(parent, rec.va, rec.phys as u64) {
            // Wait out a taker's mark: every taker holds `PROC_TABLE` from
            // its mark to its clear or its let-go.
            let node = LockNode::new();
            drop(PROC_TABLE.lock(&node));
            crate::swap_arch::try_cancel_evicting(parent, rec.va);
            // The second-chance sweep may have cleared AF=0: the parent is
            // the current proc, so its table is the active one.
            let _ = crate::vm::ensure_user_leaf_accessed(rec.va);
            continue;
        }
        let pin = FramePin::pin(rec.phys as u64);
        if parent.mapping_log.get(rec.va) != Some(*rec) {
            return Ok(None);
        }
        if crate::fault::leaf_holds(parent, rec.va, rec.phys as u64) {
            return Ok(Some(pin));
        }
        drop(pin);
        let node = LockNode::new();
        drop(PROC_TABLE.lock(&node));
        crate::swap_arch::try_cancel_evicting(parent, rec.va);
        let _ = crate::vm::ensure_user_leaf_accessed(rec.va);
    }
    Err("rfork: the pager kept the page")
}

fn rfork_copy_mapping(
    parent: &Proc,
    child: &mut Proc,
    rec: &MappingRecord,
    text_copy: &mut crate::textcopy::TextCopy,
) -> Result<()> {
    // The source is pinned with its leaf confirmed BEFORE the page is taken
    // (`pin_source`); a record the pager has committed by then is skipped here
    // — `swap_arch::fork_alias_swapped` aliases it right after the walk.
    let Some(_src_pin) = pin_source(parent, rec)? else {
        return Ok(());
    };
    // Dirty promotion removes the parent's Data frame from the cache. Copy dirty
    // pages as private RW pages; only clean copies may stay write-protected and
    // be discarded for a later image reload.
    let parent_untouched_data = rec.kind == SegKind::Data
        && frame_is_cached(
            parent.segments.as_ref(),
            parent.text_source.as_ref().map(|source| source.image_id),
            parent.pid,
            parent.exec_gen,
            rec,
        );
    let pa = pagealloc::allocate_physpage().map_err(|_| "rfork: page alloc failed")?;
    // From here a failure gives the fresh page back: nothing else holds it.
    if let Err(msg) = map_kernel_alias(rec.phys as u64).and_then(|()| map_kernel_alias(pa.addr())) {
        let _ = pagealloc::deallocate_physpage(pa);
        return Err(msg);
    }
    // SAFETY: both pages' KZERO+PA aliases were just (re)mapped r/w in
    // the kernel table above; src names the parent's live page, dst
    // the child's fresh page — one full page copied, non-overlapping.
    // A text page is new instructions written through a DATA alias:
    // copy_page cleans it to PoU and arms the one I-cache sync.
    unsafe {
        let src = physaddr_as_ptr_mut_offset_from_kzero::<u8>(PhysAddr::new(rec.phys as u64));
        let dst = physaddr_as_ptr_mut_offset_from_kzero::<u8>(pa);
        text_copy.copy_page(src, dst, rec.kind == SegKind::Text);
    }
    // Text is UXN-clear/PXN-set and READ-ONLY (shared through
    // `palloc.hash`); rodata is read-only without the execute; untouched
    // data stays RO until its first write fault; every other kind is
    // read-write.
    let entry = match rec.kind {
        SegKind::Text => Entry::ro_user_text(),
        SegKind::Rodata => Entry::ro_user_data(),
        SegKind::Data if parent_untouched_data => Entry::ro_user_data(),
        SegKind::AttachedReadOnly => Entry::ro_user_data(),
        _ => Entry::rw_user_data(),
    }
    .with_phys_addr(pa);
    // SAFETY: child.root_table names the child's pagealloc'd root
    // table (the construction invariant) — an INACTIVE table edited
    // through its KZERO+PA alias via map_to's temp-recursive dance.
    // The child is mid-construction and not enqueued on any run
    // queue, so no CPU's TLB can hold its entries.
    let mapped = unsafe {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        (*child.root_table)
            .map_to(&mut physalloc, &mut vmt, entry, rec.va, PageSize::Page4K, RootPageTableType::User)
    };
    if mapped.is_err() {
        let _ = pagealloc::deallocate_physpage(pa);
        return Err("rfork: child user map failed");
    }
    if child.mapping_log.insert(MappingRecord::at(rec.va, pa.addr() as usize, rec.kind)).is_err() {
        unmap_user(child.root_table, rec.va);
        let _ = pagealloc::deallocate_physpage(pa);
        return Err("rfork: child mapping record failed");
    }
    // Register the child's fresh copy when it is re-readable: shared text
    // joins `palloc.hash` for future sharers; an untouched data copy is
    // droppable under pressure.  The entry goes in BEFORE the frame:
    // once the frame is cached it is droppable, and an evictor finding
    // no entry would treat it as unmapped and free it under the child
    // (the mapping and its record are already in place above).
    if let (Some(cache), Some(source)) =
        (crate::pagealloc::page_cache(), parent.text_source.as_ref())
    {
        // A read-only page's key is the image's page where every process
        // shares it, and the child's own where it does not.
        let key_of = |pid, exec_gen| {
            parent.segments.as_ref().and_then(|segments| {
                segments.image.cache_key(source.image_id, pid, exec_gen, rec.va)
            })
        };
        let cacheable = match rec.kind {
            SegKind::Text | SegKind::Rodata => key_of(child.pid, child.exec_gen),
            SegKind::Data if parent_untouched_data => key_of(child.pid, child.exec_gen),
            _ => None,
        };
        if let Some(key) = cacheable {
            let rmap = RmapEntry { proc_slot: child.rmap_slot(), page_va: rec.va };
            cache.add_rmap(key, rmap);
            let inserted = match rec.kind {
                SegKind::Text | SegKind::Rodata => cache.insert_text(key, pa),
                _ => cache.register_untouched_data(key, pa),
            };
            if inserted.is_err() {
                // Not cached after all (no frame for its table, or another
                // CPU inserted the key first): a private copy, with no
                // entry left behind.
                cache.remove_rmap(key, rmap);
            }
        }
    }
    Ok(())
}

/// r9's RFSTACK: what a thread needs of a fork — the
/// std's `thread::scope` lends a thread a local of the spawning
/// thread's frame, and a frame is a stack page.  Under RFMEM alone the
/// stack pages are copies made at the fork (the donor's rule: SG_STACK
/// is always a fresh copy), so what the thread read was a copy, and
/// what it wrote went to one.  With the flag three things change:
///
/// - every present page of the stack segment is the child's frame (the
///   Tos page is a kind of its own here, and stays the child's copy);
/// - the attached segment the parent is running on (a spawned thread's
///   stack) becomes of the shared class in the parent's list, which the
///   child's mirrors after the walk: the walk shares its present pages
///   by the shared-class arm, and every later fork shares it — a
///   grandchild reads a grandparent's frame;
/// - the child starts on `child_sp`, the call's second argument, not
///   on the stack it now shares with the parent: two processes cannot
///   run on one stack.
///
/// A page absent at the fork stays absent in both and is faulted by
/// each on its own: a thread reads what was lent it, and a frame is
/// lent only while the scope that encloses the spawn lives, so its
/// page was present at the spawn.  The pages the fork shares are never
/// swapped while either holds them (`Proc::stack_shared`, and the
/// shared class for the segment); the swapped ones come back first
/// (`swap_arch::fork_rfstack_page_in`), since a swapped page would be
/// aliased into the child as a copy.
fn rfstack_prepare(parent: &mut Proc, sp: usize) -> Result<()> {
    let stack = parent.segments.as_ref().map(|segments| segments.stack.clone());
    let running = parent.segments.as_mut().and_then(|segments| {
        let at = segments.attached.iter_mut().find(|seg| seg.contains(sp))?;
        if at.shared || at.segment.is_some() {
            return None;
        }
        at.shared = true;
        Some((at.base, at.top))
    });
    crate::swap_arch::fork_rfstack_page_in(
        parent,
        stack.as_ref().map(|r| (r.0.start, r.0.end)),
        running,
    )
}

/// A failed RFSTACK fork's residue in the parent: the child never ran,
/// so the parent holds the pages alone again — the pager may take its
/// stack pages as before, and the segment it runs on is private again
/// (a plain fork copies a private segment; the next RFSTACK one flips
/// it anew).
fn rfstack_undo(parent: &mut Proc, sp: usize) {
    parent.stack_shared = false;
    if let Some(segments) = parent.segments.as_mut()
        && let Some(at) = segments.attached.iter_mut().find(|seg| seg.contains(sp))
    {
        at.shared = false;
    }
}

/// Populate a new child according to the sharing flags and seed its kernel
/// stack with a copy of the parent's frame with x0 = 0. `rfork_clone` unwinds
/// the partial child on error.
fn rfork_copy(
    parent: &mut Proc,
    child: &mut Proc,
    frame: &TrapFrame,
    flag: u64,
    child_sp: Option<usize>,
) -> Result<()> {
    let nowait = flag & port::rfork::RFNOWAIT != 0;
    let rfmem = flag & port::rfork::RFMEM != 0;
    let rfstack = flag & port::rfork::RFSTACK != 0;
    // RFSTACK first: from here the pager leaves the pages alone, and no
    // in-flight eviction of theirs outlives the next step.
    if rfstack {
        parent.stack_shared = true;
        child.stack_shared = true;
        rfstack_prepare(parent, frame.sp as usize)?;
    }
    // Fork: cancel in-flight Pass A evictions on the parent
    // before walking `mapping_log`, and set up `shared_data_space` on RFMEM.
    crate::swap_arch::fork_prepare_parent(parent);
    if rfmem {
        crate::swap_arch::fork_rfmem_setup(parent, child)?;
    }
    // Exclude 2 MiB promotions/demotions on attached shared segments while
    // walking `parent.mapping_log` and until `child.segments` is published.
    let _seg_fork_pins = crate::sharedseg::enter_fork_for_segments(parent.segments.as_ref());
    // Share cached Text/Rodata where possible, otherwise copy and sync
    // executable bytes before the child runs. Tos stays private. RFSTACK shares
    // stack pages; RFMEM shares Data/Bss and subsequent heap growth.
    let mut text_copy = crate::textcopy::TextCopy::new();
    // The walk of the parent's log.  It reads the structure under
    // PROC_TABLE and then runs without the lock, and no step can run under
    // it (maplog.rs): every record comes once, whatever brk's family arm
    // on another CPU records in this log meanwhile.
    let mut copied = Ok(());
    parent.mapping_log.for_each(|rec| {
        if copied.is_err() {
            return;
        }
        // A shared-class attached segment goes by the RFMEM rule (plan
        // 09-05): the parent's frame in the child too, with the record's
        // own leaf.  Every other attached record takes the copy arm,
        // which maps the copy with that leaf as well.
        let attached_shared = matches!(rec.kind, SegKind::Attached | SegKind::AttachedReadOnly)
            && parent
                .segments
                .as_ref()
                .and_then(|segments| segments.attached_at(rec.va))
                .is_some_and(|seg| seg.shared);
        let result = if matches!(rec.kind, SegKind::Text | SegKind::Rodata) {
            rfork_share_image_page(parent, child, &rec, &mut text_copy)
        } else if (rfstack && rec.kind == SegKind::Stack)
            || attached_shared
            || (rfmem && matches!(rec.kind, SegKind::Data | SegKind::Bss))
        {
            match pin_source(parent, &rec) {
                Err(msg) => Err(msg),
                Ok(None) => Ok(()),
                Ok(Some(_pin)) => rfork_share_mapping(child, &rec),
            }
        } else {
            rfork_copy_mapping(parent, child, &rec, &mut text_copy)
        };
        if let Err(msg) = result {
            copied = Err(msg);
        }
    });
    copied?;
    // Discharge the I-cache sync before the child can run any copied
    // text (textcopy.rs carries the why: a recycled page keeps the old
    // owner's instructions for the same VA on the HVF hosts).  An early
    // return above discharges it at drop.
    text_copy.finish();

    // The log covers present pages only. Materialize holes now so the pair
    // cannot fault in two private copies. Restore image bytes for Data,
    // including a partial page shared with Bss; zero only pure Bss pages. Later
    // growth goes through `rfmem_brk_set`.
    if rfmem {
        // The pages the sweep walks are the image's private ones (plan
        // 09-18, `Image::private_page_ranges`): every writable load's, and
        // the heap's wherever it lies — collected before the walk, which
        // needs the parent mutably.
        let sweep: Vec<VirtRange> = parent
            .segments
            .as_ref()
            .map(|segs| segs.image.private_page_ranges(&segs.heap).collect())
            .unwrap_or_default();
        for range in sweep {
            let (start, end) = (range.start(), range.end());
            let mut va = start;
            while va < end {
                if parent.mapping_log.get(va).is_some()
                    || crate::swap_arch::is_rfmem_data_swapped(parent, va)
                {
                    // Already shared (resident or swapped in shared_data_space).
                    va += PAGE_SIZE_4K;
                    continue;
                }
                let kind = parent.segments.as_ref().and_then(|segs| segs.classify(va));
                match kind {
                    Some(SegKind::Data) if parent.text_source.is_some() => {
                        crate::fault::ensure_user_resident(parent, va, va + PAGE_SIZE_4K, false)?;
                        let rec = parent
                            .mapping_log
                            .get(va)
                            .expect("the data page is now mapped");
                        rfork_share_mapping(child, &rec)?;
                    }
                    Some(SegKind::Bss) => {
                        let pa =
                            pagealloc::allocate_physpage().map_err(|_| "rfork: sweep page alloc failed")?;
                        if let Err(err) = map_kernel_alias(pa.addr()) {
                            let _ = pagealloc::deallocate_physpage(pa);
                            return Err(err);
                        }
                        // SAFETY: the page's KZERO+PA alias was just (re)mapped r/w
                        // in the kernel table above; one full fresh page, owned.
                        unsafe {
                            ptr::write_bytes(physaddr_as_ptr_mut_offset_from_kzero::<u8>(pa), 0, PAGE_SIZE_4K);
                        }
                        let entry = Entry::rw_user_data().with_phys_addr(pa);
                        // SAFETY: for both map_to calls below —
                        // parent.root_table is the parent's ACTIVE user table on
                        // this CPU (the parent is the current proc; a proc runs
                        // on exactly one CPU at a time), and the VA was unmapped,
                        // so the per-write TLB invalidate covers the addition —
                        // no stale translation can exist for a previously-invalid
                        // VA; child.root_table is INACTIVE (mid-construction,
                        // never enqueued) and edited via the temp-recursive
                        // dance, so no CPU's TLB can hold its entries.
                        unsafe {
                            let mut physalloc = PhysPageAllocator {};
                            let mut vmt = VmTraitImpl {};
                            if (*parent.root_table)
                                .map_to(
                                    &mut physalloc,
                                    &mut vmt,
                                    entry,
                                    va,
                                    PageSize::Page4K,
                                    RootPageTableType::User,
                                )
                                .is_err()
                            {
                                // The page never published a refcount nor a
                                // mapping record — free it (the brk arm's failure
                                // hygiene), or every failed growth leaks it.
                                let _ = pagealloc::deallocate_physpage(pa);
                                return Err("rfork: sweep parent map failed");
                            }
                            let mut physalloc = PhysPageAllocator {};
                            let mut vmt = VmTraitImpl {};
                            if (*child.root_table)
                                .map_to(
                                    &mut physalloc,
                                    &mut vmt,
                                    entry,
                                    va,
                                    PageSize::Page4K,
                                    RootPageTableType::User,
                                )
                                .is_err()
                            {
                                // The parent's mapping is UNTRACKED (the record
                                // push below never ran for this page) — unmap it
                                // and free the page, or the page leaks and the
                                // parent's exit walk (free_user_mappings) can't
                                // see it to free it (WR-03).  Mirrors the brk
                                // arm's per-member failure unwind.
                                let mut physalloc = PhysPageAllocator {};
                                let mut vmt = VmTraitImpl {};
                                let _ = (*parent.root_table).map_to(
                                    &mut physalloc,
                                    &mut vmt,
                                    Entry::empty(),
                                    va,
                                    PageSize::Page4K,
                                    RootPageTableType::User,
                                );
                                let _ = pagealloc::deallocate_physpage(pa);
                                return Err("rfork: sweep child map failed");
                            }
                        }
                        // The parent's record, then the child's: one that
                        // cannot be had takes both mappings and the page.
                        let rec = MappingRecord::at(va, pa.addr() as usize, SegKind::Bss);
                        let recorded =
                            parent.mapping_log.insert(rec).and_then(|()| child.mapping_log.insert(rec));
                        if recorded.is_err() {
                            parent.mapping_log.remove(va);
                            child.mapping_log.remove(va);
                            unmap_user(parent.root_table, va);
                            unmap_user(child.root_table, va);
                            let _ = pagealloc::deallocate_physpage(pa);
                            return Err("rfork: sweep mapping record failed");
                        }
                        share_new_user_page(pa.addr(), 2);
                    }
                    // Nothing the sweep can hold: no segment covers the
                    // page, or data with no byte source to read.  The page
                    // stays absent, as before the sweep existed.
                    _ => {}
                }
                va += PAGE_SIZE_4K;
            }
        }
    }

    // Fork: alias parent's swapped private pages into child.
    crate::swap_arch::fork_alias_swapped(parent, child, rfmem)?;
    port::principal::fork(parent.pid, child.pid)?;

    // A shared-class attached segment is one segment object
    // with one page map (plan 09-05b, `sharedseg.rs`): the child's list
    // carries the handle, the log walk above shared the pages resident in
    // the parent, and a page neither has touched appears at its first
    // touch by whichever holder touches it.  Until 09-05b the whole
    // segment was materialised here, page by page — the fork's cost was
    // the segment's size, and on a 1 GiB guest a 2 GiB segment could not
    // be forked at all.
    // Mirror the segment map + demand-page byte source so the child's
    // future faults resolve in the child. Publish under PROC_TABLE before
    // releasing `_seg_fork_pins` so subsequent promotions/demotions see the
    // child as a holder.
    let cloned_segments = parent.segments.clone();
    {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        child.segments = cloned_segments;
    }
    drop(_seg_fork_pins);
    child.text_source = parent.text_source.clone();

    // The fd GROUP semantics per fork(2) +
    // 9k sysproc.c sysrfork — RFCFDG = fresh EMPTY table (dupfgrp(nil));
    // RFFDG = a fresh table COPIED slot-by-slot (dupfgrp — pipe chans
    // clone their Arc, so both tables' pipe fds reference the SAME
    // queue); NEITHER = SHARE the parent's handle (Arc clone).  (fork(2)
    // + sysrfork + libc fork() = rfork(RFPROC|RFFDG|RFREND) = COPY
    // govern.)
    child.fd_group = if flag & port::rfork::RFCFDG != 0 {
        Arc::new(Lock::new("fdgrp", FdGroup::new()))
    } else if flag & port::rfork::RFFDG != 0 {
        Arc::new(Lock::new("fdgrp", port::fdgrp::copy_of(&parent.fd_group)))
    } else {
        parent.fd_group.clone()
    };

    // The namespace group + slash/dot, fork(2)/9k sysrfork
    // semantics.  RFNAMEG = fresh COPY of the parent's group (pgrpcpy);
    // RFCNAMEG = fresh EMPTY group (the newns wipe); NEITHER = share the
    // parent's handle (Arc clone).
    child.pgrp = if flag & port::rfork::RFCNAMEG != 0 {
        let node = LockNode::new();
        Arc::new(Lock::new("pgrp", parent.pgrp.lock(&node).new_inheriting()))
    } else if flag & port::rfork::RFNAMEG != 0 {
        let node = LockNode::new();
        Arc::new(Lock::new("pgrp", parent.pgrp.lock(&node).deep_copy()))
    } else {
        parent.pgrp.clone()
    };
    // RFNOMNT: the child's group takes noattach (shared, the parent's too).
    if flag & port::rfork::RFNOMNT != 0 {
        let node = LockNode::new();
        child.pgrp.lock(&node).set_noattach();
    }
    // The env group, fork(2)/9k sysrfork semantics — the
    // SAME shape as the namespace group above: RFENVG = fresh deep COPY
    // of the parent's group (envcpy); RFCENVG = fresh EMPTY group;
    // NEITHER = share the parent's handle (Arc clone).  (fork(2) +
    // sysproc.c + newns's rfork(RFENVG|RFCNAMEG) govern.)
    child.env_group = if flag & port::rfork::RFCENVG != 0 {
        Arc::new(Lock::new("env", EnvGroup::new()))
    } else if flag & port::rfork::RFENVG != 0 {
        let node = LockNode::new();
        Arc::new(Lock::new("env", parent.env_group.lock(&node).deep_copy()))
    } else {
        parent.env_group.clone()
    };
    child.slash = parent.slash.as_ref().map(|c| c.dup());
    child.dot = parent.dot.as_ref().map(|c| c.dup());
    // The user copies at fork (donor proc.c newproc:
    // `kstrdup(p->user, up->user)`) — no rfork flag governs it; a cap
    // the parent presents does NOT carry to the child's user.
    child.user = parent.user.clone();

    // The forkchild frame: a copy of the parent's live frame on the
    // CHILD's kernel stack, with x0 = 0 (the child's wire result).
    let child_frame = (child.kstack_top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame;
    // SAFETY: the aligned child stack top has room for a TrapFrame in its last
    // mapped page. The child cannot run yet and its stack is disjoint from the
    // parent's live source frame.
    unsafe {
        ptr::copy_nonoverlapping(frame, child_frame, 1);
        (*child_frame).x0 = 0;
        // RFSTACK: the child's own stack, the call's second argument
        // (rfork checked its range and alignment).
        if let Some(sp) = child_sp {
            (*child_frame).sp = sp as u64;
        }
    }
    child.frame = child_frame;
    child.parent = Some(ParentRef::of(parent));
    child.nowait = nowait;
    // Donor newproc (9front@350266104f sys/src/9/port/sysproc.c:142-144):
    // the child INHERITS the notify handler; the note queue/last-note/
    // note_ureg start empty (Proc::new's construction).
    child.notify_handler = parent.notify_handler;
    // The note group — 9k sysproc.c:183: WITHOUT RFNOTEG the
    // child INHERITS the parent's noteid; WITH it the child keeps the fresh
    // group id its construction assigned (the donor's newproc incref).
    if flag & port::rfork::RFNOTEG == 0 {
        child.noteid = parent.noteid;
    }
    // The rendezvous group — 9k sysproc.c's RFPROC arm: WITH RFREND the
    // child gets a FRESH empty group; WITHOUT it the child SHARES the
    // parent's handle (Arc clone).  (libc fork() = rfork(RFPROC|RFFDG|
    // RFREND) therefore gives its child a FRESH group; libthread's
    // procs share one — the rendezvous exchange's whole point.)
    child.rgrp = if flag & port::rfork::RFREND != 0 {
        Arc::new(Lock::new("rendez", RendezGroup::new()))
    } else {
        parent.rgrp.clone()
    };
    // The recorded ctl priority is inherited (donor
    // forkchild); the argv record is NOT — a fork child's args are empty
    // until its own exec (Proc::new's construction), so /proc/N/args for
    // a pre-exec child reads EMPTY rather than the parent's.
    child.pri = parent.pri;
    // D-10: RFNOLEGACY is inherited, and the flag on this fork arms the
    // child; exec preserves it (no field reset there).
    child.no_legacy = parent.no_legacy || flag & port::rfork::RFNOLEGACY != 0;
    Ok(())
}

/// Map (or idempotently re-map — map_to replaces) a phys page's KZERO+PA
/// alias in the kernel table for rfork's copy loop.
fn map_kernel_alias(pa: u64) -> Result<()> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            "forkcopy",
            &PhysRange::with_pa_len(PhysAddr::new(pa), PAGE_SIZE_4K),
            vm::VaMapping::Offset(KZERO),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        )
        .map_err(|_| "rfork: kernel alias map failed")
        .map(|_| ())
}

/// Host pins for the RFMEM shared-page refcount table (the donor dupseg
/// `sameseg` accounting): the free-side pivot is the piece a regression
/// would silently break — a page freed while a sibling still maps it is
/// use-after-free corruption with no marker.  The full share semantics
/// (both procs reading each other's writes through the same PA) are
/// guest-verified by the 08-04 ping gate; these pins cover the table's
/// share/release/refcount-gated-free decisions.
#[cfg(test)]
mod rfmem_tests {
    use super::SharedPages;

    /// A never-shared page frees unconditionally (the pre-RFMEM behavior
    /// for every ordinary page — the absence from the table IS the
    /// verdict).
    #[test]
    fn unshared_page_frees_immediately() {
        let mut t = SharedPages::new();
        assert!(t.release(0x1000));
        assert!(t.release(0x1000)); // idempotent shape: still absent
    }

    /// The ping shape: parent + child share; the child's exit must NOT
    /// free (the parent's release later must).
    #[test]
    fn last_sharers_release_frees() {
        let mut t = SharedPages::new();
        t.share(0x2000); // parent + child = 2
        assert!(!t.release(0x2000)); // first sharer exits — sibling holds
        assert!(t.release(0x2000)); // last sharer exits — free now
        // The table entry is gone: a later page at the same PA (recycled
        // by the allocator) is an ordinary page again.
        assert!(t.release(0x2000));
    }

    /// A shared proc forking again under RFMEM (the three-way shape):
    /// two releases leave the page mapped; the third frees.
    #[test]
    fn double_fork_refcounts_three() {
        let mut t = SharedPages::new();
        t.share(0x3000); // parent + child = 2
        t.share(0x3000); // + grandchild = 3
        assert!(!t.release(0x3000));
        assert!(!t.release(0x3000));
        assert!(t.release(0x3000));
    }

    /// Pages are independent: one page's lifecycle never frees another's.
    #[test]
    fn pages_are_independent() {
        let mut t = SharedPages::new();
        t.share(0x4000);
        t.share(0x5000);
        assert!(!t.release(0x4000));
        assert!(t.release(0x4000)); // 0x4000 fully released
        assert!(!t.release(0x5000)); // 0x5000 still held by its sibling
        assert!(t.release(0x5000));
    }

    /// Re-share after a full release starts a fresh lifecycle at 2
    /// (no stale count leaks into the recycled PA's next family).
    #[test]
    fn reshare_after_full_release_starts_fresh() {
        let mut t = SharedPages::new();
        t.share(0x6000);
        assert!(!t.release(0x6000));
        assert!(t.release(0x6000)); // family gone
        t.share(0x6000); // a NEW family shares the recycled page
        assert!(!t.release(0x6000));
        assert!(t.release(0x6000));
    }

    /// share_new: a page BORN shared by N members (the rfork bss sweep
    /// and brk_ family-growth arm) frees at the Nth release.
    #[test]
    fn born_shared_frees_at_the_last_release() {
        let mut t = SharedPages::new();
        t.share_new(0x7000, 3); // a brk_ growth page in a 3-member family
        assert!(!t.release(0x7000));
        assert!(!t.release(0x7000));
        assert!(t.release(0x7000));
        assert!(t.release(0x7000)); // absent now — recycled PA is ordinary
    }

    /// Plan 09-05b, D-17: a share and a release find their frame
    /// whatever the entry count.  A hundred thousand pages — what a
    /// lazily shared segment touches — each shared twice (three sharers:
    /// the first share is two), released twice (held), a third time
    /// (gone, and a recycled PA is ordinary).
    #[test]
    fn a_hundred_thousand_pages_are_found_by_key() {
        let mut t = SharedPages::new();
        for i in 0..100_000u64 {
            t.share(i << 12);
            t.share(i << 12);
        }
        assert_eq!(t.map.len(), 100_000);
        for i in 0..100_000u64 {
            assert_eq!(t.map[&(i << 12)], 3, "the first share is two, the second three");
            assert!(!t.release(i << 12), "two sharers left");
            assert!(!t.release(i << 12), "one sharer left");
        }
        assert_eq!(t.map.len(), 100_000, "held pages stay counted");
        for i in 0..100_000u64 {
            assert!(t.release(i << 12), "the last sharer frees");
            assert!(t.release(i << 12), "absent now");
        }
        assert!(t.map.is_empty());
    }
}

/// Host pins for the semaphore wait registry (CR-03): `sem_wake` CONSUMES
/// the registrations it picks, so the syscall loop's
/// register → check → block-PER-ITERATION shape is load-bearing — a woken
/// waiter that loses the unit race is only ever found by a future release
/// because it RE-registers before re-blocking.  (An earlier shape
/// registered once before the loop: the consumed registration was never
/// restored and the waiter wedged permanently.)  These pins cover the
/// registry's consume/idempotency/order decisions; the PROC_TABLE ready
/// half no-ops on an empty host table, and the full two-waiter race is
/// guest-covered by the RFMEM contention gates.
#[cfg(test)]
mod sem_tests {
    use super::{SEM_WAITERS, sem_deregister_waiter, sem_register_waiter, sem_wake};
    use port::mcslock::LockNode;

    /// The pids registered on a word PA, in registration order.
    fn waiters_for(pa: u64) -> Vec<u64> {
        let node = LockNode::new();
        SEM_WAITERS.lock(&node).iter().filter(|e| e.0 == pa).map(|e| e.1).collect()
    }

    /// Registration is idempotent (the loop re-registers before EVERY
    /// block — a spuriously-woken waiter's re-register must not stack
    /// duplicates).
    #[test]
    fn register_is_idempotent() {
        let pa = 0x9100_0000;
        sem_register_waiter(pa, 11);
        sem_register_waiter(pa, 11);
        assert_eq!(waiters_for(pa), vec![11]);
        sem_deregister_waiter(pa, 11);
        assert_eq!(waiters_for(pa), Vec::<u64>::new());
    }

    /// The wake CONSUMES up to delta registrations in registration order:
    /// a picked waiter leaves the set (its re-registration on the next
    /// block is what makes the consume safe).
    #[test]
    fn wake_consumes_picked_registrations_in_order() {
        let pa = 0x9200_0000;
        sem_register_waiter(pa, 21);
        sem_register_waiter(pa, 22);
        sem_wake(pa, 1);
        assert_eq!(waiters_for(pa), vec![22], "the first-registered waiter is consumed");
        sem_wake(pa, 0); // a zero-delta release wakes nobody
        assert_eq!(waiters_for(pa), vec![22]);
        sem_wake(pa, 5); // delta beyond the set drains what's there
        assert_eq!(waiters_for(pa), Vec::<u64>::new());
    }

    /// The CR-03 shape: a woken (consumed) waiter that loses the unit
    /// race RE-REGISTERS before re-blocking; the next release finds it.
    #[test]
    fn reregistered_waiter_is_found_by_the_next_release() {
        let pa = 0x9300_0000;
        sem_register_waiter(pa, 31);
        sem_wake(pa, 1); // the release wakes (consumes) the waiter
        assert_eq!(waiters_for(pa), Vec::<u64>::new());
        // The waiter runs, loses the unit race, and re-blocks — the
        // loop's register-before-block restores the registration.
        sem_register_waiter(pa, 31);
        assert_eq!(waiters_for(pa), vec![31]);
        sem_wake(pa, 1); // the next release finds it
        assert_eq!(waiters_for(pa), Vec::<u64>::new());
    }

    /// Waiters on OTHER words are never consumed (the PA keying — RFMEM
    /// family members share a PA; unrelated procs never meet).
    #[test]
    fn wake_never_touches_other_words() {
        let pa = 0x9400_0000;
        let other = 0x9500_0000;
        sem_register_waiter(pa, 41);
        sem_register_waiter(other, 42);
        sem_wake(pa, 8);
        assert_eq!(waiters_for(pa), Vec::<u64>::new());
        assert_eq!(waiters_for(other), vec![42]);
        sem_deregister_waiter(other, 42);
    }

    /// A deregister on ONE word keeps every OTHER word's waiters in
    /// registration order (the wake's FIFO).  swap_remove moved the
    /// shared Vec's last entry into the freed slot, so this exact
    /// sequence flipped word b's [71, 72] to [72, 71] and woke 72 first.
    #[test]
    fn deregister_on_one_word_keeps_another_words_fifo() {
        let a = 0x9c00_0000;
        let b = 0x9d00_0000;
        sem_register_waiter(a, 61);
        sem_register_waiter(b, 71);
        sem_register_waiter(b, 72);
        sem_deregister_waiter(a, 61);
        assert_eq!(waiters_for(b), vec![71, 72], "b's registration order survives a's deregister");
        sem_wake(b, 1);
        assert_eq!(waiters_for(b), vec![72], "the first-registered waiter is woken first");
        sem_wake(b, 5);
        assert_eq!(waiters_for(b), Vec::<u64>::new());
    }
}

/// Exercise shared fd-group release with real pipes. In this case a
/// process whose fd 1 is a backquote pipe's write end forks a plain
/// rfork(RFPROC) child (the SHARED table — an Arc clone), both exit, and
/// the reader must then see EOF.  Each sharer's exit is one
/// release_fd_group call on its own handle.
#[cfg(test)]
mod fdgrp_release_tests {
    use super::{MAX_FDS, empty_fdgroup, install_fd_at, release_fd_group, split_fd_group_in_place};
    use alloc::sync::Arc;
    use port::dat::{Chan, ORDWR};
    use port::fdgrp::FdGroup;
    use port::mcslock::{Lock, LockNode};
    use port::{devpipe, namec};

    type Group = Arc<Lock<FdGroup<MAX_FDS>>>;

    fn empty() -> Group {
        Arc::new(Lock::new("fdgrp", FdGroup::new()))
    }

    /// A fresh group holding a pipe's write end at fd 1 (rfdprobe's
    /// stdout), and the pipe's other end (the reader rc keeps).
    fn group_with_pipe_writer() -> (Group, Chan) {
        let dir = devpipe::attach();
        let c0 = devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = namec::open_chan(&c0, ORDWR).expect("open data");
        let writer = namec::open_chan(&c1, ORDWR).expect("open data1");
        let g = empty();
        {
            let node = LockNode::new();
            assert!(g.lock(&node).store(1, writer).is_none());
        }
        (g, reader)
    }

    fn holds_fd1(g: &Group) -> bool {
        let node = LockNode::new();
        g.lock(&node).get(1).is_some()
    }

    /// Only called once the write side should be fully closed: on the
    /// host an empty pipe that is still open returns an error (no
    /// block hooks), so this never parks.
    fn at_eof(reader: &mut Chan) -> bool {
        let mut buf = [0u8; 8];
        devpipe::read(reader, &mut buf, u64::MAX) == Ok(0)
    }

    /// The reproducer: the child exits first, then the parent.
    #[test]
    fn last_sharer_release_closes_the_shared_pipe_writer() {
        let (mut parent, mut reader) = group_with_pipe_writer();
        let mut child = parent.clone(); // rfork(RFPROC): the shared table
        let mut closes = 0;

        let husk = empty();
        release_fd_group(&mut child, husk.clone(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert!(Arc::ptr_eq(&child, &husk), "the exiting proc holds the empty group");
        assert_eq!(closes, 0, "a non-last sharer closes nothing");
        assert_eq!(Arc::strong_count(&parent), 1, "the child's exit released its reference");
        assert!(holds_fd1(&parent), "the parent keeps the shared writer");

        release_fd_group(&mut parent, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 1, "the last sharer closes the writer exactly once");
        assert!(at_eof(&mut reader), "the reader sees EOF after the last sharer's exit");
    }

    /// Boundary: an unshared group (fork()'s RFFDG copy, count 1)
    /// drains at its only holder's exit.
    #[test]
    fn unshared_group_release_closes_at_once() {
        let (mut g, mut reader) = group_with_pipe_writer();
        let mut closes = 0;
        release_fd_group(&mut g, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 1);
        assert!(at_eof(&mut reader));
    }

    /// Boundary: three sharers (two shared children) — each non-last
    /// exit releases exactly one reference; only the third drains.
    #[test]
    fn three_sharers_drain_only_at_the_third_release() {
        let (mut a, mut reader) = group_with_pipe_writer();
        let mut b = a.clone();
        let mut c = a.clone();
        let mut closes = 0;

        release_fd_group(&mut a, empty(), |ch| {
            closes += 1;
            namec::close_chan(ch);
        });
        assert_eq!(closes, 0);
        assert_eq!(Arc::strong_count(&b), 2);
        assert!(holds_fd1(&b));

        release_fd_group(&mut b, empty(), |ch| {
            closes += 1;
            namec::close_chan(ch);
        });
        assert_eq!(closes, 0);
        assert_eq!(Arc::strong_count(&c), 1);
        assert!(holds_fd1(&c));

        release_fd_group(&mut c, empty(), |ch| {
            closes += 1;
            namec::close_chan(ch);
        });
        assert_eq!(closes, 1);
        assert!(at_eof(&mut reader));
    }

    /// Sharers leaving TOGETHER (plan 09-13; x86_64's own test of it):
    /// the last reference out drains, exactly once — never nobody, never
    /// twice.  A count read while the reader still held its own
    /// reference let two leaving in the same instant each see the other.
    #[test]
    fn sharers_leaving_together_drain_exactly_once() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

        for round in 0..4000 {
            let (group, mut reader) = group_with_pipe_writer();
            let go = Arc::new(Barrier::new(3));
            let closes = Arc::new(AtomicUsize::new(0));
            let leavers: Vec<_> = (0..2)
                .map(|_| {
                    let mut mine = group.clone();
                    let (go, closes) = (go.clone(), closes.clone());
                    std::thread::spawn(move || {
                        go.wait();
                        release_fd_group(&mut mine, empty(), |ch| {
                            closes.fetch_add(1, SeqCst);
                            namec::close_chan(ch);
                        });
                    })
                })
                .collect();
            drop(group);
            go.wait();
            for leaver in leavers {
                leaver.join().unwrap();
            }
            let closed = closes.load(SeqCst);
            assert_eq!(closed, 1, "round {round}: the writer was closed {closed} times");
            assert!(
                at_eof(&mut reader),
                "round {round}: the reader saw no end — a reference outlived every sharer"
            );
        }
    }

    /// Bare rfork(RFCFDG) (split_fd_group_in_place, copy = false): the
    /// caller gets a PRIVATE fresh table — never the exit husks'
    /// singleton, never another RFCFDG caller's — and its old private
    /// table is released (the donor's closefgrp), so the pipe writer it
    /// held closes.
    #[test]
    fn bare_rfcfdg_gets_a_private_fresh_table_and_releases_the_old_one() {
        let (mut a, mut reader) = group_with_pipe_writer();
        let mut closes = 0;
        split_fd_group_in_place(&mut a, false, |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 1, "the old private table is released");
        assert!(at_eof(&mut reader), "its pipe writer closed");
        assert!(!holds_fd1(&a), "the fresh table is empty");
        assert!(!Arc::ptr_eq(&a, &empty_fdgroup()), "never the husk singleton");

        // A later fd in this table must stay private to it.
        let (mut other, _other_reader) = group_with_pipe_writer();
        {
            let node = LockNode::new();
            let fd = a.lock(&node).alloc_lowest(Chan::new(
                port::dat::DEV_CONS,
                port::dat::Qid { path: 1, vers: 0, typ: 0 },
                ORDWR,
            ));
            assert_eq!(fd, Some(0));
        }
        split_fd_group_in_place(&mut other, false, namec::close_chan);
        assert!(!Arc::ptr_eq(&a, &other), "two RFCFDG callers never share");
        {
            let node = LockNode::new();
            assert!(other.lock(&node).get(0).is_none(), "the other caller's table is empty");
        }
        {
            let node = LockNode::new();
            assert!(empty_fdgroup().lock(&node).get(0).is_none(), "the husk singleton is untouched");
        }
    }

    /// Bare rfork(RFFDG) on a PRIVATE table (rio's startup shape): the
    /// copy dup'd the writer (open count +1), so the old table must be
    /// released (-1) or the pipe never hangs up after the caller exits.
    #[test]
    fn bare_rffdg_on_a_private_table_keeps_the_pipe_balanced() {
        let (mut g, mut reader) = group_with_pipe_writer();
        let mut closes = 0;
        split_fd_group_in_place(&mut g, true, |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 1, "the old private table is released");
        assert!(holds_fd1(&g), "the copy keeps the writer");
        release_fd_group(&mut g, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 2);
        assert!(at_eof(&mut reader), "the reader sees EOF after the caller's exit");
    }

    /// Bare rfork(RFFDG) on a SHARED table (lib9p _postmountsrv: the
    /// server child shares, the parent privatizes): nothing closes at
    /// the split; each table closes its own copy at its holder's exit.
    #[test]
    fn bare_rffdg_on_a_shared_table_closes_nothing_at_the_split() {
        let (mut child, mut reader) = group_with_pipe_writer();
        let mut parent = child.clone();
        let mut closes = 0;
        split_fd_group_in_place(&mut parent, true, |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 0, "the child still holds the shared table");
        assert_eq!(Arc::strong_count(&child), 1, "the parent's reference moved to its copy");
        assert!(holds_fd1(&parent) && holds_fd1(&child));

        release_fd_group(&mut child, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        release_fd_group(&mut parent, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 2);
        assert!(at_eof(&mut reader));
    }

    /// A table holding a pipe writer AND its dup (two slots, one open
    /// object — the dup'd-fd shape): the last sharer's drain must
    /// close-dispatch every slot, or the dup's open count keeps the
    /// pipe up.
    #[test]
    fn last_sharer_drain_closes_every_duplicate() {
        let (mut g, mut reader) = group_with_pipe_writer();
        {
            let node = LockNode::new();
            let mut t = g.lock(&node);
            let d = t.ref_clone(1).expect("dup fd 1");
            assert!(t.store(2, d).is_none());
        }
        let mut closes = 0;
        release_fd_group(&mut g, empty(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 2, "both duplicates close");
        assert!(at_eof(&mut reader));
    }

    /// A pipe's write end and its reader, ungrouped.
    fn pipe_writer() -> (Chan, Chan) {
        let dir = devpipe::attach();
        let c0 = devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = namec::open_chan(&c0, ORDWR).expect("open data");
        let writer = namec::open_chan(&c1, ORDWR).expect("open data1");
        (writer, reader)
    }

    fn capacity_of(g: &Group) -> usize {
        let node = LockNode::new();
        g.lock(&node).capacity()
    }

    /// Dup a plain chan onto the top of each next DELTAFD step until `fd`
    /// is within one step of the capacity (Harvey growfd grows one step
    /// per dup).
    fn climb_to(g: &Group, fd: u64) {
        while fd as usize >= capacity_of(g) + port::fdgrp::DELTAFD {
            let top = (capacity_of(g) + port::fdgrp::DELTAFD - 1) as u64;
            let c = Chan::new(port::dat::DEV_CONS, port::dat::Qid { path: 1, vers: 0, typ: 0 }, ORDWR);
            assert!(matches!(install_fd_at(g, top, c), Some(None)), "fd {top} is one step up");
        }
    }

    #[test]
    fn a_dup_past_one_step_is_refused_closing_the_chan() {
        let g = empty();
        assert_eq!(capacity_of(&g), port::fdgrp::DELTAFD, "a fresh table is one step");
        let (writer, mut reader) = pipe_writer();
        let far = (2 * port::fdgrp::DELTAFD) as u64;
        assert!(install_fd_at(&g, far, writer).is_none(), "fd {far} is past capacity + DELTAFD");
        assert!(at_eof(&mut reader), "the refused chan is closed");
        assert_eq!(capacity_of(&g), port::fdgrp::DELTAFD, "the table is unchanged");
    }

    #[test]
    fn the_table_climbs_to_its_last_fd_and_refuses_the_limit_closing_the_chan() {
        assert_eq!(MAX_FDS, port::fdgrp::FD_LIMIT);
        let g = empty();
        let last = (MAX_FDS - 1) as u64;
        climb_to(&g, last);
        let (writer, mut reader) = pipe_writer();
        assert!(matches!(install_fd_at(&g, last, writer), Some(None)), "the last fd installs");
        {
            let node = LockNode::new();
            let t = g.lock(&node);
            assert!(t.get(last).is_some());
            assert_eq!(t.maxfd(), Some(last));
        }
        assert!(!at_eof(&mut reader), "the installed writer stays open");

        let (writer, mut reader) = pipe_writer();
        assert!(install_fd_at(&g, MAX_FDS as u64, writer).is_none(), "the limit is refused");
        assert!(at_eof(&mut reader), "the refused chan is closed");
    }

    #[test]
    fn an_rffdg_copy_keeps_a_high_fd_and_is_sized_to_it() {
        let g = empty();
        climb_to(&g, 99);
        let (writer, _reader) = pipe_writer();
        assert!(matches!(install_fd_at(&g, 99, writer), Some(None)), "fd 99 installs");
        let copy = port::fdgrp::copy_of(&g);
        assert!(copy.get(99).is_some(), "the RFFDG copy keeps fd 99");
        assert_eq!(copy.capacity(), 100, "through fd 99: five DELTAFD steps");
    }
}

/// The #44 husk sweep's namespace half (release_pgrp — the donor
/// closepgrp with its mount half, x86_64 ab0a977): a pipe write end
/// mounted in a namespace stands in for a mounted tree's attach fid
/// (both are chans only the mount table holds), so the reader's EOF
/// proves the mount table was close-dispatched.
#[cfg(test)]
mod husk_sweep_tests {
    use super::{empty_env_group, empty_pgrp, empty_rendez_group, release_pgrp};
    use alloc::sync::Arc;
    use port::dat::{Chan, DEV_CONS, ORDWR, Qid};
    use port::mcslock::{Lock, LockNode};
    use port::pgrp::{MREPL, Pgrp};
    use port::{devpipe, namec};

    type Ns = Arc<Lock<Pgrp>>;

    fn fresh() -> Ns {
        Arc::new(Lock::new("pgrp", Pgrp::new()))
    }

    /// A namespace whose mount table holds a pipe's write end (MREPL
    /// over a plain file point), and the pipe's other end.
    fn ns_with_mounted_writer() -> (Ns, Chan) {
        let dir = devpipe::attach();
        let c0 = devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = namec::open_chan(&c0, ORDWR).expect("open data");
        let writer = namec::open_chan(&c1, ORDWR).expect("open data1");
        let point = Chan::new(DEV_CONS, Qid { path: 7, vers: 0, typ: 0 }, ORDWR);
        let ns = fresh();
        {
            let node = LockNode::new();
            ns.lock(&node).bind(writer, &point, MREPL).expect("bind the writer over the point");
        }
        (ns, reader)
    }

    fn at_eof(reader: &mut Chan) -> bool {
        let mut buf = [0u8; 8];
        devpipe::read(reader, &mut buf, u64::MAX) == Ok(0)
    }

    /// Two procs share a namespace (rfork without RFNAMEG): the first
    /// exit closes nothing and gives up its reference; the last closes
    /// the whole mount table (the point's `from` + the mounted chan).
    #[test]
    fn last_holder_release_closes_the_mount_table() {
        let (mut a, mut reader) = ns_with_mounted_writer();
        let mut b = a.clone();
        let mut closes = 0;
        release_pgrp(&mut a, fresh(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 0, "a non-last holder closes nothing");
        assert_eq!(Arc::strong_count(&b), 1, "its reference is released");

        release_pgrp(&mut b, fresh(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 2, "the point's from + the mounted chan");
        assert!(at_eof(&mut reader), "the mounted writer was closed");
    }

    /// Boundary: an unshared namespace (RFNAMEG's private copy) closes
    /// its mount table at its only holder's exit, and the slot then holds
    /// the replacement it was given.
    #[test]
    fn unshared_release_closes_at_once_and_installs_the_replacement() {
        let (mut ns, mut reader) = ns_with_mounted_writer();
        let husk = fresh();
        let mut closes = 0;
        release_pgrp(&mut ns, husk.clone(), |c| {
            closes += 1;
            namec::close_chan(c);
        });
        assert_eq!(closes, 2);
        assert!(at_eof(&mut reader));
        assert!(Arc::ptr_eq(&ns, &husk));
    }

    /// The husk singletons are one shared object each (a refcount bump
    /// per exit, never a fresh allocation) and start empty.
    #[test]
    fn husk_singletons_are_shared() {
        assert!(Arc::ptr_eq(&empty_pgrp(), &empty_pgrp()));
        assert!(Arc::ptr_eq(&empty_env_group(), &empty_env_group()));
        assert!(Arc::ptr_eq(&empty_rendez_group(), &empty_rendez_group()));
        let node = LockNode::new();
        assert!(empty_pgrp().lock(&node).take_mount_chans().is_empty());
    }

    #[test]
    fn rfork_namespace_split_closes_replaced_pgrp_mount_chans() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, _pid) = super::test_support::mock_in_table("rfork-ns-split");
        let mut proc = {
            let node = LockNode::new();
            let mut table = super::PROC_TABLE.lock(&node);
            table.procs[usize::from(slot)].take().expect("mock proc")
        };

        // Case 1: RFCNAMEG (copy == false) on an unshared namespace must
        // close-dispatch every mounted chan in the replaced Pgrp.
        let dir = devpipe::attach();
        let c0 = devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = namec::open_chan(&c0, ORDWR).expect("open data");
        let mut writer = namec::open_chan(&c1, ORDWR).expect("open data1");
        let point = Chan::new(DEV_CONS, Qid { path: 9, vers: 0, typ: 0 }, ORDWR);
        {
            let node = LockNode::new();
            proc.pgrp.lock(&node).bind(reader, &point, MREPL).expect("bind reader");
        }
        super::rfork_namespace_split(&mut proc, false);
        assert!(
            devpipe::write(&mut writer, b"x", 0).is_err(),
            "RFCNAMEG must close-dispatch the replaced unshared Pgrp's mount table",
        );
        namec::close_chan(&writer);

        // Case 2: RFNAMEG (copy == true) on an unshared namespace deep-copies
        // the mount table (bumping pipe open counts via Chan::dup) and must
        // close-dispatch the old Pgrp so releasing the new Pgrp closes the pipe.
        let dir2 = devpipe::attach();
        let d0 = devpipe::walk(&dir2, b"data").expect("walk data");
        let d1 = devpipe::walk(&dir2, b"data1").expect("walk data1");
        let reader2 = namec::open_chan(&d0, ORDWR).expect("open data");
        let mut writer2 = namec::open_chan(&d1, ORDWR).expect("open data1");
        {
            let node = LockNode::new();
            proc.pgrp.lock(&node).bind(reader2, &point, MREPL).expect("bind reader2");
        }
        super::rfork_namespace_split(&mut proc, true);
        release_pgrp(&mut proc.pgrp, fresh(), namec::close_chan);
        assert!(
            devpipe::write(&mut writer2, b"x", 0).is_err(),
            "RFNAMEG must not leak the old Pgrp's dup'd open count",
        );
        namec::close_chan(&writer2);
    }

    #[test]
    fn sharers_leaving_pgrp_together_drain_exactly_once() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        for _ in 0..256 {
            let (mut a, mut reader) = ns_with_mounted_writer();
            let mut b = a.clone();
            let barrier = std::sync::Barrier::new(2);
            let closes = AtomicUsize::new(0);
            std::thread::scope(|s| {
                s.spawn(|| {
                    barrier.wait();
                    release_pgrp(&mut a, fresh(), |c| {
                        closes.fetch_add(1, Ordering::SeqCst);
                        namec::close_chan(c);
                    });
                });
                s.spawn(|| {
                    barrier.wait();
                    release_pgrp(&mut b, fresh(), |c| {
                        closes.fetch_add(1, Ordering::SeqCst);
                        namec::close_chan(c);
                    });
                });
            });
            assert_eq!(closes.load(Ordering::SeqCst), 2, "concurrent exit drains exactly once");
            assert!(at_eof(&mut reader), "the mounted writer closed on the last sharer");
            namec::close_chan(&reader);
        }
    }
}

/// What the table-level host tests stand the kernel in with (the x86_64
/// crate's mock-proc doctrine, for the functions that need no page
/// tables): a process with no pages, no stack and a null root table,
/// placed in the table the way `new_user_proc` places one.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{KSTACK_PAGES, LockNode, PROC_TABLE, Proc};

    /// A mock process in the table's lowest free slot.  Its slot and pid.
    pub(crate) fn mock_in_table(name: &str) -> (u16, u64) {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let at =
            table.procs.iter().position(|slot| slot.is_none()).expect("the host table has room");
        let pid = table.next_pid;
        table.next_pid += 1;
        table.procs[at] =
            Some(Proc::new(pid, at as u16, name, 0, [0; KSTACK_PAGES], core::ptr::null_mut()));
        (at as u16, pid)
    }

    /// The first table slot with no process in it.
    pub(super) fn empty_table_slot() -> u16 {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let at =
            table.procs.iter().position(|slot| slot.is_none()).expect("the host table has room");
        at as u16
    }

    /// Whether table slot `slot` still names `pid`.
    pub(super) fn slot_names(slot: u16, pid: u64) -> bool {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        matches!(&table.procs[usize::from(slot)], Some(p) if p.pid == pid)
    }

    /// Set a table-resident mock's state.
    pub(super) fn set_state(slot: u16, pid: u64, state: super::ProcState) {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let p = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|p| p.pid == pid)
            .expect("the mock is in its slot");
        p.state = state;
    }
}

/// The parent a wait record is posted to (plan 09-03's audit, hazard 1):
/// the one rfork named, and no other.
#[cfg(test)]
mod parent_ref_tests {
    use super::test_support::{empty_table_slot, mock_in_table, set_state};
    use super::{
        LockNode, PROC_TABLE, ParentRef, Proc, ProcState, post_wait_record, push_wait_record,
    };

    /// Wait-record bookkeeping on a mock: the record lands in post order,
    /// wakes a Blocked parent, and AWAIT's pivot fields behave.
    #[test]
    fn wait_record_bookkeeping() {
        let mut parent =
            Proc::new(1, 0, "mock", 0, [0; super::KSTACK_PAGES], core::ptr::null_mut());
        parent.state = ProcState::Blocked;
        parent.children_live = 2;
        push_wait_record(&mut parent, 7, b"done");
        assert_eq!(parent.wait_records.len(), 1);
        assert_eq!(parent.wait_records[0].pid, 7);
        assert_eq!(&parent.wait_records[0].msg[..parent.wait_records[0].msg_len], b"done");
        // The Blocked parent was woken.
        assert_eq!(parent.state, ProcState::Ready);
        let rec = parent.wait_records.pop_front().unwrap();
        assert_eq!(rec.pid, 7);
        parent.children_live = parent.children_live.saturating_sub(1);
        assert_eq!(parent.children_live, 1);
    }

    /// A record reaches the parent its ParentRef names — by table slot
    /// AND pid — and nobody else: not a ref with another pid (a parent
    /// swept out of its slot), not an empty slot, not a dead parent.
    #[test]
    fn a_wait_record_reaches_the_parent_it_names_and_nobody_else() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("waitparent");
        let id = ParentRef { slot, pid };
        set_state(slot, pid, ProcState::Blocked);
        post_wait_record(Some(id), 7, b"done");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let parent = table.procs[usize::from(slot)]
                .as_ref()
                .filter(|p| p.pid == pid)
                .expect("the parent");
            assert_eq!(parent.wait_records.len(), 1);
            assert_eq!(parent.wait_records[0].pid, 7);
            assert_eq!(&parent.wait_records[0].msg[..parent.wait_records[0].msg_len], b"done");
            assert_eq!(parent.state, ProcState::Ready, "the Blocked parent was woken");
        }

        // A ref that names the slot but not the process in it.
        let gone = ParentRef { slot, pid: pid.wrapping_add(1) };
        post_wait_record(Some(gone), 8, b"late");
        // A ref to a slot nobody is in.
        let empty = ParentRef { slot: empty_table_slot(), pid };
        post_wait_record(Some(empty), 8, b"late");
        // No parent at all (the staged init).
        post_wait_record(None, 8, b"late");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let parent = table.procs[usize::from(slot)]
                .as_ref()
                .filter(|p| p.pid == pid)
                .expect("the parent");
            assert_eq!(parent.wait_records.len(), 1, "none of the three posted a record");
        }

        // A parent that has exited takes no record.
        set_state(slot, pid, ProcState::Moribund);
        post_wait_record(Some(id), 8, b"late");
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let parent =
            table.procs[usize::from(slot)].as_ref().filter(|p| p.pid == pid).expect("the parent");
        assert_eq!(parent.wait_records.len(), 1, "a dead parent takes no record");
    }
}

/// A brk arm holds its family's members for its life and no longer (plan
/// 09-03's audit, hazard 2): the count is up while the arm lives; a
/// member that leaves the family UNDER an arm waits the arm out before
/// its mappings go; one that left before the arm read the family is not
/// in it.
#[cfg(test)]
mod family_arm_tests {
    use super::test_support::mock_in_table;
    use super::{FAMILY_ARMS, LockNode, PROC_TABLE, gate_tests_alone, rfmem_family_members};

    /// A family of this test's own, far from the allocator's.
    const FAMILY: u64 = 0x5a5a_0003;

    /// Put a table-resident mock in the family, the way rfork_join does.
    fn join_family(slot: u16, pid: u64) {
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|p| p.pid == pid)
                .expect("the member is in its slot");
            p.rfmem_family = Some(FAMILY);
        }
        let node = LockNode::new();
        super::RFMEM_FAMILIES.lock(&node).push((FAMILY, pid));
    }

    #[test]
    fn a_family_member_leaves_under_no_arm() {
        let _alone = gate_tests_alone();
        let (a_slot, a_pid) = mock_in_table("arm-a");
        let (b_slot, b_pid) = mock_in_table("arm-b");
        join_family(a_slot, a_pid);
        join_family(b_slot, b_pid);
        {
            let arm = rfmem_family_members(FAMILY);
            assert_eq!(
                FAMILY_ARMS.load(core::sync::atomic::Ordering::Acquire),
                1,
                "the count is up while the arm lives"
            );
            // SAFETY: the test's own arm holds the members (FAMILY_ARMS);
            // the read is of a field written once at construction.
            let pids: Vec<u64> = arm.members().iter().map(|&m| unsafe { (*m).pid }).collect();
            assert_eq!(pids.len(), 2, "both members");
            assert!(pids.contains(&a_pid) && pids.contains(&b_pid));
        }
        assert_eq!(
            FAMILY_ARMS.load(core::sync::atomic::Ordering::Acquire),
            0,
            "and down when it drops"
        );

        // A member leaves while an arm is up (the arm on this thread, the
        // leaver on another): its mappings are touched only after the arm.
        let arm = rfmem_family_members(FAMILY);
        let leaver = std::thread::spawn(move || {
            // The member's own CPU: reached under the lock, edited without
            // it, as an exit does.
            let b = {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                table
                    .procs
                    .iter()
                    .flatten()
                    .find(|p| p.pid == b_pid)
                    .map(|p| core::ptr::addr_of!(*p) as *mut super::Proc)
                    .expect("the member is in its slot")
            };
            // SAFETY: the member is this thread's alone — the test's arm
            // holds it in its family until it drops, and no other thread
            // touches it before the join.
            unsafe { &mut *b }.free_user_mappings();
        });
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!leaver.is_finished(), "a member under an arm does not get as far as its mappings");
        drop(arm);
        leaver.join().expect("the member goes on once the arm is gone");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let b = table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == b_pid)
                .expect("the member is in its slot");
            assert!(b.rfmem_family.is_none(), "the member left the family");
            assert!(b.mapping_log.is_empty(), "and its mappings went after the arm");
        }

        // A member that left before the arm read the family is not in it.
        let arm = rfmem_family_members(FAMILY);
        assert_eq!(arm.members().len(), 1, "the other member alone remains");
        drop(arm);
        let a = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == a_pid)
                .map(|p| core::ptr::addr_of!(*p) as *mut super::Proc)
                .expect("the member is in its slot")
        };
        // The last member leaves too (no arm up; the table lock is not
        // held across the call — the log's `take` takes it itself).
        // SAFETY: this thread alone holds the member: no arm is up, and
        // the other thread has joined.
        unsafe { &mut *a }.free_user_mappings();
        assert!(super::test_support::slot_names(a_slot, a_pid));
        assert_eq!(FAMILY_ARMS.load(core::sync::atomic::Ordering::Acquire), 0);
        super::test_support::set_state(b_slot, b_pid, super::ProcState::Moribund);
        super::test_support::set_state(a_slot, a_pid, super::ProcState::Moribund);
    }
}

/// The family gate (the brk fix of plan 09-08's kernel finding): a
/// family's break is refused over a sibling's segment, and a join and an
/// arm never overlap.  Mocks in a family of this test's own — the sites
/// that take the gate (`rfork_clone`, `sys_segattach`) are exercised by
/// x86_64's tests, through its dispatcher.
#[cfg(test)]
mod family_gate_tests {
    use super::test_support::{mock_in_table, set_state};
    use super::{
        FAMILY_JOINS, LockNode, PAGE_SIZE_4K, PROC_TABLE, ProcState, VirtRange, aout_shaped,
        gate_tests_alone, rfmem_brk_set, rfmem_family_members, rfmem_join_enter,
    };
    use port::attach::{Class, attach};

    /// Families of this module's own, far from the allocator's — one per
    /// test, as the tests run beside each other.
    const BREAK_FAMILY: u64 = 0x5a5a_0004;
    const JOIN_FAMILY: u64 = 0x5a5a_0005;
    const ARM_FAMILY: u64 = 0x5a5a_0006;

    /// Put a table-resident mock in the family, the way rfork_join does.
    fn join_family(family: u64, slot: u16, pid: u64) {
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|p| p.pid == pid)
                .expect("the member is in its slot");
            p.rfmem_family = Some(family);
        }
        let node = LockNode::new();
        super::RFMEM_FAMILIES.lock(&node).push((family, pid));
    }

    /// Reject family growth that would overwrite an attachment retained only by a
    /// sibling.
    #[test]
    fn a_family_break_is_refused_over_a_siblings_segment() {
        let _alone = gate_tests_alone();
        let (a_slot, a_pid) = mock_in_table("gate-a");
        let (b_slot, b_pid) = mock_in_table("gate-b");
        join_family(BREAK_FAMILY, a_slot, a_pid);
        join_family(BREAK_FAMILY, b_slot, b_pid);
        // The break, and a segment on the page above it.
        let at = 0x40_2000;
        let mut image = aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, at),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x1000_0000, 0x1000_0000),
        );
        let segment =
            attach(&image.image_ranges(), &[], Class::Memory, 0, at, PAGE_SIZE_4K, usize::MAX)
                .expect("it attaches");
        image.attached.push(segment);
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let b = table.procs[usize::from(b_slot)]
                .as_mut()
                .filter(|p| p.pid == b_pid)
                .expect("the sibling is in its slot");
            b.segments = Some(image);
        }

        let out = rfmem_brk_set(BREAK_FAMILY, at, at + PAGE_SIZE_4K);

        assert_eq!(out.unwrap_err(), "brk: segments overlap", "the sibling's segment refuses it");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let b = table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == b_pid)
                .expect("the sibling is in its slot");
            let segments = b.segments.as_ref().expect("the sibling's segments stay");
            assert_eq!(segments.heap.0.end, at, "the sibling's break stays");
            assert_eq!(segments.attached.len(), 1, "and its segment");
            assert!(b.mapping_log.is_empty(), "nothing was mapped into the sibling");
        }
        set_state(a_slot, a_pid, ProcState::Moribund);
        set_state(b_slot, b_pid, ProcState::Moribund);
    }
    /// A join waits for an arm in flight: a member's fork or attach —
    /// which read the mappings, the break and the list an arm moves —
    /// does not start inside one.
    #[test]
    fn a_join_waits_for_an_arm_in_flight() {
        let _alone = gate_tests_alone();
        let (a_slot, a_pid) = mock_in_table("gate-join-a");
        let (b_slot, b_pid) = mock_in_table("gate-join-b");
        join_family(JOIN_FAMILY, a_slot, a_pid);
        join_family(JOIN_FAMILY, b_slot, b_pid);
        let arm = rfmem_family_members(JOIN_FAMILY);
        let joiner = std::thread::spawn(|| {
            let _join = rfmem_join_enter();
            FAMILY_JOINS.load(core::sync::atomic::Ordering::Acquire)
        });
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!joiner.is_finished(), "the join waits for the arm in flight");
        drop(arm);
        assert_eq!(
            joiner.join().expect("the join goes on once the arm is gone"),
            1,
            "and is then in flight"
        );
        set_state(a_slot, a_pid, ProcState::Moribund);
        set_state(b_slot, b_pid, ProcState::Moribund);
    }

    /// And the other way round: an arm waits for a join in flight — a
    /// break arriving on another CPU while a fork copies the mappings
    /// waits for the copy, and then maps into a family the child has
    /// joined.
    #[test]
    fn an_arm_waits_for_a_join_in_flight() {
        let _alone = gate_tests_alone();
        let (a_slot, a_pid) = mock_in_table("gate-arm-a");
        let (b_slot, b_pid) = mock_in_table("gate-arm-b");
        join_family(ARM_FAMILY, a_slot, a_pid);
        join_family(ARM_FAMILY, b_slot, b_pid);
        // The join, as a fork's or an attach's would hold it.
        let join = rfmem_join_enter();
        let taker = std::thread::spawn(|| rfmem_family_members(ARM_FAMILY).members().len());
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!taker.is_finished(), "the arm waits for the join in flight");
        drop(join);
        assert_eq!(
            taker.join().expect("the arm goes on once the join is gone"),
            2,
            "and then holds the family"
        );
        set_state(a_slot, a_pid, ProcState::Moribund);
        set_state(b_slot, b_pid, ProcState::Moribund);
    }
}

/// The exit sweep on the table alone (plan 09-03, STD-K01): what needs
/// no page tables.  A mock goes into the table the way construction puts
/// one there and comes out through the sweep's own last step; the frames
/// and the stack's window are the kernel's part, shown by the gates.
#[cfg(test)]
mod sweep_tests {
    use super::test_support::{empty_table_slot, mock_in_table, set_state, slot_names};
    use super::{
        MAX_PROCS, ParentRef, ProcState, free_dead_slot, post_note, post_wait_record,
        proc_list_live,
    };

    /// One process dead in its slot, the way exit_tail leaves one (the
    /// mappings, the groups and the queues already gone — a mock never had
    /// them), swept through the table's own step.  Its slot and pid.
    fn birth_and_death(name: &str) -> (u16, u64) {
        let (slot, pid) = mock_in_table(name);
        set_state(slot, pid, ProcState::Moribund);
        free_dead_slot(slot, pid);
        (slot, pid)
    }

    /// Fork beyond the table capacity by reusing reaped slots.
    #[test]
    fn slots_are_used_again_past_the_table_size() {
        let _alone = crate::proc::gate_tests_alone();
        let mut last = (0, 0);
        for _ in 0..MAX_PROCS + 100 {
            last = birth_and_death("sweeptest");
        }
        // (Not "is None": another test's mock may have taken the slot
        // already — which is the sweep working.)
        assert!(!slot_names(last.0, last.1), "the last process born does not hold its slot");
        assert!(usize::from(empty_table_slot()) < MAX_PROCS, "and the table has room");
    }

    /// A slot the sweep is pointed at is freed only for the process that
    /// died in it: another pid's slot is left alone, an empty slot is
    /// left as it is.
    #[test]
    fn the_sweep_frees_a_slot_only_for_the_pid_that_died_in_it() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("not-yours");
        free_dead_slot(slot, pid.wrapping_add(1));
        assert!(slot_names(slot, pid), "a ref with another pid frees nothing");
        free_dead_slot(empty_table_slot(), pid);
        assert!(slot_names(slot, pid), "an empty slot changes nothing");
        set_state(slot, pid, ProcState::Moribund);
        free_dead_slot(slot, pid);
        assert!(!slot_names(slot, pid), "the dead process's own sweep frees it");
    }

    /// A note posted to a process that has exited fails — before the sweep
    /// and after it: /proc/N/note to a dead pid is "no such process", and
    /// never a note waiting where the slot's next occupant would find it.
    #[test]
    fn a_note_to_a_dead_process_fails() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("deadnote");
        set_state(slot, pid, ProcState::Moribund);
        assert_eq!(post_note(pid, b"intr"), Err("devproc: no such process"));
        free_dead_slot(slot, pid);
        assert_eq!(post_note(pid, b"intr"), Err("devproc: no such process"));
        assert!(!proc_list_live().contains(&pid));
    }

    /// A wait record posted after the parent was swept names nothing: an
    /// empty slot takes none, and the slot's next occupant — when the
    /// test's own mock lands there — is not this child's parent.
    #[test]
    fn a_wait_record_after_the_sweep_reaches_no_one() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("swept-parent");
        let id = ParentRef { slot, pid };
        set_state(slot, pid, ProcState::Moribund);
        free_dead_slot(slot, pid);
        post_wait_record(Some(id), 9, b"late");
        let (next_slot, next_pid) = mock_in_table("next-in-slot");
        if next_slot == slot {
            post_wait_record(Some(id), 9, b"late");
            let node = super::LockNode::new();
            let table = super::PROC_TABLE.lock(&node);
            let next = table.procs[usize::from(slot)]
                .as_ref()
                .filter(|p| p.pid == next_pid)
                .expect("the next occupant is in the slot");
            assert!(
                next.wait_records.is_empty(),
                "the slot's next occupant is not this child's parent"
            );
            assert!(
                !next.wake_pending.load(core::sync::atomic::Ordering::Acquire),
                "and was not woken"
            );
        }
        set_state(next_slot, next_pid, ProcState::Moribund);
        free_dead_slot(next_slot, next_pid);
    }
}

/// The image's pages through the table, on the host: what
/// `classify` answers and the key the cache holds a record's page under.
/// aarch64 has no host page tables, so paging a page in is the gates' to
/// prove (x86_64's seam fills a page on the host: `x86_64/src/fault.rs`).
#[cfg(test)]
mod image_tests {
    use super::{AttachedSeg, MappingRecord, SegKind, VirtRange, aout_shaped, image_seg};
    use port::pagecache::PageKey;

    /// An image with a text, a rodata that begins inside the text's last
    /// page, and a writable segment: text at 2 MiB, as the fixtures place
    /// it; no heap.
    fn image() -> super::Segments {
        let mut segments = aout_shaped(
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x1000_0000, 0x1000_0000),
        );
        segments.image = port::image::Image::new(
            &[
                image_seg(0x20_0000, 0x1100, 0, 0x1100, true, false),
                image_seg(0x20_1100, 0x1000, 0x1100, 0x1000, false, false),
                image_seg(0x40_0000, 0x800, 0x3000, 0x800, false, true),
            ],
            0x20_0000,
            0x3800,
            usize::MAX,
        )
        .unwrap();
        segments
    }

    /// classify reads the table: the image's read-only data is Rodata, a
    /// text page is Text whole, the page a rodata segment begins inside is
    /// the rodata's from its first byte, a writable page is the process's
    /// byte for byte, and the stack and the Tos answer as before.
    #[test]
    fn classify_reads_the_table() {
        let s = image();
        assert_eq!(s.classify(0x20_0000), Some(SegKind::Text));
        assert_eq!(s.classify(0x20_0fff), Some(SegKind::Text));
        assert_eq!(
            s.classify(0x20_1000),
            Some(SegKind::Rodata),
            "the page text ends in is the rodata's"
        );
        assert_eq!(
            s.classify(0x20_2fff),
            Some(SegKind::Rodata),
            "a read-only segment's last page is whole"
        );
        assert_eq!(s.classify(0x20_3000), None, "and the next is nobody's");
        assert_eq!(s.classify(0x40_0000), Some(SegKind::Data));
        assert_eq!(s.classify(0x40_07ff), Some(SegKind::Data));
        assert_eq!(s.classify(0x40_0800), None, "writable: byte for byte");
        assert_eq!(s.classify(0x7fff_f000_0000), Some(SegKind::Stack));
        assert_eq!(s.classify(0x1000_0000), None, "an empty Tos classifies nothing");
        assert_eq!(s.classify(0x5000_0000), None);
    }

    /// A record's cache key is its page's in the table: a text or rodata
    /// page that is one whole page of the image is keyed by that page, for
    /// every process alike; a page no whole page of the image, and every
    /// writable page, is the proc's own; zeros and the attached kinds are
    /// nobody's.
    #[test]
    fn a_records_key_is_its_pages_in_the_table() {
        let s = image();
        let key =
            |kind: SegKind, va: usize| s.page_key(9, 5, 1, &MappingRecord::at(va, 0x1000, kind));
        assert_eq!(key(SegKind::Text, 0x20_0000), Some(PageKey::new(9, 0)));
        assert_eq!(key(SegKind::Rodata, 0x20_1000), Some(PageKey::new(9, 1)));
        assert_eq!(key(SegKind::Rodata, 0x20_2000), Some(PageKey::new(9, 2)));
        let salt = 5u32.rotate_left(7) ^ 1u32.wrapping_mul(0x9E37_79B1);
        assert_eq!(key(SegKind::Data, 0x40_0000), Some(PageKey::new(9 ^ salt, 0x400)));
        assert_eq!(key(SegKind::Bss, 0x40_1000), None);
        assert_eq!(key(SegKind::Stack, 0x7fff_f000_0000), None);
        assert_eq!(key(SegKind::Attached, 0x60_0000), None);
        // A rodata page that begins inside its page is the proc's own:
        // 0x100 bytes into the image's page 2, which no page of the image is.
        let mut s = s;
        s.image = port::image::Image::new(
            &[
                image_seg(0x20_0000, 0x1000, 0, 0x1000, true, false),
                image_seg(0x30_0100, 0x1800, 0x2100, 0x1800, false, false),
            ],
            0x20_0000,
            0x3900,
            usize::MAX,
        )
        .unwrap();
        let key =
            |kind: SegKind, va: usize| s.page_key(9, 5, 1, &MappingRecord::at(va, 0x1000, kind));
        assert_eq!(key(SegKind::Rodata, 0x30_0000), Some(PageKey::new(9 ^ salt, 0x300)));
        assert_eq!(key(SegKind::Rodata, 0x30_1000), Some(PageKey::new(9, 3)));
    }

    /// A table as an ELF states one: a text ending inside its page, a
    /// rodata load on the next page, a writable load beginning in
    /// rodata's last page whose file bytes end on the page after and
    /// leave a zero tail — and a heap of its own after them.  A buffer
    /// runs from one load into the next where they meet, and no further:
    /// not into the rest of the writable load's last page, not across the
    /// gap before the heap, not past the break.  The stack window and the
    /// Tos are read the same way, and two attached segments beside one
    /// another as the image's loads are.
    #[test]
    fn a_buffer_runs_from_one_load_into_the_next_and_no_further() {
        let base = 0x1000_0000usize;
        let mut s = aout_shaped(
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(base + 0x6000, base + 0x6100),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x7fff_f000_0000 - 0x1000, 0x7fff_f000_0000),
        );
        s.image = port::image::Image::new(
            &[
                image_seg(base, 0x800, 0, 0x800, true, false),
                image_seg(base + 0x1000, 0x4a0, 0x1000, 0x4a0, false, false),
                image_seg(base + 0x14a0, 0xd00, 0x14a0, 0xb60, false, true),
            ],
            base,
            0x2000,
            usize::MAX,
        )
        .unwrap();
        for (from, to) in [(0x3000_0000usize, 0x3000_1000), (0x3000_1000, 0x3000_2000)] {
            s.attached.push(AttachedSeg {
                base: from,
                top: to,
                shared: false,
                ronly: false,
                cexec: false,
                segment: None,
            });
        }
        let v = |at: usize, len: usize| s.covers(at, at + len);
        // Inside each load, and across the end of one into the next: the
        // text's last page is whole and the rodata's begins after it, the
        // rodata's last page is the writable load's first, and the load's
        // file bytes end where its zero tail begins.
        assert!(v(base + 0x100, 8));
        assert!(v(base + 0x1100, 8));
        assert!(v(base + 0x1800, 8));
        assert!(v(base + 0x7fc, 8));
        assert!(v(base + 0xffc, 8));
        assert!(v(base + 0x149c, 0x800));
        assert!(v(base + 0x1ffc, 8));
        // The rest of the writable load's last page is nobody's, as is
        // the gap before the heap, the heap's far side, and below the image.
        assert!(!v(base + 0x219c, 8));
        assert!(!v(base + 0x21a0, 8));
        assert!(!v(base + 0x2fff, 8));
        assert!(!v(base + 0x5ffc, 8));
        assert!(v(base + 0x60fc, 4));
        assert!(!v(base + 0x60fc, 8));
        assert!(!v(base + 0x6100, 8));
        assert!(!v(base - 4, 8));
        // The stack window and the Tos beside it.
        assert!(v(0x7fff_f000_0000 - 0xffc, 0x1000));
        assert!(!v(0x7fff_f010_0000, 8));
        // Two attached segments that meet.
        assert!(v(0x3000_0ffc, 8));
        assert!(!v(0x3000_1ffc, 8));
    }
}

/// Attached segments through the host's seams: the
/// classification and validation, the leaves the two kinds name, exec's
/// division of the list against a real segment map, and the log's half of
/// exec's two halves.  aarch64 has no host page tables, so the paths that
/// map or clear a leaf are the gates' to prove (x86_64's seam runs them on
/// the host: the same design, `x86_64/src/proc.rs`'s `attach_tests`).
#[cfg(test)]
mod attach_tests {
    use super::test_support::{mock_in_table, set_state};
    use super::{
        AttachedSeg, LockNode, PAGE_SIZE_4K, PROC_TABLE, Proc, ProcState, SegKind, Segments,
        VirtRange, aout_shaped, free_dead_slot, image_seg, release_user_page, share_user_page,
    };
    use port::attach::{Class, SG_CEXEC, SG_RONLY, attach, partition_for_exec};
    use crate::vm::{AccessPermission, Entry};

    const P: usize = PAGE_SIZE_4K;

    /// A segment map in the shape install_image builds: text at 2 MiB,
    /// data at 4 MiB, bss beyond it, the stack window, the Tos, and no
    /// attached segment.
    fn image() -> Segments {
        aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x1000_0000, 0x1000_0000),
        )
    }

    /// An attached segment of `class` and `attr` at `base`, `pages` pages,
    /// as segattach would place it beside `segments`' own.
    fn segment_in(segments: &Segments, class: Class, attr: u64, base: usize, pages: usize) -> AttachedSeg {
        attach(
            &segments.image_ranges(),
            &segments.attached,
            class,
            attr,
            base,
            pages * P,
            usize::MAX,
        )
        .expect("the segment attaches")
    }

    /// A table-resident mock that owns `segments`, and a pointer to it —
    /// reached as its own CPU would reach it.  The caller stands alone
    /// with it: no other thread touches it, and the table's lock is not
    /// held across what follows (the log's steps take it themselves).
    fn mock_with(segments: Segments) -> (u16, u64, *mut Proc) {
        let (slot, pid) = mock_in_table("attachee");
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let proc = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|p| p.pid == pid)
            .expect("the mock is in its slot");
        proc.segments = Some(segments);
        (slot, pid, core::ptr::addr_of!(*proc) as *mut Proc)
    }

    /// A mock's exit through the table's own last step.  What is left of
    /// its log goes first, as an exit's free takes it.
    fn retire(slot: u16, pid: u64, proc: *mut Proc) {
        // SAFETY: the mock is this test's alone (`mock_with`).
        drop(unsafe { (*proc).mapping_log.take() });
        set_state(slot, pid, ProcState::Moribund);
        free_dead_slot(slot, pid);
    }

    /// How many sharers the RFMEM table counts for a frame.
    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        super::SHARED_PAGES.lock(&node).map.get(&frame).copied()
    }

    /// What a `segattach` takes as taken is the table's to
    /// say — every load of the image, rodata and a second writable load
    /// included, and the heap.  (The three ranges are empty in this
    /// fixture: only the table knows these pages.)  A segment is refused
    /// over any of them, attaches in the gap between two loads and after
    /// the heap, and `va == 0` lands below the first; exec's division
    /// releases an attached segment that meets a load and keeps one in a
    /// gap.
    #[test]
    fn a_segment_attaches_around_every_load_the_table_states() {
        let mut segments = aout_shaped(
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0x30_0100, 0x30_1300),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0, 0),
        );
        segments.image = port::image::Image::new(
            &[
                image_seg(0x20_0000, 0x800, 0, 0x800, true, false),
                image_seg(0x20_1000, 0x4a0, 0x1000, 0x4a0, false, false),
                image_seg(0x20_14a0, 0xd00, 0x14a0, 0xb60, false, true),
                image_seg(0x30_0000, 0x100, 0x2000, 0x100, false, true),
            ],
            0x20_0000,
            0x2100,
            usize::MAX,
        )
        .unwrap();
        let taken = segments.image_ranges();
        let at = |va: usize| attach(&taken, &[], Class::Memory, 0, va, P, usize::MAX);
        for va in [0x20_0000, 0x20_1400, 0x20_2000, 0x20_2fff, 0x30_0000, 0x30_1000] {
            assert_eq!(at(va), Err(port::attach::AttachError::Overlap), "segattach at {va:#x}");
        }
        assert_eq!(at(0x20_3000).unwrap().base, 0x20_3000, "the gap between the loads");
        assert_eq!(at(0x2f_f000).unwrap().base, 0x2f_f000);
        assert_eq!(at(0x30_2000).unwrap().base, 0x30_2000, "after the heap");
        // `va == 0` walks down from the ceiling: under the text, never in it.
        let hole = attach(&taken, &[], Class::Memory, 0, 0, P, 0x20_1000).unwrap();
        assert_eq!(hole.base, 0x20_0000 - P, "va == 0: the page under the text");
        let over_rodata = attach(&[], &[], Class::Memory, 0, 0x20_1000, P, usize::MAX).unwrap();
        let in_the_gap = attach(&[], &[], Class::Memory, 0, 0x28_0000, P, usize::MAX).unwrap();
        let (kept, released) = partition_for_exec(&[over_rodata, in_the_gap], &taken);
        assert_eq!(released.iter().map(|seg| seg.base).collect::<Vec<_>>(), vec![0x20_1000]);
        assert_eq!(kept.iter().map(|seg| seg.base).collect::<Vec<_>>(), vec![0x28_0000]);
    }

    /// `rfork(RFSTACK)`'s preparation: the segment the
    /// parent runs on — a spawned thread's stack — becomes of the shared
    /// class in the parent's own list (the child's mirrors it after the
    /// walk, so the walk's shared-class arm shares its pages, and every
    /// later fork shares it, the flag or no), while a segment the parent
    /// merely holds stays private; a failed fork's undo takes it back.
    /// (The walk itself is not a host test's here — the mock has no page
    /// tables; x86_64's pin carries the walk, and the gates carry both.)
    #[test]
    fn rfstack_makes_the_running_segment_shared_and_a_failed_fork_undoes_it() {
        let _alone = crate::proc::gate_tests_alone();
        let mut segments = image();
        segments.attached.push(segment_in(&segments, Class::Memory, SG_CEXEC, 0x3000_0000, 4));
        segments.attached.push(segment_in(&segments, Class::Memory, SG_CEXEC, 0x3100_0000, 1));
        let (slot, pid, proc) = mock_with(segments);
        let sp = 0x3000_0000 + 2 * P;
        // SAFETY: the mock is this test's alone (`mock_with`).
        unsafe {
            let parent = &mut *proc;
            assert!(!parent.stack_shared, "a process that forked no thread holds its pages alone");
            super::rfstack_prepare(parent, sp).expect("the preparation");
            let list = parent.segments.as_ref().unwrap();
            assert!(
                list.attached_at(0x3000_0000).is_some_and(|seg| seg.shared),
                "the segment the parent runs on is of the shared class"
            );
            assert!(
                list.attached_at(0x3100_0000).is_some_and(|seg| !seg.shared),
                "a segment the parent merely holds stays private"
            );
            super::rfstack_undo(parent, sp);
            let list = parent.segments.as_ref().unwrap();
            assert!(
                list.attached_at(0x3000_0000).is_some_and(|seg| !seg.shared),
                "a failed fork leaves it private again"
            );
            assert!(!parent.stack_shared, "and the parent's stack pages the pager's again");
        }
        retire(slot, pid, proc);
    }

    /// An attached segment answers `classify` by its attribute — the kind
    /// is the leaf its pages map with — and `validate_user_range` accepts
    /// a range inside one; the image's own classification is unchanged.
    #[test]
    fn an_attached_segment_classifies_by_its_attribute() {
        let _alone = crate::proc::gate_tests_alone();
        let mut segments = image();
        segments.attached.push(segment_in(&segments, Class::Memory, SG_RONLY, 0x3000_0000, 1));
        let (slot, pid, proc) = mock_with(segments);
        // SAFETY: reads of the mock's segment map; this test is alone with it.
        unsafe {
            let proc = &*proc;
            let segments = proc.segments.as_ref().unwrap();
            assert_eq!(
                segments.classify(0x3000_0000),
                Some(SegKind::AttachedReadOnly),
                "SG_RONLY: read-only"
            );
            assert_eq!(segments.classify(0x3000_0000 + 0x234), Some(SegKind::AttachedReadOnly));
            assert_eq!(
                segments.classify(0x3000_0000 + P),
                None,
                "the next page is not in a one-page segment"
            );
            assert_eq!(segments.attached_at(0x3000_0000).map(|seg| seg.ronly), Some(true));
            assert_eq!(
                segments.classify(0x20_0800),
                Some(SegKind::Text),
                "the image's ranges still answer"
            );
            assert_eq!(segments.classify(0x5000_0000), None, "and what is nobody's is nobody's");
            assert!(proc.validate_user_range(0x3000_0000 as u64, P as u64, true).is_ok());
            assert!(
                proc.validate_user_range(0x3000_0000 as u64, 2 * P as u64, true).is_err(),
                "one page only"
            );
        }
        retire(slot, pid, proc);

        let mut segments = image();
        segments.attached.push(segment_in(&segments, Class::Shared, 0, 0x3000_0000, 1));
        let (slot, pid, proc) = mock_with(segments);
        // SAFETY: as above.
        unsafe {
            assert_eq!(
                (*proc).segments.as_ref().unwrap().classify(0x3000_0000),
                Some(SegKind::Attached),
                "no attribute: the read-write kind"
            );
        }
        retire(slot, pid, proc);
    }

    /// The two kinds name their leaves: an attached page maps read-write
    /// and no-execute like bss, a read-only one read-only at both ELs —
    /// and both are anonymous, never a cache key.
    #[test]
    fn the_kinds_name_their_leaves() {
        assert_eq!(SegKind::Attached.entry(), Entry::rw_user_data());
        assert_eq!(
            SegKind::Bss.entry(),
            Entry::rw_user_data(),
            "the zero-filled kinds are unchanged"
        );
        let guard = SegKind::AttachedReadOnly.entry();
        assert_eq!(guard, Entry::ro_user_data());
        assert_eq!(
            u8::from(guard.access_permission()),
            u8::from(AccessPermission::AllRo),
            "read-only at EL0 and EL1"
        );
        assert!(guard.uxn() && guard.pxn(), "no execute, at either EL");
        assert!(guard.valid());
        let segments = image();
        for kind in [SegKind::Attached, SegKind::AttachedReadOnly] {
            assert_eq!(
                segments.page_key(1, 1, 1, &super::MappingRecord::at(0x3000_0000, 0x1000, kind)),
                None
            );
        }
    }

    /// Exec divides the list against the new image: a
    /// segment with `SG_CEXEC` is released, so is one the new image's
    /// ranges meet (here a bss grown out under it), and every other — its
    /// class either — is inherited with its pages.
    #[test]
    fn exec_divides_the_list_against_the_new_image() {
        let mut segments = image();
        let met = segment_in(&segments, Class::Memory, 0, 0x5000_0000, 1);
        let kept = segment_in(&segments, Class::Memory, 0, 0x6000_0000, 2);
        let shared = segment_in(&segments, Class::Shared, SG_RONLY, 0x6100_0000, 1);
        let cexec = segment_in(&segments, Class::Shared, SG_CEXEC, 0x6200_0000, 1);
        segments.attached = vec![kept, shared, cexec, met];
        let mut new_image = image();
        new_image.heap = VirtRange::with_end(0x40_1000, 0x5100_0000);
        let (survivors, released) =
            partition_for_exec(&segments.attached, &new_image.image_ranges());
        assert_eq!(
            survivors,
            vec![kept, shared],
            "both classes survive, SG_CEXEC or no overlap deciding"
        );
        assert_eq!(released, vec![cexec, met], "SG_CEXEC, and the segment the new bss meets");
        // The image's own exec (same ranges again) keeps everything but
        // the SG_CEXEC one.
        let (survivors, released) =
            partition_for_exec(&segments.attached, &segments.image_ranges());
        assert_eq!(survivors.len(), 3);
        assert_eq!(released, vec![cexec]);
    }

    /// The log's half of exec: the survivors' records come off the log
    /// and nothing else's do, in page order; a frame two sharers hold
    /// stays with its other sharer when the detached records go back
    /// (the failed exec's path), and the last sharer's release frees it.
    #[test]
    fn the_records_of_the_survivors_come_off_the_log_and_a_shared_frame_stays() {
        let _alone = crate::proc::gate_tests_alone();
        let mut segments = image();
        let kept = segment_in(&segments, Class::Memory, 0, 0x3000_0000, 3);
        let gone = segment_in(&segments, Class::Shared, SG_CEXEC, 0x4000_0000, 1);
        segments.attached = vec![kept, gone];
        let (slot, pid, proc) = mock_with(segments);
        // SAFETY: the mock is this test's alone (`mock_with`); every step
        // below takes the table's lock itself or touches no lock.
        unsafe {
            let proc = &mut *proc;
            let base = kept.base;
            for page in 0..3 {
                proc.mapping_log
                    .insert(super::MappingRecord::at(
                        base + page * P,
                        0x1234_0000 + page * P,
                        SegKind::Attached,
                    ))
                    .expect("a record");
            }
            proc.mapping_log
                .insert(super::MappingRecord::at(gone.base, 0x4321_0000, SegKind::AttachedReadOnly))
                .expect("a record");

            let taken = proc.take_records(kept.base, kept.top);
            assert_eq!(taken.len(), 3, "the survivor's pages, and only those");
            assert_eq!(taken[0].va, base);
            assert_eq!(taken[2].phys, 0x1234_0000 + 2 * P, "in page order, frames as recorded");
            assert_eq!(taken[2].kind, SegKind::Attached);
            assert_eq!(
                proc.mapping_log.len(),
                1,
                "the other segment's record stays for the free walk"
            );
            assert!(proc.mapping_log.get(base).is_none());

            // A frame two sharers hold: the detached record's release
            // leaves it to the other.
            const FRAME: u64 = 0x5a5a_1000;
            assert_eq!(sharers(FRAME), None, "the test's frame, in no family");
            share_user_page(FRAME);
            let shared = super::MappingRecord::at(base, FRAME as usize, SegKind::Attached);
            proc.free_detached_pages(&[shared]);
            assert_eq!(sharers(FRAME), Some(1), "still one sharer's: not freed");
            assert!(release_user_page(FRAME), "and the last sharer's release frees it");
            assert_eq!(sharers(FRAME), None, "the table as it was found");
        }
        retire(slot, pid, proc);
    }

    fn dummy_kproc_entry() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }

    /// Plan 17-02 task 2: `seed_kernel_context` is un-gated from
    /// `dev_churn`, seeds a kernel-only proc (`is_kproc = true`, no segments,
    /// null EL0 frame, `blocked_in_kernel = true`, `x30 == entry`), and
    /// `pipe_wake` transitions a blocked kproc back to Ready.
    #[test]
    fn seed_kernel_context_and_kproc_wake_work_without_dev_churn() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = super::test_support::mock_in_table("testkproc");
        let entry_addr = dummy_kproc_entry as *const () as u64;
        {
            let node = super::LockNode::new();
            let mut table = super::PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().expect("mock slot");
            p.is_kproc = true;
            super::seed_kernel_context(p, dummy_kproc_entry);
            assert!(p.is_kproc);
            assert!(p.segments.is_none(), "kproc has no user segments");
            assert!(p.frame.is_null(), "kproc has no EL0 trap frame");
            assert!(p.blocked_in_kernel, "kproc starts via Resume::Switch");
            assert_eq!(p.context.x30, entry_addr, "x30 seeded to entry");
            p.state = super::ProcState::Blocked;
        }
        super::pipe_wake(&[pid]);
        {
            let node = super::LockNode::new();
            let mut table = super::PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().expect("mock slot");
            assert_eq!(p.state, super::ProcState::Ready, "pipe_wake readies blocked kproc");
            assert!(p.wake_pending.load(core::sync::atomic::Ordering::Acquire));
            table.procs[usize::from(slot)] = None;
        }
    }
}

/// Process names retain long path components and truncate only at UTF-8
/// boundaries.
#[cfg(test)]
mod name_tests {
    use super::{LockNode, PROC_TABLE, test_support::mock_in_table};

    /// A table-resident mock's name, as `name_str` reads it and in bytes;
    /// the mock is taken out of the table again before the answer returns.
    fn kept_name(name: &str) -> (alloc::string::String, usize) {
        let (slot, pid) = mock_in_table(name);
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let read = {
            let p = table.procs[usize::from(slot)]
                .as_ref()
                .filter(|p| p.pid == pid)
                .expect("the mock is in its slot");
            (p.name_str().to_owned(), p.name.len())
        };
        table.procs[usize::from(slot)] = None;
        read
    }

    /// Plan 9's field cut this name at 27 characters.
    #[test]
    fn a_name_longer_than_the_old_field_is_kept_whole() {
        let _alone = crate::proc::gate_tests_alone();
        let long = "a-program-whose-name-outgrows-plan-9s-old-field";
        assert_eq!(kept_name(long).0, long, "the whole name, not its first 27 characters");
    }

    /// A name of exactly the bound is kept whole; past the bound the cut
    /// steps back to a character boundary, so the name still reads as
    /// itself.
    #[test]
    fn a_name_cut_at_the_bound_ends_on_a_character_boundary() {
        let _alone = crate::proc::gate_tests_alone();
        let bound = port::namec::PATHMAX;
        let exact = kept_name(&"b".repeat(bound));
        assert_eq!(exact, ("b".repeat(bound), bound), "a name of exactly the bound is kept whole");

        // The bound's last byte and the one after it are one two-byte character.
        let straddling = format!("{}\u{e9}", "a".repeat(bound - 1));
        let (name, len) = kept_name(&straddling);
        assert_eq!(len, bound - 1, "the character that straddles the bound goes whole");
        assert_eq!(name.len(), bound - 1, "the name reads whole, not as \"?\"");
        assert!(name.bytes().all(|b| b == b'a'), "and it is the bytes before the character");
    }
}

/// devproc's info hook lends what the process keeps — the other half of
/// the adapted Initiative 2, a `ps` line that clones nothing.
#[cfg(test)]
mod proc_info_tests {
    use super::{
        LockNode, PROC_TABLE, ProcState, proc_info,
        test_support::{mock_in_table, set_state},
    };

    /// The whole name, the arguments as exec recorded them, the state and
    /// the recorded priority are lent inside the call; a pid that is not
    /// live lends nothing.
    #[test]
    fn the_info_hook_lends_the_name_and_the_arguments() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("a-long-program-name");
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().expect("the mock is in its slot");
            p.argv = b"a-long-program-name\0-one\0-two\0".to_vec();
            p.pri = 10;
        }
        let mut lent: Option<(Vec<u8>, Vec<u8>, &'static str, u32)> = None;
        assert!(
            proc_info(pid, &mut |info| {
                lent = Some((info.name.to_vec(), info.args.to_vec(), info.state, info.pri));
            }),
            "a live pid is found"
        );
        assert_eq!(
            lent,
            Some((
                b"a-long-program-name".to_vec(),
                b"a-long-program-name\0-one\0-two\0".to_vec(),
                "Ready",
                10,
            )),
            "the whole name, the arguments, the state and the priority, as they are kept"
        );
        set_state(slot, pid, ProcState::Moribund);
        assert!(
            !proc_info(pid, &mut |_| panic!("a Moribund pid lends nothing")),
            "a Moribund pid is not live"
        );
        assert!(
            !proc_info(u64::MAX - 1, &mut |_| panic!("a missing pid lends nothing")),
            "a missing pid is not live"
        );

        // Take the mock out of the table again.
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        table.procs[usize::from(slot)] = None;
    }
}

/// /proc/n/notepg's arch half (H27): the latch answers a live pid's group,
/// and the post reaches the group's live user processes but the writer.
#[cfg(test)]
mod note_group_tests {
    use super::{
        LockNode, PROC_TABLE, ProcState, post_note_group_except, proc_noteid,
        test_support::{mock_in_table, set_state},
    };

    fn notes(slot: u16) -> Vec<Vec<u8>> {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let p = table.procs[usize::from(slot)].as_ref().expect("the mock is in its slot");
        p.note_queue.iter().map(|n| n.buf[..n.len].to_vec()).collect()
    }

    #[test]
    fn a_group_note_reaches_every_live_user_member_but_the_writer() {
        let _alone = crate::proc::gate_tests_alone();
        let mocks: Vec<(u16, u64)> = ["writer", "member", "other", "kproc", "dying", "outsider"]
            .into_iter()
            .map(mock_in_table)
            .collect();
        let group = proc_noteid(mocks[0].1).expect("a live pid has a group");
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            for (i, (slot, _)) in mocks.iter().enumerate().take(5) {
                let p = table.procs[usize::from(*slot)].as_mut().expect("the mock is in its slot");
                p.noteid = group;
                p.is_kproc = i == 3;
            }
        }
        set_state(mocks[4].0, mocks[4].1, ProcState::Moribund);
        assert_eq!(proc_noteid(mocks[1].1), Ok(group), "the latch reads the member's group");
        assert!(proc_noteid(mocks[4].1).is_err(), "a Moribund pid has no group to latch");
        assert_ne!(proc_noteid(mocks[5].1), Ok(group), "the outsider is in a group of its own");

        post_note_group_except(group, b"hangup", Some(mocks[0].1));
        let got: Vec<usize> = mocks.iter().map(|(slot, _)| notes(*slot).len()).collect();
        assert_eq!(
            got,
            [0, 1, 1, 0, 0, 0],
            "members only: not the writer, a kproc, the dying, or outsiders"
        );
        assert_eq!(notes(mocks[1].0), [b"hangup".to_vec()]);

        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        for (slot, _) in mocks {
            table.procs[usize::from(slot)] = None;
        }
    }
}

/// WINDOWS #70's scheduling decision: a picked `Ready` proc that is not
/// blocked in the kernel resumes through the bare `trap_return` arm when
/// it owes no note, and through the note trampoline (`ReturnWithNotes`)
/// when a note was posted while it was off-CPU.  The host tests drive the
/// real `pick_next_from` body over a private run queue (the global
/// `RUN_QUEUES` is shared by parallel tests) and a table-resident mock.
#[cfg(test)]
mod sched_note_tests {
    use super::{
        LockNode, PROC_TABLE, ProcState, Resume, pick_next_from, post_note,
        test_support::mock_in_table,
    };
    use crate::trap::TrapFrame;
    use crate::vm::RootPageTable;

    /// Make the mock schedulable: Ready, with the non-null EL0 frame and
    /// root table every never-run child carries.  The frame is never
    /// dereferenced here (the host switch is inert); its address is what
    /// pick_next hands back.
    fn ready_to_pick(slot: u16, pid: u64) -> *mut TrapFrame {
        let frame = 0x1234_5000 as *mut TrapFrame;
        let root = Box::leak(Box::new(RootPageTable::empty()));
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let p = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|p| p.pid == pid)
            .expect("the mock is in its slot");
        p.state = ProcState::Ready;
        p.frame = frame;
        p.root_table = root;
        frame
    }

    /// Run the pick over `pid`'s own queue, then take the mock out again
    /// (the test thread owns its FP slot — pick_next installed it).
    fn pick_and_release(slot: u16, pid: u64) -> Option<Resume> {
        let queues = port::sched::RunQueues::<64>::new();
        queues.enqueue(0, pid, 1);
        let picked = pick_next_from(&queues, 0, 1);
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let taken = table.procs[usize::from(slot)].take();
        drop(table);
        if let Some(mut p) = taken {
            crate::fpu::leave(&mut p.fpsave);
        }
        picked
    }

    #[test]
    fn pick_next_returns_bare_return_without_notes() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("sched-note-fast");
        let frame = ready_to_pick(slot, pid);
        let picked = pick_and_release(slot, pid);
        match picked {
            Some(Resume::Return(got)) => assert_eq!(got, frame, "the bare arm restores the frame"),
            Some(_) => panic!("a note-free Ready proc must take the bare trap_return path"),
            None => panic!("the queued mock was not picked"),
        }
    }

    #[test]
    fn pick_next_returns_with_notes_when_a_ready_proc_has_one() {
        let _alone = crate::proc::gate_tests_alone();
        let (slot, pid) = mock_in_table("sched-note-pending");
        let frame = ready_to_pick(slot, pid);
        post_note(pid, b"r9: note while ready").expect("a Ready proc takes a note");
        let picked = pick_and_release(slot, pid);
        match picked {
            Some(Resume::ReturnWithNotes(got)) => {
                assert_eq!(got, frame, "the note trampoline restores the same frame")
            }
            Some(_) => panic!("a note posted while Ready must take the note trampoline"),
            None => panic!("the queued mock was not picked"),
        }
    }
}

/// The end-of-userspace probe: only an EL0 process that has not exited
/// keeps the boot alive, so a parked kernel worker (the pager) can never
/// suppress the all-exited halt.
#[cfg(test)]
mod exit_probe_tests {
    use super::{
        LockNode, PROC_TABLE, ProcState, test_support::mock_in_table, user_proc_active,
    };

    #[test]
    fn the_all_exited_probe_ignores_kernel_workers() {
        let _alone = crate::proc::gate_tests_alone();
        let (user_slot, _user_pid) = mock_in_table("exit-probe-user");
        let (kproc_slot, _kproc_pid) = mock_in_table("exit-probe-pager");
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let user = table.procs[usize::from(user_slot)].as_mut().expect("the mock is in its slot");
            user.state = ProcState::Blocked;
            assert!(user_proc_active(user), "a live user process keeps the boot alive");
            user.state = ProcState::Moribund;
            assert!(!user_proc_active(user), "an exited one does not");

            let kproc = table.procs[usize::from(kproc_slot)].as_mut().expect("the mock is in its slot");
            kproc.is_kproc = true;
            kproc.state = ProcState::Blocked;
            assert!(
                !user_proc_active(kproc),
                "a parked kernel worker (the pager) never keeps a userspace boot alive"
            );
        }
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        table.procs[usize::from(user_slot)] = None;
        table.procs[usize::from(kproc_slot)] = None;
    }

    #[test]
    fn partial_remap_attached_pages_failure_unwinds_reinserted_records() {
        let _alone = crate::proc::gate_tests_alone();
        use super::{MappingRecord, SegKind};
        let (slot, _pid) = mock_in_table("remap-unwind");
        let mut proc = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            table.procs[usize::from(slot)].take().expect("mock proc")
        };
        let r0 = MappingRecord::at(0x3000_0000, 0x8010_0000, SegKind::Attached);
        let r1 = MappingRecord::at(0x3000_1000, 0x8010_1000, SegKind::Attached);
        let mut unmapped = alloc::vec::Vec::new();
        let res = proc.remap_attached_pages_with(
            &[r0, r1],
            |rec| {
                if rec.va == r1.va {
                    Err("fault: user map failed")
                } else {
                    Ok(())
                }
            },
            |rec| unmapped.push(rec.va),
        );
        assert_eq!(res, Err("fault: user map failed"));
        // `exec_replace` calls `free_detached_pages(&kept_records)` and then
        // `exit_tail` -> `free_user_mappings()`; leaving `r0` in `mapping_log`
        // causes `r0` to be released/freed twice!
        assert!(
            proc.mapping_log.get(r0.va).is_none(),
            "failed remap must unwind already-inserted records out of mapping_log",
        );
        assert_eq!(unmapped, alloc::vec![r0.va]);
    }
}

/// The hostowner rename's table walk (Harvey `renameuser`).
#[cfg(test)]
mod rename_user_tests {
    use super::{KSTACK_PAGES, LockNode, PROC_TABLE, Proc, ProcState, rename_user};

    fn put(name: &str, user: &[u8]) -> u64 {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let at =
            table.procs.iter().position(|slot| slot.is_none()).expect("the host table has room");
        let pid = table.next_pid;
        table.next_pid += 1;
        let mut p = Proc::new(pid, at as u16, name, 0, [0; KSTACK_PAGES], core::ptr::null_mut());
        p.user = user.to_vec();
        table.procs[at] = Some(p);
        pid
    }

    fn user_of(pid: u64) -> Vec<u8> {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        table.procs.iter().flatten().find(|p| p.pid == pid).expect("resident").user.clone()
    }

    fn retire(pid: u64) {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) {
            p.state = ProcState::Moribund;
        }
    }

    #[test]
    fn rename_user_renames_exactly_the_old_owners_procs() {
        // Names no other test uses, so a concurrent pin's procs are untouched.
        let a = put("rn-a", b"rn-eve");
        let b = put("rn-b", b"rn-eve");
        let c = put("rn-c", b"rn-other");
        let d = put("rn-d", b"rn-eve2");
        rename_user(b"rn-eve", b"rn-alice");
        assert_eq!(user_of(a), b"rn-alice".to_vec());
        assert_eq!(user_of(b), b"rn-alice".to_vec());
        assert_eq!(user_of(c), b"rn-other".to_vec(), "another user's proc is untouched");
        assert_eq!(user_of(d), b"rn-eve2".to_vec(), "only exact matches");
        for pid in [a, b, c, d] {
            retire(pid);
        }
    }

    /// The two-pass race: between the first round's count (three procs) and
    /// its assignment, one counted proc changes user (`capuse`), one exits,
    /// and three new old-owned procs appear (rfork copies).  The re-check
    /// skips the first two.  The round runs a copy short and counts again,
    /// and every proc still holding the old name is renamed.
    #[test]
    fn rename_user_rechecks_procs_that_change_between_passes() {
        let a = put("rr-a", b"rr-eve");
        let b = put("rr-b", b"rr-eve");
        let c = put("rr-c", b"rr-eve");
        let mut late = Vec::new();
        let mut rounds = 0;
        super::rename_user_with(b"rr-eve", b"rr-alice", || {
            rounds += 1;
            if rounds == 1 {
                {
                    let node = LockNode::new();
                    let mut table = PROC_TABLE.lock(&node);
                    for p in table.procs.iter_mut().flatten() {
                        if p.pid == b {
                            p.user = b"rr-capused".to_vec();
                        }
                        if p.pid == c {
                            p.user = b"rr-gone".to_vec();
                            p.state = ProcState::Moribund;
                        }
                    }
                }
                for name in ["rr-l0", "rr-l1", "rr-l2"] {
                    late.push(put(name, b"rr-eve"));
                }
            }
        });
        assert!(rounds >= 2, "the short round counts again");
        assert_eq!(user_of(a), b"rr-alice".to_vec());
        assert_eq!(user_of(b), b"rr-capused".to_vec(), "a proc that changed user is skipped");
        for &pid in &late {
            assert_eq!(user_of(pid), b"rr-alice".to_vec(), "a proc that appeared is renamed");
        }
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            assert!(
                !table.procs.iter().flatten().any(|p| p.user.as_slice() == b"rr-eve"),
                "no proc keeps the old name"
            );
        }
        for pid in [a, b, c].into_iter().chain(late) {
            retire(pid);
        }
    }
}
