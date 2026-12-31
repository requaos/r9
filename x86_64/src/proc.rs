//! Each process has a private user half and shares the kernel mappings,
//! including the direct map, MMIO alias and per-CPU Mach windows. Both ring-3
//! entry paths use TSS.rsp0, updated during the scheduler switch.
//!
//! Locking discipline:
//! - PROC_TABLE is an `IrqSpinLock` at `LockRank::ProcTable` (50), taken
//!   only briefly in process/boot/trap context — NEVER across the
//!   fault/page-in paths or a pagealloc call that could recurse, and
//!   never across a swtch (the resumed proc may lock it).
//! - SHARED_PAGES / RFMEM_FAMILIES / SEM_WAITERS are `IrqSpinLock`s at
//!   `LockRank::VmShared` (30) — IRQ-shared mutable state, never nested
//!   inside each other.
//! - Trap-context code reads the current proc through `current_proc()`'s
//!   raw pointer — PER CPU (the CPU's own `Mach.current_proc` slot,
//!   `%gs:0`-indexed): written only by the owning CPU's exec/switch path,
//!   so a load on this CPU is stable for the reader's lifetime.
//! - The live-frame record (`Mach.cur_frame`) is written only under the
//!   PROC_TABLE lock or in the owning CPU's IRQ-masked trap context; read
//!   by the scheduler's resume arms and the note-delivery boundary.
//! - The lost-wakeup contract (Pitfall 4, D-22/D-25): `wake_pending` on
//!   each Proc is published (Release) INSIDE the waker's PROC_TABLE
//!   critical section — together with the condition mutation and the
//!   Blocked→Ready+enqueue — and consumed (`swap(false, AcqRel)`) under
//!   the same lock inside `sched()` BEFORE the Blocked transition (a
//!   consumed flag returns WITHOUT sleeping).  Subsystem-owned wait
//!   conditions clear it via `port::smp::prepare_block()` (->
//!   `prepare_block_current`) before registration.
//! - Ready ⟺ enqueued: every Ready-producing transition
//!   routes through `enqueue_ready` exactly once (a RUN_QUEUES push +
//!   the reschedule-IPI report), and `pick_next` pops via
//!   `RUN_QUEUES.pop_or_steal` (per-CPU FIFO, victim steal via try_lock
//!   — never two rank-60 queue locks held).  A stale entry (a proc no
//!   longer Ready) is skipped, never fatal.
//! - Kernel-stack ownership:
//!   `Proc::on_cpu` marks a proc whose kstack (and, mid-syscall, its
//!   saved context) a CPU owns.  `pick_next` never starts an `on_cpu`
//!   proc, and the token is cleared only by the owning CPU's sched-loop
//!   `release_left_proc` — which runs on the Mach scheduler stack, after
//!   the CPU has left the proc's kstack.  A preempted proc is therefore
//!   NOT published Ready by `reschedule()` itself (which parks with
//!   swtch): `release_left_proc` marks it Ready + enqueues it.  Two CPUs
//!   must never run on one kstack — overlapping frames corrupt every
//!   stack-resident critical section (the console MCS queue's LockNodes
//!   were the aarch64 deadlock's witness); `pick_next`'s debug tripwire
//!   panics if another CPU's `cur_kstack` still names the candidate.
//!
//! Physical-memory access model: every "PA" the process machinery
//! handles is reached through `phys_ptr_mut` — the first gibibyte
//! through the kernel-half alias at `KZERO+pa` (the boot tables map it
//! there, and the kernel image lives in it), the RAM above through the
//! direct map at `DIRECT_BASE+pa` (directmap.rs, built at boot into
//! the same shared kernel half).  Both are in every page table.  There
//! is no Linux-style copy layer anywhere: user VAs are directly
//! dereferenceable in a proc's syscall context because its CR3 is
//! live, and its pages are writable by the kernel through the same
//! alias when its table is NOT the active one.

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
use port::mem::{PAGE_SIZE_4K, VirtRange};
use port::mem::PhysAddr;
use port::paqfs::PaqDir;
use port::pagecache::{EvictOutcome, EvictionCandidate, PageKey, PageKind, RmapEntry, rmap_entries_live};
use port::pgrp::Pgrp;
use port::println;
use port::rendez::RendezGroup;
use port::rfork::{
    RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFMEM, RFNAMEG, RFNOTEG, RFNOWAIT, RFREND, RFSTACK,
};
use port::smp::LockRank;

use crate::dat::Ureg;
#[cfg(not(test))]
use crate::dat::Stack;
use crate::maplog::MappingLog;
use crate::{directmap, kstack};
use crate::swtch;

/// The ring-3 `#PF` demand pager (MEM-14/MEM-15/MEM-16).  Mounted here so
/// `crate::proc::fault::*` is reachable by `trap.rs`, `exec.rs` and
/// `usermem.rs`; it lives beside the process machinery it pages for.
#[path = "fault.rs"]
pub mod fault;

/// The higher-half base (kernel.ld) — the same value main.rs links by.
/// The first gibibyte of RAM is aliased at `KZERO+pa` in the SHARED
/// kernel half (PML4[511] → the boot KZERO table), so kernel-side
/// content writes work identically under the boot PML4 and under any
/// per-process PML4.
pub(crate) const KZERO: u64 = 0xffff_ffff_8000_0000;

/// The device-MMIO alias window's base (l.S's bootmachpt3 entries 2..5,
/// inside PML4[510] — the slot every proc table SHARES): the four low
/// GiB of PA re-mapped at a fixed higher-half VA.  Every device
/// volatile deref MUST go through `kaddr` — the raw identity VA
/// (PA==VA) is covered only by the boot table's PML4[0], which
/// per-proc tables do not carry ([0] is the user half), so a post-fork
/// device access (the tick's xAPIC EOI, an ether IRQ's virtio queue
/// work) faults under the running proc's CR3 (the 14-06 chain gate
/// surfaced it as a kernel write fault at 0xFEE00380 in timer::tick
/// under a proc table).  The KZERO alias cannot host these: KZERO
/// sits 2 GiB below the top of the canonical space, so KZERO+pa
/// overflows u64 for every pa >= 2 GiB (measured: checked_add fails
/// at the ECAM base 0xB0000000).
pub(crate) const MMIO_ALIAS: usize = 0xFFFF_FF00_8000_0000;

/// One past the alias's last byte: the four low gibibytes.  Above it a
/// device register — or a frame — is reached through the direct map.
pub(crate) const MMIO_ALIAS_LIMIT: u64 = 1 << 32;

/// The kernel address of physical address `pa`: a device's register, or
/// memory a device reads or writes (a ring page, a frame buffer).
///
/// Use the shared MMIO alias for the first 4 GiB, even under a process CR3.
/// Higher PAs use DIRECT_BASE + pa only after verifying coverage by the RAM
/// map or a registered device window.
#[track_caller]
pub(crate) fn kaddr(pa: u64) -> usize {
    if pa < MMIO_ALIAS_LIMIT {
        return MMIO_ALIAS + pa as usize;
    }
    if !directmap::covers(pa) && !directmap::covers_device(pa) {
        panic!("kaddr: PA {pa:#x} is neither RAM nor a mapped device window");
    }
    (directmap::DIRECT_BASE + pa) as usize
}

/// The KZERO window's ceiling: the boot tables map exactly the first
/// 1 GiB of physical memory at KZERO (l.S's bootkernpt3 single 1 GiB
/// leaf).  The kernel image, the page tables and the kernel stacks are
/// all placed inside it; the RAM above is reached through the direct
/// map (directmap.rs).  `phys_ptr_mut` below is the one place the two
/// are told apart.
pub(crate) const KZERO_MAP_LIMIT: u64 = 1 << 30;

/// Keep the executable's final path component up to PATHMAX bytes. Truncate
/// at a character boundary so the result remains valid UTF-8.
pub const KNAMELEN: usize = port::namec::PATHMAX;
/// Plan 9 ERRMAX (sys/include/libc.h) — errstr and note-message buffers
/// (port's: the swap ERRSTR(41) makes is written against it).
pub const ERRMAX: usize = port::errstr::ERRMAX;
/// Maximum simultaneous processes. `reap_moribund` returns slots after the
/// exiting CPU switches to its scheduler stack.
#[cfg(not(dev_churn))]
pub const MAX_PROCS: usize = 512;
/// The churn profile reserves a larger process table and stack arena.
#[cfg(dev_churn)]
pub const MAX_PROCS: usize = 2048;
// Every kernel waiter set in `port` is sized to one slot per process;
// keep the two definitions locked together across every cfg profile.
const _: () = assert!(port::MAX_WAITERS == MAX_PROCS);
/// The fd table's hard limit (fds 0..MAX_FDS). The table itself starts at
/// DELTAFD slots and grows in DELTAFD steps (port/src/fdgrp.rs).
pub const MAX_FDS: usize = port::fdgrp::FD_LIMIT;
/// A 64 KiB slot includes a low guard page and 60 KiB of usable stack. The
/// in-kernel 9P loopback nests the sealed server path and its Noise exchange
/// inside a live client syscall. The shared KZERO mapping also lets remote
/// CPUs reach stack-resident MCS nodes regardless of the active process CR3.
pub(crate) const KSTACK_PAGES: usize = 16;
/// Keep the PML4 and stack slot live across the final `swtch`. The exiting
/// CPU's scheduler releases them and uses the pid to verify ownership before
/// returning the process-table slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoribundReap {
    pub(crate) pml4_pa: u64,
    pub(crate) kstack_pa: u64,
    pub(crate) slot: u16,
    pub(crate) pid: u64,
}
/// Queued-notes capacity (the note delivery path fills it).
pub const NOTE_QUEUE_CAP: usize = 8;
/// The exec-recorded argv's byte bound (the /proc/N/args content —
/// ps reads 256 bytes max, ps.c:63).  NUL-joined per arg.
pub const ARGV_CAP: usize = 256;

// --- x86_64 PTE bits (the aarch64 vm::Entry kinds re-keyed) ---
pub(crate) const PTE_P: u64 = 1 << 0;
const PTE_RW: u64 = 1 << 1;
const PTE_US: u64 = 1 << 2;
/// Hardware accessed bit: the CPU sets it on any TLB fill/access (plan 17-02
/// clock second-chance selection).
pub(crate) const PTE_A: u64 = 1 << 5;
/// Hardware dirty bit: the CPU sets it on the first store to a present,
/// writable user page.
pub(crate) const PTE_D: u64 = 1 << 6;
/// Page-size bit in a Page Directory entry: maps a 2 MiB superpage directly
/// without a Page Table.
pub(crate) const PTE_PS: u64 = 1 << 7;
/// The pager's hold on a leaf it means to clear (plan 17-03, the look-then-use
/// gap): a software bit of the entry (bit 11 is the software's in every
/// configuration; bit 9 would be a global page under PGE), which leaves the
/// leaf present and mapping.  A taker marks every leaf that maps a frame
/// before it looks at the pins once more, and clears only marked leaves; a
/// pin confirms on an unmarked leaf only.  So a leaf a confirmed pin stands
/// on is never made absent — the kernel reads a pinned user buffer through
/// the proc's own tables, and a kernel-origin fault on a user address parks
/// the kernel.
pub(crate) const PTE_RETIRING: u64 = 1 << 11;
/// Offset mask within one 2 MiB window.
pub(crate) const PAGE_MASK_2M: usize = port::mem::PAGE_SIZE_2M - 1;
/// Physical base mask of a 2 MiB PD leaf entry (bits 21..51).
pub(crate) const PTE_2M_ADDR_MASK: u64 = 0x000f_ffff_ffe0_0000;
/// The frame address inside a page-table entry (the flags are its low 12
/// bits).
const PTE_FRAME: u64 = 0x000f_ffff_ffff_f000;
pub(crate) const PTE_PA_MASK: u64 = PTE_FRAME;
const PTE_NX: u64 = 1 << 63;
/// A user leaf entry: present, user-accessible, READ-ONLY, EXECUTABLE
/// (MEM-15/D-15's W^X text: no `PTE_RW`, so a ring-3 store faults and the
/// pager kills the process).
pub(crate) const PTE_USER_TEXT: u64 = PTE_P | PTE_US;
/// A user leaf entry: present, r/w, user-accessible, NO-EXECUTE (the
/// aarch64 `rw_user_data` — data/bss/stack/tos).
pub(crate) const PTE_USER_DATA: u64 = PTE_P | PTE_RW | PTE_US | PTE_NX;

/// The note-group id allocator (the donor's `Ref noteidalloc` — 9k
/// proc.c:13; fresh id per newproc, inherited or split per the rfork
/// RFNOTEG rules).
static NEXT_NOTEID: AtomicU64 = AtomicU64::new(1);

/// User segment kinds — the mapping log's tag (rfork-copy/exit-free
/// walk the log by kind; exec/ensure-resident classify by segment).
/// The last two are plan 09-05's attached segments (`segattach`): a
/// record names its own leaf, so the read-only attribute is a kind of
/// its own — the fork's copy arm maps by the record's kind, and the
/// evictor, `brk` and the residency path read kinds without the segment
/// list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    Text,
    /// File bytes nobody may write or execute: `.rodata`,
    /// which an ELF's program headers name and an a.out cannot — there
    /// they ride the text.  Like text in the log, the swap and the
    /// evictor's care; its own leaf, with no execute.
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
    /// The leaf PTE kind this segment maps as (text is the only
    /// executable user segment).
    pub(crate) fn pte(self) -> u64 {
        match self {
            SegKind::Text => PTE_USER_TEXT,
            SegKind::Rodata | SegKind::AttachedReadOnly => PTE_USER_DATA & !PTE_RW,
            _ => PTE_USER_DATA,
        }
    }
}

/// One user mapping — appended by exec (seed pages) and the
/// residency paths (demand zero-page-in).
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
    /// page whole, whichever of its bytes faulted first (the aarch64
    /// silent-corruption rule, carried into the table).  Empty segments
    /// classify nothing.  The stack range IS the 16 MiB growth bound, so
    /// a Stack hit is always in-bounds.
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
    /// process's, and every other page is this proc's own, salted by pid
    /// and exec generation.  The fault path and exit's ownership test
    /// read it here, so they cannot disagree.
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

/// The demand-page byte source's backing.
#[derive(Clone)]
pub enum ByteBacking {
    /// devroot binaries: the initrd image + the file's paqfs entry
    /// (demand-paged reads index the image by file offset).
    Paq { dir: PaqDir, image: &'static [u8] },
    /// devmnt binaries (the /bin union crossing): the WHOLE file, read
    /// eagerly at exec through the 9P client — syscall context can
    /// block on RPCs; a fault-context pager NEVER can, so the bytes are
    /// kernel-owned from exec on.  Arc-shared across rfork (the
    /// source-handle clone).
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
    /// Read the file's bytes at `file_off` into `dst`, clamped to the
    /// backing's length; returns the byte count (0 at/past EOF).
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

    /// The backing file's total length (the truncated-binary check).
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

/// The demand-page byte source for the image: the backing, and the
/// image's identity (the table says where a page's bytes are).  Clone
/// for rfork (the child mirrors the parent's
/// source handles; the Mnt variant Arc-shares the staged bytes).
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

    /// The pager's read path — delegates to the backing.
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
        ByteBacking::Paq { dir, image } => dir.qid ^ (image.as_ptr() as usize as u32).rotate_left(16),
        ByteBacking::Mnt { file }
        | ByteBacking::MntProbe { file, .. }
        | ByteBacking::MntSealed { file, .. } => content_image_id(file),
        ByteBacking::MntChunked { file } => file.content_hash(),
    };
    if id == 0 { 1 } else { id }
}

/// A queued note message (delivered at the return-to-ring-3 boundary).
pub struct Note {
    pub buf: [u8; ERRMAX],
    pub len: usize,
}

/// A child's parent: the parent's table slot and its pid, the two read
/// together where the wait record is posted.  Neither names a process
/// alone — a slot is used again once its process has been swept out of
/// it, and pids are never given twice — so a child whose parent is gone
/// finds no process here, where a pointer to the slot would find the
/// next one to occupy it (plan 09-02's audit, hazard 1).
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

/// Exit/wait record slot (the exits/await path fills and consumes).
pub struct WaitRecord {
    pub pid: u64,
    pub msg: [u8; ERRMAX],
    pub msg_len: usize,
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

// ---------------------------------------------------------------------------
// The physical-memory seam: the "PA" plumbing every mapping body uses.
// Kernel side: pagealloc + the kernel's map of RAM (the KZERO alias
// below the first gibibyte, the direct map above it).  Host-test side:
// real host pages whose ADDRESSES play the PA role, with phys_ptr_mut
// the identity — the 14-03 mock-proc doctrine (the mock's memory IS the
// address range), extended to the mapping machinery so the exec/rfork
// bodies are genuinely host-exercised, not deferred to metal.
// ---------------------------------------------------------------------------

/// The kernel alias of a physical page: the boot tables' shared KZERO
/// window below the first gibibyte, the direct map above it
/// (directmap.rs).  Panics loudly on a PA neither maps — silence here
/// would be a wild write.
#[cfg(not(test))]
#[track_caller]
pub(crate) fn phys_ptr_mut(pa: u64) -> *mut u8 {
    if pa < KZERO_MAP_LIMIT {
        return (KZERO + pa) as *mut u8;
    }
    assert!(directmap::covers(pa), "PA {pa:#x} is in neither the KZERO window nor the direct map");
    directmap::va(pa) as *mut u8
}

/// The host-test identity alias: test "PAs" ARE host pointers.
#[cfg(test)]
pub(crate) fn phys_ptr_mut(pa: u64) -> *mut u8 {
    pa as *mut u8
}

/// Const-pointer twin of [`phys_ptr_mut`] for read-only page copies (swap/fork).
#[inline]
pub(crate) fn phys_ptr(pa: u64) -> *const u8 {
    phys_ptr_mut(pa) as *const u8
}

/// Allocate one fresh ZEROED page, returning its "PA" (the aarch64
/// map_one_user_page zeroing discipline, folded into the seam so no
/// caller can forget it).
#[cfg(not(test))]
pub(crate) fn alloc_phys_page() -> Result<u64> {
    let pa = crate::pagealloc::allocate_physpage()
        .map(|p| p.addr())
        .map_err(|_| "page alloc failed")?;
    zero_page(pa);
    Ok(pa)
}

/// Non-evicting page allocation for `SwapIndex` and `Lz4ZramPool` arenas
/// (never recurses into eviction while paging out).
#[cfg(not(test))]
pub(crate) fn alloc_phys_page_no_evict() -> Result<u64> {
    let pa = crate::pagealloc::allocate_physpage_no_evict()
        .map(|p| p.addr())
        .map_err(|_| "page alloc failed")?;
    zero_page(pa);
    Ok(pa)
}

#[cfg(test)]
pub(crate) fn alloc_phys_page_no_evict() -> Result<u64> {
    alloc_phys_page()
}

/// Free a page the seam (or a table walk) allocated.
#[cfg(not(test))]
pub(crate) fn free_phys_page(pa: u64) {
    if let Err(err) = crate::pagealloc::deallocate_physpage(PhysAddr::new(pa)) {
        println!("proc: deallocate page {pa:#x}: {err:?}");
    }
}

/// Allocate one 2 MiB-aligned, zeroed block of 512 frames.
#[cfg(not(test))]
pub(crate) fn alloc_phys_block() -> Result<u64> {
    let pa = crate::pagealloc::allocate_physblock()
        .map(|p| p.addr())
        .map_err(|_| "block alloc failed")?;
    Ok(pa)
}

/// Return a live 2 MiB block to the block class.
#[cfg(not(test))]
pub(crate) fn free_phys_block(base: u64) {
    if let Err(err) = crate::pagealloc::deallocate_physblock(PhysAddr::new(base)) {
        println!("proc: deallocate block {base:#x}: {err:?}");
    }
}

/// Convert a live 2 MiB block in place into 512 active 4 KiB frames.
#[cfg(not(test))]
pub(crate) fn demote_phys_block(base: u64) {
    if let Err(err) = crate::pagealloc::demote_physblock(PhysAddr::new(base)) {
        println!("proc: demote block {base:#x}: {err:?}");
    }
}

/// Zero one full page through the alias.
fn zero_page(pa: u64) {
    // SAFETY: pa names a freshly-allocated owned page (the seam's
    // contract); exactly PAGE_SIZE_4K bytes are written.
    unsafe { ptr::write_bytes(phys_ptr_mut(pa), 0, PAGE_SIZE_4K) };
}

/// The host-test page arena: leaked-on-free pages would accumulate
/// across the module's tests — track and actually free so test counts
/// stay honest.  Layout is the constant 4096/4096.  What this thread has
/// out is counted, so a test can prove a structure gave every frame back.
#[cfg(test)]
thread_local! {
    static FRAMES_OUT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static MOCK_PAGE_LIMIT: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
}

/// Frames this thread's seam has allocated and not got back (tests).
#[cfg(test)]
pub(crate) fn frames_outstanding() -> usize {
    FRAMES_OUT.with(|out| out.get())
}

#[cfg(test)]
pub(crate) fn set_mock_page_limit(limit: Option<usize>) {
    MOCK_PAGE_LIMIT.with(|l| l.set(limit));
}

#[cfg(test)]
pub(crate) fn alloc_phys_page() -> Result<u64> {
    use alloc::alloc::{Layout, alloc};
    let blocked = MOCK_PAGE_LIMIT.with(|l| l.get().is_some_and(|cap| frames_outstanding() >= cap));
    if blocked {
        return Err("page alloc failed");
    }
    let layout = Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).unwrap();
    // SAFETY: the layout is valid and nonzero-sized.
    let p = unsafe { alloc(layout) } as u64;
    if p == 0 {
        return Err("page alloc failed");
    }
    FRAMES_OUT.with(|out| out.set(out.get() + 1));
    zero_page(p);
    Ok(p)
}

#[cfg(test)]
pub(crate) fn free_phys_page(pa: u64) {
    let handled = DEMOTED_BLOCKS.with(|d| {
        let mut list = d.borrow_mut();
        for idx in 0..list.len() {
            let (base, ref mut rem) = list[idx];
            if pa >= base && pa < base + port::mem::PAGE_SIZE_2M as u64 {
                *rem -= 1;
                if *rem == 0 {
                    list.swap_remove(idx);
                    free_phys_block(base);
                }
                return true;
            }
        }
        false
    });
    if handled {
        return;
    }
    use alloc::alloc::{Layout, dealloc};
    let layout = Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).unwrap();
    // SAFETY: pa was produced by this seam's alloc with this layout.
    unsafe { dealloc(pa as *mut u8, layout) };
    FRAMES_OUT.with(|out| out.set(out.get() - 1));
}

#[cfg(test)]
thread_local! {
    static BLOCKS_OUT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static MOCK_BLOCK_LIMIT: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static DEMOTED_BLOCKS: core::cell::RefCell<alloc::vec::Vec<(u64, usize)>> =
        const { core::cell::RefCell::new(alloc::vec::Vec::new()) };
}

#[cfg(test)]
pub(crate) fn blocks_outstanding() -> usize {
    BLOCKS_OUT.with(|out| out.get())
}

#[cfg(test)]
pub(crate) fn set_mock_block_limit(limit: Option<usize>) {
    MOCK_BLOCK_LIMIT.with(|l| l.set(limit));
}

#[cfg(test)]
pub(crate) fn alloc_phys_block() -> Result<u64> {
    use alloc::alloc::{Layout, alloc_zeroed};
    let blocked = MOCK_BLOCK_LIMIT.with(|l| l.get().is_some_and(|cap| blocks_outstanding() >= cap));
    if blocked {
        return Err("block alloc failed");
    }
    let layout = Layout::from_size_align(port::mem::PAGE_SIZE_2M, port::mem::PAGE_SIZE_2M).unwrap();
    // SAFETY: the layout is valid and nonzero-sized (2 MiB aligned).
    let p = unsafe { alloc_zeroed(layout) } as u64;
    if p == 0 {
        return Err("block alloc failed");
    }
    BLOCKS_OUT.with(|out| out.set(out.get() + 1));
    Ok(p)
}

#[cfg(test)]
pub(crate) fn free_phys_block(base: u64) {
    use alloc::alloc::{Layout, dealloc};
    let layout = Layout::from_size_align(port::mem::PAGE_SIZE_2M, port::mem::PAGE_SIZE_2M).unwrap();
    // SAFETY: base was produced by alloc_phys_block with this layout.
    unsafe { dealloc(base as *mut u8, layout) };
    BLOCKS_OUT.with(|out| out.set(out.get() - 1));
}

#[cfg(test)]
pub(crate) fn demote_phys_block(base: u64) {
    DEMOTED_BLOCKS.with(|d| d.borrow_mut().push((base, port::palloc::FRAMES_PER_BLOCK)));
}

// ---------------------------------------------------------------------------
// The per-process PML4 walk (the aarch64 vm::map_to re-key): map/unmap
// 4 KiB leaves in a proc's OWN table, allocating intermediate pages on
// the way down.  The kernel half (slots 256..=511) is never walked —
// those entries are shared at construction.
// ---------------------------------------------------------------------------

/// Power-of-two page round-up — `usize::next_multiple_of` lowers
/// through u128 arithmetic (`__multi3`, soft-float here); the page
/// size is a power of two, so the mask form is exact.
fn round_up_page(x: usize) -> usize {
    (x + PAGE_SIZE_4K - 1) & !(PAGE_SIZE_4K - 1)
}

/// Read one entry of the page table at `table_pa`.
pub(crate) fn table_entry(table_pa: u64, idx: usize) -> u64 {
    // SAFETY: table_pa names a page this module allocated (the seam)
    // and 0-initialized; idx < 512 by the callers' masks.
    unsafe { phys_ptr_mut(table_pa).cast::<u64>().add(idx).read() }
}

/// Write one entry of the page table at `table_pa`.
pub(crate) fn set_table_entry(table_pa: u64, idx: usize, val: u64) {
    // SAFETY: table_entry's contract; the write lands inside the page.
    unsafe { phys_ptr_mut(table_pa).cast::<u64>().add(idx).write(val) };
}

/// Invalidate one VA's translation (needed only when a PRESENT entry
/// is replaced or cleared in the ACTIVE table; harmless otherwise).
#[cfg(not(test))]
pub(crate) fn invlpg(va: usize) {
    // SAFETY: invlpg is a pure TLB-management instruction on the
    // caller-named VA.
    unsafe { core::arch::asm!("invlpg ({0})", in(reg) va, options(att_syntax, nostack, preserves_flags)) };
}

#[cfg(test)]
thread_local! {
    static LAST_INVLPG: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn invlpg(va: usize) {
    LAST_INVLPG.with(|slot| slot.set(Some(va)));
}

#[cfg(test)]
pub(crate) fn take_last_invlpg() -> Option<usize> {
    LAST_INVLPG.with(|slot| slot.replace(None))
}

/// Map the 4 KiB page `pa` at `va` in the table rooted at `pml4_pa`
/// with leaf flags `leaf` (PTE_USER_*).  Allocates missing
/// intermediate tables (user-half: P|RW|US so user leaves are
/// reachable); returns the pages the walk CREATED (intermediates the
/// CALLER must record for the owning proc's exit free — a walk failure
/// frees them itself, leaving no leaks).  A present-leaf replacement
/// invalidates the VA.  Refuses to descend through a 2 MiB `PTE_PS`
/// leaf (caller must demote first).
pub(crate) fn pml4_map_user(
    pml4_pa: u64,
    va: usize,
    pa: u64,
    leaf: u64,
) -> Result<[Option<u64>; 3]> {
    if va >= (USER_PML4_SLOTS << 39) {
        return Err("pml4_map_user: VA outside canonical user half");
    }
    let mut created: [Option<u64>; 3] = [None, None, None];
    let mut parents: [u64; 3] = [0; 3];
    let inter = PTE_P | PTE_RW | PTE_US;
    let mut table_pa = pml4_pa;
    for level in 0..3 {
        parents[level] = table_pa;
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let next = {
            let e = table_entry(table_pa, idx);
            if e & PTE_P != 0 {
                if level == 2 && (e & PTE_PS != 0) {
                    for l in (0..level).rev() {
                        if let Some(child) = created[l] {
                            let pidx = (va >> (39 - 9 * l)) & 0x1ff;
                            set_table_entry(parents[l], pidx, 0);
                            free_phys_page(child);
                        }
                    }
                    return Err("pml4_map_user: 2 MiB leaf present at VA");
                }
                e & 0x000f_ffff_ffff_f000
            } else {
                let np = match alloc_phys_page() {
                    Ok(np) => np,
                    Err(msg) => {
                        for l in (0..level).rev() {
                            if let Some(child) = created[l] {
                                let pidx = (va >> (39 - 9 * l)) & 0x1ff;
                                set_table_entry(parents[l], pidx, 0);
                                free_phys_page(child);
                            }
                        }
                        return Err(msg);
                    }
                };
                created[level] = Some(np);
                set_table_entry(table_pa, idx, np | inter);
                np
            }
        };
        table_pa = next;
    }
    let idx = (va >> 12) & 0x1ff;
    let was_present = table_entry(table_pa, idx) & PTE_P != 0;
    set_table_entry(table_pa, idx, (pa & 0x000f_ffff_ffff_f000) | leaf);
    if was_present {
        invlpg(va);
    }
    Ok(created)
}

/// Map the 2 MiB-aligned block `pa` at 2 MiB-aligned `va` in `pml4_pa` with
/// leaf flags `leaf` (`PTE_PS` is added here).  Returns `(created, replaced_pt)`
/// where `created` holds any newly allocated PDPT/PD tables and `replaced_pt`
/// holds the physical address of an existing PT page that was replaced at the
/// PD slot (the caller removes it from `mapping_tables` and frees it once no
/// CPU can walk it).
pub(crate) fn pml4_map_user_2m(
    pml4_pa: u64,
    va: usize,
    pa: u64,
    leaf: u64,
) -> Result<([Option<u64>; 2], Option<u64>)> {
    if va >= (USER_PML4_SLOTS << 39) {
        return Err("pml4_map_user_2m: VA outside canonical user half");
    }
    if va & PAGE_MASK_2M != 0 || pa & (PAGE_MASK_2M as u64) != 0 {
        return Err("pml4_map_user_2m: unaligned VA or PA");
    }
    let mut created: [Option<u64>; 2] = [None, None];
    let mut parents: [u64; 2] = [0; 2];
    let inter = PTE_P | PTE_RW | PTE_US;
    let mut table_pa = pml4_pa;
    for level in 0..2 {
        parents[level] = table_pa;
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let next = {
            let e = table_entry(table_pa, idx);
            if e & PTE_P != 0 {
                e & 0x000f_ffff_ffff_f000
            } else {
                let np = match alloc_phys_page() {
                    Ok(np) => np,
                    Err(msg) => {
                        for l in (0..level).rev() {
                            if let Some(child) = created[l] {
                                let pidx = (va >> (39 - 9 * l)) & 0x1ff;
                                set_table_entry(parents[l], pidx, 0);
                                free_phys_page(child);
                            }
                        }
                        return Err(msg);
                    }
                };
                created[level] = Some(np);
                set_table_entry(table_pa, idx, np | inter);
                np
            }
        };
        table_pa = next;
    }
    let pd_idx = (va >> 21) & 0x1ff;
    let old = table_entry(table_pa, pd_idx);
    let replaced_pt = if old & PTE_P != 0 && old & PTE_PS == 0 {
        Some(old & PTE_FRAME)
    } else {
        None
    };
    let entry = (pa & PTE_2M_ADDR_MASK) | PTE_PS | leaf;
    // SAFETY: `table_pa` is a live PD page and `pd_idx < 512`.
    unsafe {
        let slot = phys_ptr_mut(table_pa).cast::<AtomicU64>().add(pd_idx);
        (*slot).store(entry, Ordering::Release);
    }
    if old & PTE_P != 0 {
        invlpg(va);
    }
    Ok((created, replaced_pt))
}

/// The PML4 slots of the user half (the canonical low half, VAs below
/// 0x0000_8000_0000_0000).  Every table under them was created by
/// pml4_map_user / pml4_map_user_2m and recorded in the owning proc's
/// mapping_tables.
const USER_PML4_SLOTS: usize = 256;

/// Clear every user-half entry of the root at `pml4_pa` (the
/// kernel-half slots stay: the exit tail still runs on them), then
/// flush what may still name the tables below.  The per-leaf invlpg's
/// came first, and a walk after them can re-cache an upper-level entry
/// in the paging-structure caches; a CR3 reload drops every non-global
/// translation, and user mappings are never global.  Only the ACTIVE
/// root can hold such entries (no PCIDs: every CR3 switch flushes).
pub(crate) fn unlink_user_half(pml4_pa: u64) {
    for idx in 0..USER_PML4_SLOTS {
        set_table_entry(pml4_pa, idx, 0);
    }
    let cr3 = read_cr3();
    if cr3 & 0x000f_ffff_ffff_f000 == pml4_pa {
        switch_cr3(cr3);
    }
}

/// Clear the 4 KiB leaf at `va` (if present).  Never clears a 2 MiB `PTE_PS`
/// leaf (use [`pml4_unmap_user_2m`] for whole-block unmap).  Returns true when
/// a 4 KiB mapping existed.
pub(crate) fn pml4_unmap_user(pml4_pa: u64, va: usize) -> bool {
    let mut table_pa = pml4_pa;
    for level in 0..3 {
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return false;
        }
        if level == 2 && (e & PTE_PS != 0) {
            return false;
        }
        table_pa = e & 0x000f_ffff_ffff_f000;
    }
    let idx = (va >> 12) & 0x1ff;
    let e = table_entry(table_pa, idx);
    if e & PTE_P == 0 {
        return false;
    }
    set_table_entry(table_pa, idx, 0);
    invlpg(va);
    true
}

/// Clear the 2 MiB `PTE_PS` leaf at 2 MiB-aligned `va`.  Returns true when a
/// 2 MiB leaf was present and cleared.
pub(crate) fn pml4_unmap_user_2m(pml4_pa: u64, va: usize) -> bool {
    if va & PAGE_MASK_2M != 0 {
        return false;
    }
    let mut table_pa = pml4_pa;
    for level in 0..2 {
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return false;
        }
        table_pa = e & PTE_FRAME;
    }
    let pd_idx = (va >> 21) & 0x1ff;
    let e = table_entry(table_pa, pd_idx);
    if e & PTE_P == 0 || e & PTE_PS == 0 {
        return false;
    }
    set_table_entry(table_pa, pd_idx, 0);
    invlpg(va);
    true
}

/// The 8-byte leaf entry slot and mapped page size (`4 KiB` or `2 MiB`) for
/// `va`, or `None` when an upper level is absent.  If the PD entry has
/// `PTE_PS` set, returns that PD entry slot and `PAGE_SIZE_2M` for any VA
/// inside the 2 MiB window.
pub(crate) fn pml4_leaf_slot_with_size(pml4_pa: u64, va: usize) -> Option<(*mut u64, usize)> {
    let mut table_pa = pml4_pa;
    for level in 0..3 {
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return None;
        }
        if level == 2 && (e & PTE_PS != 0) {
            // SAFETY: `table_pa` is a live PD page and `idx < 512`.
            let slot = unsafe { phys_ptr_mut(table_pa).cast::<u64>().add(idx) };
            return Some((slot, port::mem::PAGE_SIZE_2M));
        }
        table_pa = e & 0x000f_ffff_ffff_f000;
    }
    let idx = (va >> 12) & 0x1ff;
    // SAFETY: `table_pa` names a page-allocated page table (the pml4 walk
    // allocated every level) and `idx < 512`; the returned slot is the
    // 8-byte-aligned leaf entry inside that page.
    Some((unsafe { phys_ptr_mut(table_pa).cast::<u64>().add(idx) }, PAGE_SIZE_4K))
}

/// The 8-byte leaf PTE slot for `va`, or `None` when a level is absent.  For a
/// VA inside a 2 MiB promoted window this returns the PD block slot; 4 KiB
/// [`pte_swap_zero`] refuses to clear a `PTE_PS` slot.
pub(crate) fn pml4_leaf_slot(pml4_pa: u64, va: usize) -> Option<*mut u64> {
    pml4_leaf_slot_with_size(pml4_pa, va).map(|(slot, _)| slot)
}

/// The 8-byte Page Directory (level 2) slot for 2 MiB-aligned `va_win`,
/// returning `Some` even when the PD entry itself is currently zero (e.g.,
/// after Pass A cleared a 2 MiB `PTE_PS` leaf so cancel/restore can write it
/// back without allocating).
pub(crate) fn pml4_pd_slot(pml4_pa: u64, va_win: usize) -> Option<*mut u64> {
    let mut table_pa = pml4_pa;
    for level in 0..2 {
        let shift = 39 - 9 * level;
        let idx = (va_win >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return None;
        }
        table_pa = e & PTE_FRAME;
    }
    let pd_idx = (va_win >> 21) & 0x1ff;
    // SAFETY: `table_pa` is a live PD page and `pd_idx < 512`.
    Some(unsafe { phys_ptr_mut(table_pa).cast::<u64>().add(pd_idx) })
}

/// Demote the 2 MiB `PTE_PS` leaf at 2 MiB-aligned `va` in place using a
/// caller-supplied zeroed PT page `pt_pa`.  Populates all 512 4 KiB PTEs to
/// the block's frames with identical permissions before atomically replacing
/// the PD entry, then issues `invlpg(va)`.
pub(crate) fn pml4_demote_user_2m_with_table(
    pml4_pa: u64,
    va: usize,
    pt_pa: u64,
) -> Result<()> {
    if va & PAGE_MASK_2M != 0 {
        return Err("demote: unaligned VA");
    }
    let mut table_pa = pml4_pa;
    for level in 0..2 {
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return Err("demote: missing upper table");
        }
        table_pa = e & PTE_FRAME;
    }
    let pd_idx = (va >> 21) & 0x1ff;
    let old = table_entry(table_pa, pd_idx);
    if old & PTE_P == 0 || old & PTE_PS == 0 {
        return Err("demote: PD entry is not a 2 MiB leaf");
    }
    let base_pa = old & PTE_2M_ADDR_MASK;
    let leaf_flags = old & (PTE_P | PTE_RW | PTE_US | PTE_A | PTE_D | PTE_NX);
    for i in 0..512usize {
        let frame_pa = base_pa + (i as u64) * PAGE_SIZE_4K as u64;
        set_table_entry(pt_pa, i, (frame_pa & PTE_FRAME) | leaf_flags);
    }
    let new_pde = (pt_pa & PTE_FRAME) | PTE_P | PTE_RW | PTE_US;
    // SAFETY: `table_pa` is a live PD page and `pd_idx < 512`; Release store
    // orders all 512 PTE writes above before any CPU can walk `pt_pa`.
    unsafe {
        let slot = phys_ptr_mut(table_pa).cast::<AtomicU64>().add(pd_idx);
        (*slot).store(new_pde, Ordering::Release);
    }
    invlpg(va);
    Ok(())
}

/// Allocate one PT page and demote the 2 MiB leaf at `va` in place.  Returns
/// the new PT page's physical address so the caller records it in
/// `mapping_tables`; on OOM leaves the 2 MiB leaf untouched.
pub(crate) fn pml4_demote_user_2m(pml4_pa: u64, va: usize) -> Result<u64> {
    let pt_pa = alloc_phys_page()?;
    if let Err(err) = pml4_demote_user_2m_with_table(pml4_pa, va, pt_pa) {
        free_phys_page(pt_pa);
        return Err(err);
    }
    Ok(pt_pa)
}

