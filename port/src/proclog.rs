//! proclog — a process's records by page, on a TPHT that grows, in frames,
//! safe between two CPUs.
//!
//! Every record a process keeps per page of its address space — on x86_64
//! and aarch64, one user mapping: the page, its frame and its segment
//! kind — is one entry of a [`ProcLog`]: a [`GrowingTpht`], the Flattened
//! TPHT the page cache is built on (`ds::tpht`), in a table that doubles
//! as it fills, one old block at a time.  A record is a two-word value: the
//! page's number, then one word of the record's own ([`Record`]).  The page
//! number rides in the value because the table keeps only a 16-bit
//! fingerprint of a key, and it is what lets the log walk itself and move
//! a block.
//!
//! *Memory.*  Every table is frames ([`FrameStore`]): the headers, the
//! value slots, the chain heads and the overflow banks, found through a
//! directory that starts inside the log and goes on in frames of its own.
//! Nothing that grows with what a proc maps comes from the kernel heap.  A
//! small proc's table is 16 home blocks with no overflow banks — two
//! frames.  From 256 blocks on a table has the banks and doubles at 85% of
//! its home capacity.  Measured on the host (2026-11-28, a record is one
//! 4 KiB page): a proc mapping 65,536 pages scattered over the user half
//! holds 3.2 MiB of table where a radix tree held 458 MiB; a proc mapping
//! 1 GiB contiguous holds 12.8 MiB where the tree held 2 MiB.  The one
//! thing on the heap is the descriptor of a table (about 350 bytes, one or
//! two per proc): it does not grow with what is mapped.
//!
//! *Who touches a log, and how.*  Two CPUs may touch one log at once: the
//! proc's own CPU; a syscall on any CPU that records pages in another
//! process's log (`brk`, for an RFMEM sibling); the evictor on any CPU,
//! which reads a record by address and removes it, under the process
//! table's lock; and — for a shared segment's page map (plan 09-05b) —
//! every holder's CPU, placing a page's first appearance.  The rule the log
//! keeps:
//!
//! - *Reads are lock-free.*  A lookup (every page fault asks "is this page
//!   mapped?") and a removal take no lock beyond a home block's seqlock and
//!   hold a reader ticket.  A walk takes the lock for one moment, to put
//!   the walking flag up and read the structure together, and holds no
//!   lock while it runs.
//! - *An insert that finds room is lock-free; every structural step runs
//!   under the lock.*  [`ProcLog::get_or_insert`] places a record on its
//!   home block from any CPU, a reader ticket out — the way a shared
//!   segment's page map takes a page's first appearance (plan 09-05b).  When
//!   the table must change, the steps run under the lock, as they do for
//!   [`ProcLog::insert`], whose placement is under the lock as it always
//!   was.  The next table is built before the lock is taken, since no frame
//!   may be taken under it (the frame allocator runs the evictor, which
//!   takes the lock).
//! - *A replaced table is freed once no reader can be in it.*  The step
//!   that empties a table hands it back, and it is dropped after the
//!   critical section, when no reader ticket is out.  A ticket is taken
//!   before anything of the structure is read, and the table is out of the
//!   structure before tickets are counted (a `fence(SeqCst)` on each
//!   side): a reader is either counted, or reads a structure the table is
//!   not in.
//! - *No step runs under a walk.*  A walk runs on the structure it read,
//!   so the tables it named must stay where they were until it is over.
//!   The flag and the reading go up together under the lock, and a step
//!   looks for the flag under the same lock: a step is finished before the
//!   walk reads, or held off until the walk is over.  Looked for outside
//!   the lock, a step could pass a walk's flag by a moment and then move
//!   or free a table under the walk.  Held off, the step lets go of the
//!   lock (a walk's callback may allocate, and the allocator runs the
//!   evictor, which takes it) and is tried again.  The owner never steps on
//!   its own log while it walks it.
//!
//! A lookup cannot miss a page that is mapped: the structure (which table
//! holds which blocks) has its own seqlock in [`GrowingTpht`], and a lookup
//! that saw a step run while it read starts again, so a block moved under a
//! lookup is never taken for an absent key.  A record is published last —
//! the leaf goes into the page table first — so a record always names a
//! page that is mapped.
//!
//! *Records come back in the table's order, not address order.*  Nothing
//! needs address order: exit, exec and a fork's unwind walk a log they own
//! outright, and a fork's copy walk visits every record once.

use core::hint::spin_loop;
use core::marker::PhantomData;
use core::sync::atomic::fence;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ds::tpht::TphtError;
use ds::tpht::growing::{Growth, GrowingTpht, Insert, Placed as PlacedInTable};

