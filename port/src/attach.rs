//! Shared segment arithmetic for both architectures: rounding, overlap,
//! placement for `va == 0`, exec inheritance and `segfree` ranges. The
//! architecture owns page tables; this module also tracks ring references.

use alloc::vec::Vec;

use crate::mcslock::{Lock, LockNode};
use crate::mem::{PAGE_SIZE_4K, VirtRange};

/// `SG_RONLY` (libc.h): only read access to the segment — the guard page
/// of a thread stack is a read-only page at its foot.
pub const SG_RONLY: u64 = 0o40;
/// `SG_CEXEC`: the segment is detached when the process execs.  These
/// two are the attributes; every other bit of `attr` comes to nothing
/// (the donor clears `SG_TYPE`, its three class bits, and sets the
/// class's own; here the class is its own field).
pub const SG_CEXEC: u64 = 0o100;

/// The most attached segments one process holds (large linkers like `rust-lld`
/// mmap hundreds of archives/objects concurrently via `segattach`; the final
/// Stage-2 rustc link adds ~300 rlibs plus the LLVM archives).
pub const MAX_ATTACHED: usize = 4096;

/// The two classes every system has (segattach(2)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// `memory`: private — copied at fork.
    Memory,
    /// `shared`: shared by physical page at fork, and inherited across
    /// exec unless the attribute says otherwise.
    Shared,
    /// `ring`: a file-backed shared segment named by the fd argument
    /// (`segattach_fd`); the pages are the ring node's own.
    Ring,
    /// `gpu` / `gpu-blob-<ctx>-<slot>` / `v3d-bo-<slot>`: a `#G`
    /// host-mappable buffer's staging segment named by the fd argument
    /// (the same shared pages the GPU DMA-reads).
    Gpu,
    /// `vm`: the guest RAM segment behind `/dev/vm/<id>/mem`, named by the
    /// fd argument (the shared pages the hypervisor maps into the guest).
    Vm,
}

impl Class {
    /// The class a name names; any other name is no class.
    pub fn from_name(name: &[u8]) -> Option<Class> {
        match name {
            b"memory" => Some(Class::Memory),
            b"shared" => Some(Class::Shared),
            b"ring" => Some(Class::Ring),
            b"gpu" => Some(Class::Gpu),
            b"vm" => Some(Class::Vm),
            _ if name.starts_with(b"gpu-blob-") => Some(Class::Gpu),
            _ if name.starts_with(b"v3d-bo-") => Some(Class::Gpu),
            _ => None,
        }
    }
}

/// Shared segment identity:
/// the slot the segment object lives in, and the generation the slot had
/// when the segment was attached.  A slot is reused and its generation
/// rises each time, so a handle whose generation is not its slot's names a
/// segment that is gone — never another's pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedId {
    /// The slot in the architecture's table of shared segments.
    pub slot: u16,
    /// The slot's generation at the attach.
    pub generation: u32,
}

/// The arch-side operations a file-backed ring needs: create its segment,
/// check that a handle is still live, and release the fd's reference.
#[derive(Clone, Copy)]
pub struct RingHooks {
    /// A fresh shared segment for a ring node.
    pub create: fn() -> Result<SharedId, &'static str>,
    /// Whether the handle still names a live segment.
    pub alive: fn(SharedId) -> bool,
    /// Release one fd's reference.
    pub release: fn(SharedId),
}

static RING_HOOKS: Lock<Option<RingHooks>> = Lock::new("ring-hooks", None);
static RING_REFS: Lock<Vec<(SharedId, usize)>> = Lock::new("ring-refs", Vec::new());

/// Register the arch's ring-segment operations once.
pub fn set_ring_hooks(hooks: RingHooks) {
    let node = LockNode::new();
    let mut guard = RING_HOOKS.lock(&node);
    assert!(guard.is_none(), "attach: ring hooks registered twice");
    *guard = Some(hooks);
}

fn ring_hooks() -> Option<RingHooks> {
    let node = LockNode::new();
    *RING_HOOKS.lock(&node)
}