/// The PD page, its slot's index and the page of the 4 KiB table covering
/// `va`, when that table exists and its 512 entries are all zero.  A 2 MiB
/// leaf in the PD slot is no table and answers `None`.
fn empty_pt(pml4_pa: u64, va: usize) -> Option<(u64, usize, u64)> {
    let mut table_pa = pml4_pa;
    for level in 0..2 {
        let shift = 39 - 9 * level;
        let idx = (va >> shift) & 0x1ff;
        let e = table_entry(table_pa, idx);
        if e & PTE_P == 0 {
            return None;
        }
        table_pa = e & PTE_FRAME;
    }
    let pd_idx = (va >> 21) & 0x1ff;
    let e = table_entry(table_pa, pd_idx);
    if e & PTE_P == 0 || e & PTE_PS != 0 {
        return None;
    }
    let pt_pa = e & PTE_FRAME;
    for i in 0..512 {
        if table_entry(pt_pa, i) != 0 {
            return None;
        }
    }
    Some((table_pa, pd_idx, pt_pa))
}

/// Whether the 4 KiB table covering `va` exists and is empty: the first look
/// a release path takes with no lock, before it takes `PROC_TABLE` for
/// [`pml4_reclaim_empty_pt`].  Only the owning CPU clears its own leaves
/// outside that lock, so a `false` here is final for the caller's purposes.
pub(crate) fn pml4_pt_is_empty(pml4_pa: u64, va: usize) -> bool {
    empty_pt(pml4_pa, va).is_some()
}

/// If the PD entry covering `va` points to a 4 KiB PT page whose 512 entries
/// are all zero, unlink it from the PD, invalidate, and return its physical
/// address for the caller to drop from `mapping_tables` and free.
pub(crate) fn pml4_reclaim_empty_pt(pml4_pa: u64, va: usize) -> Option<u64> {
    let (table_pa, pd_idx, pt_pa) = empty_pt(pml4_pa, va)?;
    set_table_entry(table_pa, pd_idx, 0);
    invlpg(va & !PAGE_MASK_2M);
    Some(pt_pa)
}

/// Clear a 4 KiB leaf PTE at `slot` atomically and return the old entry
/// (MEM-15, T-05-34).  Refuses to clear a 2 MiB `PTE_PS` entry (returns 0
/// without mutating the slot) so no 4 KiB path can clear a whole 2 MiB block.
pub(crate) fn pte_swap_zero(slot: *mut u64) -> u64 {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table;
    // AtomicU64's representation is the PTE word and the table is only
    // edited under PROC_TABLE (this path) or by the owning CPU.
    let atom = unsafe { &*(slot as *const AtomicU64) };
    let mut cur = atom.load(Ordering::Acquire);
    loop {
        if cur == 0 || (cur & PTE_PS) != 0 {
            return 0;
        }
        match atom.compare_exchange_weak(cur, 0, Ordering::AcqRel, Ordering::Acquire) {
            Ok(old) => return old,
            Err(next) => cur = next,
        }
    }
}

/// Clear a 2 MiB `PTE_PS` block entry at `slot` atomically and return the old
/// entry (whole-block Pass A / promotion / whole-window unmap).  Refuses a
/// non-`PTE_PS` entry (returns 0 without mutating the slot).
pub(crate) fn pte_swap_zero_block(slot: *mut u64) -> u64 {
    // SAFETY: `slot` is an 8-byte-aligned PD entry in a live page table.
    let atom = unsafe { &*(slot as *const AtomicU64) };
    let mut cur = atom.load(Ordering::Acquire);
    loop {
        if cur == 0 || (cur & PTE_PS) == 0 {
            return 0;
        }
        match atom.compare_exchange_weak(cur, 0, Ordering::AcqRel, Ordering::Acquire) {
            Ok(old) => return old,
            Err(next) => cur = next,
        }
    }
}

/// The frame a present leaf entry maps at `va`: `size` is the leaf's
/// (`PAGE_SIZE_4K`, or `PAGE_SIZE_2M` with `PTE_PS` set and the offset inside
/// the window added back).
pub(crate) fn leaf_maps(entry: u64, size: usize, va: usize) -> Option<u64> {
    if entry & PTE_P == 0 {
        return None;
    }
    if size == port::mem::PAGE_SIZE_2M {
        (entry & PTE_PS != 0).then(|| (entry & PTE_2M_ADDR_MASK) + (va & PAGE_MASK_2M) as u64)
    } else {
        Some(entry & PTE_FRAME)
    }
}

/// Take `slot`'s 4 KiB leaf for the pager ([`PTE_RETIRING`]): mark it if it
/// is present and maps `pa`, and return the entry as it stood.  A leaf that
/// is absent, a 2 MiB one, or maps another frame is not taken (`None`).
pub(crate) fn pte_retire(slot: *mut u64, pa: u64) -> Option<u64> {
    pte_retire_with(slot, PTE_FRAME, pa)
}

/// [`pte_retire`] for a 2 MiB `PTE_PS` entry.
pub(crate) fn pte_retire_block(slot: *mut u64, pa: u64) -> Option<u64> {
    pte_retire_with(slot, PTE_2M_ADDR_MASK, pa)
}

fn pte_retire_with(slot: *mut u64, frame_mask: u64, pa: u64) -> Option<u64> {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table;
    // AtomicU64's representation is the PTE word.
    let atom = unsafe { &*(slot as *const AtomicU64) };
    let mut cur = atom.load(Ordering::SeqCst);
    loop {
        if cur & PTE_P == 0 || (frame_mask == PTE_FRAME && cur & PTE_PS != 0) || cur & frame_mask != pa {
            return None;
        }
        match atom.compare_exchange_weak(cur, cur | PTE_RETIRING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(old) => return Some(old),
            Err(next) => cur = next,
        }
    }
}

/// Clear a leaf the pager marked ([`pte_retire`]) and return the entry as it
/// stood before the mark — what a restore gives back.  A leaf without the
/// mark is not this taker's and is left alone.
pub(crate) fn pte_clear_retiring(slot: *mut u64) -> Option<u64> {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table.
    let atom = unsafe { &*(slot as *const AtomicU64) };
    let mut cur = atom.load(Ordering::SeqCst);
    loop {
        if cur & PTE_RETIRING == 0 {
            return None;
        }
        match atom.compare_exchange_weak(cur, 0, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(old) => return Some(old & !PTE_RETIRING),
            Err(next) => cur = next,
        }
    }
}

/// Give a marked leaf back: the mark off, the leaf as it was ([`pte_retire`]
/// without the clear).
pub(crate) fn pte_unretire(slot: *mut u64) {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table.
    let atom = unsafe { &*(slot as *const AtomicU64) };
    let mut cur = atom.load(Ordering::SeqCst);
    while cur & PTE_RETIRING != 0 {
        match atom.compare_exchange_weak(cur, cur & !PTE_RETIRING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return,
            Err(next) => cur = next,
        }
    }
}
pub(crate) fn pte_restore(slot: *mut u64, old: u64) {
    // SAFETY: pte_swap_zero's contract; the restore publishes the exact
    // entry the hardware had before the swap.
    unsafe { (&*(slot as *const AtomicU64)).store(old, Ordering::Release) };
}

/// Load a leaf PTE atomically under `PROC_TABLE` — and once outside it: a
/// pin's confirmation reads the leaf it pinned through this, past its pin,
/// so the load is `SeqCst` (a plain load on x86_64 at every ordering).
pub(crate) fn pte_load(slot: *mut u64) -> u64 {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table.
    unsafe { (&*(slot as *const AtomicU64)).load(Ordering::SeqCst) }
}

/// Test and atomically clear `PTE_A` (hardware Accessed bit) on `slot`
/// (plan 17-02 second-chance clock selection).  Returns `true` if `PTE_A` was set.
pub(crate) fn pte_test_and_clear_accessed(slot: *mut u64) -> bool {
    // SAFETY: `slot` is an 8-byte-aligned leaf entry in a live page table;
    // edited under PROC_TABLE.
    let old = unsafe { (&*(slot as *const AtomicU64)).fetch_and(!PTE_A, Ordering::AcqRel) };
    old & PTE_A != 0
}

/// Reclaim holds PageCache (20) while this callback takes ProcTable (50).
/// Every reverse mapping must match a published log record for this frame. A
/// missing record can mean installation or teardown is in progress, so skip
/// the victim rather than guessing the mapping is gone.
///
/// Inspect the dirty bit from the atomic leaf clear. A racing hardware store
/// requires restoring the mapping, not freeing the frame. Shoot down stale
/// translations before recycling a dropped frame.
pub(crate) fn evict_user_frame(candidate: &EvictionCandidate) -> EvictOutcome {
    let page = candidate.pa.addr();
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);

    let live = |entry: &RmapEntry| {
        table
            .procs
            .get(usize::from(entry.proc_slot))
            .and_then(|slot| slot.as_ref())
            .is_some_and(|proc| proc.mapping_log.get(entry.page_va).is_some_and(|rec| rec.phys as u64 == page))
    };
    if !rmap_entries_live(&candidate.rmaps, live) {
        return EvictOutcome::Skipped;
    }
    // A process blocked waiting for a frame keeps a page it has accessed:
    // it runs that page first when the frame comes (the pager's second
    // chance, `swap_arch::second_chance_keeps`, for the clean sweep).
    let keeps = |entry: &RmapEntry| {
        table
            .procs
            .get(usize::from(entry.proc_slot))
            .and_then(|slot| slot.as_ref())
            .is_some_and(|proc| {
                proc.waiting_for_frame()
                    && pml4_leaf_slot(proc.pml4_pa, entry.page_va)
                        .is_some_and(|slot| pte_load(slot) & PTE_A != 0)
            })
    };
    if candidate.rmaps.iter().any(keeps) {
        return EvictOutcome::Skipped;
    }
    // A private untouched-data frame has exactly one owner; a shared RFMEM
    // page is marked dirty when it is shared and is never a candidate.  More
    // owners than that is not a frame this path may clear (the remote flush
    // reaches one address).
    if candidate.kind == PageKind::UntouchedData && candidate.rmaps.len() != 1 {
        return EvictOutcome::Skipped;
    }

    // Phase 0: every leaf is marked — left present — before one more look at
    // the pins (`swap_arch::take_leaves` has the protocol).  A pin taken
    // since the sweep's first look holds the page: the marks come off and
    // the frame stays cached.  The sweep's first look at the pins came before
    // this function; the pin reads its leaf past its count, so whichever of
    // the two reads came second sees the other.
    crate::swap_arch::take_hook(page);
    for entry in &candidate.rmaps {
        let Some(proc) = table.procs.get(usize::from(entry.proc_slot)).and_then(|slot| slot.as_ref()) else {
            continue;
        };
        if let Some(slot) = pml4_leaf_slot(proc.pml4_pa, entry.page_va) {
            pte_retire(slot, page);
        }
    }
    if crate::swap_arch::pinned_after_mark(page, false) {
        for entry in &candidate.rmaps {
            let Some(proc) = table.procs.get(usize::from(entry.proc_slot)).and_then(|slot| slot.as_ref()) else {
                continue;
            };
            if let Some(slot) = pml4_leaf_slot(proc.pml4_pa, entry.page_va) {
                pte_unretire(slot);
            }
        }
        return EvictOutcome::Skipped;
    }
    // Phase 1: clear every marked leaf, collecting the old entries so a
    // dirty abort can restore them all.  `(slot, old, va, table index)`.
    // A leaf that was not marked — absent, or mapping another frame — is
    // cleared by no hand here and over nothing: the loop only puts back
    // what it took.
    let mut cleared: Vec<(*mut u64, u64, usize, usize)> = Vec::new();
    let mut unmarked = false;
    for entry in &candidate.rmaps {
        let Some(proc) = table.procs.get(usize::from(entry.proc_slot)).and_then(|slot| slot.as_ref()) else {
            unmarked = true;
            continue;
        };
        let Some(slot) = pml4_leaf_slot(proc.pml4_pa, entry.page_va) else {
            unmarked = true;
            continue;
        };
        match pte_clear_retiring(slot) {
            Some(old) => cleared.push((slot, old, entry.page_va, usize::from(entry.proc_slot))),
            None => unmarked = true,
        }
    }
    // Every record is published after its leaf, so a live record without a
    // leaf that maps this frame is not a state to evict from: put back what
    // was cleared and leave the frame cached.
    if unmarked {
        for &(slot, old, _, _) in &cleared {
            pte_restore(slot, old);
        }
        return EvictOutcome::Skipped;
    }
    if cleared.iter().any(|&(_, old, _, _)| old & PTE_D != 0) {
        for &(slot, old, _, _) in &cleared {
            pte_restore(slot, old);
        }
        return EvictOutcome::DirtyRestored;
    }

    // Phase 2: no CPU could have dirtied the frame — drop the mapping
    // records and invalidate this CPU's TLB for each cleared VA.
    for &(_, _, va, at) in &cleared {
        if let Some(proc) = table.procs.get_mut(at).and_then(|slot| slot.as_mut()) {
            proc.mapping_log.remove(va);
        }
        invlpg(va);
    }
    EvictOutcome::Dropped(cleared.first().map(|&(_, _, va, _)| va))
}

impl Proc {
    /// True while the proc is inside its own wait for a frame
    /// ([`Proc::frame_wait`]): the pager's second chance and the clean
    /// sweep keep its accessed pages meanwhile.
    pub fn waiting_for_frame(&self) -> bool {
        self.frame_wait.load(Ordering::Relaxed) != 0
    }
}

/// Reclaim unpinned, re-readable pages. The cache can return an unmapped
/// frame without calling the arch evictor; free that frame too. Mapped
/// victims require a shootdown before reuse.
pub(crate) fn evict_re_readable_pages(target: usize) -> usize {
    port::palloc::record_evict_call();
    let Some(cache) = crate::pagealloc::page_cache() else { return 0 };
    let victims = cache.reclaim(crate::pagealloc::is_pinned, evict_user_frame, target);
    let freed = victims.len();
    for (candidate, va) in victims {
        // A frame nobody mapped (`rmaps` empty) never reached
        // `evict_user_frame`: no leaf was cleared, so no translation needs
        // flushing.  Text is RO and never dirty; data passes the cleared VA
        // so the remote flush targets it.  Text flushes everything.
        if !candidate.rmaps.is_empty() {
            let target_va = match candidate.kind {
                PageKind::SharedText => None,
                PageKind::UntouchedData => va,
            };
            port::smp::request_shootdown(target_va);
        }
        match crate::pagealloc::deallocate_physpage(candidate.pa) {
            Ok(()) => port::palloc::record_evict_reclaimed(),
            Err(_) => port::palloc::record_evict_free_failure(),
        }
    }
    freed
}

/// Copy the boot PML4's kernel half — every entry from slot
/// [`USER_PML4_SLOTS`] up: the direct map of RAM (slots 256..=509,
/// directmap.rs), 510 the KCPUZERO Mach window the gs-relative entry
/// asm needs under EVERY table, 511 KZERO — into a new per-process
/// PML4 at `pml4_pa`.  Read from the linked boot table itself (l.S's
/// bootpml4), never restated: whatever the kernel maps at boot is live
/// under every CR3.
#[cfg(not(test))]
fn copy_kernel_half(pml4_pa: u64) {
    unsafe extern "C" {
        static bootpml4: u8;
    }
    let base = ptr::addr_of!(bootpml4) as *const u64;
    // SAFETY: the boot PML4 is linked, mapped (its own entry 511 maps
    // it — KZERO covers the whole image) and read-only to us; the
    // kernel half is 256 qwords inside the 512-entry page.
    unsafe {
        for slot in USER_PML4_SLOTS..512 {
            let entry = base.add(slot).read();
            if entry != 0 {
                set_table_entry(pml4_pa, slot, entry);
            }
        }
    }
}

/// The boot PML4's PHYSICAL address (l.S's `bootpml4` link symbol, VA −
/// KZERO) — the AP trampoline's CR3: the boot tables
/// identity-map the first 4 GiB, so the SIPI trampoline keeps executing
/// at PA == VA through the mode switches.  NEVER the current CR3 at the
/// call site (a proc's table carries no identity map).
#[cfg(not(test))]
pub(crate) fn boot_pml4_pa() -> u64 {
    unsafe extern "C" {
        static bootpml4: u8;
    }
    // SAFETY: kernel.ld links the symbol inside the image (KZERO-based
    // VA); only its ADDRESS is read (the link-sym class, kmem.rs's
    // convention), never its contents.
    ptr::addr_of!(bootpml4) as u64 - KZERO
}

/// Leave the current proc's page table before the swtch into the
/// scheduler context: the scheduler (the Mach stack, the proc table, the
/// run queues, the reaper, the idle loop) runs on the boot table and on
/// nothing else.  A proc's table is in CR3 only while that proc is
/// current — from pick_next's install to this call.
///
/// A sibling may steal a preempted process and eventually free its PML4.
/// Leaving that table in CR3 while idle risks losing even the kernel mappings
/// when the allocator zeroes it, turning the next TLB miss into a triple
/// fault.
#[cfg(not(test))]
fn leave_proc_table() {
    let boot = boot_pml4_pa();
    if read_cr3() != boot {
        switch_cr3(boot);
    }
}

/// The host-test stand-in: no page tables on the host.
#[cfg(test)]
fn leave_proc_table() {}

/// The active CR3 (the current table's physical root).
#[cfg(not(test))]
pub(crate) fn read_cr3() -> u64 {
    let v: u64;
    // SAFETY: a pure control-register read.
    unsafe {
        core::arch::asm!("mov %cr3, %rax", out("rax") v, options(att_syntax, nostack, preserves_flags))
    };
    v
}

/// Switch the active address space (the aarch64 vm::switch re-key).
/// Loading CR3 flushes every non-global TLB entry (r9 uses no PCIDs), so
/// sampling the shootdown/epoch generation immediately before and acking
/// immediately after closes any pending zero-IPI epoch.
#[cfg(not(test))]
pub(crate) fn switch_cr3(pml4_pa: u64) {
    let seq = port::smp::shootdown_seq_before_flush();
    // SAFETY: a pure control-register write; the caller (the
    // scheduler's locked step) guarantees the table is fully built.
    unsafe {
        core::arch::asm!("mov %rax, %cr3", in("rax") pml4_pa, options(att_syntax, nostack, preserves_flags))
    };
    port::smp::ack_full_flush(seq);
}

#[cfg(test)]
pub(crate) fn read_cr3() -> u64 {
    0
}

#[cfg(test)]
pub(crate) fn switch_cr3(_pml4_pa: u64) {}

/// Re-point the TSS rsp0 (the kstack switch mechanism) — on the CALLING
/// CPU's own Mach (`%gs:0`, SMP-02): each CPU's TSS names its own Mach,
/// so a context switch on CPU 1 re-points CPU 1's rsp0, never CPU 0's.
#[cfg(not(test))]
pub(crate) fn set_tss_rsp0(top: u64) {
    // SAFETY: mach_ptr() names the calling CPU's live Mach (dat.rs's
    // %gs:0 contract); tss.rsp0 is written only by the owning CPU's
    // scheduler/boot context (the locked-step discipline), so the &mut
    // through the per-CPU pointer is exclusive by construction.
    unsafe {
        (&mut *(crate::dat::mach_ptr() as *mut crate::dat::Mach)).tss.set_rsp0_raw(top);
    }
}

#[cfg(test)]
pub(crate) fn set_tss_rsp0(_top: u64) {}

// ---------------------------------------------------------------------------
// RFMEM shared-page refcounts (the donor dupseg `sameseg` accounting,
// verbatim from the aarch64 port — pure registry logic, no arch
// touchpoints).
// ---------------------------------------------------------------------------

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
/// true = deallocate the page; false = siblings still map it.
pub(crate) fn release_user_page(pa: u64) -> bool {
    let node = LockNode::new();
    SHARED_PAGES.lock(&node).release(pa)
}

/// RFMEM groups share Data/Bss and move their break together. Fork
/// establishes the group, `rfmem_brk_set` maps growth into each member, and
/// exec or exit removes a member. RFSTACK separately controls stack sharing;
/// Tos remains private. The registry uses VmShared (30).
static RFMEM_FAMILIES: IrqSpinLock<Vec<(u64, u64)>> =
    IrqSpinLock::new("rfmemfam", LockRank::VmShared, Vec::new());

/// The family-id allocator (fresh id per first RFMEM fork in a family).
static NEXT_RFMEM_FAMILY: AtomicU64 = AtomicU64::new(1);

/// Join the caller's family (or found one when the parent forks its
/// first RFMEM child).  Runs ONLY after a successful rfork_copy.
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

/// Dissolve the proc's membership (exec/exit via free_user_mappings).
/// Returns whether the proc was in a family: the caller then waits out
/// the arms in flight (`rfmem_wait_arms`) before it touches the address
/// space the family shares.
pub(crate) fn rfmem_leave(proc: &mut Proc) -> bool {
    let Some(family) = proc.rfmem_family.take() else { return false };
    let node = LockNode::new();
    let mut families = RFMEM_FAMILIES.lock(&node);
    if let Some(pos) = families.iter().position(|&(f, pid)| f == family && pid == proc.pid) {
        families.swap_remove(pos);
    }
    true
}

/// A family arm temporarily borrows raw pointers to member processes. A
/// member must leave the registry and wait for active arms before freeing or
/// replacing its mappings.
///
/// The order that closes it: the arm raises the count BEFORE it reads
/// the family, and a leaving member leaves the family (so no arm started
/// after that holds it) and THEN reads the count.  So every arm that can
/// hold the member has raised the count by the time the member reads
/// it, and has not lowered it: the member waits (`rfmem_wait_arms`)
/// until the arm is done.  An arm never waits on the member — it runs on
/// its own CPU through frame allocations and the table's lock, neither of
/// which the waiting member holds — so the wait ends.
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
/// `rfmem_leave`).  A spin, the way the kernel's locks wait: nothing an
/// arm could wake the member on exists, and the arms are bounded.  The
/// loop services a remote TLB shootdown (port/src/smp.rs, Pitfall 1):
/// it runs with IRQs masked, and an arm's frame allocation runs the
/// evictor, whose shootdown waits for every CPU's ack — a spinner that
/// never acked would hold the arm it is waiting for (a cycle).
pub(crate) fn rfmem_wait_arms() {
    while FAMILY_ARMS.load(Ordering::Acquire) != 0 {
        port::smp::poll_shootdown_if_pending();
        core::hint::spin_loop();
    }
}

