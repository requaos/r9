//! User demand-fault handler:
//! instruction/data aborts from EL0 (EC 0x20/0x24) decode their fault class,
//! classify the faulting VA against the current proc's segment map, and
//! either page in (text/data from the paqfs byte source, zero pages for
//! bss/stack/tos) or kill the process loudly.
//!
//! Trap-context invariants:
//! - IRQs arrive masked and are NEVER unmasked here.
//! - The handler touches only pre-mapped kernel memory and the user VA being
//!   installed.  trap.rs routes only lower-EL aborts here, so a
//!   kernel-context FAR is a userland wild pointer: the process dies via
//!   the unresolvable kill.  A handler-SIDE kernel-context touch
//!   arrives as a current-EL abort (EC 0x21/0x25) and hits trap()'s
//!   dump-and-halt — the real kernel-side guard.
//! - No lock is held on entry.  PROC_TABLE is taken only where the mapping
//!   log's protocol takes it (an insert publishes a record under it) and
//!   once in `user_fault`, to wait an eviction out.  The Console MCS lock
//!   (println!) is safe here: nothing else holds it in trap context (the
//!   tick print is gone before EL0 exists).
//! - The paqfs reader is stateless-per-call — reentrant here.
//! - pagealloc's MCS lock is taken only briefly (single page allocations)
//!   and never while holding another lock.

use port::mcslock::LockNode;
use port::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange};
use port::pagecache::{PageCache, PageKind, PageKey, RmapEntry};
use port::println;

