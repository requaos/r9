//! `#S` under the kernel's heap rule (plan 13-01, STOR-14).
//!
//! The kernel's heap is a ranked lock: every allocation and every free
//! takes `heap_alloc` (rank 80), and the D-26 checker panics when a rank
//! at or below a held one is asked for.  `#S`'s transfer lock `devsd_xfer`
//! is rank 91, and the rank table says of that rank that it never
//! allocates.
//!
//! The first kernel boot that bound a disk panicked at the publication
//! ("holds devsd_xfer (91); requested heap_alloc (80)"): the waiter lists
//! were given their capacity under the lock.  The first fix — the lists
//! built off the lock, a Vec of them — panicked again: a buffer's last
//! owner dropped under the lock is a free, and a free takes the heap's
//! lock as an allocation does.
//!
//! The unit tests (devsd_tests.rs) cannot see either: on the host their
//! heap is the system's, unranked.  This binary installs an allocator that
//! takes the heap's rank around every allocation and free, as the kernel's
//! does, and registers a stand-in arch so the rank stack is live (off the
//! kernel it is the unit-test identity alone that counts as real).  It
//! then drives the device the way the unit tests' mock does — the
//! publication, the tree, a transfer of every shape, the ctl verbs.
//!
//! A trip to the heap under `devsd_xfer` is the checker's own panic.  It
//! is caught inside the allocator (a panic through it aborts before its
//! words are out), its words are kept, and the leg that follows fails with
//! them: the kernel halts at the first, the legs name where it was.
//!
//! One test, one thread: every thread of a non-test binary is cpu 0 here,
//! so a second thread's allocation on this rank stack would be another's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::smp::{LockRank, SmpArch, rank_after_release, rank_before_acquire, register_arch};
use port::devsd::BlkReq;
use port::{Result, devcons, devsd};

const SECTOR: usize = 512;
const SECTORS: u64 = 128;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const EIO: &str = "devsd: i/o error";
const ECHANGE: &str = "devsd: media or partition has changed";
const CTL_TEXT: &[u8] = b"inquiry virtio-blk\ngeometry 128 512\npart data 0 128\n";

// ---------------------------------------------------------------------------
// The kernel's heap rule: the heap's rank around every allocation and free.
// ---------------------------------------------------------------------------

struct RankedHeap;

thread_local! {
    /// How many of this thread's allocations are in flight: the checker's
    /// own panic formatting allocates, and that allocation must not ask
    /// for the rank again.
    static IN_HEAP: Cell<usize> = const { Cell::new(0) };
    /// The checker's words, the first time the heap was asked under a
    /// held rank.
    static VIOLATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Enter the heap; `true` when this call is the outermost AND the rank was
/// taken — `false` for a nested call, and for the outermost one when the
/// checker refused: the rank is then not taken, and the words are kept.
fn heap_enter() -> bool {
    let depth = IN_HEAP.with(|inside| {
        let depth = inside.get() + 1;
        inside.set(depth);
        depth
    });
    if depth > 1 {
        return false;
    }
    // Caught here, inside the allocator: the kernel halts on it.
    match std::panic::catch_unwind(|| rank_before_acquire(LockRank::HeapAlloc, "heap_alloc")) {
        Ok(()) => true,
        Err(payload) => {
            let words = payload
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_else(|| "the heap was asked under a held rank".to_string());
            VIOLATION.with(|v| {
                if v.borrow().is_none() {
                    *v.borrow_mut() = Some(words);
                }
            });
            false
        }
    }
}

fn heap_leave(taken: bool) {
    IN_HEAP.with(|inside| inside.set(inside.get() - 1));
    if taken {
        rank_after_release(LockRank::HeapAlloc, "heap_alloc");
    }
}

/// A leg's gate: the kernel would have halted before this line.
fn heap_rule_held(leg: &str) {
    let words = VIOLATION.with(|v| v.borrow().clone());
    assert!(
        words.is_none(),
        "{leg}: the heap was asked under a held rank.  The kernel's words: {}",
        words.unwrap_or_default()
    );
}

// SAFETY: every method forwards its arguments unchanged to the system
// allocator and returns what it returned; the rank bracket around the call
// takes no lock of its own (the rank stack is a per-cpu array).
unsafe impl GlobalAlloc for RankedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let taken = heap_enter();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc`.
        let p = unsafe { System.alloc(layout) };
        heap_leave(taken);
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let taken = heap_enter();
        // SAFETY: `ptr`/`layout` are the pair an `alloc` of this allocator
        // returned.
        unsafe { System.dealloc(ptr, layout) };
        heap_leave(taken);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let taken = heap_enter();
        // SAFETY: `ptr`/`layout` come from this allocator and `new_size`
        // is forwarded unchanged to `System::realloc`.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        heap_leave(taken);
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let taken = heap_enter();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc_zeroed`.
        let p = unsafe { System.alloc_zeroed(layout) };
        heap_leave(taken);
        p
    }
}