/// sys_brk_'s family arm (the donor's shared-segment break move): every
/// member's break moves to `new_end`, and the GROWN range's pages are
/// born shared — one fresh zeroed page per VA mapped into every
/// member's table and refcounted at the member count.
///
/// Check all members under the family arm: a sibling can retain a stack
/// attachment after the caller detaches its own copy. A join must not
/// introduce an overlap between the check and the mappings.
///
/// Failure hygiene: a mid-arm failure (OOM) unmaps everything this call
/// mapped and releases the published refcounts — the family is left
/// exactly as at entry.
pub fn rfmem_brk_set(family: u64, old_end: usize, new_end: usize) -> Result<()> {
    // The arm: its members are this proc's to edit for as long as `arm`
    // lives (FAMILY_ARMS), and no longer.
    let arm = rfmem_family_members(family);
    let members = arm.members();
    if arm.break_meets_a_member_segment(old_end, new_end) {
        return Err("brk: segments overlap");
    }
    let start = round_up_page(old_end);
    let limit = round_up_page(new_end);
    if members.len() < 2 {
        if let Some(&m) = members.first() {
            // A lone survivor keeps its family id. Map growth eagerly and release whole
            // pages on shrink, just like the private arm.
            if limit < start {
                // SAFETY: `m` is kept alive and in place for `arm`'s life (`FAMILY_ARMS`).
                unsafe {
                    (*m).release_pages(limit, start);
                }
            }
            let page = PAGE_SIZE_4K;
            let mut va = start;
            while va < limit {
                let pa = match alloc_phys_page() {
                    Ok(pa) => pa,
                    Err(_) => {
                        if va > start {
                            // SAFETY: `m` is kept alive by `arm` (`FAMILY_ARMS`); unwinds
                            // only `[start, va)` mapped earlier in this loop.
                            unsafe {
                                (*m).release_pages(start, va);
                            }
                        }
                        return Err("brk: out of memory");
                    }
                };
                // SAFETY: `m` is a member of a live arm (FAMILY_ARMS): a
                // member leaves its family before it touches its own
                // mappings and then waits every arm out, so the Proc `m`
                // names is alive and in place for the arm's life.  The
                // freshly-mapped VA was invalid in the member's table
                // before the call, so no CPU's TLB can hold a stale
                // translation for it (a translation for an invalid entry
                // is never installed); a member running on a sibling CPU
                // faults the grown range in on demand or reads the old
                // break — both valid break states.
                unsafe {
                    let p = &mut *m;
                    match pml4_map_user(p.pml4_pa, va, pa, SegKind::Bss.pte()) {
                        Ok(created) => {
                            for c in created.into_iter().flatten() {
                                p.mapping_tables.push(c);
                            }
                        }
                        Err(_) => {
                            free_phys_page(pa);
                            if va > start {
                                p.release_pages(start, va);
                            }
                            return Err("brk: growth page map failed");
                        }
                    }
                    if let Err(msg) = p.mapping_log.insert(MappingRecord::at(va, pa as usize, SegKind::Bss)) {
                        pml4_unmap_user(p.pml4_pa, va);
                        free_phys_page(pa);
                        if va > start {
                            p.release_pages(start, va);
                        }
                        return Err(msg);
                    }
                }
                va += page;
            }
            // SAFETY: as above.
            unsafe {
                if let Some(segs) = (*m).segments.as_mut() {
                    segs.heap.0.end = new_end;
                }
            }
        }
        return Ok(());
    }
    if limit < start {
        // SAFETY: `members[0]` is kept alive in place by `arm` (`FAMILY_ARMS`).
        unsafe {
            crate::swap_arch::drain_proc_span(&*members[0], limit, start);
        }
        let mut to_release: Vec<u64> = Vec::new();
        let mut unmapped_any = false;
        for &m in members {
            // SAFETY: `m` is a member of the live `arm` (`FAMILY_ARMS`) and
            // cannot exit or exec until `arm` drops.
            let p = unsafe { &mut *m };
            let mut va = limit;
            while va < start {
                if let Some(rec) = p.mapping_log.remove(va) {
                    if pml4_unmap_user(p.pml4_pa, va) {
                        unmapped_any = true;
                    }
                    p.reclaim_emptied_table(va);
                    to_release.push(rec.phys as u64);
                }
                va += PAGE_SIZE_4K;
            }
        }
        if unmapped_any {
            port::smp::request_shootdown(None);
        }
        for pa in to_release {
            if release_user_page(pa) {
                free_phys_page(pa);
            }
        }
    }
    let mut done: Vec<(usize, u64)> = Vec::new();
    let mut va = start;
    while va < limit {
        let pa = match alloc_phys_page() {
            Ok(pa) => pa,
            Err(_) => break,
        };
        // (The page is pre-zeroed by the seam.)
        let mut mapped: Vec<*mut Proc> = Vec::new();
        let mut failed = false;
        for &m in members {
            // SAFETY: a member of a live arm (FAMILY_ARMS — the lone
            // member's argument above): alive and in place for the arm's
            // life.  pml4_map_user edits the member's table (ACTIVE for
            // the caller, INACTIVE for its siblings — the kernel-half
            // alias makes both identical operations); the VA was
            // unmapped, so no CPU's TLB can hold a stale translation for
            // it (a translation for an invalid entry is never installed,
            // on any CPU).
            unsafe {
                let p = &mut *m;
                match pml4_map_user(p.pml4_pa, va, pa, SegKind::Bss.pte()) {
                    Ok(created) => {
                        for c in created.into_iter().flatten() {
                            p.mapping_tables.push(c);
                        }
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
                if p.mapping_log.insert(MappingRecord::at(va, pa as usize, SegKind::Bss)).is_err() {
                    // Mapped but unrecorded: undo this member's map;
                    // the unwind below handles the members before it.
                    pml4_unmap_user(p.pml4_pa, va);
                    failed = true;
                    break;
                }
                mapped.push(m);
            }
        }
        if failed {
            // This page never published a refcount: unmap it from the
            // members that took it, shoot down sibling TLBs if any took it,
            // and only then free the page.
            for &m in &mapped {
                // SAFETY: `m` is a member of the live arm (`FAMILY_ARMS`),
                // taken from `mapped`, the list this growth just built.
                unsafe {
                    let p = &mut *m;
                    pml4_unmap_user(p.pml4_pa, va);
                    p.mapping_log.remove(va);
                }
            }
            if !mapped.is_empty() {
                port::smp::request_shootdown(None);
            }
            free_phys_page(pa);
            break;
        }
        share_new_user_page(pa, members.len());
        done.push((va, pa));
        va += PAGE_SIZE_4K;
    }
    let completed_all = va >= limit;
    if !completed_all {
        // Unwind the completed pages: unmap from every member FIRST, flush
        // sibling CPUs' TLBs, and ONLY THEN release/free physical frames.
        for &(done_va, _) in &done {
            for &m in members {
                // SAFETY: `m` is a member of the live arm (`FAMILY_ARMS`).
                unsafe {
                    let p = &mut *m;
                    pml4_unmap_user(p.pml4_pa, done_va);
                    p.mapping_log.remove(done_va);
                }
            }
        }
        if !done.is_empty() {
            port::smp::request_shootdown(None);
        }
        for &(_, done_pa) in &done {
            for _ in members {
                if release_user_page(done_pa) {
                    free_phys_page(done_pa);
                }
            }
        }
        return Err("brk: out of memory");
    }
    // Move every member's break.
    for &m in members {
        // SAFETY: as above.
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
    /// where the members were found; a member with no segments (none
    /// can: a member is an image's) meets nothing.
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
/// then (`rfmem_arm_enter`).  PROC_TABLE-brief.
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
// SEMACQUIRE/SEMRELEASE (37/38) — the semaphore wait registry (verbatim
// from the aarch64 port: the word lives in user memory, the waiters
// are keyed by the word's PHYSICAL address so an RFMEM family contends
// on ONE queue while unrelated procs reusing the same VA never meet).
// ---------------------------------------------------------------------------

/// (word PA, waiter pid) pairs.  SMP-03 (D-22): `IrqSpinLock` at
/// `LockRank::VmShared` (30) — the registry is mutated/read from syscall
/// context on any CPU (the `sem_wake` waker and the `sys_semacquire`
/// waiter can be on different CPUs).
static SEM_WAITERS: IrqSpinLock<Vec<(u64, u64)>> =
    IrqSpinLock::new("sem", LockRank::VmShared, Vec::new());

/// sys_semacquire's contended arm: record the caller as a waiter on the
/// word's PA.  Idempotent — the acquire loop RE-registers before every
/// block (sem_wake consumes registrations as it picks its wakers).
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
/// attempt and `sched`. Otherwise the last release could be lost. A waiter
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

/// A user process.  Raw-pointer fields (`frame`) name memory this proc
/// owns; the address space is its own PML4 (`pml4_pa` — the CR3 value),
/// with the kernel higher half shared by construction.
pub struct Proc {
    pub pid: u64,
    /// This proc's index in `PROC_TABLE`: its page-cache reverse-map slot
    /// (`rmap_slot`).  A slot names one process at a time: it is used
    /// again only after the exit sweep took the last one out
    /// (`free_dead_slot`), with every reverse-map entry of that one
    /// already removed.
    pub table_slot: u16,
    pub name: Vec<u8>,
    pub state: ProcState,
    /// Top of this proc's kernel stack — the KZERO alias of its
    /// arena slot's end (kstack.rs), the same address under every page
    /// table; the TSS rsp0 names it while this proc is current (the one
    /// kernel-stack mechanism both ring-3 entry paths share).
    pub kstack_top: usize,
    /// Physical pages of the contiguous slot, lowest first. The guard PA at index
    /// zero identifies the slot returned by deferred reap.
    pub kstack_pas: [u64; KSTACK_PAGES],
    /// The per-process PML4's physical address — the CR3 value (the
    /// aarch64 `root_table` re-key: per-process user half, kernel
    /// higher half shared).  NEVER the boot PML4.
    pub pml4_pa: u64,
    /// Intermediate table pages the user-half walk allocated in THIS
    /// proc's table (freed at exit alongside the PML4 — the walk
    /// returns them per call, this Vec records them for the free path).
    pub mapping_tables: Vec<u64>,
    /// fd group: the slots live in a SHAREABLE group object behind the
    /// mcslock idiom, so rfork's fd semantics are real per
    /// fork(2)/sysproc.c (RFNEITHER shares the Arc; RFFDG copies
    /// slot-by-slot; RFCFDG starts empty).  fd 0/1/2 are devcons chans,
    /// preopened at construction (Plan 9 convention).
    pub fd_group: Arc<Lock<FdGroup<MAX_FDS>>>,
    /// User mappings, exec/residency-appended — rfork-copy/exit-free
    /// walk this.
    pub mapping_log: MappingLog,
    /// The a.out-derived VA map; None until exec.
    pub segments: Option<Segments>,
    /// paqfs byte source for demand page-in; None until exec.
    pub text_source: Option<ByteSource>,
    /// Exec generation: bumped on every exec, mixed into the
    /// proc-private untouched-data cache key so a new image never aliases
    /// its predecessor's cached frames.
    pub exec_gen: u32,
    /// The stashed Ureg on this proc's kernel stack (the forkret seed
    /// at exec; trap save/restore rides it from then on).  Read by the
    /// CURFRAME record at the resume boundary.
    pub frame: *mut Ureg,
    /// Kernel-context switch state — valid only while
    /// blocked_in_kernel (sched() saved it mid-syscall); the sched
    /// loop swtch'es it back in.
    pub context: swtch::Context,
    /// True while `context` holds a live saved kernel context (the
    /// proc blocked mid-syscall).  The sched loop resumes such procs
    /// via swtch; every other Ready proc resumes via trap_return on
    /// `frame`.
    pub blocked_in_kernel: bool,
    pub syscall_nr: u64,
    pub rendez_wait_tag: Option<u64>,
    /// True for a kernel-only process created via [`kproc_create`] (MEM-20,
    /// D-05/D-16): no user mappings, no fds, no segments, never enters ring 3.
    pub is_kproc: bool,
    /// The user FPU/SSE/AVX state (the 832-byte image in the boot's
    /// selected format — MEM-18, D-20: XSAVE/XSAVEOPT with ymm where
    /// CPUID reports it, the FXSAVE legacy region elsewhere) while the
    /// proc does not own the registers; stale while it does (fpu.rs's
    /// LIVE_OWNER invariant).  Installed at every switch-in
    /// (activate_first, pick_next), parked at every switch-out (sched,
    /// reschedule's park) and by a kernel SIMD section; rfork seeds a
    /// child's from the parent's current state, exec loads the default.
    pub fpsave: crate::fpu::FpState,
    /// The interrupted code's FPU/SSE/AVX state while a note handler
    /// runs (the donor's notify-time fpsave): syscall.rs's
    /// deliver_notes records it (all 832 bytes), NOTED's NCONT/NRSTR put
    /// it back.  Meaningful only while note_ureg != 0.
    pub note_fpsave: crate::fpu::FpState,
    /// The rfork parent, by table slot and pid — EXITS posts its wait
    /// record there.  `None` for the staged init and for the churn
    /// driver's first proc.
    pub parent: Option<ParentRef>,
    /// rfork'd children not yet reaped by AWAIT.  RFNOWAIT children
    /// are excluded: they post no record and are invisible to AWAIT.
    pub children_live: usize,
    /// rfork(RFNOWAIT) child: EXITS posts no wait record.
    pub nowait: bool,
    /// Who waits for this proc's exit through `#p/<pid>/ctl`'s
    /// `waitstop`: the waiter's table slot and pid, kept as a
    /// parent's are.  `None` for none — and taken by the exit that wakes
    /// it.
    pub exit_waiter: Option<ParentRef>,
    pub note_queue: VecDeque<Note>,
    pub notify_handler: Option<u64>,
    /// The saved-Ureg user VA of the most recently delivered note
    /// (donor `up->noteureg`): set by the note-delivery boundary, which
    /// also writes the previous value into the word just below the new
    /// saved Ureg (the donor's chain); NOTED NCONT/NRSTR pop back through
    /// that word, NSAVE keeps it (a later NRSTR returns through it).
    /// 0 = no saved Ureg.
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
    /// The last delivered note's bytes (donor `up->lastnote`) — NOTED's
    /// NDFLT arm exits with this message.
    pub last_note: [u8; ERRMAX],
    pub last_note_len: usize,
    /// Posted child-exit records (one per exited child, consumed by
    /// AWAIT in post order).
    pub wait_records: VecDeque<WaitRecord>,
    pub errstr: [u8; ERRMAX],
    /// The namespace group handle (the mount table; pgrp.rs).
    pub pgrp: Arc<Lock<Pgrp>>,
    /// The environment group handle (devenv.rs).
    pub env_group: Arc<Lock<EnvGroup>>,
    /// The process root and current-directory chans (donor up->slash /
    /// up->dot).  exec_bootstrap sets both before the first ring-3
    /// entry; rfork inherits (value-dup); exec preserves them.
    pub slash: Option<Chan>,
    pub dot: Option<Chan>,
    /// The note-group id — the donor's `noteid`.  A FRESH group id per
    /// construction; rfork(RFPROC) WITHOUT RFNOTEG has the child
    /// INHERIT the parent's group, and non-RFPROC rfork(RFNOTEG)
    /// re-groups the CALLER.
    pub noteid: u64,
    /// True while the proc is parked in a cons read.
    pub cons_waiting: bool,
    /// The lost-wakeup flag (SMP-03, D-22, Pitfall 4): a waker
    /// publishes `true` (Release) INSIDE its PROC_TABLE critical section
    /// (together with the condition mutation and any Blocked→Ready
    /// transition); `sched()` consumes it (`swap(false, AcqRel)`) under
    /// the same lock BEFORE marking Blocked, returning without sleeping
    /// when a wake landed in the register→drop-lock→block window.
    /// Subsystem-owned wait conditions clear it BEFORE registration via
    /// `port::smp::prepare_block()` → `prepare_block_current()`.
    pub wake_pending: AtomicBool,
    /// True while a CPU owns this proc's kernel stack (and, for a proc
    /// parked mid-syscall, its saved kernel context): set by the CPU
    /// that starts the proc (pick_next / activate_first), cleared ONLY
    /// by that CPU's sched-loop release step — which runs on the Mach
    /// scheduler stack, i.e. after the CPU has left the proc's kstack.
    ///
    /// The invariant `pick_next` enforces (05-24, the aarch64 339036f
    /// port): a proc is never started on a CPU while `on_cpu` is set, so
    /// two CPUs can never share one kernel stack.  The pre-port shape
    /// published a preempted proc Ready + enqueued while the preempting
    /// CPU still ran on its kstack (the publish sat between the
    /// PROC_TABLE-locked mark and the park's swtch), so a sibling CPU
    /// could pop the pid and swtch into a context the owning CPU had not
    /// even saved yet — overlapping kernel frames on one kstack, the
    /// class the aarch64 HVF `-smp 2` boot corruption proved live.  The
    /// sched() window (a wake readying a proc whose CPU has not yet
    /// reached its swtch) is covered by the same token.
    pub on_cpu: AtomicBool,
    /// Depth of this process's waits for a free frame. Reclaim gives its accessed
    /// pages a second chance so a faulting thread can make progress instead of
    /// trading its text page for the faulting page. Only the owner updates this
    /// advisory counter.
    pub frame_wait: AtomicUsize,
    /// sys_sleep's wake deadline in TICKS (0 = not sleeping).
    pub sleep_until: u64,
    /// sys_alarm's expiry deadline in TICKS (0 = disarmed).
    pub alarm_at: u64,
    /// The exec-recorded argv — NUL-joined, bounded at ARGV_CAP.
    pub argv: Vec<u8>,
    /// The recorded scheduling priority (devproc ctl's "pri N" — the
    /// honest degradation: nothing READS it but the status report).
    pub pri: u32,
    /// Records a `private` control write; the flag alone enforces no access check.
    pub privatemem: bool,
    /// `rfork(RFNOLEGACY)` (D-10): inherited across rfork, preserved
    /// across exec.  A flagged process may not walk, open, bind or mount
    /// a chan whose `untrusted_wire` is set.
    pub no_legacy: bool,
    /// The rendezvous group handle (port::rendez; 9k's Rgrp).
    pub rgrp: Arc<Lock<RendezGroup>>,
    /// The value a rendezvous peer left for us.
    pub rendval: u64,
    /// The RFMEM family id (None at construction, after exec/exit, and
    /// for every non-RFMEM fork child).
    pub rfmem_family: Option<u64>,
    /// `#p` `dirtylog on` armed hardware PTE dirty tracking.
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
    /// Migration target container: frozen before any thread frame exists,
    /// committed into a runnable process at the end of restore.
    pub is_mig_container: bool,
    /// `freeze_group` asks a sleeping `blocked_in_kernel` thread to leave
    /// `sys_sleep` at the ring-3 return boundary.
    pub freeze_interrupt: AtomicBool,
    /// A console read unwound by a freeze: the syscall restarts at ring 3.
    pub freeze_restart: bool,
    /// Sealed pages staged for lazy `#PF` decryption after migration.
    pub mig_aead_stage: Option<Arc<Lock<crate::proc_mig::AeadStageTable>>>,
    /// Remaining sleep requested when `freeze_interrupt` quiesced `sys_sleep`.
    pub sleep_rem_ms: u64,
    /// An `rfork(RFSTACK)` made this proc's stack-segment
    /// pages one frame in two tables — its child's, or its parent's: the
    /// pager never swaps a `Stack` page of this proc while the flag
    /// stands (the copy a swap frees would be one sharer's mapping of
    /// another's page).  Set on both at the fork, cleared at exec and
    /// never at a child's exit: a page left to one holder is only the
    /// poorer for never being swapped.
    pub(crate) stack_shared: bool,
    /// Private address-space id for swapped private pages (`Stack`, `Tos`,
    /// private `Attached`, and non-RFMEM `Data`/`Bss`; plan 17-02, D-07).
    pub(crate) private_space: Option<port::swapindex::SpaceId>,
    /// Shared address-space id for RFMEM-shared `Data`/`Bss` pages (allocated
    /// on the first `rfork(RFMEM)` and shared across siblings; plan 17-02,
    /// Task 8).
    pub(crate) shared_data_space: Option<port::swapindex::SpaceId>,
    /// The proc's user (donor `up->user`): seeded `glenda` at
    /// construction, fork-copied, served by #c/user through the devcons
    /// hooks, and MUTATED by devcap's capuse success path (the donor's
    /// `kstrdup(&up->user, to)` — 18-02's AUTH-03, the first r9 kernel
    /// uid mutation).  No trailing newline (the readstr serve rule).
    pub user: Vec<u8>,
    /// The donor's `Proc_exitme` after a `kill` ctl: the next note
    /// delivery exits with `sys: killed`, handler or not.
    pub killed: bool,
}

impl Proc {
    fn new(pid: u64, table_slot: u16, name: &str, kstack_top: usize, kstack_pas: [u64; KSTACK_PAGES], pml4_pa: u64) -> Proc {
        let mut proc = Proc {
            pid,
            table_slot,
            name: Vec::new(),
            state: ProcState::Ready,
            kstack_top,
            kstack_pas,
            pml4_pa,
            mapping_tables: Vec::new(),
            fd_group: Arc::new(Lock::new("fdgrp", FdGroup::new())),
            mapping_log: MappingLog::new(),
            segments: None,
            text_source: None,
            exec_gen: 0,
            frame: ptr::null_mut(),
            context: swtch::Context::new(),
            note_queue: VecDeque::with_capacity(NOTE_QUEUE_CAP),
            notify_handler: None,
            note_ureg: 0,
            notified: false,
            note_stack: None,
            last_note: [0; ERRMAX],
            last_note_len: 0,
            blocked_in_kernel: false,
            syscall_nr: 0,
            rendez_wait_tag: None,
            is_kproc: false,
            fpsave: crate::fpu::FpState::DEFAULT,
            note_fpsave: crate::fpu::FpState::DEFAULT,
            parent: None,
            children_live: 0,
            nowait: false,
            exit_waiter: None,
            wake_pending: AtomicBool::new(false),
            on_cpu: AtomicBool::new(false),
            frame_wait: AtomicUsize::new(0),
            wait_records: VecDeque::new(),
            errstr: [0; ERRMAX],
            pgrp: Arc::new(Lock::new("pgrp", Pgrp::new())),
            // Fresh EMPTY env group at construction; the first proc's
            // SEEDED root group is assigned by exec_bootstrap, and
            // rfork derives every later group from its parent.
            env_group: Arc::new(Lock::new("env", EnvGroup::new())),
            slash: None,
            dot: None,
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
            is_mig_container: false,
            freeze_interrupt: AtomicBool::new(false),
            freeze_restart: false,
            mig_aead_stage: None,
            sleep_rem_ms: 0,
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
    /// steps back to a character boundary: a byte cut split the
    /// character that straddled the bound, and `name_str` answered "?"
    /// for the whole name.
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

    /// Record the exec argv (NUL-joined, the donor's `p->args` shape)
    /// for devproc's /proc/N/args.  Truncation rule: args append
    /// NUL-terminated while the result stays <= ARGV_CAP; the first arg
    /// that would overflow ends the record.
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

    /// Preopen: fd 0/1/2 are devcons chans (Plan 9 convention — 0
    /// OREAD, 1/2 OWRITE).  Called at the end of construction.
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
    // op-reference and the slot keeps its chan (fd_op_ref/fd_op_done);
    // fd_take/fd_store are close's pop and the two syscalls that
    // transform a chan in place, fversion and mount.
    // -------------------------------------------------------------------

    /// Take the chan OUT of fd's slot.  None for out-of-range/closed.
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

    /// A REFERENCE clone of the chan at fd (Chan::dup).
    pub fn fd_ref_clone(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).ref_clone(fd)
    }

    /// The transient op-reference pair for the syscalls that operate on
    /// an open fd (pread, pwrite, fstat, fwstat, seek).
    pub fn fd_op_ref(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).op_ref(fd)
    }

    /// The op-ref's return half.
    pub fn fd_op_done(&mut self, fd: u64, c: Chan) {
        let c = {
            let node = LockNode::new();
            self.fd_group.lock(&node).op_finish(fd, c)
        };
        c.release_op_open();
    }

    /// The chan's walked path at fd (sys_fd2path's source).
    pub fn fd_path(&mut self, fd: u64) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.fd_group.lock(&node).get(fd).map(|c| c.path.clone())
    }

    /// Install `c` at the lowest free slot.  On a full table the chan
    /// is close-dispatched HERE and None returns.
    pub fn fd_install_lowest(&mut self, c: Chan) -> Option<u64> {
        let mut c = Some(c);
        let fd = port::fdgrp::install_lowest(&self.fd_group, &mut c);
        if let Some(c) = c {
            port::namec::close_chan(&c);
        }
        fd
    }

    /// sys_dup's onto-arm: install `c` at `fd`, returning the EVICTED
    /// chan for the caller to close.  An out-of-range target
    /// close-dispatches `c` HERE and returns None.
    pub fn fd_install_at(&mut self, fd: u64, c: Chan) -> Option<Option<Chan>> {
        install_fd_at(&self.fd_group, fd, c)
    }

    /// sys_pipe's pair (donor newfd2): the two lowest free slots found
    /// AND filled under the one lock.  The table is a family's threads'
    /// one, so slots found under one lock and filled under another were
    /// free to a sibling's open or dup in between — that chan was then
    /// replaced without a close, and its fd named a pipe end.  On a
    /// table without two free slots both chans are close-dispatched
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

    /// Set the errstr string (Plan 9 ERRMAX-bounded,
    /// NUL-terminated) — the syscall error side channel.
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
    /// buffer; an empty buffer needs no mapping. `_writable` is ignored.
    /// `usermem` checks write access and faults in pages during the pin walk.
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

    /// The note-delivery path's stack window must be RESIDENT before the
    /// kernel writes it (the aarch64 `fault::ensure_stack_resident` shape).
    pub(crate) fn ensure_stack_resident(&mut self, start: usize, end: usize) -> Result<()> {
        fault::ensure_stack_resident(self, start, end)
    }

    /// Map one 4 KiB user page (fresh, pre-zeroed) at `va` in this
    /// proc's table with the segment's leaf kind, record it, and
    /// return the page's PA (exec's install body consumer).
    pub(crate) fn map_user_page(&mut self, va: usize, kind: SegKind) -> Result<u64> {
        let pa = crate::swap_arch::alloc_phys_page_for_fault(self, va)?;
        let created = match pml4_map_user(self.pml4_pa, va, pa, kind.pte()) {
            Ok(created) => created,
            Err(msg) => {
                // The walk already freed its own intermediates; the
                // fresh leaf page never mapped — free it too or it
                // leaks (17-01, the WR-03 OOM-release family).
                free_phys_page(pa);
                return Err(msg);
            }
        };
        for c in created.into_iter().flatten() {
            self.mapping_tables.push(c);
        }
        if let Err(msg) = self.mapping_log.insert(MappingRecord::at(va, pa as usize, kind)) {
            // The page is mapped but unrecorded — undo both, or it leaks
            // (17-01, the WR-03 OOM-release family).
            pml4_unmap_user(self.pml4_pa, va);
            free_phys_page(pa);
            return Err(msg);
        }
        Ok(pa)
    }

    /// EXEC/EXITS: unmap and free every user mapping (the mapping_log
    /// walk), then drop the segment map and the demand-page byte
    /// source.  Each leaf is cleared BEFORE its phys page goes back to
    /// the allocator — a stale translation pointing at a recycled page
    /// would be silent corruption (pml4_unmap_user invalidates).
    ///
    /// A frame still owned by `palloc.hash` (shared text or a
    /// cached untouched data page) is NOT returned to the allocator — the
    /// cache may hand the same frame to another process, and the live
    /// evictor is the only path that frees it.  The proc's reverse-map
    /// entries are removed.
    pub fn free_user_mappings(&mut self) {
        // DIST-16: drop this process's sealed exec pages from the pager
        // registry first.  Frames a mapping owns are freed by the walk below;
        // frames still sealed are released at pager drop.
        port::pager_bridge::unregister_process(self.pid);
        // An RFMEM member leaves its family BEFORE anything of its
        // address space goes, and waits the brk arms out (FAMILY_ARMS): a
        // brk on a sibling CPU edits the members through pointers,
        // without the process table's lock, and must find this one whole
        // until it is done.  The pages themselves are released by the
        // refcount pivot below.
        if rfmem_leave(self) {
            rfmem_wait_arms();
        }
        // The stack pages go with the rest: what an exec seeds next are
        // this image's alone (RFSTACK, `Proc::stack_shared`).
        self.stack_shared = false;
        crate::sharedseg::wait_ops_idle_for_segments(self.segments.as_ref());
        // The log leaves the proc first, under PROC_TABLE: the evictor and
        // brk's sibling arm on another CPU reach a log through the table,
        // so once this returns nobody else can be in the old one, and they
        // must find this one empty while its frames go back.  The taken
        // log drops, and frees them, at the end of the walk.
        let records = self.mapping_log.take();
        let slot = self.rmap_slot();
        let cache = crate::pagealloc::page_cache();
        let image_id = self.text_source.as_ref().map(|source| source.image_id);
        records.for_each(|rec| {
            if rec.size == port::mem::PAGE_SIZE_2M {
                pml4_unmap_user_2m(self.pml4_pa, rec.va);
                if release_user_page(rec.phys as u64) {
                    free_phys_block(rec.phys as u64);
                }
                return;
            }
            pml4_unmap_user(self.pml4_pa, rec.va);
            let cached = match (cache, image_id, self.segments.as_ref()) {
                (Some(cache), Some(image_id), Some(segments)) => segments
                    .page_key(image_id, self.pid, self.exec_gen, &rec)
                    .and_then(|key| cache.lookup(key))
                    .is_some_and(|page| page.pa.addr() == rec.phys as u64),
                _ => false,
            };
            // RFMEM: an RFMEM-shared page's leaf is cleared above, but
            // the PHYS page goes back only when this release is the
            // last sharer's; siblings keep mapping it until their own
            // exit/exec.
            if !cached && release_user_page(rec.phys as u64) {
                free_phys_page(rec.phys as u64);
            }
        });
        drop(records);
        // The entries go AFTER the walk, and that order is the evictor's:
        // while a record of this proc's is gone but its entry remains, the
        // evictor keeps the frame (an entry without a record is never read
        // as "unmapped"); with the last entry gone the frame is reclaimed
        // as unmapped.  A frame still cached above was NOT freed here, so
        // exactly one of this path and the evictor frees each frame.
        if let Some(cache) = cache {
            cache.remove_proc_rmaps(slot);
        }
        // The user-half intermediate tables die with the address space,
        // but the PML4 does not: EXEC maps the new image into this same
        // root.  Unlink them BEFORE they go back to the allocator, or
        // the new image's walk descends into pages the allocator hands
        // out again as text/data leaves (the image bytes then land in
        // live tables — r9 8958c9e made frees real; until then these
        // pages simply leaked).
        unlink_user_half(self.pml4_pa);
        for pa in core::mem::take(&mut self.mapping_tables) {
            free_phys_page(pa);
        }
        self.segments = None;
        self.text_source = None;
        // Drain swapped and evicting sets for this process's private space
        // (and RFMEM shared_data_space if this was the last family member).
        crate::swap_arch::release_proc_spaces(self);
    }

    /// Free the PML4 page and return the kernel-stack slot IN PLACE.
    /// Only the rfork mid-construction unwind calls this now: a
    /// never-run child's pages are nobody's live state, so the direct
    /// free is correct there.  The EXITS path uses
    /// `defer_root_kstack_reap` instead (05-24): the exit handler is
    /// still executing ON the kstack and CR3 still names the PML4 when
    /// it runs, and under a sibling CPU the old single-CPU invariant
    /// ("nothing allocates until the hand-off") is gone — a sibling's
    /// new proc could take the returned slot and run on it while this
    /// CPU still does (the aarch64 05-22 exit-mid-free corruption class).
    pub fn free_root_table_and_kstack(&mut self) {
        free_phys_page(self.pml4_pa);
        let slot = core::mem::take(&mut self.kstack_pas[0]);
        self.kstack_pas = [0; KSTACK_PAGES];
        // A zero PA is the host-test mock's "no stack" (nothing to return).
        if slot != 0 {
            kstack::free(slot);
        }
    }

    /// Release the frames of the records in `[start, end)` — `segdetach`'s
    /// whole segment, or `segfree`'s span — each leaf cleared before its
    /// frame goes back (a shared segment's through the RFMEM pivot: the
    /// last sharer frees).  The caller has checked that every record in
    /// the span is a zero-filled page's; pages not resident have nothing
    /// to release.  How many pages went back.
    pub fn release_pages(&mut self, start: usize, end: usize) -> usize {
        crate::swap_arch::drain_proc_span(self, start, end);
        let mut released = 0;
        let mut va = start;
        while va < end {
            if let Some(rec) = self.mapping_log.remove(va) {
                if rec.size == port::mem::PAGE_SIZE_2M {
                    pml4_unmap_user_2m(self.pml4_pa, va);
                    if release_user_page(rec.phys as u64) {
                        free_phys_block(rec.phys as u64);
                    }
                    released += port::palloc::FRAMES_PER_BLOCK;
                    va += port::mem::PAGE_SIZE_2M;
                    continue;
                }
                pml4_unmap_user(self.pml4_pa, va);
                self.reclaim_emptied_table(va);
                if release_user_page(rec.phys as u64) {
                    free_phys_page(rec.phys as u64);
                }
                released += 1;
            }
            va += PAGE_SIZE_4K;
        }
        released
    }

    /// Give back the 4 KiB table page that releasing `va` may have
    /// emptied — a demoted window's is one — on the release paths alone: a
    /// window whose leaves the pager paged out keeps its table until its
    /// pages come back or go.  The first look takes no lock; the unlink is
    /// made under `PROC_TABLE`, which every walker of these tables on
    /// another CPU holds (the pager's leaf clears, the evictor's); the page
    /// goes back after the lock, off `mapping_tables` first.
    fn reclaim_emptied_table(&mut self, va: usize) {
        if !pml4_pt_is_empty(self.pml4_pa, va) {
            return;
        }
        let pt = {
            let node = LockNode::new();
            let _table = PROC_TABLE.lock(&node);
            pml4_reclaim_empty_pt(self.pml4_pa, va)
        };
        if let Some(pt) = pt {
            if let Some(pos) = self.mapping_tables.iter().position(|&p| p == pt) {
                self.mapping_tables.swap_remove(pos);
            }
            free_phys_page(pt);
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
            let mut va = seg.base;
            while va < seg.top {
                if let Some(rec) = self.mapping_log.remove(va) {
                    if rec.size == port::mem::PAGE_SIZE_2M {
                        pml4_unmap_user_2m(self.pml4_pa, va);
                        records.push(rec);
                        va += port::mem::PAGE_SIZE_2M;
                        continue;
                    }
                    pml4_unmap_user(self.pml4_pa, va);
                    records.push(rec);
                }
                va += PAGE_SIZE_4K;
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
                    free_phys_block(rec.phys as u64);
                } else {
                    free_phys_page(rec.phys as u64);
                }
            }
        }
    }

    /// Exec's second half: the pages `detach_attached_pages` took out go
    /// back into the new image's tables, each with its own leaf, and
    /// their records into the log.
    pub fn remap_attached_pages(&mut self, records: &[MappingRecord]) -> Result<()> {
        for (idx, rec) in records.iter().enumerate() {
            let step: Result<()> = if rec.size == port::mem::PAGE_SIZE_2M {
                match pml4_map_user_2m(self.pml4_pa, rec.va, rec.phys as u64, rec.kind.pte()) {
                    Ok((created, replaced_pt)) => {
                        for c in created.into_iter().flatten() {
                            self.mapping_tables.push(c);
                        }
                        if let Some(pt) = replaced_pt {
                            if let Some(pos) = self.mapping_tables.iter().position(|&p| p == pt) {
                                self.mapping_tables.swap_remove(pos);
                            }
                            free_phys_page(pt);
                        }
                        if self.mapping_log.insert(*rec).is_err() {
                            pml4_unmap_user_2m(self.pml4_pa, rec.va);
                            Err("exec: attached page record failed")
                        } else {
                            Ok(())
                        }
                    }
                    Err(_) => Err("exec: attached 2m page map failed"),
                }
            } else {
                match pml4_map_user(self.pml4_pa, rec.va, rec.phys as u64, rec.kind.pte()) {
                    Ok(created) => {
                        for c in created.into_iter().flatten() {
                            self.mapping_tables.push(c);
                        }
                        if self.mapping_log.insert(*rec).is_err() {
                            pml4_unmap_user(self.pml4_pa, rec.va);
                            Err("exec: attached page record failed")
                        } else {
                            Ok(())
                        }
                    }
                    Err(_) => Err("exec: attached page map failed"),
                }
            };
            if let Err(err) = step {
                // Roll back `records[..idx]` without freeing their frames so the
                // caller's `free_detached_pages(records)` + `exit_tail` frees
                // each frame once (avoiding double-free / shared-frame UAF).
                for done in &records[..idx] {
                    self.mapping_log.remove(done.va);
                    if done.size == port::mem::PAGE_SIZE_2M {
                        pml4_unmap_user_2m(self.pml4_pa, done.va);
                    } else {
                        pml4_unmap_user(self.pml4_pa, done.va);
                    }
                }
                return Err(err);
            }
        }
        Ok(())
    }

    /// Record the PML4 PA and the kernel-stack slot on this CPU's
    /// deferred reap slot instead of freeing in place (05-24, the
    /// aarch64 05-22 `defer_root_kstack_reap` port): the exit path's
    /// "nothing allocates until the hand-off" invariant was single-CPU —
    /// with a sibling CPU allocating concurrently, a kstack slot
    /// returned at exit is handed to a new proc and written while THIS
    /// CPU still runs on it up to the hand-off swtch (and CR3 still
    /// names the PML4 until the next pick's switch_cr3).  The sched
    /// loop's `reap_moribund` runs after the hand-off, on the Mach
    /// scheduler stack.
    pub fn defer_root_kstack_reap(&mut self) {
        let entry = self.take_reap_record();
        let slot = crate::dat::this_mach().moribund_reap.get();
        // SAFETY: per-CPU slot — written only on the owning CPU in
        // IRQ-masked syscall context (here) and taken in this CPU's
        // sched loop (reap_moribund), so no concurrent access is
        // possible.
        unsafe {
            debug_assert!(
                (*slot).is_none(),
                "proc: moribund reap slot occupied — the sched loop drains it between exits"
            );
            *slot = Some(entry);
        }
    }

    /// Take what the deferred reap will free: the PML4 page, the
    /// kernel-stack slot (cleared here, so nothing frees it twice), the
    /// table slot and the pid.  The caller is on the proc's own CPU, in
    /// its exit.
    pub(crate) fn take_reap_record(&mut self) -> MoribundReap {
        let kstack_pa = self.kstack_pas[0];
        self.kstack_pas = [0; KSTACK_PAGES];
        MoribundReap { pml4_pa: self.pml4_pa, kstack_pa, slot: self.table_slot, pid: self.pid }
    }

    /// Seed a forkret-shaped 184-byte Ureg at the top of this proc's
    /// kstack, through the top page's kernel alias — which, for an arena
    /// slot, IS the frame's VA under every table (kstack.rs).  exec's
    /// install_image consumer reads it back at the returned VA.
    pub(crate) fn seed_frame(
        &mut self,
        entry: u64,
        user_sp: u64,
        tos_va: u64,
    ) -> *mut Ureg {
        let top_pa = self.kstack_pas[KSTACK_PAGES - 1];
        let off = PAGE_SIZE_4K - core::mem::size_of::<Ureg>();
        // SAFETY: top_pa names this proc's top kstack page (recorded at
        // construction); off..off+184 lies inside it; nothing else
        // aliases it until the first ring-3 entry.
        let dst = unsafe { phys_ptr_mut(top_pa).add(off) as *mut Ureg };
        // SAFETY: dst is 8-aligned (184 bytes at a page tail) and
        // writeable for one Ureg.
        unsafe {
            ptr::write_volatile(dst, Ureg::zeroed());
            (*dst).seed_exec_entry(tos_va, user_sp, entry);
        }
        (self.kstack_top - core::mem::size_of::<Ureg>()) as *mut Ureg
    }
}

/// Reap on the scheduler stack under the boot CR3. The dead PML4 and stack
/// can now be recycled. Do not hold PROC_TABLE across the allocator calls;
/// check the pid before releasing the slot.
fn reap_moribund() {
    let slot = crate::dat::this_mach().moribund_reap.get();
    // SAFETY: per-CPU slot — taken only on the owning CPU's sched loop
    // (IRQ-masked); exit_tail's write is the owning CPU's too.
    let entry = unsafe { (*slot).take() };
    if let Some(entry) = entry {
        reap(entry);
    }
}

/// What the deferred reap does for one dead proc (`reap_moribund`, on
/// the CPU that ran its exit): the root page and the kernel-stack slot
/// go back, then the table slot.
fn reap(entry: MoribundReap) {
    free_phys_page(entry.pml4_pa);
    // A zero PA is the host-test mock's "no stack" (nothing to return).
    if entry.kstack_pa != 0 {
        kstack::free(entry.kstack_pa);
    }
    free_dead_slot(entry.slot, entry.pid);
}

/// Return the slot after discarding the old mappings. Check the pid under
/// PROC_TABLE so a stale reap cannot remove another process.
///
/// It runs where `reap` runs: on the CPU that ran the exit, from its
/// scheduler stack — after `release_left_proc` consumed that CPU's
/// current-proc pointer and the hand-off swtch left the kernel stack.
/// That is what makes the slot free to use again.  The references to a
/// process that outlive the table's lock are: the owning CPU's own
/// (gone by now, and a proc is made `Moribund` only by the CPU that
/// runs it); a context `pick_next` returned (that proc is `Running`,
/// and only its own CPU can sweep it, after the swtch that follows); a
/// child's `ParentRef` (checked against the pid where it is used); and
/// a brk arm's member pointers (a member leaves its family and waits
/// the arms out before its exit gets as far as its mappings:
/// `FAMILY_ARMS`).  The audit is plan 09-02's summary, task 1.
///
/// Everything else was let go before, in `exit_tail`: every user page
/// and page-table page, every reverse-map entry of the slot
/// (`PageCache::remove_proc_rmaps`), the log's records, the fd group,
/// the groups and chans.  The log is asserted empty here, and so is the
/// reverse map (`PageCache::rmap_count_for`).
///
/// The pid is checked in every build: the record is the dead proc's
/// own, and a slot found holding another process is never that one's
/// to free.  The `Proc` is TAKEN under the lock and dropped after it:
/// the slot is empty the moment the lock releases, nothing can reach
/// the taken value, and its heap frees run with no lock held.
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

impl crate::usermem::UserAddressSpace for Proc {
    fn validate_user_range(
        &self,
        va: u64,
        len: u64,
        writable: bool,
    ) -> core::result::Result<(), &'static str> {
        Proc::validate_user_range(self, va, len, writable)
    }

    fn ensure_user_resident(
        &mut self,
        start: usize,
        end: usize,
        writable: bool,
    ) -> core::result::Result<(), &'static str> {
        fault::ensure_user_resident(self, start, end, writable)
    }

    fn resident_phys(&self, page_va: usize) -> Option<u64> {
        crate::maplog::lookup_mapping(&self.mapping_log, page_va)
            .map(|m| m.phys as u64 + (page_va - m.va) as u64)
    }

    fn leaf_holds(&self, page_va: usize, phys: u64) -> bool {
        let Some((slot, size)) = (self.pml4_pa != 0)
            .then(|| pml4_leaf_slot_with_size(self.pml4_pa, page_va))
            .flatten()
        else {
            // No leaf where the record says the page is: an install in
            // flight, or a take in progress.  A host test's mock proc has
            // records and no leaves (the syscall suite's `MockStack`): there
            // the record stands for the leaf.
            return cfg!(test) && self.resident_phys(page_va) == Some(phys);
        };
        let entry = pte_load(slot);
        entry & PTE_RETIRING == 0 && leaf_maps(entry, size, page_va) == Some(phys)
    }

    fn wait_out_the_pager(&self) {
        let node = port::mcslock::LockNode::new();
        drop(PROC_TABLE.lock(&node));
    }
}

/// The process table — a small fixed array behind the mcslock idiom.
pub struct ProcTable {
    pub(crate) procs: [Option<Proc>; MAX_PROCS],
    next_pid: u64,
}

/// SMP-03 (D-22): `IrqSpinLock` at `LockRank::ProcTable` (50) — the
/// table is read/written from process, boot AND trap context (the tick's
/// `reschedule`/`tick_timeouts` run in IRQ context on any CPU), so the
/// lock is IRQ-safe and ranked.
pub static PROC_TABLE: IrqSpinLock<ProcTable> = IrqSpinLock::new(
    "proc",
    LockRank::ProcTable,
    ProcTable { procs: [const { None }; MAX_PROCS], next_pid: 1 },
);

/// The per-CPU work-stealing run queues:
/// `port::sched::RunQueues` holds one IrqSpinLock<VecDeque>-per-CPU at
/// `LockRank::RunQueue` (60 — taken only while PROC_TABLE (50) is held
/// or no lock is held, never the reverse nest), local FIFO pop, neighbor
/// steal via try_lock, and the idle-mask re-check that pairs with
/// `enqueue`'s idle-CPU report (which the wake paths turn into the
/// LAPIC 0xF1 reschedule IPI).  Ready ⟺ enqueued: every Ready-producing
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

/// The wake critical section under PROC_TABLE (SMP-03, D-22, Pitfall 4)
/// — shared by every pid-keyed wake path (sem_wake, pipe_wake,
/// rendez_wake, cons_input_wake, tick_timeouts, push_note,
/// post_wait_record): publish `wake_pending` (Release) FIRST, so a
/// sched() that already passed its registration sees the flag under
/// this same lock; then the Blocked → Ready transition enqueues the
/// pid (Ready ⟺ enqueued).  A wake of a not-yet-Blocked proc leaves
/// the flag for its sched() to consume — the 2-CPU lost-wakeup fix.
/// The wake_pending store and the state transition share one critical
/// section with sched()'s flag-consume and Blocked-set, so no
/// interleave can lose the wake (an unlocked store BEFORE the lock
/// would re-open the consumed-flag/queued-record race this pairing
/// closes — the 05-10 lock-paired placement, not the plan's shorthand).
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

/// The arch half of `port::smp::prepare_block()`: clear
/// the current proc's `wake_pending` (Release) BEFORE the caller's pid
/// becomes wake-targetable (the port-side register-under-subsystem-lock
/// contract).  No-op when no proc is current (early boot).  Registered
/// on `SmpArch::prepare_block` by `x86_64/src/smp.rs`; the port-side
/// callers already invoke it through `port::smp::prepare_block()`.
pub(crate) fn prepare_block_current() {
    if let Some(cur) = current() {
        cur.wake_pending.store(false, Ordering::Release);
    }
}

/// The current-proc pointer lives in the CPU's own `Mach.current_proc`
/// slot (`%gs:0`-indexed, SMP-02) — written only by the owning CPU's
/// process/boot/trap context, so a load on this CPU is stable for the
/// reader's lifetime (the module header's invariant).  Returns null
/// before the first exec.
pub fn current_proc() -> *mut Proc {
    crate::dat::this_mach().current_proc.load(Ordering::Relaxed)
}

/// Install the current-process pointer for THIS CPU (the exec/switch
/// path only).
pub(crate) fn set_current_proc(p: *mut Proc) {
    crate::dat::this_mach().current_proc.store(p, Ordering::Relaxed)
}

/// The ONE guarded entry point for dereferencing the current process.
/// None before the first exec.
pub fn current() -> Option<ProcGuard> {
    let p = current_proc();
    if p.is_null() { None } else { Some(ProcGuard(p)) }
}

/// True while any non-Moribund proc exists (the EXITS path: when none
/// remain, the all-exited marker and the clean halt follow).
pub fn any_active_procs() -> bool {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table.procs.iter().flatten().any(|p| p.state != ProcState::Moribund)
}

/// 17-02 (dev_churn): the drain probe — true while any proc OTHER than
/// `my_pid` is non-Moribund (the churn driver's final wait: every
/// nowait contention generation's contenders gone before the end
/// sample).  any_active_procs minus self, the table- private-field
/// read living here beside its sibling.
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

/// The mid-construction unwind for new_user_proc: free the PML4 page
/// and return the kernel-stack slot, for whichever is already held
/// (`slot` is 0 when none was taken).  Never called with a lock held.
fn unwind_new_proc(pml4_pa: u64, slot: u64) {
    free_phys_page(pml4_pa);
    if slot != 0 {
        kstack::free(slot);
    }
}

/// Allocate and register a fresh user process: pid, a kernel stack from
/// the boot-reserved arena (kstack.rs — reachable from every
/// CPU through the KZERO alias), and a per-process PML4 with the kernel
/// higher half shared (the OQ-2 resolution).  The proc starts with no
/// segments, no byte source, and an empty mapping log; fd 0/1/2 are the
/// devcons preopen.
///
/// Allocate a process-table slot, kernel-half-only PML4, and kernel stack.
/// Shared by [`new_user_proc`] (`is_kproc = false`, preopens console fds) and
/// [`kproc_create`] (`is_kproc = true`, no fds, no user mappings/segments).
fn alloc_proc(name: &str, is_kproc: bool) -> Result<ProcGuard> {
    // The per-process PML4 first (BEFORE taking the table lock — the
    // lock is never held across an allocation): one fresh zeroed page;
    // the kernel half is copied from the boot PML4 so the direct map,
    // the Mach window and the KZERO alias are live under EVERY table.
    let pml4_pa = alloc_phys_page().map_err(|_| "proc: PML4 page alloc failed")?;
    #[cfg(not(test))]
    copy_kernel_half(pml4_pa);
    // The kernel stack: one contiguous arena slot, no page-table work.
    // It is taken before the table lock, like the PML4 page, so the
    // lock is never held across it; a failure frees the page taken so
    // far (17-01, the WR-03 OOM-release family).
    let slot = match kstack::alloc() {
        Some(slot) => slot,
        None => {
            unwind_new_proc(pml4_pa, 0);
            return Err("proc: kernel stack alloc failed (arena full)");
        }
    };
    let kstack_top = kstack::top_va(slot);
    let mut kstack_pas = [0u64; KSTACK_PAGES];
    for (i, pa) in kstack_pas.iter_mut().enumerate() {
        *pa = slot + (i * PAGE_SIZE_4K) as u64;
    }

    let private_space = if is_kproc { None } else { crate::swap_arch::alloc_space() };

    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let pid = table.next_pid;
    table.next_pid += 1;
    let Some(at) = table.procs.iter().position(|slot| slot.is_none()) else {
        // The table-full path must free the already-allocated page and
        // return the stack slot.  Drop the PROC_TABLE guard BEFORE the
        // frees (the module locking discipline); the burned pid is
        // harmless.
        drop(table);
        if let Some(space) = private_space {
            crate::swap_arch::release_space(space);
        }
        unwind_new_proc(pml4_pa, kstack_pas[0]);
        return Err("proc: table full");
    };
    let mut proc = Proc::new(pid, at as u16, name, kstack_top, kstack_pas, pml4_pa);
    proc.is_kproc = is_kproc;
    proc.private_space = private_space;
    if !is_kproc {
        proc.preopen_cons_fds();
    }
    table.procs[at] = Some(proc);
    // The table is a fixed static, and a slot is given back only by the
    // sweep — on the CPU that ran the proc's exit, or in the unwind of a
    // child that never ran — so the handle stays valid after the guard
    // drops.
    Ok(ProcGuard(ptr::from_mut(table.procs[at].as_mut().unwrap())))
}

/// Returns a ProcGuard, never a `&'static mut Proc`.
pub fn new_user_proc(name: &str) -> Result<ProcGuard> {
    alloc_proc(name, false)
}

/// Allocate a frozen migration-target container: fresh PML4 and kstack,
/// empty growable groups, no console preopen, never enqueued.
pub(crate) fn alloc_mig_container() -> Result<u64> {
    let pml4_pa = alloc_phys_page().map_err(|_| "proc: PML4 page alloc failed")?;
    #[cfg(not(test))]
    copy_kernel_half(pml4_pa);
    let slot = match kstack::alloc() {
        Some(slot) => slot,
        None => {
            unwind_new_proc(pml4_pa, 0);
            return Err("proc: kernel stack alloc failed (arena full)");
        }
    };
    let kstack_top = kstack::top_va(slot);
    let mut kstack_pas = [0u64; KSTACK_PAGES];
    for (i, pa) in kstack_pas.iter_mut().enumerate() {
        *pa = slot + (i * PAGE_SIZE_4K) as u64;
    }
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let pid = table.next_pid;
    table.next_pid += 1;
    let Some(at) = table.procs.iter().position(|slot| slot.is_none()) else {
        drop(table);
        unwind_new_proc(pml4_pa, kstack_pas[0]);
        return Err("proc: table full");
    };
    let mut proc = Proc::new(pid, at as u16, "mig-container", kstack_top, kstack_pas, pml4_pa);
    proc.state = ProcState::Blocked;
    proc.is_mig_container = true;
    proc.frozen.store(crate::proc_mig::FROZEN_PARKED, Ordering::Release);
    table.procs[at] = Some(proc);
    Ok(pid)
}

/// A table-resident handle for a migration hook. Container mutation hooks
/// are serialized by `proc_mig::MIG_MUTATE`, and a reaped member is marked
/// Moribund before teardown, so the slot is stable for the guard's life.
pub(crate) fn mig_proc_guard(pid: u64) -> Result<ProcGuard> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("proc_mig: no such process");
    };
    Ok(ProcGuard(ptr::from_mut(p)))
}

/// Create and enqueue a kernel-only process (`MEM-20`, D-05, D-16, plan 17-02
/// task 2): a process-table slot, a kernel stack from the arena, a PML4 with
/// the kernel half alone, `is_kproc = true`, no preopened fds, no segments,
/// seeded to enter `entry` on its next pick.  Returns its PID.
pub fn kproc_create(name: &str, entry: fn() -> !) -> Result<u64> {
    let mut proc = alloc_proc(name, true)?;
    let pid = proc.pid;
    seed_kernel_context(&mut proc, entry);
    println!("kproc: {name} pid={pid}");
    Ok(pid)
}

/// A guard handle to a PROC_TABLE-resident Proc.  Deref/DerefMut reach
/// the proc; handles live only in the OWNING CPU's boot/syscall/trap
/// context (the per-CPU `Mach.current_proc` slot is written only by that
/// CPU), and a slot is emptied only there too — by the sweep, after the
/// proc's hand-off swtch — so the target is stable for the guard's
/// lifetime.  A child under construction is its builder's alone until
/// it is enqueued, and the builder's unwind is what empties it.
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
        // SAFETY: Deref's invariant; the caller holds no other live
        // handle to this proc.
        unsafe { &mut *self.0 }
    }
}

// ---------------------------------------------------------------------------
// The scheduler: tick-driven preemptive round-robin over PROC_TABLE
// plus the swtch-based kernel-context path for procs blocked
// mid-syscall.
//
// Two resume paths, never mixed:
// - Ready procs with NO kernel context (fresh from rfork, or preempted
//   at ring 3) resume through trap_return on their `frame` — the ONLY
//   way ring 3 is entered.  The locked switch step (state, current
//   pointer, TSS rsp0, CURFRAME, CR3) installs everything the resume
//   path reads BEFORE the resume happens.
// - Procs blocked mid-syscall (AWAIT) hold a saved kernel `context`
//   and resume via swtch from the sched loop; their syscall handler
//   then returns through the SYSCALL return tail.
//
// The 1 kHz LAPIC timer provides a 1 ms slice.
//
// Ring-3 frame placement invariant: interrupts fire only at ring 3
// (kernel context runs IF=0), and the IDT delivery loads rsp0 — so a
// preempted proc's hardware frame lands at exactly kstack_top-184
// every time; CURFRAME records it (reschedule's stash).
// ---------------------------------------------------------------------------

/// The live-frame record (PER CPU, SMP-02): the CPU's own
/// `Mach.cur_frame` slot (`%gs:0`-indexed) — written by the owning CPU
/// under the PROC_TABLE lock or in its IRQ-masked trap context; read by
/// the note-delivery boundary (the frame the return path actually
/// restores).
fn read_curframe() -> *mut Ureg {
    crate::dat::this_mach().cur_frame.load(Ordering::Relaxed) as *mut Ureg
}

/// The live Ureg the resume boundary will restore (the note-delivery
/// path reads it).
pub(crate) fn current_frame() -> *mut Ureg {
    read_curframe()
}

fn write_curframe(frame: *mut Ureg) {
    crate::dat::this_mach().cur_frame.store(frame as u64, Ordering::Relaxed)
}