use crate::param::KZERO;
use crate::proc::{self, MappingRecord, Proc, SegKind};
use crate::registers::{EsrEl1, EsrEl1IssDataAbort, EsrEl1IssInstructionAbort, ExceptionClass};
use crate::trap::TrapFrame;
use crate::vm::{self, Entry, PageSize, PhysPageAllocator, RootPageTableType, VmTraitImpl};
use crate::pagealloc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MappedFault {
    PromoteData,
    Kill(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaultRoute {
    Mapped(MappedFault),
    BulkPageIn(SegKind),
    StandardPageIn,
}

fn select_fault_route(
    already_mapped: bool,
    access: &'static str,
    kind: Option<SegKind>,
    has_bulkpage: bool,
) -> FaultRoute {
    if already_mapped {
        if access == "write" && kind == Some(SegKind::Data) {
            return FaultRoute::Mapped(MappedFault::PromoteData);
        }
        let reason = match (access, kind) {
            ("write", Some(SegKind::AttachedReadOnly)) => "write to a read-only segment",
            ("write", Some(SegKind::Rodata)) => "write to read-only data",
            (other, _) => other,
        };
        return FaultRoute::Mapped(MappedFault::Kill(reason));
    }
    if has_bulkpage {
        return FaultRoute::BulkPageIn(kind.unwrap_or(SegKind::Text));
    }
    FaultRoute::StandardPageIn
}

/// The EC 0x20/0x24 entry from trap()'s split.  Returns with the fault
/// resolved (the restore path erets back into EL0) or kills the process and
/// parks (unresolvable).
pub fn user_fault(frame: &mut TrapFrame, esr: EsrEl1, far: u64) {
    port::smp::count(port::smp::CpuEvent::PageFault);
    // Decode the fault class: IFSC for instruction aborts (a fetch), DFSC +
    // WnR (write-not-read) for data aborts.  trap() already matched the EC,
    // so construct the ISS decoders directly; unknown status encodings are
    // unresolvable.
    let (class, access) = match esr.exception_class_enum() {
        Ok(ExceptionClass::InstructionAbortLowerEl) => {
            let iss = EsrEl1IssInstructionAbort(esr.iss());
            match iss.instruction_fault() {
                Ok(fsc) => (fsc as u8, "fetch"),
                Err(n) => unresolvable(frame, n, far, "fetch"),
            }
        }
        Ok(ExceptionClass::DataAbortLowerEl) => {
            let iss = EsrEl1IssDataAbort(esr.iss());
            match iss.data_fault() {
                Ok(fsc) => (fsc as u8, if iss.wnr() { "write" } else { "read" }),
                Err(n) => unresolvable(frame, n, far, "access"),
            }
        }
        // Not a lower-EL abort — the trap.rs split only routes EC 0x20/0x24
        // here; anything else is a kernel bug.
        _ => panic!("user_fault: unexpected exception class {:?}", esr.exception_class_enum()),
    };

    // faultarm64's routing table (9front@350266104f:sys/src/9/arm64/trap.c:273-332):
    // translation (4-7), access-flag (8-11), permission (12-15), TLB-conflict
    // (48) → the demand path; everything else kills the process loudly.
    match class {
        4..=7 | 8..=11 | 12..=15 | 48 => {}
        other => unresolvable(frame, other, far, access),
    }

    let va = far as usize;
    // trap.rs routes ONLY lower-EL aborts here
    // (EC 0x20/0x24), so the FAR is always a USER address — a top-half
    // value is an ordinary userland wild pointer, not a kernel bug, and
    // panicking turned any future binary's bad pointer into a kernel halt
    // (user-reachable DoS).  Fall through to the unresolvable kill, which
    // routes through exit_tail: one process dies, the kernel
    // and its siblings live.  A handler-side touch of kernel-context
    // memory would arrive as a CURRENT-EL abort (EC 0x21/0x25) and hits
    // trap()'s dump-and-halt — that path is the real kernel-side guard.
    if va >= KZERO {
        unresolvable(frame, class, far, access);
    }
    let Some(mut proc) = proc::current() else {
        panic!("user fault with no current process class={class} addr={va:#x}");
    };
    let page_va = va & !(PAGE_SIZE_4K - 1);

    // The classification, once, through a reference: the ranges do not
    // change under a fault (a list changes only in its own process's
    // syscalls), and the kind is all this handler needs of the segments.
    // (Until 2026-12-03 every fault cloned the whole `Segments`.)
    let Some(segments) = proc.segments.as_ref() else {
        unresolvable(frame, class, far, access);
    };
    let kind = segments.classify(va);

    // A fault on an already-mapped page is a protection/access violation —
    // except the ONE sanctioned case: MEM-15's write-protect dirty
    // promotion for an untouched initialised-data page.  A write to text
    // (or a fetch from data) kills the offending process.
    //
    // A record whose leaf is gone is neither.  The evictor on the other CPU
    // clears the leaf and takes the record next, both under PROC_TABLE, and
    // its clear is at once everywhere (map_to invalidates; on x86_64 the
    // page stays reachable until the shootdown after the record is gone).
    // Until 2026-11-28 a process that touched the page in that gap was
    // killed as if it had written its text.  Wait the eviction out, then
    // look again: the record is gone, and the page comes back in below.
    let mut already_mapped = crate::maplog::lookup_mapping(&proc.mapping_log, page_va).is_some();
    if already_mapped && (!leaf_present(page_va) || matches!(class, 4..=7)) {
        if crate::sharedseg::wait_if_promoting(&proc, page_va) {
            return;
        }
        if crate::swap_arch::try_cancel_evicting(&proc, page_va) {
            return;
        }
        let node = LockNode::new();
        drop(proc::PROC_TABLE.lock(&node));
        already_mapped = crate::maplog::lookup_mapping(&proc.mapping_log, page_va).is_some();
        // A stale Translation Fault (`class 4..=7`, PTE was invalid when the
        // instruction trapped) that raced a concurrent `restore_pass_b_*` or
        // sibling mapping now sees a valid leaf after the `PROC_TABLE` barrier:
        // resume user mode and retry the instruction instead of killing the proc.
        if already_mapped && matches!(class, 4..=7) && leaf_present(page_va) {
            vm::tlbi_vae1is(page_va);
            return;
        }
    }

    // Software-managed ARMv8 Access Flag second-chance fault (plan 17-02):
    // Pass A cleared AF=0 on a cold leaf; re-enable AF=1 and resume.
    if already_mapped && matches!(class, 8..=11) && vm::ensure_user_leaf_accessed(page_va) {
        return;
    }

    let bulkpage = if already_mapped {
        None
    } else {
        port::pager_bridge::pager_for(proc.pid, va)
    };
    match select_fault_route(already_mapped, access, kind, bulkpage.is_some()) {
        FaultRoute::Mapped(MappedFault::PromoteData) => {
            if let Err(reason) = promote_data_page(&mut proc, page_va) {
                println!("user fault: {reason}");
                unresolvable(frame, class, far, access);
            }
            return;
        }
        FaultRoute::Mapped(MappedFault::Kill(reason)) => {
            unresolvable(frame, class, far, reason);
        }
        // DIST-16: an unmapped page of a BulkPage-backed segment is sealed wire
        // ciphertext until this abort.  The pager decrypts it at ChaCha20
        // counter 1 + 64 * page_idx through the audited NEON commit routine; an
        // executable page then gets the ARMv8 icache maintenance sequence.
        FaultRoute::BulkPageIn(bulk_kind) => {
            let (pager, _mount_id) = bulkpage.expect("bulkpage route requires pager");
            if let Err(reason) = page_in_bulkpage(&mut proc, pager, va, page_va, bulk_kind) {
                println!("user fault: {reason}");
                unresolvable(frame, class, far, "bulkpage page-in");
            }
            return;
        }
        FaultRoute::StandardPageIn => {}
    }

    // The image's pages — text, read-only data, initialised data — come
    // from its table (plan 09-18): what each reads and what key it is
    // cached under are the table's word.
    let resolved = match kind {
        Some(kind @ (SegKind::Text | SegKind::Rodata)) => page_in_from_image(&mut proc, page_va, kind),
        Some(SegKind::Data) => match crate::swap_arch::try_page_in_private(&mut proc, page_va, SegKind::Data) {
            Ok(true) => Ok(()),
            Ok(false) => page_in_from_image(&mut proc, page_va, SegKind::Data),
            Err(e) => Err(e),
        },
        Some(SegKind::Bss) => page_in_zeroed(&mut proc, page_va, SegKind::Bss),
        Some(SegKind::Tos) => page_in_zeroed(&mut proc, page_va, SegKind::Tos),
        // The stack segment range IS the 16 MiB growth bound — a Stack
        // classification is always in-bounds; faults below the bound
        // classify None and fall through to unresolvable.
        Some(SegKind::Stack) => page_in_zeroed(&mut proc, page_va, SegKind::Stack),
        // An attached segment's page (plan 09-05): demand-zero, mapped
        // with the leaf its kind names — read-only under SG_RONLY; a
        // shared segment's page through the segment's map (plan 09-05b).
        Some(kind @ (SegKind::Attached | SegKind::AttachedReadOnly)) => {
            page_in_attached(&mut proc, page_va, kind)
        }
        None => unresolvable(frame, class, far, access),
    };
    if let Err(reason) = resolved {
        println!("user fault: {reason}");
        unresolvable(frame, class, far, access);
    }
}

/// Whether the CURRENT proc's table holds a valid leaf for `page_va`.  The
/// faulting proc's TTBR0 is live, which is what the walk relies on.
pub(crate) fn leaf_present(page_va: usize) -> bool {
    vm::root_page_table(RootPageTableType::User)
        .leaf_entry_mut(RootPageTableType::User, page_va)
        .is_some_and(|leaf| leaf.valid())
}

/// Whether the current proc's leaf for `page_va` is valid, maps `phys` and
/// carries no taker's mark (`swap_arch::ENTRY_RETIRING`): what a pin reads
/// of the leaf once it is taken.  The walk reads the live TTBR0, as
/// [`leaf_present`]; the leaf itself is read `SeqCst`, past the pin's own
/// count, so that a taker which marked it before this read reads that count.
pub(crate) fn leaf_holds(proc: &Proc, page_va: usize, phys: u64) -> bool {
    let vmt = VmTraitImpl {};
    let mut root = vm::root_page_table(RootPageTableType::User);
    let Some((slot, size)) = root.leaf_entry_with_size_mut(&vmt, RootPageTableType::User, page_va)
    else {
        // No leaf where the record says the page is: an install in flight,
        // or a take in progress.  A host test's mock proc has records and
        // no leaves (no walk there at all): the record stands for the leaf.
        let resident = proc
            .mapping_log
            .get(page_va)
            .map(|rec| rec.phys as u64 + (page_va - rec.va) as u64);
        return cfg!(test) && resident == Some(phys);
    };
    // SAFETY: `Entry` is `#[repr(transparent)]` over its `u64`, so the slot
    // is an `AtomicU64` of the same size and alignment; the read is 8 bytes.
    let bits = unsafe {
        (&*(slot as *const Entry as *const core::sync::atomic::AtomicU64))
            .load(core::sync::atomic::Ordering::SeqCst)
    };
    let leaf = Entry(bits);
    if !leaf.valid() || bits & crate::swap_arch::ENTRY_RETIRING != 0 || !leaf.accessed() {
        return false;
    }
    let inside = if size == PageSize::Page2M { page_va & (port::mem::PAGE_SIZE_2M - 1) } else { 0 };
    leaf.phys_addr().addr() + inside as u64 == phys
}

/// Demand-page text/data from the proc's image byte source (MEM-15/MEM-16).
///
/// Text is SHARED through `palloc.hash` and mapped read-only at EL0 and EL1;
/// the frame is filled through the kernel `KZERO + pa` alias before the RO
/// PTE is installed.  Untouched initialised data is mapped read-only and
/// registered in the cache as droppable until its first write.
///
/// A cached frame is never merely looked up.  The mapping's reverse-map
/// entry is recorded in the SAME critical section as the lookup
/// (`PageCache::claim`; `insert_or_claim` once a miss's frame is filled),
/// so no eviction that begins afterwards can miss the mapping — until
/// 2026-11-28 the entry was a separate step, and a caller that lost the
/// insert race to the other CPU mapped the winner's frame with no entry at
/// all.  The leaf then goes in and the record is published LAST; a mapping
/// that is not installed after all drops its entry again.
///
/// Returns an error when the allocator cannot satisfy the fault (the caller
/// kills the process rather than panicking the kernel).
fn page_in_from_image(proc: &mut Proc, page_va: usize, kind: SegKind) -> Result<(), &'static str> {
    let (reads, key) = {
        let image_id = proc
            .text_source
            .as_ref()
            .ok_or("fault: page-in with no byte source")?
            .image_id;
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
    if let Some(cache) = pagealloc::page_cache()
        && let Some(page) = cache.claim(key, entry)
    {
        return map_cached_frame(proc, cache, key, entry, page_va, page.pa, kind);
    }

    // Miss: allocate + fill OUTSIDE `PAGE_CACHE` (a miss must never hold the
    // Rank-20 lock across allocation, whose evictor re-acquires it).
    let mut pa = crate::swap_arch::alloc_phys_page_for_fault(proc, page_va)?;
    if let Err(reason) = fill_page_from_source(proc, page_va, pa) {
        let _ = pagealloc::deallocate_physpage(pa);
        return Err(reason);
    }

    // Re-check + deduplicate a concurrent insert on the other CPU: in ONE
    // critical section this frame either becomes the cached one, or gives
    // way to the frame the other CPU inserted (ours is freed then), and the
    // entry is recorded with it.  A page the cache cannot take is private.
    // Read-only pages — text and rodata alike — are the class the evictor
    // drops without a dirty test; data is droppable until it is written.
    let page_kind = match kind {
        SegKind::Data => PageKind::UntouchedData,
        _ => PageKind::SharedText,
    };
    let claimed = pagealloc::page_cache().and_then(|cache| {
        cache
            .insert_or_claim(key, pa, page_kind, entry)
            .ok()
            .flatten()
            .map(|page| (cache, page))
    });
    match claimed {
        Some((cache, page)) => {
            if page.pa != pa {
                let _ = pagealloc::deallocate_physpage(pa);
                pa = page.pa;
            }
            map_cached_frame(proc, cache, key, entry, page_va, pa, kind)
        }
        None => {
            map_active_user(page_va, page_entry(kind).with_phys_addr(pa))?;
            if kind == SegKind::Text {
                flush_icache_user_range(page_va, page_va + PAGE_SIZE_4K);
            }
            // Evidence markers (exec-profile proof of demand paging).
            mark_page_in(kind, page_va);
            if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
                // A private page without its record is one no exit walk
                // ever frees: the leaf goes, and the page with it.
                let _ = map_active_user(page_va, Entry::empty());
                let _ = pagealloc::deallocate_physpage(pa);
                return Err(reason);
            }
            Ok(())
        }
    }
}

/// Install a mapping of a cached frame whose reverse-map entry `claim` has
/// already recorded: the leaf first (and the I-cache sync for text), the
/// record last.  A map that fails drops the entry: it must not outlive the
/// mapping, or the evictor would keep the frame for a mapping that never
/// was.
fn map_cached_frame(
    proc: &mut Proc,
    cache: &PageCache<crate::maplog::ArchFrames>,
    key: PageKey,
    entry: RmapEntry,
    page_va: usize,
    pa: PhysAddr,
    kind: SegKind,
) -> Result<(), &'static str> {
    if let Err(reason) = map_active_user(page_va, page_entry(kind).with_phys_addr(pa)) {
        cache.remove_rmap(key, entry);
        return Err(reason);
    }
    if kind == SegKind::Text {
        flush_icache_user_range(page_va, page_va + PAGE_SIZE_4K);
    }
    // Evidence markers (exec-profile proof of demand paging).
    mark_page_in(kind, page_va);
    if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
        // The frame is the cache's and stays there; the mapping, which no
        // record names, goes with its entry.
        let _ = map_active_user(page_va, Entry::empty());
        cache.remove_rmap(key, entry);
        return Err(reason);
    }
    Ok(())
}