#[global_allocator]
static HEAP: RankedHeap = RankedHeap;

/// The stand-in arch: one cpu, no IRQ state, nothing to send.  Registered
/// only so the rank stack is live in this binary.
static ARCH: SmpArch = SmpArch {
    current_cpu_id: || 0,
    num_online_cpus: || 1,
    irq_save_disable: || 0,
    irq_restore: |_| {},
    send_resched_ipi: |_| {},
    send_shootdown_ipi: |_| {},
    local_tlb_flush: |_| {},
    ticks: || 0,
    cycles: || 0,
    prepare_block: || {},
};

// ---------------------------------------------------------------------------
// The mock driver: a RAM disk the hooks drive (devsd_tests.rs's).
// ---------------------------------------------------------------------------

thread_local! {
    /// Unit 0's bytes.
    static DISK: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The slot page's bytes after the device answered an IN.
    static SLOT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The request `post` parked: (request, the bytes of an OUT, the byte
    /// count of an IN).
    static PENDING: RefCell<Option<(BlkReq, Option<Vec<u8>>, u32)>> = const { RefCell::new(None) };
    /// Every request in order: (type, sector, byte count).
    static REQUESTS: RefCell<Vec<(u32, u64, u32)>> = const { RefCell::new(Vec::new()) };
    static REAPED: Cell<u16> = const { Cell::new(0) };
}

fn capacity(_unit: usize) -> u64 {
    DISK.with(|d| (d.borrow().len() / SECTOR) as u64)
}

fn post(_unit: usize, req: BlkReq, data: devsd::SdData<'_>) -> Result<()> {
    let pending = match data {
        devsd::SdData::None => (req, None, 0),
        devsd::SdData::Read { len } => (req, None, len),
        devsd::SdData::Write(bytes) => (req, Some(bytes.to_vec()), bytes.len() as u32),
        devsd::SdData::Discard { sectors } => (req, None, sectors),
    };
    REQUESTS.with(|r| r.borrow_mut().push((req.typ, req.sector, pending.2)));
    PENDING.with(|p| {
        assert!(p.borrow().is_none(), "a second request while one is outstanding");
        *p.borrow_mut() = Some(pending);
    });
    Ok(())
}

fn take(_unit: usize, out: &mut [u8]) -> Result<()> {
    SLOT.with(|s| {
        let slot = s.borrow();
        assert_eq!(slot.len(), out.len(), "take: the slot page holds the request's bytes");
        out.copy_from_slice(&slot);
    });
    Ok(())
}

/// The hook that would park the caller: the device answers at once and the
/// completion is reported as the IRQ handler reports it — off the driver's
/// lock, as the arch handlers do.
fn queue_state(_unit: usize) -> (bool, u16) {
    (PENDING.with(|p| p.borrow().is_some()), REAPED.with(Cell::get))
}

fn poll(_unit: usize) -> Option<Result<()>> {
    None
}

fn block() {
    let (req, bytes, len) =
        PENDING.with(|p| p.borrow_mut().take()).expect("no request outstanding");
    REAPED.with(|r| r.set(r.get().wrapping_add(1)));
    let at = req.sector as usize * SECTOR;
    DISK.with(|d| {
        let mut disk = d.borrow_mut();
        match bytes {
            Some(data) => {
                assert!(at + data.len() <= disk.len(), "a write past the mock disk's end");
                disk[at..at + data.len()].copy_from_slice(&data);
            }
            None if req.typ == T_IN => {
                assert!(at + len as usize <= disk.len(), "a read past the mock disk's end");
                SLOT.with(|s| *s.borrow_mut() = disk[at..at + len as usize].to_vec());
            }
            None => {}
        }
    });
    devsd::completed(0, true);
}

fn durability(_unit: usize) -> devsd::SdDurability {
    devsd::SdDurability::Flush
}

fn flush(_unit: usize) -> bool {
    true
}

// ---------------------------------------------------------------------------
// The legs.
// ---------------------------------------------------------------------------

fn open_at(spec: &[u8], path: &[&[u8]], mode: u32) -> Result<Chan> {
    let mut c = devsd::attach(spec)?;
    for name in path {
        c = devsd::walk(&c, name)?;
    }
    devsd::open(&c, mode)
}

fn ctl_write(text: &[u8]) -> u64 {
    let mut ctl = open_at(b"sdF0", &[b"ctl"], OWRITE).expect("the ctl opens for the host owner");
    devsd::write(&mut ctl, text, u64::MAX).expect("the ctl takes the verb")
}

fn ctl_text() -> Vec<u8> {
    let mut ctl = open_at(b"sdF0", &[b"ctl"], OREAD).expect("the ctl opens for reading");
    let mut out = Vec::new();
    let mut buf = [0u8; 600];
    loop {
        let n = devsd::read(&mut ctl, &mut buf, u64::MAX).expect("the ctl reads") as usize;
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn disk_bytes() -> Vec<u8> {
    DISK.with(|d| d.borrow().clone())
}

#[test]
fn the_device_runs_its_whole_surface_with_the_heap_ranked_as_the_kernel_ranks_it() {
    // A panic raised inside the heap bracket is the checker's, and it is
    // caught there with its payload; the hook stays quiet for it (its own
    // formatting under that state aborted the first shape of this binary
    // before a word was out).  Every other panic prints as libtest's does.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if IN_HEAP.with(|inside| inside.get()) > 0 {
            return;
        }
        previous(info);
    }));
    register_arch(&ARCH);
    devcons::set_user_hooks(devcons::UserHooks { current: || b"glenda".to_vec(), set: |_| {} });
    devsd::set_hooks(devsd::SdHooks { current: || 7, block, wake: |_| {}, note_pending: || false });
    DISK.with(|d| *d.borrow_mut() = vec![0u8; SECTORS as usize * SECTOR]);
    REAPED.with(|r| r.set(0));
    // The publication — where the first boot that bound a disk panicked.
    devsd::publish_driver(devsd::SdDriverOps {
        units: 1,
        capacity,
        post,
        take,
        flush_after_write: flush,
        durability,
        queue_state,
        poll,
    });
    heap_rule_held("the publication");

    // The tree.
    let mut sdctl = open_at(b"", &[b"sdctl"], OREAD).expect("sdctl");
    let n = devsd::read(&mut sdctl, &mut [0u8; 16], u64::MAX).expect("sdctl reads");
    assert_eq!(n, 0, "sdctl reads empty");
    assert_eq!(ctl_text(), CTL_TEXT);
    heap_rule_held("the tree");

    // A partial write at a sector's edge (a read and a write), a whole one
    // of three pages, read back — and the disk's end.
    let mut data = open_at(b"sdF0", &[b"data"], ORDWR).expect("data");
    let w = devsd::write(&mut data, &[0x11u8; 1000], 511).expect("the partial write");
    assert_eq!(w, 1000);
    let w = devsd::write(&mut data, &[0x22u8; 3 * 4096], 8192).expect("the whole write");
    assert_eq!(w, 3 * 4096);
    let mut buf = vec![0xffu8; 2048];
    let n = devsd::read(&mut data, &mut buf, 0).expect("the read");
    assert_eq!(n, 2048);
    assert!(buf[..511].iter().all(|&b| b == 0), "before the partial write");
    assert!(buf[511..1511].iter().all(|&b| b == 0x11), "the partial write's bytes");
    assert!(buf[1511..].iter().all(|&b| b == 0), "after it");
    assert!(
        disk_bytes()[8192..8192 + 3 * 4096].iter().all(|&b| b == 0x22),
        "the whole write landed"
    );
    let end = SECTORS * SECTOR as u64;
    assert_eq!(devsd::read(&mut data, &mut buf, end).expect("a read at the end"), 0);
    assert_eq!(devsd::write(&mut data, &[0], end).unwrap_err(), EIO, "a write at the end");
    heap_rule_held("the transfers");

    // The ctl verbs, and a partition's own clipped write.
    assert_eq!(ctl_write(b"part p 16 32\n"), 13);
    let mut with_p = CTL_TEXT.to_vec();
    with_p.extend_from_slice(b"part p 16 32\n");
    assert_eq!(ctl_text(), with_p);
    let mut p = open_at(b"sdF0", &[b"p"], ORDWR).expect("the partition");
    assert_eq!(devsd::write(&mut p, &[0x33u8; 9000], 0).expect("the clipped write"), 8192);
    assert!(
        disk_bytes()[16 * SECTOR..32 * SECTOR].iter().all(|&b| b == 0x33),
        "the partition's bytes"
    );
    assert_eq!(ctl_write(b"delpart p\n"), 10);
    assert_eq!(
        devsd::read(&mut p, &mut buf, 0).unwrap_err(),
        ECHANGE,
        "the deleted partition's open descriptor"
    );
    assert!(open_at(b"sdF0", &[b"p"], OREAD).is_err(), "the deleted partition does not open");
    heap_rule_held("the ctl verbs");

    // Eleven requests: the partial write's three sectors read and written
    // back and its flush, three whole chunks and a flush, the read's four
    // sectors, the partition's two chunks and a flush — none for a sector
    // past the disk.
    let requests = REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()));
    assert_eq!(
        requests,
        vec![
            (T_IN, 0, 1536),
            (T_OUT, 0, 1536),
            (T_FLUSH, 0, 0),
            (T_OUT, 16, 4096),
            (T_OUT, 24, 4096),
            (T_OUT, 32, 4096),
            (T_FLUSH, 0, 0),
            (T_IN, 0, 2048),
            (T_OUT, 16, 4096),
            (T_OUT, 24, 4096),
            (T_FLUSH, 0, 0),
        ]
    );
}