/// The kstack-ownership record (05-24, the aarch64 `write_curkstack`
/// port): the identity of the proc kstack this CPU currently owns,
/// written beside every TSS rsp0 re-point in the switch paths
/// (activate_first/pick_next) and cleared by the sched loop's
/// `release_left_proc` when the CPU leaves the proc's kstack.
/// pick_next's debug tripwire reads it cross-CPU — the TSS rsp0 itself
/// can never serve: it is not retracted when the CPU parks into the
/// scheduler, so it would stale-name a released proc's stack.
///
/// The identity is the kstack top page's PHYSICAL address ([`kstack_id`])
/// — unique among live stacks, and independent of how stacks are
/// mapped.  It was ported as a VA compare against a per-process window
/// in which every proc's kstack sat at the same VA; the tripwire then
/// fired for every proc a second CPU picked while the first ran any
/// process (observed live under KVM and TCG: "pid 2 picked while cpu 0
/// still names its kernel stack 0xffffc80000004000" — pid 1's stack VA
/// as well).  The arena (kstack.rs) gives each stack its own VA too;
/// the PA stays as the identity so that cannot regress by a mapping
/// change.
fn write_curkstack(top_page_pa: u64) {
    crate::dat::this_mach().cur_kstack.store(top_page_pa, Ordering::Relaxed)
}

/// The kstack identity `write_curkstack` records for `p`: its top page
/// PA — unique among live kstacks, and read-only for the proc's life.
fn kstack_id(p: &Proc) -> u64 {
    p.kstack_pas[KSTACK_PAGES - 1]
}

/// The calling CPU's Mach scheduler stack top (the swtch-based sched
/// loop's context runs here — free while the idle loop owns the entry).
/// Per CPU: each CPU's loop runs on its own Mach's stack.
#[cfg(not(test))]
fn scheduler_stack_top() -> usize {
    crate::dat::this_mach().stack.top().addr()
}

/// First activation (exec_bootstrap's only call): publish the proc as
/// current + Running, point the TSS rsp0 at its kstack — the mechanism
/// every ring-3 entry (SYSCALL and IDT alike) then shares — and record
/// the seeded frame in this CPU's `Mach.cur_frame` (the live-frame
/// record the scheduler's preempt path stashes from).  The proc was
/// enqueued Ready by exec_into (Ready ⟺ enqueued); the claim here makes
/// it Running directly, and pick_next skips the now-stale queue entry.
/// Takes the kstack-ownership token (`Proc::on_cpu`, 05-24): this CPU
/// owns the stack until it swtch'es off it into its scheduler context.
pub fn activate_first(p: &mut Proc) {
    p.state = ProcState::Running;
    p.on_cpu.store(true, Ordering::Release);
    set_current_proc(p);
    set_tss_rsp0(p.kstack_top as u64);
    write_curkstack(kstack_id(p));
    write_curframe(p.frame);
    // Install: the proc's user FPU/SSE state (exec loaded the default)
    // goes live.
    crate::fpu::install(&mut p.fpsave);
}

/// Seed a freshly built proc's KERNEL entry (MEM-20, D-16; lifted out of
/// `dev_churn` in plan 17-02 task 2): the per-CPU sched_context seeding shape
/// re-keyed onto a proc.  The context resume jumps into `entry` on the proc's
/// own kstack (rsp one qword under the 64-KiB-aligned top, SysV
/// entry-aligned); no Ureg, no ring 3.  SMP-11: the seed is the moment the
/// proc becomes schedulable, so it enters the run queue here (Ready ⟺
/// enqueued); pick_next installs it and the scheduler's ONE swtch arm enters
/// it.
pub(crate) fn seed_kernel_context(p: &mut Proc, entry: fn() -> !) {
    p.context.set_return(entry as *const () as u64);
    #[cfg(not(test))]
    p.context.set_stack_pointer(p.kstack_top as u64 - 8);
    p.blocked_in_kernel = true;
    enqueue_ready(p.pid);
}

/// 17-02 (dev_churn): the first-resume seeding for a proc built by
/// exec_into (the bootstrap's direct-trap_return path never runs for
/// it): the rfork_copy tail verbatim — the context enters the
/// first_entry trampoline with the planted Ureg in rbx, so the
/// scheduler's ONE swtch arm performs the ring-3 entry like any
/// fork's.
#[cfg(dev_churn)]
pub(crate) fn first_resume_seed(p: &mut Proc) {
    p.context.set_return(first_entry as *const () as u64);
    #[cfg(not(test))]
    p.context.set_stack_pointer(p.kstack_top as u64 - 0x400);
    p.context.rbx = p.frame as u64;
}

/// 17-02 (dev_churn): park the boot context into the scheduler loop —
/// the one-way handoff for the profile whose first "process" is a
/// kernel-context orchestrator (the churn driver): the boot context
/// never resumes (its save lands in this CPU's `Mach.park_context`
/// scratch slot — nothing reads it, SMP-02), and sched_loop runs on
/// this CPU's Mach scheduler stack from here on, dispatching the
/// already-Ready driver.
#[cfg(dev_churn)]
pub(crate) fn enter_sched_loop_from_boot() -> ! {
    // SAFETY: runs once from this CPU's boot context (IRQ-masked,
    // driver already Ready); this CPU's park_context is never read
    // again, and sched_context()'s per-CPU seed-once discipline covers
    // the target.
    unsafe { swtch::swtch(crate::dat::this_mach().park_context.get(), sched_context()) }
    unreachable!("the boot context parked into the scheduler loop")
}

/// The timer-tick preemption entry.  Acts only when the current proc
/// is Running — i.e. the IRQ interrupted ring 3 (kernel syscall/trap
/// context runs IRQ-masked; the sched loop's idle hlt finds current
/// Blocked/Moribund and its own post-hlt re-scan dispatches instead).
///
/// SMP-03 (the 05-22 proven gate): this CPU's `Mach.current_proc` is
/// STALE while the CPU is idle — it still names the last proc this CPU
/// ran, and under SMP that proc can have been woken and be Running on
/// ANOTHER CPU.  A state check alone cannot tell "Running here" from
/// "Running elsewhere": rescheduling then would stash this CPU's idle
/// cur_frame over the proc's LIVE frame and re-enqueue it mid-run (the
/// double-run tear).  The `interrupted_user` gate (the trap frame's cs
/// ring bits, threaded in from trap's dispatch) closes it: preempt acts
/// only when the IRQ interrupted a user proc on THIS CPU.  An idle
/// CPU's tick/resched IPI (kernel-context hlt) passes false and its
/// loop simply re-pops after the iret — the wake is delivered by the
/// enqueue, not by this IRQ.
pub fn preempt(interrupted_user: bool) {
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

/// Round-robin reschedule from the tick (IRQ-from-ring-3: the live
/// frame sits at the current proc's kstack top, recorded in this CPU's
/// `Mach.cur_frame`) or from a yield (sys_sleep).
///
/// THE HANDOFF RULE (05-24, the aarch64 339036f port): the preempted
/// proc must NOT be published Ready/enqueued while this CPU is still
/// running on its kernel stack.  This function therefore only PARKS the
/// CPU's kernel context on the current proc's kstack (`swtch` to this
/// CPU's scheduler context) and lets the sched loop perform the actual
/// publish: the loop's `release_left_proc` runs on the Mach scheduler
/// stack — after this CPU has left the proc's kstack — and only there
/// is the proc marked Ready and enqueued (see `Proc::on_cpu`).  The
/// pre-port shape published it HERE (state + enqueue under PROC_TABLE)
/// and only then swtch'ed off the stack: a sibling CPU could pop the
/// pid in that window and swtch into a kernel context this CPU had not
/// even saved yet (and later take ring-3 entries onto the shared
/// kstack) — the overlapping-frames class the aarch64 HVF `-smp 2`
/// fork-sweep corruption proved live.
///
/// The caller's kernel frames (tick / syscall) stay on the proc's
/// kstack and are resumed by the sched loop's swtch when the proc is
/// picked again — the same mid-kernel resume shape `sched()`'s blocked
/// procs use, which is why `blocked_in_kernel` is set: `pick_next`
/// resumes this context via its ONE swtch arm, never by trap-returning
/// the user frame over it.
///
/// 14-06 root-cause note (kept): the pre-14-06 reschedule performed the
/// CR3 switch ITSELF, inside the lock scope, while executing on the
/// CURRENT proc's kstack at the FIXED window VA (PML4[400]) — the
/// moment CR3 flipped, that VA aliased the NEXT proc's kstack pages,
/// destroying every spilled local, the MCS LockNode, and the return
/// chain mid-flight.  Park-and-swtch never switches CR3 in the
/// preempted proc's context at all — the same discipline sched() has
/// proven since 14-05's await path.
pub fn reschedule() {
    let Some(mut cur) = current() else { return };
    // Fast path: nothing is waiting on the run queues, so there is no
    // switch to make — keep this proc on the CPU without a scheduler
    // round trip.  A stale queue entry can make this probe say yes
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
    // pick_next hands it back through this CPU's cur_frame on the
    // resume.  No PROC_TABLE hold: the proc is Running and unenqueued
    // (no picker can see it), and `on_cpu` pins its kstack to this CPU
    // until the sched loop's release.
    cur.frame = read_curframe();
    // The resume form: the sched loop swtches back into this context
    // (mid-reschedule, on this kstack) and it unwinds normally.
    cur.blocked_in_kernel = true;
    // Leave: the live FPU/SSE registers are cur's user state (the kernel
    // never touches them) — park them here; the next proc's install
    // happens in pick_next, on the sched loop.
    crate::fpu::leave(&mut cur.fpsave);
    // The boot table goes into CR3 before the switch: everything from
    // here on is scheduler context, which never runs on a proc's table.
    leave_proc_table();
    // Park into the scheduler context.  The swtch saves this proc's
    // callee-saved state into its PROC_TABLE-resident context — never
    // this kstack — so nothing under this frame is invalidated by any
    // later switch; and the scheduler context it lands on runs on the
    // boot table (leave_proc_table, just above).
    // SAFETY: sched_context()'s per-CPU seed-once discipline (this CPU's
    // IRQ-masked trap context); cur.context is PROC_TABLE-resident (a
    // stable address across the switch).  No lock is held; the resumed
    // path returns to the caller (tick / sys_sleep) and continues its
    // normal unwind.
    unsafe {
        swtch::swtch(&mut cur.context, &*sched_context());
    }
    // Resumed: pick_next re-installed this proc (current + rsp0 +
    // cur_frame + CR3, one locked step) before swtch'ing back — our
    // kstack pages own this VA again.  Return up through preempt and
    // the interrupt path; the iretq pops the frame at our kstack top.
}

/// The sched loop's publish step (05-24, the aarch64
/// `release_left_proc` port): this CPU has just swtched off the proc
/// named by this CPU's `Mach.current_proc` onto its Mach scheduler
/// stack, so the proc's kernel stack is no longer in use and it may
/// become runnable elsewhere.  Clears `on_cpu` (the kstack-ownership
/// token `pick_next` enforces) and, for a PREEMPTED proc (state still
/// Running — `reschedule` deliberately left the state alone), marks it
/// Ready and enqueues it (SMP-11: Ready ⟺ enqueued) so the loop's pick
/// can run it again.  A Blocked proc stays Blocked (a waker owns its
/// readiness; one that woke inside the sched() window already sits
/// Ready+enqueued, so nothing is repeated), and a Moribund proc is left
/// alone (the deferred reap frees its pages).
///
/// Runs on the owning CPU only (the Mach slots read here are this
/// CPU's), under PROC_TABLE — so the state write, the on_cpu clear and
/// the enqueue are one atomic step for every picker — and before
/// `reap_moribund` (which frees an exiting proc's kstack).  Consuming
/// `Mach.current_proc` makes it a no-op on every loop iteration that
/// did not follow a swtch-off (an idle period, a resumed-switch
/// return): only the CPU that just left a proc can publish it.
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
    // This CPU no longer names the proc's kstack: retract the
    // live-frame/kstack records pick_next's ownership tripwire reads.
    // The next pick republishes both for the proc it runs.  (The TSS
    // rsp0 is deliberately NOT re-pointed here: no ring-3 entry can
    // happen while this CPU sits in its sched loop, and the next pick
    // re-arms it before any resume.)
    write_curkstack(0);
    write_curframe(ptr::null_mut());
    if p.state == ProcState::Running {
        if p.frozen.load(Ordering::Acquire) != 0 {
            // `trackdirty freeze` marked this proc while it ran: park it
            // instead of re-publishing it (thaw wakes it). A ring-3
            // preemption is quiesced at the user boundary, not mid-syscall.
            p.state = ProcState::Blocked;
            p.blocked_in_kernel = false;
        } else {
            // Preempted (reschedule parks a Running proc).  Publish it now
            // — the CPU is off its stack — and record the switch's source
            // for pick_next's `sched: switch` marker (the preemption
            // evidence the boot gates count).
            p.state = ProcState::Ready;
            crate::dat::this_mach().sched_from.store(p.pid, Ordering::Relaxed);
            enqueue_ready(p.pid);
        }
    }
}

/// A fresh (never-entered) proc's first ring-3 entry: EVERY resume —
/// first entry included — rides the sched loop's swtch arm (see
/// sched_loop for why the loop must never diverge via trap_return).
/// The fork child's context is seeded to enter here with its planted
/// Ureg pointer carried in rbx (one of swtch's saved registers); this
/// shim hands it to trap_return, which iretq's into ring 3 and
/// diverges ON THE CHILD'S OWN KSTACK — the scheduler's context was
/// re-saved by the swtch that landed here, so it stays resumable.
#[cfg(not(test))]
#[unsafe(naked)]
pub(crate) unsafe extern "C" fn first_entry() -> ! {
    use core::arch::naked_asm;
    naked_asm!(
        "movq %rbx, %rdi",
        "jmp {target}",
        target = sym crate::trap::trap_return,
        options(att_syntax),
    )
}

/// The host-test stand-in (the swtch.rs doctrine): no kernel stacks
/// exist on the host — loud, never a silent fallthrough.
#[cfg(test)]
pub(crate) unsafe extern "C" fn first_entry() -> ! {
    unreachable!("first_entry is unavailable on the host (no kernel stacks)")
}

/// The scheduler context — a PER-CPU kernel-context switch target
/// running sched_loop on the CPU's own Mach scheduler stack.
/// Lives in the CPU's `Mach.sched_context` slot (`%gs:0`-indexed);
/// seeded once per CPU on first use; accessed only from the owning
/// CPU's IRQ-masked contexts.
fn sched_context() -> *mut swtch::Context {
    let cpu = crate::dat::this_mach();
    if !cpu.sched_seeded.load(Ordering::Acquire) {
        let ctx = cpu.sched_context.get();
        // SAFETY: per-CPU seed-once — only this CPU writes its own
        // sched_context, here, before sched_seeded publishes (Release);
        // every later access is this CPU's swtch source/target
        // (sched/sched_from_moribund/sched_loop itself), so no
        // concurrent access is possible.
        unsafe {
            (*ctx).set_return(sched_loop as *const () as u64);
            // SysV wants %rsp ≡ 8 (mod 16) at a function entry (as
            // after a call); the Mach stack top is 64 KiB-aligned, so
            // seed one qword down.
            #[cfg(not(test))]
            (*ctx).set_stack_pointer(scheduler_stack_top() as u64 - 8);
        }
        cpu.sched_seeded.store(true, Ordering::Release);
    }
    cpu.sched_context.get()
}

/// Block the CURRENT proc mid-syscall and switch to this CPU's
/// scheduler context (the AWAIT path).  Returns when the sched loop
/// swtch'es back — i.e. after the proc was woken (Blocked → Ready by a
/// waker) and picked off this CPU's run queue (or stolen onto it).
/// Ring-3 entry/exit never rides this path.
///
/// SMP-03 (D-22, Pitfall 4): the wake_pending consume and the Blocked
/// transition run in ONE PROC_TABLE critical section, so a concurrent
/// wake on another CPU either (a) landed before this section — its
/// wake_pending store is consumed here and we return WITHOUT sleeping —
/// or (b) lands after — its waker sees Blocked and readies + enqueues
/// us.  No interleave can park the proc past its wake.
pub fn sched() {
    block_for(0);
}

/// Zero preserves the caller's existing sleep deadline.
pub fn block_for(ticks: u64) {
    let mut cur = current().expect("sched with no current process");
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
        // trap (including ring-3 #PF in plan 17-02): pick_next reinstalls
        // cur.frame into Mach.cur_frame upon resume.
        if !cur.is_kproc {
            let cf = read_curframe();
            if !cf.is_null() {
                cur.frame = cf;
            }
        }
        // Leave: park the user FPU/SSE state — the sched loop installs
        // the next proc's (possibly this one again, from this save).
        crate::fpu::leave(&mut cur.fpsave);
    }
    // The boot table goes into CR3 before the switch: everything from
    // here on is scheduler context, which never runs on a proc's table.
    leave_proc_table();
    // SAFETY: sched_context()'s per-CPU seed-once discipline (this CPU's
    // IRQ-masked syscall context); cur's context field is
    // PROC_TABLE-resident (a stable address across the switch).  The
    // Blocked transition ran under PROC_TABLE above (the lock is never
    // held across a swtch — the resumed proc may lock it).
    unsafe {
        swtch::swtch(&mut cur.context, &*sched_context());
    }
    // Resumed inside the syscall handler; the caller re-checks its
    // wait records and returns up the return tail.
    if ticks != 0 {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        cur.sleep_until = 0;
    }
}

/// Park a frozen thread at the ring-3 syscall return boundary with its
/// user `Ureg` live and `blocked_in_kernel == false`, so a migration
/// snapshot can capture a clean user context (never a live kernel stack).
pub(crate) fn park_frozen_ret_boundary(frame: *mut Ureg) {
    let Some(mut cur) = current() else { return };
    {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        if cur.frozen.load(Ordering::Acquire) == crate::proc_mig::FROZEN_NONE {
            return;
        }
        cur.frame = frame;
        cur.state = ProcState::Blocked;
        cur.blocked_in_kernel = false;
        crate::fpu::leave(&mut cur.fpsave);
    }
    leave_proc_table();
    // SAFETY: sched_context()'s per-CPU seed-once discipline; cur.context
    // is PROC_TABLE-resident and stable across the switch. No lock held.
    unsafe {
        swtch::swtch(&mut cur.context, &*sched_context());
    }
    let node = LockNode::new();
    let _table = PROC_TABLE.lock(&node);
    cur.wake_pending.store(false, Ordering::Release);
}

/// The scheduler loop (entered via swtch on this CPU's Mach scheduler
/// stack — or by `ap_main`'s direct call on a secondary, SMP-01): pop
/// the next pid off this CPU's run queue (stealing a neighbor's when
/// empty — pick_next wraps `RUN_QUEUES.pop_or_steal`, SMP-11), apply
/// the TSS rsp0 + cur_frame + CR3 + current-proc swap under the
/// PROC_TABLE lock BEFORE the resume, then resume it through THE ONE
/// swtch arm.  Nothing queued → hlt with IRQs briefly unmasked (the
/// consolidated `idle_wait`: sti;hlt;cli — the tick fires and re-arms,
/// a wake's enqueue IPIs the idle CPU with 0xF1, and the loop re-pops).
///
/// 05-24 (the aarch64 339036f port): the loop runs with IRQs MASKED
/// from entry (the `mask_irq` below), and each iteration's top
/// publishes the proc this CPU just left (`release_left_proc` — the
/// kstack-ownership handoff) and frees any proc this CPU exited
/// (`reap_moribund` — the deferred moribund reap) BEFORE the next
/// pick, so no publish or free ever runs while the CPU still stands on
/// the proc's kstack.
///
/// 14-06 root cause this shape closes: the loop ONCE had a second arm
/// — `Resume::Return` — that called trap_return(frame) directly for a
/// fresh fork's first entry.  trap_return diverges (it never
/// returns), so that arm left SCHED_CONTEXT holding the LAST
/// Switch-arm save — a save whose saved sp/return-address slot the
/// scheduler's own continuation had already popped and reused (the
/// next pick_next call lands its return address on exactly that
/// slot).  The next blocked proc's swtch-to-SCHED_CONTEXT then re-
/// entered the loop at the STALE save: the ret popped a reused slot
/// and the match read its discriminant from whatever RAX carried —
/// execution went wild with corrupted stack locals, producing the
/// chain's deterministic "lying panic" right after init's first block
/// (different panic message per build layout, self-contradictory
/// values — cold-block-merged panic entries under a garbage register
/// state; the truncated prints were the wild path landing inside the
/// console lock's usage).  Now EVERY resume rides the swtch arm —
/// fresh forks enter via the first_entry trampoline seeded into their
/// context at fork time — so each resume re-saves this CPU's
/// sched_context and every sched() re-entry lands on a CURRENT save.
pub(crate) fn sched_loop() -> ! {
    // The scheduler contract: this loop runs with IRQs MASKED.  Most
    // callers are already masked (a trap entry, sched()'s swtch from
    // IRQ-masked syscall context, the AP trampoline's cli), but the
    // dev_churn boot context reaches `enter_sched_loop_from_boot` with
    // IF=1 (main's sti precedes the churn bootstrap) — and an IRQ
    // taken inside the pick_next→swtch handoff would run the tick on
    // the Mach scheduler stack with a stale current_proc (the aarch64
    // secondary_main class: an IRQ in the handoff window rewrote the
    // CPU's live-frame record from the scheduler stack).  Mask
    // defensively so the contract holds however this CPU entered; the
    // idle arm's `idle_wait` is the one deliberate unmask window.
    crate::trap::mask_irq();
    static SCHED_ACTIVITY: AtomicU64 = AtomicU64::new(0);
    let mut last_activity = SCHED_ACTIVITY.load(Ordering::Relaxed);
    let mut all_blocked = 0u32;
    loop {
        // Publish the proc this CPU just left (sched/reschedule/
        // moribund swtch): clear its kstack-ownership token and, for a
        // preempted proc, re-enqueue it.  Runs on the Mach scheduler
        // stack — after the CPU has left the proc's kstack — which is
        // the whole point of the handoff rule (see reschedule's doc).
        release_left_proc();
        // Free any proc this CPU exited since the last iteration (the
        // deferred moribund reap, 05-24) — the hand-off swtch already
        // moved this CPU off the boot table
        // (leave_proc_table).
        reap_moribund();
        let picked = pick_next();
        if picked.is_some() {
            // A context switch (`#c/sysstat`): this cpu takes a proc to run.
            port::smp::count(port::smp::CpuEvent::ContextSwitch);
            last_activity = SCHED_ACTIVITY.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            all_blocked = 0;
        }
        match picked {
            // SAFETY: sched_context() is seeded (its own per-CPU
            // discipline); ctx names the picked proc's
            // PROC_TABLE-resident saved context (a mid-syscall block's
            // sched() save, a preempt park's save, or the fork-seeded
            // first_entry trampoline).  The pointer left the lock with
            // the proc Running and its kstack token set under it
            // (pick_next's Ready check filtered the stale entries): only
            // the CPU that runs a proc can exit it, and only that CPU
            // sweeps its slot — after the swtch that follows here.
            Some(ctx) => unsafe { swtch::swtch(&mut *sched_context(), &*ctx) }
            None => {
                let act = SCHED_ACTIVITY.load(Ordering::Relaxed);
                if act != last_activity {
                    last_activity = act;
                    all_blocked = 0;
                } else {
                    all_blocked += 1;
                }
                if all_blocked == 200_000 && crate::debugflags::take_wedge_dump() {
                    println!("wedgedbg: fully idle — dumping (pipe-RPC wedge shape)");
                    dump_proc_states();
                }
                // The consolidated idle-wait primitive (briefly
                // unmasked hlt — the tick fires and re-arms, and a
                // wake's enqueue IPI (0xF1) wakes an idle CPU out of
                // the halt without waiting for the next tick).
                crate::trap::idle_wait();
            }
        }
    }
}

/// gatedbg: one wire line per live proc — the wedge autopsy.  Holds
/// PROC_TABLE while printing (PROC_TABLE -> Console is the documented
/// nesting order; reschedule's switch print is the precedent).
pub(crate) fn dump_proc_states() {
    let mounts = port::devmnt::debug_mount_snapshots();
    let run_queued = RUN_QUEUES.queued_pids(port::smp::num_online_cpus());
    let online = port::smp::num_online_cpus();
    println!(
        "wedgedbg: ticks={} cpus={} dump_cpu={}",
        port::smp::ticks(),
        online,
        port::smp::current_cpu_id()
    );
    for cpu in 0..online.min(port::smp::MAX_CPUS) {
        if let Some(name) = port::mcslock::debug_spin_lock(cpu) {
            println!("wedgedbg: spin cpu={cpu} lock={name}");
        }
    }
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    for p in table.procs.iter().flatten() {
        if p.state == ProcState::Moribund {
            continue;
        }
        let name = p.name_str();
        // 14-06 cycle 3 kept in spirit: the dump exists to diagnose
        // wedges, so it must not be the thing that crashes first.  The
        // parent is a ParentRef now — a pid and a table slot, read off
        // the locked payload, never a pointer to follow — so a corrupt
        // one cannot take the dump down with it.
        let parent = p.parent.map_or((0, 0), |id| (id.pid, usize::from(id.slot)));
        let argv_str = core::str::from_utf8(&p.argv).unwrap_or("?");
        let run_queued = run_queued.contains(&p.pid);
        let mut on_cpu_id = None;
        for cpu in 0..online.min(port::smp::MAX_CPUS) {
            if crate::smp::cur_kstack_of(cpu) == Some(kstack_id(p)) {
                on_cpu_id = Some(cpu);
            }
        }
        println!(
            "wedgedbg: pid={} state={} on_cpu={} cpu={:?} run_queued={} cons_wait={} blocked_in_kernel={} sleep_until={} name={} parent={} (slot {}) argv={}",
            p.pid,
            state_name(p.state),
            p.on_cpu.load(Ordering::Acquire),
            on_cpu_id,
            run_queued,
            p.cons_waiting,
            p.blocked_in_kernel,
            p.sleep_until,
            name,
            parent.0,
            parent.1,
            argv_str
        );
        if p.blocked_in_kernel {
            println!(
                "wedgedbg: wait pid={} syscall={}({}) rendez_tag={:?}",
                p.pid,
                crate::syscall::syscall_name(p.syscall_nr),
                p.syscall_nr,
                p.rendez_wait_tag
            );
        }
        if let Some(note) = port::mcslock::debug_park_note(p.pid) {
            println!("wedgedbg: park pid={} note={note}", p.pid);
        }
    }
    for mnt in &mounts {
        println!(
            "wedgedbg: mnt id={} mount_count={} read_timeout_ms={} queued={} reader_busy={} writer_busy={} callback_pump_busy={} tx_pending={}",
            mnt.id,
            mnt.mount_points.len(),
            mnt.read_timeout_ms,
            mnt.queue.len(),
            mnt.reader_busy,
            mnt.writer_busy,
            mnt.callback_pump_busy,
            mnt.tx_pending
        );
        for point in &mnt.mount_points {
            println!(
                "wedgedbg: mnt-mount id={} point={}",
                mnt.id,
                core::str::from_utf8(point).unwrap_or("?")
            );
        }
        for slot in &mnt.queue {
            println!(
                "wedgedbg: mnt-rpc tag={} request_type={} owner_pid={} age_ms={} effective_timeout_ms={} send_complete={}",
                slot.tag,
                slot.request_type,
                slot.owner_pid,
                slot.age_ms,
                slot.effective_timeout_ms,
                slot.send_complete
            );
        }
        if let Some(pipe) = &mnt.pipe {
            println!("wedgedbg: pipe id={} qref={:?}", pipe.id, pipe.qref);
            for (side, queue) in pipe.queues.iter().enumerate() {
                println!(
                    "wedgedbg: pipe-queue side={} queued={} hungup={} closed={} waiters={:?} writers={:?}",
                    side,
                    queue.queued,
                    queue.hungup,
                    queue.closed,
                    queue.waiters,
                    queue.writers
                );
            }
        }
    }
    drop(table);
    drop(mounts);
    drop(run_queued);
}

/// Pop the next pid off this CPU's run queue (stealing a neighbor's
/// when empty — `RUN_QUEUES.pop_or_steal`, SMP-11), resolve it under
/// PROC_TABLE, and apply the full switch as one PROC_TABLE-locked step
/// (state, on_cpu, current-proc pointer, TSS rsp0, cur_kstack,
/// cur_frame, CR3) so the resumed proc's return path reads its OWN
/// frame, never the previous proc's.  Returns the proc's saved kernel
/// context — every resume (mid-syscall block, preempt park, or a fresh
/// fork's first_entry trampoline) rides sched_loop's ONE swtch arm.
/// None when every queue is empty (or every candidate is kstack-owned
/// by a sibling — the cycle guard) — the caller's idle arm then hlt's;
/// a wake's enqueue IPIs an idle CPU with 0xF1.
///
/// Stale entries are skipped, never fatal: a pid whose proc is no longer
/// Ready (already Running on a CPU — e.g. pid 1 claimed by
/// activate_first, which leaves its exec_into queue entry behind by
/// design; or unwound to Moribund mid-rfork) carries a stale entry that
/// the state check filters.  An `on_cpu` entry (05-24: a proc whose
/// kstack a sibling CPU has not released yet — the sched()-window wake)
/// is requeued, never started, and the debug tripwire panics if another
/// CPU's `cur_kstack` still names the candidate's stack.  The converse
/// never happens: Ready ⟺ enqueued (every Ready transition routes
/// through enqueue_ready), so a genuinely Ready proc always has an
/// entry to be found by.
///
/// The FIFO-per-CPU pop preserves the local ordering the old table scan
/// had (a proc that blocks via sched() REMAINS this CPU's current proc
/// while the sched loop runs, and its wake enqueues it — the pop finds
/// it; the old skip-current scan bug of the cons read path has no
/// analogue here).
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

fn pick_next() -> Option<*mut swtch::Context> {
    let my_cpu = port::smp::current_cpu_id();
    let num = port::smp::num_online_cpus();
    let mut first_skipped: Option<u64> = None;
    loop {
        let pid = RUN_QUEUES.pop_or_steal(my_cpu, num)?;
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(p) = table.procs.iter_mut().flatten().find(|q| q.pid == pid) else {
            continue; // stale entry: the proc unwound to Moribund mid-rfork
        };
        if p.state != ProcState::Ready {
            continue; // stale entry: already Running/picked elsewhere
        }
        if p.on_cpu.load(Ordering::Acquire) {
            // The kstack-ownership token (05-24): a CPU still owns this
            // proc's kernel stack (it has not reached its sched-loop
            // release yet — the sched() window's waker raced its
            // swtch).  NEVER start it here; requeue and try another.
            // Two racing picks of the same proc would be caught by the
            // tripwire below failing, but the token makes it impossible
            // by construction (the aarch64 HVF -smp 2 fork/exec-sweep
            // fix, ported).
            if owned_pick_give_up(&mut first_skipped, pid) {
                // Cycled every queue; this proc's owner will release it
                // (and its release's enqueue may IPI this cpu) — idle
                // instead of spinning on the same entry.
                enqueue_ready(pid);
                return None;
            }
            enqueue_ready(pid);
            continue;
        }
        // Tripwire: no OTHER cpu may still name this proc's kernel
        // stack.  `on_cpu` is the authoritative token (checked above);
        // this cross-check catches a publish path that forgot the token
        // — the exact pre-port shape, where `reschedule` enqueued a
        // proc while its cpu was still on the stack.  The per-CPU
        // records are written under PROC_TABLE (activate_first/
        // pick_next) and cleared under it (release_left_proc), so a
        // read under the lock is a consistent snapshot.  Compiled out
        // in release, like aarch64's.
        #[cfg(debug_assertions)]
        {
            let n = num.min(crate::smp::MAX_CPUS);
            let mut c = 0;
            while c < n {
                if c != my_cpu && crate::smp::cur_kstack_of(c) == Some(kstack_id(p)) {
                    panic!(
                        "sched: pid {} picked while cpu {c} still names its kernel stack (top page {:#x}) — two cpus on one kstack (a preempt/block publish raced the stack handoff)",
                        p.pid,
                        kstack_id(p)
                    );
                }
                c += 1;
            }
        }
        p.state = ProcState::Running;
        p.on_cpu.store(true, Ordering::Release);
        set_current_proc(p);
        set_tss_rsp0(p.kstack_top as u64);
        write_curkstack(kstack_id(p));
        write_curframe(p.frame);
        p.blocked_in_kernel = false;
        // Install: the proc's saved user FPU/SSE state goes live (every
        // path into the sched loop parked or dropped the previous one).
        crate::fpu::install(&mut p.fpsave);
        // CR3 last (reschedule's ordering note): the frame pointer is
        // dereferenced only after the lock drops, under this table.
        switch_cr3(p.pml4_pa);
        // The preemption evidence: release_left_proc stored the
        // preempted proc's pid when it published this switch's source.
        // PROC_TABLE → Console is the documented nesting order.
        let from = crate::dat::this_mach().sched_from.swap(0, Ordering::Relaxed);
        if from != 0 && from != p.pid && switch_marker_logged() {
            println!("sched: switch {from}->{}", p.pid);
        }
        return Some(&mut p.context as *mut swtch::Context);
    }
}

/// pick_next's on_cpu refusal cycle guard (05-24 — factored pure for
/// the host pin): an `on_cpu` proc is requeued, never started; the
/// guard records the FIRST refused pid, and a SECOND refusal of that
/// same pid (this CPU cycled every queue and the owner still has not
/// released the kstack token) ends the pick — the caller idles (the
/// owning CPU's release re-enqueues, and that enqueue may IPI this CPU)
/// instead of spinning on the same entry.  Returns true when the pick
/// must stop.
fn owned_pick_give_up(first_skipped: &mut Option<u64>, pid: u64) -> bool {
    if *first_skipped == Some(pid) {
        return true;
    }
    *first_skipped = first_skipped.or(Some(pid));
    false
}

/// EXITS's tail: the Moribund current proc never runs again — switch
/// into the scheduler context with no wake path.  The swtch save
/// writes only the PROC_TABLE-resident context struct (never the
/// kstack).  05-24: the kstack/PML4 pages are NOT freed before this
/// call anymore — exit_tail recorded them on this CPU's
/// `Mach::moribund_reap` slot (`defer_root_kstack_reap`), and the sched
/// loop's `reap_moribund` frees them after this swtch, once the CPU
/// stands on its Mach scheduler stack (the aarch64 deferred-reap port:
/// a sibling CPU's allocator could otherwise recycle a kstack page
/// while this CPU still runs on it up to the swtch).  Diverges.
pub fn sched_from_moribund() -> ! {
    let cur = current();
    // SAFETY: sched_context()'s seed-once discipline; the moribund
    // proc's context is PROC_TABLE-resident and its kstack stays mapped
    // until the sched loop's deferred reap (the swtch save writes only
    // the context struct regardless).
    unsafe {
        let ctx = sched_context();
        if let Some(mut cur) = cur {
            // The dead proc's live FPU/SSE state is dropped, unsaved.
            crate::fpu::discard(&mut cur.fpsave);
            // The dead proc's table leaves CR3 first: its root page is
            // freed by the reap this swtch hands over to.
            leave_proc_table();
            swtch::swtch(&mut cur.context, &*ctx);
        }
    }
    unreachable!("sched: moribund process resumed");
}

/// Non-RFPROC rfork's namespace-group half (9k sysproc.c's non-RFPROC
/// branch): the CALLER's group becomes a fresh deep COPY when `copy`
/// is set (RFNAMEG) or a fresh EMPTY group otherwise (RFCNAMEG).
pub fn rfork_namespace_split(proc: &mut Proc, copy: bool) {
    let next = {
        let node = LockNode::new();
        let old = proc.pgrp.lock(&node);
        if copy { old.deep_copy() } else { old.new_inheriting() }
    };
    proc.pgrp = Arc::new(Lock::new("pgrp", next));
}

/// Non-RFPROC rfork's env-group half: the CALLER's group becomes a
/// fresh deep COPY when `copy` is set (RFENVG) or fresh EMPTY
/// otherwise (RFCENVG).
pub fn rfork_env_split(proc: &mut Proc, copy: bool) {
    let next = if copy {
        let node = LockNode::new();
        proc.env_group.lock(&node).deep_copy()
    } else {
        EnvGroup::new()
    };
    proc.env_group = Arc::new(Lock::new("env", next));
}

/// devenv's current-group hook: the CURRENT proc's env-group handle.
pub fn current_env_group() -> Option<Arc<Lock<EnvGroup>>> {
    Some(current()?.env_group.clone())
}

/// devpipe's block/wake hooks (the port crate cannot see PROC_TABLE,
/// so these are injected at boot).
///
/// The calling proc's pid (waiter registration).
pub fn pipe_current_pid() -> u64 {
    current().expect("devpipe op with no current process").pid
}

/// Park the calling proc mid-syscall until a pipe write/close wakes it.
pub fn pipe_block_current() {
    sched();
}

/// Wake the procs blocked on a pipe queue (devpipe's write/close calls
/// with the queue's waiter list): the wake critical section per pid —
/// wake_pending published (Release) and Blocked → Ready + run-queue
/// enqueue under PROC_TABLE (blocked_in_kernel stays set — the sched
/// loop resumes them via swtch, the post_wait_record pattern).  The
/// port-side caller ran `port::smp::prepare_block()` and registered the
/// pid under the Pipe lock before dropping it (the devpipe SMP-03
/// contract).  PROC_TABLE-brief.
pub fn pipe_wake(pids: &[u64]) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if pids.contains(&p.pid) {
            wake_locked(p);
        }
    }
}

/// Park a contending mount RPC for one tick before retrying.
#[cfg(dev_exec)]
pub fn mnt_contention_wait() {
    {
        let mut cur = current().expect("mnt contention wait with no current process");
        cur.sleep_until = crate::platform::q35::timer::ticks() + 1;
    }
    sched();
}

/// Timed sleep for a kernel process or blocking kernel path (`MEM-20`,
/// plan 17-02): park for at least `ms` milliseconds on the 1 kHz q35 tick
/// (1 ms/tick, minimum 1 tick), wakeable early via [`pipe_wake`].
pub fn kproc_sleep_ms(ms: u64) {
    #[cfg(dev_exec)]
    {
        port::smp::prepare_block();
        let delta_ticks =
            ms.div_ceil(crate::platform::q35::timer::TICK_MS).max(1);
        let deadline = crate::platform::q35::timer::ticks().saturating_add(delta_ticks);
        if let Some(mut cur) = current() {
            cur.sleep_until = deadline;
        }
        sched();
    }
    #[cfg(not(dev_exec))]
    {
        let _ = ms;
        sched();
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

/// The one shared empty fd group (lazily built at the first exit).
static EMPTY_FDGROUP: Lock<Option<Arc<Lock<FdGroup<MAX_FDS>>>>> = Lock::new("emptyfdgrp", None);

/// The fd-group release (the donor's closefgrp), shared by the exit
/// sweep and the bare rfork split: swap the group in `slot` for `fresh`
/// and, only when this holder was the old group's LAST sharer, drain
/// every occupied slot and hand each chan to `close` (namec::close_chan
/// — devpipe's open-count decrement, devmnt's clunk_if_last).  The close
/// dispatch runs AFTER the group lock drops (the fdgrp leaf-lock rule; a
/// close can block).  A non-last sharer only gives up its reference.
///
/// 19-10 cont 6: the drained chans are consumed ONE at a time — a close
/// under a BORROW would pin every duplicate of the same server fid
/// inside the batch, so clunk_if_last would never see the last ref (the
/// donor closefgrp's nil-the-slot-then-cclose cascade).  A RETURNING
/// function on purpose (17-02 #44): exit_tail diverges, so a local it
/// held — the detached Arc above all — would never drop.
///
/// `Arc::into_inner` lets exactly one simultaneous final owner drain the
/// table. Testing `strong_count` before dropping could leave both sharers
/// seeing a peer, so neither closes the pipe ends.
pub(crate) fn release_fd_group(
    slot: &mut Arc<Lock<FdGroup<MAX_FDS>>>,
    fresh: Arc<Lock<FdGroup<MAX_FDS>>>,
    mut close: impl FnMut(&Chan),
) {
    let detached = core::mem::replace(slot, fresh);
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
/// release the old handle exactly as an exit does (release_fd_group).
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

/// The exit sweep's shared EMPTY env group (the RFCENVG-fresh shape).
pub fn empty_env_group() -> Arc<Lock<EnvGroup>> {
    let node = LockNode::new();
    let mut guard = EMPTY_ENVGROUP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("env", EnvGroup::new())));
    }
    guard.as_ref().unwrap().clone()
}

