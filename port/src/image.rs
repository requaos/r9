//! A process image's loadable segments: the one shape every consumer asks
//! about a page (plan 09-18) — what backs it, where its file bytes are,
//! where they end, and what the process may do there.  An a.out header
//! fills the table with two segments and an ELF64's program headers with
//! as many as it loads.  Nothing here names a page table or a `SegKind`:
//! each architecture maps [`ImageKind`] to its own.
//!
//! A page is one thing.  Two segments may touch the same page, and the
//! page then takes the permission of the one on it that starts highest —
//! the later load, where the image runs on through the addresses — and
//! holds both segments' bytes, so the earlier one's file bytes must run
//! up to the later one's start and on through the image where the
//! addresses do.  What cannot be one frame is refused here, never mapped
//! wrong.
//!
//! The heap is no segment: it is the one range a break moves, and the
//! builders hand it to [`Image::classify`] beside the table.  An a.out's
//! bss is the heap, as it always was; an ELF's writable loads keep their
//! zero tails as segments of their own, and its heap begins after the
//! whole image ([`Image::heap_floor`]).

use crate::Result;
use crate::attach::{round_down_page, round_up_page};
use crate::mem::{PAGE_SIZE_4K, VirtRange};
use crate::pagecache::{PageKey, PageKind};
use alloc::vec::Vec;

/// The most loadable segments one image holds; more is refused at exec.
pub const MAX_IMAGE_SEGS: usize = 16;

/// The first address that does not fit a page's own cache key: the key
/// holds 32 bits of page number ([`Image::cache_key`]).
pub const PRIVATE_KEY_LIMIT: usize = 1 << 44;

/// One loadable segment, as the image's header states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSeg {
    /// Its first byte in the process's address space.
    pub va: usize,
    /// The bytes it occupies there; what the image holds no byte for
    /// reads as zeros.
    pub mem_len: usize,
    /// Its first byte in the image.
    pub file_off: usize,
    /// The bytes the image holds for it (`file_len <= mem_len`).
    pub file_len: usize,
    /// The process may execute its bytes.
    pub exec: bool,
    /// The process may write it — never together with `exec`.
    pub write: bool,
}

impl ImageSeg {
    /// Where the segment ends in the process's address space.
    pub fn end(&self) -> usize {
        self.va.saturating_add(self.mem_len)
    }

    /// Where its file bytes end there: the rest of the segment reads as
    /// zeros.
    pub fn file_end(&self) -> usize {
        self.va.saturating_add(self.file_len)
    }

    /// Whether the segment holds a byte of the page at `page` (a page's
    /// address).
    pub fn in_page(&self, page: usize) -> bool {
        self.va.saturating_sub(page) < PAGE_SIZE_4K && page < self.end()
    }

    /// Whether it holds a FILE byte of that page.
    pub fn file_in_page(&self, page: usize) -> bool {
        self.file_len > 0 && self.va.saturating_sub(page) < PAGE_SIZE_4K && page < self.file_end()
    }
}

/// What backs a page of the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    /// File bytes the process may execute, and nobody may write.
    Exec,
    /// File bytes — or a zero tail — nobody may write or execute.
    Rodata,
    /// A page of a writable segment holding at least one file byte.
    Data,
    /// A page of a writable segment holding no file byte: zeros.
    Bss,
}

impl ImageKind {
    /// Whether the process may execute bytes of this page.
    pub fn executable(self) -> bool {
        matches!(self, ImageKind::Exec)
    }

    /// Whether the process may write this page.
    pub fn writable(self) -> bool {
        matches!(self, ImageKind::Data | ImageKind::Bss)
    }

    /// Whether the page holds file bytes (the classes a fault reads from
    /// the image).
    pub fn file_backed(self) -> bool {
        matches!(self, ImageKind::Exec | ImageKind::Rodata | ImageKind::Data)
    }
}

/// What one page reads from the image: `len` bytes at `file_off`, into
/// the page at `into`; the rest of the page is zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRead {
    pub into: usize,
    pub file_off: u64,
    pub len: usize,
}

impl PageRead {
    /// Nothing: the page is zeros.
    pub const ZERO: PageRead = PageRead { into: 0, file_off: 0, len: 0 };

    /// The page's own page in the image when it is one whole page of it
    /// from its first byte — the page cache's key for a page processes
    /// share.  A page that begins in zeros, holds nothing, or reads from
    /// between two pages of the image (a.out's data) is no page of the
    /// image and answers `None`.
    pub fn file_page(&self) -> Option<u32> {
        if self.into == 0 && self.len > 0 && self.file_off.is_multiple_of(PAGE_SIZE_4K as u64) {
            u32::try_from(self.file_off / PAGE_SIZE_4K as u64).ok()
        } else {
            None
        }
    }
}

/// What one page of the image is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageInfo {
    pub kind: ImageKind,
    pub read: PageRead,
}

/// The loadable segments of one image, in the order its header lists
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    segs: [ImageSeg; MAX_IMAGE_SEGS],
    nsegs: usize,
    entry: usize,
}

impl Image {
    /// The empty table: no segment, no entry.  A process has one before
    /// its first exec and never after.
    pub const fn empty() -> Self {
        Self { segs: [EMPTY_SEG; MAX_IMAGE_SEGS], nsegs: 0, entry: 0 }
    }

    /// A validated table: every segment lies under `limit` with its file
    /// bytes inside the image (`file_len` is the image's own length), no
    /// segment is both writable and executable, no two overlap, a page
    /// two share carries one run of the image's bytes, no two read-only
    /// segments map one page of the image at two addresses, and the entry
    /// lies in an executable one.
    pub fn new(segs: &[ImageSeg], entry: usize, file_len: u64, limit: usize) -> Result<Self> {
        if segs.is_empty() {
            return Err("exec: image has no segments");
        }
        if segs.len() > MAX_IMAGE_SEGS {
            return Err("exec: too many loadable segments");
        }
        for seg in segs {
            if seg.mem_len == 0 {
                return Err("exec: empty segment");
            }
            if seg.file_len > seg.mem_len {
                return Err("exec: segment holds more file bytes than it has room for");
            }
            if seg.exec && seg.write {
                return Err("exec: segment is writable and executable");
            }
            if seg
                .va
                .checked_add(seg.mem_len)
                .is_none_or(|end| end > limit || end > round_down_page(usize::MAX))
            {
                return Err("exec: image exceeds USTOP");
            }
            let file_end = (seg.file_off as u64).checked_add(seg.file_len as u64);
            if file_end.is_none_or(|file_end| file_len < file_end) {
                return Err("exec: truncated binary");
            }
            // A page processes share is keyed by its page in the image,
            // which is a whole page only where file offset and address
            // agree modulo the page (Linux's `elf_map` refuses the same,
            // for every segment).  A writable page keeps the process's
            // own key, so a.out's unaligned data needs no such agreement.
            if !seg.write && (seg.file_off ^ seg.va) & (PAGE_SIZE_4K - 1) != 0 {
                return Err("exec: a read-only segment's file offset and address disagree");
            }
        }
        for (i, a) in segs.iter().enumerate() {
            for b in &segs[i + 1..] {
                check_pair(a, b)?;
            }
        }
        if !segs.iter().any(|seg| seg.exec && seg.va <= entry && entry < seg.end()) {
            return Err("exec: entry outside an executable segment");
        }
        for seg in segs {
            // A page keyed by its address must fit the key's 32 bits of
            // page number: every writable segment's, and the first page of
            // a read-only segment that does not start on a page boundary.
            if (seg.write || seg.va & (PAGE_SIZE_4K - 1) != 0) && seg.end() > PRIVATE_KEY_LIMIT {
                return Err("exec: a private page above 16 TiB overflows its cache key");
            }
            // Likewise a shared read-only file page is keyed by its 32-bit
            // file page index, so file bytes above 16 TiB cannot be keyed
            // without aliasing.
            if !seg.write
                && seg.file_len > 0
                && seg.file_off.saturating_add(seg.file_len) > PRIVATE_KEY_LIMIT
            {
                return Err("exec: a shared page above 16 TiB overflows its cache key");
            }
        }
        let mut table = [EMPTY_SEG; MAX_IMAGE_SEGS];
        table[..segs.len()].copy_from_slice(segs);
        Ok(Self { segs: table, nsegs: segs.len(), entry })
    }