use crate::framestore::{FrameStore, Frames};
use crate::mem::PAGE_SIZE_4K;

/// Words in a record's value: the page's number, then one of the record's own.
const WORDS: usize = 2;
const NO_FRAME: &str = "mapping log: no page for the table";
/// The log was taken between the look for its table and the place: back to
/// the top of the insert, where the table is built outside the lock.
const TAKEN: &str = "mapping log: taken under the insert";

/// A step asked for while a walk was on, and held off (tests).
#[cfg(test)]
static STEPS_HELD_OFF: AtomicUsize = AtomicUsize::new(0);

// Test seam, per thread: armed, the next table an insert builds on that
// thread is preceded, between its building and its installing, by another
// CPU's whole replacement (`ProcLog::another_cpu_replaces_in_the_gap`).
// One-shot.  (A plain comment: rustdoc does not document a macro
// invocation.)
#[cfg(test)]
thread_local! {
    static ANOTHER_CPU_REPLACES_IN_THE_GAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a process keeps for one page of its address space.
pub trait Record: Copy {
    /// The page the record is for, page-aligned.
    fn page(&self) -> usize;
    /// The record as the table's value: its page's number, then one word
    /// of the record's own.
    fn words(&self) -> [u64; WORDS];
    /// The record for the page whose number is `key`, from the value's
    /// other word.
    fn from_words(key: u64, word: u64) -> Self;
}

/// The lock a log's owner changes its structure under: the process
/// table's, so that the evictor, which reads and removes under the same
/// lock, never meets a structure half changed.
pub trait LogLock {
    /// Run `f` under the lock, with nothing else held.
    fn held<R>(f: impl FnOnce() -> R) -> R;
}

/// A process's records, by page.
pub struct ProcLog<R: Record, F: Frames, L: LogLock> {
    table: GrowingTpht<WORDS, FrameStore<F>>,
    /// Reader tickets out: lock-free lookups and removals in the table
    /// right now, on any CPU.  A replaced table is freed only at zero.
    readers: AtomicUsize,
    /// Set while the owner walks the log: no other CPU may step on the
    /// structure until the walk is over.
    walking: AtomicBool,
    kinds: PhantomData<fn() -> (R, L)>,
}

/// A reader ticket: taken by every lock-free lookup and removal.
struct Reader<'a>(&'a AtomicUsize);

impl<'a> Reader<'a> {
    fn enter(readers: &'a AtomicUsize) -> Self {
        readers.fetch_add(1, Ordering::SeqCst);
        // The ticket is out before anything of the structure is read: the
        // other side of the fence in `wait_for_readers`.
        fence(Ordering::SeqCst);
        Self(readers)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The walking flag, held up for as long as a walk runs.
struct Walking<'a>(&'a AtomicBool);

impl<'a> Walking<'a> {
    fn enter(walking: &'a AtomicBool) -> Self {
        walking.store(true, Ordering::SeqCst);
        Self(walking)
    }
}

impl Drop for Walking<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// A page's number: its address's bits above the page.
fn key_of(page: usize) -> u64 {
    (page >> 12) as u64
}

/// What an insert under the lock came back with.
enum Placed {
    In,
    Room { block: usize, in_new: bool },
}

impl<R: Record, F: Frames, L: LogLock> ProcLog<R, F, L> {
    /// An empty log; its first table is built by the first insert.
    pub const fn new() -> Self {
        ProcLog {
            table: GrowingTpht::new(Growth::LOG),
            readers: AtomicUsize::new(0),
            walking: AtomicBool::new(false),
            kinds: PhantomData,
        }
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether the log holds nothing.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// The record for `va`'s page, if the process has one.  Lock-free.
    pub fn get(&self, va: usize) -> Option<R> {
        let _reader = Reader::enter(&self.readers);
        let page = va & !(PAGE_SIZE_4K - 1);
        self.table.lookup(key_of(page)).map(|value| R::from_words(value[0], value[1]))
    }

    /// Forget the record for `va`'s page; the record is returned.  Lock-free.
    pub fn remove(&self, va: usize) -> Option<R> {
        let _reader = Reader::enter(&self.readers);
        let page = va & !(PAGE_SIZE_4K - 1);
        let record = self.table.lookup(key_of(page)).map(|value| R::from_words(value[0], value[1]));
        self.table.remove(key_of(page));
        record
    }

    /// Record `record` for its page, replacing any record the page has.
    /// Fails only when a frame for the table cannot be had: the records
    /// are unchanged then.
    ///
    /// The owner's insert: the placement and every step on the structure
    /// run under the lock, and the next table is built before it.
    pub fn insert(&mut self, record: R) -> Result<(), &'static str> {
        let page = record.page();
        debug_assert!(page & (PAGE_SIZE_4K - 1) == 0, "mapping log: {page:#x} is not a page");
        let key = key_of(page);
        let value = record.words();
        debug_assert_eq!(value[0], key, "a record's first word is its page's number");
        loop {
            if self.table.needs_table() {
                // Built before the lock: no frame may be taken under it.
                let first = self.table.build_first().map_err(|_| NO_FRAME)?;
                drop(L::held(|| self.table.install_first(first)));
            }
            match L::held(|| self.place(key, value)) {
                Ok(Placed::In) => break,
                Ok(Placed::Room { block, in_new }) => self.make_room(block, in_new)?,
                Err(TAKEN) => continue,
                Err(reason) => return Err(reason),
            }
        }
        self.step_if_due();
        Ok(())
    }