static EMPTY_ENVGROUP: Lock<Option<Arc<Lock<EnvGroup>>>> = Lock::new("emptyenvgrp", None);

/// The exit sweep's shared EMPTY rendezvous group (the RFREND-fresh
/// shape).
pub fn empty_rendez_group() -> Arc<Lock<RendezGroup>> {
    let node = LockNode::new();
    let mut guard = EMPTY_RENDEZGROUP.lock(&node);
    if guard.is_none() {
        *guard = Some(Arc::new(Lock::new("rendez", RendezGroup::new())));
    }
    guard.as_ref().unwrap().clone()
}

static EMPTY_RENDEZGROUP: Lock<Option<Arc<Lock<RendezGroup>>>> = Lock::new("emptyrgrp", None);

/// Release group handles before the scheduler reaps the process slot. Close
/// mount channels for the last namespace holder. Drop slash and dot without
/// dispatching a blocking clunk during teardown; the server can retain those
/// fids until it exits.
pub fn sweep_husk_payloads(proc: &mut Proc) {
    // A mount's attach fid can carry a window reference. Dropping the Arc alone
    // never sends Tclunk; close each Chan after releasing the group lock.
    if Arc::strong_count(&proc.pgrp) == 1 {
        let chans = {
            let node = LockNode::new();
            proc.pgrp.lock(&node).take_mount_chans()
        };
        for c in chans {
            port::namec::close_chan(&c);
        }
    }
    proc.pgrp = empty_pgrp();
    proc.env_group = empty_env_group();
    proc.rgrp = empty_rendez_group();
    let _ = proc.slash.take();
    let _ = proc.dot.take();
}

/// devproc-lite's write hook: append the note to the ADDRESSED pid's
/// queue — no broadcast, no group semantics.  Delivery happens at the
/// target's next return-to-ring-3 boundary.
pub fn post_note(pid: u64, msg: &[u8]) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    push_note(p, msg)
}

/// The donor statename string for a ProcState.
fn state_name(s: ProcState) -> &'static str {
    match s {
        ProcState::Ready => "Ready",
        ProcState::Running => "Running",
        ProcState::Blocked => "Blocked",
        ProcState::Moribund => "Moribund",
    }
}

/// devproc's root-listing hook: the LIVE (non-Moribund) pids.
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

/// devproc's per-pid info hook: the status/args data, LENT — the name
/// and the arguments are this proc's own, good only inside the call
/// (PROC_TABLE is held meanwhile), so a `ps` line copies them out and
/// clones nothing.  False for a missing or Moribund pid (the donor's
/// Eprocdied shape — devproc maps it to "no such process").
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
/// ring 3 exits whatever handler it has.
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

/// devproc's ctl hook: record the "pri N" write on the ADDRESSED pid.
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

/// Record `private` on the addressed pid. Reject missing or moribund targets.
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

/// The note-queue append shared by post_note (per-pid) and the note-group post:
/// Moribund targets and full queues are skipped per the donor's
/// postnote failure shape.  A Blocked target is READIED (the donor
/// postnote's ready(p)): the note must reach a proc parked in an
/// indefinite device read — the read's loop re-runs on wake, sees the
/// pending note, and errors "interrupted" (the note-interruptible
/// blocking-IO contract; without the wake, a kill note to a parked
/// reader sits queued forever and the reader's session never tears
/// down — the 19-08 session-exit variance).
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
/// restarts at the frozen ring-3 boundary.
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

/// devcons's DEL path — post a note to the note GROUPS of the given
/// reader pids.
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

/// The calling proc's pid (devcons's `current` hook).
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
    port::devcap::issuer_image(b"amd64",source.backing.file_len(),|off,buf|source.read_at(off,buf)).unwrap_or(false)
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

/// devcons's block hook: park the calling proc in its cons read until
/// the tick's cons_input_wake readies it (input pending).  The
/// register-then-block order cannot lose a wake: cons_waiting
/// is set before sched(), and cons_input_wake's PROC_TABLE critical
/// section publishes wake_pending + the Ready transition against it —
/// sched()'s flag consume under the same lock either sees a wake that
/// landed mid-window (returns without sleeping) or blocks first and is
/// readied.  The flag clears on resume — the reader's post-wake drain
/// re-checks the ring regardless (a spurious wake re-blocks).
pub fn cons_block_current() {
    let mut cur = current().expect("cons read with no current process");
    cur.cons_waiting = true;
    sched();
    // Resumed inside the syscall handler by the sched loop's swtch; this
    // proc is current again (the blocked_in_kernel resume path).
    cur.cons_waiting = false;
    if cur.freeze_interrupt.swap(false, Ordering::AcqRel) {
        cur.freeze_restart = true;
    }
}

/// The tick's cons wake: ready every cons-waiting Blocked proc — the
/// caller (timer.rs) has already seen the 16550 RX ring non-empty via
/// the locked peek.  PROC_TABLE from tick (trap) context is the
/// reschedule() precedent: the lock is IRQ-safe (IrqSpinLock, rank 50)
/// and only ever held briefly.  wake_locked publishes wake_pending even
/// for a cons-waiting proc caught mid-block-window (still Running), so
/// its sched() returns without parking (SMP-03, Pitfall 4).
pub fn cons_input_wake() {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut().flatten() {
        if p.cons_waiting {
            wake_locked(p);
        }
    }
}

/// Non-RFPROC rfork(RFNOTEG)'s note-group half: the CALLER joins a
/// fresh note group.
pub fn rfork_noteg_split(proc: &mut Proc) {
    proc.noteid = NEXT_NOTEID.fetch_add(1, Ordering::Relaxed);
}

/// Non-RFPROC rfork(RFREND)'s rendezvous-group half: the CALLER joins
/// a fresh empty group.
pub fn rfork_rendez_split(proc: &mut Proc) {
    proc.rgrp = Arc::new(Lock::new("rendez", RendezGroup::new()));
}

/// The rendezvous wake half: the sleeper named by `pid` is handed the
/// waker's value and readied.  Caller MUST already have taken the
/// sleeper entry off its group.  The PROC_TABLE idiom
/// (post_wait_record's shape): table-resident procs, briefly locked,
/// never from IRQ context (the syscall handler is the only caller).
/// rendval is written in the SAME critical section as the wake_pending
/// publish + Blocked→Ready transition, so the woken (or
/// about-to-block, flag-consuming) sleeper reads a fully-written value
/// after its sched()'s lock acquire pairs with this section's release.
pub fn rendez_wake(pid: u64, value: u64) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
        return; // died between the park and the wake
    };
    p.rendval = value;
    wake_locked(p);
}

/// Exit-time rendezvous sweep: a killed/exited sleeper must never
/// linger as a wake target in its group.
pub fn rendez_remove(proc: &mut Proc) {
    let rgrp = proc.rgrp.clone();
    let node = LockNode::new();
    rgrp.lock(&node).remove_pid(proc.pid);
}

/// The tick's timeout sweep: per proc, the ALARM expiry arm runs FIRST
/// (posting the "alarm" note and disarming), THEN the sleep wake arm
/// readies a Blocked sleeper whose deadline passed OR whose note_queue
/// is non-empty.
///
/// SMP-03 (Pitfall 4): the expiry condition is evaluated REGARDLESS of
/// the proc's state — a sleeper caught mid-block-window (still Running,
/// its sched() not yet under this lock) gets `wake_pending` published
/// (Release) without the Ready transition, so its sched() consumes the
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
            if p.frozen.load(Ordering::Acquire) != 0
                && p.blocked_in_kernel
                && p.state == ProcState::Blocked
            {
                p.freeze_interrupt.store(true, Ordering::Release);
                p.wake_pending.store(true, Ordering::Release);
                p.state = ProcState::Ready;
                enqueue_ready(p.pid);
            } else {
                wake_locked(p);
            }
        }
    }
}

/// devdup/devsrv's fd resolver hook: the CALLING proc's fd N as a
/// reference clone.
pub fn current_fd_resolve(fd: u64) -> Option<Chan> {
    current()?.fd_ref_clone(fd)
}

/// devdup's listing hook: the CALLING proc's open fds as (fd, mode)
/// pairs.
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
/// critical section, paired with the parent's sched() flag-consume +
/// Blocked-set under the same lock — so an AWAITing parent either
/// consumes the flag and re-checks (finding the record) or is readied
/// here.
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
/// `sched` consumes it under the lock.  A note is answered before the wait
/// is taken again, as every blocking loop's is; a process does not wait
/// for itself (the donor's would sleep for ever).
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
        sched();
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