/// Whether the arch registered its ring-segment hooks (host tests do not).
pub fn ring_hooks_registered() -> bool {
    ring_hooks().is_some()
}

/// A fresh ring segment from the arch.
pub fn create_ring() -> Result<SharedId, &'static str> {
    let id = ring_hooks().ok_or("attach: ring hooks not registered").and_then(|hooks| (hooks.create)())?;
    let node = LockNode::new();
    let mut refs = RING_REFS.lock(&node);
    if let Some(slot) = refs.iter_mut().find(|(k, _)| *k == id) {
        slot.1 = 1;
    } else {
        refs.push((id, 1));
    }
    Ok(id)
}

/// Retain an additional fd/owner reference on an existing ring segment.
pub fn retain_ring(id: SharedId) {
    let node = LockNode::new();
    let mut refs = RING_REFS.lock(&node);
    if let Some(slot) = refs.iter_mut().find(|(k, _)| *k == id) {
        slot.1 = slot.1.saturating_add(1);
    } else {
        refs.push((id, 2));
    }
}

/// Whether a ring handle still names a live segment.
pub fn ring_alive(id: SharedId) -> bool {
    ring_hooks().is_some_and(|hooks| (hooks.alive)(id))
}

/// Release one fd's reference to a ring segment.
pub fn release_ring(id: SharedId) {
    {
        let node = LockNode::new();
        let mut refs = RING_REFS.lock(&node);
        if let Some(idx) = refs.iter().position(|(k, _)| *k == id) {
            if refs[idx].1 > 1 {
                refs[idx].1 -= 1;
                return;
            }
            refs.swap_remove(idx);
        }
    }
    // A live MappedRing consumer still reads these pages; the segment stays
    // until the consumer unmaps (a per-connection node's lifetime).
    if crate::ring::held(id) {
        return;
    }
    if let Some(hooks) = ring_hooks() {
        (hooks.release)(id);
    }
}

/// The arch's safe kernel view of a ring segment's words: allocate the page
/// on first use and read/write one little-endian u32.  The live consumer
/// never aliases user memory in `port`.
#[derive(Clone, Copy)]
pub struct RingKernelHooks {
    /// Read word `index` (4-byte units) of the ring.
    pub read: fn(SharedId, usize) -> Option<u32>,
    /// Write word `index` of the ring.
    pub write: fn(SharedId, usize, u32),
}

static RING_KERNEL_HOOKS: Lock<Option<RingKernelHooks>> = Lock::new("ring-kernel-hooks", None);

/// Register the arch's ring word accessors once.
pub fn set_ring_kernel_hooks(hooks: RingKernelHooks) {
    let node = LockNode::new();
    let mut guard = RING_KERNEL_HOOKS.lock(&node);
    assert!(guard.is_none(), "attach: ring kernel hooks registered twice");
    *guard = Some(hooks);
}

/// Read one ring word, or `None` while the handle is dead.
pub fn ring_read_word(id: SharedId, index: usize) -> Option<u32> {
    let hooks = {
        let node = LockNode::new();
        *RING_KERNEL_HOOKS.lock(&node)
    }?;
    (hooks.read)(id, index)
}

/// Write one ring word.
pub fn ring_write_word(id: SharedId, index: usize, value: u32) {
    let hooks = {
        let node = LockNode::new();
        *RING_KERNEL_HOOKS.lock(&node)
    };
    if let Some(hooks) = hooks {
        (hooks.write)(id, index, value);
    }
}

/// Copy `out.len()` bytes out of a ring segment at `offset` (the safe
/// kernel view the `vm` class's guest RAM uses).
pub fn ring_read_bytes(id: SharedId, offset: u64, out: &mut [u8]) -> Result<(), &'static str> {
    for (i, byte) in out.iter_mut().enumerate() {
        let at = offset.checked_add(i as u64).ok_or("attach: ring offset overflows")?;
        let index = usize::try_from(at / 4).map_err(|_| "attach: ring index overflows")?;
        let word = ring_read_word(id, index).ok_or("attach: ring segment is gone")?;
        *byte = (word >> (8 * (at % 4))) as u8;
    }
    Ok(())
}

