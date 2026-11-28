//! x86_64/src/maplog.rs — a proc's user mappings, keyed by virtual
//! address, on a TPHT that grows with what the proc maps.
//!
//! Every user mapping a proc owns is one record (proc.rs's
//! `MappingRecord`).  The log is a [`GrowingTpht`]: the Flattened TPHT the
//! page cache is built on (`ds::tpht`), in a table that doubles as it
//! fills, one old block at a time.  A record is a two-word value — the
//! page number of the VA, then the frame's physical address in its low 48
//! bits with the segment kind above them.  The page number rides in the
//! value because the table keeps only a 16-bit fingerprint of a key, and
//! it is what lets the log walk itself and move a block.
//!
//! *Memory.*  Every table is frames ([`FrameStore`]): the headers, the
//! value slots, the chain heads and the overflow banks, found through a
//! directory that starts inside the log and goes on in frames of its own.
//! Nothing that grows with what a proc maps comes from the kernel heap.  A
//! small proc's table is 16 home blocks with no overflow banks — two
//! frames.  From 256 blocks on a table has the banks and doubles at 85% of
//! its home capacity.  Measured on the host (2026-11-28, a record is one
//! 4 KiB page): a proc mapping 65,536 pages scattered over the user half
//! holds 3.2 MiB of table where the radix tree this replaces held 458 MiB;
//! a proc mapping 1 GiB contiguous holds 12.8 MiB where the tree held
//! 2 MiB.  The one thing on the heap is the descriptor of a table (about
//! 350 bytes, one or two per proc): it does not grow with what is mapped.
//!
//! *Who touches a log, and how.*  Two CPUs may touch one log at once: the
//! proc's own CPU; `brk` on any CPU, which records the pages it maps for an
//! RFMEM sibling in the sibling's log; and the evictor on any CPU, which
//! reads a record by address and removes it.  The rule the log keeps:
//!
//! - *Reads are lock-free.*  A lookup (every page fault asks "is this page
//!   mapped?") and a removal take no lock beyond a home block's seqlock and
//!   hold a reader ticket ([`MappingLog::readers`]).  The fork's walk of the
//!   parent's log takes `PROC_TABLE` for one moment, to put the walking
//!   flag up and read the structure together, and holds no lock while it
//!   runs.
//! - *Inserts and every structural step run under `PROC_TABLE`.*  The next
//!   table is built before the lock is taken, since no frame may be taken
//!   under it (the frame allocator runs the evictor, which takes the lock).
//!   `brk`'s inserts into a sibling's log go through the same
//!   [`MappingLog::insert`], so they are safe from any CPU.
//! - *A replaced table is freed once no reader can be in it.*  The step
//!   that empties a table hands it back, and it is dropped after the
//!   critical section, when no reader ticket is out.  A ticket is taken
//!   before anything of the structure is read, and the table is out of the
//!   structure before tickets are counted (a `fence(SeqCst)` on each
//!   side): a reader is either counted, or reads a structure the table is
//!   not in.
//! - *No step runs under a walk.*  A walk runs on the structure it read,
//!   so the tables it named must stay where they were until it is over.
//!   The flag and the reading go up together under `PROC_TABLE`, and a
//!   step looks for the flag under the same lock: a step is finished before
//!   the walk reads, or held off until the walk is over.  Looked for
//!   outside the lock, a step could pass a walk's flag by a moment and then
//!   move or free a table under the walk.  Held off, the step lets go of
//!   the lock (a walk's callback takes frames, and the frame allocator runs
//!   the evictor, which takes it) and is tried again.  The owner never
//!   steps on its own log while it walks it.
//!
//! A lookup cannot miss a page that is mapped: the structure (which table
//! holds which blocks) has its own seqlock in [`GrowingTpht`], and a lookup
//! that saw a step run while it read starts again, so a block moved under a
//! lookup is never taken for an absent key.  A record is published last —
//! the leaf goes into the page table first — so a record always names a
//! page that is mapped.
//!
//! *Records come back in the table's order, not address order.*  Nothing
//! needs address order: exit, exec and the fork unwind walk a log they own
//! outright, and the fork's copy walk visits every record once.

use core::hint::spin_loop;
use core::sync::atomic::fence;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};

use port::mem::PAGE_SIZE_4K;
use port::mcslock::LockNode;
use port::tpht::{
    CHAIN_END, Growth, GrowingTpht, HOME_SLOTS, Insert, OverflowNode, Table, TphtBucketHeader, TphtError,
    TphtStore, bank_layout, home_layout, overflow_layout,
};

use crate::proc::{MappingRecord, SegKind, alloc_phys_page, free_phys_page, phys_ptr_mut, PROC_TABLE};