    /// The page cache's key for the page at `va`, or `None` for a page it
    /// never holds: zeros, or nobody's.  A read-only page that is one
    /// whole page of the image is every process's alike, and processes
    /// share its frame by that page of the image.  Every other page is the
    /// process's own, under a key salted with its pid and its exec
    /// generation — a writable page whatever it reads, and a read-only one
    /// that is no whole page of the image — so no two processes, and no
    /// two execs of one, alias each other's frames.
    pub fn cache_key(&self, image_id: u32, pid: u64, exec_gen: u32, va: usize) -> Option<PageKey> {
        let info = self.page(va)?;
        if info.read.len == 0 {
            return None;
        }
        match info.kind {
            ImageKind::Exec | ImageKind::Rodata => Some(match info.read.file_page() {
                Some(page) => PageKey::new(image_id, page),
                None => private_key(image_id, pid, exec_gen, va),
            }),
            ImageKind::Data => Some(private_key(image_id, pid, exec_gen, va)),
            ImageKind::Bss => None,
        }
    }

    /// The class the page cache holds the page at `va` under, or `None`
    /// for a page it never holds ([`Image::cache_key`] says which).
    pub fn cache_class(&self, va: usize) -> Option<PageKind> {
        let info = self.page(va)?;
        if info.read.len == 0 {
            return None;
        }
        match info.kind {
            ImageKind::Exec | ImageKind::Rodata => Some(PageKind::SharedText),
            ImageKind::Data => Some(PageKind::UntouchedData),
            ImageKind::Bss => None,
        }
    }

    /// The segments, in the header's order.
    pub fn segs(&self) -> &[ImageSeg] {
        &self.segs[..self.nsegs]
    }

    /// The first instruction's address.
    pub fn entry(&self) -> usize {
        self.entry
    }

    /// The segments with a byte in the page at `page_va`, in the header's
    /// order.
    fn touching(&self, page_va: usize) -> impl Iterator<Item = &ImageSeg> {
        let page = round_down_page(page_va);
        self.segs().iter().filter(move |seg| seg.in_page(page))
    }

    /// The page at `page_va` (any address in it): its kind, and what it
    /// reads.  `None` when no segment's byte lies in the page.
    pub fn page(&self, page_va: usize) -> Option<PageInfo> {
        let page = round_down_page(page_va);
        // The page takes the permission of the segment on it that starts
        // highest, whatever order the table lists them in.
        let owner = self.touching(page).max_by_key(|seg| seg.va)?;
        let mut from = 0;
        let mut to = 0;
        let mut off = 0;
        for seg in self.touching(page) {
            if !seg.file_in_page(page) {
                continue;
            }
            let seg_from = page.max(seg.va);
            let seg_to = page.saturating_add(PAGE_SIZE_4K).min(seg.file_end());
            if to == 0 || seg_from < from {
                from = seg_from;
                off = (seg.file_off + (seg_from - seg.va)) as u64;
            }
            to = to.max(seg_to);
        }
        // Whether the page holds file bytes is every segment's on it.
        let kind = match (owner.exec, owner.write) {
            (true, _) => ImageKind::Exec,
            (false, true) if to > 0 => ImageKind::Data,
            (false, true) => ImageKind::Bss,
            (false, false) => ImageKind::Rodata,
        };
        let read = if to > 0 {
            PageRead { into: from - page, file_off: off, len: to - from }
        } else {
            PageRead::ZERO
        };
        Some(PageInfo { kind, read })
    }

    /// What backs the byte at `va`, with the heap beside the table, or
    /// `None` when it is nobody's.  A byte belongs to a read-only segment
    /// by its page (a segment's last page is whole, as text's always
    /// was), to a writable one or to the heap by its byte (a break may
    /// cut them) — and the answer is its PAGE's kind: the page that holds
    /// the end of a segment's file bytes and the zeros after them is a
    /// file page whole, whichever of its bytes faulted first.
    pub fn classify(&self, va: usize, heap: &VirtRange) -> Option<ImageKind> {
        let member = |seg: &ImageSeg| !seg.write || (seg.va <= va && va < seg.end());
        if self.touching(va).any(member) || heap.0.contains(&va) {
            self.page(va).map(|info| info.kind).or(Some(ImageKind::Bss))
        } else {
            None
        }
    }

    /// Whether `va` is a byte of a page the process may execute.
    pub fn is_exec(&self, va: usize) -> bool {
        self.classify(va, &VirtRange::with_end(0, 0)) == Some(ImageKind::Exec)
    }

    /// How far the process's memory runs on from the byte at `va`, or
    /// `None` when the byte is nobody's: a read-only segment to the end
    /// of its last page (its bytes are the page's, as [`classify`](Self::classify)
    /// reads them), a writable one to its own end — what follows in its
    /// last page is nobody's until the heap or another segment says
    /// otherwise.  A page two segments touch runs on to the further one's
    /// end.
    pub fn reach(&self, va: usize) -> Option<usize> {
        let mut far = None;
        for seg in self.touching(va) {
            let end = if seg.write {
                if seg.va <= va && va < seg.end() {
                    seg.end()
                } else {
                    continue;
                }
            } else {
                round_up_page(seg.end())
            };
            far = Some(far.map_or(end, |far: usize| far.max(end)));
        }
        far
    }

    /// The zero pages of the writable segment holding the byte at `va`,
    /// where a `segfree` may free: from after its file bytes' last page
    /// (or from its first page when it reads nothing) to the end of its
    /// last.  `None` for a byte of a read-only segment, one past a
    /// writable segment's end, one in its file bytes or in the page
    /// holding their end — and for a writable segment with no zero page.
    pub fn zero_span(&self, va: usize) -> Option<(usize, usize)> {
        let seg = self.segs().iter().find(|seg| seg.write && seg.va <= va && va < seg.end())?;
        let from =
            if seg.file_len == 0 { round_down_page(seg.va) } else { round_up_page(seg.file_end()) };
        let to = round_up_page(seg.end());
        (va >= from && from < to).then_some((from, to))
    }