/// Copy `data` into a ring segment at `offset`.
pub fn ring_write_bytes(id: SharedId, offset: u64, data: &[u8]) -> Result<(), &'static str> {
    for (i, &byte) in data.iter().enumerate() {
        let at = offset.checked_add(i as u64).ok_or("attach: ring offset overflows")?;
        let index = usize::try_from(at / 4).map_err(|_| "attach: ring index overflows")?;
        let mut word = ring_read_word(id, index).ok_or("attach: ring segment is gone")?;
        let shift = 8 * (at % 4);
        word = (word & !(0xFFu32 << shift)) | (u32::from(byte) << shift);
        ring_write_word(id, index, word);
    }
    Ok(())
}

/// Host-pin seam: install ring hooks in a test process.
#[doc(hidden)]
pub fn set_ring_hooks_for_test(hooks: RingHooks) {
    let node = LockNode::new();
    *RING_HOOKS.lock(&node) = Some(hooks);
}

/// One attached segment: its pages, its class and its attributes.  The
/// range is a plain pair so the record is `Copy` (`VirtRange` is not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachedSeg {
    /// The first byte's address, page-aligned.
    pub base: usize,
    /// One past the last byte's address, page-aligned.
    pub top: usize,
    /// The `shared` class: pages shared at fork by physical page.
    pub shared: bool,
    /// `SG_RONLY`: every page maps read-only.
    pub ronly: bool,
    /// `SG_CEXEC`: released at exec.
    pub cexec: bool,
    /// The shared segment this one is a handle on: `None` for a private
    /// segment, and for a shared one until the architecture's segattach
    /// takes a slot for it (the arithmetic here names no segment).
    pub segment: Option<SharedId>,
}

impl AttachedSeg {
    /// The segment's pages as a range (the kernel's paths use `base` and
    /// `top`; the tests compare ranges).
    #[cfg(test)]
    pub fn range(&self) -> VirtRange {
        VirtRange::with_end(self.base, self.top)
    }

    /// Whether `va` lies in the segment.
    pub fn contains(&self, va: usize) -> bool {
        self.base <= va && va < self.top
    }
}

/// Why segattach, segdetach or segfree refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachError {
    /// "bad arg in system call": a `va` at or above `ustop` or rounding
    /// to 0, a length that rounds to 0, a class not known, an address in
    /// no attached segment, a span that leaves its segment.
    BadArg,
    /// "segments overlap".
    Overlap,
    /// "virtual memory exhausted": sixteen segments attached, or no hole
    /// below `ustop` for this one.
    NoRoom,
}

impl AttachError {
    /// The errstr the syscall answers with.
    pub const fn message(self) -> &'static str {
        match self {
            AttachError::BadArg => "bad arg in system call",
            AttachError::Overlap => "segments overlap",
            AttachError::NoRoom => "virtual memory exhausted",
        }
    }
}

/// The `gpu-blob-<ctx>-<slot>` class's two decimal ids, when the name has
/// that exact shape (the r9-venus `MappedBlob` naming).
pub fn gpu_blob_class(name: &[u8]) -> Option<(u32, u32)> {
    let rest = name.strip_prefix(b"gpu-blob-")?;
    let dash = rest.iter().position(|&b| b == b'-')?;
    let ctx = core::str::from_utf8(&rest[..dash]).ok()?.parse().ok()?;
    let slot = core::str::from_utf8(&rest[dash + 1..]).ok()?.parse().ok()?;
    Some((ctx, slot))
}

/// Parse a native V3D BO segment class name: `v3d-bo-<slot>`.
pub fn v3d_bo_slot(name: &[u8]) -> Option<u32> {
    let rest = name.strip_prefix(b"v3d-bo-")?;
    let rest = rest.strip_suffix(&[0]).unwrap_or(rest);
    core::str::from_utf8(rest).ok()?.parse().ok()
}