/// The read-only leaf for a demand page of the image: text executable,
/// its read-only data (and untouched data) not.
pub(crate) fn page_entry(kind: SegKind) -> Entry {
    match kind {
        SegKind::Text => Entry::ro_user_text(),
        _ => Entry::ro_user_data(),
    }
}

/// Resolve one abort on a `BulkPage`-backed segment (DIST-16).
fn page_in_bulkpage(
    proc: &mut Proc,
    pager: alloc::sync::Arc<dyn port::pager_bridge::BulkPagePager>,
    fault_va: usize,
    page_va: usize,
    kind: SegKind,
) -> Result<(), &'static str> {
    let allocated = crate::swap_arch::alloc_phys_page_for_fault(proc, page_va)?;
    let dst_pfn = (allocated.addr() / PAGE_SIZE_4K as u64) as u32;
    let plain_pfn = match pager.resolve(fault_va, dst_pfn) {
        Ok(port::pager_bridge::FaultResolution::Materialized { plain_pfn })
        | Ok(port::pager_bridge::FaultResolution::AlreadyResident { plain_pfn }) => plain_pfn,
        Err(_) => {
            let _ = pagealloc::deallocate_physpage(allocated);
            return Err("bulkpage: the sealed frame could not be materialized");
        }
    };
    let pa = PhysAddr::new(u64::from(plain_pfn) * PAGE_SIZE_4K as u64);
    if plain_pfn != dst_pfn {
        let _ = pagealloc::deallocate_physpage(allocated);
    }
    map_active_user(page_va, page_entry(kind).with_phys_addr(pa))?;
    if kind == SegKind::Text {
        crate::aead_fault::sync_icache_user(page_va, PAGE_SIZE_4K);
    }
    mark_page_in(kind, page_va);
    if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
        let _ = map_active_user(page_va, Entry::empty());
        return Err(reason);
    }
    pager.note_mapped(fault_va);
    if port::pager_bridge::first_bulkpage_fault(proc.pid) {
        println!("mesh: bulkpage fault pid={} va={:#x}", proc.pid, page_va);
    }
    Ok(())
}

