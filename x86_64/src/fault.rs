//! Demand paging for ring-3 page faults (vector 14). Error-code bits:
//!
//! - bit 0 `P`   — the fault was a protection violation (present page),
//! - bit 1 `W/R` — the access was a write,
//! - bit 2 `U/S` — the access came from ring 3,
//! - bit 4 `I/D` — the access was an instruction fetch.
//!
//! Kernel faults never trigger recursive page-in: a nested fault could
//! re-enter the allocator or cache with its locks held. Syscalls explicitly
//! page in user buffers before accessing them.
//!
//! Entry is IRQ-masked with the caller's CR3 live and no locks held. A
//! missing leaf with a live record can indicate an eviction; cancel it or
//! synchronize through PROC_TABLE before retrying.
//!
//! Cached text is read-only and executable, rodata read-only and NX. Writable
//! data starts with PTE_D clear so reclaim can distinguish clean image pages.
//! Check swap before zero-filling private anonymous pages.

use core::sync::atomic::{AtomicBool, Ordering};

use port::mem::{PhysAddr, PAGE_SIZE_4K};
use port::pagecache::{PageCache, PageKey, PageKind, RmapEntry};
use port::println;

use crate::dat::Ureg;
use crate::proc::{self, MappingRecord, Proc, SegKind, free_phys_page, phys_ptr_mut};

// Test-only: kernel_address_rejection pins the bound against KZERO.
#[cfg(test)]
use crate::proc::KZERO;

/// Whether a demand page-in prints its line.  Off unless the boot line
/// carries `faulttrace`: a line per fault is a debugging aid that costs
/// a console lock and thirty-odd UART bytes a page, and a process that
/// touches gibibytes takes millions of faults.
static TRACE: AtomicBool = AtomicBool::new(false);

/// Arm the page-in trace (main.rs reads the boot line).
pub(crate) fn set_trace(on: bool) {
    TRACE.store(on, Ordering::Relaxed);
}

/// A page-in trace line (see [`set_trace`]).
fn trace(args: core::fmt::Arguments<'_>) {
    if TRACE.load(Ordering::Relaxed) {
        println!("{args}");
    }
}

/// `#PF` error-code bits (SDM Vol. 3A §4.7).
pub(crate) const PF_P: u64 = 1 << 0;
pub(crate) const PF_WRITE: u64 = 1 << 1;
pub(crate) const PF_USER: u64 = 1 << 2;
pub(crate) const PF_INSTRUCTION: u64 = 1 << 4;

/// Leaf PTE bits the pager installs.
const PTE_P: u64 = 1 << 0;
const PTE_RW: u64 = 1 << 1;
const PTE_US: u64 = 1 << 2;
/// Hardware dirty bit: set by the CPU on the first store.
pub(crate) const PTE_D: u64 = 1 << 6;
const PTE_NX: u64 = 1 << 63;
/// Physical-address mask inside a leaf entry.
const PTE_PA_MASK: u64 = 0x000f_ffff_ffff_f000;

/// User text: present, user, READ-ONLY, executable (W^X; MEM-15/D-15).
const USER_TEXT_RO: u64 = PTE_P | PTE_US;
/// User data/bss/stack/tos: present, r/w, user, no-execute.
const USER_DATA_RW: u64 = PTE_P | PTE_RW | PTE_US | PTE_NX;
/// The image's read-only data: present, user, read-only,
/// no-execute.
const USER_DATA_RO: u64 = PTE_P | PTE_US | PTE_NX;

/// The decoded ring-3 `#PF` error code (pure, host-tested).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PfError {
    pub present: bool,
    pub write: bool,
    pub user: bool,
    pub instruction: bool,
}

impl PfError {
    pub(crate) fn decode(ecode: u64) -> PfError {
        PfError {
            present: ecode & PF_P != 0,
            write: ecode & PF_WRITE != 0,
            user: ecode & PF_USER != 0,
            instruction: ecode & PF_INSTRUCTION != 0,
        }
    }
}

/// Test the upper canonical half, including the direct map and MMIO below
/// KZERO. Four-level user addresses end at `(1 << 47) - 1`; the gap up to
/// DIRECT_BASE is noncanonical and does not produce user page faults. This
/// predicate alone does not validate a user pointer.
pub(crate) fn is_kernel_address(cr2: u64) -> bool {
    cr2 >= crate::directmap::DIRECT_BASE
}