    /// The lowest address any segment reaches.
    pub fn lowest_va(&self) -> usize {
        self.segs().iter().map(|seg| seg.va).min().unwrap_or(0)
    }

    /// The highest address any segment reaches.
    pub fn highest_end(&self) -> usize {
        self.segs().iter().map(ImageSeg::end).max().unwrap_or(0)
    }

    /// Where an ELF's heap begins: the page after the whole image,
    /// whichever segment reaches highest — no load lies at or above it,
    /// and a break has no segment of the image to stop at.  (An a.out's
    /// heap is its bss range, which the builder of its table hands to the
    /// table beside it; a break may cut that, so it is no segment.)
    pub fn heap_floor(&self) -> usize {
        round_up_page(self.highest_end())
    }

    /// The image's pages — every segment's, page-rounded, in the table's
    /// order.
    pub fn page_ranges(&self) -> impl Iterator<Item = VirtRange> + '_ {
        self.segs()
            .iter()
            .map(|seg| VirtRange::with_end(round_down_page(seg.va), round_up_page(seg.end())))
    }

    /// What a new exec's overlap test and `segattach`'s hole search take
    /// as taken: the image's pages, and beside them the heap, the stack
    /// window and the Tos.
    pub fn taken_ranges(
        &self,
        heap: &VirtRange,
        stack: &VirtRange,
        tos: &VirtRange,
    ) -> Vec<VirtRange> {
        self.page_ranges().chain([heap.clone(), stack.clone(), tos.clone()]).collect()
    }

    /// The page ranges a fork's RFMEM sweep and its swapped-page move
    /// walk: each writable segment's pages and the heap's, in address
    /// order, whatever the table's order and wherever the heap lies.  No
    /// page is walked twice: what an earlier range already walked of a
    /// later one is not walked again.
    pub fn private_page_ranges<'a>(&'a self, heap: &'a VirtRange) -> PrivatePages<'a> {
        PrivatePages { image: self, heap, taken: [false; MAX_IMAGE_SEGS], cursor: 0, tail: false }
    }
}

const EMPTY_SEG: ImageSeg =
    ImageSeg { va: 0, mem_len: 0, file_off: 0, file_len: 0, exec: false, write: false };

/// The key of a page that is one process's own ([`Image::cache_key`]).
fn private_key(image_id: u32, pid: u64, exec_gen: u32, va: usize) -> PageKey {
    let salt = (pid as u32).rotate_left(7) ^ exec_gen.wrapping_mul(0x9E37_79B1);
    PageKey::new(image_id ^ salt, (va >> 12) as u32)
}

/// The image byte that would sit at address 0 under a segment's mapping
/// (signed: a file offset may sit below an address).  Two segments whose
/// distances are equal run on through the image where they run through
/// the address space.
fn skew(seg: &ImageSeg) -> i128 {
    seg.file_off as i128 - seg.va as i128
}

/// Two segments never overlap, and a page they both touch holds one run
/// of the image: where the lower one's file bytes reach into that page
/// and the higher one brings its own, the lower's end where the higher
/// begins and the image runs on between them.  Read-only segments that
/// touch no page together map no one page of the image twice — a page
/// processes share is known by its page in the image, so two addresses
/// for one would make two contents of one key.  A writable page keeps the
/// process's own key and its segment's file pages are no business of any
/// other's — an a.out's unaligned data shares a file page with its text's
/// end.
fn check_pair(a: &ImageSeg, b: &ImageSeg) -> Result<()> {
    if a.va < b.end() && b.va < a.end() {
        return Err("exec: segments overlap");
    }
    let (lo, hi) = if a.va < b.va { (a, b) } else { (b, a) };
    let shared = round_down_page(hi.va);
    if shared < round_up_page(lo.end()) {
        if lo.file_in_page(shared)
            && hi.file_in_page(shared)
            && (lo.file_end() != hi.va || skew(lo) != skew(hi))
        {
            return Err("exec: segments share a page and disagree");
        }
        return Ok(());
    }
    if !a.write && !b.write {
        let file_pages = |seg: &ImageSeg| {
            (round_down_page(seg.file_off), round_up_page(seg.file_off.saturating_add(seg.file_len)))
        };
        let (a_from, a_to) = file_pages(a);
        let (b_from, b_to) = file_pages(b);
        if a.file_len > 0 && b.file_len > 0 && a_from < b_to && b_from < a_to {
            return Err("exec: segments map one page of the image at two addresses");
        }
    }
    Ok(())
}

/// [`Image::private_page_ranges`]'s iterator.
pub struct PrivatePages<'a> {
    image: &'a Image,
    heap: &'a VirtRange,
    taken: [bool; MAX_IMAGE_SEGS],
    cursor: usize,
    tail: bool,
}

impl Iterator for PrivatePages<'_> {
    type Item = VirtRange;

    fn next(&mut self) -> Option<VirtRange> {
        loop {
            // The range not yet walked that starts lowest, a page at a
            // time: a writable segment's pages, or the heap's.
            let mut next: Option<(usize, bool, usize, usize)> = None;
            for (i, seg) in self.image.segs().iter().enumerate() {
                if self.taken[i] || !seg.write {
                    continue;
                }
                let from = round_down_page(seg.va);
                let to = round_up_page(seg.end());
                if next.is_none_or(|(_, _, low, _)| from < low) {
                    next = Some((i, false, from, to));
                }
            }
            if !self.tail {
                let from = round_down_page(self.heap.start());
                let to = round_up_page(self.heap.end());
                if next.is_none_or(|(_, _, low, _)| from < low) {
                    next = Some((0, true, from, to));
                }
            }
            let (i, heap, low, to) = next?;
            if heap {
                self.tail = true;
            } else {
                self.taken[i] = true;
            }
            // What an earlier range already walked of this one is not
            // walked again; a range whole inside such pages adds none.
            let from = low.max(self.cursor);
            self.cursor = self.cursor.max(to);
            if from < to {
                return Some(VirtRange::with_end(from, to));
            }
        }
    }
}