/// A record's frame is its low 48 bits; the segment kind sits above them.
const PA_MASK: u64 = 0x0000_ffff_ffff_ffff;
const KIND_SHIFT: u64 = 48;
/// The user half: 128 TiB of virtual address.
const USER_VA_LIMIT: usize = 1 << 47;
const NO_FRAME: &str = "mapping log: no page for the table";
/// Words in a record's value: the page number, then the frame and kind.
const WORDS: usize = 2;
/// Frames a store names without a directory frame of its own.
const INLINE_FRAMES: usize = 8;
/// Top directory frames at most.  Each names 512 second-level frames, and
/// each of those 512 frames, so a store may hold 1,048,576 frames: 4 GiB
/// of table, some 80 million records.
const TOP_FRAMES: usize = 4;
const DIRECTORY_ENTRIES: usize = PAGE_SIZE_4K / core::mem::size_of::<u64>();

/// A reference to the `T` at `offset` in the frame at physical address
/// `pa`, through the kernel's alias of that frame.
fn frame_ref<'a, T>(pa: u64, offset: usize) -> &'a T {
    debug_assert!(
        offset.is_multiple_of(core::mem::align_of::<T>())
            && offset + core::mem::size_of::<T>() <= PAGE_SIZE_4K,
        "{} at {offset:#x} of a frame does not fit whole and aligned",
        core::any::type_name::<T>()
    );
    let frame = phys_ptr_mut(pa);
    // SAFETY: `pa` is a frame a log allocated through the seam and still
    // holds, so the kernel alias of it (`phys_ptr_mut`: the KZERO window
    // below 1 GiB, the direct map above) is mapped for `PAGE_SIZE_4K` bytes,
    // and `offset` places `T` wholly inside it, aligned.  The frame was
    // zeroed when allocated and every type it holds here is made of atomics
    // and plain integers, for which all-zero is a valid value; from then on
    // every field a second CPU can reach is an atomic, reached through the
    // same alias on every CPU.
    unsafe { &*(frame.add(offset) as *const T) }
}

/// The frames of one store, in order, found in constant time: the first
/// few inline, the rest through directory frames.
struct FrameDir {
    /// The first frames: no other memory is used while they suffice.
    inline: [u64; INLINE_FRAMES],
    /// Top directory frames (0 = none yet).  Each holds
    /// [`DIRECTORY_ENTRIES`] second-level directory frames, and each of
    /// those [`DIRECTORY_ENTRIES`] frame addresses.
    top: [u64; TOP_FRAMES],
    /// Frames named in all.
    count: usize,
}

impl FrameDir {
    const fn new() -> Self {
        Self { inline: [0; INLINE_FRAMES], top: [0; TOP_FRAMES], count: 0 }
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
        let mid = frame_ref::<AtomicU64>(top, ((past >> 9) & (DIRECTORY_ENTRIES - 1)) * 8).load(Ordering::Relaxed);
        debug_assert!(mid != 0, "a named frame has a second-level directory");
        frame_ref::<AtomicU64>(mid, (past & (DIRECTORY_ENTRIES - 1)) * 8).load(Ordering::Relaxed)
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
        assert!(past < DIRECTORY_ENTRIES * DIRECTORY_ENTRIES * TOP_FRAMES, "a store past its directory");
        if self.top[past >> 18] == 0 {
            self.top[past >> 18] = alloc_phys_page().map_err(|_| TphtError::NoMemory)?;
        }
        let mid_slot = ((past >> 9) & (DIRECTORY_ENTRIES - 1)) * 8;
        let mid = frame_ref::<AtomicU64>(self.top[past >> 18], mid_slot);
        if mid.load(Ordering::Relaxed) == 0 {
            mid.store(alloc_phys_page().map_err(|_| TphtError::NoMemory)?, Ordering::Relaxed);
        }
        frame_ref::<AtomicU64>(mid.load(Ordering::Relaxed), (past & (DIRECTORY_ENTRIES - 1)) * 8)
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
            free_phys_page(self.get(index));
        }
        let mids = self.count.saturating_sub(INLINE_FRAMES).div_ceil(DIRECTORY_ENTRIES);
        for &top in self.top.iter() {
            if top == 0 {
                continue;
            }
            for slot in 0..mids.min(DIRECTORY_ENTRIES) {
                let mid = frame_ref::<AtomicU64>(top, slot * 8).load(Ordering::Relaxed);
                if mid != 0 {
                    free_phys_page(mid);
                }
            }
            free_phys_page(top);
        }
        *self = FrameDir::new();
    }
}

/// A TPHT's words in frames: a home store's headers and value slots, or an
/// overflow store's chain heads and banks.
struct FrameStore {
    frames: FrameDir,
    blocks: usize,
    banks: usize,
    /// Per region: the frame it starts at, and its bytes.
    regions: [(usize, usize); 2],
}