    /// The record for `record`'s page: this one, placed now if the page had
    /// none, or the one that was there.  A record is never replaced.
    ///
    /// Lock-free while the table has room: the record goes in on its home
    /// block from any CPU, a reader ticket out.  Where the CPUs race to
    /// place a page, one places it and the others get its record.  When the
    /// table must change, the steps run under the lock as [`Self::insert`]'s
    /// do and the placement is tried again.  Fails only when a frame for a
    /// table cannot be had: the records are unchanged then.
    pub fn get_or_insert(&self, record: R) -> Result<R, &'static str> {
        let page = record.page();
        debug_assert!(page & (PAGE_SIZE_4K - 1) == 0, "mapping log: {page:#x} is not a page");
        let key = key_of(page);
        let value = record.words();
        debug_assert_eq!(value[0], key, "a record's first word is its page's number");
        loop {
            if self.table.needs_table() {
                // Built before the lock: no frame may be taken under it.
                let first = self.table.build_first().map_err(|_| NO_FRAME)?;
                drop(L::held(|| self.table.install_first(first)));
            }
            // The ticket is out for the placement and no longer: a step
            // waits for the readers to leave before it frees a table.
            let placed = {
                let _reader = Reader::enter(&self.readers);
                self.table.insert_in_place(key, value)
            };
            match placed {
                Ok(PlacedInTable::Now) => {
                    self.step_if_due();
                    return Ok(record);
                }
                Ok(PlacedInTable::There(existing)) => return Ok(R::from_words(key, existing[1])),
                Ok(PlacedInTable::Full { block, in_new }) => self.make_room(block, in_new)?,
                Ok(PlacedInTable::Evict { .. }) => unreachable!("a log has no cap: never Evict"),
                Err(TphtError::NoMemory) => return Err(NO_FRAME),
                Err(TphtError::BadBlockCount) => return Err("mapping log: the table cannot double again"),
                Err(TphtError::Exists) => unreachable!("a placement answers There for a key that is present"),
                Err(TphtError::HomeFull | TphtError::BanksFull) => unreachable!("a full block asks for room"),
            }
        }
    }