/// Whether `[start, end)` is the process's memory whole: one extent may
/// hold it, or several that meet byte for byte, so a buffer may run from
/// a segment into the one after it.  `reach` says how far memory runs on
/// from a byte (`None`: nobody's), and is asked at the start and at the
/// end of every extent but the last.  A gap refuses; so does an extent
/// that ends where it begins, which would never move.
pub fn together_cover(
    start: usize,
    end: usize,
    mut reach: impl FnMut(usize) -> Option<usize>,
) -> bool {
    if start >= end {
        return false;
    }
    let mut at = start;
    loop {
        match reach(at) {
            Some(far) if far >= end => return true,
            Some(far) if far > at => at = far,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: usize = PAGE_SIZE_4K;
    const LIMIT: usize = 0x7fff_efff_f000;

    fn seg(va: usize, mem: usize, off: usize, file: usize, exec: bool, write: bool) -> ImageSeg {
        ImageSeg { va, mem_len: mem, file_off: off, file_len: file, exec, write }
    }

    fn text(va: usize, len: usize, off: usize) -> ImageSeg {
        seg(va, len, off, len, true, false)
    }

    fn rodata(va: usize, len: usize, off: usize) -> ImageSeg {
        seg(va, len, off, len, false, false)
    }

    /// A writable load's file bytes.
    fn data(va: usize, len: usize, off: usize) -> ImageSeg {
        seg(va, len, off, len, false, true)
    }

    /// A writable load's zero tail, while it is not the last such load.
    fn zeros(va: usize, len: usize, off: usize) -> ImageSeg {
        seg(va, len, off, 0, false, true)
    }

    /// The image's own answer for a byte, no heap beside it.
    fn kind(image: &Image, va: usize) -> Option<ImageKind> {
        image.classify(va, &VirtRange::with_end(0, 0))
    }

    /// An a.out's two segments, as the x86_64 header places them, and its
    /// heap: the 40-byte header rides the text, the data's file offset is
    /// not page-aligned and its last byte falls mid-page, and bss is the
    /// heap's first range.
    fn aout() -> (Image, VirtRange) {
        (
            Image::new(
                &[text(0x20_0000, 40 + 0x1234, 0), data(0x40_0000, 0x1800, 40 + 0x1234)],
                0x20_0028,
                40 + 0x1234 + 0x1800,
                LIMIT,
            )
            .unwrap(),
            VirtRange::with_end(0x40_1800, 0x40_2100),
        )
    }

    #[test]
    fn aout_pages_keep_their_kinds_and_offsets() {
        let (image, heap) = aout();
        // The header rides the first text page, as it always did, and the
        // text's last page is whole: its padding past the last byte is
        // the text's, as the page-rounded range always made it.
        assert_eq!(
            image.page(0x20_0000).unwrap(),
            PageInfo { kind: ImageKind::Exec, read: PageRead { into: 0, file_off: 0, len: K } }
        );
        assert_eq!(image.page(0x20_0000).unwrap().read.file_page(), Some(0));
        assert_eq!(image.page(0x20_1000).unwrap().read.len, 0x28 + 0x234);
        assert_eq!(image.page(0x20_1000).unwrap().read.file_page(), Some(1));
        assert_eq!(image.classify(0x20_125b, &heap), Some(ImageKind::Exec));
        assert_eq!(image.classify(0x20_125c, &heap), Some(ImageKind::Exec));
        assert_eq!(image.classify(0x20_1fff, &heap), Some(ImageKind::Exec));
        assert_eq!(image.classify(0x20_2000, &heap), None);
        assert_eq!(image.page(0x20_2000), None);
        // Data to its end.  Its last byte falls mid-page, and the page
        // holding it is a file page whole, whichever of its bytes is
        // asked for first — the heap's first byte included.
        assert_eq!(image.page(0x40_1000).unwrap().read.len, 0x800);
        assert_eq!(image.classify(0x40_17ff, &heap), Some(ImageKind::Data));
        assert_eq!(kind(&image, 0x40_1800), None);
        assert_eq!(image.classify(0x40_1800, &heap), Some(ImageKind::Data));
        assert_eq!(image.classify(0x40_1fff, &heap), Some(ImageKind::Data));
        assert_eq!(image.page(0x40_0000).unwrap().read.file_off, 40 + 0x1234);
        assert_eq!(image.page(0x40_0000).unwrap().read.len, K);
        // a.out's data reads from between two pages of the image.
        assert_eq!(image.page(0x40_0000).unwrap().read.file_page(), None);
        // The heap's own pages are zeros, and nobody's past the break.
        assert_eq!(image.classify(0x40_2000, &heap), Some(ImageKind::Bss));
        assert_eq!(image.page(0x40_2000), None);
        assert_eq!(image.classify(0x40_20ff, &heap), Some(ImageKind::Bss));
        assert_eq!(image.classify(0x40_2100, &heap), None);
        // A break cut into the bss leaves the data's last page the file
        // page it is, and takes the rest away.
        let cut = VirtRange::with_end(0x40_1800, 0x40_1900);
        assert_eq!(image.classify(0x40_1800, &cut), Some(ImageKind::Data));
        assert_eq!(image.classify(0x40_18ff, &cut), Some(ImageKind::Data));
        assert_eq!(image.classify(0x40_1900, &cut), None);
        assert_eq!(image.classify(0x40_17ff, &cut), Some(ImageKind::Data));
        let floor = VirtRange::with_end(0x40_1800, 0x40_1800);
        assert_eq!(image.classify(0x40_17ff, &floor), Some(ImageKind::Data));
        assert_eq!(image.classify(0x40_1800, &floor), None);
        // An a.out's heap is its bss range, which the builder of its table
        // hands to it beside the table (from 0x40_1800 here); the page
        // after the image is where an ELF's heap goes.
        assert_eq!(image.heap_floor(), 0x40_2000);
        assert!(image.is_exec(0x20_0100));
        assert!(!image.is_exec(0x40_0000));
    }

    #[test]
    fn a_segment_beginning_mid_page_reads_from_its_own_start() {
        // rodata begins 0x100 bytes into its page and runs past the next
        // page's start: what lies below its first byte is not its.
        let image = Image::new(
            &[text(0x20_0000, 0x1000, 0), rodata(0x30_0100, 0x1800, 0x2100)],
            0x20_0000,
            0x3900,
            LIMIT,
        )
        .unwrap();
        assert_eq!(
            image.page(0x30_0000).unwrap(),
            PageInfo {
                kind: ImageKind::Rodata,
                read: PageRead { into: 0x100, file_off: 0x2100, len: 0xf00 },
            }
        );
        // No page of the image from its first byte: no page a process
        // shares by its place in the image.
        assert_eq!(image.page(0x30_0000).unwrap().read.file_page(), None);
        assert_eq!(
            image.page(0x30_1000).unwrap().read,
            PageRead { into: 0, file_off: 0x3000, len: 0x900 }
        );
        assert_eq!(image.page(0x30_1000).unwrap().read.file_page(), Some(3));
        assert_eq!(image.page(0x30_2000), None);
        // Read-only: a byte belongs to the segment by its page, so the
        // zeros below its first byte are its too.
        assert_eq!(kind(&image, 0x30_0000), Some(ImageKind::Rodata));
        assert_eq!(kind(&image, 0x30_18ff), Some(ImageKind::Rodata));
        assert_eq!(kind(&image, 0x30_1fff), Some(ImageKind::Rodata));
        assert_eq!(kind(&image, 0x30_2000), None);
    }

    #[test]
    fn a_shared_page_takes_the_later_segment_and_holds_both() {
        // Text ends and rodata begins 0x100 bytes into one page, and the
        // image runs on where the addresses do.
        let image = Image::new(
            &[text(0x20_0000, 0x1100, 0), rodata(0x20_1100, 0x1000, 0x1100)],
            0x20_0000,
            0x2100,
            LIMIT,
        )
        .unwrap();
        let page = image.page(0x20_1000).unwrap();
        assert_eq!(page.kind, ImageKind::Rodata);
        assert_eq!(page.read, PageRead { into: 0, file_off: 0x1000, len: K });
        assert_eq!(page.read.file_page(), Some(1));
        // The page is the later segment's for every byte in it, text's
        // tail included.
        assert_eq!(kind(&image, 0x20_1000), Some(ImageKind::Rodata));
        assert_eq!(kind(&image, 0x20_10ff), Some(ImageKind::Rodata));
        assert_eq!(kind(&image, 0x20_1fff), Some(ImageKind::Rodata));
        assert!(!image.is_exec(0x20_1000));
        assert_eq!(kind(&image, 0x20_0fff), Some(ImageKind::Exec));
        assert_eq!(image.page(0x20_0000).unwrap().read.len, K);
    }

    #[test]
    fn a_shared_page_holds_one_run_of_the_image() {
        // The earlier segment's file bytes stop short of the later one's
        // start, zeros between: two runs that cannot be one page.
        assert_eq!(
            Image::new(
                &[
                    seg(0x20_0000, 0x1c00, 0, 0x1800, true, false),
                    rodata(0x20_1c00, 0x800, 0x1c00),
                ],
                0x20_0000,
                0x2400,
                LIMIT
            )
            .unwrap_err(),
            "exec: segments share a page and disagree"
        );
        // The image does not run on where the addresses do (both
        // congruent, so each could be a page's start on its own).
        assert_eq!(
            Image::new(
                &[text(0x20_0000, 0x1100, 0), rodata(0x20_1100, 0x1000, 0x2100)],
                0x20_0000,
                0x3100,
                LIMIT
            )
            .unwrap_err(),
            "exec: segments share a page and disagree"
        );
        // The earlier segment's zero tail may share the page with the
        // later's file bytes: one run, from the later's start.
        let image = Image::new(
            &[seg(0x20_0000, 0x1100, 0, 0x1000, true, false), rodata(0x20_1100, 0x1000, 0x1100)],
            0x20_0000,
            0x2100,
            LIMIT,
        )
        .unwrap();
        assert_eq!(
            image.page(0x20_1000).unwrap(),
            PageInfo {
                kind: ImageKind::Rodata,
                read: PageRead { into: 0x100, file_off: 0x1100, len: 0xf00 },
            }
        );
        // Writable, packed the way GNU ld packs it: the later segment's
        // page holds the earlier's tail bytes too, and a zero tail is a
        // segment of its own.
        let image = Image::new(
            &[
                text(0x20_0000, 0x1000, 0),
                data(0x20_1000, 0x800, 0x1000),
                data(0x20_1800, 0x800, 0x1800),
                zeros(0x20_2000, 0x800, 0x2000),
            ],
            0x20_0000,
            0x2000,
            LIMIT,
        )
        .unwrap();
        assert_eq!(image.page(0x20_1000).unwrap().kind, ImageKind::Data);
        assert_eq!(image.page(0x20_1000).unwrap().read.len, K);
        assert_eq!(image.page(0x20_2000).unwrap().kind, ImageKind::Bss);
        assert_eq!(image.page(0x20_2000).unwrap().read, PageRead::ZERO);
        // A zero tail beginning mid-page: the page stays the file page it
        // shares, reading its file bytes to their end, and the next is
        // zeros.
        let pack = [
            text(0x20_0000, 0x1000, 0),
            data(0x20_1000, 0x1800, 0x1000),
            zeros(0x20_2800, 0x1800, 0x2800),
        ];
        assert_eq!(
            Image::new(&pack[1..], 0x20_1000, 0x2800, LIMIT).unwrap_err(),
            "exec: entry outside an executable segment"
        );
        let image = Image::new(&pack, 0x20_0000, 0x2800, LIMIT).unwrap();
        assert_eq!(
            image.page(0x20_2000).unwrap(),
            PageInfo {
                kind: ImageKind::Data,
                read: PageRead { into: 0, file_off: 0x2000, len: 0x800 },
            }
        );
        assert_eq!(
            image.page(0x20_3000).unwrap(),
            PageInfo { kind: ImageKind::Bss, read: PageRead::ZERO }
        );
        // Byte ranges never overlap, whatever their pages.
        assert_eq!(
            Image::new(
                &[text(0x20_0000, 0x2000, 0), rodata(0x20_1800, 0x1000, 0x2800)],
                0x20_0000,
                0x3800,
                LIMIT
            )
            .unwrap_err(),
            "exec: segments overlap"
        );
    }

    #[test]
    fn one_page_of_the_image_is_not_mapped_twice() {
        // The second page of the file at two addresses: a page processes
        // share would have one key and two contents.
        assert_eq!(
            Image::new(
                &[text(0x20_0000, 0x1000, 0x1000), rodata(0x40_0000, 0x800, 0x1000)],
                0x20_0000,
                0x2000,
                LIMIT
            )
            .unwrap_err(),
            "exec: segments map one page of the image at two addresses"
        );
        // A zero-filled segment has no page of the file, and a writable
        // one keeps its pages to itself.
        Image::new(
            &[
                text(0x20_0000, 0x1000, 0x1000),
                seg(0x40_0000, 0x1000, 0x1000, 0, false, false),
                data(0x60_0000, 0x800, 0x1000),
            ],
            0x20_0000,
            0x2000,
            LIMIT,
        )
        .unwrap();
    }

    #[test]
    fn refusals_are_by_name() {
        let one = |s: ImageSeg, entry: usize, file: u64, limit: usize| {
            Image::new(&[s], entry, file, limit).map(|_| ())
        };
        assert_eq!(Image::new(&[], 0, 0, LIMIT).unwrap_err(), "exec: image has no segments");
        assert_eq!(
            one(seg(0x2000, 0, 0, 0, true, false), 0x2000, 0, LIMIT).unwrap_err(),
            "exec: empty segment"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0, 0x2000, false, true), 0x2000, 0x2000, LIMIT).unwrap_err(),
            "exec: segment holds more file bytes than it has room for"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0, 0x1000, true, true), 0x2000, 0x1000, LIMIT).unwrap_err(),
            "exec: segment is writable and executable"
        );
        assert_eq!(
            one(seg(LIMIT - 0x1000, 0x2000, 0, 0x2000, true, false), LIMIT - 0x1000, 0x2000, LIMIT)
                .unwrap_err(),
            "exec: image exceeds USTOP"
        );
        assert_eq!(
            one(
                seg(usize::MAX - 0x100, 0x2000, 0, 0x2000, true, false),
                usize::MAX - 0x100,
                0x2000,
                usize::MAX
            )
            .unwrap_err(),
            "exec: image exceeds USTOP"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0x800, 0x1000, true, false), 0x2000, 0x1000, LIMIT)
                .unwrap_err(),
            "exec: truncated binary"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0, 0x1000, false, true), 0x2000, 0x1000, LIMIT).unwrap_err(),
            "exec: entry outside an executable segment"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0, 0x1000, true, false), 0x3000, 0x1000, LIMIT).unwrap_err(),
            "exec: entry outside an executable segment"
        );
        // Read-only: file offset and address agree modulo the page or
        // nothing; writable: no such rule (a.out's data).
        assert_eq!(
            one(seg(0x2000, 0x1000, 0x2100, 0x1000, true, false), 0x2000, 0x3100, LIMIT)
                .unwrap_err(),
            "exec: a read-only segment's file offset and address disagree"
        );
        assert_eq!(
            one(seg(0x2000, 0x1000, 0x2100, 0x1000, false, true), 0x2000, 0x3100, LIMIT)
                .unwrap_err(),
            "exec: entry outside an executable segment"
        );
        let many = [text(0x2000, 0x1000, 0x1000); MAX_IMAGE_SEGS + 1];
        assert_eq!(
            Image::new(&many, 0x2000, 0x2000, LIMIT).unwrap_err(),
            "exec: too many loadable segments"
        );
        // A page keyed by its address must fit the key: a writable segment
        // above 16 TiB, and a read-only one that does not start on a page
        // boundary there, are refused; a read-only one on its page is keyed
        // by its page of the image and goes anywhere under the limit.
        let over = |second: ImageSeg| {
            Image::new(&[text(0x2000, 0x1000, 0), second], 0x2000, 0x8000, usize::MAX).map(|_| ())
        };
        let high = PRIVATE_KEY_LIMIT + 0x100_0000;
        assert_eq!(
            over(seg(high, 0x1000, 0x3000, 0x1000, false, true)).unwrap_err(),
            "exec: a private page above 16 TiB overflows its cache key"
        );
        assert_eq!(
            over(rodata(high + 0x100, 0x800, 0x3100)).unwrap_err(),
            "exec: a private page above 16 TiB overflows its cache key"
        );
        over(rodata(high, 0x800, 0x4000)).unwrap();
        assert_eq!(
            over(seg(PRIVATE_KEY_LIMIT - 0x800, 0x1000, 0x3000, 0x1000, false, true)).unwrap_err(),
            "exec: a private page above 16 TiB overflows its cache key"
        );
    }

    /// The page cache's key: a read-only page that is one whole page of
    /// the image is keyed by that page and is every process's alike; a
    /// writable page, and a read-only one that is no whole page of the
    /// image, are the process's own; a page that reads nothing is nobody's.
    #[test]
    fn a_whole_read_only_page_is_shared_and_every_other_page_is_its_own() {
        let image = Image::new(
            &[
                text(0x20_0000, 0x1100, 0),
                rodata(0x20_1100, 0x1000, 0x1100),
                data(0x30_0000, 0x1000, 0x3100),
                zeros(0x30_1000, 0x1000, 0x4100),
            ],
            0x20_0000,
            0x4100,
            LIMIT,
        )
        .unwrap();
        let key = |pid: u64, va: usize| image.cache_key(7, pid, 3, va);
        // Text's first page, the page text shares with rodata (rodata's,
        // and one run of the image), and rodata's last: pages 0, 1 and 2.
        assert_eq!(key(1, 0x20_0000), Some(PageKey::new(7, 0)));
        assert_eq!(key(1, 0x20_1000), Some(PageKey::new(7, 1)));
        assert_eq!(key(1, 0x20_2000), Some(PageKey::new(7, 2)));
        assert_eq!(key(2, 0x20_1000), key(1, 0x20_1000), "every process's alike");
        assert_eq!(image.cache_class(0x20_2000), Some(PageKind::SharedText));
        // The data page is one whole page of the image, and still the
        // process's own: no second process may write its bytes.
        let salt = 1u32.rotate_left(7) ^ 3u32.wrapping_mul(0x9E37_79B1);
        assert_eq!(key(1, 0x30_0000), Some(PageKey::new(7 ^ salt, 0x300)));
        assert_ne!(key(2, 0x30_0000), key(1, 0x30_0000), "another process");
        assert_ne!(
            image.cache_key(7, 1, 4, 0x30_0000),
            key(1, 0x30_0000),
            "a later exec of the same process"
        );
        assert_eq!(image.cache_class(0x30_0000), Some(PageKind::UntouchedData));
        // Zeros are nobody's.
        assert_eq!(key(1, 0x30_1000), None);
        assert_eq!(image.cache_class(0x30_1000), None);
        assert_eq!(key(1, 0x40_0000), None);

        // A read-only page that begins inside its first page is no page of
        // the image: the process's own, read-only.  Its second page is.
        let image = Image::new(
            &[text(0x20_0000, 0x1000, 0), rodata(0x30_0100, 0x1800, 0x2100)],
            0x20_0000,
            0x3900,
            LIMIT,
        )
        .unwrap();
        assert_eq!(image.cache_key(7, 1, 3, 0x30_0000), Some(PageKey::new(7 ^ salt, 0x300)));
        assert_eq!(image.cache_class(0x30_0000), Some(PageKind::SharedText));
        assert_eq!(image.cache_key(7, 1, 3, 0x30_1000), Some(PageKey::new(7, 3)));
        // A read-only zero tail reads nothing, and is nobody's.
        let ro = Image::new(
            &[text(0x2000, 0x800, 0), seg(0x4000, 0x1800, 0x1000, 0x800, false, false)],
            0x2000,
            0x1800,
            LIMIT,
        )
        .unwrap();
        assert_eq!(kind(&ro, 0x5000), Some(ImageKind::Rodata));
        assert_eq!(ro.cache_key(7, 1, 3, 0x5000), None);
        assert_eq!(ro.cache_class(0x5000), None);
    }

    #[test]
    fn a_table_holds_its_limit_and_no_more() {
        let segs: Vec<ImageSeg> = (0..MAX_IMAGE_SEGS)
            .map(|i| text(0x2000 + i * 0x3000, 0x1000, 0x1000 + i * 0x1000))
            .collect();
        let image =
            Image::new(&segs, 0x2000, (0x2000 + MAX_IMAGE_SEGS * 0x1000) as u64, LIMIT).unwrap();
        assert_eq!(image.segs().len(), MAX_IMAGE_SEGS);
        assert_eq!(image.page_ranges().count(), MAX_IMAGE_SEGS);
        assert_eq!(image.lowest_va(), 0x2000);
        assert_eq!(image.highest_end(), 0x2000 + (MAX_IMAGE_SEGS - 1) * 0x3000 + 0x1000);
        assert_eq!(
            image.page_ranges().nth(3),
            Some(VirtRange::with_end(0x2000 + 3 * 0x3000, 0x3000 + 3 * 0x3000))
        );
    }

    #[test]
    fn an_image_with_nothing_writable_heaps_after_its_last_page() {
        let image = Image::new(&[text(0x2000, 0x800, 0)], 0x2000, 0x800, LIMIT).unwrap();
        assert_eq!(image.heap_floor(), 0x3000);
        // A read-only segment's zero tail is a zero page of its own leaf.
        let ro = Image::new(
            &[text(0x2000, 0x800, 0), seg(0x4000, 0x1800, 0x1000, 0x800, false, false)],
            0x2000,
            0x1800,
            LIMIT,
        )
        .unwrap();
        assert_eq!(kind(&ro, 0x5000), Some(ImageKind::Rodata));
        assert_eq!(ro.page(0x5000).unwrap().read, PageRead::ZERO);
    }

    /// The heap follows the whole image, whichever segment reaches
    /// highest: a read-only one above the writable one leaves no room
    /// between the two for a break to stop at.  (Until plan 09-18's ELF
    /// reader the heap began at the writable segment's end and a break
    /// had to stop at the next segment's start.)
    #[test]
    fn the_heap_follows_the_whole_image() {
        let image = Image::new(
            &[
                text(0x1000, 0x1000, 0),
                data(0x2000, 0x800, 0x1000),
                rodata(0x400_0000, 0x800, 0x2000),
            ],
            0x1000,
            0x2800,
            LIMIT,
        )
        .unwrap();
        assert_eq!(image.highest_end(), 0x400_0800);
        assert_eq!(image.heap_floor(), 0x400_1000, "the page after the last byte of the image");
    }

    /// A page is the same page whatever order the table lists its
    /// segments in: the one that starts highest owns it, not the one
    /// listed last.  (The ELF reader sorts by address; the table does not
    /// trust it for that.)
    #[test]
    fn a_page_is_the_same_whatever_order_the_table_lists() {
        let (low, high) = (text(0x20_0000, 0x1100, 0), rodata(0x20_1100, 0x1000, 0x1100));
        let listed = Image::new(&[low, high], 0x20_0000, 0x2100, LIMIT).unwrap();
        let reversed = Image::new(&[high, low], 0x20_0000, 0x2100, LIMIT).unwrap();
        for page in [0x20_0000, 0x20_1000, 0x20_2000, 0x20_f000] {
            assert_eq!(reversed.page(page), listed.page(page), "page {page:#x}");
        }
        assert_eq!(
            listed.page(0x20_1000).unwrap().kind,
            ImageKind::Rodata,
            "the segment that starts highest owns the page they share"
        );
        assert_eq!(listed.page(0x20_0000).unwrap().kind, ImageKind::Exec);
    }

    #[test]
    fn private_pages_walk_each_writable_page_once() {
        let (image, heap) = aout();
        let ranges: Vec<VirtRange> = image.private_page_ranges(&heap).collect();
        assert_eq!(
            ranges,
            vec![
                VirtRange::with_end(0x40_0000, 0x40_2000),
                VirtRange::with_end(0x40_2000, 0x40_3000)
            ]
        );

        // Grown: the heap's pages follow the segment's.
        let grown = VirtRange::with_end(0x40_1800, 0x40_2100 + 3 * K);
        let ranges: Vec<VirtRange> = image.private_page_ranges(&grown).collect();
        assert_eq!(
            ranges,
            vec![
                VirtRange::with_end(0x40_0000, 0x40_2000),
                VirtRange::with_end(0x40_2000, 0x40_6000)
            ]
        );

        // Two writable segments sharing a page, named in the other order,
        // and a zero tail after them: each page once, in address order.
        let image = Image::new(
            &[
                data(0x60_1100, 0x1000, 0x5100),
                data(0x60_0000, 0x1100, 0x4000),
                zeros(0x60_2100, 0x800, 0x6100),
                text(0x20_0000, 0x1000, 0),
            ],
            0x20_0000,
            0x6100,
            LIMIT,
        )
        .unwrap();
        let ranges: Vec<VirtRange> =
            image.private_page_ranges(&VirtRange::with_end(0x60_2900, 0x60_2900)).collect();
        assert_eq!(
            ranges,
            vec![
                VirtRange::with_end(0x60_0000, 0x60_2000),
                VirtRange::with_end(0x60_2000, 0x60_3000)
            ]
        );

        // Nothing writable: the heap's pages alone.
        let image = Image::new(&[text(0x2000, 0x800, 0)], 0x2000, 0x800, LIMIT).unwrap();
        let ranges: Vec<VirtRange> =
            image.private_page_ranges(&VirtRange::with_end(0x3000, 0x3000 + 2 * K + 8)).collect();
        assert_eq!(ranges, vec![VirtRange::with_end(0x3000, 0x6000)]);

        // A writable load above the heap — no builder places one, and the
        // walk is whole all the same.  RED before the heap joined the
        // order: it was walked "past the last of them", and its pages below
        // that load were skipped.
        let image = Image::new(
            &[text(0x2000, 0x800, 0), data(0x4000, 0x100, 0x1000), data(0x8000, 0x800, 0x2000)],
            0x2000,
            0x2800,
            LIMIT,
        )
        .unwrap();
        let ranges: Vec<VirtRange> =
            image.private_page_ranges(&VirtRange::with_end(0x5000, 0x7000 + 8)).collect();
        assert_eq!(
            ranges,
            vec![
                VirtRange::with_end(0x4000, 0x5000),
                VirtRange::with_end(0x5000, 0x8000),
                VirtRange::with_end(0x8000, 0x9000)
            ]
        );
    }

    #[test]
    fn together_cover_runs_from_one_range_into_the_next() {
        let data = VirtRange::with_end(0x4000, 0x4fff);
        let bss = VirtRange::with_end(0x4fff, 0x7000);
        let far = VirtRange::with_end(0x9000, 0xa000);
        let ranges = [data, bss, far];
        let reach = |at: usize| {
            ranges.iter().filter(|range| range.0.contains(&at)).map(|range| range.end()).max()
        };
        // The straddle that was a refusal when data and bss were two
        // ranges of one shape is a buffer like any other now.
        assert!(together_cover(0x4ffc, 0x5004, reach));
        assert!(together_cover(0x4000, 0x7000, reach));
        // A gap refuses.
        assert!(!together_cover(0x6ffc, 0x9004, reach));
        assert!(!together_cover(0x8000, 0x8004, reach));
        assert!(!together_cover(0x9ffc, 0xa004, reach));
        assert!(!together_cover(0x3ffc, 0x4004, reach));
        // Empty, reversed and open ranges are refused.
        assert!(!together_cover(0x4000, 0x4000, reach));
        assert!(!together_cover(0x5000, 0x4000, reach));
        assert!(together_cover(usize::MAX - 8, usize::MAX, |_: usize| Some(usize::MAX)));
        assert!(!together_cover(usize::MAX - 8, usize::MAX, reach));
        assert!(!together_cover(0x4000, 0x4004, |_: usize| None));
        // An extent that ends where it begins would never move.
        assert!(!together_cover(0x4000, 0x4004, |at: usize| Some(at)));
    }

    /// An ELF's shape: a text ending inside its page, a rodata one that
    /// does too, a writable load beginning where it ends — in its page —
    /// whose file bytes end on a page and leave a zero tail, a load that
    /// reads nothing, one whose file bytes end inside a page, and one with
    /// no zero page.
    fn loads() -> Image {
        Image::new(
            &[
                text(0x2000, 0x800, 0),
                rodata(0x3000, 0x4a0, 0x1000),
                seg(0x34a0, 0xd00, 0x14a0, 0xb60, false, true),
                zeros(0x5000, 0x180, 0x1a00),
                seg(0x6000, 0x1a00, 0x1b00, 0x180, false, true),
                data(0x8000, 0x100, 0x2000),
            ],
            0x2000,
            0x2100,
            LIMIT,
        )
        .unwrap()
    }

    #[test]
    fn memory_runs_on_by_the_page_for_a_read_only_load_and_by_the_byte_for_a_writable_one() {
        let image = loads();
        // Text: its bytes, and the rest of its last page, run on to the
        // page's end.
        assert_eq!(image.reach(0x2000), Some(0x3000));
        assert_eq!(image.reach(0x27ff), Some(0x3000));
        assert_eq!(image.reach(0x2fff), Some(0x3000));
        assert_eq!(image.reach(0x1fff), None);
        // The page rodata and the writable load share: a byte of rodata's
        // runs on to the page's end, where the load's bytes go on; a byte
        // of the load's, in that page or the next, to the load's end.
        assert_eq!(image.reach(0x3000), Some(0x4000));
        assert_eq!(image.reach(0x34a0), Some(0x41a0));
        assert_eq!(image.reach(0x38ff), Some(0x41a0));
        assert_eq!(image.reach(0x3900), Some(0x41a0));
        assert_eq!(image.reach(0x4000), Some(0x41a0));
        assert_eq!(image.reach(0x41a0), None);
        assert_eq!(image.reach(0x4fff), None);
        // A writable load's last page ends where its bytes do.
        assert_eq!(image.reach(0x5000), Some(0x5180));
        assert_eq!(image.reach(0x517f), Some(0x5180));
        assert_eq!(image.reach(0x5180), None);
        assert_eq!(image.reach(0x5fff), None);
    }

    /// A page two loads share is taken once for either; a gap between
    /// loads is taken by neither; the heap, the stack window and the Tos
    /// follow the image whatever addresses they sit at.
    #[test]
    fn what_an_exec_takes_as_taken_is_the_images_pages_and_three_more() {
        let image = loads();
        let (heap, stack, tos) = (
            VirtRange::with_end(0x9000, 0x9800),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0100_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        assert_eq!(
            image.taken_ranges(&heap, &stack, &tos),
            vec![
                VirtRange::with_end(0x2000, 0x3000),
                VirtRange::with_end(0x3000, 0x4000),
                VirtRange::with_end(0x3000, 0x5000),
                VirtRange::with_end(0x5000, 0x6000),
                VirtRange::with_end(0x6000, 0x8000),
                VirtRange::with_end(0x8000, 0x9000),
                heap.clone(),
                stack.clone(),
                tos.clone(),
            ]
        );
    }

    #[test]
    fn a_writable_load_frees_from_after_its_file_bytes() {
        let image = loads();
        // Its zero pages: from after its file bytes' last page.
        assert_eq!(image.zero_span(0x4000), Some((0x4000, 0x5000)));
        assert_eq!(image.zero_span(0x419f), Some((0x4000, 0x5000)));
        assert_eq!(image.zero_span(0x3fff), None);
        assert_eq!(image.zero_span(0x34a0), None);
        assert_eq!(image.zero_span(0x41a0), None);
        // The page holding their end is no zero page.
        assert_eq!(image.zero_span(0x6180), None);
        assert_eq!(image.zero_span(0x6fff), None);
        assert_eq!(image.zero_span(0x7000), Some((0x7000, 0x8000)));
        // A load that reads nothing frees from its first page.
        assert_eq!(image.zero_span(0x5000), Some((0x5000, 0x6000)));
        assert_eq!(image.zero_span(0x517f), Some((0x5000, 0x6000)));
        // A read-only load, a load past its end, and one with no zero
        // page, free nothing.
        assert_eq!(image.zero_span(0x2000), None);
        assert_eq!(image.zero_span(0x3000), None);
        assert_eq!(image.zero_span(0x5180), None);
        assert_eq!(image.zero_span(0x8080), None);
    }

    #[test]
    fn the_empty_table_classifies_nothing() {
        let image = Image::empty();
        assert_eq!(kind(&image, 0x2000), None);
        assert_eq!(image.page(0x2000), None);
        assert_eq!(image.segs().len(), 0);
        assert_eq!(image.heap_floor(), 0);
        assert_eq!(image.page_ranges().count(), 0);
        assert_eq!(
            Image::empty()
                .taken_ranges(
                    &VirtRange::with_end(0, 0),
                    &VirtRange::with_end(0, 0),
                    &VirtRange::with_end(0, 0)
                )
                .len(),
            3
        );
        // With a heap and no image, the heap's bytes are zeros.
        assert_eq!(
            image.classify(0x2000, &VirtRange::with_end(0x1000, 0x3000)),
            Some(ImageKind::Bss)
        );
    }

    #[test]
    fn top_page_queries_and_16tib_shared_file_pages_never_overflow_or_alias() {
        let image = loads();
        let empty = VirtRange::with_end(0, 0);
        // Querying canonical-high / top-page fault VAs must return None, never panic on `page + 0x1000`.
        for va in [usize::MAX, usize::MAX - 0xfff, usize::MAX - 1] {
            assert_eq!(image.page(va), None);
            assert_eq!(image.classify(va, &empty), None);
            assert!(!image.is_exec(va));
            assert_eq!(image.reach(va), None);
            assert_eq!(image.cache_key(1, 1, 1, va), None);
        }

        // A segment extending into the final unroundable page `[usize::MAX - 0xfff, usize::MAX]`
        // cannot have a page-aligned upper bound in `usize` and must be refused at `Image::new`.
        let top_page = round_down_page(usize::MAX);
        assert_eq!(
            Image::new(
                &[seg(top_page, 0x100, 0, 0x100, true, false)],
                top_page,
                0x1000,
                usize::MAX,
            )
            .unwrap_err(),
            "exec: image exceeds USTOP"
        );

        // `PageRead::file_page()` must not truncate file offsets at or above 16 TiB (`1 << 44`) to u32.
        let high_read = PageRead {
            into: 0,
            file_off: (PRIVATE_KEY_LIMIT as u64) + (PAGE_SIZE_4K as u64),
            len: PAGE_SIZE_4K,
        };
        assert_eq!(high_read.file_page(), None);

        // `Image::new` must refuse read-only file-backed segments above 16 TiB file offset
        // so two distinct pages in a huge sparse file can never collide on `PageKey`.
        assert_eq!(
            Image::new(
                &[
                    text(0x2000, 0x1000, 0x1000),
                    rodata(0x4000, 0x1000, PRIVATE_KEY_LIMIT + 0x1000),
                ],
                0x2000,
                (PRIVATE_KEY_LIMIT as u64) + 0x2000,
                LIMIT,
            )
            .unwrap_err(),
            "exec: a shared page above 16 TiB overflows its cache key"
        );
    }
}