/// The ring-3 `#PF` entry from `trap()`'s vector-14 split.  Returns with
/// the fault resolved (the iretq tail retries the instruction) or kills
/// the offending process and parks.
pub fn user_fault(frame: &mut Ureg, cr2: u64) {
    port::smp::count(port::smp::CpuEvent::PageFault);
    let err = PfError::decode(frame.ecode);
    let va = cr2 as usize;

    // Reject kernel addresses and anything not from ring 3: one user
    // process's wild pointer kills one process, never the kernel.
    if is_kernel_address(cr2) || !err.user {
        unresolvable(frame, cr2, "address");
    }

    let Some(mut proc) = proc::current() else {
        panic!("user fault with no current process cr2={cr2:#x}");
    };
    // Borrow the segment map only for classification; page-in needs mutable
    // access to the process.
    let Some(segments) = proc.segments.as_ref() else {
        unresolvable(frame, cr2, "segments");
    };
    let kind = segments.classify(va);
    let page_va = va & !(PAGE_SIZE_4K - 1);

    // A fault on an already-mapped page is a protection violation, except:
    // (0) 2 MiB promotion in flight (`promoting` cleared the leaves while
    //     keeping the records — block until promotion finishes, MEM-24),
    // (1) Pass A in flight (`evicting` cleared the leaf while keeping the
    //     record — cancel Pass A and restore the leaf, plan 17-02), or
    // (2) a kernel write to an untouched Data page promotes it to dirty.
    // If Pass B completed while we raced, `mapping_log` is now empty and we
    // fall through to page-in from swap.
    let mut already_mapped = crate::maplog::lookup_mapping(&proc.mapping_log, page_va).is_some();
    if already_mapped {
        if crate::sharedseg::wait_if_promoting(&proc, page_va) {
            return;
        }
        if crate::swap_arch::try_cancel_evicting(&proc, page_va) {
            return;
        }
        if !err.present {
            let node = port::mcslock::LockNode::new();
            drop(super::PROC_TABLE.lock(&node));
        }
        already_mapped = crate::maplog::lookup_mapping(&proc.mapping_log, page_va).is_some();
        // A stale not-present fault (`!err.present`) that raced a concurrent
        // `restore_pass_b_*` or sibling mapping now sees a present leaf after
        // the `PROC_TABLE` barrier: flush and retry instead of killing the proc.
        if already_mapped
            && !err.present
            && super::pml4_leaf_slot_with_size(proc.pml4_pa, page_va)
                .is_some_and(|(slot, _)| super::pte_load(slot) & PTE_P != 0)
        {
            super::invlpg(page_va);
            return;
        }
    }
    if already_mapped {
        if err.write && kind == Some(SegKind::Data) {
            if let Err(reason) = promote_data_page(&mut proc, page_va) {
                println!("user fault: {reason}");
                unresolvable(frame, cr2, "write");
            }
            return;
        }
        // A write to a read-only attached segment's page is the guard
        // page of a thread stack: named as what it is, by the
        // record's own kind; so is a write to the image's read-only data.
        let record = crate::maplog::lookup_mapping(&proc.mapping_log, page_va);
        let access = match (err.write, record.map(|rec| rec.kind)) {
            (true, Some(SegKind::AttachedReadOnly)) => "write to a read-only segment",
            (true, Some(SegKind::Rodata)) => "write to read-only data",
            (true, _) => "write",
            (false, _) => "access",
        };
        unresolvable(frame, cr2, access);
    }

    // Reject writes to read-only segments and instruction fetches from
    // non-executable segments BEFORE demand page-in (including sealed
    // BulkPage segments, which otherwise livelock on AlreadyResident).
    if let Some(access) = unmapped_fault_violation(err, kind) {
        unresolvable(frame, cr2, access);
    }

    // Migration-staged sealed pages decrypt lazily on the first user fault.
    if let Some(resolved) = crate::proc_mig::mig_aead_fault(&mut proc, va) {
        if let Err(reason) = resolved {
            println!("user fault: {reason}");
            unresolvable(frame, cr2, "page-in");
        }
        return;
    }

    // The image's pages — text, read-only data, initialised data — come
    // from its table: what each reads and what key it is
    // cached under are the table's word.
    let resolved = match kind {
        Some(kind @ (SegKind::Text | SegKind::Rodata)) => {
            if let Some((pager, _mount_id)) = port::pager_bridge::pager_for(proc.pid, va) {
                page_in_bulkpage(&mut proc, pager, va, page_va, kind)
            } else {
                page_in_from_image(&mut proc, page_va, kind)
            }
        }
        Some(SegKind::Data) => {
            match crate::swap_arch::try_page_in_private(&mut proc, page_va, SegKind::Data) {
                Ok(true) => Ok(()),
                Ok(false) => page_in_from_image(&mut proc, page_va, SegKind::Data),
                Err(e) => Err(e),
            }
        }
        Some(SegKind::Bss) => page_in_zeroed(&mut proc, page_va, SegKind::Bss),
        Some(SegKind::Tos) => page_in_zeroed(&mut proc, page_va, SegKind::Tos),
        // The stack range IS the 16 MiB growth bound — a Stack
        // classification is always in-bounds.
        Some(SegKind::Stack) => page_in_zeroed(&mut proc, page_va, SegKind::Stack),
        // An attached segment's page: demand-zero, mapped
        // with the leaf its kind names — read-only under SG_RONLY; a
        // shared segment's page through the segment's map.
        Some(kind @ (SegKind::Attached | SegKind::AttachedReadOnly)) => {
            page_in_attached(&mut proc, page_va, kind)
        }
        None => unresolvable(frame, cr2, "unmapped"),
    };
    if let Err(reason) = resolved {
        println!("user fault: {reason}");
        unresolvable(frame, cr2, "page-in");
    }
}

/// Protection check for a not-yet-mapped page before demand page-in:
/// refuses writes to read-only segments (`Text`, `Rodata`, `AttachedReadOnly`)
/// and instruction fetches from non-executable segments (`PTE_NX`).
pub(crate) fn unmapped_fault_violation(err: PfError, kind: Option<SegKind>) -> Option<&'static str> {
    if err.write {
        match kind {
            Some(SegKind::Text) => return Some("text write"),
            Some(SegKind::Rodata) => return Some("write to read-only data"),
            Some(SegKind::AttachedReadOnly) => return Some("write to a read-only segment"),
            _ => {}
        }
    }
    if err.instruction {
        match kind {
            Some(SegKind::Text) | None => {}
            Some(_) => return Some("instruction fetch from non-executable segment"),
        }
    }
    None
}