impl FrameStore {
    /// An empty store whose two regions hold `bytes` each, in `blocks`
    /// home blocks and `banks` banks (none for a home store).  Every frame
    /// comes back if one cannot be had.
    fn build(blocks: usize, banks: usize, bytes: [usize; 2]) -> Result<Self, TphtError> {
        let mut frames = FrameDir::new();
        let mut regions = [(0usize, 0usize); 2];
        for (region, &len) in bytes.iter().enumerate() {
            regions[region] = (frames.count, len);
            for _ in 0..len.div_ceil(PAGE_SIZE_4K) {
                let taken = match alloc_phys_page() {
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
                    free_phys_page(taken);
                    frames.release();
                    return Err(TphtError::NoMemory);
                }
            }
        }
        Ok(Self { frames, blocks, banks, regions })
    }

    /// The `T` at byte `at` of `region`.  Nothing a region holds straddles
    /// two frames: the byte offset is a multiple of the thing's size, and a
    /// frame is too.
    fn at<T>(&self, region: usize, at: usize) -> &T {
        let (start, len) = self.regions[region];
        debug_assert!(
            at + core::mem::size_of::<T>() <= len,
            "{} at {at:#x} is outside its region",
            core::any::type_name::<T>()
        );
        let frame = start + at / PAGE_SIZE_4K;
        frame_ref::<T>(self.frames.get(frame), at % PAGE_SIZE_4K)
    }

    /// Frames held, the directory's own included (tests).
    #[cfg(test)]
    fn held(&self) -> usize {
        self.frames.held()
    }
}

impl Drop for FrameStore {
    fn drop(&mut self) {
        self.frames.release();
    }
}

impl TphtStore<WORDS> for FrameStore {
    fn empty_home(blocks: usize) -> Result<Self, TphtError> {
        let (headers, arena) = home_layout::<WORDS>(blocks);
        Self::build(blocks, 0, [headers, arena])
    }

    fn empty_overflow(blocks: usize, banks: usize) -> Result<Self, TphtError> {
        assert_eq!(PAGE_SIZE_4K % bank_layout::<WORDS>().node, 0, "an overflow node never straddles two frames");
        let store = Self::build(blocks, banks, [overflow_layout(blocks), Self::bank_stride() * banks])?;
        // An all-zero frame names node 0 of a chain; the chain-end marker
        // is what an empty chain holds.
        for block in 0..blocks {
            store.chain_head(block).store(CHAIN_END, Ordering::Relaxed);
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
        let layout = bank_layout::<WORDS>();
        assert!(bank < self.banks && index < layout.nodes, "node {index} of bank {bank} in a store with {} banks", self.banks);
        self.at(1, bank * Self::bank_stride() + index * layout.node)
    }

    fn bank_used(&self, bank: usize) -> &AtomicUsize {
        self.bank_word(bank, bank_layout::<WORDS>().used_at)
    }

    fn bank_cursor(&self, bank: usize) -> &AtomicUsize {
        self.bank_word(bank, bank_layout::<WORDS>().cursor_at)
    }
}

impl FrameStore {
    /// Each bank starts on a frame of its own, so its nodes (which tile a
    /// frame) and its two counters never straddle two.
    fn bank_stride() -> usize {
        bank_layout::<WORDS>().bytes.div_ceil(PAGE_SIZE_4K) * PAGE_SIZE_4K
    }

    fn bank_word(&self, bank: usize, at: usize) -> &AtomicUsize {
        assert!(bank < self.banks, "bank {bank} of a store with {} banks", self.banks);
        self.at(1, bank * Self::bank_stride() + at)
    }
}

/// A proc's user mappings, by page.
pub struct MappingLog {
    table: GrowingTpht<WORDS, FrameStore>,
    /// Reader tickets out: lock-free lookups and removals in the table
    /// right now, on any CPU.  A replaced table is freed only at zero.
    readers: AtomicUsize,
    /// Set while the owner walks the log: no other CPU may step on the
    /// structure until the walk is over.
    walking: AtomicBool,
}

/// Reader tickets held back by a step until a walk ended (tests).
#[cfg(test)]
static STEPS_HELD_OFF: AtomicUsize = AtomicUsize::new(0);

/// The log was taken between the look for its table and the place: back to
/// the top of the insert, where the table is built outside the lock.
const TAKEN: &str = "mapping log: taken under the insert";

/// A reader ticket: taken by every lock-free lookup and removal.
struct Reader<'a>(&'a MappingLog);

impl<'a> Reader<'a> {
    fn enter(log: &'a MappingLog) -> Self {
        log.readers.fetch_add(1, Ordering::SeqCst);
        // The ticket is out before anything of the structure is read: the
        // other side of the fence in `wait_for_readers`.
        fence(Ordering::SeqCst);
        Self(log)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        self.0.readers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The walking flag, cleared when the walk ends or unwinds.
struct Walking<'a>(&'a MappingLog);

impl<'a> Walking<'a> {
    fn enter(log: &'a MappingLog) -> Self {
        log.walking.store(true, Ordering::SeqCst);
        Self(log)
    }
}

impl Drop for Walking<'_> {
    fn drop(&mut self) {
        self.0.walking.store(false, Ordering::Release);
    }
}

