//! framestore — a TPHT's words in page frames, from whatever hands frames out.
//!
//! A table that grows with what a process maps, or with what a machine
//! caches, must not come from a fixed kernel heap.  [`FrameStore`] is a
//! [`TphtStore`] whose every word is in whole 4 KiB frames: a home store's
//! headers and value slots, or an overflow store's chain heads and banks.
//! The frames come from [`Frames`], three functions an architecture
//! supplies — take a zeroed frame, give it back, and the kernel's address
//! of a frame — so one store serves a kernel and a host test, and nothing
//! here knows an address's alias.
//!
//! *Layout.*  A store is one or two regions, each a run of frames: the
//! first holds the headers (or the chain heads, two bytes a block), the
//! second the value slots (or the banks).  Nothing a region holds
//! straddles two frames.  A value slot is `WORDS` words at a multiple of
//! its own size, and a frame is too.  An overflow node is [`OverflowNode`],
//! whose two short fields sit together so that a node of two-word values
//! is 32 bytes and tiles a frame; and every bank begins on a frame of its
//! own, so that its nodes, and its two counters (which do not fill a
//! whole number of frames), never straddle one.
//!
//! *The directory.*  The first [`INLINE_FRAMES`] frames of a store are
//! named inside it; past them they are named through directory frames of
//! the store's own: up to [`TOP_FRAMES`] top frames, each naming 512
//! second-level frames, each naming 512 frames — 1,048,576 frames, 4 GiB
//! of table.  A store of eight frames or fewer uses no memory but its own.
//!
//! *Frames come back.*  A store that cannot be completed gives back every
//! frame it took, the directory's own included, and so does its `Drop`.
//! The one `unsafe` block in this module is [`frame_ref`]: the reference
//! to a `T` at an offset in a frame the store holds.  Everything else
//! reaches a frame's words through it and the trait's accessors.

use core::marker::PhantomData;
use core::sync::atomic::Ordering;
use core::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize};

use ds::tpht::flattened::TphtBucketHeader;
use ds::tpht::store::{CHAIN_END, OverflowNode, TphtStore, bank_layout};
use ds::tpht::{HOME_SLOTS, TphtError};

use crate::mem::PAGE_SIZE_4K;

/// Frames a store names without a directory frame of its own.
const INLINE_FRAMES: usize = 8;
/// Top directory frames at most.  Each names 512 second-level frames, and
/// each of those 512 frames, so a store may hold 1,048,576 frames.
const TOP_FRAMES: usize = 4;
const DIRECTORY_ENTRIES: usize = PAGE_SIZE_4K / core::mem::size_of::<u64>();

/// No frame could be had for a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoFrame;

/// A source of page frames for a [`FrameStore`]: the kernel's page
/// allocator behind an architecture's functions, or a test's heap pages.
///
/// # Safety
///
/// A store makes shared references into the memory `at` names, keeps them
/// until the frame is given back, and holds no lock of its own, so an
/// implementation must hold to all of this:
///
/// - `take` returns the address of one frame that is zeroed, that nobody
///   else reads or writes, and that stays so until `give` is called with
///   that address — and `give` is called once for every frame taken;
/// - `at` returns, for every frame taken and not yet given back, the same
///   pointer to the first of `PAGE_SIZE_4K` bytes that are mapped, readable
///   and writable on every CPU that can reach the store, for as long as
///   the frame is held.
pub unsafe trait Frames {
    /// One zeroed frame, by address; [`NoFrame`] when none can be had.
    fn take() -> Result<u64, NoFrame>;
    /// Give back a frame `take` handed out.
    fn give(pa: u64);
    /// The kernel's address of the first byte of the frame at `pa`.
    fn at(pa: u64) -> *mut u8;
}

/// A reference to the `T` at byte `offset` in the frame at address `pa`.
fn frame_ref<'a, F: Frames, T>(pa: u64, offset: usize) -> &'a T {
    debug_assert!(
        offset.is_multiple_of(core::mem::align_of::<T>())
            && offset + core::mem::size_of::<T>() <= PAGE_SIZE_4K,
        "{} at {offset:#x} of a frame does not fit whole and aligned",
        core::any::type_name::<T>()
    );
    let frame = F::at(pa);
    // SAFETY: by the contract of `Frames`, `pa` names a frame the store
    // took and still holds, and `F::at` is a pointer to `PAGE_SIZE_4K`
    // mapped bytes that nobody else reads or writes; `offset` places `T`
    // wholly inside them, aligned.  The frame was zeroed when taken and
    // every type it holds here is made of atomics and plain integers, for
    // which all-zero is a valid value; from then on every field another
    // CPU can reach is an atomic, reached through the same pointer.
    unsafe { &*(frame.add(offset) as *const T) }
}