/// Round an address down to its page.
pub fn round_down_page(va: usize) -> usize {
    va & !(PAGE_SIZE_4K - 1)
}

/// Round an address up to a page (an overflow is refused by the caller's
/// checked arithmetic, so this one saturates rather than wraps).
pub fn round_up_page(va: usize) -> usize {
    va.saturating_add(PAGE_SIZE_4K - 1) & !(PAGE_SIZE_4K - 1)
}

fn checked_round_up_page(va: usize) -> Option<usize> {
    va.checked_add(PAGE_SIZE_4K - 1).map(|v| v & !(PAGE_SIZE_4K - 1))
}

/// Whether `[start, end)` meets the range at all.
pub fn overlaps(range: &VirtRange, start: usize, end: usize) -> bool {
    start < range.0.end && range.0.start < end
}

/// The hole `segattach` takes for `va == 0` (the donor's walk: from the
/// stack segment's base down, below every segment the candidate would
/// meet), for a length already rounded up.  The lowest base among the
/// segments a candidate meets is the next top, so the walk only ever
/// goes down and ends.
pub fn find_hole(
    images: &[VirtRange],
    attached: &[AttachedSeg],
    len: usize,
    ustop: usize,
) -> Result<usize, AttachError> {
    if len == 0 {
        return Err(AttachError::BadArg);
    }
    let mut top = ustop;
    loop {
        let Some(base) = top.checked_sub(len).filter(|base| *base != 0) else {
            return Err(AttachError::NoRoom);
        };
        let mut next = None;
        let mut consider = |start: usize, end: usize| {
            if start < top && base < end && next.is_none_or(|low: usize| start < low) {
                next = Some(start);
            }
        };
        for range in images {
            consider(range.0.start, range.0.end);
        }
        for seg in attached {
            consider(seg.base, seg.top);
        }
        match next {
            Some(low) => top = low,
            None => return Ok(base),
        }
    }
}

/// What `segattach(attr, class, va, len)` attaches: the range, the class
/// and the attributes, or why it refused.  `images` are the process's
/// other segments (the image's pages, the heap's, the stack window's and
/// the Tos's) and `attached` its attached ones; `ustop` the ceiling a
/// non-zero `va` must stay under.
pub fn attach(
    images: &[VirtRange],
    attached: &[AttachedSeg],
    class: Class,
    attr: u64,
    va: usize,
    len: usize,
    ustop: usize,
) -> Result<AttachedSeg, AttachError> {
    if va != 0 && va >= ustop {
        return Err(AttachError::BadArg);
    }
    // The page's rounding: va down to its page, va + len up to the next
    // one — so the span the caller asked for lies whole inside.  (A
    // rounded length added to the rounded base falls short of va + len
    // whenever va is unaligned: the first test run caught it.)
    let Some(end) = va.checked_add(len).and_then(checked_round_up_page) else {
        return Err(AttachError::BadArg);
    };
    let len = end - round_down_page(va);
    if len == 0 {
        return Err(AttachError::BadArg);
    }
    if attached.len() >= MAX_ATTACHED {
        return Err(AttachError::NoRoom);
    }
    let base = if va == 0 {
        find_hole(images, attached, len, ustop)?
    } else {
        let base = round_down_page(va);
        if base == 0 {
            return Err(AttachError::BadArg);
        }
        base
    };
    let top = base + len;
    let meets = |start: usize, end: usize| start < top && base < end;
    if images.iter().any(|r| meets(r.0.start, r.0.end))
        || attached.iter().any(|seg| meets(seg.base, seg.top))
    {
        return Err(AttachError::Overlap);
    }
    if va != 0 && top > ustop {
        return Err(AttachError::BadArg);
    }
    Ok(AttachedSeg {
        base,
        top,
        shared: matches!(class, Class::Shared | Class::Ring | Class::Gpu | Class::Vm),
        ronly: attr & SG_RONLY != 0,
        cexec: attr & SG_CEXEC != 0,
        segment: None,
    })
}