/// The segment kinds' codes inside a record.
fn kind_code(kind: SegKind) -> u64 {
    match kind {
        SegKind::Text => 0,
        SegKind::Data => 1,
        SegKind::Bss => 2,
        SegKind::Stack => 3,
        SegKind::Tos => 4,
    }
}

fn kind_of(code: u64) -> SegKind {
    match code {
        0 => SegKind::Text,
        1 => SegKind::Data,
        2 => SegKind::Bss,
        3 => SegKind::Stack,
        _ => SegKind::Tos,
    }
}

/// A record's key: the VA's page number.
fn key_of(page: usize) -> u64 {
    (page >> 12) as u64
}

fn record(page: usize, value: [u64; WORDS]) -> MappingRecord {
    MappingRecord {
        va: page,
        phys: (value[1] & PA_MASK) as usize,
        size: PAGE_SIZE_4K,
        kind: kind_of((value[1] >> KIND_SHIFT) & 7),
    }
}

/// What an insert under the lock came back with.
enum Placed {
    In,
    Room { block: usize, in_new: bool },
}

impl MappingLog {
    pub const fn new() -> MappingLog {
        MappingLog { table: GrowingTpht::new(Growth::LOG), readers: AtomicUsize::new(0), walking: AtomicBool::new(false) }
    }

    /// The number of records (tests).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether the log holds nothing (tests).
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// The record for `va`'s page, if the proc maps it.  Lock-free.
    pub fn get(&self, va: usize) -> Option<MappingRecord> {
        let _reader = Reader::enter(self);
        let page = va & !(PAGE_SIZE_4K - 1);
        self.table.lookup(key_of(page)).map(|value| record(page, value))
    }

    /// Forget the record for `va`'s page; the record is returned.  Lock-free.
    pub fn remove(&self, va: usize) -> Option<MappingRecord> {
        let _reader = Reader::enter(self);
        let page = va & !(PAGE_SIZE_4K - 1);
        let record = self.table.lookup(key_of(page)).map(|value| record(page, value));
        self.table.remove(key_of(page));
        record
    }