/// A page-in's evidence marker (exec-profile proof of demand paging).
fn mark_page_in(kind: SegKind, page_va: usize) {
    match kind {
        SegKind::Text => println!("fault: text page-in va={page_va:#x}"),
        SegKind::Rodata => println!("fault: rodata page-in va={page_va:#x}"),
        SegKind::Data => println!("fault: data page-in va={page_va:#x}"),
        _ => {}
    }
}

/// Zero + fill one page through the kernel `KZERO + pa` alias with what
/// the table says it reads (plan 09-18): `len` bytes of the image at
/// `file_off`, into the page at `into`, zeros about them.  A segment's
/// bytes end where the table says: the paqfs entry's length covers the
/// WHOLE file (syms included), and a page's tail that must stay zero stays
/// zero (the heap sharing the last data page; the padding past a
/// segment's end).
fn fill_page_from_source(proc: &Proc, page_va: usize, pa: PhysAddr) -> Result<(), &'static str> {
    let segments = proc.segments.as_ref().ok_or("fault: page-in with no segments")?;
    let source = proc.text_source.as_ref().ok_or("fault: page-in with no byte source")?;
    let read = segments
        .image
        .page(page_va)
        .ok_or("fault: page-in of a page the image does not hold")?
        .read;
    debug_assert!(read.len > 0 && read.into + read.len <= PAGE_SIZE_4K, "fault: {read:?}");
    let alias = map_kernel_alias(pa)?;
    // SAFETY: the KZERO+PA alias was just mapped r/w in the kernel table; the
    // slice is exactly one page and is the fill target.
    let full = unsafe { core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K) };
    full.fill(0);
    // The byte source abstracts the backing (devroot's paqfs image window,
    // or a devmnt binary's staged whole-file buffer — the pager NEVER RPCs;
    // trap context can't block on the server).
    source
        .read_at(read.file_off, &mut full[read.into..read.into + read.len])
        .map(|_| ())
        .map_err(|_| "fault: byte-source read_at failed")
}