    /// Make room for an entry whose home block is `block`, in the old
    /// table's numbering unless a replacement is on and the entry is headed
    /// for the new one (`in_new`), in which case that replacement is
    /// finished first.  The steps run under the lock, each table built
    /// before it.
    fn make_room(&self, block: usize, in_new: bool) -> Result<(), &'static str> {
        if in_new {
            let walking = &self.walking;
            Self::release(&self.readers, Self::stepped(walking, || self.table.finish()));
        }
        // The next table is built before the lock, and in that time the
        // table it was doubled from may be replaced whole by another CPU.
        // It goes in only while it is still the double of the one it finds;
        // otherwise it comes back unused and is built again, from the table
        // that is there.
        loop {
            if self.table.replacing() {
                // The block is one of the old table's own.
                let walking = &self.walking;
                Self::release(&self.readers, Self::stepped(walking, || self.table.move_to(block)));
                break;
            }
            let mut next = Some(self.table.build_next().map_err(|_| NO_FRAME)?);
            #[cfg(test)]
            self.another_cpu_replaces_in_the_gap();
            let walking = &self.walking;
            let mut unused = None;
            let replaced = Self::stepped(walking, || {
                // A step runs its closure once, on the round that is not held off.
                let next = next.take().expect("the next table is still to be installed");
                let back = self.table.replace_with(next, block);
                unused = back.unused;
                back.replaced
            });
            Self::release(&self.readers, replaced);
            let not_needed = unused.is_some();
            Self::release(&self.readers, unused);
            if !not_needed {
                break;
            }
        }
        Ok(())
    }

    /// Move an old block once one is due, under the lock as every step.
    fn step_if_due(&self) {
        if self.table.step_due() {
            let walking = &self.walking;
            Self::release(&self.readers, Self::stepped(walking, || self.table.step()));
        }
    }

    /// Call `f` for every record, once each.  The owner's walk: while it
    /// runs no other CPU steps on the structure.  Records come in the
    /// table's order, not address order.  Not under the lock: the walk
    /// takes it itself, for its first moment.
    pub fn for_each(&self, mut f: impl FnMut(R)) {
        // The flag and the reading of the structure go up together under
        // the lock, the lock a step holds when it looks for the flag:
        // every step is on one side or the other of this, finished before
        // the reading or held off until the walk is over.  The walk itself
        // holds no lock: its callback may allocate, and the allocator runs
        // the evictor, which takes this one.
        let (walking, snapshot) = L::held(|| {
            let walking = Walking::enter(&self.walking);
            (walking, self.table.snapshot())
        });
        snapshot.walk(|key, value| f(R::from_words(key, value[1])));
        drop(walking);
    }

    /// Number of home blocks in the current table (0 before the first insert).
    /// Safe to read under the consumer's structural lock (`L`, e.g. `PROC_TABLE`)
    /// without re-acquiring it (plan 17-02 clock hand).
    pub fn block_count(&self) -> usize {
        let _reader = Reader::enter(&self.readers);
        self.table.blocks()
    }

    /// Visit every record in home block `block` while the caller ALREADY holds
    /// the consumer's structural lock `L` (`PROC_TABLE`), so no structural step
    /// can race and `L::held` is NOT re-entered (plan 17-02 Pass A selection).
    pub fn for_each_in_block_held(&self, block: usize, mut f: impl FnMut(R)) {
        let _reader = Reader::enter(&self.readers);
        self.table.walk_block_held(block, |key, value| f(R::from_words(key, value[1])));
    }

    /// Forget every record; the frames go back.  For the owner, with
    /// nothing else live on the log.  Exit and exec take the log instead.
    pub fn clear(&mut self) {
        let taken = L::held(|| core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
        Self::wait_for_readers(&self.readers);
        drop(taken);
    }

    /// Take every record off the log, leaving it empty; the frames go back
    /// when the taken log drops.  The owner's: a reader on another CPU
    /// finds the log empty from the moment this returns.
    pub fn take(&mut self) -> Self {
        let taken = L::held(|| core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
        fence(Ordering::SeqCst);
        ProcLog { table: taken, readers: AtomicUsize::new(0), walking: AtomicBool::new(false), kinds: PhantomData }
    }

    /// Home blocks of the current table (tests).
    #[cfg(test)]
    fn blocks(&self) -> usize {
        self.table.blocks()
    }

    /// Whether a replacement is on (tests).
    #[cfg(test)]
    fn is_replacing(&self) -> bool {
        self.table.replacing()
    }

    /// Test seam: once, between the building of the next table and its
    /// installing — where no lock is held, and another CPU may change the
    /// structure — do what that CPU may do in the time: begin a replacement
    /// of its own and finish it.
    #[cfg(test)]
    fn another_cpu_replaces_in_the_gap(&self) {
        if !ANOTHER_CPU_REPLACES_IN_THE_GAP.with(|armed| armed.replace(false)) {
            return;
        }
        let walking = &self.walking;
        Self::stepped(walking, || {
            if !self.table.replacing() {
                let spare = self.table.build_next().expect("a heap frame is always had");
                let back = self.table.replace_with(spare, 0);
                drop(back.unused);
                drop(back.replaced);
            }
            drop(self.table.finish());
        });
    }

    /// Whether the current table has overflow banks (tests).
    #[cfg(test)]
    fn has_banks(&self) -> bool {
        self.table.has_banks()
    }

    /// Frames held, the directory's own included (tests).
    #[cfg(test)]
    fn frames_held(&self) -> usize {
        let mut held = 0;
        self.table.each_store(&mut |store: &FrameStore<F>| held += store.held());
        held
    }

    /// Run one structural step under the lock, unless the owner is walking
    /// the log: a walk runs on the structure it read, and the tables it
    /// read must stay where they were until it is over.  The flag is looked
    /// at under the lock, the lock a walk holds while it puts the flag up
    /// and reads the structure, so a step is never between the two.  Held
    /// off, the lock is let go (a walk's callback may allocate, and the
    /// allocator runs the evictor, which takes it) and the step is tried
    /// again once the walk is over.
    fn stepped<R2>(walking: &AtomicBool, mut f: impl FnMut() -> R2) -> R2 {
        loop {
            let stepped = L::held(|| {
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

    /// Drop what a step handed back — a table the structure no longer
    /// reaches — once no lock-free reader can be in it.  Outside the critical
    /// section: the frames go back by the hundred, and the lock is not held
    /// for that.
    fn release<T>(readers: &AtomicUsize, table: Option<T>) {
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
            Ok(Insert::Evict { .. }) => unreachable!("a log has no cap: never Evict"),
            Err(TphtError::NoMemory) => Err(NO_FRAME),
            Err(TphtError::Exists) => Err("mapping log: the page is recorded twice"),
            Err(TphtError::BadBlockCount) => Err("mapping log: the table cannot double again"),
            Err(TphtError::HomeFull | TphtError::BanksFull) => unreachable!("a full block asks for room"),
        }
    }
}

impl<R: Record, F: Frames, L: LogLock> Default for ProcLog<R, F, L> {
    fn default() -> Self {
        ProcLog::new()
    }
}

impl<R: Record, F: Frames, L: LogLock> Drop for ProcLog<R, F, L> {
    /// The frames go back with the log.  Whoever drops a log has it alone:
    /// exit and exec take it under the lock, and a fork's unwind holds the
    /// child before anyone else can reach it.
    fn drop(&mut self) {
        drop(core::mem::replace(&mut self.table, GrowingTpht::new(Growth::LOG)));
    }
}

impl<R: Record, F: Frames, L: LogLock> core::fmt::Debug for ProcLog<R, F, L> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ProcLog")
            .field("records", &self.table.len())
            .field("blocks", &self.table.blocks())
            .field("replacing", &self.table.replacing())
            .finish()
    }
}

/// What the tests stand the kernel in with: a record, the process table's
/// lock and a source of frames.
#[cfg(test)]
mod test_support {
    use crate::framestore::test_frames::HeapFrames;
    use crate::mcslock::{Lock, LockNode};
    use crate::smp::LockRank;

    use super::{LogLock, ProcLog, Record, WORDS};

    /// A test record: a page, a frame and a kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Rec {
        pub va: usize,
        pub phys: usize,
        pub kind: u8,
    }

    impl Record for Rec {
        fn page(&self) -> usize {
            self.va
        }

        fn words(&self) -> [u64; WORDS] {
            [self.va as u64 >> 12, (self.phys as u64) & MASK | (u64::from(self.kind) << 48)]
        }

        fn from_words(key: u64, word: u64) -> Self {
            Rec { va: (key << 12) as usize, phys: (word & MASK) as usize, kind: (word >> 48) as u8 }
        }
    }

    /// The test record's frame is the low 48 bits of its word, its kind
    /// the three above them.
    pub(super) const MASK: u64 = 0x0000_ffff_ffff_ffff;

    /// The process table's lock, as a kernel has it.
    pub(super) static TABLE: Lock<()> = Lock::new_ranked("proclog_test", LockRank::ProcTable, ());

    pub(super) struct TableLock;

    impl LogLock for TableLock {
        fn held<R>(f: impl FnOnce() -> R) -> R {
            let node = LockNode::new();
            let table = TABLE.lock(&node);
            let value = f();
            drop(table);
            value
        }
    }

    pub(super) type Log = ProcLog<Rec, HeapFrames, TableLock>;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::framestore::test_frames::outstanding;

    use super::test_support::{Log, Rec, TableLock};
    use super::*;

    const K: usize = PAGE_SIZE_4K;
    const TOP: usize = (1usize << 47) - K;

    /// A "frame" from the test source: a page-aligned address.
    fn frame(n: usize) -> usize {
        0x1000 * n + 0x10_0000
    }

    /// A deterministic pseudo-random page in the user half.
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
        let before = outstanding();
        let log = Log::new();
        assert_eq!(log.len(), 0);
        assert!(log.is_empty());
        assert!(log.get(0x2000).is_none());
        assert!(log.remove(0x2000).is_none());
        assert_eq!(log.frames_held(), 0, "no frame until the first record");
        let mut seen = 0;
        log.for_each(|_rec| seen += 1);
        assert_eq!(seen, 0);
        drop(log);
        assert_eq!(outstanding(), before);
    }

    #[test]
    fn a_record_round_trips_with_every_kind() {
        let before = outstanding();
        for kind in 0..=4u8 {
            let mut log = Log::new();
            let va = 0x20_0000 + usize::from(kind) * K;
            log.insert(Rec { va, phys: frame(usize::from(kind) + 1), kind }).expect("insert");
            assert_eq!(log.len(), 1);
            assert_eq!(log.get(va), Some(Rec { va, phys: frame(usize::from(kind) + 1), kind }));
            assert_eq!(log.frames_held(), 2, "a small table is two frames");
            drop(log);
        }
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    #[test]
    fn lookup_rounds_down_to_the_page() {
        let mut log = Log::new();
        log.insert(Rec { va: 0x7fff_ffff_f000, phys: 0x1234_5000, kind: 3 }).expect("insert");
        assert_eq!(log.get(0x7fff_ffff_f123).map(|rec| rec.va), Some(0x7fff_ffff_f000));
        assert_eq!(log.get(0x7fff_ffff_f000).map(|rec| rec.phys), Some(0x1234_5000));
        assert!(log.get(0x7fff_ffff_e000).is_none(), "the page below it is not mapped");
        assert!(log.get(0).is_none());
    }

    #[test]
    fn a_walk_meets_every_record_once_without_address_order() {
        let mut log = Log::new();
        // The far corners and two pages of one gibibyte, scattered enough
        // that no walk order is likely to sort them.
        let scattered = [TOP, 0x2000_0000 + 700 * K, 0x2000_0000 + K, 0x20_0000, 0x2000_0000, 0x1_0000_0000, 0x7ffe_0000_0000 + 5 * K];
        for (i, &va) in scattered.iter().enumerate() {
            log.insert(Rec { va, phys: frame(i + 1), kind: 2 }).expect("insert");
        }
        let mut seen: Vec<Rec> = Vec::new();
        log.for_each(|rec| {
            assert!(log.walking.load(Ordering::Acquire), "a walk holds its flag while it runs");
            seen.push(rec);
        });
        seen.sort_by_key(|rec| rec.va);
        let mut want: Vec<Rec> =
            scattered.iter().enumerate().map(|(i, &va)| Rec { va, phys: frame(i + 1), kind: 2 }).collect();
        want.sort_by_key(|rec| rec.va);
        assert_eq!(seen, want);
        assert_eq!(log.len(), scattered.len());
    }

    #[test]
    fn recording_the_same_page_again_replaces_its_record() {
        let mut log = Log::new();
        log.insert(Rec { va: 0x400_000, phys: frame(1), kind: 1 }).expect("insert");
        log.insert(Rec { va: 0x400_000, phys: frame(2), kind: 2 }).expect("insert");
        assert_eq!(log.len(), 1);
        assert_eq!(log.get(0x400_000), Some(Rec { va: 0x400_000, phys: frame(2), kind: 2 }));
    }

    /// A log grows past every doubling, keeps every record, walks each
    /// once, and gives every frame back.
    #[test]
    fn a_log_grows_across_many_tables_and_keeps_every_record() {
        let before = outstanding();
        let pages = 50_000;
        let mut log = Log::new();
        let mut rng = Rng(0x51);
        let mut want = std::collections::BTreeMap::new();
        for i in 0..pages {
            let va = rng.page();
            log.insert(Rec { va, phys: frame(i + 1), kind: 1 }).expect("insert");
            want.insert(va, frame(i + 1));
        }
        assert_eq!(log.len(), want.len());
        assert!(log.has_banks(), "past 256 blocks the table has banks");
        // 50,000 records: 4096 blocks hold 65,536 slots, so the table
        // stopped doubling at 76% of them.
        assert_eq!(log.blocks(), 4096, "and past several doublings");
        for (&va, &phys) in &want {
            assert_eq!(log.get(va).map(|rec| rec.phys), Some(phys));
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
            assert_eq!(log.remove(va).map(|rec| rec.va), Some(va));
            want.remove(&va);
        }
        for &va in &gone {
            assert!(log.get(va).is_none());
        }
        assert_eq!(log.len(), want.len());
        let held = log.frames_held();
        drop(log);
        assert_eq!(outstanding(), before, "every frame of {held} comes back");
    }

    /// The point of the table over a radix tree: a page far from every
    /// other costs its slot, not a 4 KiB leaf and the nodes above it.
    #[test]
    fn a_sparse_log_costs_its_slots_not_a_leaf_per_record() {
        let before = outstanding();
        let pages = 2000;
        let mut log = Log::new();
        let mut rng = Rng(0x52);
        let mut seen = std::collections::BTreeSet::new();
        while seen.len() < pages {
            let va = rng.page();
            if seen.insert(va) {
                log.insert(Rec { va, phys: frame(seen.len()), kind: 1 }).expect("insert");
            }
        }
        for &va in &seen {
            assert!(log.get(va).is_some());
        }
        // A radix tree held at least three index pages per isolated
        // record (2000 of them: over 6000 frames); the table holds its
        // slots: 2000 records in a few dozen frames.
        assert!(log.frames_held() <= 64, "{} frames for 2000 scattered records", log.frames_held());
        drop(log);
        assert_eq!(outstanding(), before);
    }

    #[test]
    fn removing_an_absent_page_changes_nothing() {
        let mut log = Log::new();
        log.insert(Rec { va: 0x20_0000, phys: frame(1), kind: 2 }).expect("insert");
        let held = log.frames_held();
        assert!(log.remove(0x20_0000 + K).is_none());
        assert!(log.remove(0x1_0000_0000).is_none());
        assert_eq!(log.len(), 1);
        assert_eq!(log.frames_held(), held);
    }

    #[test]
    fn an_owning_walk_holds_the_frames_until_it_ends() {
        let before = outstanding();
        let mut log = Log::new();
        log.insert(Rec { va: 0x20_0000, phys: frame(1), kind: 2 }).expect("insert");
        log.insert(Rec { va: TOP, phys: frame(2), kind: 3 }).expect("insert");
        assert!(log.frames_held() > 0);
        let taken = log.take();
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
        assert_eq!(outstanding(), before);
    }

    #[test]
    fn clear_returns_every_frame_and_the_log_takes_records_again() {
        let before = outstanding();
        let mut log = Log::new();
        for i in 0..2000 {
            log.insert(Rec { va: 0x20_0000 + i * K, phys: frame(i + 1), kind: 1 }).expect("insert");
        }
        assert!(log.frames_held() > 2);
        log.clear();
        assert_eq!(log.frames_held(), 0);
        assert!(log.is_empty());
        log.insert(Rec { va: 0x40_0000, phys: frame(3), kind: 1 }).expect("a cleared log takes records again");
        assert_eq!(log.get(0x40_0000).map(|rec| rec.phys), Some(frame(3)));
        drop(log);
        assert_eq!(outstanding(), before);
    }

    /// Two procs' logs are independent, and a record moved by one CPU's
    /// insert into a sibling's log is found by the sibling's own lookup.
    #[test]
    fn an_insert_from_another_cpu_is_found_and_frees_on_drop() {
        let before = outstanding();
        let mut a = Log::new();
        let mut b = Log::new();
        for i in 0..300 {
            // As `brk` does for an RFMEM sibling: the same page in both.
            a.insert(Rec { va: 0x20_0000 + i * K, phys: frame(i + 1), kind: 2 }).expect("insert");
            b.insert(Rec { va: 0x20_0000 + i * K, phys: frame(i + 1), kind: 2 }).expect("insert");
        }
        for i in 0..300 {
            assert_eq!(a.get(0x20_0000 + i * K).map(|rec| rec.phys), Some(frame(i + 1)));
            assert_eq!(b.get(0x20_0000 + i * K).map(|rec| rec.phys), Some(frame(i + 1)));
        }
        drop(a);
        assert_eq!(b.len(), 300, "b keeps its records");
        drop(b);
        assert_eq!(outstanding(), before);
    }

    #[test]
    fn a_walk_that_unwinds_clears_the_walking_flag() {
        let mut log = Log::new();
        log.insert(Rec { va: 0x20_0000, phys: frame(1), kind: 1 }).expect("insert");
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
        let log = Arc::new(Log::new());
        STEPS_HELD_OFF.store(0, Ordering::SeqCst);
        log.walking.store(true, Ordering::SeqCst);
        let stepping = Arc::clone(&log);
        let step = std::thread::spawn(move || Log::stepped(&stepping.walking, || 42));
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
            TableLock::held(|| ());
            took.send(()).expect("the taker's channel");
        });
        taken.recv_timeout(std::time::Duration::from_secs(20)).expect("the lock is free while a step waits for a walk");
        // The walk is over: the step goes through, once.
        log.walking.store(false, Ordering::SeqCst);
        assert_eq!(step.join().expect("the step's thread"), 42);
        assert_eq!(STEPS_HELD_OFF.load(Ordering::SeqCst), 1, "held off once, then through");
    }

    /// The next table is built before the lock, and another CPU may finish
    /// a whole replacement in that time.  A table doubled from the one that
    /// was current then is not the double of the one it finds: it is built
    /// again, from the table that is there.
    #[test]
    fn a_table_doubled_from_one_replaced_in_the_gap_is_built_again() {
        let before = outstanding();
        let mut log = Log::new();
        let mut rng = Rng(0x1d5);
        let mut pages = Vec::new();
        let record = |log: &mut Log, pages: &mut Vec<usize>, rng: &mut Rng| {
            let va = loop {
                let va = rng.page();
                if log.get(va).is_none() {
                    break va;
                }
            };
            pages.push(va);
            log.insert(Rec { va, phys: frame(pages.len()), kind: 1 }).expect("insert");
        };
        // Past the first doublings, with no replacement on.
        while log.blocks() < 256 || log.is_replacing() {
            record(&mut log, &mut pages, &mut rng);
        }
        let was = log.blocks();

        // Inserts go on until one asks for room with no replacement on.
        ANOTHER_CPU_REPLACES_IN_THE_GAP.with(|armed| armed.set(true));
        let mut asked = 0;
        while log.blocks() == was {
            record(&mut log, &mut pages, &mut rng);
            asked += 1;
            assert!(asked < 1_000_000, "an insert asks for room");
        }
        assert_eq!(log.blocks(), was * 4, "doubled from the table that is there, the double of the one the first next table was built for");
        // The replacement so begun is stepped to its end by the inserts.
        while log.is_replacing() {
            record(&mut log, &mut pages, &mut rng);
        }
        for (i, &va) in pages.iter().enumerate() {
            assert_eq!(log.get(va).map(|rec| rec.phys), Some(frame(i + 1)), "page {va:#x}");
        }
        assert_eq!(log.len(), pages.len());
        drop(log);
        assert_eq!(outstanding(), before, "every frame comes back");
    }

    /// The place under the lock never builds a table: a log found empty
    /// there was taken since the caller looked, and the insert goes back to
    /// the top, where the table is built outside the lock.
    #[test]
    fn a_log_found_empty_under_the_lock_gets_its_table_outside_it() {
        let before = outstanding();
        let mut log = Log::new();
        assert!(log.table.needs_table());
        assert_eq!(log.place(0x20_0000 >> 12, [0x20_0000 >> 12, frame(1) as u64]).err(), Some(TAKEN));
        assert_eq!(log.frames_held(), 0, "nothing was built under the lock");
        // The insert's own way round: looked for outside, built outside, installed inside.
        log.insert(Rec { va: 0x20_0000, phys: frame(1), kind: 0 }).expect("insert");
        assert_eq!(log.get(0x20_0000).map(|rec| rec.phys), Some(frame(1)));
        drop(log);
        assert_eq!(outstanding(), before);
    }

    /// Plan 09-05b: a page's record is placed once, and whoever comes
    /// second gets the record that is there — never a replacement.
    #[test]
    fn get_or_insert_places_a_page_once_and_answers_the_record_there() {
        let before = outstanding();
        let log = Log::new();
        assert!(log.table.needs_table());
        let mine = Rec { va: 0x20_0000, phys: frame(1), kind: 5 };
        assert_eq!(log.get_or_insert(mine), Ok(mine), "the first appearance is placed");
        assert!(!log.table.needs_table(), "the first table was built outside the lock and installed inside it");
        assert_eq!(log.frames_held(), 2, "a small table is two frames");
        let theirs = Rec { va: 0x20_0000, phys: frame(2), kind: 5 };
        assert_eq!(log.get_or_insert(theirs), Ok(mine), "the second gets the first's record");
        assert_eq!(log.get(0x20_0000), Some(mine));
        assert_eq!(log.len(), 1);
        let next = Rec { va: 0x20_1000, phys: frame(3), kind: 5 };
        assert_eq!(log.get_or_insert(next), Ok(next));
        assert_eq!(log.len(), 2);
        drop(log);
        assert_eq!(outstanding(), before);
    }

    /// Two CPUs place the same pages, each offering its own frame: a page
    /// goes in once, the other CPU gets the record that went in, and the
    /// table grows under them — every step through a shared reference.
    #[test]
    fn two_cpus_placing_the_same_pages_get_one_record_a_page() {
        let log = Arc::new(Log::new());
        let pages = 400;
        let mine = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for cpu in 0..2usize {
                let log = Arc::clone(&log);
                let mine = &mine;
                scope.spawn(move || {
                    for i in 1..=pages {
                        let va = 0x20_0000 + i * K;
                        let offered = Rec { va, phys: frame(i * 10 + cpu), kind: 5 };
                        match log.get_or_insert(offered) {
                            Ok(found) if found == offered => {
                                mine.fetch_add(1, Ordering::SeqCst);
                            }
                            Ok(found) => {
                                let other = Rec { va, phys: frame(i * 10 + 1 - cpu), kind: 5 };
                                assert_eq!(found, other, "the other CPU's record, never a third");
                            }
                            Err(reason) => panic!("get_or_insert: {reason}"),
                        }
                    }
                });
            }
        });
        assert_eq!(mine.load(Ordering::SeqCst), pages, "a page is placed exactly once");
        assert_eq!(log.len(), pages);
        for i in 1..=pages {
            let found = log.get(0x20_0000 + i * K).expect("every page is in");
            assert!(found.phys == frame(i * 10) || found.phys == frame(i * 10 + 1), "one of the two frames offered");
        }
        assert!(log.blocks() > 16, "the table grew under the two CPUs");
        let mut walked = 0;
        log.for_each(|_| walked += 1);
        assert_eq!(walked, pages, "a walk meets every record once");
    }
}