    /// Record that `va`'s page maps `phys` as `kind`, replacing any record
    /// the page already has.  Fails only when a frame for the table cannot
    /// be had: the records are unchanged then.
    ///
    /// Safe from any CPU: the insert and every step on the structure run
    /// under `PROC_TABLE`, and the next table is built before the lock.
    pub fn insert(&mut self, va: usize, phys: usize, kind: SegKind) -> Result<(), &'static str> {
        debug_assert!(va < USER_VA_LIMIT && va & (PAGE_SIZE_4K - 1) == 0, "mapping log: {va:#x} is not a user page");
        debug_assert!(phys < 1usize << 48, "mapping log: {phys:#x} does not fit a record");
        let key = key_of(va);
        let value = [key, (phys as u64) & PA_MASK | (kind_code(kind) << KIND_SHIFT)];
        loop {
            if self.table.needs_table() {
                // Built before the lock: no frame may be taken under it.
                let first = self.table.build_first().map_err(|_| NO_FRAME)?;
                drop(Self::held(|| self.table.install_first(first)));
            }
            match Self::held(|| self.place(key, value)) {
                Ok(Placed::In) => break,
                Ok(Placed::Room { block, in_new }) => {
                    if in_new {
                        let walking = &self.walking;
                        Self::release(&self.readers, Self::stepped(walking, || self.table.finish()));
                    }
                    if self.table.replacing() {
                        // The block is one of the old table's own.
                        let walking = &self.walking;
                        Self::release(&self.readers, Self::stepped(walking, || self.table.move_to(block)));
                    } else {
                        let mut next = Some(self.table.build_next().map_err(|_| NO_FRAME)?);
                        let walking = &self.walking;
                        let back = Self::stepped(walking, || {
                            // A step runs its closure once, on the round that is not held off.
                            let next = next.take().expect("the next table is still to be installed");
                            self.table.replace_with(next, block)
                        });
                        Self::release(&self.readers, back.unused);
                        Self::release(&self.readers, back.replaced);
                    }
                }
                Err(TAKEN) => continue,
                Err(reason) => return Err(reason),
            }
        }
        if self.table.step_due() {
            let walking = &self.walking;
            Self::release(&self.readers, Self::stepped(walking, || self.table.step()));
        }
        Ok(())
    }

    /// Call `f` for every record, once each.  The owner's walk: while it
    /// runs no other CPU steps on the structure.  Records come in the
    /// table's order, not address order.  Not under `PROC_TABLE`: the walk
    /// takes that lock itself, for its first moment.
    pub fn for_each(&self, mut f: impl FnMut(MappingRecord)) {
        // The flag and the reading of the structure go up together under
        // `PROC_TABLE`, the lock a step holds when it looks for the flag:
        // every step is on one side or the other of this, finished before
        // the reading or held off until the walk is over.  The walk itself
        // holds no lock: its callback takes frames, and the frame allocator
        // runs the evictor, which takes this one.
        let (walking, snapshot) = Self::held(|| {
            let walking = Walking::enter(self);
            (walking, self.table.snapshot())
        });
        snapshot.walk(|key, value| f(record((key << 12) as usize, value)));
        drop(walking);
    }

    /// Forget every record; the frames go back to the allocator.  For the
    /// owner, with nothing else live on the log.  Exit and exec take the
    /// log instead; this is the tests' way to an empty log.
    #[cfg(test)]
    pub fn clear(&mut self) {
        let taken = Self::held(|| core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
        Self::wait_for_readers(&self.readers);
        drop(taken);
    }

    /// Take every record off the log, leaving it empty; the frames go back
    /// when the taken log drops.  The owner's: a reader on another CPU
    /// finds the log empty from the moment this returns.
    pub fn take(&mut self) -> MappingLog {
        let taken = Self::held(|| core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
        fence(Ordering::SeqCst);
        MappingLog { table: taken, readers: AtomicUsize::new(0), walking: AtomicBool::new(false) }
    }

    /// Frames held, the directory's own included (tests).
    #[cfg(test)]
    pub(crate) fn frames_held(&self) -> usize {
        let mut held = 0;
        self.table.each_store(&mut |store: &FrameStore| held += store.held());
        held
    }

    /// Run `f` under `PROC_TABLE` (Rank 50), with nothing else held: the
    /// order is ascending to `PAGE_ALLOC`, and the evictor, which holds
    /// the lock, reads and removes without stepping.
    fn held<R>(f: impl FnOnce() -> R) -> R {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let value = f();
        drop(table);
        value
    }

    /// Run one structural step under `PROC_TABLE`, unless the owner is
    /// walking the log: a walk runs on the structure it read, and the
    /// tables it read must stay where they were until it is over.  The flag
    /// is looked at under the lock, the lock a walk holds while it puts the
    /// flag up and reads the structure, so a step is never between the two.
    /// Held off, the lock is let go (a walk's callback takes frames, and
    /// the frame allocator runs the evictor, which takes it) and the step
    /// is tried again once the walk is over.
    fn stepped<R>(walking: &AtomicBool, mut f: impl FnMut() -> R) -> R {
        loop {
            let stepped = Self::held(|| {
                let walking_now = walking.load(Ordering::Acquire);
                #[cfg(test)]
                if walking_now {
                    STEPS_HELD_OFF.fetch_add(1, Ordering::SeqCst);
                }
                if walking_now { None } else { Some(f()) }
            });
            if let Some(value) = stepped {
                return value;
            }
            while walking.load(Ordering::Acquire) {
                spin_loop();
            }
        }
    }

    /// Free a table the structure no longer reaches, once no lock-free
    /// reader can be in it.  Outside the critical section: the frames go
    /// back by the hundred, and the lock is not held for that.
    fn release(readers: &AtomicUsize, table: Option<Table<WORDS, FrameStore>>) {
        if table.is_some() {
            Self::wait_for_readers(readers);
        }
        drop(table);
    }

    fn wait_for_readers(readers: &AtomicUsize) {
        // Before any ticket is counted, everything the critical section
        // wrote is visible, the table's leaving of the structure included;
        // and a reader's ticket is visible before it reads the structure
        // (`Reader::enter`).  So a reader is one or the other: counted
        // here, or reading a structure the table is not in.
        fence(Ordering::SeqCst);
        while readers.load(Ordering::Acquire) != 0 {
            spin_loop();
        }
    }

    /// Put the entry in under the lock, replacing any record the page has.
    /// Nothing in here takes a frame: a log found without its table was
    /// taken since the caller looked, and its first table is built outside.
    fn place(&mut self, key: u64, value: [u64; WORDS]) -> Result<Placed, &'static str> {
        if self.table.needs_table() {
            return Err(TAKEN);
        }
        if self.table.lookup(key).is_some() {
            self.table.remove(key);
        }
        match self.table.insert(key, value) {
            Ok(Insert::Done) => Ok(Placed::In),
            Ok(Insert::Replace { block, in_new }) => Ok(Placed::Room { block, in_new }),
            Err(TphtError::NoMemory) => Err(NO_FRAME),
            Err(TphtError::Exists) => Err("mapping log: the page is recorded twice"),
            Err(TphtError::BadBlockCount) => Err("mapping log: the table cannot double again"),
            Err(TphtError::HomeFull | TphtError::BanksFull) => unreachable!("a full block asks for room"),
        }
    }
}