/// Map `pa` at the kernel's `KZERO + pa` alias and return the writable
/// pointer.  `map_to` REPLACES, so re-mapping an existing alias is safe.
pub(crate) fn map_kernel_alias(pa: PhysAddr) -> Result<*mut u8, &'static str> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            "faultpage",
            &PhysRange::with_pa_len(pa, PAGE_SIZE_4K),
            vm::VaMapping::Offset(KZERO),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        )
        .map_err(|_| "fault: kernel alias map failed")?;
    Ok((KZERO + pa.addr() as usize) as *mut u8)
}

/// Record the mapping in the proc's log (the fork's copy and the exit
/// walk read it by kind).  Fails only when a frame for the log's table
/// cannot be had; the callers then take the mapping out again.
pub(crate) fn record_mapping(proc: &mut Proc, page_va: usize, pa: PhysAddr, kind: SegKind) -> Result<(), &'static str> {
    proc.mapping_log
        .insert(MappingRecord::at(page_va, pa.addr() as usize, kind))
        .map_err(|_| crate::swap_arch::oom_reason("fault: mapping record failed"))
}

/// Record a 2 MiB block mapping in the proc's log.
pub(crate) fn record_mapping_2m(proc: &mut Proc, va_win: usize, pa: PhysAddr, kind: SegKind) -> Result<(), &'static str> {
    proc.mapping_log
        .insert(MappingRecord::at_2m(va_win, pa.addr() as usize, kind))
        .map_err(|_| crate::swap_arch::oom_reason("fault: mapping record failed"))
}

/// Promote an already-mapped clean `SegKind::Data` page to `AllRw`, mark it
/// dirty, and invalidate its VA (MEM-15, Pitfall 2).  Used by the EL0 write
/// fault and by `ensure_user_resident(..., writable: true)` before a kernel
/// write through `UserSliceMut`.
///
/// The frame leaves the droppable queue BEFORE its leaf changes, and the
/// record is read again in between.  `mark_data_dirty` and the whole of an
/// eviction (`PageCache::evict_one`) each hold `PAGE_CACHE`, so the two
/// cannot overlap: either this runs first and the evictor never sees the
/// frame, or the eviction is complete when `mark_data_dirty` returns — the
/// record gone, the leaf cleared — and there is nothing left to promote:
/// `Ok`, and the store retries into a fresh fault.  Until 2026-11-28 the
/// leaf was made writable first, so a promotion that ran between an
/// evictor's clearing of the leaf and its dropping of the record re-mapped
/// a frame the evictor then freed.
fn promote_data_page(proc: &mut Proc, page_va: usize) -> Result<(), &'static str> {
    let pa = {
        let record = proc
            .mapping_log
            .get(page_va)
            .filter(|rec| rec.kind == SegKind::Data)
            .ok_or("usermem: data page is not resident")?;
        PhysAddr::new(record.phys as u64)
    };
    if let Some(cache) = pagealloc::page_cache() {
        cache.mark_data_dirty(pa);
    }
    // An eviction may have taken the page while that mark waited for the
    // cache lock (or, with no cache, cannot have happened at all).
    let still_mapped = proc
        .mapping_log
        .get(page_va)
        .is_some_and(|rec| rec.phys as u64 == pa.addr());
    if !still_mapped {
        return Ok(());
    }
    if !vm::set_user_leaf(page_va, Entry::rw_user_data().with_phys_addr(pa)) {
        return Err("usermem: data page has no leaf PTE");
    }
    Ok(())
}