/// The frames of one store, in order, found in constant time: the first
/// few inline, the rest through directory frames.
struct FrameDir<F: Frames> {
    /// The first frames: no other memory is used while they suffice.
    inline: [u64; INLINE_FRAMES],
    /// Top directory frames (0 = none yet).  Each holds
    /// [`DIRECTORY_ENTRIES`] second-level directory frames, and each of
    /// those [`DIRECTORY_ENTRIES`] frame addresses.
    top: [u64; TOP_FRAMES],
    /// Frames named in all.
    count: usize,
    source: PhantomData<fn() -> F>,
}

impl<F: Frames> FrameDir<F> {
    const fn new() -> Self {
        Self { inline: [0; INLINE_FRAMES], top: [0; TOP_FRAMES], count: 0, source: PhantomData }
    }

    /// The frame at `index`.
    fn get(&self, index: usize) -> u64 {
        assert!(index < self.count, "frame {index} of a store naming {}", self.count);
        if index < INLINE_FRAMES {
            return self.inline[index];
        }
        let past = index - INLINE_FRAMES;
        let top = self.top[past >> 18];
        debug_assert!(top != 0, "a named frame has a directory");
        let mid = frame_ref::<F, AtomicU64>(top, ((past >> 9) & (DIRECTORY_ENTRIES - 1)) * 8).load(Ordering::Relaxed);
        debug_assert!(mid != 0, "a named frame has a second-level directory");
        frame_ref::<F, AtomicU64>(mid, (past & (DIRECTORY_ENTRIES - 1)) * 8).load(Ordering::Relaxed)
    }

    /// Name one more frame.  A directory frame that cannot be had is
    /// [`TphtError::NoMemory`], and nothing changes.
    fn push(&mut self, pa: u64) -> Result<(), TphtError> {
        if self.count < INLINE_FRAMES {
            self.inline[self.count] = pa;
            self.count += 1;
            return Ok(());
        }
        let past = self.count - INLINE_FRAMES;
        if past >= DIRECTORY_ENTRIES * DIRECTORY_ENTRIES * TOP_FRAMES {
            return Err(TphtError::NoMemory);
        }
        if self.top[past >> 18] == 0 {
            self.top[past >> 18] = F::take().map_err(|_| TphtError::NoMemory)?;
        }
        let mid_slot = ((past >> 9) & (DIRECTORY_ENTRIES - 1)) * 8;
        let mid = frame_ref::<F, AtomicU64>(self.top[past >> 18], mid_slot);
        if mid.load(Ordering::Relaxed) == 0 {
            mid.store(F::take().map_err(|_| TphtError::NoMemory)?, Ordering::Relaxed);
        }
        frame_ref::<F, AtomicU64>(mid.load(Ordering::Relaxed), (past & (DIRECTORY_ENTRIES - 1)) * 8)
            .store(pa, Ordering::Relaxed);
        self.count += 1;
        Ok(())
    }

    /// Frames held in all, the directory's own included (tests).
    #[cfg(test)]
    fn held(&self) -> usize {
        let mids = self.count.saturating_sub(INLINE_FRAMES).div_ceil(DIRECTORY_ENTRIES);
        self.count + mids + self.top.iter().filter(|&&top| top != 0).count()
    }

    /// Give every frame back, the directory's own included.
    fn release(&mut self) {
        for index in 0..self.count {
            F::give(self.get(index));
        }
        let mids = self.count.saturating_sub(INLINE_FRAMES).div_ceil(DIRECTORY_ENTRIES);
        for &top in self.top.iter() {
            if top == 0 {
                continue;
            }
            for slot in 0..mids.min(DIRECTORY_ENTRIES) {
                let mid = frame_ref::<F, AtomicU64>(top, slot * 8).load(Ordering::Relaxed);
                if mid != 0 {
                    F::give(mid);
                }
            }
            F::give(top);
        }
        *self = FrameDir::new();
    }
}