/// Create a child with a private PML4 and kernel stack. `rfork_copy` selects
/// shared mappings and groups from the flags. Seed AX = 0 in the child's
/// frame and enqueue it only after setup succeeds. The parent receives the
/// child's pid.
pub fn rfork_clone(parent: &mut Proc, frame: &Ureg, flag: u64, child_sp: Option<usize>) -> Result<u64> {
    // A member's fork is a join (`FAMILY_JOINS`): the gate is held from
    // before the parent's mappings and break are read, to after the child
    // is in the family — no arm moves either meanwhile.  The parent that
    // founds a family takes none: it is in no family until the copy is
    // done, so no arm holds it.
    let _join = parent.rfmem_family.is_some().then(rfmem_join_enter);
    let nowait = flag & RFNOWAIT != 0;
    let name = {
        core::str::from_utf8(&parent.name).unwrap_or("fork")
    };
    let mut child = new_user_proc(name)?;
    // The copy is in flight from here to the child's enqueue: the pager
    // keeps the heavy floor the fork began with meanwhile
    // (`swap_arch::FORK_IN_FLIGHT`).
    let _fork = crate::swap_arch::ForkInFlight::enter(parent.pid, parent.mapping_log.len());

    // Everything from here is fallible, and the child is already
    // PROC_TABLE-resident.  A mid-copy Err that just returned would
    // leave the half-built child Runnable in the table — unwind
    // instead: mark Moribund, free the pages already copied, then the
    // PML4, the kstack and the table slot by what the child recorded.
    let undo = flag & RFSTACK != 0;
    let prev_stack_shared = parent.stack_shared;
    let prev_at_shared = undo.then(|| {
        parent
            .segments
            .as_ref()
            .and_then(|s| s.attached.iter().find(|seg| seg.contains(frame.sp as usize)))
            .map(|seg| seg.shared)
    });
    let had_rfmem_family = parent.rfmem_family.is_some();
    if let Err(msg) = rfork_copy(parent, &mut child, frame, flag, child_sp) {
        if undo {
            rfstack_undo(parent, frame.sp as usize, prev_stack_shared, prev_at_shared.flatten());
        }
        if (flag & RFMEM != 0) && !had_rfmem_family {
            crate::swap_arch::fork_rfmem_undo(parent);
        }
        return Err(unwind_unrun_child(child, msg));
    }
    // The copy succeeded — under RFMEM the pair now co-owns the shared
    // Data/Bss pages: record the family membership.
    if flag & RFMEM != 0 {
        rfmem_join(parent, &mut child);
    }
    // The child starts with the parent's user FPU/SSE state — the live
    // registers when the parent owns them (it is on the CPU in its own
    // rfork syscall), its fpsave otherwise; the child is off the CPU, so
    // the copy lands in its fpsave, which its first install restores.
    child.fpsave = crate::fpu::snapshot(&parent.fpsave);
    // An RFNOWAIT child posts no wait record at EXITS and is never
    // reaped by AWAIT, so it must not count toward the parent's AWAIT
    // block-vs-"no children" pivot.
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

/// `rfork_clone`'s mid-construction unwind (17-01, the WR-03 OOM-release
/// family): the child is marked Moribund, the pages already copied go
/// back, then the PML4 page and the kernel-stack slot by what the child
/// recorded — in place, since a never-run child's pages are nobody's
/// live state — and its table slot with them.  This child
/// never reaches a CPU's deferred reap, so its slot is given back here,
/// on the CPU that built it: the child was never enqueued, and no other
/// CPU so much as knows its pid.  The guard is consumed; nothing may
/// reach the child through it after this.
fn unwind_unrun_child(mut child: ProcGuard, msg: &'static str) -> &'static str {
    child.state = ProcState::Moribund;
    // The child is mid-construction and was never enqueued, so nobody
    // else can be in its log: taken and dropped on this CPU.
    let log = child.mapping_log.take();
    log.for_each(|rec| {
        if release_user_page(rec.phys as u64) {
            if rec.size == port::mem::PAGE_SIZE_2M {
                free_phys_block(rec.phys as u64);
            } else {
                free_phys_page(rec.phys as u64);
            }
        }
    });
    drop(log);
    crate::swap_arch::release_proc_spaces(&mut child);
    for pa in core::mem::take(&mut child.mapping_tables) {
        free_phys_page(pa);
    }
    child.free_root_table_and_kstack();
    let dead = (child.table_slot, child.pid);
    // The guard is not touched from here on (it has no Drop to run): the
    // slot is emptied while the handle still exists, on this CPU alone.
    free_dead_slot(dead.0, dead.1);
    msg
}

/// RFMEM's share arm, for one parent mapping: no copy — the parent's PA
/// maps straight into the child's table at the same VA, the sharer count
/// records the second user, and the child's log gets the record.
pub(crate) fn rfork_share_mapping(child: &mut Proc, rec: &MappingRecord) -> Result<()> {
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
    if rec.size == port::mem::PAGE_SIZE_2M {
        let (created, replaced_pt) =
            pml4_map_user_2m(child.pml4_pa, rec.va, rec.phys as u64, rec.kind.pte())
                .map_err(|_| "rfork: child shared 2m map failed")?;
        for c in created.into_iter().flatten() {
            child.mapping_tables.push(c);
        }
        if let Some(pt) = replaced_pt {
            if let Some(pos) = child.mapping_tables.iter().position(|&p| p == pt) {
                child.mapping_tables.swap_remove(pos);
            }
            free_phys_page(pt);
        }
        for i in 0..port::palloc::FRAMES_PER_BLOCK {
            let pva = rec.va + i * PAGE_SIZE_4K;
            if let Some(old) = child.mapping_log.get(pva)
                && old.size == PAGE_SIZE_4K
            {
                child.mapping_log.remove(pva);
                if release_user_page(old.phys as u64) {
                    free_phys_page(old.phys as u64);
                }
            }
        }
        share_user_page(rec.phys as u64);
        if child.mapping_log.insert(*rec).is_err() {
            pml4_unmap_user_2m(child.pml4_pa, rec.va);
            if release_user_page(rec.phys as u64) {
                free_phys_block(rec.phys as u64);
            }
            return Err("rfork: child mapping record failed");
        }
        return Ok(());
    }
    let created = pml4_map_user(child.pml4_pa, rec.va, rec.phys as u64, rec.kind.pte())
        .map_err(|_| "rfork: child shared map failed")?;
    for c in created.into_iter().flatten() {
        child.mapping_tables.push(c);
    }
    share_user_page(rec.phys as u64);
    // MEM-15/D-14: an RFMEM-shared Data/Bss page is writable by two
    // procs and must never be dropped by the evictor — mark any cached
    // copy dirty (aarch64's RFMEM dirty-marking rule).
    if let Some(cache) = crate::pagealloc::page_cache() {
        cache.mark_data_dirty(PhysAddr::new(rec.phys as u64));
    }
    if child.mapping_log.insert(*rec).is_err() {
        pml4_unmap_user(child.pml4_pa, rec.va);
        if release_user_page(rec.phys as u64) {
            free_phys_page(rec.phys as u64);
        }
        return Err("rfork: child mapping record failed");
    }
    Ok(())
}

/// RAII frame pin holding a parent page resident across `alloc_phys_page()`
/// and `copy_nonoverlapping` inside `rfork_copy_mapping` so neither the
/// background pager nor self-reclaim can evict/recycle the source frame
/// underneath the copy.
struct FramePin(Option<u64>);

impl FramePin {
    fn pin(pa: u64) -> Self {
        if crate::pagealloc::pin_frame(pa).is_ok() {
            Self(Some(pa))
        } else {
            Self(None)
        }
    }
}

impl Drop for FramePin {
    fn drop(&mut self) {
        if let Some(pa) = self.0 {
            let _ = crate::pagealloc::unpin_frame(pa);
        }
    }
}

/// How many times a source page is asked for again under the pager before
/// the fork gives up, as a syscall's pin asks again (`usermem::PIN_TRIES`).
const FORK_PIN_TRIES: usize = 4;

/// A source page of the fork — copied into the child, or shared with it —
/// with its frame pinned and the pin confirmed, as a syscall's pin confirms
/// its own (`usermem::pin_page`): the leaf read back present, mapping the
/// frame and unmarked.  The leaf is read before the pin as well.
///
/// The mapping record alone is insufficient: the pager can pass its pin check
/// before the fork takes a pin. Without confirming the leaf, Pass B could
/// commit a pinned victim and fail to return its frame.
///
/// A marked or cleared leaf means the pager has the page: the pager is
/// waited out (every taker holds `PROC_TABLE` from its mark to its clear or
/// its let-go), the page is made resident again by the fault path's own
/// settle, and it is asked for again.  No pin is taken on such a leaf: the
/// pager's commit keeps the record until it frees the frame, and a pin
/// taken in that window is one this arm gives back a moment later — a
/// moment the commit's free can land inside.  With the look after the pin
/// alone, the swap gate under TCG still refused nine frees in 69 runs, each
/// a pin the pager's commit met as the arm gave it back.  `Ok(None)`: the
/// record is gone — the pager committed the page, and the alias arm takes
/// it after the walk.
fn pin_source(parent: &Proc, rec: &MappingRecord) -> Result<Option<FramePin>> {
    use crate::usermem::UserAddressSpace as _;
    for _ in 0..FORK_PIN_TRIES {
        // A stale record is not pinned for: the frame may be another's by now.
        if parent.mapping_log.get(rec.va) != Some(*rec) {
            return Ok(None);
        }
        if !parent.leaf_holds(rec.va, rec.phys as u64) {
            parent.wait_out_the_pager();
            crate::swap_arch::try_cancel_evicting(parent, rec.va);
            continue;
        }
        let pin = FramePin::pin(rec.phys as u64);
        if parent.mapping_log.get(rec.va) != Some(*rec) {
            return Ok(None);
        }
        if parent.leaf_holds(rec.va, rec.phys as u64) {
            return Ok(Some(pin));
        }
        drop(pin);
        parent.wait_out_the_pager();
        crate::swap_arch::try_cancel_evicting(parent, rec.va);
    }
    Err("rfork: the pager kept the page")
}

/// Copy one private mapping through the two kernel aliases, preserving its
/// virtual address and segment kind. RFSTACK and RFMEM select shared mappings
/// before reaching this path.
pub(crate) fn rfork_copy_mapping(parent: &Proc, child: &mut Proc, rec: &MappingRecord) -> Result<()> {
    // The source is pinned with its leaf confirmed BEFORE `alloc_phys_page()`
    // (`pin_source`); a record the pager has committed by then is skipped here
    // — `swap_arch::fork_alias_swapped` aliases it right after the walk.
    let Some(_src_pin) = pin_source(parent, rec)? else {
        return Ok(());
    };
    let pa = alloc_phys_page().map_err(|_| "rfork: page alloc failed")?;
    // (The fresh page is pre-zeroed by the seam; the full-page copy
    // overwrites every byte.)
    // SAFETY: `rec.phys` is pinned and verified still mapped in `parent`; `pa`
    // is a freshly allocated distinct page, so the two 4 KiB pages cannot overlap.
    unsafe {
        let src = phys_ptr_mut(rec.phys as u64);
        let dst = phys_ptr_mut(pa);
        ptr::copy_nonoverlapping(src, dst, PAGE_SIZE_4K);
    }
    drop(_src_pin);
    let created = match pml4_map_user(child.pml4_pa, rec.va, pa, rec.kind.pte()) {
        Ok(created) => created,
        Err(_) => {
            // The copied page was never recorded — free it (the
            // sweep arms' record-or-unwind hygiene, 17-01/WR-03
            // family; the walk freed its own intermediates).
            free_phys_page(pa);
            return Err("rfork: child user map failed");
        }
    };
    for c in created.into_iter().flatten() {
        child.mapping_tables.push(c);
    }
    if child
        .mapping_log
        .insert(MappingRecord::at(rec.va, pa as usize, rec.kind))
        .is_err()
    {
        pml4_unmap_user(child.pml4_pa, rec.va);
        free_phys_page(pa);
        return Err("rfork: child mapping record failed");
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
///   top page, x86_64's Tos page, excepted: a process's own, its
///   thread-local pointer standing in its last eight bytes) — `rfstack_shares_stack`;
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
    crate::swap_arch::fork_rfstack_page_in(parent, stack.as_ref().map(|r| (r.0.start, r.0.end)), running)
}

/// A failed RFSTACK fork's residue in the parent: the child never ran,
/// so the parent holds the pages alone again — the pager may take its
/// stack pages as before, and the segment it runs on is private again
/// (a plain fork copies a private segment; the next RFSTACK one flips
/// it anew).
fn rfstack_undo(
    parent: &mut Proc,
    sp: usize,
    prev_stack_shared: bool,
    prev_at_shared: Option<bool>,
) {
    parent.stack_shared = prev_stack_shared;
    if let (Some(was_shared), Some(segments)) = (prev_at_shared, parent.segments.as_mut())
        && let Some(at) = segments.attached.iter_mut().find(|seg| seg.contains(sp))
    {
        at.shared = was_shared;
    }
}

/// The stack pages an `rfork(RFSTACK)` shares: a `Stack` page that is
/// not x86_64's Tos page, the top page of the stack segment.
fn rfstack_shares_stack(rec: &MappingRecord) -> bool {
    rec.kind == SegKind::Stack && rec.va != crate::exec::USTACKTOP - PAGE_SIZE_4K
}

/// Populate a new child according to the sharing flags and seed its kernel
/// stack with a copy of the parent's Ureg with AX = 0.
fn rfork_copy(
    parent: &mut Proc,
    child: &mut Proc,
    frame: &Ureg,
    flag: u64,
    child_sp: Option<usize>,
) -> Result<()> {
    let nowait = flag & RFNOWAIT != 0;
    let rfmem = flag & RFMEM != 0;
    let rfstack = flag & RFSTACK != 0;
    // RFSTACK first: from here the pager leaves the pages alone, and no
    // in-flight eviction of theirs outlives the next step.
    if rfstack {
        parent.stack_shared = true;
        child.stack_shared = true;
        rfstack_prepare(parent, frame.sp as usize)?;
    }
    // Settle any in-flight Pass A evictions on the parent
    // before walking `mapping_log`, and set up `shared_data_space` on RFMEM
    // before the log walk / RFMEM sweep so swapped Data/Bss pages move cleanly.
    crate::swap_arch::fork_prepare_parent(parent);
    if rfmem {
        crate::swap_arch::fork_rfmem_setup(parent, child)?;
    }
    let _seg_fork_pins = crate::sharedseg::enter_fork_for_segments(parent.segments.as_ref());
    // RFSTACK shares stack mappings below Tos. RFMEM shares Data/Bss; shared
    // attachments retain their frames independently. The log traversal drops
    // PROC_TABLE before the callback, which can allocate. Never overwrite a
    // child record with a second copy and leak its original frame.
    let mut copied = Ok(());
    parent.mapping_log.for_each(|rec| {
        if copied.is_err() {
            return;
        }
        if child.mapping_log.get(rec.va).is_some() {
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
        let result =
            if (rfstack && rfstack_shares_stack(&rec))
                || attached_shared
                || (rfmem && matches!(rec.kind, SegKind::Data | SegKind::Bss))
            {
                match pin_source(parent, &rec) {
                    Err(msg) => Err(msg),
                    Ok(None) => Ok(()),
                    Ok(Some(_pin)) => rfork_share_mapping(child, &rec),
                }
            } else {
                rfork_copy_mapping(parent, child, &rec)
            };
        if let Err(msg) = result {
            copied = Err(msg);
        }
    });
    copied?;
    // No icache maintenance on the copy: x86_64 has coherent
    // instruction fetch for these private pages.

    // The RFMEM sweep: the log walk above shares only PRESENT pages, but
    // under RFMEM every writable page of the image and the heap must end
    // up shared. A partial Data page can contain initialized bytes even
    // when it also covers Bss. Only pure Bss pages start zeroed in both tables.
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
                    // Already shared (resident in the log walk above, or
                    // swapped in the shared `shared_data_space`).
                    va += PAGE_SIZE_4K;
                    continue;
                }
                let kind = parent.segments.as_ref().and_then(|segs| segs.classify(va));
                match kind {
                    Some(SegKind::Data) if parent.text_source.is_some() => {
                        fault::ensure_user_resident(parent, va, va + PAGE_SIZE_4K, false)?;
                        let rec = parent.mapping_log.get(va).expect("the data page is now mapped");
                        rfork_share_mapping(child, &rec)?;
                    }
                    Some(SegKind::Bss) => {
                        let pa = alloc_phys_page().map_err(|_| "rfork: sweep page alloc failed")?;
                        // (Pre-zeroed by the seam.)
                        let created = match pml4_map_user(parent.pml4_pa, va, pa, SegKind::Bss.pte()) {
                            Ok(c) => c,
                            Err(_) => {
                                // The page never published a refcount nor a
                                // record — free it or it leaks.
                                free_phys_page(pa);
                                return Err("rfork: sweep parent map failed");
                            }
                        };
                        for c in created.into_iter().flatten() {
                            parent.mapping_tables.push(c);
                        }
                        let created = match pml4_map_user(child.pml4_pa, va, pa, SegKind::Bss.pte()) {
                            Ok(c) => c,
                            Err(_) => {
                                // The parent's mapping is UNTRACKED (the record
                                // push below never ran) — unmap it and free the
                                // page, mirroring the brk arm's failure hygiene.
                                pml4_unmap_user(parent.pml4_pa, va);
                                free_phys_page(pa);
                                return Err("rfork: sweep child map failed");
                            }
                        };
                        for c in created.into_iter().flatten() {
                            child.mapping_tables.push(c);
                        }
                        let recorded = parent.mapping_log.insert(MappingRecord::at(va, pa as usize, SegKind::Bss)).and_then(
                            |()| child.mapping_log.insert(MappingRecord::at(va, pa as usize, SegKind::Bss)),
                        );
                        if let Err(msg) = recorded {
                            // Drop whichever half was recorded, unmap both,
                            // free the page (the sweep's failure hygiene), and
                            // report.
                            parent.mapping_log.remove(va);
                            child.mapping_log.remove(va);
                            pml4_unmap_user(parent.pml4_pa, va);
                            pml4_unmap_user(child.pml4_pa, va);
                            free_phys_page(pa);
                            return Err(msg);
                        }
                        share_new_user_page(pa, 2);
                    }
                    // Nothing the sweep can hold: no segment covers the page,
                    // or data with no byte source to read.  The page stays
                    // absent, as before the sweep existed.
                    _ => {}
                }
                va += PAGE_SIZE_4K;
            }
        }
    }

    // Fork: alias parent's swapped private pages into
    // `child.private_space` (copy semantics on first touch, zero frames now).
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
    // future faults resolve in the child.
    let cloned_segments = parent.segments.clone();
    {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        child.segments = cloned_segments;
    }
    drop(_seg_fork_pins);
    child.text_source = parent.text_source.clone();
    // The child shares the parent's exec generation: its copied data
    // pages are private PAs, and cache keys must not alias a later
    // exec's fresh image.
    child.exec_gen = parent.exec_gen;

    // The fd GROUP semantics per fork(2): RFCFDG = fresh EMPTY;
    // RFFDG = fresh COPIED slot-by-slot; NEITHER = SHARE the parent's
    // handle (Arc clone).
    child.fd_group = if flag & RFCFDG != 0 {
        Arc::new(Lock::new("fdgrp", FdGroup::new()))
    } else if flag & RFFDG != 0 {
        Arc::new(Lock::new("fdgrp", port::fdgrp::copy_of(&parent.fd_group)))
    } else {
        parent.fd_group.clone()
    };

    // The namespace group: RFNAMEG = fresh COPY; RFCNAMEG = fresh
    // EMPTY; NEITHER = share.
    child.pgrp = if flag & RFCNAMEG != 0 {
        let node = LockNode::new();
        Arc::new(Lock::new("pgrp", parent.pgrp.lock(&node).new_inheriting()))
    } else if flag & RFNAMEG != 0 {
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
    // The env group: the SAME shape.
    child.env_group = if flag & RFCENVG != 0 {
        Arc::new(Lock::new("env", EnvGroup::new()))
    } else if flag & RFENVG != 0 {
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

    // The forkchild frame: a copy of the parent's live Ureg on the
    // CHILD's kernel stack, with ax = 0 (the child's wire result — the
    // aarch64 x0 re-key).  The write rides the child's top kstack page
    // through the kernel alias (the frame VA lives in the CHILD's
    // table — an alias write is the correct edit path from the
    // parent's context).
    let top_pa = child.kstack_pas[KSTACK_PAGES - 1];
    let off = PAGE_SIZE_4K - core::mem::size_of::<Ureg>();
    // SAFETY: top_pa names the child's top kstack page (recorded at
    // construction); off..off+184 lies inside it; the parent's live
    // frame is the source — disjoint pages.
    unsafe {
        let dst = phys_ptr_mut(top_pa).add(off) as *mut Ureg;
        ptr::copy_nonoverlapping(frame as *const Ureg, dst, 1);
        (*dst).ax = 0;
        // RFSTACK: the child's own stack, the call's second argument
        // (rfork checked its range and alignment).
        if let Some(sp) = child_sp {
            (*dst).sp = sp as u64;
        }
    }
    child.frame = (child.kstack_top - core::mem::size_of::<Ureg>()) as *mut Ureg;
    // The child's FIRST resume rides the swtch arm like every other
    // (sched_loop's 14-06 root-cause note): seed its context to the
    // first_entry trampoline — pc = the shim, sp = a kstack scratch
    // (never dereferenced: trap_return replaces rsp before any push),
    // rbx = the planted Ureg (the shim's carrier into rdi).
    child.context.set_return(first_entry as *const () as u64);
    #[cfg(not(test))]
    child.context.set_stack_pointer(child.kstack_top as u64 - 0x400);
    child.context.rbx = child.frame as u64;
    child.parent = Some(ParentRef::of(parent));
    child.nowait = nowait;
    // Donor newproc: the child INHERITS the notify handler; the note
    // queue/last-note/note_ureg start empty (Proc::new).
    child.notify_handler = parent.notify_handler;
    // The note group: WITHOUT RFNOTEG the child INHERITS the parent's
    // noteid; WITH it the child keeps the fresh group id its
    // construction assigned.
    if flag & RFNOTEG == 0 {
        child.noteid = parent.noteid;
    }
    // The rendezvous group: WITH RFREND the child gets a FRESH empty
    // group; WITHOUT it the child SHARES the parent's handle.
    child.rgrp = if flag & RFREND != 0 {
        Arc::new(Lock::new("rendez", RendezGroup::new()))
    } else {
        parent.rgrp.clone()
    };
    // The recorded ctl priority is inherited; the argv record is NOT —
    // a fork child's args are empty until its own exec.
    child.pri = parent.pri;
    // D-10: RFNOLEGACY is inherited, and the flag on this fork arms the
    // child; exec preserves it (no field reset there).
    child.no_legacy = parent.no_legacy || flag & port::rfork::RFNOLEGACY != 0;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use port::pagecache::{EvictOutcome, EvictionCandidate, PageKey, PageKind, RmapEntry};
    use port::rfork::RFPROC;

    /// A segments map over REAL host memory — the 14-03 mock doctrine:
    /// the segment IS the buffer's address range, so kernel-side
    /// accesses through the "VA" genuinely hit the mock's bytes.
    fn mock_segments() -> Segments {
        let base = 0x1000_0000usize;
        aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(base, base + 0x1000),
            VirtRange::with_end(base + 0x2000, base + 0x2100),
            // bss runs past the data page's 4 KiB end so the
            // classifier has a real Bss-only region (the shared
            // last-data/first-bss page classifies as Data).
            VirtRange::with_end(base + 0x2100, base + 0x5000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        )
    }

    /// A host-test Proc: pure-field construction, no PML4/kstack —
    /// validate_user_range and the bookkeeping methods never touch
    /// them (the mapping bodies get their own tests below).
    fn mock_proc() -> Proc {
        Proc::new(1, 0, "mock", 0, [0; KSTACK_PAGES], 0)
    }

    /// The kstack-ownership token (05-24, the aarch64 339036f port):
    /// construction starts unowned (pick_next may start the proc); the
    /// claim/release round trip is owner-scoped — the owner's release
    /// observes the claim, and a SECOND release observes nothing
    /// (release_left_proc's `swap(false)` guard, so a stale sched-loop
    /// iteration can never re-publish a proc another CPU now runs).
    #[test]
    fn on_cpu_token_round_trip_is_owner_scoped() {
        let p = mock_proc();
        assert!(!p.on_cpu.load(Ordering::Acquire), "construction: no CPU owns the kstack");
        // pick_next/activate_first's claim.
        p.on_cpu.store(true, Ordering::Release);
        assert!(
            p.on_cpu.swap(false, Ordering::AcqRel),
            "the owning CPU's sched-loop release observes the claim"
        );
        assert!(
            !p.on_cpu.swap(false, Ordering::AcqRel),
            "a second release is a no-op — release_left_proc returns without publishing"
        );
    }

    /// pick_next's on_cpu refusal cycle guard: the FIRST refusal of a
    /// pid requeues it and records the guard; a DIFFERENT owned pid
    /// keeps the first guard (still requeued); the SAME pid a second
    /// time — every queue cycled, the owner still holding the kstack
    /// token — gives up to the idle arm instead of spinning.
    #[test]
    fn owned_pick_give_up_cycles_once_then_idles() {
        let mut first = None;
        assert!(!owned_pick_give_up(&mut first, 7), "first refusal requeues and records");
        assert_eq!(first, Some(7));
        assert!(!owned_pick_give_up(&mut first, 9), "a different owned pid requeues too");
        assert_eq!(first, Some(7), "the guard keeps the FIRST refused pid");
        assert!(
            owned_pick_give_up(&mut first, 7),
            "the same pid again: cycled every queue — the pick stops"
        );
    }

    /// Membership is whole-range: the contained shapes pass, and a buffer
    /// runs across the data's end into the heap that begins there — which
    /// the shape-verbatim port's pin refused while the two were ranges
    /// that had to hold it one at a time (plan 09-18 turned it: the heap
    /// beginning where the data's bytes end is one memory, and an ELF's
    /// adjacent loads are the same shape).  The overflowing/outside
    /// shapes still fail loud.
    #[test]
    fn validate_user_range_membership() {
        let mut p = mock_proc();
        // No segments: every range errors.
        assert_eq!(p.validate_user_range(0x1000, 8, false), Err("proc has no segments"));
        p.segments = Some(mock_segments());
        let s = p.segments.clone().unwrap();
        // The fixture's three ranges, as mock_segments places them: the
        // text one page, the data 0x100 bytes a page on, the heap — its
        // bss — from the data's end to +0x5000.
        let base = 0x1000_0000usize;
        let text = base..base + 0x1000;
        let data = base + 0x2000..base + 0x2100;
        let heap = base + 0x2100..base + 0x5000;
        assert_eq!((s.heap.0.start, s.heap.0.end), (heap.start, heap.end));
        // Wholly inside each: the text, the data, the heap, the stack
        // window, the Tos.
        assert!(p.validate_user_range(text.start as u64, 8, false).is_ok());
        assert!(p.validate_user_range(data.start as u64, 0x100, false).is_ok());
        assert!(p.validate_user_range(heap.start as u64, 0x300, false).is_ok());
        assert!(p.validate_user_range(s.stack.0.start as u64 + 0x1000, 0x1000, false).is_ok());
        assert!(p.validate_user_range(s.tos.0.start as u64, 0x1000, false).is_ok());
        // Zero-length is trivially valid anywhere.
        assert!(p.validate_user_range(text.start as u64, 0, false).is_ok());
        // Across the data's end into the heap: one memory.
        assert!(p.validate_user_range(data.end as u64 - 4, 8, false).is_ok());
        assert!(p.validate_user_range(data.start as u64, 0x300, false).is_ok());
        // Past the break is nobody's, from its last byte and from its end.
        assert_eq!(p.validate_user_range(heap.end as u64 - 4, 8, false), Err("bad user address"));
        assert_eq!(p.validate_user_range(heap.end as u64, 8, false), Err("bad user address"));
        // Outside every segment.
        assert_eq!(p.validate_user_range(0x5000_0000, 8, false), Err("bad user address"));
        // Overflow wraps loudly.
        assert_eq!(p.validate_user_range(u64::MAX - 4, 8, false), Err("user range overflows"));
        // Across the gap after the text fails: its page ends, and the
        // data begins a page later.
        assert_eq!(p.validate_user_range(text.end as u64 - 8, 16, false), Err("bad user address"));
    }

    /// A table as an ELF states one: a text ending inside its page, a
    /// rodata load on the next page, a writable load beginning in
    /// rodata's last page whose file bytes end on the page after and
    /// leave a zero tail — and a heap of its own after them.  A buffer runs from one load into the
    /// next where they meet, and no further: not into the rest of the
    /// writable load's last page, not across the gap before the heap, not
    /// past the break.  The stack window, the Tos and two attached
    /// segments beside one another are read the same way.
    #[test]
    fn a_buffer_runs_from_one_load_into_the_next_and_no_further() {
        let mut p = mock_proc();
        let base = 0x1000_0000usize;
        let mut segments = aout_shaped(
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(base + 0x6000, base + 0x6100),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        segments.image = port::image::Image::new(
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
            segments.attached.push(AttachedSeg {
                base: from,
                top: to,
                shared: false,
                ronly: false,
                cexec: false,
                segment: None,
            });
        }
        p.segments = Some(segments);
        let v = |at: usize, len: u64| p.validate_user_range(at as u64, len, false);
        // Inside each load, and across the end of one into the next: the
        // text's last page is whole and the rodata's begins after it, the
        // rodata's last page is the writable load's first, and the load's
        // file bytes end where its zero tail begins.
        assert!(v(base + 0x100, 8).is_ok());
        assert!(v(base + 0x1100, 8).is_ok());
        assert!(v(base + 0x1800, 8).is_ok());
        assert!(v(base + 0x7fc, 8).is_ok());
        assert!(v(base + 0xffc, 8).is_ok());
        assert!(v(base + 0x149c, 0x800).is_ok());
        assert!(v(base + 0x1ffc, 8).is_ok());
        // The rest of the writable load's last page is nobody's, as is
        // the gap before the heap, the heap's far side, and below the image.
        assert_eq!(v(base + 0x219c, 8), Err("bad user address"));
        assert_eq!(v(base + 0x21a0, 8), Err("bad user address"));
        assert_eq!(v(base + 0x2fff, 8), Err("bad user address"));
        assert_eq!(v(base + 0x5ffc, 8), Err("bad user address"));
        assert!(v(base + 0x60fc, 4).is_ok());
        assert_eq!(v(base + 0x60fc, 8), Err("bad user address"));
        assert_eq!(v(base + 0x6100, 8), Err("bad user address"));
        assert_eq!(v(base - 4, 8), Err("bad user address"));
        // Two attached segments that meet are read as the image's loads are.
        assert!(v(0x3000_0ffc, 8).is_ok());
        assert_eq!(v(0x3000_1ffc, 8), Err("bad user address"));
    }

    /// The classifier's shared-page rule: the last data page and the
    /// bss head classify as Data (page-rounded boundary), bss proper as
    /// Bss, and the empty segment classifies nothing.
    #[test]
    fn classify_data_bss_shared_page() {
        let s = mock_segments();
        assert_eq!(s.classify(0x1000_0000 + 0x2000), Some(SegKind::Data));
        // data ends at +0x2100 — byte 0x2104 is bss-head, but shares
        // data's last page (0x2000..0x3000): Data by the rule.
        assert_eq!(s.classify(0x1000_0000 + 0x2104), Some(SegKind::Data));
        // Page 0x3000 is bss-only.
        assert_eq!(s.classify(0x1000_0000 + 0x3000), Some(SegKind::Bss));
        assert_eq!(s.classify(0x1000_0000), Some(SegKind::Text));
        assert_eq!(s.classify(s.stack.0.start), Some(SegKind::Stack));
        assert_eq!(s.classify(s.tos.0.start), Some(SegKind::Tos));
        // The gap between bss end and stack classifies nothing.
        assert_eq!(s.classify(0x2000_0000_0000), None);
    }

    /// Classify reads the table.  The image's read-only data
    /// is Rodata; a text page is Text whole, past the text's last byte as
    /// text's always was; a rodata segment that begins inside a page takes
    /// the page with its first byte, the text's tail on it included; the
    /// stack, the Tos and what is nobody's answer as before.
    #[test]
    fn classify_reads_the_table() {
        let mut s = aout_shaped(
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0, 0),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        s.image = port::image::Image::new(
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
        assert_eq!(s.classify(0x20_0000), Some(SegKind::Text));
        assert_eq!(s.classify(0x20_0fff), Some(SegKind::Text));
        // The page text ends in is the rodata's, from its first byte.
        assert_eq!(s.classify(0x20_1000), Some(SegKind::Rodata));
        assert_eq!(s.classify(0x20_1fff), Some(SegKind::Rodata));
        assert_eq!(s.classify(0x20_2000), Some(SegKind::Rodata));
        assert_eq!(
            s.classify(0x20_2fff),
            Some(SegKind::Rodata),
            "a read-only segment's last page is whole"
        );
        assert_eq!(s.classify(0x20_3000), None, "and the next is nobody's");
        // Writable: byte for byte.
        assert_eq!(s.classify(0x40_0000), Some(SegKind::Data));
        assert_eq!(s.classify(0x40_07ff), Some(SegKind::Data));
        assert_eq!(s.classify(0x40_0800), None);
        assert_eq!(s.classify(0x7f00_0000_0000), Some(SegKind::Stack));
        assert_eq!(s.classify(0x7f00_0000_0000 - 0x2000), Some(SegKind::Tos));
        assert_eq!(s.classify(0x5000_0000), None);
    }

    /// Wait-record bookkeeping: the record lands in post order, wakes a
    /// Blocked parent, and AWAIT's pivot fields behave (the pure-logic
    /// pin the plan asks for).
    #[test]
    fn wait_record_bookkeeping() {
        let mut parent = mock_proc();
        parent.state = ProcState::Blocked;
        parent.children_live = 2;
        push_wait_record(&mut parent, 7, b"done");
        assert_eq!(parent.wait_records.len(), 1);
        assert_eq!(parent.wait_records[0].pid, 7);
        assert_eq!(&parent.wait_records[0].msg[..parent.wait_records[0].msg_len], b"done");
        // The Blocked parent was woken.
        assert_eq!(parent.state, ProcState::Ready);
        // The consumer side: pop decrements children_live.
        let rec = parent.wait_records.pop_front().unwrap();
        assert_eq!(rec.pid, 7);
        parent.children_live = parent.children_live.saturating_sub(1);
        assert_eq!(parent.children_live, 1);
    }

    /// The parent a wait record is posted to is the one rfork named and
    /// no other: found by table slot AND pid, in the posting's own
    /// critical section (plan 09-02's audit, hazard 1 — the record used
    /// to go through a raw pointer to the slot).
    #[test]
    fn a_wait_record_reaches_the_parent_it_names_and_nobody_else() {
        let mut parent = new_user_proc("waitparent").expect("construction succeeds");
        parent.state = ProcState::Blocked;
        parent.children_live = 1;
        let id = ParentRef::of(&parent);
        post_wait_record(Some(id), 7, b"done");
        assert_eq!(parent.wait_records.len(), 1);
        assert_eq!(parent.wait_records[0].pid, 7);
        assert_eq!(&parent.wait_records[0].msg[..parent.wait_records[0].msg_len], b"done");
        assert_eq!(parent.state, ProcState::Ready, "the Blocked parent was woken");

        // A ref that names the slot but not the process in it — the pid
        // of a parent swept out of its slot: nothing is posted.
        let gone = ParentRef { slot: id.slot, pid: id.pid.wrapping_add(1) };
        post_wait_record(Some(gone), 8, b"late");
        assert_eq!(parent.wait_records.len(), 1, "a ref with another pid posts nothing");

        // A ref to a slot nobody is in.
        let empty = ParentRef { slot: empty_table_slot(), pid: id.pid };
        post_wait_record(Some(empty), 8, b"late");
        assert_eq!(parent.wait_records.len(), 1, "an empty slot takes no record");

        // No parent at all (the staged init).
        post_wait_record(None, 8, b"late");
        assert_eq!(parent.wait_records.len(), 1);

        // A parent that has exited takes no record.
        parent.state = ProcState::Moribund;
        post_wait_record(Some(id), 8, b"late");
        assert_eq!(parent.wait_records.len(), 1, "a dead parent takes no record");

        // Swept out — an empty slot — and then the slot in use again: the
        // ref names neither.
        parent.free_user_mappings();
        let entry = parent.take_reap_record();
        drop(parent);
        reap(entry);
        assert!(!slot_names(id.slot, id.pid));
        post_wait_record(Some(id), 9, b"late");
        let mut next = new_user_proc("next-in-slot").expect("construction succeeds");
        if next.table_slot == id.slot {
            post_wait_record(Some(id), 9, b"late");
            assert!(
                next.wait_records.is_empty(),
                "the slot's next occupant is not this child's parent"
            );
            assert!(!next.wake_pending.load(Ordering::Acquire), "and was not woken");
        }
        next.state = ProcState::Moribund;
    }

    /// `waitstop`'s two ends: a writer recorded on a process
    /// is woken by that process's exit — found by table slot AND pid, as a
    /// parent is — and nobody else is; the record is gone with the exit,
    /// and the process going is answered so.  A second writer is the
    /// donor's "in use" while the first is there; a writer's retreat takes
    /// its own record off and no other's.
    #[test]
    fn a_waitstop_writer_is_woken_by_the_exit_it_waits_for() {
        let mut first = new_user_proc("first-writer").expect("construction succeeds");
        let mut second = new_user_proc("second-writer").expect("construction succeeds");
        let mut target = new_user_proc("waited-for").expect("construction succeeds");
        let mut later = new_user_proc("waited-for-later").expect("construction succeeds");
        first.state = ProcState::Blocked;
        second.state = ProcState::Blocked;
        let (me, you) = (ParentRef::of(&first), ParentRef::of(&second));
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            assert_eq!(record_exit_waiter(&mut table, target.pid, me), WaitExit::Waiting);
            // A second writer, the first still there.
            assert_eq!(record_exit_waiter(&mut table, target.pid, you), WaitExit::InUse);
            // The same writer again: its loop, after a wake.
            assert_eq!(record_exit_waiter(&mut table, target.pid, me), WaitExit::Waiting);
            // A pid nobody has.
            assert_eq!(record_exit_waiter(&mut table, u64::MAX, me), WaitExit::Gone);
        }
        assert_eq!(target.exit_waiter, Some(me));
        // A wake that names another pid in the slot wakes nobody.
        wake_exit_waiter(target.table_slot, target.pid.wrapping_add(1));
        assert_eq!(first.state, ProcState::Blocked);
        assert!(!first.wake_pending.load(Ordering::Acquire));
        assert_eq!(target.exit_waiter, Some(me), "and moved no record");
        // The exit: the writer is woken, and only the writer.
        target.state = ProcState::Moribund;
        wake_exit_waiter(target.table_slot, target.pid);
        assert_eq!(first.state, ProcState::Ready, "the Blocked writer was woken");
        assert!(first.wake_pending.load(Ordering::Acquire));
        assert_eq!(target.exit_waiter, None, "the record is gone with the exit");
        assert_eq!(second.state, ProcState::Blocked);
        assert!(!second.wake_pending.load(Ordering::Acquire));
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            // The process going is answered so, and takes no writer.
            assert_eq!(record_exit_waiter(&mut table, target.pid, you), WaitExit::Gone);
            // A retreat takes its own record off, and no other's.
            assert_eq!(record_exit_waiter(&mut table, later.pid, me), WaitExit::Waiting);
            forget_exit_waiter(&mut table, later.pid, you);
            assert_eq!(later.exit_waiter, Some(me));
            forget_exit_waiter(&mut table, later.pid, me);
            assert_eq!(later.exit_waiter, None);
        }
        // A writer that is gone left its place: the record is not "in use".
        second.state = ProcState::Moribund;
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            assert_eq!(record_exit_waiter(&mut table, later.pid, you), WaitExit::Waiting);
            assert_eq!(later.exit_waiter, Some(you), "a gone writer's record is replaced");
        }
        for proc in [&mut first, &mut target, &mut later] {
            proc.state = ProcState::Moribund;
        }
    }

    /// A brk arm holds its family's members for its life and no longer:
    /// the count is up while the arm lives; a member that leaves the
    /// family UNDER an arm waits the arm out before its mappings go; one
    /// that left before the arm read the family is not in it (plan
    /// 09-02's audit, hazard 2).
    #[test]
    fn a_family_member_leaves_under_no_arm() {
        let _alone = gate_tests_alone();
        let mut parent = new_user_proc("armparent").expect("construction succeeds");
        let frame = crate::dat::Ureg::zeroed();
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None)
            .expect("the fork makes a family");
        let family = parent.rfmem_family.expect("the fork made a family");
        {
            let arm = rfmem_family_members(family);
            assert_eq!(
                FAMILY_ARMS.load(Ordering::Acquire),
                1,
                "the count is up while the arm lives"
            );
            // SAFETY: the test's own arm holds the members (FAMILY_ARMS);
            // the read is of a field written once at construction.
            let pids: Vec<u64> = arm.members().iter().map(|&m| unsafe { (*m).pid }).collect();
            assert_eq!(pids.len(), 2, "both members");
            assert!(pids.contains(&parent.pid) && pids.contains(&child_pid));
        }
        assert_eq!(FAMILY_ARMS.load(Ordering::Acquire), 0, "and down when it drops");

        // A member leaves while an arm is up (the arm on this thread, the
        // leaver on another): its mappings are touched only after the arm.
        let arm = rfmem_family_members(family);
        let leaver = std::thread::spawn(move || {
            // The child's own CPU: reached under the lock, edited without
            // it, as a member's exit does.
            let child = {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                table
                    .procs
                    .iter()
                    .flatten()
                    .find(|p| p.pid == child_pid)
                    .map(|p| ptr::addr_of!(*p) as *mut Proc)
                    .expect("the child is in its slot")
            };
            // SAFETY: the child is this thread's alone — the test's arm
            // holds it in its family until it drops, and no other thread
            // touches it before the join.
            unsafe { &mut *child }.free_user_mappings();
        });
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!leaver.is_finished(), "a member under an arm does not get as far as its mappings");
        drop(arm);
        leaver.join().expect("the member goes on once the arm is gone");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let child = table.procs.iter().flatten().find(|p| p.pid == child_pid).expect("the child is in its slot");
            assert!(child.rfmem_family.is_none(), "the member left the family");
            assert!(child.mapping_log.is_empty(), "and its mappings went after the arm");
        }

        // A member that left before the arm read the family is not in it.
        let arm = rfmem_family_members(family);
        assert_eq!(arm.members().len(), 1, "the parent alone remains");
        drop(arm);
        parent.free_user_mappings();
        assert!(parent.rfmem_family.is_none(), "the last member leaves too");
        assert_eq!(FAMILY_ARMS.load(Ordering::Acquire), 0);
        // Retire the child so it never counts as a live proc.
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(child) = table.procs.iter_mut().flatten().find(|p| p.pid == child_pid) {
            child.state = ProcState::Moribund;
        }
    }

    /// One process born and dead the way the kernel does it, short of
    /// running: `new_user_proc`, a page of bss mapped, then what
    /// `exit_tail` frees and what the scheduler's reap frees on the CPU
    /// that ran the exit.  Returns the slot and the pid it had: by the
    /// end the slot no longer names it.
    fn birth_and_death(va: usize) -> (u16, u64) {
        let mut child = new_user_proc("sweeptest").expect("the table never fills");
        child.map_user_page(va, SegKind::Bss).expect("a page of bss");
        // exit_tail's half: the mappings go, the state is Moribund, and
        // the record is taken for the scheduler.
        child.free_user_mappings();
        child.state = ProcState::Moribund;
        let entry = child.take_reap_record();
        let had = (child.table_slot, child.pid);
        drop(child);
        // reap_moribund's half, on the CPU that ran the exit.
        reap(entry);
        had
    }

    /// Whether table slot `slot` still names `pid`.
    fn slot_names(slot: u16, pid: u64) -> bool {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        matches!(&table.procs[usize::from(slot)], Some(p) if p.pid == pid)
    }

    /// Fork beyond the table capacity by reusing reaped slots.
    #[test]
    fn slots_are_used_again_past_the_table_size() {
        let frames = frames_outstanding();
        let mut last = (0, 0);
        for _ in 0..MAX_PROCS + 100 {
            last = birth_and_death(0x0040_0000);
        }
        // (Not "is None": another test's fork may have taken the slot
        // already — which is the sweep working.)
        assert!(!slot_names(last.0, last.1), "the last process born does not hold its slot");
        // Nothing of the 612 leaked: every frame each one took (the root
        // page, the page-table pages, the bss page, the log's) came back
        // on this thread.
        assert_eq!(frames_outstanding(), frames, "every frame of every dead process went back");
    }

    /// A note posted to a process that has exited fails — before the sweep
    /// and after it: /proc/N/note to a dead pid is "no such process", and
    /// never a note waiting where the slot's next occupant would find it.
    #[test]
    fn a_note_to_a_dead_process_fails() {
        let mut dead = new_user_proc("deadnote").expect("construction succeeds");
        let pid = dead.pid;
        dead.state = ProcState::Moribund;
        assert_eq!(post_note(pid, b"intr"), Err("devproc: no such process"));
        dead.free_user_mappings();
        let entry = dead.take_reap_record();
        drop(dead);
        reap(entry);
        assert_eq!(post_note(pid, b"intr"), Err("devproc: no such process"));
        assert!(!proc_list_live().contains(&pid));
    }

    /// A failed fork gives its child's slot back at once: the child never
    /// ran, never reaches a CPU's reap, and its slot names no process
    /// once the unwind is done.
    #[test]
    fn an_unwound_fork_child_gives_its_slot_back() {
        let child = new_user_proc("unwound").expect("construction succeeds");
        let (slot, pid) = (child.table_slot, child.pid);
        let frames = frames_outstanding();
        assert_eq!(unwind_unrun_child(child, "test: the copy failed"), "test: the copy failed");
        assert!(!slot_names(slot, pid), "the slot no longer names the child");
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            assert!(table.procs.iter().flatten().all(|p| p.pid != pid), "and no slot does");
        }
        // One frame was out for the child — its root page — and it went back.
        assert_eq!(frames_outstanding(), frames - 1, "the root page went back");
    }

    /// record_argv's truncation rule: args append NUL-joined while they
    /// fit; the first overflow ends the record; an oversize FIRST arg
    /// is byte-truncated with its terminator.
    #[test]
    fn record_argv_truncation() {
        let mut p = mock_proc();
        p.record_argv(&[b"one", b"two", b"three"]);
        assert_eq!(&p.argv, b"one\0two\0three\0");
        // A cap-overflowing tail is dropped whole, never half-written.
        let long: Vec<u8> = vec![b'x'; ARGV_CAP - 10];
        let mut p2 = mock_proc();
        p2.record_argv(&[b"first", &long, b"dropped"]);
        assert_eq!(&p2.argv[..6], b"first\0");
        assert!(p2.argv.len() <= ARGV_CAP);
        // A single oversize first arg keeps ARGV_CAP-1 bytes + NUL.
        let huge: Vec<u8> = vec![b'y'; ARGV_CAP];
        let mut p3 = mock_proc();
        p3.record_argv(&[&huge]);
        assert_eq!(p3.argv.len(), ARGV_CAP);
        assert_eq!(p3.argv[ARGV_CAP - 1], 0);
        assert_eq!(p3.argv[ARGV_CAP - 2], b'y');
    }

    /// RFMEM shared-page refcount decisions (the aarch64 pins,
    /// verbatim).
    #[test]
    fn rfmem_shared_pages_lifecycle() {
        let mut t = SharedPages::new();
        assert!(t.release(0x1000)); // never shared: frees
        t.share(0x2000); // parent + child = 2
        assert!(!t.release(0x2000)); // first sharer exits — sibling holds
        assert!(t.release(0x2000)); // last sharer frees
        t.share(0x3000);
        t.share(0x3000); // + grandchild = 3
        assert!(!t.release(0x3000));
        assert!(!t.release(0x3000));
        assert!(t.release(0x3000));
        t.share_new(0x7000, 3); // born shared by 3
        assert!(!t.release(0x7000));
        assert!(!t.release(0x7000));
        assert!(t.release(0x7000));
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

    /// The semaphore registry's consume-on-wake discipline (CR-03's
    /// pin: a woken waiter that loses the unit race re-registers
    /// before re-blocking — the consume is what makes that safe).
    #[test]
    fn sem_registry_consumes_and_reregisters() {
        let pa = 0x9100_0000;
        sem_register_waiter(pa, 11);
        sem_register_waiter(pa, 11); // idempotent
        sem_register_waiter(pa, 22);
        sem_wake(pa, 1);
        {
            let node = LockNode::new();
            let w = SEM_WAITERS.lock(&node);
            let got: Vec<u64> = w.iter().filter(|e| e.0 == pa).map(|e| e.1).collect();
            assert_eq!(got, vec![22], "the first-registered waiter is consumed");
        }
        sem_wake(pa, 5); // drains
        sem_deregister_waiter(pa, 11); // no-op (already consumed)
        let other = 0x9500_0000;
        sem_register_waiter(other, 42);
        sem_wake(pa, 8); // never touches other words
        {
            let node = LockNode::new();
            let w = SEM_WAITERS.lock(&node);
            assert!(w.contains(&(other, 42)));
        }
        sem_deregister_waiter(other, 42);
    }

    /// The pids registered on a word PA, in registration order (the
    /// aarch64 sem_tests idiom — 17-01's CR-03 pins re-keyed to x86_64).
    fn sem_waiters_for(pa: u64) -> Vec<u64> {
        let node = LockNode::new();
        SEM_WAITERS.lock(&node).iter().filter(|e| e.0 == pa).map(|e| e.1).collect()
    }

    /// CR-03 pin (aarch64's register_is_idempotent, re-keyed): the loop
    /// re-registers before EVERY block — a spuriously-woken waiter's
    /// re-register must not stack duplicates.  Distinct word PAs from
    /// the sibling sem pin above: SEM_WAITERS is one shared static and
    /// cargo runs this bin's tests in parallel.
    #[test]
    fn sem_register_is_idempotent() {
        let pa = 0x9600_0000;
        sem_register_waiter(pa, 11);
        sem_register_waiter(pa, 11);
        assert_eq!(sem_waiters_for(pa), vec![11]);
        sem_deregister_waiter(pa, 11);
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new());
    }

    /// CR-03 pin (aarch64's wake_consumes_picked_registrations_in_order):
    /// the wake consumes up to delta registrations in registration
    /// order — a picked waiter's re-registration on the next block is
    /// what makes the consume safe.
    #[test]
    fn sem_wake_consumes_picked_registrations_in_order() {
        let pa = 0x9700_0000;
        sem_register_waiter(pa, 21);
        sem_register_waiter(pa, 22);
        sem_wake(pa, 1);
        assert_eq!(sem_waiters_for(pa), vec![22], "the first-registered waiter is consumed");
        sem_wake(pa, 0); // a zero-delta release wakes nobody
        assert_eq!(sem_waiters_for(pa), vec![22]);
        sem_wake(pa, 5); // delta beyond the set drains what's there
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new());
    }

    /// CR-03 pin (aarch64's reregistered_waiter_is_found_by_the_next_release):
    /// a woken (consumed) waiter that loses the unit race RE-REGISTERS
    /// before re-blocking; the next release finds it — the exact
    /// syscall.rs loop contract (register -> check -> block, per
    /// iteration) the Phase-8 fix landed.
    #[test]
    fn sem_reregistered_waiter_is_found_by_the_next_release() {
        let pa = 0x9800_0000;
        sem_register_waiter(pa, 31);
        sem_wake(pa, 1); // the release wakes (consumes) the waiter
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new());
        // The waiter runs, loses the unit race, and re-blocks — the
        // loop's register-before-block restores the registration.
        sem_register_waiter(pa, 31);
        assert_eq!(sem_waiters_for(pa), vec![31]);
        sem_wake(pa, 1); // the next release finds it
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new());
    }

    /// CR-03 pin (aarch64's wake_never_touches_other_words): waiters on
    /// OTHER words are never consumed (the PA keying — RFMEM family
    /// members share a PA; unrelated procs never meet).
    #[test]
    fn sem_wake_never_touches_other_words() {
        let pa = 0x9900_0000;
        let other = 0x9a00_0000;
        sem_register_waiter(pa, 41);
        sem_register_waiter(other, 42);
        sem_wake(pa, 8);
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new());
        assert_eq!(sem_waiters_for(other), vec![42]);
        sem_deregister_waiter(other, 42);
    }

    /// A deregister on ONE word keeps every OTHER word's waiters in
    /// registration order (the wake's FIFO).  swap_remove moved the
    /// shared Vec's last entry into the freed slot, so this exact
    /// sequence flipped word b's [71, 72] to [72, 71] and woke 72 first
    /// (aarch64 carries the same pin).
    #[test]
    fn sem_deregister_on_one_word_keeps_another_words_fifo() {
        let a = 0x9c00_0000;
        let b = 0x9d00_0000;
        sem_register_waiter(a, 61);
        sem_register_waiter(b, 71);
        sem_register_waiter(b, 72);
        sem_deregister_waiter(a, 61);
        assert_eq!(sem_waiters_for(b), vec![71, 72], "b's registration order survives a's deregister");
        sem_wake(b, 1);
        assert_eq!(sem_waiters_for(b), vec![72], "the first-registered waiter is woken first");
        sem_wake(b, 5);
        assert_eq!(sem_waiters_for(b), Vec::<u64>::new());
    }

    /// A release between registration and sleep must set `wake_pending` even for
    /// a waiter still running.
    #[test]
    fn sem_wake_flags_a_waiter_that_has_not_slept_yet() {
        let pa = 0x9e00_0000;
        let mut waiter = new_user_proc("semwake").expect("the table never fills");
        waiter.state = ProcState::Running;
        waiter.wake_pending.store(false, Ordering::Release);
        sem_register_waiter(pa, waiter.pid);
        sem_wake(pa, 1);
        assert_eq!(sem_waiters_for(pa), Vec::<u64>::new(), "the pick consumed the registration");
        assert!(
            waiter.wake_pending.load(Ordering::Acquire),
            "and the waiter is told: its sched() will not park"
        );
        assert!(
            matches!(waiter.state, ProcState::Running),
            "a running process is not readied, only told"
        );
        // Retire it so it never counts as a live proc.
        waiter.free_user_mappings();
        waiter.state = ProcState::Moribund;
        let entry = waiter.take_reap_record();
        drop(waiter);
        reap(entry);
    }

    /// new_user_proc through the host seam: the PML4, the kstack
    /// window mapping, and the cons preopen all construct (the
    /// mapping machinery's host-exercised proof — the "PAs" are host
    /// pages and the walk genuinely writes PTEs).
    #[test]
    fn new_user_proc_constructs_the_address_space() {
        let before_pid = {
            let node = LockNode::new();
            PROC_TABLE.lock(&node).next_pid
        };
        let guard = new_user_proc("hosttest").expect("construction succeeds");
        assert!(guard.pid >= before_pid);
        assert!(guard.pml4_pa != 0);
        // The kstack is one contiguous arena slot: KSTACK_PAGES pages
        // lowest first, page-aligned, and no private PML4 window any
        // more (the old slot 400 must stay EMPTY — the stack lives in
        // the kernel half every table shares).  Its first page is the
        // guard on metal (kstack.rs); the records name every page.
        assert!(guard.kstack_pas.iter().all(|&pa| pa != 0));
        let base = guard.kstack_pas[0];
        assert_eq!(guard.kstack_pas.len(), KSTACK_PAGES, "64 KiB slot (1 guard + 15 usable pages)");
        assert!(base.is_multiple_of(PAGE_SIZE_4K as u64), "the slot is page-aligned");
        for (i, &pa) in guard.kstack_pas.iter().enumerate() {
            assert_eq!(pa, base + (i * PAGE_SIZE_4K) as u64, "the slot's pages are contiguous");
        }
        assert_eq!(guard.kstack_top as u64, crate::kstack::top_va(base) as u64, "the top is the slot's end");
        assert_eq!(table_entry(guard.pml4_pa, 400), 0, "no private kstack window");
        assert_eq!(guard.kstack_top, crate::kstack::top_va(base));
        // fd 0/1/2 preopened as devcons chans.
        let node = LockNode::new();
        let g = guard.fd_group.lock(&node);
        assert!(g.get(0).is_some() && g.get(1).is_some() && g.get(2).is_some());
        assert!(g.get(3).is_none());
        // 18-02 (AUTH-03): the user seeds glenda at construction (the
        // donor's first-proc `kstrdup(&p->user, eve)` re-keyed to the
        // sane-default era) — the #c/user serve stays byte-identical to
        // the const era for every default boot.
        assert_eq!(guard.user, b"glenda".to_vec(), "the user seeds glenda at construction");
    }

    /// 18-02 (AUTH-03): the fork copy — the child's user is the
    /// parent's user at rfork time (donor newproc's
    /// `kstrdup(p->user, up->user)`), with no rfork flag governing it.
    /// A mapping-free parent exercises the copy site through the same
    /// host seam the address-space pin rides.
    #[test]
    fn rfork_copies_the_parent_user() {
        let mut parent = new_user_proc("forkuser").expect("construction succeeds");
        parent.user = b"norbert".to_vec();
        let frame = crate::dat::Ureg::zeroed();
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC, None).expect("rfork_clone copies the user");
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let child = table
            .procs
            .iter_mut()
            .flatten()
            .find(|p| p.pid == child_pid)
            .expect("the child is table-resident");
        assert_eq!(child.user, b"norbert".to_vec(), "the child inherits the parent's user");
        // The parent's user is untouched by the copy (no aliasing).
        assert_eq!(parent.user, b"norbert".to_vec());
        // Retire the test child so it never counts as a live proc for
        // any later pin in this binary.
        child.state = ProcState::Moribund;
    }

    /// An image for the RFMEM sweep tests: mock_segments' data segment
    /// (0x100 bytes, ending mid-page) as a pattern where its table says it
    /// reads — after the text's page of file bytes — zeros elsewhere.
    fn sweep_image() -> ByteSource {
        let data_file_base = 0x1000u64;
        let mut file = alloc::vec![0u8; 0x1100];
        for i in 0..0x100usize {
            file[data_file_base as usize + i] = (0xA0 ^ i) as u8;
        }
        ByteSource::new(ByteBacking::Mnt { file: Arc::new(file) })
    }

    /// The RFMEM sweep must preserve initialized bytes in a cold partial data
    /// page and share it with the child.
    #[test]
    fn rfork_mem_shares_the_data_and_bss_pages_the_parent_never_touched() {
        let base = 0x1000_0000usize;
        let mut parent = new_user_proc("sweeptest").expect("construction succeeds");
        parent.segments = Some(mock_segments());
        parent.text_source = Some(sweep_image());
        // One bss page present before the fork, as a program that had used
        // its bss would have it.
        let had = parent.map_user_page(base + 0x3000, SegKind::Bss).expect("a bss page");
        let frame = crate::dat::Ureg::zeroed();
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None).expect("rfork_clone");
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let child = table
            .procs
            .iter_mut()
            .flatten()
            .find(|p| p.pid == child_pid)
            .expect("the child is table-resident");
        // One frame in both tables for every page of the data segment and
        // bss: the data page (its end mid-page), the bss page the parent
        // had, and the bss page it lacked.
        for (va, kind) in
            [(base + 0x2000, SegKind::Data), (base + 0x3000, SegKind::Bss), (base + 0x4000, SegKind::Bss)]
        {
            let prec = parent.mapping_log.get(va).unwrap_or_else(|| panic!("the parent has {va:#x}"));
            let crec = child.mapping_log.get(va).unwrap_or_else(|| panic!("the child has {va:#x}"));
            assert_eq!(prec.kind, kind, "{va:#x}");
            assert_eq!((crec.phys, crec.kind), (prec.phys, kind), "one frame, two tables: {va:#x}");
        }
        assert_eq!(parent.mapping_log.get(base + 0x3000).map(|r| r.phys), Some(had as usize));
        assert!(parent.mapping_log.get(base + 0x5000).is_none(), "past bss, nothing");
        // SAFETY: the record names the seam page the sweep mapped for this
        // test's parent; exactly one page is read.
        let bytes = unsafe {
            core::slice::from_raw_parts(
                phys_ptr_mut(parent.mapping_log.get(base + 0x2000).expect("the data page").phys as u64),
                PAGE_SIZE_4K,
            )
        };
        for i in 0..0x100usize {
            assert_eq!(bytes[i], (0xA0 ^ i) as u8, "data byte {i} survived the fork");
        }
        assert!(bytes[0x100..].iter().all(|&b| b == 0), "the bss head of that page is zero");
        // Retire the test child so it never counts as a live proc.
        child.state = ProcState::Moribund;
    }

    /// An ELF's shape, for the sweep: a text, two writable
    /// loads — the lower with a zero tail — and the heap above the whole
    /// image, where that format places it.
    fn two_loads() -> (Segments, ByteSource) {
        let base = 0x1000_0000usize;
        let mut segments = mock_segments();
        segments.image = port::image::Image::new(
            &[
                image_seg(base, 0x1000, 0, 0x1000, true, false),
                image_seg(base + 0x2000, 0x1800, 0x1000, 0x100, false, true),
                image_seg(base + 0x6000, 0x800, 0x1100, 0x800, false, true),
            ],
            base,
            0x1900,
            usize::MAX,
        )
        .unwrap();
        // The heap lies above both loads. Walk the lower writable load too.
        segments.heap = VirtRange::with_end(base + 0x7000, base + 0x9000);
        let mut file = alloc::vec![0u8; 0x1900];
        for i in 0..0x100usize {
            file[0x1000 + i] = (0xA0 ^ i) as u8;
        }
        for i in 0..0x800usize {
            file[0x1100 + i] = (0x5A ^ i) as u8;
        }
        (segments, ByteSource::new(ByteBacking::Mnt { file: Arc::new(file) }))
    }

    /// The RFMEM sweep walks the image's private pages, every
    /// writable load's and the heap's, each once (one frame, two sharers).
    /// RED before, by the rule the sweep had — one span from the range
    /// named data to the break: the lower load's pages stayed absent in
    /// the parent and the child alike.
    #[test]
    fn rfork_mem_shares_every_writable_load() {
        let base = 0x1000_0000usize;
        let (segments, image) = two_loads();
        let mut parent = new_user_proc("twoloads").expect("construction succeeds");
        parent.segments = Some(segments);
        parent.text_source = Some(image);
        let frame = crate::dat::Ureg::zeroed();
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None).expect("rfork_clone");
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let child = table
            .procs
            .iter_mut()
            .flatten()
            .find(|p| p.pid == child_pid)
            .expect("the child is table-resident");
        // How many sharers the RFMEM table counts for a frame.
        let sharers = |frame: u64| {
            let node = LockNode::new();
            SHARED_PAGES.lock(&node).map.get(&frame).copied()
        };
        for (va, kind) in [
            (base + 0x2000, SegKind::Data),
            (base + 0x3000, SegKind::Bss),
            (base + 0x6000, SegKind::Data),
            (base + 0x7000, SegKind::Bss),
            (base + 0x8000, SegKind::Bss),
        ] {
            let prec =
                parent.mapping_log.get(va).unwrap_or_else(|| panic!("the parent has {va:#x}"));
            let crec = child.mapping_log.get(va).unwrap_or_else(|| panic!("the child has {va:#x}"));
            assert_eq!(prec.kind, kind, "{va:#x}");
            assert_eq!((crec.phys, crec.kind), (prec.phys, kind), "one frame, two tables: {va:#x}");
            assert_eq!(sharers(prec.phys as u64), Some(2), "{va:#x}: walked once, shared by two");
        }
        for va in [base + 0x4000, base + 0x5000] {
            assert!(
                parent.mapping_log.get(va).is_none(),
                "{va:#x}: the gap between the loads is nobody's"
            );
        }
        assert!(parent.mapping_log.get(base + 0x9000).is_none(), "past the break, nothing");
        // SAFETY: each record names the seam page the sweep mapped for this
        // test's parent; exactly one page is read.
        unsafe {
            for (va, first) in [(base + 0x2000, 0xA0u8), (base + 0x6000, 0x5Au8)] {
                let bytes = core::slice::from_raw_parts(
                    phys_ptr_mut(parent.mapping_log.get(va).expect("a data page").phys as u64),
                    PAGE_SIZE_4K,
                );
                for i in 0..0x100usize {
                    assert_eq!(
                        bytes[i],
                        first ^ i as u8,
                        "data byte {i} of {va:#x} survived the fork"
                    );
                }
            }
        }
        child.state = ProcState::Moribund;
    }

    /// Without RFMEM nothing is materialised: the fork copies what the
    /// parent has, and a page the parent never touched stays absent in
    /// both.
    #[test]
    fn a_plain_fork_materialises_nothing() {
        let base = 0x1000_0000usize;
        let mut parent = new_user_proc("plainfork").expect("construction succeeds");
        parent.segments = Some(mock_segments());
        parent.text_source = Some(sweep_image());
        parent.map_user_page(base + 0x3000, SegKind::Bss).expect("a bss page");
        let frame = crate::dat::Ureg::zeroed();
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFNOWAIT, None).expect("rfork_clone");
        assert!(parent.mapping_log.get(base + 0x2000).is_none());
        assert!(parent.mapping_log.get(base + 0x4000).is_none());
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let child = table
            .procs
            .iter_mut()
            .flatten()
            .find(|p| p.pid == child_pid)
            .expect("the child is table-resident");
        assert_eq!(child.mapping_log.len(), 1, "the one page the parent had, copied");
        assert!(child.mapping_log.get(base + 0x2000).is_none());
        child.state = ProcState::Moribund;
    }

    /// map_user_page + pml4_unmap_user round-trip through the seam: a
    /// mapped user leaf reads back with the segment's flags, the
    /// walk's created intermediates are recorded, and the unmap clears
    /// (returning the was-present verdict).
    #[test]
    fn user_page_map_unmap_round_trip() {
        let mut guard = new_user_proc("maptest").expect("construction succeeds");
        let va = 0x0040_0000usize; // user half, PML4[0] region
        let pa = guard.map_user_page(va, SegKind::Data).expect("map succeeds");
        assert_eq!(guard.mapping_log.len(), 1);
        // Walk the four levels by the book (PML4 -> PDPT -> PD -> PT)
        // and read the leaf back: present, user, NX (the Data kind),
        // pointing at the mapped page.
        let pml4e = table_entry(guard.pml4_pa, (va >> 39) & 0x1ff);
        assert_eq!(pml4e & PTE_P, PTE_P);
        let pdpte = table_entry(pml4e & 0x000f_ffff_ffff_f000, (va >> 30) & 0x1ff);
        assert_eq!(pdpte & PTE_P, PTE_P);
        let pde = table_entry(pdpte & 0x000f_ffff_ffff_f000, (va >> 21) & 0x1ff);
        assert_eq!(pde & PTE_P, PTE_P);
        let pte = table_entry(pde & 0x000f_ffff_ffff_f000, (va >> 12) & 0x1ff);
        assert_eq!(pte & PTE_P, PTE_P);
        assert_eq!(pte & PTE_US, PTE_US);
        assert_eq!(pte & PTE_NX, PTE_NX);
        assert_eq!(pte & 0x000f_ffff_ffff_f000, pa & 0x000f_ffff_ffff_f000);
        // The walk created intermediates and recorded them.
        assert!(!guard.mapping_tables.is_empty());
        // Content writes through the alias hit the mapped page (the
        // alias IS the page).
        // SAFETY: pa is an owned seam page; 8 bytes inside it.
        unsafe { phys_ptr_mut(pa).cast::<u64>().write(0x1234) };
        // Unmap: was-present true; the leaf clears; a second unmap
        // reports false.
        assert!(pml4_unmap_user(guard.pml4_pa, va));
        assert!(!pml4_unmap_user(guard.pml4_pa, va));
        // Free the mapping like free_user_mappings would.
        guard.mapping_log.clear();
        free_phys_page(pa);
        for t in core::mem::take(&mut guard.mapping_tables) {
            free_phys_page(t);
        }
    }

    /// The user-half table pages reachable from `pml4_pa` (PDPT, PD and
    /// PT pages under PML4[0..256)), in walk order.
    fn reachable_user_tables(pml4_pa: u64) -> Vec<u64> {
        let mask = 0x000f_ffff_ffff_f000;
        let mut out = Vec::new();
        for i in 0..256 {
            let e4 = table_entry(pml4_pa, i);
            if e4 & PTE_P == 0 {
                continue;
            }
            let pdpt = e4 & mask;
            out.push(pdpt);
            for j in 0..512 {
                let e3 = table_entry(pdpt, j);
                if e3 & PTE_P == 0 {
                    continue;
                }
                let pd = e3 & mask;
                out.push(pd);
                for k in 0..512 {
                    let e2 = table_entry(pd, k);
                    if e2 & PTE_P != 0 {
                        out.push(e2 & mask);
                    }
                }
            }
        }
        out
    }

    /// The exec-reuse pin: EXEC frees the old image's mappings and then
    /// maps the new image into the SAME PML4.  free_user_mappings
    /// returns the user-half intermediate tables to the allocator, so it
    /// must also unlink them from the surviving PML4 first.  With the
    /// PML4 entries left behind, the new image's walk descends into the
    /// freed pages while the allocator hands those same pages out again
    /// as leaf pages: text and data bytes then land in live page tables.
    /// On the q35 venue that was a garbage PTE (the KZERO-window panic
    /// at phys_ptr_mut) or a PTE written over a text page (#UD at a
    /// 0xff8 page offset) once 8958c9e made frees real.
    #[test]
    fn free_user_mappings_unlinks_the_freed_tables_for_exec_reuse() {
        let mut guard = new_user_proc("execreuse").expect("construction succeeds");
        // The text base and the top stack page: PML4[0] and PML4[255],
        // the two user-half subtrees every exec'd image builds.
        let text_va = 0x0020_0000usize;
        let stack_va = 0x0000_7fff_ffff_e000usize;
        guard.map_user_page(text_va, SegKind::Text).expect("text map succeeds");
        guard.map_user_page(stack_va, SegKind::Stack).expect("stack map succeeds");
        assert_eq!(table_entry(guard.pml4_pa, 0) & PTE_P, PTE_P);
        assert_eq!(table_entry(guard.pml4_pa, 255) & PTE_P, PTE_P);
        let kstack_top = guard.kstack_top;

        guard.free_user_mappings();

        // Every user-half PML4 entry is gone: the freed tables are no
        // longer reachable from the root the next image reuses.  (Read
        // before any further walk: under the defect a walk here would
        // read freed pages.)
        for i in 0..256 {
            assert_eq!(
                table_entry(guard.pml4_pa, i),
                0,
                "PML4[{i}] still links a freed user-half table after free_user_mappings"
            );
        }
        assert!(guard.mapping_tables.is_empty());
        // The kernel side survives: the exit tail still runs on the
        // kstack — an arena slot, untouched by the user-half teardown.
        assert_eq!(guard.kstack_top, kstack_top);
        assert!(guard.kstack_pas.iter().all(|&pa| pa != 0));

        // The exec re-map builds fresh tables, and every table page the
        // root reaches is one this proc owns (recorded for its next
        // free), so no walk can land in a page the allocator handed out.
        guard.map_user_page(text_va, SegKind::Text).expect("text re-map succeeds");
        guard.map_user_page(stack_va, SegKind::Stack).expect("stack re-map succeeds");
        let reachable = reachable_user_tables(guard.pml4_pa);
        assert_eq!(reachable.len(), 6, "two subtrees of PDPT+PD+PT each");
        for t in &reachable {
            assert!(
                guard.mapping_tables.contains(t),
                "table page {t:#x} is reachable but not owned by the proc"
            );
        }
        guard.free_user_mappings();
        guard.state = ProcState::Moribund;
    }

    // ---------------------------------------------------------------
    // The evictor on the page cache's reverse map
    // ---------------------------------------------------------------

    /// A candidate for `frame` with these reverse-map entries.
    fn candidate(frame: u64, kind: PageKind, rmaps: Vec<RmapEntry>) -> EvictionCandidate {
        EvictionCandidate {
            key: PageKey::new(0x7e, (frame / PAGE_SIZE_4K as u64) as u32),
            pa: PhysAddr::new(frame),
            kind,
            rmaps,
        }
    }

    /// Map `frame` at `va` in `proc` as `kind` — the leaf, then the record,
    /// the order a page-in publishes — with no page cache involved.
    fn map_frame(proc: &mut Proc, va: usize, frame: u64, kind: SegKind) {
        let created = pml4_map_user(proc.pml4_pa, va, frame, kind.pte()).expect("the user map succeeds");
        for page in created.into_iter().flatten() {
            proc.mapping_tables.push(page);
        }
        proc.mapping_log.insert(MappingRecord::at(va, frame as usize, kind)).expect("the record");
    }

    /// The reverse-map entry of `va` in `proc`.
    fn entry(proc: &Proc, va: usize) -> RmapEntry {
        RmapEntry { proc_slot: proc.rmap_slot(), page_va: va }
    }

    /// The leaf entry at `va` (`Some(0)` once cleared), or `None` when a
    /// level of the table is absent.
    fn leaf(proc: &Proc, va: usize) -> Option<u64> {
        pml4_leaf_slot(proc.pml4_pa, va).map(|slot| {
            // SAFETY: `pml4_leaf_slot` names the leaf slot of a table page
            // the seam allocated for this proc; the read is 8 bytes inside it.
            unsafe { slot.read() }
        })
    }

    /// The first table index with no process in it.
    fn empty_table_slot() -> u16 {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let Some(at) = table.procs.iter().position(|slot| slot.is_none()) else {
            panic!("the host table is full");
        };
        at as u16
    }

    /// Inspect only records named by the victim's reverse mappings.
    #[test]
    fn evictor_clears_exactly_the_mappings_the_reverse_map_names() {
        let mut a = new_user_proc("evict-a").expect("construction succeeds");
        let mut b = new_user_proc("evict-b").expect("construction succeeds");
        let mut c = new_user_proc("evict-c").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let (va_a, va_b, va_c) = (0x0040_0000usize, 0x0040_1000, 0x0040_2000);
        map_frame(&mut a, va_a, frame, SegKind::Text);
        map_frame(&mut b, va_b, frame, SegKind::Text);
        map_frame(&mut c, va_c, frame, SegKind::Text);

        let outcome = evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va_a), entry(&b, va_b)]));
        assert_eq!(outcome, EvictOutcome::Dropped(Some(va_a)), "the first cleared address comes back for the flush");
        assert_eq!(leaf(&a, va_a), Some(0), "a's leaf is cleared");
        assert_eq!(leaf(&b, va_b), Some(0), "b's leaf is cleared");
        assert!(a.mapping_log.get(va_a).is_none(), "a's record is dropped");
        assert!(b.mapping_log.get(va_b).is_none(), "b's record is dropped");
        assert_eq!(leaf(&c, va_c).map(|pte| pte & PTE_FRAME), Some(frame), "c is not in the map: its leaf stays");
        assert_eq!(c.mapping_log.get(va_c).map(|rec| rec.phys as u64), Some(frame), "and its record");

        // c still owns the frame; a and b no longer name it.
        c.free_user_mappings();
        a.free_user_mappings();
        b.free_user_mappings();
    }

    /// An untouched-data frame is private: one owner is evicted, two are
    /// not (the remote flush of a data page reaches one address, and a
    /// frame shared without being marked dirty is no candidate of this
    /// path's).
    #[test]
    fn evictor_takes_a_private_data_page_and_keeps_a_shared_one() {
        let mut a = new_user_proc("evict-data-a").expect("construction succeeds");
        let mut b = new_user_proc("evict-data-b").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let (va_a, va_b) = (0x0040_0000usize, 0x0040_1000);
        map_frame(&mut a, va_a, frame, SegKind::Data);
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::UntouchedData, vec![entry(&a, va_a)])),
            EvictOutcome::Dropped(Some(va_a))
        );
        assert_eq!(leaf(&a, va_a), Some(0));
        assert!(a.mapping_log.get(va_a).is_none());

        map_frame(&mut a, va_a, frame, SegKind::Data);
        map_frame(&mut b, va_b, frame, SegKind::Data);
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::UntouchedData, vec![entry(&a, va_a), entry(&b, va_b)])),
            EvictOutcome::Skipped
        );
        assert_eq!(leaf(&a, va_a).map(|pte| pte & PTE_FRAME), Some(frame));
        assert_eq!(leaf(&b, va_b).map(|pte| pte & PTE_FRAME), Some(frame));
        assert!(a.mapping_log.get(va_a).is_some() && b.mapping_log.get(va_b).is_some());

        // With no page cache in this build each record would free the
        // frame: b's goes first, so a's walk frees it exactly once.
        b.mapping_log.remove(va_b);
        pml4_unmap_user(b.pml4_pa, va_b);
        a.free_user_mappings();
        b.free_user_mappings();
    }

    /// An entry is a mapping only once the process's record names the
    /// frame at that address.  Until then it is a fault on the process's
    /// own CPU still installing the mapping (or a process on its way out):
    /// never an absence, so the frame stays — with every other mapping of
    /// it intact.
    #[test]
    fn evictor_keeps_a_frame_with_an_entry_whose_mapping_is_not_installed() {
        let mut a = new_user_proc("evict-pending-a").expect("construction succeeds");
        let mut b = new_user_proc("evict-pending-b").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let other = alloc_phys_page().expect("another frame");
        let (va_a, va_b) = (0x0040_0000usize, 0x0040_1000);
        map_frame(&mut a, va_a, frame, SegKind::Text);

        // b's entry, but no record of b's names the frame yet.
        let pending = vec![entry(&a, va_a), entry(&b, va_b)];
        assert_eq!(evict_user_frame(&candidate(frame, PageKind::SharedText, pending)), EvictOutcome::Skipped);
        assert_eq!(leaf(&a, va_a).map(|pte| pte & PTE_FRAME), Some(frame), "the installed mapping is untouched");
        assert!(a.mapping_log.get(va_a).is_some());

        // b's record names another frame at that address.
        map_frame(&mut b, va_b, other, SegKind::Text);
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va_a), entry(&b, va_b)])),
            EvictOutcome::Skipped
        );
        assert_eq!(leaf(&b, va_b).map(|pte| pte & PTE_FRAME), Some(other));

        // An entry for a table slot with no process in it.
        let orphan = empty_table_slot();
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va_a), RmapEntry { proc_slot: orphan, page_va: va_b }])),
            EvictOutcome::Skipped
        );

        // Only entries without records: a process that has taken its log
        // to exit and not dropped its entries yet.
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![RmapEntry { proc_slot: orphan, page_va: va_b }])),
            EvictOutcome::Skipped
        );
        assert_eq!(leaf(&a, va_a).map(|pte| pte & PTE_FRAME), Some(frame));

        // a frees `frame`, b's own walk frees `other`.
        a.free_user_mappings();
        b.free_user_mappings();
    }

    /// A record is published after its leaf, so a record without a leaf of
    /// its own is not a state to evict from: what was cleared goes back.
    #[test]
    fn evictor_keeps_a_frame_whose_record_has_no_leaf_of_its_own() {
        let mut a = new_user_proc("evict-leafless").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let other = alloc_phys_page().expect("another frame");
        let va = 0x0040_0000usize;

        // A record, no leaf.
        a.mapping_log.insert(MappingRecord::at(va, frame as usize, SegKind::Text)).expect("the record");
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va)])),
            EvictOutcome::Skipped
        );
        assert!(a.mapping_log.get(va).is_some(), "the record stays");

        // A record for this frame, a leaf that maps another.
        map_frame(&mut a, va, other, SegKind::Text);
        a.mapping_log.insert(MappingRecord::at(va, frame as usize, SegKind::Text)).expect("the record");
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va)])),
            EvictOutcome::Skipped
        );
        assert_eq!(leaf(&a, va).map(|pte| pte & PTE_FRAME), Some(other), "the other frame's leaf is put back");

        // Put the record right; c's exit frees `other`, `frame` was never mapped.
        a.mapping_log.insert(MappingRecord::at(va, other as usize, SegKind::Text)).expect("the record");
        a.free_user_mappings();
        free_phys_page(frame);
    }

    /// A leaf the CPU has already marked dirty is restored where it was,
    /// record and all: the frame is written memory now, never droppable.
    #[test]
    fn evictor_restores_a_frame_a_concurrent_write_dirtied() {
        let mut a = new_user_proc("evict-dirty").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let va = 0x0040_0000usize;
        map_frame(&mut a, va, frame, SegKind::Data);
        let slot = pml4_leaf_slot(a.pml4_pa, va).expect("the leaf slot");
        // SAFETY: `pml4_leaf_slot` names the 8-byte-aligned leaf slot in a
        // table page the seam allocated for this proc; `AtomicU64` has the
        // same layout as the entry (pte_swap_zero's own contract).
        unsafe { (&*(slot as *const AtomicU64)).fetch_or(PTE_D, Ordering::SeqCst) };

        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::UntouchedData, vec![entry(&a, va)])),
            EvictOutcome::DirtyRestored
        );
        let pte = leaf(&a, va).expect("the table level is there");
        assert_eq!(pte & PTE_FRAME, frame, "the leaf is back");
        assert_ne!(pte & PTE_D, 0, "dirty as the CPU left it");
        assert!(a.mapping_log.get(va).is_some(), "the record stays");

        a.free_user_mappings();
    }

    /// A dirty abort or a canceled take must restore the leaf without the
    /// retiring mark. A stale mark would block subsequent pins.
    #[test]
    fn evictor_gives_a_leaf_back_without_the_takers_mark() {
        use crate::usermem::UserAddressSpace as _;

        // The dirty abort: the process wrote the page between the sweep's
        // choice and its clear.
        let mut a = new_user_proc("evict-giveback-dirty").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let va = 0x0040_0000usize;
        map_frame(&mut a, va, frame, SegKind::Data);
        let slot = pml4_leaf_slot(a.pml4_pa, va).expect("the leaf slot");
        // SAFETY: `pml4_leaf_slot` names the 8-byte-aligned leaf slot in a
        // table page the seam allocated for this proc; `AtomicU64` has the
        // same layout as the entry (pte_swap_zero's own contract).
        unsafe { (&*(slot as *const AtomicU64)).fetch_or(PTE_D, Ordering::SeqCst) };
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::UntouchedData, vec![entry(&a, va)])),
            EvictOutcome::DirtyRestored
        );
        assert!(a.leaf_holds(va, frame as u64), "the dirty leaf is given back as the process's own");

        a.free_user_mappings();

        // A take called off: a's leaf was cleared when b's turned out not to
        // be there.  What was cleared goes back the same way.
        let mut a = new_user_proc("evict-giveback-a").expect("construction succeeds");
        let mut b = new_user_proc("evict-giveback-b").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let (va_a, va_b) = (0x0040_0000usize, 0x0040_1000);
        map_frame(&mut a, va_a, frame, SegKind::Text);
        b.mapping_log.insert(MappingRecord::at(va_b, frame as usize, SegKind::Text)).expect("the record");
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va_a), entry(&b, va_b)])),
            EvictOutcome::Skipped
        );
        assert!(a.leaf_holds(va_a, frame as u64), "a's cleared leaf is given back as a's own");
        assert!(a.mapping_log.get(va_a).is_some(), "the record stays");

        // a's walk frees `frame`; b never mapped it.
        b.mapping_log.remove(va_b);
        a.free_user_mappings();
        b.free_user_mappings();
    }

    /// Give a process waiting for a frame a second chance on accessed pages so it
    /// can run again after the allocation.
    #[test]
    fn evictor_leaves_a_waiters_accessed_page() {
        let mut a = new_user_proc("evict-wait").expect("construction succeeds");
        let frame = alloc_phys_page().expect("a frame");
        let cold = alloc_phys_page().expect("a frame");
        let (va, va_cold) = (0x0040_0000usize, 0x0040_1000);
        map_frame(&mut a, va, frame, SegKind::Text);
        map_frame(&mut a, va_cold, cold, SegKind::Text);
        let slot = pml4_leaf_slot(a.pml4_pa, va).expect("the leaf slot");
        // SAFETY: `pml4_leaf_slot` names the 8-byte-aligned leaf slot in a
        // table page the seam allocated for this proc; `AtomicU64` has the
        // same layout as the entry (pte_swap_zero's own contract).
        unsafe { (&*(slot as *const AtomicU64)).fetch_or(PTE_A, Ordering::SeqCst) };

        a.frame_wait.store(1, Ordering::Relaxed);
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va)])),
            EvictOutcome::Skipped,
            "a waiter's accessed page stays"
        );
        assert_eq!(leaf(&a, va).map(|pte| pte & PTE_FRAME), Some(frame), "the leaf stays");
        assert_ne!(leaf(&a, va), Some(0), "and is not cleared");
        assert!(leaf(&a, va).is_some_and(|pte| pte & PTE_A != 0), "accessed as the CPU left it");
        assert!(a.mapping_log.get(va).is_some(), "the record stays");
        assert_eq!(
            evict_user_frame(&candidate(cold, PageKind::SharedText, vec![entry(&a, va_cold)])),
            EvictOutcome::Dropped(Some(va_cold)),
            "a page of the same waiter that was not accessed is taken"
        );
        free_phys_page(cold);

        a.frame_wait.store(0, Ordering::Relaxed);
        assert_eq!(
            evict_user_frame(&candidate(frame, PageKind::SharedText, vec![entry(&a, va)])),
            EvictOutcome::Dropped(Some(va)),
            "once it runs, the page is taken like any other"
        );
        free_phys_page(frame);
        a.free_user_mappings();
    }

}