/// Page-in any unmapped pages of
/// [start, end) by their SEGMENT kind (an attached thread stack's page is
/// mapped and recorded as the attached segment it is, never as the
/// primary stack).  The note-delivery path's stack window must be
/// RESIDENT before the kernel writes it — the plan proved membership, but
/// an in-segment page that was never demand-faulted would take an EL1h
/// abort mid-delivery (a kernel panic, never acceptable on a
/// user-triggerable path).  Same machinery and context as a user stack
/// fault (IRQ-masked, the proc's TTBR0 live).
pub(crate) fn ensure_stack_resident(
    proc: &mut Proc,
    start: usize,
    end: usize,
) -> Result<(), &'static str> {
    ensure_user_resident(proc, start, end, true)
}

/// The cold-syscall-buffer class (a
/// paqfs server emalloc's a heap buffer and lets the KERNEL's pread make
/// its first touch): generalize ensure_stack_resident to ANY user range —
/// an unmapped page is classified and paged in, and `writable == true` also
/// promotes every clean `SegKind::Data` page to `AllRw` + dirty BEFORE the
/// caller writes it (Pitfall 2: AllRo denies EL1 writes).  The syscall layer
/// calls this after validate_user_range and BEFORE any deref of a user
/// buffer; explicit page-in at a controlled point with no locks held.
/// Returns an error for a write targeting read-only text, or on allocation
/// failure (the syscall reports a bad buffer rather than panicking).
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
        // A promotion in flight over a shared segment's page keeps its
        // leaves until it clears them: wait it out, whatever the leaf says.
        // Then a present leaf says mapped, resident and not being evicted
        // in one walk of the table (Pass A clears the leaf when it marks a
        // page, and a sweep takes the record only after the leaf); until
        // 2026-12-03 every resident page cost two reads of the log and this
        // walk besides.  What a sweep takes after this look is the pin
        // path's to find: it reads the log again when it pins.
        let mut mapped = !crate::sharedseg::wait_if_promoting(proc, page) && leaf_present(page);
        if mapped {
            // The kernel's own access goes through the alias and sets no
            // flag: mark the leaf, as a user access would have.
            let _ = vm::ensure_user_leaf_accessed(page);
        } else if crate::maplog::lookup_mapping(&proc.mapping_log, page).is_some() {
            // Absent: Pass A in flight (a promotion has been waited out above).
            if crate::swap_arch::try_cancel_evicting(proc, page) {
                mapped = true;
            } else {
                // Pass B may have taken the record meanwhile: wait it out
                // and believe the leaf, never the log alone (a record still
                // there is no proof that the PTE is valid).
                let node = LockNode::new();
                drop(proc::PROC_TABLE.lock(&node));
                mapped = leaf_present(page);
            }
        }
        let kind = proc.segments.as_ref().and_then(|segments| segments.classify(page));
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
            // An attached segment's page (plan 09-05): paged in with its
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
                    // An unmapped in-segment page is bss-growth or
                    // stack-growth by construction; record it as Bss.
                    page_in_zeroed(proc, page, SegKind::Bss)?;
                }
            }
        }
        page += PAGE_SIZE_4K;
    }
    Ok(())
}

/// An attached segment's page (plan 09-05): a private segment's is
/// demand-zero; a shared one's is the segment's (plan 09-05b, D-16) —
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

/// Map a zeroed page (bss/stack/tos, or an attached segment's).  Stack
/// faults arrive only inside the 16 MiB growth bound — the segment
/// classifier bounds them.
fn page_in_zeroed(proc: &mut Proc, page_va: usize, kind: SegKind) -> Result<(), &'static str> {
    if crate::swap_arch::try_page_in_private(proc, page_va, kind)? {
        return Ok(());
    }
    let pa = crate::swap_arch::alloc_phys_page_for_fault(proc, page_va)?;
    map_active_user(page_va, Entry::rw_user_data().with_phys_addr(pa))?;
    // SAFETY: page_va was just mapped r/w in the ACTIVE user table above
    // (the faulting proc's TTBR0 is live); the whole page is zeroed.
    let dst = unsafe { core::slice::from_raw_parts_mut(page_va as *mut u8, PAGE_SIZE_4K) };
    dst.fill(0);
    // A read-only attached page is filled through the writable leaf and
    // then takes its own (plan 09-05): the fill above needs the first.
    let entry = kind.entry();
    if entry != Entry::rw_user_data() {
        map_active_user(page_va, entry.with_phys_addr(pa))?;
    }
    match kind {
        SegKind::Stack => println!("fault: stack growth va={page_va:#x}"),
        SegKind::Bss => println!("fault: bss page-in va={page_va:#x}"),
        _ => println!("fault: zero page-in va={page_va:#x}"),
    }
    if let Err(reason) = record_mapping(proc, page_va, pa, kind) {
        // The page without its record is one no exit walk ever frees: the
        // leaf goes, and the page with it.
        let _ = map_active_user(page_va, Entry::empty());
        let _ = pagealloc::deallocate_physpage(pa);
        return Err(reason);
    }
    Ok(())
}