/// A TPHT's words in frames: a home store's headers and value slots, or
/// an overflow store's chain heads and banks, for `WORDS`-word values.
pub struct FrameStore<F: Frames> {
    frames: FrameDir<F>,
    blocks: usize,
    banks: usize,
    /// Per region: the frame it starts at, and its bytes.
    regions: [(usize, usize); 2],
    source: PhantomData<fn() -> F>,
}

/// The stride between overflow nodes of `WORDS`-word values.  A compact
/// node of four or eight words is 40 or 72 bytes, neither of which tiles a
/// 4 KiB frame; the geometric spine rounds the stride up to the next power
/// of two (64 or 128), so every node still starts inside one frame.
const fn node_stride<const WORDS: usize>() -> usize {
    let compact = core::mem::size_of::<OverflowNode<WORDS>>();
    if compact != 0 && PAGE_SIZE_4K % compact == 0 {
        return compact;
    }
    let mut stride = 1;
    while stride < compact {
        stride <<= 1;
    }
    stride
}

/// The bank layout a [`FrameStore`] builds to: the compact node size padded
/// to [`node_stride`], with the two counters after the last node.
const fn store_bank_layout<const WORDS: usize>() -> ds::tpht::store::BankLayout {
    let node = node_stride::<WORDS>();
    let used_at = node * bank_layout::<WORDS>().nodes;
    let cursor_at = used_at + core::mem::size_of::<AtomicUsize>();
    ds::tpht::store::BankLayout {
        node,
        nodes: bank_layout::<WORDS>().nodes,
        used_at,
        cursor_at,
        bytes: cursor_at + core::mem::size_of::<AtomicUsize>(),
    }
}

impl<F: Frames> FrameStore<F> {
    /// An empty store whose two regions hold `bytes` each, in `blocks`
    /// home blocks and `banks` banks (none for a home store).  Every frame
    /// comes back if one cannot be had.
    fn build(blocks: usize, banks: usize, bytes: [usize; 2]) -> Result<Self, TphtError> {
        let total_frames = bytes[0]
            .div_ceil(PAGE_SIZE_4K)
            .checked_add(bytes[1].div_ceil(PAGE_SIZE_4K))
            .ok_or(TphtError::NoMemory)?;
        if total_frames > INLINE_FRAMES + DIRECTORY_ENTRIES * DIRECTORY_ENTRIES * TOP_FRAMES {
            return Err(TphtError::NoMemory);
        }
        let mut frames = FrameDir::new();
        let mut regions = [(0usize, 0usize); 2];
        for (region, &len) in bytes.iter().enumerate() {
            regions[region] = (frames.count, len);
            for _ in 0..len.div_ceil(PAGE_SIZE_4K) {
                let taken = match F::take() {
                    Ok(pa) => pa,
                    Err(_) => {
                        frames.release();
                        return Err(TphtError::NoMemory);
                    }
                };
                // A frame taken and then not named (a directory frame
                // could not be had) is given back here; everything named
                // before it goes in `release`.
                if frames.push(taken).is_err() {
                    F::give(taken);
                    frames.release();
                    return Err(TphtError::NoMemory);
                }
            }
        }
        Ok(Self { frames, blocks, banks, regions, source: PhantomData })
    }

    /// The `T` at byte `at` of `region`.  Nothing a region holds straddles
    /// two frames: the byte offset is a multiple of the thing's size, and
    /// a frame is too.
    fn at<T>(&self, region: usize, at: usize) -> &T {
        let (start, len) = self.regions[region];
        debug_assert!(
            at + core::mem::size_of::<T>() <= len,
            "{} at {at:#x} is outside its region",
            core::any::type_name::<T>()
        );
        let frame = start + at / PAGE_SIZE_4K;
        frame_ref::<F, T>(self.frames.get(frame), at % PAGE_SIZE_4K)
    }

    /// Each bank starts on a frame of its own, so its nodes (which tile a
    /// frame) and its two counters never straddle two.
    const fn bank_stride<const WORDS: usize>() -> usize {
        store_bank_layout::<WORDS>().bytes.div_ceil(PAGE_SIZE_4K) * PAGE_SIZE_4K
    }