/// Map `pa` (or a cached shared frame) at `page_va` with `leaf`.
pub(crate) fn map_user_leaf(proc: &mut Proc, page_va: usize, pa: u64, leaf: u64) -> Result<(), &'static str> {
    let created = super::pml4_map_user(proc.pml4_pa, page_va, pa, leaf)
        .map_err(|_| crate::swap_arch::oom_reason("fault: user map failed"))?;
    for c in created.into_iter().flatten() {
        proc.mapping_tables.push(c);
    }
    Ok(())
}

/// Map a 2 MiB-aligned block `pa` at 2 MiB-aligned `va_win` with `leaf`.
/// Returns any replaced (empty) PT page PA after removing it from
/// `proc.mapping_tables`.
pub(crate) fn map_user_leaf_2m(
    proc: &mut Proc,
    va_win: usize,
    pa: u64,
    leaf: u64,
) -> Result<Option<u64>, &'static str> {
    let (created, replaced_pt) = super::pml4_map_user_2m(proc.pml4_pa, va_win, pa, leaf)
        .map_err(|_| crate::swap_arch::oom_reason("fault: user 2m map failed"))?;
    for c in created.into_iter().flatten() {
        proc.mapping_tables.push(c);
    }
    if let Some(pt) = replaced_pt
        && let Some(pos) = proc.mapping_tables.iter().position(|&p| p == pt)
    {
        proc.mapping_tables.swap_remove(pos);
    }
    Ok(replaced_pt)
}

/// Record a 2 MiB block mapping in the proc's log.
pub(crate) fn record_mapping_2m(
    proc: &mut Proc,
    va_win: usize,
    pa: u64,
    kind: SegKind,
) -> Result<(), &'static str> {
    proc.mapping_log
        .insert(MappingRecord::at_2m(va_win, pa as usize, kind))
        .map_err(|_| crate::swap_arch::oom_reason("fault: mapping record failed"))
}

/// Demand-page a page of the image from the proc's byte source (MEM-15/
/// MEM-16): text, the image's read-only data, initialised data.  What the
/// page reads, and the key the cache holds it under, are its table's word
/// (plan 09-18): a read-only page that is one whole page of the image is
/// every process's, under that page of the image; every other is the
/// proc's own, salted by pid and exec generation.
///
/// A cached frame is never merely looked up.  The mapping's reverse-map
/// entry is recorded in the SAME critical section as the lookup
/// (`PageCache::claim`; `insert_or_claim` once a miss's frame is filled),
/// so no eviction that begins afterwards can miss the mapping.  The leaf
/// then goes in and the process's record is published LAST: until the log
/// names the frame, the evictor leaves the frame alone.  A mapping that is
/// not installed after all drops its entry again.
///
/// On a cache miss the page is allocated and filled OUTSIDE `PAGE_CACHE`
/// (the allocator may run the evictor, which re-acquires Rank 20); the
/// re-check, the insert and the entry are then one critical section.
fn page_in_from_image(proc: &mut Proc, page_va: usize, kind: SegKind) -> Result<(), &'static str> {
    let (reads, key) = {
        let image_id =
            proc.text_source.as_ref().ok_or("fault: page-in with no byte source")?.image_id;
        let segments = proc.segments.as_ref().ok_or("fault: page-in with no segments")?;
        let reads = segments.image.page(page_va).is_some_and(|page| page.read.len > 0);
        let key = segments.image.cache_key(image_id, proc.pid, proc.exec_gen, page_va);
        (reads, key)
    };
    // A page of the image that reads nothing — the zero tail of a
    // read-only segment — is a zero page of its kind, and no page the
    // cache holds.
    if !reads {
        return page_in_zeroed(proc, page_va, kind);
    }
    let key = key.ok_or("fault: page-in of a page the cache cannot key")?;
    let entry = RmapEntry { proc_slot: proc.rmap_slot(), page_va };

    // Hit: join the frame.
    if let Some(cache) = crate::pagealloc::page_cache()
        && let Some(page) = cache.claim(key, entry)
    {
        return map_cached_frame(proc, cache, key, entry, page_va, page.pa.addr(), kind);
    }

    let mut pa = crate::swap_arch::alloc_phys_page_for_fault(proc, page_va)?;
    if let Err(reason) = fill_page_from_source(proc, page_va, pa) {
        free_phys_page(pa);
        return Err(reason);
    }

    // Re-check + deduplicate a concurrent insert on the other CPU: in one
    // critical section this frame either becomes the cached one, or gives
    // way to the frame the other CPU inserted (ours is freed then), and the
    // entry is recorded with it.  A page the cache cannot take is private.
    // Read-only pages — text and rodata alike — are the class the evictor
    // drops without a dirty test; data is droppable until it is written.
    let page_kind = match kind {
        SegKind::Data => PageKind::UntouchedData,
        _ => PageKind::SharedText,
    };
    let claimed = crate::pagealloc::page_cache().and_then(|cache| {
        cache
            .insert_or_claim(key, PhysAddr::new(pa), page_kind, entry)
            .ok()
            .flatten()
            .map(|page| (cache, page))
    });
    match claimed {
        Some((cache, page)) => {
            if page.pa.addr() != pa {
                free_phys_page(pa);
                pa = page.pa.addr();
            }
            map_cached_frame(proc, cache, key, entry, page_va, pa, kind)
        }
        None => {
            if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
                free_phys_page(pa);
                return Err(reason);
            }
            if let Err(reason) = map_user_leaf(proc, page_va, pa, leaf_for(kind)) {
                proc.mapping_log.remove(page_va);
                free_phys_page(pa);
                return Err(reason);
            }
            trace_page_in(kind, page_va);
            Ok(())
        }
    }
}