/// Map `entry` at `va` in the ACTIVE user root table — the faulting
/// process's TTBR0 is live (and, for an exec's re-map of an inherited
/// attached segment's pages, the exec'ing process's), and map_to's
/// temp-recursive dance edits it directly (its per-write full TLB
/// invalidate is heavy but correct; optimization is future work).
pub(crate) fn map_active_user(va: usize, entry: Entry) -> Result<(), &'static str> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::root_page_table(RootPageTableType::User)
        .map_to(&mut physalloc, &mut vmt, entry, va, PageSize::Page4K, RootPageTableType::User)
        .map_err(|_| crate::swap_arch::oom_reason("fault: user map failed"))
}

/// Map a 2 MiB block in the active user table at 2 MiB-aligned `va_win`,
/// returning any replaced Level 3 table physical address for epoch quarantine.
pub(crate) fn map_active_user_2m(va_win: usize, entry: Entry) -> Result<Option<PhysAddr>, &'static str> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::root_page_table(RootPageTableType::User)
        .map_user_2m_replacing_l3(&mut physalloc, &mut vmt, entry, va_win, RootPageTableType::User)
        .map_err(|_| crate::swap_arch::oom_reason("fault: user 2m map failed"))
}

/// Icache/dcache maintenance after a text page-in, on the USER VA:
/// clean D to the Point of
/// Unification per CTR_EL0.DminLine, DSB ISH, invalidate I to PoU per
/// IminLine, DSB ISH, ISB.  Geometry is ALWAYS discovered from CTR_EL0 —
/// never hardcode 64 (the architectural-discovery rule).
/// aarch64-cpu 11.2 has no CTR_EL0 wrapper, hence the inline asm (the same
/// pattern as vm.rs's ttbr reads).
/// The sequence lives in vm.rs (the
/// TLB/barrier/cache floor) — this wrapper keeps the fault.rs call sites.
fn flush_icache_user_range(start: usize, end: usize) {
    vm::flush_icache_user_range(start, end);
}

/// Live evictor: drop up to `target` unpinned re-readable pages (MEM-15,
/// MEM-14, MEM-19, D-14/D-17/D-21).  Runs with `PAGE_ALLOC` released (the
/// caller is `PageAlloc::alloc_clean`), so the lock order is
/// `PAGE_CACHE (20) -> PROC_TABLE (50)` (`PageCache::reclaim`: the choice of
/// each victim and its removal, `proc::evict_user_frame` inside) -> release ->
/// `request_shootdown` (SGI 1) -> `PAGE_ALLOC (70)`.  Pinned frames are
/// skipped and counted by `PageCache::reclaim` (`pinned_skipped`).
pub(crate) fn evict_re_readable_pages(target: usize) -> usize {
    port::palloc::record_evict_call();
    let Some(cache) = pagealloc::page_cache() else {
        #[cfg(not(test))]
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static ABSENT_LOGGED: AtomicU64 = AtomicU64::new(0);
            if ABSENT_LOGGED.fetch_add(1, Ordering::Relaxed) < 4 {
                println!("evict: call target={target} page_cache=absent");
            }
        }
        return 0;
    };
    #[cfg(not(test))]
    {
        use core::sync::atomic::{AtomicU64, Ordering};
        // One line per boot at the exhaustion boundary: the cache state and
        // pool cardinalities the live evictor first saw.  This is the
        // pressure gate's evidence anchor (counters alone say how much was
        // reclaimed, not that the pool had truly reached zero free frames).
        static CALLS: AtomicU64 = AtomicU64::new(0);
        if CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
            let s = port::palloc::cache_stats();
            let pool = pagealloc::pool_snapshot();
            println!(
                "evict: first reclaim target={target} entries={} droppable={} inserts={} hits={} misses={} fails={} pool=(clean={} dirty={} active={} pinned={})",
                s.entries,
                s.droppable,
                s.inserts,
                s.hits,
                s.misses,
                s.insert_failures,
                pool.clean,
                pool.dirty,
                pool.active,
                pool.pinned
            );
        }
    }
    let victims = cache.reclaim(pagealloc::is_pinned, proc::evict_user_frame, target);
    let freed = victims.len();
    for (candidate, _) in victims {
        // The cleared leaves sit at as many addresses as the frame had
        // mappings, so every CPU's TLB is flushed before the frame returns
        // to the allocator.  (Until 2026-11-28 the request named the
        // frame's PHYSICAL address as the address to flush: an address no
        // CPU translates, so the cleared pages' entries stayed in the other
        // CPU's TLB.)  A frame nobody mapped (`rmaps` empty) never reached
        // `evict_user_frame`: no leaf was cleared, nothing to flush.
        if !candidate.rmaps.is_empty() {
            port::smp::request_shootdown(None);
        }
        // A failed free cannot be retried usefully (the cache key is gone);
        // count the attempt so the loop terminates.
        match pagealloc::deallocate_physpage(candidate.pa) {
            Ok(()) => port::palloc::record_evict_reclaimed(),
            Err(err) => {
                port::palloc::record_evict_free_failure();
                #[cfg(not(test))]
                println!("evict: free {:#x} failed: {err:?}", candidate.pa.addr());
            }
        }
    }
    freed
}