    fn bank_word<const WORDS: usize>(&self, bank: usize, at: usize) -> &AtomicUsize {
        self.at(1, bank * Self::bank_stride::<WORDS>() + at)
    }

    /// Frames held, the directory's own included.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.frames.held()
    }
}

impl<F: Frames> Drop for FrameStore<F> {
    fn drop(&mut self) {
        self.frames.release();
    }
}

impl<F: Frames, const WORDS: usize> TphtStore<WORDS> for FrameStore<F> {
    fn empty_home(blocks: usize) -> Result<Self, TphtError> {
        ds::tpht::index_bits(blocks)?;
        let headers = blocks
            .checked_mul(core::mem::size_of::<TphtBucketHeader>())
            .ok_or(TphtError::NoMemory)?;
        let arena = blocks
            .checked_mul(HOME_SLOTS)
            .and_then(|slots| slots.checked_mul(WORDS))
            .and_then(|words| words.checked_mul(core::mem::size_of::<AtomicU64>()))
            .ok_or(TphtError::NoMemory)?;
        Self::build(blocks, 0, [headers, arena])
    }

    fn empty_overflow(blocks: usize, banks: usize) -> Result<Self, TphtError> {
        ds::tpht::index_bits(blocks)?;
        if banks == 0 {
            return Err(TphtError::BadBlockCount);
        }
        assert_eq!(
            PAGE_SIZE_4K % store_bank_layout::<WORDS>().node,
            0,
            "an overflow node never straddles two frames"
        );
        let heads = blocks
            .checked_mul(core::mem::size_of::<AtomicU16>())
            .ok_or(TphtError::NoMemory)?;
        let bank_bytes = Self::bank_stride::<WORDS>()
            .checked_mul(banks)
            .ok_or(TphtError::NoMemory)?;
        let store = Self::build(blocks, banks, [heads, bank_bytes])?;
        // An all-zero frame names node 0 of a chain; the chain-end marker
        // is what an empty chain holds.
        for block in 0..blocks {
            <Self as TphtStore<WORDS>>::chain_head(&store, block).store(CHAIN_END, Ordering::Relaxed);
        }
        Ok(store)
    }

    fn blocks(&self) -> usize {
        self.blocks
    }

    fn banks(&self) -> usize {
        self.banks
    }

    fn header(&self, block: usize) -> &TphtBucketHeader {
        assert!(block < self.blocks, "header {block} of a store with {} blocks", self.blocks);
        self.at(0, block * core::mem::size_of::<TphtBucketHeader>())
    }

    fn slot(&self, slot: usize) -> &[AtomicU64; WORDS] {
        assert!(slot < self.blocks * HOME_SLOTS, "slot {slot} of a store with {} blocks", self.blocks);
        self.at(1, slot * WORDS * 8)
    }

    fn chain_head(&self, block: usize) -> &AtomicU16 {
        assert!(block < self.blocks, "chain head {block} of a store with {} blocks", self.blocks);
        self.at(0, block * 2)
    }

    fn node(&self, bank: usize, index: usize) -> &OverflowNode<WORDS> {
        let layout = store_bank_layout::<WORDS>();
        assert!(
            bank < self.banks && index < layout.nodes,
            "node {index} of bank {bank} in a store with {} banks",
            self.banks
        );
        self.at(1, bank * Self::bank_stride::<WORDS>() + index * layout.node)
    }

    fn bank_used(&self, bank: usize) -> &AtomicUsize {
        self.bank_word::<WORDS>(bank, store_bank_layout::<WORDS>().used_at)
    }

    fn bank_cursor(&self, bank: usize) -> &AtomicUsize {
        self.bank_word::<WORDS>(bank, store_bank_layout::<WORDS>().cursor_at)
    }
}