/// A page-in's trace line, for the kinds the image reads.
fn trace_page_in(kind: SegKind, page_va: usize) {
    match kind {
        SegKind::Text => trace(format_args!("fault: text page-in va={page_va:#x}")),
        SegKind::Rodata => trace(format_args!("fault: rodata page-in va={page_va:#x}")),
        SegKind::Data => trace(format_args!("fault: data page-in va={page_va:#x}")),
        _ => {}
    }
}

/// Install a mapping of a cached frame whose reverse-map entry `claim` has
/// already recorded: the leaf first, the record last, and neither left
/// behind when the other fails.
fn map_cached_frame(
    proc: &mut Proc,
    cache: &PageCache<crate::maplog::ArchFrames>,
    key: PageKey,
    entry: RmapEntry,
    page_va: usize,
    pa: u64,
    kind: SegKind,
) -> Result<(), &'static str> {
    let installed = match map_user_leaf(proc, page_va, pa, leaf_for(kind)) {
        Err(reason) => Err(reason),
        Ok(()) => match record_mapping(proc, page_va, pa, kind) {
            Err(reason) => {
                // Mapped but unrecorded: undo the map or the page leaks.
                super::pml4_unmap_user(proc.pml4_pa, page_va);
                Err(reason)
            }
            Ok(()) => Ok(()),
        },
    };
    if let Err(reason) = installed {
        // The mapping is not installed, so its entry must not outlive it:
        // the evictor would keep the frame for a mapping that never was.
        cache.remove_rmap(key, entry);
        return Err(reason);
    }
    trace_page_in(kind, page_va);
    Ok(())
}

/// The leaf for a demand page of the image: text RO+exec, its read-only
/// data RO+NX, data RW+NX with the hardware dirty bit explicitly clear.
fn leaf_for(kind: SegKind) -> u64 {
    match kind {
        SegKind::Text => USER_TEXT_RO,
        SegKind::Rodata => USER_DATA_RO,
        _ => USER_DATA_RW & !PTE_D,
    }
}

/// Resolve one fault on a `BulkPage`-backed segment (DIST-16).
///
/// The pager owns the decrypted frame (so a second fault on the same virtual
/// page maps the same frame); a frame this call allocated but did not use is
/// returned to the allocator.
fn page_in_bulkpage(
    proc: &mut Proc,
    pager: alloc::sync::Arc<dyn port::pager_bridge::BulkPagePager>,
    fault_va: usize,
    page_va: usize,
    kind: SegKind,
) -> Result<(), &'static str> {
    // Consumer-domain hint for this fault.  Out-of-place materialization
    // keeps this fault-allocated frame (local-first, remote fallback); an
    // in-place pager ignores dst_pfn and retains its staging frame placement.
    let hint = crate::pagealloc::fault_domain_hint();
    let allocated = crate::swap_arch::alloc_phys_page_for_fault_in_domain(proc, page_va, hint)?;
    let dst_pfn = (allocated / PAGE_SIZE_4K as u64) as u32;
    let resolved = {
        let _trap = port::pager_bridge::FaultContextGuard::enter();
        pager.resolve(fault_va, dst_pfn)
    };
    let plain_pfn = match resolved {
        Ok(port::pager_bridge::FaultResolution::Materialized { plain_pfn })
        | Ok(port::pager_bridge::FaultResolution::AlreadyResident { plain_pfn }) => plain_pfn,
        Err(port::pager_bridge::PagerFaultError::MemoryIntegrityMismatch) => {
            free_phys_page(allocated);
            return park_for_recovery(proc.pid, fault_va, pager);
        }
        Err(err) => {
            free_phys_page(allocated);
            return Err(port::pager_bridge::pager_fault_reason(err));
        }
    };
    let pa = u64::from(plain_pfn) * PAGE_SIZE_4K as u64;
    if plain_pfn != dst_pfn {
        free_phys_page(allocated);
    }
    if let Err(reason) = map_user_leaf(proc, page_va, pa, leaf_for(kind)) {
        return Err(reason);
    }
    if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
        super::pml4_unmap_user(proc.pml4_pa, page_va);
        return Err(reason);
    }
    pager.note_mapped(fault_va);
    if port::pager_bridge::first_bulkpage_fault(proc.pid) {
        println!("mesh: bulkpage fault pid={} va={:#x}", proc.pid, page_va);
    }
    if TRACE.load(Ordering::Relaxed) {
        println!("fault: bulkpage page-in va={page_va:#x} pfn={plain_pfn} gen-materialized");
    }
    Ok(())
}

/// Queue a bounded recovery refetch outside trap context and park the
/// faulting process; returning `Ok(())` lets the iretq tail retry the fault.
fn park_for_recovery(
    pid: u64,
    fault_va: usize,
    pager: alloc::sync::Arc<dyn port::pager_bridge::BulkPagePager>,
) -> Result<(), &'static str> {
    if !port::pager_bridge::recovery_available() {
        return Err(port::pager_bridge::MEMORY_INTEGRITY_MISMATCH);
    }
    port::smp::prepare_block();
    match port::pager_bridge::global_recovery().request_fault_recovery(pid, fault_va, pager) {
        port::pager_bridge::RecoveryDisposition::Park => {
            if port::kproc::block_here().is_err() {
                return Err(port::pager_bridge::MEMORY_INTEGRITY_MISMATCH);
            }
            Ok(())
        }
        port::pager_bridge::RecoveryDisposition::Failed(reason) => Err(reason),
    }
}