/// The fd-group release and the bare-rfork split (release_fd_group,
/// split_fd_group_in_place) with real devpipe pipes; aarch64 carries the
/// same checks. In this case a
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

    /// Concurrent final sharers must drain exactly once or a pipe reader can wait
    /// forever for EOF.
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

/// Attached segments through the mock-proc seam: the
/// classification, the guard page's leaf, fork's copy-or-share rule,
/// exec's division with the pages kept, and release — with every frame
/// accounted.
#[cfg(test)]
mod attach_tests {
    use super::*;
    use port::attach::{Class, SG_CEXEC, SG_RONLY, attach, partition_for_exec};
    use port::rfork::RFPROC;

    const P: usize = PAGE_SIZE_4K;

    /// A proc with a segment map and an attached segment of `class` and
    /// `attr` at `base`, `pages` pages, every page resident (a zero page
    /// recorded with the kind the attribute names).  The guard, the base,
    /// and the frames the bare proc held before any page was mapped.
    fn proc_with_segment(class: Class, attr: u64, pages: usize) -> (ProcGuard, usize, usize) {
        let mut proc = new_user_proc("attachee").expect("construction succeeds");
        let empty = VirtRange::with_end(0x1000_0000, 0x1000_0000);
        proc.segments = Some(aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            empty.clone(),
        ));
        let base = 0x3000_0000;
        let segments = proc.segments.clone().unwrap();
        let segment =
            attach(&segments.image_ranges(), &[], class, attr, base, pages * P, usize::MAX)
                .expect("the segment attaches");
        // The bare proc's frames before any page: its root table (the
        // host seam's stack block is not a frame).
        let bare = frames_outstanding();
        proc.segments.as_mut().unwrap().attached.push(segment);
        let kind = if segment.ronly { SegKind::AttachedReadOnly } else { SegKind::Attached };
        for page in 0..pages {
            proc.map_user_page(base + page * P, kind).expect("a resident page");
        }
        (proc, base, bare)
    }

    /// The leaf entry at `va`, or `None` when a level is absent.
    fn leaf(proc: &Proc, va: usize) -> Option<u64> {
        pml4_leaf_slot(proc.pml4_pa, va).map(|slot| {
            // SAFETY: the slot names a leaf entry in a table page the seam
            // allocated for this proc; the read is 8 bytes inside it.
            unsafe { slot.read() }
        })
    }

    /// Read the child with `pid` under the table's lock.
    fn with_child<R>(pid: u64, f: impl FnOnce(&Proc) -> R) -> R {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let child =
            table.procs.iter().flatten().find(|p| p.pid == pid).expect("the child is in its slot");
        f(child)
    }

    /// Reach the child with `pid` as its own CPU would — without the
    /// lock — and let `f` at it.
    fn with_child_mut<R>(pid: u64, f: impl FnOnce(&mut Proc) -> R) -> R {
        let child = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == pid)
                .map(|p| ptr::addr_of!(*p) as *mut Proc)
                .expect("the child is in its slot")
        };
        // SAFETY: the child is this test's alone (its parent is in this
        // thread and does not touch it meanwhile), reached as the
        // kernel's own CPU reaches its current proc.
        unsafe { f(&mut *child) }
    }

    /// A child's exit through the table functions: its mappings go, its
    /// root page and stack go back (what `reap` does), its slot with them.
    fn retire(pid: u64, bare: usize) {
        let (root_pa, stack, slot) = with_child_mut(pid, |child| {
            child.free_user_mappings();
            child.state = ProcState::Moribund;
            let entry = child.take_reap_record();
            (entry.pml4_pa, entry.kstack_pa, entry.slot)
        });
        free_phys_page(root_pa);
        if stack != 0 {
            kstack::free(stack);
        }
        super::free_dead_slot(slot, pid);
        assert!(crate::proc::frames_outstanding() >= bare);
    }

    /// How many sharers the RFMEM table counts for a frame.
    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).map.get(&frame).copied()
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

    /// An attached segment answers `classify` by its attribute — the kind
    /// is the leaf its pages map with — and `validate_user_range` accepts
    /// a range inside one; the image's own classification is unchanged.
    #[test]
    fn an_attached_segment_classifies_by_its_attribute() {
        let (mut proc, base, _) = proc_with_segment(Class::Memory, SG_RONLY, 1);
        {
            let segments = proc.segments.as_ref().unwrap();
            assert_eq!(
                segments.classify(base),
                Some(SegKind::AttachedReadOnly),
                "SG_RONLY: read-only"
            );
            assert_eq!(segments.classify(base + 0x234), Some(SegKind::AttachedReadOnly));
            assert_eq!(
                segments.classify(base + P),
                None,
                "the next page is not in a one-page segment"
            );
            assert_eq!(segments.attached_at(base).map(|seg| seg.ronly), Some(true));
            assert_eq!(
                segments.classify(0x20_0800),
                Some(SegKind::Text),
                "the image's ranges still answer"
            );
            assert_eq!(segments.classify(0x5000_0000), None, "and what is nobody's is nobody's");
        }
        assert!(proc.validate_user_range(base as u64, P as u64, true).is_ok());
        assert!(
            proc.validate_user_range(base as u64, 2 * P as u64, true).is_err(),
            "one page only"
        );
        let (proc, base, _) = proc_with_segment(Class::Shared, 0, 1);
        assert_eq!(proc.segments.as_ref().unwrap().classify(base), Some(SegKind::Attached));
    }

    /// The two kinds name their leaves: an attached page maps writable and
    /// no-execute like bss, a read-only one without the write bit.
    #[test]
    fn the_kinds_name_their_leaves() {
        assert_eq!(SegKind::Attached.pte(), SegKind::Bss.pte());
        assert_eq!(SegKind::AttachedReadOnly.pte(), SegKind::Attached.pte() & !PTE_RW);
        assert_ne!(SegKind::AttachedReadOnly.pte() & PTE_NX, 0, "no-execute, as every data leaf");
        assert_ne!(SegKind::AttachedReadOnly.pte() & PTE_US, 0, "and user-accessible");
        let (proc, base, _) = proc_with_segment(Class::Memory, SG_RONLY, 1);
        assert_eq!(leaf(&proc, base).unwrap() & PTE_RW, 0, "the resident guard page is read-only");
        let (proc, base, _) = proc_with_segment(Class::Memory, 0, 1);
        assert_ne!(
            leaf(&proc, base).unwrap() & PTE_RW,
            0,
            "and an ordinary attached page writable"
        );
        // Both are anonymous to the page cache.
        let (proc, base, _) = proc_with_segment(Class::Memory, SG_RONLY, 1);
        let segments = proc.segments.as_ref().unwrap();
        assert_eq!(
            segments.page_key(1, 1, 1, &MappingRecord::at(base, 0x1000, SegKind::AttachedReadOnly)),
            None
        );
        assert_eq!(
            segments.page_key(1, 1, 1, &MappingRecord::at(base, 0x1000, SegKind::Attached)),
            None
        );
    }

    /// A record's cache key is its page's in the table: a
    /// text or rodata page that is one whole page of the image is keyed by
    /// that page, for every process alike; a writable page is the proc's
    /// own, salted by pid and exec generation; zeros are nobody's.
    #[test]
    fn a_records_key_is_its_pages_in_the_table() {
        let mut segments = aout_shaped(
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1800),
            VirtRange::with_end(0x40_1800, 0x40_3000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        segments.attached.push(AttachedSeg {
            base: 0x60_0000,
            top: 0x60_1000,
            shared: false,
            ronly: false,
            cexec: false,
            segment: None,
        });
        let key = |kind: SegKind, va: usize| {
            segments.page_key(9, 5, 1, &MappingRecord::at(va, 0x1000, kind))
        };
        // Text: the page of the image it is.  (The fixture's text reads the
        // image from its first byte.)
        assert_eq!(key(SegKind::Text, 0x20_0000), Some(PageKey::new(9, 0)));
        // Data: the proc's own.  Its last page holds the heap's head and
        // is a data page whole.
        let salt = 5u32.rotate_left(7) ^ 1u32.wrapping_mul(0x9E37_79B1);
        assert_eq!(key(SegKind::Data, 0x40_0000), Some(PageKey::new(9 ^ salt, 0x400)));
        assert_eq!(key(SegKind::Data, 0x40_1000), Some(PageKey::new(9 ^ salt, 0x401)));
        // Zeros are nobody's: the heap, the stack, the Tos, an attached page.
        assert_eq!(key(SegKind::Bss, 0x40_2000), None);
        assert_eq!(key(SegKind::Stack, 0x7f00_0000_0000), None);
        assert_eq!(key(SegKind::Tos, 0x7f00_0000_0000 - 0x2000), None);
        assert_eq!(key(SegKind::Attached, 0x60_0000), None);
        assert_eq!(key(SegKind::AttachedReadOnly, 0x60_0000), None);
        // Rodata is text's alike, and a writable page stays the proc's own
        // though it is one whole page of the image.
        let mut image = segments.clone();
        image.image = port::image::Image::new(
            &[
                image_seg(0x20_0000, 0x1000, 0, 0x1000, true, false),
                image_seg(0x30_0000, 0x1000, 0x5000, 0x1000, false, false),
                image_seg(0x50_0000, 0x1000, 0x3000, 0x1000, false, true),
            ],
            0x20_0000,
            0x6000,
            usize::MAX,
        )
        .unwrap();
        let key = |kind: SegKind, va: usize| {
            image.page_key(9, 5, 1, &MappingRecord::at(va, 0x1000, kind))
        };
        assert_eq!(key(SegKind::Rodata, 0x30_0000), Some(PageKey::new(9, 5)));
        assert_eq!(key(SegKind::Data, 0x50_0000), Some(PageKey::new(9 ^ salt, 0x500)));
        assert_eq!(key(SegKind::Text, 0x20_0000), Some(PageKey::new(9, 0)));
    }

    /// The record's kind survives the log's encoding.
    #[test]
    fn the_log_keeps_the_attached_kinds() {
        let (proc, base, _) = proc_with_segment(Class::Memory, SG_RONLY, 1);
        assert_eq!(proc.mapping_log.get(base).map(|rec| rec.kind), Some(SegKind::AttachedReadOnly));
    }

    /// Fork: a `memory` segment's page is copied — the child's record is
    /// another frame of the same kind — and a `shared` segment's is the
    /// parent's frame, kept alive until the last sharer lets it go; the
    /// child's segment list is the parent's.
    #[test]
    fn fork_copies_a_memory_segment_and_shares_a_shared_one() {
        let frame = crate::dat::Ureg::zeroed();
        let (mut parent, base, bare) = proc_with_segment(Class::Memory, 0, 2);
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFNOWAIT, None).expect("the fork");
        let parent_page = parent.mapping_log.get(base).unwrap();
        with_child(child_pid, |child| {
            let child_page = child.mapping_log.get(base).unwrap();
            assert_ne!(child_page.phys, parent_page.phys, "a memory segment's page is copied");
            assert_eq!(child_page.kind, parent_page.kind);
            assert_eq!(
                child.segments.as_ref().unwrap().attached,
                parent.segments.as_ref().unwrap().attached,
                "the child's segment list is the parent's"
            );
            assert_ne!(leaf(child, base).unwrap() & PTE_RW, 0);
        });
        retire(child_pid, bare);
        assert!(parent.mapping_log.get(base).is_some(), "the parent's page is its own still");

        let (mut parent, base, bare) = proc_with_segment(Class::Shared, SG_RONLY, 1);
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFNOWAIT, None).expect("the fork");
        let page = parent.mapping_log.get(base).unwrap();
        let frame = page.phys as u64;
        assert_eq!(sharers(frame), Some(2), "the fork counted the child as a sharer");
        with_child(child_pid, |child| {
            let child_page = child.mapping_log.get(base).unwrap();
            assert_eq!(child_page.phys, page.phys, "a shared segment's page is the parent's frame");
            assert_eq!(child_page.kind, SegKind::AttachedReadOnly);
            assert_eq!(leaf(child, base).unwrap() & PTE_RW, 0, "and read-only in the child too");
        });
        // The frame goes back at its last sharer: the child's release
        // leaves it (the parent holds it)…
        with_child_mut(child_pid, |child| {
            assert_eq!(child.release_pages(base, base + P), 1, "the child's record went");
        });
        assert_eq!(sharers(frame), Some(1), "and the shared frame stays, the parent's");
        retire(child_pid, bare);
        assert!(parent.mapping_log.get(base).is_some());
        // …and the parent's frees it.
        let out = frames_outstanding();
        assert_eq!(parent.release_pages(base, base + P), 1);
        assert_eq!(sharers(frame), None, "the last sharer's release takes the frame");
        assert_eq!(
            frames_outstanding(),
            out - 1 - 1,
            "the page and the window's table with it (MEM-24); the log keeps its blocks while it has records"
        );
    }

    /// The std's thread backend rests on two facts of a shared-memory
    /// fork: the child's Tos page is a copy
    /// of the parent's — a frame of its own, so a thread keeps a thread-
    /// local pointer of its own at the page's top — and so is a `memory`
    /// segment (a thread's stack), while a data page is the parent's
    /// frame.  With RFMEM the whole data segment and bss are shared; the
    /// Tos page and an attached `memory` segment are not.
    #[test]
    fn an_rfmem_fork_keeps_the_tos_page_and_a_memory_segment_the_childs_own() {
        let frame = crate::dat::Ureg::zeroed();
        let (mut parent, base, bare) = proc_with_segment(Class::Memory, 0, 1);
        // The parent's data page, resident: what RFMEM shares.
        let data = 0x40_0000; // the fixture's data page (proc_with_segment)
        let data_pa = parent.map_user_page(data, SegKind::Data).expect("a data page");
        // The Tos page, where exec seeds it: the top page of the stack.
        let tos_page = crate::exec::USTACKTOP - P;
        let tos_pa = parent.map_user_page(tos_page, SegKind::Stack).expect("the Tos page");
        let stack_pa = parent.mapping_log.get(base).expect("the segment's page").phys as u64;
        // A byte in each of the three: the Tos page's top slot, the
        // segment's first byte, the data page's first.
        // SAFETY: the three frames were mapped for this test's parent a
        // few lines above, and one byte is written inside each.
        unsafe {
            phys_ptr_mut(tos_pa).add(P - 8).write(0x5a);
            phys_ptr_mut(stack_pa).write(0xa5);
            phys_ptr_mut(data_pa).write(0x37);
        }
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None).expect("the shared-memory fork");
        with_child(child_pid, |child| {
            let tos = child.mapping_log.get(tos_page).expect("the child has the Tos page");
            assert_eq!(tos.kind, SegKind::Stack);
            assert_ne!(tos.phys as u64, tos_pa, "the child's Tos page is a frame of its own");
            let stack = child.mapping_log.get(base).expect("the child has the segment's page");
            assert_eq!(stack.kind, SegKind::Attached);
            assert_ne!(stack.phys as u64, stack_pa, "under RFMEM too a memory segment is copied");
            let shared = child.mapping_log.get(data).expect("the child has the data page");
            assert_eq!(shared.phys as u64, data_pa, "a data page is the parent's frame");
            assert_eq!(sharers(data_pa), Some(2), "counted for the child");
            // SAFETY: the child's three frames, named by its own records
            // under the table's lock; one byte is read inside each.
            unsafe {
                assert_eq!(phys_ptr(tos.phys as u64).add(P - 8).read(), 0x5a, "the Tos copy holds the bytes");
                assert_eq!(phys_ptr(stack.phys as u64).read(), 0xa5, "the segment copy holds them");
                assert_eq!(phys_ptr(shared.phys as u64).read(), 0x37, "the shared page is one");
            }
            // The child writes its slot: a thread installing its table.
            // SAFETY: the child's own Tos frame; one byte inside it.
            unsafe { phys_ptr_mut(tos.phys as u64).add(P - 8).write(0xc3) };
        });
        // SAFETY: the parent's Tos frame, its record's still; one byte is
        // read inside it.
        unsafe {
            assert_eq!(phys_ptr(tos_pa).add(P - 8).read(), 0x5a, "the parent's slot is its own");
        }
        retire(child_pid, bare);
        assert_eq!(sharers(data_pa), Some(1), "the child's exit leaves the data page the parent's");
    }

    /// `rfork(RFSTACK)` — what the std's `thread::scope`
    /// needs: a thread reads the spawning thread's frame, not a copy made
    /// at the fork.  The parent's stack pages are the child's frames, the
    /// Tos page stays the child's own (its thread-local
    /// pointer), and the child starts on the stack pointer the call
    /// named, not on the stack it now shares.
    #[test]
    fn an_rfstack_fork_shares_the_stack_pages_but_not_the_tos_page() {
        let mut frame = crate::dat::Ureg::zeroed();
        let (mut parent, _base, bare) = proc_with_segment(Class::Memory, 0, 1);
        let stack = parent.segments.as_ref().unwrap().stack.0.start;
        let page = stack + 0x1000;
        let page_pa = parent.map_user_page(page, SegKind::Stack).expect("a stack page");
        // Where exec seeds the Tos: the top page of the stack segment.
        let tos_page = crate::exec::USTACKTOP - P;
        let tos_pa = parent.map_user_page(tos_page, SegKind::Stack).expect("the Tos page");
        // SAFETY: the two frames were mapped for this test's parent a few
        // lines above; one byte is written inside each.
        unsafe {
            phys_ptr_mut(page_pa).write(0xa5);
            phys_ptr_mut(tos_pa).add(P - 8).write(0x5a);
        }
        // The parent runs on its stack segment, below the page lent.
        frame.sp = (page + 0x800) as u64;
        let own = stack + 0x8000;
        assert!(!parent.stack_shared, "a process that forked no thread holds its stack alone");
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT | RFSTACK, Some(own))
            .expect("the thread's fork");
        assert!(parent.stack_shared, "the parent's stack pages are the child's from now on");
        with_child(child_pid, |child| {
            assert!(child.stack_shared, "and the child's are the parent's");
            let rec = child.mapping_log.get(page).expect("the child has the stack page");
            assert_eq!(rec.kind, SegKind::Stack);
            assert_eq!(rec.phys as u64, page_pa, "the parent's frame, not a copy");
            assert_eq!(sharers(page_pa), Some(2), "counted for the child");
            assert_eq!(leaf(child, page).unwrap() & PTE_RW, PTE_RW, "writable in the child too");
            let tos = child.mapping_log.get(tos_page).expect("the child has the Tos page");
            assert_eq!(tos.kind, SegKind::Stack);
            assert_ne!(tos.phys as u64, tos_pa, "the Tos page is a frame of its own");
            assert_eq!(sharers(tos_pa), None, "and not shared: no second holder is counted");
            // The child's frame: the stack pointer the call named, and 0
            // in ax, read where the fork wrote it (the kernel alias of the
            // child's top kernel-stack page).
            // SAFETY: `kstack_pas`' last page is the child's, recorded at
            // construction; the Ureg lies inside it (the fork's own offset).
            let seeded = unsafe {
                &*(phys_ptr(child.kstack_pas[KSTACK_PAGES - 1]).add(P - core::mem::size_of::<Ureg>())
                    as *const Ureg)
            };
            assert_eq!(seeded.sp, own as u64, "the child starts on its own stack");
            assert_eq!(seeded.ax, 0, "the child's wire result");
            assert_eq!(seeded.pc, frame.pc, "and it returns from the call like any fork");
            // A write through the child's record is a write to the parent's byte.
            // SAFETY: the child's record names the frame mapped above; one
            // byte is written inside it.
            unsafe { phys_ptr_mut(rec.phys as u64).add(8).write(0xc3) };
        });
        // SAFETY: the parent's two frames, their records' still; one byte
        // is read inside each.
        unsafe {
            assert_eq!(phys_ptr(page_pa).read(), 0xa5, "the bytes came across");
            assert_eq!(phys_ptr(page_pa).add(8).read(), 0xc3, "what the child wrote, the parent reads");
            assert_eq!(phys_ptr(tos_pa).add(P - 8).read(), 0x5a, "the parent's Tos slot is its own");
        }
        retire(child_pid, bare);
        assert_eq!(sharers(page_pa), Some(1), "the child's exit leaves the stack page the parent's");
        assert!(parent.stack_shared, "the flag stands: only an exec clears it");
    }

    /// The segment the parent RUNS on — a spawned thread's stack — is of
    /// the shared class from the RFSTACK fork on: its present pages are
    /// the child's frames, both lists say shared (so every later fork
    /// shares it, the flag or no: a grandchild reads a grandparent's
    /// frame), and a private segment the parent merely holds is copied
    /// for the child and stays private, as before.
    #[test]
    fn an_rfstack_fork_shares_the_segment_the_parent_runs_on() {
        let mut frame = crate::dat::Ureg::zeroed();
        let (mut parent, base, bare) = proc_with_segment(Class::Memory, 0, 1);
        // A stack page too: a plain fork after copies it, flag or no.
        let page = parent.segments.as_ref().unwrap().stack.0.start + 0x1000;
        let page_pa = parent.map_user_page(page, SegKind::Stack).expect("a stack page");
        // A second private segment, held and not run on.
        let held_at = 0x4000_0000;
        let segments = parent.segments.clone().unwrap();
        let held =
            attach(&segments.image_ranges(), &[], Class::Memory, 0, held_at, P, usize::MAX)
                .expect("it attaches");
        parent.segments.as_mut().unwrap().attached.push(held);
        let held_pa = parent.map_user_page(held_at, SegKind::Attached).expect("a page");
        let stack_pa = parent.mapping_log.get(base).expect("the stack's page").phys as u64;
        // The segment containing an address, in a process's list.
        fn seg_at(p: &Proc, va: usize) -> AttachedSeg {
            p.segments.as_ref().unwrap().attached_at(va).expect("the segment")
        }
        let running = |p: &Proc| seg_at(p, base);
        let held_seg = |p: &Proc| seg_at(p, held_at);
        // The parent runs on the first segment: a thread on its own stack.
        frame.sp = (base + P - 0x100) as u64;
        assert!(!running(&parent).shared, "a thread's stack is private until it forks a thread");
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT | RFSTACK, Some(held_at + P - 0x100))
                .expect("the thread's fork");
        assert!(running(&parent).shared, "the parent's own list says shared now");
        assert!(!held_seg(&parent).shared, "the segment it merely holds stays private");
        with_child(child_pid, |child| {
            let rec = child.mapping_log.get(base).expect("the child has the stack's page");
            assert_eq!(rec.kind, SegKind::Attached);
            assert_eq!(rec.phys as u64, stack_pa, "the parent's frame, not a copy");
            assert_eq!(sharers(stack_pa), Some(2), "counted for the child");
            assert!(running(child).shared, "and the child's list, mirrored");
            let copy = child.mapping_log.get(held_at).expect("the child has the held page");
            assert_ne!(copy.phys as u64, held_pa, "a private segment the parent merely holds is copied");
            assert_eq!(sharers(held_pa), None, "and its frame is the parent's alone");
            assert!(!held_seg(child).shared, "private in the child too");
        });
        // A plain fork after: the class decides — the stack's segment is
        // shared without the flag; the stack segment's page is copied (no
        // flag) and the child's stack pages are its own.
        let plain =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None).expect("the plain fork");
        with_child(plain, |child| {
            assert_eq!(child.mapping_log.get(base).unwrap().phys as u64, stack_pa, "shared by its class");
            assert_eq!(sharers(stack_pa), Some(3));
            assert_ne!(child.mapping_log.get(page).unwrap().phys as u64, page_pa, "the stack page is copied");
            assert!(!child.stack_shared, "the plain fork's child holds its stack pages alone");
            assert!(running(child).shared);
            assert!(!held_seg(child).shared);
        });
        retire(plain, bare);
        retire(child_pid, bare);
        assert_eq!(sharers(stack_pa), Some(1), "the segment is the parent's alone again");
        assert!(running(&parent).shared, "and of the shared class for good: a class is not unmade");
    }

    /// A failed RFSTACK fork's residue goes: the child never ran, so the
    /// parent holds the pages alone again — the pager may take its stack
    /// pages, and the segment it runs on is private again.
    #[test]
    fn a_failed_rfstack_fork_leaves_the_parent_as_it_was() {
        let (mut parent, base, _bare) = proc_with_segment(Class::Memory, 0, 1);
        let child = new_user_proc("neverrun").expect("the child");
        let sp = (base + P - 0x100) as usize;
        let prev_stack_shared = parent.stack_shared;
        let prev_at_shared = Some(parent.segments.as_ref().unwrap().attached[0].shared);
        parent.stack_shared = true;
        rfstack_prepare(&mut parent, sp).expect("the preparation");
        assert!(parent.segments.as_ref().unwrap().attached[0].shared, "of the shared class");
        rfstack_undo(&mut parent, sp, prev_stack_shared, prev_at_shared);
        assert!(!parent.stack_shared, "the pager's again");
        assert!(!parent.segments.as_ref().unwrap().attached[0].shared, "private again");
        unwind_unrun_child(child, "test: the copy failed");
    }

    /// Reject family growth that would overwrite an attachment retained only by a
    /// sibling.
    #[test]
    fn a_family_break_is_refused_over_a_siblings_segment() {
        let _alone = gate_tests_alone();
        let frame = crate::dat::Ureg::zeroed();
        let (mut parent, _base, bare) = proc_with_segment(Class::Memory, 0, 1);
        // A segment on the page above the break: a stack, placed where
        // the heap grew next.
        let at = 0x40_2000;
        let segments = parent.segments.clone().unwrap();
        let segment = attach(&segments.image_ranges(), &[], Class::Memory, 0, at, P, usize::MAX)
            .expect("it attaches");
        parent.segments.as_mut().unwrap().attached.push(segment);
        let page = parent.map_user_page(at, SegKind::Attached).expect("a page");
        // SAFETY: the frame was mapped for this test's parent a line
        // above; one byte is written inside it.
        unsafe { phys_ptr_mut(page).write(0xa5) };
        // The fork copies the segment for the child, on frames of its own.
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None)
            .expect("the shared-memory fork");
        let family = parent.rfmem_family.expect("the fork made a family");
        // The spawner's copies go, as `spawn` lets them go.
        let pos =
            parent.segments.as_ref().unwrap().attached.iter().position(|s| s.contains(at)).unwrap();
        let gone = crate::sharedseg::remove_attached(&mut parent, pos);
        parent.release_pages(gone.base, gone.top);
        let old_end = parent.segments.as_ref().unwrap().heap.0.end;
        assert_eq!(old_end, at, "the break is the segment's base");
        assert!(
            !port::attach::break_meets_segment(
                &parent.segments.as_ref().unwrap().attached,
                old_end,
                at + P
            ),
            "the caller's own list names nothing there"
        );
        let held = frames_outstanding();

        // The family's break to the far side of the page.
        let out = rfmem_brk_set(family, old_end, at + P);

        assert_eq!(out.unwrap_err(), "brk: segments overlap", "the sibling's segment refuses it");
        with_child(child_pid, |child| {
            let rec = child.mapping_log.get(at).expect("the child's segment page stays");
            assert_eq!(rec.kind, SegKind::Attached, "still the segment's");
            assert_eq!(child.segments.as_ref().unwrap().heap.0.end, at, "the child's break stays");
            // SAFETY: the child's segment frame, named by its own record
            // under the table's lock; one byte is read inside it.
            unsafe {
                assert_eq!(phys_ptr(rec.phys as u64).read(), 0xa5, "the copy holds the byte");
            }
        });
        assert_eq!(parent.segments.as_ref().unwrap().heap.0.end, at, "the caller's break stays");
        assert!(parent.mapping_log.get(at).is_none(), "nothing was mapped into the caller");
        assert_eq!(frames_outstanding(), held, "a refused break takes no frame");
        retire(child_pid, bare);
    }

    /// A fork by a family member waits for an arm in flight.  The fork
    /// reads the parent's mappings and its break, and an arm moves both: a
    /// child cloned across an arm could carry the new break without the
    /// grown pages (pages of zeros where the family wrote), or the old
    /// break with them (its next break would map the growth again, into
    /// every member, on fresh zero pages).  So a join and an arm never
    /// overlap: whichever comes second waits for the first.  The forker
    /// is a thread of its own — the member's own CPU.
    #[test]
    fn a_fork_by_a_member_waits_for_a_family_arm() {
        let _alone = gate_tests_alone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<u64>();
        let armed = Arc::new(AtomicBool::new(false));
        let forked = Arc::new(AtomicBool::new(false));
        let forker = {
            let armed = armed.clone();
            let forked = forked.clone();
            std::thread::spawn(move || {
                let (mut parent, _base, bare) = proc_with_segment(Class::Memory, 0, 1);
                let frame = crate::dat::Ureg::zeroed();
                let first = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None)
                    .expect("the first fork makes the family");
                ready_tx
                    .send(parent.rfmem_family.expect("a family"))
                    .expect("the test thread is waiting");
                while !armed.load(Ordering::Acquire) {
                    core::hint::spin_loop();
                }
                let second = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None)
                    .expect("the fork under the arm");
                forked.store(true, Ordering::Release);
                retire(second, bare);
                retire(first, bare);
                parent.free_user_mappings();
            })
        };
        let family = ready_rx.recv().expect("the forker reports its family");
        let arm = rfmem_family_members(family);
        assert_eq!(arm.members().len(), 2, "the arm holds the family");
        armed.store(true, Ordering::Release);
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!forked.load(Ordering::Acquire), "the fork waits for the arm in flight");
        drop(arm);
        forker.join().expect("the fork goes on once the arm is gone");
        assert!(forked.load(Ordering::Acquire), "and is made");
    }

    /// An attach by a family member waits for an arm in flight.  The attach
    /// tests the member's own break, and an arm moves every member's: a
    /// segment attached between an arm's test and its mapping would be
    /// mapped over.  So the attach takes the gate a fork takes.  The
    /// attach is made the way the kernel takes it — through the
    /// dispatcher, from an argument block the process's log names (as
    /// `syscall.rs`'s tests' mock stack does).
    #[test]
    fn an_attach_by_a_member_waits_for_a_family_arm() {
        let _alone = gate_tests_alone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<u64>();
        let armed = Arc::new(AtomicBool::new(false));
        let attached = Arc::new(AtomicBool::new(false));
        let attacher = {
            let armed = armed.clone();
            let attached = attached.clone();
            std::thread::spawn(move || {
                let (mut proc, _base, bare) = proc_with_segment(Class::Memory, 0, 1);
                let frame = crate::dat::Ureg::zeroed();
                let child_pid = rfork_clone(&mut proc, &frame, RFPROC | RFMEM | RFNOWAIT, None)
                    .expect("the fork makes a family");
                ready_tx
                    .send(proc.rfmem_family.expect("a family"))
                    .expect("the test thread is waiting");
                // The argument block (attr, class, va, len, fd) at SP+8
                // upward, and the class's name behind it.
                let block: &'static mut [u8; 256] =
                    alloc::boxed::Box::leak(alloc::boxed::Box::new([0u8; 256]));
                let sp = block.as_ptr() as usize;
                block[64..71].copy_from_slice(b"memory\0");
                for (i, slot) in
                    [0u64, (sp + 64) as u64, 0, P as u64, -1i64 as u64].into_iter().enumerate()
                {
                    block[8 + 8 * i..16 + 8 * i].copy_from_slice(&slot.to_le_bytes());
                }
                let page = sp & !(P - 1);
                proc.mapping_log
                    .insert(MappingRecord::at(page, page, SegKind::Stack))
                    .expect("the block's record");
                proc.segments.as_mut().unwrap().stack = VirtRange::with_end(sp, sp + 256);
                while !armed.load(Ordering::Acquire) {
                    core::hint::spin_loop();
                }
                let mut regs = crate::dat::Ureg::zeroed();
                regs.bp = 30; // SEGATTACH (`syscall.rs`'s number)
                regs.sp = sp as u64;
                crate::syscall::dispatch_proc(regs.bp, &mut regs, &mut proc);
                attached.store(true, Ordering::Release);
                let base = regs.ax as usize;
                let errstr = &proc.errstr;
                let n = errstr.iter().position(|&b| b == 0).unwrap_or(ERRMAX);
                assert!(
                    base > 0x3000_0000 && base < crate::exec::USTOP,
                    "the kernel placed the segment: {base:#x} ({})",
                    core::str::from_utf8(&errstr[..n]).unwrap_or("")
                );
                assert_eq!(
                    proc.segments.as_ref().unwrap().attached.len(),
                    2,
                    "the segment is on the list"
                );
                // The record goes before the mappings: the block is a host
                // buffer, not a frame.
                proc.mapping_log.remove(page);
                let at = proc
                    .segments
                    .as_ref()
                    .unwrap()
                    .attached
                    .iter()
                    .position(|segment| segment.base == base)
                    .expect("the attached segment is on the list");
                let gone = crate::sharedseg::remove_attached(&mut proc, at);
                proc.release_pages(gone.base, gone.top);
                retire(child_pid, bare);
                proc.free_user_mappings();
                // SAFETY: the leaked block is this thread's alone, and no
                // record names it any more.
                drop(unsafe { alloc::boxed::Box::from_raw(block) });
            })
        };
        let family = ready_rx.recv().expect("the attacher reports its family");
        let arm = rfmem_family_members(family);
        assert_eq!(arm.members().len(), 2, "the arm holds the family");
        armed.store(true, Ordering::Release);
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!attached.load(Ordering::Acquire), "the attach waits for the arm in flight");
        drop(arm);
        attacher.join().expect("the attach goes on once the arm is gone, and is made");
        assert!(attached.load(Ordering::Acquire));
    }

    /// And the other way round: an arm's entry waits for a join in flight.
    /// The fork and the attach above wait for an arm because an arm never
    /// starts inside them — a break arriving on another CPU while a fork
    /// copies the mappings waits for the copy, and then maps into a family
    /// the child has joined.
    #[test]
    fn an_arm_waits_for_a_join_in_flight() {
        let _alone = gate_tests_alone();
        let frame = crate::dat::Ureg::zeroed();
        let (mut parent, _base, bare) = proc_with_segment(Class::Memory, 0, 1);
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None)
            .expect("the fork makes a family");
        let family = parent.rfmem_family.expect("a family");
        // The join, as a fork's or an attach's would hold it.
        let join = rfmem_join_enter();
        let taker = std::thread::spawn(move || rfmem_family_members(family).members().len());
        std::thread::sleep(core::time::Duration::from_millis(80));
        assert!(!taker.is_finished(), "the arm waits for the join in flight");
        drop(join);
        assert_eq!(
            taker.join().expect("the arm goes on once the join is gone"),
            2,
            "and then holds the family"
        );
        retire(child_pid, bare);
    }

    /// A shared segment is shared WHOLE, the pages nobody has touched
    /// included ("remain untouched across a fork", segattach(2); plan
    /// 09-05): the segment is one object with one page map,
    /// so a page nobody has touched appears at the first touch by
    /// whichever holder touches it, as the same frame in both.  The fork
    /// materialises nothing — until 09-05b it did, page by page.
    #[test]
    fn fork_shares_a_shared_segments_untouched_pages_too() {
        let frame = crate::dat::Ureg::zeroed();
        let (mut parent, base, bare) = proc_with_segment(Class::Shared, 0, 2);
        // The segment's handle goes on the list the fork clones.
        let id = crate::sharedseg::attach().expect("a slot");
        parent.segments.as_mut().unwrap().attached[0].segment = Some(id);
        assert_eq!(parent.release_pages(base + P, base + 2 * P), 1, "the second page goes again");
        assert!(
            parent.mapping_log.get(base + P).is_none(),
            "untouched, as far as the fork can see"
        );
        let child_pid = rfork_clone(&mut parent, &frame, RFPROC | RFNOWAIT, None).expect("the fork");
        assert!(
            parent.mapping_log.get(base + P).is_none(),
            "the fork materialised nothing: the page is still untouched"
        );
        // The child's touch of the untouched page places it in the
        // segment's map…
        with_child_mut(child_pid, |child| {
            crate::sharedseg::first_touch(child, base + P, SegKind::Attached, id, P).expect("the child's touch");
        });
        let page = with_child(child_pid, |child| {
            child.mapping_log.get(base + P).expect("the child's record")
        });
        // …and the parent's finds it.
        crate::sharedseg::first_touch(&mut parent, base + P, SegKind::Attached, id, P)
            .expect("the parent's touch");
        assert_eq!(
            parent.mapping_log.get(base + P).map(|record| record.phys),
            Some(page.phys),
            "the child's frame, not a private page"
        );
        assert_eq!(sharers(page.phys as u64), Some(3), "the segment's and both mappings'");
        retire(child_pid, bare);
        assert_eq!(sharers(page.phys as u64), Some(2), "the segment's and the parent's");
        // The parent's exit: its mapping's reference, then — the last
        // handle — the segment's, with the map's frames.
        let pid = parent.pid;
        parent.free_user_mappings();
        drop(parent);
        crate::sharedseg::release(id);
        assert!(crate::sharedseg::segment(id).is_none(), "released with its last handle");
        assert_eq!(sharers(page.phys as u64), None, "the page's frame is nobody's");
        retire(pid, 0);
        assert_eq!(frames_outstanding(), 0, "nothing of the segment or its holders is left");
    }

    /// Exec: a segment the new image leaves alone keeps its pages — off
    /// the log and out of the table while everything else is freed, back
    /// in with its own leaf once the new tables stand — and one with
    /// `SG_CEXEC` is released with the rest; at the end nothing leaks.
    #[test]
    fn exec_keeps_an_inherited_segments_pages_and_releases_the_rest() {
        let (mut proc, base, bare) = proc_with_segment(Class::Memory, 0, 2);
        assert_eq!(
            bare, 1,
            "the bare proc holds one frame: its root table (the log's own frames come with its first record)"
        );
        // A second segment that leaves at exec.
        let segments = proc.segments.clone().unwrap();
        let cexec = attach(
            &segments.image_ranges(),
            &segments.attached,
            Class::Shared,
            SG_CEXEC,
            0x4000_0000,
            P,
            usize::MAX,
        )
        .expect("it attaches");
        proc.segments.as_mut().unwrap().attached.push(cexec);
        proc.map_user_page(cexec.base, SegKind::Attached).expect("its page");
        let kept_frame = proc.mapping_log.get(base).unwrap().phys as u64;

        let segments = proc.segments.clone().unwrap();
        let (kept, released) = partition_for_exec(&segments.attached, &segments.image_ranges());
        assert_eq!(kept.len(), 1, "the segment without SG_CEXEC survives its own image");
        assert_eq!(released.len(), 1, "and the SG_CEXEC one does not");
        let kept_records = proc.detach_attached_pages(&kept);
        assert_eq!(kept_records.len(), 2, "its two pages came off the log");
        assert!(proc.mapping_log.get(base).is_none(), "and out of the log");
        assert_eq!(leaf(&proc, base), Some(0), "and out of the table");
        proc.free_user_mappings();
        assert_eq!(
            frames_outstanding(),
            bare + 2,
            "the kept pages' frames did not go back; everything else did"
        );

        // The new image's tables stand (a fresh page of it), and the
        // pages go back.
        proc.map_user_page(0x20_0000, SegKind::Text).expect("the new image's first page");
        proc.remap_attached_pages(&kept_records).expect("the pages go back");
        let record = proc.mapping_log.get(base).unwrap();
        assert_eq!(record.phys as u64, kept_frame, "the same frame");
        assert_ne!(leaf(&proc, base).unwrap() & PTE_RW, 0, "mapped with its kind's leaf");
        // Exit frees everything: the re-mapped pages with the rest.
        proc.free_user_mappings();
        assert_eq!(frames_outstanding(), bare, "every frame back where it started");
    }

    /// `segdetach`'s release and `segfree`'s: the frames go back, the
    /// leaves go, the segment stays (segfree) or leaves (segdetach).
    #[test]
    fn release_pages_frees_the_frames_and_clears_the_leaves() {
        let (mut proc, base, _) = proc_with_segment(Class::Memory, 0, 3);
        let out = frames_outstanding();
        // segfree's span: the middle page — va unaligned inside it, so
        // va + len reaches into the third, which rounds up to its own
        // boundary: still the middle page alone.
        let span =
            port::attach::span_within(base, base + 3 * P, base + P + 0x123, P - 0x123).unwrap();
        assert_eq!(span, VirtRange::with_end(base + P, base + 2 * P));
        assert_eq!(proc.release_pages(span.0.start, span.0.end), 1);
        assert_eq!(frames_outstanding(), out - 1);
        assert!(proc.mapping_log.get(base + P).is_none());
        assert_eq!(leaf(&proc, base + P), Some(0));
        assert!(proc.mapping_log.get(base).is_some(), "the pages outside the span stay");
        // The freed page fills with zeros at the next touch: a fresh frame.
        proc.map_user_page(base + P, SegKind::Attached).expect("the next touch");
        assert_eq!(frames_outstanding(), out);
        // segdetach: the whole segment.
        let segment = proc.segments.as_mut().unwrap().attached.remove(0);
        assert_eq!(segment.base, base);
        assert_eq!(proc.release_pages(segment.base, segment.top), 3);
        // ...and the window's table with the last of them (MEM-24).
        assert_eq!(frames_outstanding(), out - 3 - 1);
    }

    /// A 4 KiB table that the release of its last page empties goes
    /// back with the page — a demoted window's table is one — on the release
    /// paths alone (a window whose leaves the pager paged out keeps its own
    /// until its pages come back or go).  A table with a page left stays.
    #[test]
    fn release_of_a_windows_last_page_takes_its_table_back() {
        let (mut proc, base, bare) = proc_with_segment(Class::Memory, 0, 3);
        let tables = proc.mapping_tables.len();
        // One page: the table keeps the other two.
        let out = frames_outstanding();
        assert_eq!(proc.release_pages(base, base + P), 1);
        assert_eq!(frames_outstanding(), out - 1, "the page alone");
        assert_eq!(proc.mapping_tables.len(), tables, "its table stays");
        assert_eq!(leaf(&proc, base), Some(0), "the released leaf is clear");
        assert!(leaf(&proc, base + P).is_some_and(|pte| pte & PTE_P != 0), "its neighbours stand");
        // The last two: the table goes with them.
        let out = frames_outstanding();
        assert_eq!(proc.release_pages(base + P, base + 3 * P), 2);
        assert_eq!(frames_outstanding(), out - 2 - 1, "two pages and their table");
        assert_eq!(proc.mapping_tables.len(), tables - 1, "off the list with them");
        assert_eq!(leaf(&proc, base + P), None, "and out of the walk: the PD entry is clear");
        // A fresh touch builds a new table and takes a frame again.
        proc.map_user_page(base, SegKind::Attached).expect("the next touch");
        assert_eq!(proc.mapping_tables.len(), tables);
        assert!(leaf(&proc, base).is_some_and(|pte| pte & PTE_P != 0));
        proc.free_user_mappings();
        assert_eq!(frames_outstanding(), bare, "every frame back where it started");
    }

    /// The failure path after an exec's free: the frames `detach` took
    /// out go back through `free_detached_pages`.
    #[test]
    fn detached_pages_go_back_when_the_exec_fails() {
        let (mut proc, base, bare) = proc_with_segment(Class::Memory, 0, 1);
        let tables = proc.mapping_tables.len();
        let segment = proc.segments.as_ref().unwrap().attached[0];
        let records = proc.detach_attached_pages(&[segment]);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].va, base);
        let rest = frames_outstanding() - 1; // without the page: the root table, the tables, the log's own frames
        proc.free_detached_pages(&records);
        assert_eq!(frames_outstanding(), rest, "the page's frame went back and nothing else did");
        proc.free_user_mappings();
        assert_eq!(frames_outstanding(), bare, "and the exit takes the rest: nothing leaks");
    }

    fn dummy_kproc_entry() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }

    /// Plan 17-02 task 2: `kproc_create` builds a kernel-only proc
    /// (`is_kproc = true`, no preopened fds, no segments, user half of PML4
    /// empty, context seeded to `entry`, enqueued on the run queue) and
    /// `pipe_wake` readies a blocked kproc cleanly.
    #[test]
    fn kproc_create_builds_kernel_only_proc_and_wakes_from_blocked() {
        let pid = super::kproc_create("testkproc", dummy_kproc_entry).expect("kproc created");
        let entry_addr = dummy_kproc_entry as *const () as u64;
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table
                .procs
                .iter_mut()
                .flatten()
                .find(|q| q.pid == pid)
                .expect("kproc in PROC_TABLE");
            assert!(p.is_kproc);
            assert!(p.segments.is_none(), "kproc has no user segments");
            assert!(p.blocked_in_kernel, "kproc starts via swtch");
            assert_eq!(p.context.pc, entry_addr, "context seeded to entry");
            assert!(p.frame.is_null(), "kproc has no ring-3 Ureg");
            // Zero preopened fds.
            let fnode = LockNode::new();
            let fg = p.fd_group.lock(&fnode);
            assert!(fg.get(0).is_none() && fg.get(1).is_none() && fg.get(2).is_none());
            drop(fg);
            // User half of PML4 is completely empty.
            for slot in 0..USER_PML4_SLOTS {
                assert_eq!(table_entry(p.pml4_pa, slot), 0, "user PML4 slot {slot} must be empty");
            }
            // Simulate blocking then waking through the shared wake hook.
            p.state = ProcState::Blocked;
        }
        super::pipe_wake(&[pid]);
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let p = table
                .procs
                .iter()
                .flatten()
                .find(|q| q.pid == pid)
                .expect("kproc still in table");
            assert_eq!(p.state, ProcState::Ready, "pipe_wake readies a blocked kproc");
            assert!(p.wake_pending.load(Ordering::Acquire));
        }
    }

    /// Plan 17-03 Task 3 pins on mock tables (x86_64):
    /// 1. 2 MiB leaf maps 512 pages RO or RW as its SegKind says;
    /// 2. `pml4_leaf_slot` on an interior VA answers the PD block entry, and
    ///    4 KiB `pte_swap_zero` / `pml4_unmap_user` never clears a `PTE_PS`
    ///    entry (only `pte_swap_zero_block` / `pml4_unmap_user_2m` does);
    /// 3. replacing an empty PT with a 2 MiB leaf returns the PT PA for
    ///    reclaim, and `pml4_reclaim_empty_pt` frees an emptied PT;
    /// 4. in-place demotion yields 512 4 KiB leaves to the same frames with
    ///    matching permissions, clears `PTE_PS`, and issues `invlpg` in the
    ///    window.
    #[test]
    fn leaf_2m_walkers_swap_zero_guard_and_in_place_demotion() {
        let before = frames_outstanding();
        let pml4_pa = alloc_phys_page().expect("pml4");
        let base_va: usize = 0x0000_0020_0000_0000; // 2 MiB-aligned
        let block_pa: u64 = 0x0000_0000_0420_0000; // 2 MiB-aligned

        // First map one 4 KiB page in the window so a PT page exists, then
        // unmap it so the PT is empty; promoting to 2 MiB returns that PT PA.
        let created_4k = pml4_map_user(pml4_pa, base_va + 3 * PAGE_SIZE_4K, 0x10_0000, SegKind::Attached.pte())
            .expect("initial 4k map");
        let old_pt = created_4k[2].expect("PT created");
        assert!(pml4_unmap_user(pml4_pa, base_va + 3 * PAGE_SIZE_4K));

        // Promote with RW permissions (SegKind::Attached).
        let (created_2m, replaced_pt) =
            pml4_map_user_2m(pml4_pa, base_va, block_pa, SegKind::Attached.pte()).expect("map 2m rw");
        assert_eq!(created_2m, [None, None], "PDPT and PD already existed");
        assert_eq!(replaced_pt, Some(old_pt), "empty PT returned for reclaim");
        free_phys_page(old_pt);

        // Interior VA resolves to the PD block entry with size 2 MiB.
        let interior = base_va + 321 * PAGE_SIZE_4K;
        let (slot_base, sz_base) = pml4_leaf_slot_with_size(pml4_pa, base_va).expect("base slot");
        let (slot_int, sz_int) = pml4_leaf_slot_with_size(pml4_pa, interior).expect("interior slot");
        assert_eq!(sz_base, port::mem::PAGE_SIZE_2M);
        assert_eq!(sz_int, port::mem::PAGE_SIZE_2M);
        assert_eq!(slot_base, slot_int, "every page in the window shares the PD entry");
        assert_eq!(pml4_leaf_slot(pml4_pa, interior), Some(slot_base));

        let entry = pte_load(slot_base);
        assert_ne!(entry & PTE_PS, 0);
        assert_ne!(entry & PTE_RW, 0, "Attached is writable");
        assert_eq!(entry & PTE_2M_ADDR_MASK, block_pa);

        // 4 KiB pte_swap_zero and pml4_unmap_user refuse to nuke a 2 MiB leaf.
        assert_eq!(pte_swap_zero(slot_int), 0, "4 KiB swap_zero must not clear PTE_PS");
        assert_eq!(pte_load(slot_base), entry, "2 MiB leaf stays intact");
        assert!(!pml4_unmap_user(pml4_pa, interior), "4 KiB unmap refuses PTE_PS");
        assert_eq!(pte_load(slot_base), entry);
        assert!(pml4_map_user(pml4_pa, interior, 0x20_0000, SegKind::Attached.pte()).is_err());

        // Demote in place: yields 512 4 KiB leaves to the exact same frames.
        take_last_invlpg();
        let new_pt = pml4_demote_user_2m(pml4_pa, base_va).expect("demote 2m");
        let inv = take_last_invlpg().expect("demote issues invlpg");
        assert!(inv >= base_va && inv < base_va + port::mem::PAGE_SIZE_2M);

        for i in 0..512usize {
            let va = base_va + i * PAGE_SIZE_4K;
            let (slot, sz) = pml4_leaf_slot_with_size(pml4_pa, va).expect("4k leaf after demote");
            assert_eq!(sz, PAGE_SIZE_4K);
            let e = pte_load(slot);
            assert_eq!(e & PTE_PS, 0, "no PTE_PS on 4 KiB leaf");
            assert_ne!(e & PTE_P, 0);
            assert_ne!(e & PTE_RW, 0);
            assert_eq!(e & 0x000f_ffff_ffff_f000, block_pa + (i as u64) * PAGE_SIZE_4K as u64);
        }

        // Unmap all 512 pages and reclaim the empty PT page.
        for i in 0..512usize {
            assert!(pml4_unmap_user(pml4_pa, base_va + i * PAGE_SIZE_4K));
        }
        assert_eq!(pml4_reclaim_empty_pt(pml4_pa, base_va), Some(new_pt));
        free_phys_page(new_pt);

        // Read-only 2 MiB leaf (SegKind::AttachedReadOnly) + explicit block unmap.
        let ro_va = base_va + port::mem::PAGE_SIZE_2M;
        let (created_ro, replaced_ro) =
            pml4_map_user_2m(pml4_pa, ro_va, block_pa, SegKind::AttachedReadOnly.pte())
                .expect("map 2m ro");
        assert_eq!(created_ro, [None, None]);
        assert_eq!(replaced_ro, None);
        let ro_slot = pml4_leaf_slot(pml4_pa, ro_va + 7 * PAGE_SIZE_4K).expect("ro slot");
        let ro_e = pte_load(ro_slot);
        assert_ne!(ro_e & PTE_PS, 0);
        assert_eq!(ro_e & PTE_RW, 0, "AttachedReadOnly clears PTE_RW");
        let cleared = pte_swap_zero_block(ro_slot);
        assert_eq!(cleared, ro_e);
        assert_eq!(pte_load(ro_slot), 0);

        // Map again and clear with pml4_unmap_user_2m (records invlpg).
        let _ = pml4_map_user_2m(pml4_pa, ro_va, block_pa, SegKind::AttachedReadOnly.pte()).unwrap();
        take_last_invlpg();
        assert!(pml4_unmap_user_2m(pml4_pa, ro_va));
        assert_eq!(take_last_invlpg(), Some(ro_va));
        assert!(!pml4_unmap_user_2m(pml4_pa, ro_va));

        // Clean up PDPT, PD, and PML4.
        for table in created_4k.into_iter().take(2).flatten() {
            free_phys_page(table);
        }
        free_phys_page(pml4_pa);
        assert_eq!(frames_outstanding(), before, "no leaked mock table pages");
    }

    #[test]
    fn pml4_map_user_and_2m_oom_rollback_preserve_existing_upper_tables_and_reject_kernel_va() {
        let before = frames_outstanding();
        let pml4_pa = alloc_phys_page().expect("pml4");

        // Reject non-user VAs (>= 1 << 47) without touching kernel PML4[256..512].
        assert!(pml4_map_user(pml4_pa, 1usize << 47, 0x10_0000, SegKind::Bss.pte()).is_err());
        assert!(pml4_map_user_2m(pml4_pa, 1usize << 47, 0x40_0000, SegKind::Attached.pte()).is_err());
        assert!(pml4_map_user(pml4_pa, 0xffff_8000_0000_0000, 0x10_0000, SegKind::Bss.pte()).is_err());

        // Seed PML4[0] -> PDPT -> PD[0] -> PT via one live 4 KiB mapping.
        let seeded = pml4_map_user(pml4_pa, 0x20_0000, 0x10_0000, SegKind::Text.pte())
            .expect("seed mapping");
        let pml4_0 = table_entry(pml4_pa, 0);
        let pdpt_pa = seeded[0].expect("pdpt");
        assert_ne!(pml4_0 & PTE_P, 0);
        let baseline = frames_outstanding();

        // 1) Fail at level 1 (PD alloc) with preexisting PML4[0]: must NOT
        //    clear PML4[0] or panic on created[0].unwrap().
        set_mock_page_limit(Some(baseline));
        assert!(pml4_map_user(pml4_pa, 0x4000_0000, 0x20_0000, SegKind::Bss.pte()).is_err());
        assert!(pml4_map_user_2m(pml4_pa, 0x4000_0000, 0x40_0000, SegKind::Attached.pte()).is_err());
        set_mock_page_limit(None);
        assert_eq!(table_entry(pml4_pa, 0), pml4_0, "live PML4[0] preserved");
        assert_eq!(table_entry(pdpt_pa, 1), 0);
        assert_eq!(frames_outstanding(), baseline);

        // 2) Succeed at level 1 (PD alloc) and fail at level 2 (PT alloc)
        //    with preexisting PML4[0]: must unlink PDPT[1], free the new PD,
        //    and keep PML4[0] intact without panicking.
        set_mock_page_limit(Some(baseline + 1));
        assert!(pml4_map_user(pml4_pa, 0x4000_0000, 0x20_0000, SegKind::Bss.pte()).is_err());
        set_mock_page_limit(None);
        assert_eq!(table_entry(pml4_pa, 0), pml4_0, "live PML4[0] preserved");
        assert_eq!(table_entry(pdpt_pa, 1), 0, "unwound PDPT[1] cleared");
        assert_eq!(frames_outstanding(), baseline, "allocated PD freed on PT OOM");
        assert!(pml4_leaf_slot(pml4_pa, 0x20_0000).is_some(), "seeded leaf still reachable");

        for table in seeded.into_iter().flatten() {
            free_phys_page(table);
        }
        free_phys_page(pml4_pa);
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn remap_attached_pages_rolls_back_on_failure_without_double_free() {
        let mut proc = new_user_proc("remapt").expect("proc");
        let before = frames_outstanding();
        let pa0 = alloc_phys_page().expect("pa0");
        let pa1 = alloc_phys_page().expect("pa1");
        let kept = [
            MappingRecord::at(0x3000_0000, pa0 as usize, SegKind::Attached),
            MappingRecord::at(0x4000_0000, pa1 as usize, SegKind::Attached),
        ];

        // Allow mapping + logging `kept[0]` (needs 3 PT pages + 2 log pages = 5),
        // then fail `kept[1]` (which needs a new PD + PT at 0x4000_0000).
        let mid = frames_outstanding();
        set_mock_page_limit(Some(mid + 5));
        let res = proc.remap_attached_pages(&kept);
        set_mock_page_limit(None);
        assert_eq!(res, Err("exec: attached page map failed"));
        assert!(proc.mapping_log.is_empty(), "partial remap records must be rolled back");
        assert_eq!(leaf(&proc, kept[0].va), Some(0), "rolled-back PTE cleared");
        assert_eq!(leaf(&proc, kept[1].va), None, "failed map left no new table");

        // Now run the exact `exec_replace` cleanup sequence: `free_detached_pages`
        // followed by `free_user_mappings` — neither `pa0` nor `pa1` is double-freed.
        proc.free_detached_pages(&kept);
        proc.free_user_mappings();
        assert_eq!(frames_outstanding(), before, "exact frame balance with no double-free");

        let pid = proc.pid;
        proc.state = ProcState::Moribund;
        let reap = proc.take_reap_record();
        free_phys_page(reap.pml4_pa);
        if reap.kstack_pa != 0 {
            crate::kstack::free(reap.kstack_pa);
        }
        free_dead_slot(reap.slot, pid);
    }

    #[test]
    fn rfork_share_mapping_4k_insert_failure_releases_refcount_and_pte() {
        let mut child = new_user_proc("rfsh4k").expect("child");
        let before = frames_outstanding();
        let pa = alloc_phys_page().expect("shared frame");
        let rec = MappingRecord::at(0x40_0000, pa as usize, SegKind::Data);

        // Allow 3 intermediate table pages for `pml4_map_user`, then fail `mapping_log.insert`.
        let mid = frames_outstanding();
        set_mock_page_limit(Some(mid + 3));
        let res = rfork_share_mapping(&mut child, &rec);
        set_mock_page_limit(None);
        assert_eq!(res, Err("rfork: child mapping record failed"));
        assert_eq!(leaf(&child, rec.va), Some(0), "PTE unmapped on insert error");
        assert!(
            release_user_page(pa),
            "parent's sole reference must drop to 0 without a leaked child share count"
        );
        free_phys_page(pa);

        child.free_user_mappings();
        assert_eq!(frames_outstanding(), before);
        let pid = child.pid;
        child.state = ProcState::Moribund;
        let reap = child.take_reap_record();
        free_phys_page(reap.pml4_pa);
        if reap.kstack_pa != 0 {
            crate::kstack::free(reap.kstack_pa);
        }
        free_dead_slot(reap.slot, pid);
    }

    #[test]
    fn rfmem_brk_shrink_releases_shared_frames_for_family_and_lone_member() {
        let frame = crate::dat::Ureg::zeroed();
        let mut parent = new_user_proc("rfbrk").expect("parent");
        let empty = VirtRange::with_end(0x10_0000, 0x10_0000);
        parent.segments = Some(aout_shaped(
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_1000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f001_0000),
            empty,
        ));
        let child_pid =
            rfork_clone(&mut parent, &frame, RFPROC | RFMEM | RFNOWAIT, None).expect("rfork");
        let family = parent.rfmem_family.expect("family");

        let base_frames = frames_outstanding();
        rfmem_brk_set(family, 0x40_1000, 0x40_4000).expect("grow 3 pages");
        let grown_frames = frames_outstanding();
        assert!(grown_frames >= base_frames + 3);

        // Shrink all 3 shared pages across the 2-member family, then re-grow:
        // must release all 3 shared frames rather than leaking them.
        rfmem_brk_set(family, 0x40_4000, 0x40_1000).expect("shrink 3 pages");
        let after_shrink = frames_outstanding();
        assert!(after_shrink <= grown_frames - 3, "shrunk shared frames must be freed");

        // Retire child so parent is the lone member, grow 2 pages and shrink back.
        with_child_mut(child_pid, |child| {
            let pid = child.pid;
            child.free_user_mappings();
            child.state = ProcState::Moribund;
            let reap = child.take_reap_record();
            free_phys_page(reap.pml4_pa);
            if reap.kstack_pa != 0 {
                crate::kstack::free(reap.kstack_pa);
            }
            free_dead_slot(reap.slot, pid);
        });
        let lone_base = frames_outstanding();
        rfmem_brk_set(family, 0x40_1000, 0x40_3000).expect("lone grow 2 pages");
        rfmem_brk_set(family, 0x40_3000, 0x40_1000).expect("lone shrink 2 pages");
        assert!(frames_outstanding() <= lone_base + 5, "lone shrink frees data frames");

        let pid = parent.pid;
        parent.free_user_mappings();
        parent.state = ProcState::Moribund;
        let reap = parent.take_reap_record();
        free_phys_page(reap.pml4_pa);
        if reap.kstack_pa != 0 {
            crate::kstack::free(reap.kstack_pa);
        }
        free_dead_slot(reap.slot, pid);
    }
}