/// Heap pages standing in for frames, for this crate's tests (and, by
/// `#[cfg(test)]`, only for them).
#[cfg(test)]
pub(crate) mod test_frames {
    use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};

    use super::{Frames, NoFrame, PAGE_SIZE_4K};

    /// A page: 4 KiB, aligned to 4 KiB, as a frame is.
    fn page_layout() -> Layout {
        Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).expect("a page's layout")
    }

    thread_local! {
        /// Frames this thread has taken and not given back.  A frame may
        /// be given back on another thread than it was taken (a table one
        /// thread built is dropped by another), so the count saturates at
        /// zero rather than fail.
        static OUT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
        /// The most this thread may hold at once.
        static BUDGET: core::cell::Cell<usize> = const { core::cell::Cell::new(usize::MAX) };
    }

    /// Page-sized, page-aligned heap allocations; the address is the
    /// pointer.
    pub(crate) struct HeapFrames;

    // SAFETY: `take` hands out a zeroed allocation that nobody else
    // reaches until `give` rebuilds the box and drops it; `at` is that
    // allocation's address, valid and exclusively held meanwhile.
    unsafe impl Frames for HeapFrames {
        fn take() -> Result<u64, NoFrame> {
            if OUT.with(core::cell::Cell::get) >= BUDGET.with(core::cell::Cell::get) {
                return Err(NoFrame);
            }
            // SAFETY: the layout is non-zero (a constant 4 KiB).
            let page = unsafe { alloc(page_layout()) };
            if page.is_null() {
                handle_alloc_error(page_layout())
            }
            // SAFETY: `page` is `PAGE_SIZE_4K` bytes just allocated, as
            // the layout says.
            unsafe { page.write_bytes(0, PAGE_SIZE_4K) };
            OUT.with(|out| out.set(out.get() + 1));
            Ok(page as u64)
        }

        fn give(pa: u64) {
            // SAFETY: `pa` came from `take`'s `alloc` with this layout,
            // and is given back once here.
            unsafe { dealloc(pa as *mut u8, page_layout()) };
            OUT.with(|out| out.set(out.get().saturating_sub(1)));
        }

        fn at(pa: u64) -> *mut u8 {
            pa as *mut u8
        }
    }

    /// Frames this thread has taken and not given back.
    pub(crate) fn outstanding() -> usize {
        OUT.with(core::cell::Cell::get)
    }

    /// Let this thread hold at most `frames` at once; `usize::MAX` is
    /// without limit.  A test that sets it restores it.
    pub(crate) fn budget(frames: usize) {
        BUDGET.with(|budget| budget.set(frames));
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};

    use ds::tpht::TphtError;
    use ds::tpht::flattened::TphtBucketHeader;
    use ds::tpht::store::{BoxedStore, OverflowNode, TphtStore, bank_layout, home_layout, overflow_layout};

    use super::test_frames::{HeapFrames, budget, outstanding};
    use super::{CHAIN_END, FrameStore, PAGE_SIZE_4K};

    type Store = FrameStore<HeapFrames>;

    /// A store through the trait, for two-word values as every kernel
    /// table has them.
    fn two(store: &Store) -> &dyn TphtStore<2> {
        store
    }

    /// Four-word and eight-word values get the geometric spine: their
    /// compact overflow nodes (40 and 72 bytes) are padded to 64 and 128 so
    /// every node fits wholly inside one frame, and the frames still come
    /// back on drop.
    #[test]
    fn four_and_eight_word_values_use_the_geometric_spine() {
        let before = outstanding();
        assert_eq!(super::node_stride::<2>(), 32, "two-word values keep their compact node");
        assert_eq!(super::node_stride::<4>(), 64, "a 40-byte node pads to 64");
        assert_eq!(super::node_stride::<8>(), 128, "a 72-byte node pads to 128");

        let four = <Store as TphtStore<4>>::empty_home(64).unwrap();
        let (_, arena) = home_layout::<4>(64);
        assert_eq!(arena, 64 * 16 * 4 * 8, "16 four-word slots a block");
        assert_eq!(
            four.held(),
            1 + arena.div_ceil(PAGE_SIZE_4K) + 2,
            "home frames plus one mid and one top directory frame"
        );
        for slot in 0..64 * 16 {
            let at = <Store as TphtStore<4>>::slot(&four, slot) as *const _ as usize;
            let offset = at % PAGE_SIZE_4K;
            assert_eq!(offset % 32, 0, "a four-word slot is 32-byte aligned");
            assert!(offset + 32 <= PAGE_SIZE_4K, "slot {slot} does not straddle a frame");
        }
        drop(four);

        let four_overflow = <Store as TphtStore<4>>::empty_overflow(64, 3).unwrap();
        let view: &dyn TphtStore<4> = &four_overflow;
        let layout = super::store_bank_layout::<4>();
        assert_eq!((layout.node, layout.nodes), (64, 255), "the padded four-word bank");
        assert_eq!(four_overflow.held(), 1 + 3 * 4 + 2, "three banks of four frames plus a directory");
        for bank in 0..3 {
            for index in [0usize, 63, 127, 254] {
                let at = view.node(bank, index) as *const _ as usize;
                let offset = at % PAGE_SIZE_4K;
                assert!(offset + 64 <= PAGE_SIZE_4K, "node {index} does not straddle a frame");
            }
        }
        drop(four_overflow);

        let eight = <Store as TphtStore<8>>::empty_home(64).unwrap();
        let (_, arena) = home_layout::<8>(64);
        assert_eq!(arena, 64 * 16 * 8 * 8, "16 eight-word slots a block");
        assert_eq!(
            eight.held(),
            1 + arena.div_ceil(PAGE_SIZE_4K) + 2,
            "home frames plus one mid and one top directory frame"
        );
        for slot in 0..64 * 16 {
            let at = <Store as TphtStore<8>>::slot(&eight, slot) as *const _ as usize;
            let offset = at % PAGE_SIZE_4K;
            assert_eq!(offset % 64, 0, "an eight-word slot is 64-byte aligned");
            assert!(offset + 64 <= PAGE_SIZE_4K, "slot {slot} does not straddle a frame");
        }
        drop(eight);

        let eight_overflow = <Store as TphtStore<8>>::empty_overflow(64, 3).unwrap();
        let view: &dyn TphtStore<8> = &eight_overflow;
        let layout = super::store_bank_layout::<8>();
        assert_eq!((layout.node, layout.nodes), (128, 255), "the padded eight-word bank");
        assert_eq!(eight_overflow.held(), 1 + 3 * 8 + 2, "three banks of eight frames plus a directory");
        for bank in 0..3 {
            for index in [0usize, 63, 127, 254] {
                let at = view.node(bank, index) as *const _ as usize;
                let offset = at % PAGE_SIZE_4K;
                assert!(offset + 128 <= PAGE_SIZE_4K, "node {index} does not straddle a frame");
            }
        }
        drop(eight_overflow);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// The words are where the layout facts put them, the frames come
    /// zeroed, and every one comes back.
    #[test]
    fn the_words_are_where_the_layout_facts_put_them() {
        let before = outstanding();
        let home = <Store as TphtStore<2>>::empty_home(64).unwrap();
        let (headers, arena) = home_layout::<2>(64);
        assert_eq!(headers, 64 * 64, "a 64-byte header a block");
        assert_eq!(arena, 64 * 16 * 2 * 8, "16 two-word slots a block");
        assert_eq!(home.held(), 5, "one frame of headers, four of slots");
        for block in 0..64 {
            let header = two(&home).header(block) as *const TphtBucketHeader;
            assert_eq!(header.addr() % PAGE_SIZE_4K, block * 64, "the headers tile their frame");
        }
        for slot in 0..64 * 16 {
            let words: &[AtomicU64; 2] = two(&home).slot(slot);
            assert!(words.iter().all(|word| word.load(Ordering::Relaxed) == 0), "a frame comes zeroed");
        }
        let boxed = <BoxedStore<2> as TphtStore<2>>::empty_home(64).unwrap();
        assert_eq!((two(&home).blocks(), two(&home).banks()), (boxed.blocks(), boxed.banks()));
        drop(home);
        drop(boxed);
        assert_eq!(outstanding(), before, "every frame comes back");

        let overflow = <Store as TphtStore<2>>::empty_overflow(64, 3).unwrap();
        let view = two(&overflow);
        let layout = bank_layout::<2>();
        assert_eq!(layout.node, 32, "a node of two-word values tiles a frame");
        assert_eq!(PAGE_SIZE_4K % layout.node, 0);
        assert_eq!(overflow_layout(64), 128, "a chain head is two bytes");
        // One frame of chain heads, then three banks of two frames each
        // (255 nodes and two counters do not fill a frame).
        assert_eq!(overflow.held(), 1 + 3 * 2, "frames held");
        for block in 0..64 {
            let head: &AtomicU16 = view.chain_head(block);
            assert_eq!(head.load(Ordering::Relaxed), CHAIN_END, "an empty chain ends at once");
        }
        // Offsets are taken within a frame: heap pages are not neighbours.
        let offset = |node: &OverflowNode<2>| node as *const OverflowNode<2> as usize % PAGE_SIZE_4K;
        for bank in 0..3 {
            assert_eq!(offset(view.node(bank, 0)), 0, "each bank starts on a frame of its own");
            assert_eq!(offset(view.node(bank, 127)), 127 * 32, "128 nodes fill its first frame");
            assert_eq!(offset(view.node(bank, 128)), 0, "the next node starts its second");
            assert_eq!(offset(view.node(bank, 254)), 254 * 32 % PAGE_SIZE_4K, "and the last ends inside it");
            let used: &AtomicUsize = view.bank_used(bank);
            let cursor: &AtomicUsize = view.bank_cursor(bank);
            assert_eq!(used as *const AtomicUsize as usize % PAGE_SIZE_4K, 255 * 32 % PAGE_SIZE_4K, "the counters follow the last node");
            assert_eq!(cursor as *const AtomicUsize as usize % PAGE_SIZE_4K, (255 * 32 + 8) % PAGE_SIZE_4K, "and the cursor the counter");
            assert_eq!((used.load(Ordering::Relaxed), cursor.load(Ordering::Relaxed)), (0, 0));
        }
        drop(overflow);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// Past its inline frames a store finds its frames through directory
    /// frames, and gives all of them back.
    #[test]
    fn a_store_past_its_inline_frames_finds_and_frees_its_frames() {
        let before = outstanding();
        // 1024 blocks: 16 frames of headers, 64 of slots: past the eight
        // inline frames, through one second-level and one top directory
        // frame.
        let store = <Store as TphtStore<2>>::empty_home(1024).unwrap();
        assert_eq!(store.held(), 80 + 1 + 1, "the frames, one second-level and one top directory frame");
        for block in [0, 7, 8, 511, 1023] {
            let header = two(&store).header(block) as *const TphtBucketHeader;
            assert_eq!(header.addr() % 64, 0, "block {block} has its header, aligned");
        }
        for slot in [0usize, 8191] {
            let words: &[AtomicU64; 2] = two(&store).slot(slot);
            assert_eq!(words[1].load(Ordering::Relaxed), 0);
        }
        drop(store);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// A store that cannot be completed takes nothing with it, and says so
    /// with `NoMemory`: with no frame to be had, part-way through a
    /// region, and at a directory frame.
    #[test]
    fn a_store_out_of_frames_comes_back_empty_handed() {
        let before = outstanding();
        // An overflow store of 64 blocks and three banks is seven frames:
        // every smaller budget leaves it unbuilt and nothing taken.
        for limit in 0..7 {
            budget(limit);
            assert_eq!(<Store as TphtStore<2>>::empty_overflow(64, 3).err(), Some(TphtError::NoMemory), "budget {limit}");
            assert_eq!(outstanding(), before, "budget {limit}: nothing stays taken");
        }
        budget(7);
        let overflow = <Store as TphtStore<2>>::empty_overflow(64, 3).unwrap();
        assert_eq!(overflow.held(), 7);
        drop(overflow);
        // A home store of 256 blocks is 20 frames and two directory
        // frames: 8 is one short of the first directory frame, 9 is the
        // directory frame itself refused, 21 one short of the last.
        for limit in [0, 1, 8, 9, 21] {
            budget(limit);
            assert_eq!(<Store as TphtStore<2>>::empty_home(256).err(), Some(TphtError::NoMemory), "budget {limit}");
            assert_eq!(outstanding(), before, "budget {limit}: nothing stays taken");
        }
        budget(22);
        let store = <Store as TphtStore<2>>::empty_home(256).unwrap();
        assert_eq!(store.held(), 22, "20 frames and two directory frames");
        drop(store);
        budget(usize::MAX);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    #[test]
    fn empty_store_validates_block_counts_and_overflow_without_panic() {
        assert_eq!(<Store as TphtStore<2>>::empty_home(0).err(), Some(TphtError::BadBlockCount));
        assert_eq!(<Store as TphtStore<2>>::empty_home(3).err(), Some(TphtError::BadBlockCount));
        assert_eq!(<Store as TphtStore<2>>::empty_overflow(64, 0).err(), Some(TphtError::BadBlockCount));
        assert_eq!(<Store as TphtStore<2>>::empty_overflow(64, usize::MAX).err(), Some(TphtError::NoMemory));
    }
}