/// Zero + fill one page through the KZERO alias with what the table says
/// it reads: `len` bytes of the image at `file_off`, into the
/// page at `into`, zeros about them.  A segment's bytes end where the
/// table says — the file holds the symbol table and the next segment's
/// bytes past them, and a page's tail that must stay zero stays zero.
fn fill_page_from_source(proc: &Proc, page_va: usize, pa: u64) -> Result<(), &'static str> {
    let segments = proc.segments.as_ref().ok_or("fault: page-in with no segments")?;
    let source = proc.text_source.as_ref().ok_or("fault: page-in with no byte source")?;
    let read = segments
        .image
        .page(page_va)
        .ok_or("fault: page-in of a page the image does not hold")?
        .read;
    debug_assert!(read.len > 0 && read.into + read.len <= PAGE_SIZE_4K, "fault: {read:?}");
    // SAFETY: `pa` is a freshly-allocated owned frame; exactly one page is
    // written through the boot tables' shared KZERO alias.
    let full = unsafe { core::slice::from_raw_parts_mut(phys_ptr_mut(pa), PAGE_SIZE_4K) };
    full.fill(0);
    source
        .read_at(read.file_off, &mut full[read.into..read.into + read.len])
        .map(|_| ())
        .map_err(|_| "fault: byte-source read_at failed")
}

/// Record a user mapping (rfork's copy and exit's free walk this log).
/// Fails only when the log cannot get an index page; the caller then
/// unmaps and frees the page it just mapped.
pub(crate) fn record_mapping(proc: &mut Proc, page_va: usize, pa: u64, kind: SegKind) -> Result<(), &'static str> {
    proc.mapping_log
        .insert(MappingRecord::at(page_va, pa as usize, kind))
        .map_err(crate::swap_arch::oom_reason)
}

/// An attached segment's page: a private segment's is
/// demand-zero; a shared one's is the segment's —
/// found in its map, or placed there now for every holder to find.
fn page_in_attached(proc: &mut Proc, page_va: usize, kind: SegKind) -> Result<(), &'static str> {
    let shared = proc
        .segments
        .as_ref()
        .and_then(|segments| segments.attached_at(page_va))
        .and_then(|segment| segment.segment.map(|id| (id, segment.base)));
    match shared {
        Some((id, base)) => crate::sharedseg::first_touch(proc, page_va, kind, id, page_va - base),
        None => page_in_zeroed(proc, page_va, kind),
    }
}

/// Page-in a zeroed bss/stack/tos/attached page.  `alloc_phys_page`
/// already zeroes the frame through the seam; the mapping is the kind's
/// leaf — writable, no-execute, and read-only for an `SG_RONLY` attached
/// segment's page, the same leaf the fork's copy arm and
/// exec's re-map give a record of that kind.
fn page_in_zeroed(proc: &mut Proc, page_va: usize, kind: SegKind) -> Result<(), &'static str> {
    if crate::swap_arch::try_page_in_private(proc, page_va, kind)? {
        return Ok(());
    }
    let pa = crate::swap_arch::alloc_phys_page_for_fault(proc, page_va)?;
    if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
        free_phys_page(pa);
        return Err(reason);
    }
    if let Err(reason) = map_user_leaf(proc, page_va, pa, kind.pte()) {
        proc.mapping_log.remove(page_va);
        free_phys_page(pa);
        return Err(reason);
    }
    match kind {
        SegKind::Stack => trace(format_args!("fault: stack growth va={page_va:#x}")),
        SegKind::Bss => trace(format_args!("fault: bss page-in va={page_va:#x}")),
        _ => trace(format_args!("fault: zero page-in va={page_va:#x}")),
    }
    Ok(())
}

/// Promote an already-mapped Data page to dirty (MEM-15, user-write or
/// `UserSliceMut` write).  On x86_64 the CPU sets `PTE_D` on the first
/// store, so a hardware-dirty page needs no PTE change; this path is the
/// kernel-write case (the page may still be droppable behind the cache).
fn promote_data_page(proc: &mut Proc, page_va: usize) -> Result<(), &'static str> {
    let record = proc
        .mapping_log
        .get(page_va)
        .filter(|rec| rec.kind == SegKind::Data)
        .ok_or("fault: data page is not resident")?;
    if let Some(cache) = crate::pagealloc::page_cache() {
        cache.mark_data_dirty(PhysAddr::new(record.phys as u64));
    }
    Ok(())
}

/// The note-delivery path's stack residency (the aarch64
/// `ensure_stack_resident` shape): page in the plan's pages by their
/// SEGMENT kind, so an attached thread stack's page is recorded and
/// mapped as the attached segment it is, never as the primary stack.
pub(crate) fn ensure_stack_resident(
    proc: &mut Proc,
    start: usize,
    end: usize,
) -> Result<(), &'static str> {
    ensure_user_resident(proc, start, end, true)
}