/// Exec's division of the list: the segments that survive the new image
/// (no `SG_CEXEC`, meeting none of its ranges) and those released with
/// everything else.
pub fn partition_for_exec(
    attached: &[AttachedSeg],
    image: &[VirtRange],
) -> (Vec<AttachedSeg>, Vec<AttachedSeg>) {
    let mut kept = Vec::new();
    let mut released = Vec::new();
    for seg in attached {
        let meets_image = image.iter().any(|r| overlaps(r, seg.base, seg.top));
        if seg.cexec || meets_image {
            released.push(*seg);
        } else {
            kept.push(*seg);
        }
    }
    (kept, released)
}

/// The page-aligned span `segfree(va, len)` releases inside the segment
/// `[base, top)` the first byte lies in, or why it refused: the span
/// must lie in that segment.
pub fn span_within(
    base: usize,
    top: usize,
    va: usize,
    len: usize,
) -> Result<VirtRange, AttachError> {
    let from = round_down_page(va);
    let Some(to) = va.checked_add(len).and_then(checked_round_up_page) else {
        return Err(AttachError::BadArg);
    };
    if from < base || to > top {
        return Err(AttachError::BadArg);
    }
    Ok(VirtRange::with_end(from, to))
}

/// Whether a break grown to `addr` would run into an attached segment:
/// the range `[old_end, addr)` meets one.
pub fn break_meets_segment(attached: &[AttachedSeg], old_end: usize, addr: usize) -> bool {
    attached.iter().any(|seg| old_end < seg.top && seg.base < addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USTOP: usize = 0x7fff_efff_f000;
    const K: usize = PAGE_SIZE_4K;

    /// What install_image takes as taken, in an a.out's shape: text at
    /// 2 MiB, data at 4 MiB, bss beyond it, the stack window, the Tos.
    fn image() -> Vec<VirtRange> {
        vec![
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_2000),
            VirtRange::with_end(0x40_2000, 0x40_3000),
            VirtRange::with_end(USTOP, USTOP + 16 * 1024 * 1024),
            VirtRange::with_end(USTOP + 16 * 1024 * 1024 - 2 * K, USTOP + 16 * 1024 * 1024 - K),
        ]
    }

    fn seg(range: VirtRange, shared: bool, ronly: bool, cexec: bool) -> AttachedSeg {
        AttachedSeg { base: range.0.start, top: range.0.end, shared, ronly, cexec, segment: None }
    }

    #[test]
    fn the_classes_are_the_donors_two_names() {
        assert_eq!(Class::from_name(b"memory"), Some(Class::Memory));
        assert_eq!(Class::from_name(b"shared"), Some(Class::Shared));
        assert_eq!(Class::from_name(b"lock"), None, "the lock class is machine-specific");
        assert_eq!(Class::from_name(b""), None);
        assert_eq!(Class::from_name(b"Memory"), None);
    }

    #[test]
    fn the_ring_class_is_a_shared_file_backed_segment() {
        assert_eq!(Class::from_name(b"ring"), Some(Class::Ring));
        let segment = attach(&[], &[], Class::Ring, 0, 0, K, USTOP).expect("ring attach");
        assert!(segment.shared, "a ring maps shared pages");
        assert_eq!(segment.segment, None, "the fd path fills the segment handle");
    }

    #[test]
    fn the_gpu_class_is_a_shared_blob_segment() {
        assert_eq!(Class::from_name(b"gpu"), Some(Class::Gpu));
        assert_eq!(Class::from_name(b"gpu-blob-7-3"), Some(Class::Gpu));
        assert_eq!(Class::from_name(b"gpu-blob"), None, "the r9-venus shape has ctx and slot");
        let segment = attach(&[], &[], Class::Gpu, 0, 0, K, USTOP).expect("gpu attach");
        assert!(segment.shared, "a blob's staging pages are shared with the device");
        assert_eq!(segment.segment, None, "the blob fd fills the segment handle");
        assert_eq!(gpu_blob_class(b"gpu-blob-7-3"), Some((7, 3)));
        assert_eq!(gpu_blob_class(b"gpu-blob-1-0"), Some((1, 0)));
        assert_eq!(gpu_blob_class(b"gpu-blob-4294967295-1"), Some((u32::MAX, 1)));
        assert_eq!(gpu_blob_class(b"gpu-blob-7"), None, "a slot is required");
        assert_eq!(gpu_blob_class(b"gpu-blob--3"), None);
        assert_eq!(gpu_blob_class(b"gpu-blob-7-3-1"), None);
        assert_eq!(gpu_blob_class(b"gpu-blob-4294967296-1"), None, "past a u32");
        assert_eq!(gpu_blob_class(b"gpu"), None);
    }

    #[test]
    fn the_vm_class_is_a_shared_guest_ram_segment() {
        assert_eq!(Class::from_name(b"vm"), Some(Class::Vm));
        assert_eq!(Class::from_name(b"vm-1"), None, "the mem fd names the VM");
        let segment = attach(&[], &[], Class::Vm, 0, 0, K, USTOP).expect("vm attach");
        assert!(segment.shared, "guest RAM is shared with the hypervisor");
        assert_eq!(segment.segment, None, "the mem fd fills the segment handle");
    }

    /// va and len are rounded as the page says — va down, va + len up —
    /// and the two attributes are the ones kept; the class is by name.
    #[test]
    fn attach_rounds_the_range_and_keeps_the_two_attributes() {
        let ro =
            attach(&image(), &[], Class::Memory, SG_RONLY, 0x1000_0123, 2 * K + 1, USTOP).unwrap();
        assert_eq!(
            ro.range(),
            VirtRange::with_end(0x1000_0000, 0x1000_3000),
            "va down, va+len up: 0x1000_0123 + 0x2001"
        );
        assert!(ro.ronly && !ro.shared && !ro.cexec);
        // An unaligned va with a page's length reaches into its third page.
        let s = attach(&image(), &[], Class::Memory, 0, 0x1000_1800, K, USTOP).unwrap();
        assert_eq!(
            s.range(),
            VirtRange::with_end(0x1000_1000, 0x1000_3000),
            "va + len rounded up, not the length"
        );
        // An aligned va and length are unchanged.
        let s = attach(&image(), &[], Class::Memory, 0, 0x1000_2000, 2 * K, USTOP).unwrap();
        assert_eq!(s.range(), VirtRange::with_end(0x1000_2000, 0x1000_4000));
        let s =
            attach(&image(), &[], Class::Shared, SG_CEXEC | 0o7 | 0o2000, 0x2000_0000, K, USTOP)
                .unwrap();
        assert!(
            s.shared && s.cexec && !s.ronly,
            "the class bits (0o7) and unknown attribute bits come to nothing"
        );
        assert_eq!(s.range(), VirtRange::with_end(0x2000_0000, 0x2000_1000));
    }

    #[test]
    fn attach_refuses_what_the_page_refuses() {
        let images = image();
        // va at or above ustop.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, USTOP, K, USTOP),
            Err(AttachError::BadArg)
        );
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, usize::MAX, K, USTOP),
            Err(AttachError::BadArg)
        );
        // A non-zero va that rounds to 0.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, 0xfff, K, USTOP),
            Err(AttachError::BadArg)
        );
        // And one just past that boundary stands.
        assert!(attach(&images, &[], Class::Memory, 0, 0x1000, K, USTOP).is_ok());
        // A length that rounds to 0.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, 0x10_0000, 0, USTOP),
            Err(AttachError::BadArg)
        );
        // An overlap with the image's text, with its bss, with the stack
        // window — and with an attached segment.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, 0x20_0800, K, USTOP),
            Err(AttachError::Overlap)
        );
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, 0x40_2800, 2 * K, USTOP),
            Err(AttachError::Overlap)
        );
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, USTOP + K, K, USTOP - K),
            Err(AttachError::BadArg),
            "…and above ustop before that"
        );
        // A range that would wrap.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, USTOP - K, usize::MAX, USTOP),
            Err(AttachError::BadArg)
        );
    }

    /// The ceiling applies to a non-zero va only: a hole is searched for
    /// below ustop, so an attached segment can never sit in the stack
    /// window — unless the caller names an address there, which the
    /// ceiling refuses.
    #[test]
    fn a_non_zero_va_stays_below_ustop() {
        let images = image();
        // Just under ustop is fine.
        assert!(attach(&images, &[], Class::Memory, 0, USTOP - K, K, USTOP).is_ok());
        // Crossing ustop into the stack window: overlap with the stack.
        assert_eq!(
            attach(&images, &[], Class::Memory, 0, USTOP - K, 2 * K, USTOP),
            Err(AttachError::Overlap)
        );
    }

    /// va == 0 takes the first hole below ustop from the top down: the
    /// first segment ends at ustop, the next below it, and a third that
    /// would not fit between two others lands below the lower one.
    #[test]
    fn a_zero_va_takes_the_first_hole_below_ustop() {
        let images = image();
        let a = attach(&images, &[], Class::Memory, 0, 0, 4 * K, USTOP).unwrap();
        assert_eq!(a.range(), VirtRange::with_end(USTOP - 4 * K, USTOP));
        let b = attach(&images, &[a], Class::Memory, 0, 0, 2 * K, USTOP).unwrap();
        assert_eq!(
            b.range(),
            VirtRange::with_end(USTOP - 6 * K, USTOP - 4 * K),
            "directly below the first"
        );
        // A gap too small for the next one: it goes below.
        let c = attach(&images, &[a, b], Class::Shared, 0, 0x1000_0000, 3 * K, USTOP).unwrap();
        assert_eq!(
            c.range(),
            VirtRange::with_end(0x1000_0000, 0x1000_3000),
            "not below ustop: named"
        );
        let d = attach(&images, &[a, c], Class::Memory, 0, 0, 4 * K, USTOP).unwrap();
        assert_eq!(
            d.range(),
            VirtRange::with_end(USTOP - 8 * K, USTOP - 4 * K),
            "a and c leave it a hole of 4 pages"
        );
        // A hole search that runs out of room below the image.
        let big = attach(&images, &[], Class::Memory, 0, 0, USTOP - 0x30_0000, USTOP);
        assert_eq!(
            big,
            Err(AttachError::NoRoom),
            "it cannot fit above the image without meeting it"
        );
        // And exactly the room above the image's top fits.
        let top = image().iter().map(|r| r.0.end).filter(|end| *end < USTOP).max().unwrap();
        let fit = attach(&images, &[], Class::Memory, 0, 0, USTOP - top, USTOP).unwrap();
        assert_eq!(fit.range(), VirtRange::with_end(top, USTOP));
    }

    /// Sixteen attached segments, no more.
    #[test]
    fn sixteen_segments_at_most() {
        let images = image();
        let mut attached = Vec::new();
        for _ in 0..MAX_ATTACHED {
            attached.push(attach(&images, &attached, Class::Memory, 0, 0, K, USTOP).unwrap());
        }
        assert_eq!(
            attach(&images, &attached, Class::Memory, 0, 0, K, USTOP),
            Err(AttachError::NoRoom)
        );
        // Even where a named address would fit.
        assert_eq!(
            attach(&images, &attached, Class::Memory, 0, 0x8000_0000, K, USTOP),
            Err(AttachError::NoRoom)
        );
    }

    /// Exec releases a `SG_CEXEC` segment and one meeting the new image,
    /// and keeps the rest.
    #[test]
    fn exec_divides_the_list() {
        let images = image();
        let keep = seg(VirtRange::with_end(0x1000_0000, 0x1001_0000), true, false, false);
        let cexec = seg(VirtRange::with_end(0x2000_0000, 0x2001_0000), false, false, true);
        let meets = seg(VirtRange::with_end(0x40_1800, 0x40_2800), false, true, false);
        let (kept, released) = partition_for_exec(&[keep, cexec, meets], &images);
        assert_eq!(kept, vec![keep]);
        assert_eq!(released, vec![cexec, meets], "released in list order");
        // A range ending exactly at the image's text start does not meet it.
        let beside = seg(VirtRange::with_end(0x1f_f000, 0x20_0000), false, false, false);
        assert_eq!(partition_for_exec(&[beside], &images).0, vec![beside]);
    }

    /// segfree's span is the page-rounded part of the segment the
    /// arguments name, and nothing outside it.
    #[test]
    fn segfree_names_a_span_inside_the_segment() {
        let s = seg(VirtRange::with_end(0x1000_0000, 0x1000_8000), false, false, false);
        let within = |va, len| span_within(s.base, s.top, va, len);
        assert_eq!(
            within(0x1000_0123, 2 * K + 1),
            Ok(VirtRange::with_end(0x1000_0000, 0x1000_3000))
        );
        assert_eq!(within(0x1000_0000, 0x8000), Ok(s.range()), "the whole segment");
        assert_eq!(within(0x1000_7000, 2 * K), Err(AttachError::BadArg), "past the top");
        assert_eq!(within(0x0fff_f000, K), Err(AttachError::BadArg), "below the base");
        assert_eq!(
            within(0x1000_1000, usize::MAX),
            Err(AttachError::BadArg),
            "a length that wraps"
        );
        // Zero length rounds to nothing: an empty span inside the segment.
        assert_eq!(
            within(0x1000_2123, 0),
            Ok(VirtRange::with_end(0x1000_2000, 0x1000_3000)),
            "va+len rounds up"
        );
    }

    /// The break cannot grow into an attached segment.
    #[test]
    fn the_break_stops_at_an_attached_segment() {
        let s = seg(VirtRange::with_end(0x5000_0000, 0x5001_0000), false, false, false);
        assert!(!break_meets_segment(&[s], 0x40_3000, 0x5000_0000), "ending at its base is fine");
        assert!(break_meets_segment(&[s], 0x40_3000, 0x5000_0001));
        assert!(
            !break_meets_segment(&[s], 0x5001_0000, 0x6000_0000),
            "starting at its top is fine"
        );
        assert!(break_meets_segment(&[s], 0x5000_8000, 0x5000_9000), "inside it");
    }

    /// The error strings are the donor's.
    #[test]
    fn the_errors_are_the_donors() {
        assert_eq!(AttachError::BadArg.message(), "bad arg in system call");
        assert_eq!(AttachError::Overlap.message(), "segments overlap");
        assert_eq!(AttachError::NoRoom.message(), "virtual memory exhausted");
    }

    #[test]
    fn audit_t2a_page_round_up_overflow_and_ustop_overrun_are_refused() {
        let near_max_base = usize::MAX & !(K - 1); // 0xffff_ffff_ffff_f000 on 64-bit
        let two_below = near_max_base - K; // 0xffff_ffff_ffff_e000

        // 1. `va + len == usize::MAX` cannot round up to a page boundary without
        //    overflowing `usize`; previously `round_up_page` truncated DOWN to
        //    `near_max_base`, returning a 1-page segment for a 2-page request!
        assert_eq!(
            attach(&[], &[], Class::Memory, 0, two_below, 2 * K - 1, usize::MAX),
            Err(AttachError::BadArg),
            "end > usize::MAX - (PAGE_SIZE_4K - 1) must be BadArg, never truncated"
        );

        // 2. Same truncation bug in `span_within`: `va + len == usize::MAX` lies
        //    past `top = near_max_base` and must return `BadArg`.
        assert_eq!(
            span_within(two_below - K, near_max_base, two_below, 2 * K - 1),
            Err(AttachError::BadArg),
            "span_within must refuse end > top instead of rounding end down to top"
        );

        // 3. Non-zero `va` below `ustop` whose rounded `top` exceeds `ustop`
        //    must be refused even when `images` has no stack range above `ustop`.
        assert_eq!(
            attach(&[], &[], Class::Memory, 0, USTOP - K, 2 * K, USTOP),
            Err(AttachError::BadArg),
            "segment extending past ustop must be refused"
        );
    }
}