/// Process names retain long path components and truncate only at UTF-8
/// boundaries.
#[cfg(test)]
mod name_tests {
    use super::{KNAMELEN, ProcState, new_user_proc, reap};

    /// Build a process, run `body` on it, and retire it so it never counts
    /// as a live one for another test.
    fn with_proc(name: &str, body: impl FnOnce(&mut super::Proc)) {
        let mut p = new_user_proc(name).expect("construction succeeds");
        body(&mut p);
        p.free_user_mappings();
        p.state = ProcState::Moribund;
        let entry = p.take_reap_record();
        drop(p);
        reap(entry);
    }

    /// Keep a name exactly at the bound; truncate longer names without splitting
    /// the final character.
    #[test]
    fn a_name_cut_at_the_bound_ends_on_a_character_boundary() {
        let exact = "b".repeat(KNAMELEN);
        with_proc("boundary", |p| {
            p.set_name(&exact);
            assert_eq!(p.name_str().len(), KNAMELEN, "a name of exactly the bound is kept whole");
        });
        // The bound's last byte and the one after it are one two-byte character.
        let straddling = format!("{}\u{e9}", "a".repeat(KNAMELEN - 1));
        with_proc("boundary", |p| {
            p.set_name(&straddling);
            assert_eq!(
                p.name.len(),
                KNAMELEN - 1,
                "the character that straddles the bound goes whole — the cut steps back"
            );
            let name = p.name_str();
            assert_eq!(name.len(), KNAMELEN - 1, "the name reads whole, not as \"?\"");
            assert!(name.bytes().all(|b| b == b'a'), "and it is the bytes before the character");
        });
    }
}

/// devproc's info hook lends what the process keeps — the other half of
/// the adapted Initiative 2, a `ps` line that clones nothing.
#[cfg(test)]
mod proc_info_tests {
    use super::{ProcState, new_user_proc, proc_info, reap};

    /// The whole name, the arguments as exec recorded them, the state and
    /// the recorded priority are lent inside the call; a pid that is not
    /// live lends nothing.
    #[test]
    fn the_info_hook_lends_the_name_and_the_arguments() {
        let mut p = new_user_proc("a-long-program-name").expect("construction succeeds");
        p.argv = b"a-long-program-name\0-one\0-two\0".to_vec();
        p.pri = 10;
        let pid = p.pid;
        let mut lent: Option<(alloc::vec::Vec<u8>, alloc::vec::Vec<u8>, &'static str, u32)> = None;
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
        p.state = ProcState::Moribund;
        assert!(
            !proc_info(pid, &mut |_| panic!("a Moribund pid lends nothing")),
            "a Moribund pid is not live"
        );
        assert!(
            !proc_info(u64::MAX - 1, &mut |_| panic!("a missing pid lends nothing")),
            "a missing pid is not live"
        );

        // Retire it, so it never counts as a live one for another test.
        p.free_user_mappings();
        let entry = p.take_reap_record();
        drop(p);
        reap(entry);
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
        let mut p = Proc::new(pid, at as u16, name, 0, [0; KSTACK_PAGES], 0);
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