/// Whether `page`'s leaf is present in `proc`'s table (4 KiB or 2 MiB).
fn leaf_present(proc: &Proc, page: usize) -> bool {
    proc.pml4_pa != 0
        && super::pml4_leaf_slot_with_size(proc.pml4_pa, page)
            .is_some_and(|(slot, _)| super::pte_load(slot) & PTE_P != 0)
}

/// Force every page in `[start, end)` resident.  A writable range rejects
/// read-only text (T-05-35) and marks touched Data pages dirty so a kernel
/// write into an untouched buffer is never dropped.
pub(crate) fn ensure_user_resident(
    proc: &mut Proc,
    start: usize,
    end: usize,
    writable: bool,
) -> Result<(), &'static str> {
    if start >= end {
        return Ok(());
    }
    let mut page = start & !(PAGE_SIZE_4K - 1);
    while page < end {
        // Wait out promotion before trusting a present leaf. The subsequent pin
        // rechecks the mapping in case reclaim starts after this lookup.
        let mut mapped = !crate::sharedseg::wait_if_promoting(proc, page) && leaf_present(proc, page);
        if !mapped && crate::maplog::lookup_mapping(&proc.mapping_log, page).is_some() {
            // Absent: Pass A in flight (a promotion has been waited out above).
            if crate::swap_arch::try_cancel_evicting(proc, page) {
                mapped = true;
            } else {
                // Pass B may have taken the record meanwhile: wait it out
                // and believe the leaf, never the log alone (a record still
                // there is no proof that the PTE is valid).
                let node = port::mcslock::LockNode::new();
                drop(super::PROC_TABLE.lock(&node));
                mapped = leaf_present(proc, page);
            }
        }
        let kind = proc.segments.as_ref().and_then(|segments| segments.classify(page));
        if !mapped
            && let Some(resolved) = crate::proc_mig::mig_aead_fault(proc, page)
        {
            resolved?;
            mapped = true;
        }
        match kind {
            // The image's read-only pages: a kernel write into one is
            // refused, and a kernel read pages it in as a fault would.
            Some(kind @ (SegKind::Text | SegKind::Rodata)) => {
                if writable {
                    return Err(match kind {
                        SegKind::Text => "usermem: write to read-only text",
                        _ => "usermem: write to read-only data",
                    });
                }
                if !mapped {
                    if let Some((pager, _)) = port::pager_bridge::pager_for(proc.pid, page) {
                        page_in_bulkpage(proc, pager, page, page, kind)?;
                    } else {
                        page_in_from_image(proc, page, kind)?;
                    }
                }
            }
            Some(SegKind::Data) => {
                if !mapped && !crate::swap_arch::try_page_in_private(proc, page, SegKind::Data)? {
                    page_in_from_image(proc, page, SegKind::Data)?;
                }
                if writable {
                    promote_data_page(proc, page)?;
                }
            }
            Some(growth @ (SegKind::Bss | SegKind::Stack | SegKind::Tos)) => {
                if !mapped {
                    page_in_zeroed(proc, page, growth)?;
                }
            }
            // An attached segment's page: paged in with its
            // kind's leaf; a kernel write into a read-only one is refused
            // as a write to text is — a `read` whose buffer is a guard
            // page errors, it never maps the guard writable.  A shared
            // segment's page comes through the segment's map (09-05b).
            Some(kind @ (SegKind::Attached | SegKind::AttachedReadOnly)) => {
                if kind == SegKind::AttachedReadOnly && writable {
                    return Err("usermem: write to a read-only segment");
                }
                if !mapped {
                    page_in_attached(proc, page, kind)?;
                }
            }
            None => {
                if !mapped {
                    // An unmapped in-segment page is bss/stack growth.
                    page_in_zeroed(proc, page, SegKind::Bss)?;
                }
            }
        }
        page += PAGE_SIZE_4K;
    }
    Ok(())
}

/// Kill the current process from trap context through the exit tail.
pub(crate) fn kill_current_process() -> ! {
    let Some(mut proc) = proc::current() else {
        println!("fault kill with no current process — parking");
        crate::trap::park_forever();
    };
    crate::syscall::exit_tail(&mut proc, b"fault")
}

/// Unresolvable fault: print the identity and kill the process loudly.
fn unresolvable(frame: &Ureg, cr2: u64, access: &str) -> ! {
    let who = proc::current()
        .map(|p| {
            let name = p.name_str();
            alloc::format!("pid={} name={}", p.pid, name)
        })
        .unwrap_or_else(|| alloc::format!("pid=? name=?"));
    println!(
        "user fault: unresolvable addr={cr2:#x} pc={:#x} {access} {who}",
        frame.pc
    );
    println!("{frame:#x?}");
    kill_current_process();
}