/// Unresolvable fault: print the marker and kill the process loudly.
fn unresolvable(frame: &TrapFrame, class: u8, far: u64, access: &str) -> ! {
    // Name the faulting process in the print (the wedgedbg dump's
    // `name=` precedent) — a bare pc/addr pair cannot say WHICH binary
    // faulted when several share the text-base convention, and that
    // identity is the first fact a post-mortem needs.  The full table
    // dump follows (the wedge autopsy's shape): a wild read's family
    // tree is the second fact.
    let who = proc::current()
        .map(|p| alloc::format!("pid={} name={}", p.pid, p.name_str()))
        .unwrap_or_else(|| alloc::format!("pid=? name=?"));
    println!(
        "user fault: unresolvable class={class} addr={far:#x} pc={:#x} {access} {who}",
        frame.pc()
    );
    // The frame dump (the virtpanic autopsy shape): the faulter's
    // registers are the third fact — a nil/garbage pointer's origin
    // register is visible here.
    println!("{:#?}", frame);
    proc::dump_proc_states();
    kill_current_process();
}

/// Kill the current process from trap/fault context: route through
/// the exit tail — free the user mappings, mark Moribund, print the
/// exit line, post the wait record and wake an AWAITing parent, free the
/// root-table page and kstack, then hand off to the scheduler (the
/// all-exited clean halt remains exit_tail's tail).  Exactly the shape
/// deliver_notes's no-handler kill already uses (trap.rs): one process's
/// wild pointer now kills ONE process — never the IRQs-masked wfi wedge of
/// the single-process era, which took every sibling and the scheduler down
/// with it and left the parent's AWAIT blocked on children_live > 0.
/// trap()'s other-EL0-origin sync path (the donor faultnote shape) shares
/// this.
pub(crate) fn kill_current_process() -> ! {
    let Some(mut proc) = proc::current() else {
        // No current process (pre-userspace trap): nothing to route
        // through the lifecycle — park (the consolidated
        // halt primitive).
        println!("fault kill with no current process — parking");
        crate::trap::park_forever();
    };
    crate::syscall::exit_tail(&mut proc, b"fault");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::AccessPermission;

    /// Plan 09-18: the read-only leaf a demand page of the image maps with.
    /// Text may be executed; the image's read-only data may not, at either
    /// EL, and is read-only at both, as untouched data is until written.
    #[test]
    fn the_read_only_image_kinds_name_their_leaves() {
        let text = page_entry(SegKind::Text);
        let rodata = page_entry(SegKind::Rodata);
        assert!(!text.uxn() && text.pxn(), "text executes at EL0, and never at EL1");
        assert!(rodata.uxn() && rodata.pxn(), "rodata executes at neither EL");
        assert_eq!(u8::from(rodata.access_permission()), u8::from(AccessPermission::AllRo));
        assert_eq!(rodata.access_permission(), text.access_permission(), "both read-only");
        assert_eq!(
            page_entry(SegKind::Data),
            rodata,
            "untouched data maps as rodata until it is written"
        );
        assert_eq!(SegKind::Rodata.entry(), rodata, "and a zero page of rodata likewise");
    }

    #[test]
    fn mapped_bulkpage_permission_faults_kill_instead_of_reentering_pager() {
        // Unmapped first-touch on a BulkPage-backed segment materializes it.
        assert_eq!(
            select_fault_route(false, "fetch", Some(SegKind::Text), true),
            FaultRoute::BulkPageIn(SegKind::Text),
        );
        assert_eq!(
            select_fault_route(false, "read", Some(SegKind::Rodata), true),
            FaultRoute::BulkPageIn(SegKind::Rodata),
        );
        // Once mapped, a write or UXN permission fault on that BulkPage must
        // route to Mapped(Kill(...)) rather than re-running page_in_bulkpage
        // in an infinite read-only PTE reinstall loop.
        assert_eq!(
            select_fault_route(true, "write", Some(SegKind::Text), true),
            FaultRoute::Mapped(MappedFault::Kill("write")),
        );
        assert_eq!(
            select_fault_route(true, "write", Some(SegKind::Rodata), true),
            FaultRoute::Mapped(MappedFault::Kill("write to read-only data")),
        );
        assert_eq!(
            select_fault_route(true, "fetch", Some(SegKind::Rodata), true),
            FaultRoute::Mapped(MappedFault::Kill("fetch")),
        );
    }
}