impl Default for MappingLog {
    fn default() -> MappingLog {
        MappingLog::new()
    }
}

impl Drop for MappingLog {
    /// The frames go back with the log.  Whoever drops a log has it alone:
    /// exit and exec take it under `PROC_TABLE`, and the fork's unwind
    /// holds the child before anyone else can reach it.
    fn drop(&mut self) {
        drop(core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
    }
}

impl core::fmt::Debug for MappingLog {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MappingLog")
            .field("records", &self.table.len())
            .field("blocks", &self.table.blocks())
            .field("replacing", &self.table.replacing())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::frames_outstanding;
    use std::sync::Arc;

    const K: usize = PAGE_SIZE_4K;
    const TOP: usize = (1 << 47) - K;

    /// A "frame" from the host-test seam: a real page, its address the PA.
    fn frame(n: usize) -> usize {
        0x1000 * n + 0x10_0000
    }

    /// A deterministic pseudo-random VA page in the user half.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn page(&mut self) -> usize {
            (self.next() % ((1u64 << 47) / K as u64)) as usize * K
        }
    }

    #[test]
    fn an_empty_log_holds_no_frame_and_answers_nothing() {
        let before = frames_outstanding();
        let mut log = MappingLog::new();
        assert_eq!(log.len(), 0);
        assert!(log.is_empty());
        assert!(log.get(0x2000).is_none());
        assert!(log.remove(0x2000).is_none());
        assert_eq!(log.frames_held(), 0, "no frame until the first record");
        let mut seen = 0;
        log.for_each(|_rec| seen += 1);
        assert_eq!(seen, 0);
        drop(log);
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn a_record_round_trips_with_every_segment_kind() {
        let before = frames_outstanding();
        let kinds = [SegKind::Text, SegKind::Data, SegKind::Bss, SegKind::Stack, SegKind::Tos];
        for (i, kind) in kinds.iter().enumerate() {
            let mut log = MappingLog::new();
            let va = 0x20_0000 + i * K;
            log.insert(va, frame(i + 1), *kind).expect("insert");
            assert_eq!(log.len(), 1);
            assert_eq!(log.get(va), Some(MappingRecord { va, phys: frame(i + 1), size: K, kind: *kind }));
            assert_eq!(log.frames_held(), 2, "a small table is two frames");
            drop(log);
        }
        assert_eq!(frames_outstanding(), before, "every frame comes back");
    }

    #[test]
    fn lookup_rounds_down_to_the_page() {
        let mut log = MappingLog::new();
        log.insert(0x7fff_ffff_f000, 0x1234_5000, SegKind::Stack).expect("insert");
        assert_eq!(log.get(0x7fff_ffff_f123).map(|r| r.va), Some(0x7fff_ffff_f000));
        assert_eq!(log.get(0x7fff_ffff_f000).map(|r| r.phys), Some(0x1234_5000));
        assert!(log.get(0x7fff_ffff_e000).is_none(), "the page below it is not mapped");
        assert!(log.get(0).is_none());
    }

    #[test]
    fn a_walk_meets_every_record_once_without_address_order() {
        let mut log = MappingLog::new();
        // The root's far corners and two leaves of one gibibyte, as the
        // old test's, scattered enough that no walk order is likely to
        // sort them.
        let scattered = [TOP, 0x2000_0000 + 700 * K, 0x2000_0000 + K, 0x20_0000, 0x2000_0000, 0x1_0000_0000, 0x7ffe_0000_0000 + 5 * K];
        for (i, &va) in scattered.iter().enumerate() {
            log.insert(va, frame(i + 1), SegKind::Bss).expect("insert");
        }
        let mut seen: Vec<MappingRecord> = Vec::new();
        log.for_each(|rec| {
            assert!(log.walking.load(Ordering::Acquire), "a walk holds its flag while it runs");
            seen.push(rec);
        });
        seen.sort_by_key(|rec| rec.va);
        let mut want: Vec<MappingRecord> =
            scattered.iter().enumerate().map(|(i, &va)| MappingRecord { va, phys: frame(i + 1), size: K, kind: SegKind::Bss }).collect();
        want.sort_by_key(|rec| rec.va);
        assert_eq!(seen, want);
        assert_eq!(log.len(), scattered.len());
    }

    #[test]
    fn recording_the_same_page_again_replaces_its_record() {
        let mut log = MappingLog::new();
        log.insert(0x400_000, frame(1), SegKind::Data).expect("insert");
        log.insert(0x400_000, frame(2), SegKind::Bss).expect("insert");
        assert_eq!(log.len(), 1);
        assert_eq!(log.get(0x400_000).map(|r| (r.phys, r.kind)), Some((frame(2), SegKind::Bss)));
    }

    /// A log grows past every doubling, keeps every record, walks each
    /// once, and gives every frame back.
    #[test]
    fn a_log_grows_across_many_tables_and_keeps_every_record() {
        let before = frames_outstanding();
        let pages = 50_000;
        let mut log = MappingLog::new();
        let mut rng = Rng(0x51);
        let mut want = std::collections::BTreeMap::new();
        for i in 0..pages {
            let va = rng.page();
            log.insert(va, frame(i + 1), SegKind::Data).expect("insert");
            want.insert(va, frame(i + 1));
        }
        assert_eq!(log.len(), want.len());
        assert!(log.table.has_banks(), "past 256 blocks the table has banks");
        // 50,000 records: 4096 blocks hold 65,536 slots, so the table
        // stopped doubling at 76% of them.
        assert_eq!(log.table.blocks(), 4096, "and past several doublings");
        for (&va, &phys) in &want {
            assert_eq!(log.get(va).map(|r| r.phys), Some(phys));
        }
        let mut walked = 0;
        log.for_each(|rec| {
            assert_eq!(want.get(&rec.va), Some(&rec.phys));
            walked += 1;
        });
        assert_eq!(walked, want.len(), "a walk meets every record once");
        // Every other page goes.
        let gone: Vec<usize> = want.keys().step_by(2).copied().collect();
        for &va in &gone {
            assert_eq!(log.remove(va).map(|r| r.va), Some(va));
            want.remove(&va);
        }
        for &va in &gone {
            assert!(log.get(va).is_none());
        }
        assert_eq!(log.len(), want.len());
        let held = log.frames_held();
        drop(log);
        assert_eq!(frames_outstanding(), before, "every frame of {held} comes back");
    }

    /// The point of the table over the radix tree: a page far from every
    /// other costs its slot, not a 4 KiB leaf and the nodes above it.
    #[test]
    fn a_sparse_log_costs_its_slots_not_a_leaf_per_record() {
        let before = frames_outstanding();
        let pages = 2000;
        let mut log = MappingLog::new();
        let mut rng = Rng(0x52);
        let mut seen = std::collections::BTreeSet::new();
        while seen.len() < pages {
            let va = rng.page();
            if seen.insert(va) {
                log.insert(va, frame(seen.len()), SegKind::Data).expect("insert");
            }
        }
        for &va in &seen {
            assert!(log.get(va).is_some());
        }
        // The radix tree held at least three index pages per isolated
        // record (2000 of them: over 6000 frames); the table holds its
        // slots: 2000 records in a few dozen frames.
        assert!(log.frames_held() <= 64, "{} frames for 2000 scattered records", log.frames_held());
        drop(log);
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn removing_an_absent_page_changes_nothing() {
        let mut log = MappingLog::new();
        log.insert(0x20_0000, frame(1), SegKind::Bss).expect("insert");
        let held = log.frames_held();
        assert!(log.remove(0x20_0000 + K).is_none());
        assert!(log.remove(0x1_0000_0000).is_none());
        assert_eq!(log.len(), 1);
        assert_eq!(log.frames_held(), held);
    }

    #[test]
    fn an_owning_walk_holds_the_frames_until_it_ends() {
        let before = frames_outstanding();
        let mut log = MappingLog::new();
        log.insert(0x20_0000, frame(1), SegKind::Bss).expect("insert");
        log.insert(TOP, frame(2), SegKind::Stack).expect("insert");
        assert!(log.frames_held() > 0);
        let mut taken = log.take();
        assert!(log.is_empty(), "the log the proc keeps is empty");
        assert_eq!(log.frames_held(), 0);
        assert!(log.get(0x20_0000).is_none(), "a reader of the proc's log finds nothing");
        let mut seen = 0;
        taken.for_each(|rec| {
            seen += 1;
            assert!(rec.phys == frame(1) || rec.phys == frame(2));
        });
        assert_eq!(seen, 2);
        assert!(taken.len() == 2, "and the taken log still has them until it drops");
        drop(taken);
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn clear_returns_every_frame_and_the_log_takes_records_again() {
        let before = frames_outstanding();
        let mut log = MappingLog::new();
        for i in 0..2000 {
            log.insert(0x20_0000 + i * K, frame(i + 1), SegKind::Data).expect("insert");
        }
        assert!(log.frames_held() > 2);
        log.clear();
        assert_eq!(log.frames_held(), 0);
        assert!(log.is_empty());
        log.insert(0x40_0000, frame(3), SegKind::Data).expect("a cleared log takes records again");
        assert_eq!(log.get(0x40_0000).map(|r| r.phys), Some(frame(3)));
        drop(log);
        assert_eq!(frames_outstanding(), before);
    }

    /// The directory: past the inline frames a store finds its frames
    /// through directory frames, and gives all of them back.
    #[test]
    fn a_store_past_its_inline_frames_finds_and_frees_its_frames() {
        let before = frames_outstanding();
        let mut dir = FrameDir::new();
        let mut pas = Vec::new();
        for i in 0..INLINE_FRAMES + 3 * DIRECTORY_ENTRIES + 5 {
            let pa = alloc_phys_page().expect("a frame");
            dir.push(pa).expect("named");
            pas.push(pa);
        }
        assert_eq!(dir.held(), pas.len() + 4 + 1, "the frames, four second-level and one top directory frame");
        for (i, &pa) in pas.iter().enumerate() {
            assert_eq!(dir.get(i), pa, "frame {i}");
        }
        dir.release();
        assert_eq!(dir.held(), 0);
        assert_eq!(frames_outstanding(), before);
    }

    /// Two procs' logs are independent, and a record moved by one CPU's
    /// insert into a sibling's log (the `brk` arm) is found by the
    /// sibling's own lookup.
    #[test]
    fn an_insert_from_another_cpu_is_found_and_frees_on_drop() {
        let before = frames_outstanding();
        let mut a = MappingLog::new();
        let mut b = MappingLog::new();
        for i in 0..300 {
            a.insert(0x20_0000 + i * K, frame(i + 1), SegKind::Bss).expect("insert");
            // As `brk` does for an RFMEM sibling: the same page in both.
            b.insert(0x20_0000 + i * K, frame(i + 1), SegKind::Bss).expect("insert");
        }
        for i in 0..300 {
            let rec = a.get(0x20_0000 + i * K).expect("a");
            assert_eq!(rec.phys, frame(i + 1));
            assert_eq!(b.get(0x20_0000 + i * K).map(|r| r.phys), Some(frame(i + 1)));
        }
        drop(a);
        assert_eq!(b.len(), 300, "b keeps its records");
        drop(b);
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn a_walk_that_unwinds_clears_the_walking_flag() {
        let mut log = MappingLog::new();
        log.insert(0x20_0000, frame(1), SegKind::Data).expect("insert");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            log.for_each(|_rec| panic!("a walk that unwinds"));
        }));
        assert!(result.is_err());
        assert!(!log.walking.load(Ordering::Acquire), "no step waits on a walk that is over");
    }

    /// A step finds a walk only under the lock, the lock a walk holds while
    /// it puts its flag up and reads the structure: so a step is held off
    /// whole, waits without the lock (a walk's own CPU may take it), and
    /// goes through when the walk is over.
    #[test]
    fn a_step_asked_for_under_a_walk_is_held_off_without_the_lock() {
        let log = Arc::new(MappingLog::new());
        STEPS_HELD_OFF.store(0, Ordering::SeqCst);
        log.walking.store(true, Ordering::SeqCst);
        let stepping = Arc::clone(&log);
        let step = std::thread::spawn(move || MappingLog::stepped(&stepping.walking, || 42));
        // The step found the walk, and did not go through.
        let mut found = false;
        for _ in 0..400 {
            if STEPS_HELD_OFF.load(Ordering::SeqCst) >= 1 {
                found = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(found, "the step found the walk");
        assert!(!step.is_finished(), "no step goes through under a walk");
        // The lock is free while the step waits for the walk.
        let (took, taken) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            MappingLog::held(|| ());
            took.send(()).expect("the taker's channel");
        });
        taken.recv_timeout(std::time::Duration::from_secs(20)).expect("PROC_TABLE is free while a step waits for a walk");
        // The walk is over: the step goes through, once.
        log.walking.store(false, Ordering::SeqCst);
        assert_eq!(step.join().expect("the step's thread"), 42);
        assert_eq!(STEPS_HELD_OFF.load(Ordering::SeqCst), 1, "held off once, then through");
    }

    /// The place under the lock never builds a table: a log found empty
    /// there was taken since the caller looked, and the insert goes back to
    /// the top, where the table is built outside the lock.
    #[test]
    fn a_log_found_empty_under_the_lock_gets_its_table_outside_it() {
        let before = frames_outstanding();
        let mut log = MappingLog::new();
        assert!(log.table.needs_table());
        assert_eq!(log.place(0x20_0000 >> 12, [0x20_0000 >> 12, frame(1) as u64]).err(), Some(TAKEN));
        assert_eq!(log.frames_held(), 0, "nothing was built under the lock");
        // The insert's own way round: looked for outside, built outside, installed inside.
        log.insert(0x20_0000, frame(1), SegKind::Data).expect("insert");
        assert_eq!(log.get(0x20_0000).map(|rec| rec.phys), Some(frame(1)));
        drop(log);
        assert_eq!(frames_outstanding(), before);
    }
}