/// The leaf PTE physical-address mask (host-tested, Task 3).
#[cfg(test)]
pub(crate) fn leaf_masks_pa(entry: u64) -> u64 {
    entry & PTE_PA_MASK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MEM-14 encoding: every `#PF` error-code bit decodes independently.
    #[test]
    fn pf_error_code_bits_decode() {
        assert_eq!(
            PfError::decode(0),
            PfError { present: false, write: false, user: false, instruction: false }
        );
        assert_eq!(
            PfError::decode(PF_P | PF_WRITE | PF_USER | PF_INSTRUCTION),
            PfError { present: true, write: true, user: true, instruction: true }
        );
        let e = PfError::decode(PF_WRITE | PF_USER);
        assert!(!e.present && e.write && e.user && !e.instruction);
        let e = PfError::decode(PF_INSTRUCTION);
        assert!(!e.present && !e.write && !e.user && e.instruction);
        // Unrelated high bits never leak into the decode.
        let e = PfError::decode(0xffff_ffff_ffff_ffe0);
        assert!(!e.present && !e.write && !e.user && !e.instruction);
    }

    /// Check the kernel threshold, not canonicality. `DIRECT_BASE - 1` lies in
    /// the noncanonical hole; the final assertion uses the last user page.
    #[test]
    fn kernel_address_rejection() {
        assert!(is_kernel_address(KZERO));
        assert!(is_kernel_address(KZERO + PAGE_SIZE_4K as u64));
        assert!(is_kernel_address(u64::MAX));
        // The kernel half begins below KZERO: the direct map, the Mach
        // window and the device alias are kernel addresses as well.
        assert!(is_kernel_address(KZERO - PAGE_SIZE_4K as u64));
        assert!(is_kernel_address(crate::directmap::DIRECT_BASE + 0x1_2345_6000));
        assert!(is_kernel_address(crate::proc::MMIO_ALIAS as u64));
        assert!(is_kernel_address(crate::directmap::DIRECT_BASE), "the first kernel address");
        assert!(!is_kernel_address(crate::directmap::DIRECT_BASE - 1), "the last user address");
        assert!(!is_kernel_address(0));
        assert!(!is_kernel_address(0x2000));
        assert!(!is_kernel_address(0x0000_7fff_ffff_f000));
    }

    /// MEM-15 encoding: `PTE_D` is bit 6, RO text carries neither `PTE_RW`
    /// nor `PTE_NX`, data is writable+NX, and the leaf masks its PA.
    #[test]
    fn pte_d_and_leaf_kinds() {
        assert_eq!(PTE_D, 1 << 6);
        assert_eq!(USER_TEXT_RO & (PTE_RW | PTE_NX), 0);
        assert_eq!(USER_TEXT_RO & (PTE_P | PTE_US), PTE_P | PTE_US);
        assert_ne!(USER_DATA_RW & PTE_RW, 0);
        assert_ne!(USER_DATA_RW & PTE_NX, 0);
        assert_eq!(USER_DATA_RW & PTE_D, 0, "data leaf starts dirty-clear");
        assert_eq!(leaf_masks_pa(0x1234_5000 | PTE_P | PTE_RW), 0x1234_5000);
        assert_eq!(leaf_masks_pa(0x000f_ffff_ffff_f000 | PTE_NX), 0x000f_ffff_ffff_f000);
    }

    /// The leaf a demand page of the image maps with.  Text is
    /// read-only and executable; the image's read-only data is read-only
    /// and no-execute; data is writable, no-execute, dirty-clear.  The
    /// record's kind names the same leaf for rodata (the fork's copy arm
    /// and a zero page-in map by it), and differs from text's by NX alone.
    #[test]
    fn the_image_kinds_name_their_leaves() {
        assert_eq!(leaf_for(SegKind::Text), USER_TEXT_RO);
        assert_eq!(leaf_for(SegKind::Rodata), USER_DATA_RO);
        assert_eq!(USER_DATA_RO & (PTE_P | PTE_US | PTE_RW | PTE_NX), PTE_P | PTE_US | PTE_NX);
        assert_eq!(leaf_for(SegKind::Rodata) ^ leaf_for(SegKind::Text), PTE_NX);
        assert_eq!(SegKind::Rodata.pte(), leaf_for(SegKind::Rodata));
        assert_eq!(leaf_for(SegKind::Data), USER_DATA_RW & !PTE_D);
        assert_ne!(leaf_for(SegKind::Data) & PTE_RW, 0);
    }

    /// A page is filled with what the table says it reads.  A
    /// text page is the image's from its first byte; a read-only segment
    /// that begins inside its page reads from its own start, and what lies
    /// below its first byte stays zero; the bytes past a segment's end in
    /// the image — the symbol table's, or the next segment's — never reach
    /// the page; a page the image does not hold is refused by name.
    #[test]
    fn a_page_reads_what_the_table_says() {
        use crate::proc::{ByteBacking, ByteSource, Segments, new_user_proc};
        use alloc::sync::Arc;
        use alloc::vec;
        use crate::proc::image_seg;
        use port::mem::{PAGE_SIZE_4K, VirtRange};

        // A text of 0x1100 bytes; a rodata of 0x1800 that begins 0x100
        // bytes into a page, at 0x2100 in the image, ending at 0x3900;
        // and 0x400 bytes past it that no page may read.
        let mut file = vec![0u8; 0x3d00];
        for (i, byte) in file.iter_mut().enumerate() {
            *byte = (i >> 8) as u8;
        }
        let mut proc = new_user_proc("fill").expect("a proc");
        proc.segments = Some(Segments {
            image: port::image::Image::new(
                &[
                    image_seg(0x20_0000, 0x1100, 0, 0x1100, true, false),
                    image_seg(0x30_0100, 0x1800, 0x2100, 0x1800, false, false),
                ],
                0x20_0000,
                0x3900,
                usize::MAX,
            )
            .unwrap(),
            heap: VirtRange::with_end(0, 0),
            stack: VirtRange::with_end(0, 0),
            tos: VirtRange::with_end(0, 0),
            attached: Vec::new(),
        });
        proc.text_source = Some(ByteSource::new(ByteBacking::Mnt { file: Arc::new(file) }));
        let proc = &*proc;
        let file = match &proc.text_source.as_ref().unwrap().backing {
            ByteBacking::Mnt { file } => file.clone(),
            _ => unreachable!(),
        };

        let mut page = vec![0xaau8; PAGE_SIZE_4K];
        let pa = page.as_ptr() as u64;
        // Text's last page: 0x100 bytes of the text, then zeros.
        fill_page_from_source(proc, 0x20_1000, pa).expect("a text page");
        assert_eq!(&page[..0x100], &file[0x1000..0x1100]);
        assert!(page[0x100..].iter().all(|&b| b == 0));
        // Rodata's first page: zeros below its first byte, its bytes after.
        fill_page_from_source(proc, 0x30_0000, pa).expect("a rodata page");
        assert!(page[..0x100].iter().all(|&b| b == 0), "what lies below the segment is not its");
        assert_eq!(&page[0x100..], &file[0x2100..0x3000]);
        // Rodata's last page: its last 0x900 bytes, and nothing of the
        // bytes the file holds past them.
        fill_page_from_source(proc, 0x30_1000, pa).expect("the last rodata page");
        assert_eq!(&page[..0x900], &file[0x3000..0x3900]);
        assert!(page[0x900..].iter().all(|&b| b == 0));
        assert_eq!(
            fill_page_from_source(proc, 0x40_0000, pa),
            Err("fault: page-in of a page the image does not hold")
        );
    }

    #[test]
    fn unmapped_fault_violation_rejects_ro_writes_and_nx_instruction_fetches() {
        let w = PfError { present: false, write: true, user: true, instruction: false };
        assert_eq!(unmapped_fault_violation(w, Some(SegKind::Text)), Some("text write"));
        assert_eq!(
            unmapped_fault_violation(w, Some(SegKind::Rodata)),
            Some("write to read-only data")
        );
        assert_eq!(
            unmapped_fault_violation(w, Some(SegKind::AttachedReadOnly)),
            Some("write to a read-only segment")
        );
        assert_eq!(unmapped_fault_violation(w, Some(SegKind::Data)), None);
        assert_eq!(unmapped_fault_violation(w, Some(SegKind::Stack)), None);

        let x = PfError { present: false, write: false, user: true, instruction: true };
        assert_eq!(unmapped_fault_violation(x, Some(SegKind::Text)), None);
        assert_eq!(unmapped_fault_violation(x, None), None);
        for nx_kind in [
            SegKind::Rodata,
            SegKind::Data,
            SegKind::Bss,
            SegKind::Stack,
            SegKind::Tos,
            SegKind::Attached,
            SegKind::AttachedReadOnly,
        ] {
            assert_eq!(
                unmapped_fault_violation(x, Some(nx_kind)),
                Some("instruction fetch from non-executable segment")
            );
        }
    }

    #[test]
    fn page_in_from_image_frees_uncached_frame_on_record_or_map_failure() {
        use crate::proc::{
            ByteBacking, ByteSource, MappingRecord, ProcState, Segments, frames_outstanding,
            free_dead_slot, free_phys_page, image_seg, new_user_proc, set_mock_page_limit,
        };
        use alloc::sync::Arc;
        use alloc::vec;
        use port::mem::{PAGE_SIZE_4K, VirtRange};

        let mut proc = new_user_proc("imgleak").expect("a proc");
        proc.segments = Some(Segments {
            image: port::image::Image::new(
                &[image_seg(0x20_0000, 0x2000, 0, 0x2000, true, false)],
                0x20_0000,
                0x2000,
                usize::MAX,
            )
            .unwrap(),
            heap: VirtRange::with_end(0, 0),
            stack: VirtRange::with_end(0, 0),
            tos: VirtRange::with_end(0, 0),
            attached: Vec::new(),
        });
        proc.text_source =
            Some(ByteSource::new(ByteBacking::Mnt { file: Arc::new(vec![0x90u8; 0x2000]) }));

        // 1) Allow `alloc_phys_page_for_fault` (+1) then fail `record_mapping` OOM.
        let before = frames_outstanding();
        set_mock_page_limit(Some(before + 1));
        let res = page_in_from_image(&mut proc, 0x20_0000, SegKind::Text);
        set_mock_page_limit(None);
        assert!(res.is_err());
        assert_eq!(frames_outstanding(), before, "record_mapping failure must free pa");

        // 2) Pre-allocate mapping_log's block so `record_mapping` succeeds (+0),
        //    then allow `alloc_phys_page_for_fault` (+1) and fail `map_user_leaf` OOM.
        proc.mapping_log
            .insert(MappingRecord::at(0x20_1000, 0x1000, SegKind::Text))
            .expect("warm mapping_log block");
        proc.mapping_log.remove(0x20_1000);
        let warm = frames_outstanding();
        set_mock_page_limit(Some(warm + 1));
        let res = page_in_from_image(&mut proc, 0x20_0000, SegKind::Text);
        set_mock_page_limit(None);
        assert!(res.is_err());
        assert!(proc.mapping_log.get(0x20_0000).is_none());
        assert_eq!(frames_outstanding(), warm, "map_user_leaf failure must free pa");

        let pid = proc.pid;
        proc.free_user_mappings();
        proc.state = ProcState::Moribund;
        let reap = proc.take_reap_record();
        free_phys_page(reap.pml4_pa);
        if reap.kstack_pa != 0 {
            crate::kstack::free(reap.kstack_pa);
        }
        free_dead_slot(reap.slot, pid);
    }
}
