//! Storage device tests using a RAM-disk driver and stub hooks.
//!
//! The donor is kernel C and is not run here.  Every pin below is
//! transcribed from a line of Harvey's devsd.c (cited) or is arithmetic a
//! reader checks by hand against it; the oracle that RUNS against the real
//! device is the persistence gate's disk image.
//!
//! The mock driver is a RAM disk the hooks drive: `post` parks a request,
//! `block` — the hook that would park the caller — performs it and reports
//! the completion the way the IRQ handler does, and `take` hands the slot
//! page's bytes back.  It panics on a request for a sector past its disk:
//! the device must never be asked for one.  The publication is once a
//! process (the devether_tests constraint), so the tests share one driver
//! of four units and serialize on devcons' seam lock (the eve gate reads
//! the served user, which sibling pins swap); each gives its own thread
//! fresh disks — unit 0 is 64 KiB, unit 1 is 4 MiB, unit 2 is 8 KiB, unit
//! 3 is 96 KiB — and a test that adds partitions removes them.

use std::cell::{Cell, RefCell};
use std::sync::{MutexGuard, Once};

use crate::dat::{Chan, ORDWR, OREAD, OWRITE};
use crate::devsd::{BlkReq, SdDurability};
use crate::swap_blk::SwapBlkError;
use crate::{Result, devsd};

const EIO: &str = "devsd: i/o error";
const EBADCTL: &str = "devsd: bad process or channel control request";
const ECHANGE: &str = "devsd: media or partition has changed";
const ENONEXIST: &str = "devsd: file does not exist";
const EPERM: &str = "devsd: permission denied";
const ENOTDIR: &str = "devsd: not a directory";
const EISDIR: &str = "devsd: file is a directory";
const EBADSPEC: &str = "devsd: bad attach specifier";
const ENOMEM: &str = "devsd: kernel allocate failed";

const SECTOR: usize = 512;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_DISCARD: u32 = 11;
/// 'F' in the qid path's controller field (devsd.c:57-60, 69-70).
const F: u64 = (b'F' as u64) << 20;

/// The four units, in sectors.
const UNITS: [usize; 4] = [128, 8192, 16, 192];
/// The partition table's full size (devsd.c:51).
const NPART: usize = 256;

thread_local! {
    /// Each unit's bytes: one mock disk a unit, this thread's own.
    static DISKS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    /// The slot page's bytes after the device wrote a request's data.
    static SLOT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The request `post` parked, for `block` to perform: (unit, request,
    /// the bytes of an OUT, the byte count of an IN).
    static PENDING: RefCell<Option<(usize, BlkReq, Option<Vec<u8>>, u32)>> = const { RefCell::new(None) };
    /// How the device fails the next request.
    static FAIL_NEXT: Cell<Fail> = const { Cell::new(Fail::None) };
    /// The durability fact each unit publishes at bind.
    static DURABILITY: RefCell<[SdDurability; 4]> =
        const { RefCell::new([SdDurability::Flush; 4]) };
    /// Every request in order: (type, sector, byte count).
    static REQUESTS: RefCell<Vec<(u32, u64, u32)>> = const { RefCell::new(Vec::new()) };
    /// The units that need a FLUSH after every write: bit `unit`.  All of
    /// them unless a test says otherwise (a device that negotiated FLUSH
    /// and not CONFIG_WCE).
    static FLUSH_UNITS: Cell<u8> = const { Cell::new(u8::MAX) };
    /// Completions the mock device has retired.
    static REAPED: Cell<u16> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fail {
    None,
    /// The device completes the request with IOERR/EIO.
    Io,
    /// The device answers VIRTIO_BLK_S_UNSUP.
    Unsup,
    /// The IRQ-side boolean completion reports failure.
    Irq,
    /// The driver detects a short/invalid request completion.
    Short,
    /// The poll path reports IOERR instead of the IRQ hook.
    PollIo,
    /// The poll path reports UNSUP instead of the IRQ hook.
    PollUnsup,
    /// The post itself refuses as unsupported.
    PostUnsup,
}

fn mock_capacity(unit: usize) -> u64 {
    DISKS.with(|d| (d.borrow()[unit].len() / SECTOR) as u64)
}

fn mock_post(unit: usize, req: BlkReq, data: devsd::SdData<'_>) -> Result<()> {
    match FAIL_NEXT.with(|f| f.get()) {
        Fail::PostUnsup => {
            FAIL_NEXT.with(|f| f.set(Fail::None));
            return Err(devsd::EUNSUP);
        }
        _ => {}
    }
    let pending = match data {
        devsd::SdData::None => (unit, req, None, 0),
        devsd::SdData::Read { len } => (unit, req, None, len),
        devsd::SdData::Write(bytes) => (unit, req, Some(bytes.to_vec()), bytes.len() as u32),
        devsd::SdData::Discard { sectors } => (unit, req, None, sectors),
    };
    let logged = (req.typ, req.sector, pending.3);
    PENDING.with(|p| {
        assert!(p.borrow().is_none(), "devsd posted a second request while one was outstanding");
        *p.borrow_mut() = Some(pending);
    });
    REQUESTS.with(|r| r.borrow_mut().push(logged));
    Ok(())
}

/// expect_err for Result<Chan, _> (Chan carries no Debug) — the
/// namec_tests idiom.
fn err_of(r: Result<Chan>) -> &'static str {
    match r {
        Ok(_) => panic!("expected Err"),
        Err(msg) => msg,
    }
}

fn mock_take(_unit: usize, out: &mut [u8]) -> Result<()> {
    SLOT.with(|s| {
        let slot = s.borrow();
        assert_eq!(slot.len(), out.len(), "take: the slot page holds exactly the request's bytes");
        out.copy_from_slice(&slot);
    });
    Ok(())
}

/// The hook that would park the caller: here the device performs the
/// request at once and reports the completion as the IRQ handler does.
fn mock_queue_state(_unit: usize) -> (bool, u16) {
    (PENDING.with(|p| p.borrow().is_some()), REAPED.with(Cell::get))
}

fn mock_poll(_unit: usize) -> Option<Result<()>> {
    let mode = FAIL_NEXT.with(|f| f.get());
    if !matches!(mode, Fail::PollIo | Fail::PollUnsup) {
        return None;
    }
    FAIL_NEXT.with(|f| f.set(Fail::None));
    PENDING.with(|p| {
        p.borrow_mut().take();
    });
    REAPED.with(|r| r.set(r.get().wrapping_add(1)));
    Some(Err(if mode == Fail::PollUnsup { devsd::EUNSUP } else { EIO }))
}

fn mock_block() {
    let Some((unit, req, bytes, len)) = PENDING.with(|p| p.borrow_mut().take()) else {
        panic!("devsd parked with no request outstanding");
    };
    REAPED.with(|r| r.set(r.get().wrapping_add(1)));
    let fail = FAIL_NEXT.with(|f| f.replace(Fail::None));
    if fail != Fail::None {
        let result = match fail {
            Fail::Unsup => Err(devsd::EUNSUP),
            Fail::Short => Err("virtio-blk: short request completion"),
            Fail::Io | Fail::Irq => Err(EIO),
            Fail::None | Fail::PollIo | Fail::PollUnsup | Fail::PostUnsup => Ok(()),
        };
        if fail == Fail::Irq {
            devsd::completed(unit, false);
        } else {
            devsd::completed_status(unit, result);
        }
        return;
    }
    DISKS.with(|d| {
        let mut disks = d.borrow_mut();
        let disk = &mut disks[unit];
        let at = req.sector as usize * SECTOR;
        match bytes {
            Some(data) => {
                assert!(at + data.len() <= disk.len(), "a write past the mock disk's end");
                disk[at..at + data.len()].copy_from_slice(&data);
            }
            None if req.typ == T_IN => {
                assert!(at + len as usize <= disk.len(), "a read past the mock disk's end");
                SLOT.with(|s| *s.borrow_mut() = disk[at..at + len as usize].to_vec());
            }
            None if req.typ == T_DISCARD => {
                let end = at + len as usize * SECTOR;
                assert!(end <= disk.len(), "a discard past the mock disk's end");
                disk[at..end].fill(0);
            }
            None => {}
        }
    });
    devsd::completed_status(unit, Ok(()));
}

fn mock_wake(_pids: &[u64]) {}

fn mock_flush(unit: usize) -> bool {
    FLUSH_UNITS.with(|f| f.get() & (1 << unit) != 0)
}

fn mock_durability(unit: usize) -> SdDurability {
    DURABILITY.with(|d| d.borrow()[unit])
}

fn set_durability(unit: usize, durability: SdDurability) {
    DURABILITY.with(|d| d.borrow_mut()[unit] = durability);
}

fn mock_note_pending() -> bool {
    false
}

static PUBLISHED: Once = Once::new();

fn fresh_disks() {
    DISKS.with(|d| *d.borrow_mut() = UNITS.iter().map(|&s| vec![0u8; s * SECTOR]).collect());
    REAPED.with(|r| r.set(0));
}

/// Take devcons' seam lock — the eve gate reads the served user, which
/// sibling pins swap — and serve the host owner; on the first call in the
/// process publish the driver and register the hooks; then give this
/// thread fresh disks and an empty request log.
fn mounted() -> MutexGuard<'static, ()> {
    let guard = crate::devcons::tests::seam_guard();
    crate::devcons::tests::install_user_hooks_once();
    crate::devcons::tests::set_stub_user(b"glenda");
    crate::devcons::tests::clear_stub_hostowner();
    PUBLISHED.call_once(|| {
        fresh_disks();
        devsd::set_hooks(devsd::SdHooks {
            current: || 7,
            block: mock_block,
            wake: mock_wake,
            note_pending: mock_note_pending,
        });
        devsd::publish_driver(devsd::SdDriverOps {
            units: UNITS.len(),
            capacity: mock_capacity,
            post: mock_post,
            take: mock_take,
            flush_after_write: mock_flush,
            durability: mock_durability,
            queue_state: mock_queue_state,
            poll: mock_poll,
        });
    });
    fresh_disks();
    REQUESTS.with(|r| r.borrow_mut().clear());
    FLUSH_UNITS.with(|f| f.set(u8::MAX));
    DURABILITY.with(|d| *d.borrow_mut() = [SdDurability::Flush; 4]);
    FAIL_NEXT.with(|f| f.set(Fail::None));
    guard
}

/// The requests since the last call, as (type, sector, bytes).
fn requests() -> Vec<(u32, u64, u32)> {
    REQUESTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

fn open_at(spec: &[u8], path: &[&[u8]], mode: u32) -> Result<Chan> {
    let mut c = devsd::attach(spec)?;
    for name in path {
        c = devsd::walk(&c, name)?;
    }
    devsd::open(&c, mode)
}

/// Read a chan whole through its streaming offset.
fn read_all(c: &mut Chan) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 600];
    loop {
        let n = devsd::read(c, &mut buf, u64::MAX)? as usize;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// One write to a unit's ctl, as rc's `echo … > /dev/sdF<n>/ctl` does it
/// (the donor returns the write's byte count, devsd.c:1367: `n`).
fn ctl_write(unit: usize, text: &[u8]) -> Result<()> {
    let spec = format!("sdF{unit}");
    let mut ctl = open_at(spec.as_bytes(), &[b"ctl"], OWRITE)?;
    let n = devsd::write(&mut ctl, text, u64::MAX)?;
    assert_eq!(n, text.len() as u64, "a ctl write reports its whole length");
    Ok(())
}

/// One read of a unit's ctl.
fn ctl_text(unit: usize) -> String {
    let spec = format!("sdF{unit}");
    let mut ctl = open_at(spec.as_bytes(), &[b"ctl"], OREAD).unwrap();
    String::from_utf8(read_all(&mut ctl).unwrap()).unwrap()
}

fn unit_listing(unit: usize) -> Vec<String> {
    let spec = format!("sdF{unit}");
    let mut dir = open_at(spec.as_bytes(), &[], OREAD).unwrap();
    parse_dir(&read_all(&mut dir).unwrap())
        .into_iter()
        .map(|r| String::from_utf8(r.name).unwrap())
        .collect()
}

/// Open `data` of a unit for reading and writing.
fn data(unit: usize) -> Chan {
    let spec = format!("sdF{unit}");
    open_at(spec.as_bytes(), &[b"data"], ORDWR).unwrap()
}

/// Leave a unit with `data` alone: every other listed partition goes.  The
/// table is the process's, and a sibling pin that failed midway leaves its
/// own behind — and a deleted slot keeps its name, so the loop runs until
/// the listing is clean (delpart takes the FIRST slot of a name).
fn clear_parts(unit: usize) {
    let mut rounds = 0;
    loop {
        let extra: Vec<String> =
            unit_listing(unit).into_iter().filter(|n| n != "ctl" && n != "data").collect();
        if extra.is_empty() {
            return;
        }
        rounds += 1;
        assert!(rounds <= NPART + 1, "clear_parts does not converge: {extra:?}");
        for name in extra {
            ctl_write(unit, format!("delpart {name}\n").as_bytes()).unwrap();
        }
    }
}

fn disk(unit: usize) -> Vec<u8> {
    DISKS.with(|d| d.borrow()[unit].clone())
}

// A stat(5) record, decoded.  The offsets are the StatWriter's (dat.rs)
// with its size prefix: size[2] type[2] dev[4] qid.type[1] qid.vers[4]
// qid.path[8] mode[4] atime[4] mtime[4] length[8], then the strings.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rec {
    typ: u8,
    path: u64,
    vers: u32,
    mode: u32,
    length: u64,
    name: Vec<u8>,
}

fn parse_dir(listing: &[u8]) -> Vec<Rec> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 2 <= listing.len() {
        let n = u16::from_le_bytes(listing[p..p + 2].try_into().unwrap()) as usize;
        if n == 0 {
            break;
        }
        let rec = &listing[p..p + 2 + n];
        let u32at = |at: usize| u32::from_le_bytes(rec[at..at + 4].try_into().unwrap());
        let u64at = |at: usize| u64::from_le_bytes(rec[at..at + 8].try_into().unwrap());
        let name_len = u16::from_le_bytes(rec[41..43].try_into().unwrap()) as usize;
        out.push(Rec {
            typ: rec[8],
            path: u64at(13),
            vers: u32at(9),
            mode: u32at(21),
            length: u64at(33),
            name: rec[43..43 + name_len].to_vec(),
        });
        p += 2 + n;
    }
    out
}

fn stat_of(c: &Chan) -> Rec {
    let mut sb = [0u8; 256];
    let n = devsd::stat(c, &mut sb).unwrap() as usize;
    let mut recs = parse_dir(&sb[..n]);
    assert_eq!(recs.len(), 1, "one record, its size prefix included");
    recs.remove(0)
}

// ---------------------------------------------------------------------------
// The tree, attach, stat, listings, the ctl text
// ---------------------------------------------------------------------------

#[test]
fn the_tree_is_the_donors() {
    let _g = mounted();
    let root = devsd::attach(b"").unwrap();
    // QID(0, 0, 0, Qtopdir) (devsd.c:69-70): the root is type 1.
    assert_eq!((root.qid.path, root.qid.typ), (1, 0x80));
    assert_eq!(root.path, b"#S");

    let sdctl = devsd::walk(&root, b"sdctl").unwrap();
    assert_eq!((sdctl.qid.path, sdctl.qid.typ), (2, 0), "Qtopctl");
    assert_eq!(sdctl.path, b"#S/sdctl");
    // QID('F', unit, 0, Qunitdir).
    let u0 = devsd::walk(&root, b"sdF0").unwrap();
    assert_eq!((u0.qid.path, u0.qid.typ), (F | 3, 0x80));
    let u3 = devsd::walk(&root, b"sdF3").unwrap();
    assert_eq!((u3.qid.path, u3.qid.typ), (F | (3 << 12) | 3, 0x80));

    for name in [&b"sdF4"[..], b"sdX0", b"sdFl", b"sdF", b"ctl", b"sdf0"] {
        assert_eq!(err_of(devsd::walk(&root, name)), ENONEXIST, "{name:?}");
    }
    assert_eq!(err_of(devsd::walk(&sdctl, b"anything")), ENOTDIR, "a file is not a directory");
    assert_eq!(err_of(devsd::walk(&root, b"a/b")), "devsd: walk takes a single name component");

    // A unit directory: `ctl` (Qctl = 4) and `data` (Qpart = 6, slot 0) —
    // and no `raw`: virtio-blk takes no SCSI commands.
    let ctl = devsd::walk(&u0, b"ctl").unwrap();
    assert_eq!((ctl.qid.path, ctl.qid.typ), (F | 4, 0));
    let d = devsd::walk(&u0, b"data").unwrap();
    assert_eq!((d.qid.path, d.qid.typ), (F | (0 << 4) | 6, 0));
    assert_eq!(err_of(devsd::walk(&u0, b"raw")), ENONEXIST);
    assert_eq!(err_of(devsd::walk(&u0, b"nope")), ENONEXIST);
}

#[test]
fn attach_roots_a_unit_directory_or_refuses_with_the_donors_words() {
    let _g = mounted();
    let a = devsd::attach(b"sdF1").unwrap();
    assert_eq!((a.qid.path, a.qid.typ), (F | (1 << 12) | 3, 0x80));
    assert_eq!(a.path, b"#S/sdF1");
    assert_eq!(
        devsd::walk(&a, b"data").unwrap().qid.path,
        F | (1 << 12) | 6,
        "a partition's path carries its unit"
    );

    for spec in [&b"xx0"[..], b"sdF", b"s", b"sdFz"] {
        assert_eq!(err_of(devsd::attach(spec)), EBADSPEC, "{spec:?}");
    }
    // sdgetdev of a controller that is not there.
    assert_eq!(err_of(devsd::attach(b"sdZ0")), ENONEXIST);
    assert_eq!(err_of(devsd::attach(b"sdF4")), ENONEXIST);
    // strtol reads the leading number and stops (devsd.c:627): the rest
    // of the spec is not looked at.
    assert_eq!(devsd::attach(b"sdF1x").unwrap().qid.path, F | (1 << 12) | 3);
    // Base 0: a leading 0 is octal, so "08" reads as 0.
    assert_eq!(devsd::attach(b"sdF08").unwrap().qid.path, F | 3);
}

#[test]
fn stat_and_listings_report_the_donors_modes_and_lengths() {
    let _g = mounted();
    let mut root = devsd::attach(b"").unwrap();
    let recs = parse_dir(&read_all(&mut root).unwrap());
    let names: Vec<Vec<u8>> = recs.iter().map(|r| r.name.clone()).collect();
    assert_eq!(
        names,
        vec![
            b"sdctl".to_vec(),
            b"sdF0".to_vec(),
            b"sdF1".to_vec(),
            b"sdF2".to_vec(),
            b"sdF3".to_vec()
        ]
    );
    // sdctl: 0644, eve (devsd.c:464-467); a unit directory: 0555 (:525-528).
    assert_eq!((recs[0].path, recs[0].typ, recs[0].mode, recs[0].length), (2, 0, 0o644, 0));
    for (i, r) in recs.iter().skip(1).enumerate() {
        assert_eq!(
            (r.path, r.typ, r.mode, r.length),
            (F | ((i as u64) << 12) | 3, 0x80, 0x8000_0000 | 0o555, 0)
        );
    }

    let mut u0 = devsd::attach(b"sdF0").unwrap();
    let recs = parse_dir(&read_all(&mut u0).unwrap());
    assert_eq!(recs.len(), 2, "ctl, then the one partition the bind made");
    // ctl: 0644 (sd2gen, devsd.c:418-428); data: 0640, its length the
    // unit's in bytes (:442-451).
    assert_eq!(
        (recs[0].name.as_slice(), recs[0].path, recs[0].mode, recs[0].length),
        (b"ctl".as_slice(), F | 4, 0o644, 0)
    );
    assert_eq!(
        (recs[1].name.as_slice(), recs[1].path, recs[1].mode, recs[1].length),
        (b"data".as_slice(), F | 6, 0o640, 128 * 512)
    );
    assert_eq!((recs[0].vers, recs[1].vers), (0, 0), "the versions a fresh open records");

    // stat agrees with the listing, for the directories too.
    let d = devsd::walk(&u0, b"data").unwrap();
    assert_eq!(stat_of(&d), recs[1]);
    let c = devsd::walk(&u0, b"ctl").unwrap();
    assert_eq!(stat_of(&c), recs[0]);
    let r = stat_of(&devsd::attach(b"").unwrap());
    assert_eq!(
        (r.name.as_slice(), r.path, r.typ, r.mode),
        (b"#S".as_slice(), 1, 0x80, 0x8000_0000 | 0o555)
    );
}

#[test]
fn the_ctl_text_is_the_donors() {
    let _g = mounted();
    // devsd.c:1182-1206: inquiry, geometry, then the partitions in slots.
    assert_eq!(ctl_text(0), "inquiry virtio-blk\ngeometry 128 512\npart data 0 128\n");
    assert_eq!(ctl_text(2), "inquiry virtio-blk\ngeometry 16 512\npart data 0 16\n");
    // And it reads at an offset (readstr's window): the second line —
    // "inquiry virtio-blk\n" is 19 bytes.
    let mut ctl = open_at(b"sdF0", &[b"ctl"], OREAD).unwrap();
    let mut buf = [0u8; 8];
    assert_eq!(devsd::read(&mut ctl, &mut buf, 19).unwrap(), 8);
    assert_eq!(&buf, b"geometry");
}

// ---------------------------------------------------------------------------
// I/O through `data`: the bounds, the clips, the partial write
// ---------------------------------------------------------------------------

#[test]
fn data_reads_what_was_written() {
    let _g = mounted();
    let mut d = data(0);
    let bytes: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
    // An unaligned range on both ends (4096..5096: sectors 8 and 9).
    assert_eq!(devsd::write(&mut d, &bytes, 4096).unwrap(), 1000);
    assert_eq!(requests(), vec![(T_IN, 8, 1024), (T_OUT, 8, 1024), (T_FLUSH, 0, 0)]);
    assert_eq!(disk(0)[4096..5096], bytes[..]);
    assert!(disk(0)[..4096].iter().all(|&b| b == 0) && disk(0)[5096..].iter().all(|&b| b == 0));

    let mut buf = [0u8; 1000];
    assert_eq!(devsd::read(&mut d, &mut buf, 4096).unwrap(), 1000);
    assert_eq!(&buf[..], &bytes[..]);
    // A read the request does not cover whole still asks once.
    assert_eq!(requests(), vec![(T_IN, 8, 1024)]);
}

#[test]
fn reads_at_or_past_the_end_return_zero_and_writes_there_are_eio() {
    let _g = mounted();
    let mut d = data(2); // 16 sectors
    let mut buf = [0u8; 64];
    assert_eq!(devsd::read(&mut d, &mut buf, 8192).unwrap(), 0, "at the end");
    assert_eq!(devsd::read(&mut d, &mut buf, 9000).unwrap(), 0, "past it");
    assert!(requests().is_empty(), "nothing is asked of the device");
    // Straddling the end: the in-bounds bytes only (devsd.c:811-813).
    assert_eq!(devsd::write(&mut d, &[0xAAu8; 1000], 8000).unwrap(), 192);
    assert_eq!(requests(), vec![(T_IN, 15, 512), (T_OUT, 15, 512), (T_FLUSH, 0, 0)]);
    assert!(disk(2)[8000..].iter().all(|&b| b == 0xAA));
    let mut buf = [0u8; 1000];
    assert_eq!(devsd::read(&mut d, &mut buf, 8000).unwrap(), 192);
    assert!(buf[..192].iter().all(|&b| b == 0xAA));

    // devsd.c:788-790: a write at or past the end is Eio.
    assert_eq!(devsd::write(&mut d, &[1u8; 100], 8192).unwrap_err(), EIO);
    // A negative offset is a huge unsigned one to the C; it finds nothing.
    assert_eq!(devsd::read(&mut d, &mut buf, u64::MAX - 1).unwrap(), 0);
    assert_eq!(devsd::write(&mut d, &[1u8; 100], u64::MAX - 1).unwrap_err(), EIO);
}

#[test]
fn an_aligned_zero_length_write_is_eio_and_an_unaligned_one_rewrites_a_sector() {
    let _g = mounted();
    let mut d = data(2);
    // devsd.c:781-790: no sector is touched, and a write then errors.
    assert_eq!(devsd::write(&mut d, &[], 512).unwrap_err(), EIO);
    assert_eq!(devsd::write(&mut d, &[], 0).unwrap_err(), EIO);
    assert!(requests().is_empty());
    assert_eq!(devsd::read(&mut d, &mut [], 512).unwrap(), 0);
    // One byte off an edge the C's arithmetic counts a sector: the
    // read-modify-write runs and moves nothing.
    assert_eq!(devsd::write(&mut d, &[], 513).unwrap(), 0);
    assert_eq!(requests(), vec![(T_IN, 1, 512), (T_OUT, 1, 512), (T_FLUSH, 0, 0)]);
    assert_eq!(devsd::read(&mut d, &mut [], 513).unwrap(), 0);
    assert_eq!(requests(), vec![(T_IN, 1, 512)]);
    assert!(disk(2).iter().all(|&b| b == 0));
}

#[test]
fn a_call_is_clipped_at_sdmaxio() {
    let _g = mounted();
    let mut d = data(1); // 4 MiB
    // sd.h:136: one call moves at most 2 MiB — a short count, not an error.
    assert_eq!(devsd::write(&mut d, &[0xABu8; 3 << 20], 0).unwrap(), 2 << 20);
    assert!(disk(1)[..2 << 20].iter().all(|&b| b == 0xAB));
    assert!(disk(1)[2 << 20..].iter().all(|&b| b == 0));
    let mut buf = vec![0u8; 3 << 20];
    assert_eq!(devsd::read(&mut d, &mut buf, 0).unwrap(), 2 << 20);
    assert!(buf[..2 << 20].iter().all(|&b| b == 0xAB));
    // From an unaligned offset the same 2 MiB of sectors is 511 bytes less.
    assert_eq!(devsd::read(&mut d, &mut buf, 511).unwrap(), (2 << 20) - 511);
}

#[test]
fn a_partial_write_mends_its_head_and_tail_and_leaves_the_neighbours() {
    let _g = mounted();
    let mut d = data(0);
    assert_eq!(devsd::write(&mut d, &[0x11u8; 128 * 512], 0).unwrap(), 128 * 512);
    // A whole-disk aligned write: sixteen requests of the eight sectors
    // each the transport takes, then the flush.
    let first = requests();
    assert_eq!(first.len(), 17);
    for (i, &(typ, sector, len)) in first[..16].iter().enumerate() {
        assert_eq!((typ, sector, len), (T_OUT, i as u64 * 8, 4096), "request {i}");
    }
    assert_eq!(first[16], (T_FLUSH, 0, 0));
    // [511, 3511) touches sectors 0..6, one request: the first is mended
    // from byte 511, the last up to byte 3511.
    assert_eq!(devsd::write(&mut d, &[0x22u8; 3000], 511).unwrap(), 3000);
    assert_eq!(requests(), vec![(T_IN, 0, 7 * 512), (T_OUT, 0, 7 * 512), (T_FLUSH, 0, 0)]);
    let disk = disk(0);
    assert!(disk[..511].iter().all(|&b| b == 0x11), "the head's sector keeps its first 511 bytes");
    assert!(disk[511..3511].iter().all(|&b| b == 0x22));
    assert!(
        disk[3511..].iter().all(|&b| b == 0x11),
        "the rest of the last sector, and beyond, are untouched"
    );
}

// ---------------------------------------------------------------------------
// The partition table
// ---------------------------------------------------------------------------

#[test]
fn partitions_clip_at_their_last_sector() {
    let _g = mounted();
    clear_parts(3);
    ctl_write(3, b"part p 8 24\n").unwrap();
    let spec = format!("sdF3");
    let mut dir = open_at(spec.as_bytes(), &[], OREAD).unwrap();
    let recs = parse_dir(&read_all(&mut dir).unwrap());
    let names: Vec<String> =
        recs.iter().map(|r| String::from_utf8_lossy(&r.name).into_owned()).collect();
    assert_eq!(names, ["ctl", "data", "p"]);
    // The new partition took slot 1, after `data`.
    assert_eq!(
        (recs[2].path, recs[2].mode, recs[2].length),
        (F | (3 << 12) | (1 << 4) | 6, 0o640, 16 * 512)
    );
    assert_eq!(ctl_text(3), "inquiry virtio-blk\ngeometry 192 512\npart data 0 192\npart p 8 24\n");

    let mut p = open_at(spec.as_bytes(), &[b"p"], ORDWR).unwrap();
    // Nine KiB into sixteen sectors: eight land, the ninth never.
    assert_eq!(devsd::write(&mut p, &[0xCDu8; 9 * 1024], 0).unwrap(), 16 * 512);
    assert_eq!(requests(), vec![(T_OUT, 8, 4096), (T_OUT, 16, 4096), (T_FLUSH, 0, 0)]);
    assert!(disk(3)[8 * 512..24 * 512].iter().all(|&b| b == 0xCD));
    assert!(
        disk(3)[..8 * 512].iter().all(|&b| b == 0) && disk(3)[24 * 512..].iter().all(|&b| b == 0)
    );
    let mut buf = [0u8; 16];
    assert_eq!(devsd::read(&mut p, &mut buf, 16 * 512).unwrap(), 0);
    assert_eq!(devsd::write(&mut p, &[1u8], 16 * 512).unwrap_err(), EIO);

    // A partition that does not start on a request's edge: its partial
    // write mends only the sectors the partition owns.
    ctl_write(3, b"part q 1 9\n").unwrap();
    let mut q = open_at(spec.as_bytes(), &[b"q"], ORDWR).unwrap();
    assert_eq!(devsd::write(&mut q, &[0x5Au8; 100], 0).unwrap(), 100);
    assert_eq!(requests(), vec![(T_IN, 1, 512), (T_OUT, 1, 512), (T_FLUSH, 0, 0)]);
    let disk = disk(3);
    assert!(disk[..512].iter().all(|&b| b == 0), "sector 0 is not this partition's");
    assert!(disk[512..612].iter().all(|&b| b == 0x5A));

    ctl_write(3, b"delpart p\n").unwrap();
    ctl_write(3, b"delpart q\n").unwrap();
    assert_eq!(unit_listing(3), ["ctl", "data"]);
}

#[test]
fn part_and_delpart_follow_the_donor() {
    let _g = mounted();
    clear_parts(3);
    let spec = format!("sdF3");
    ctl_write(3, b"part a 8 24\n").unwrap();
    let mut a = open_at(spec.as_bytes(), &[b"a"], ORDWR).unwrap();

    // devsd.c:92-96: the same name with the same bounds is a no-op — the
    // open file keeps working — and with others is Ebadctl.
    ctl_write(3, b"part a 8 24\n").unwrap();
    assert_eq!(devsd::read(&mut a, &mut [0u8; 16], 0).unwrap(), 16);
    assert_eq!(ctl_write(3, b"part a 8 25\n").unwrap_err(), EBADCTL);

    // devsd.c:125-126: a range past the disk is Eio, and nothing is added.
    assert_eq!(ctl_write(3, b"part b 0 193\n").unwrap_err(), EIO);
    assert_eq!(ctl_write(3, b"part b 5 4\n").unwrap_err(), EIO);
    assert!(!unit_listing(3).contains(&"b".to_string()));
    // devsd.c:1343-1362: the word counts, and a verb the controller
    // does not have.
    for text in [
        &b"part c 0"[..],
        b"part",
        b"",
        b"\n",
        b"frob x",
        b"delpart nope",
        b"delpart",
        b"part d 0 8 9",
    ] {
        assert_eq!(ctl_write(3, text).unwrap_err(), EBADCTL, "{text:?}");
    }
    // strtoull(…, 0, 0): base 0, and what it cannot read is 0
    // (devsd.c:1350-1351) — so this makes an empty partition.
    ctl_write(3, b"part hex 0x10 0x20\n").unwrap();
    ctl_write(3, b"part oct 010 011\n").unwrap();
    assert_eq!(ctl_write(3, b"part neg -1 5\n").unwrap_err(), EIO);
    ctl_write(3, b"part x abc def\n").unwrap();
    let x = open_at(spec.as_bytes(), &[b"x"], OREAD).unwrap();
    assert_eq!(stat_of(&x).length, 0);
    let mut x = open_at(spec.as_bytes(), &[b"x"], ORDWR).unwrap();
    assert_eq!(
        devsd::write(&mut x, &[1u8], 0).unwrap_err(),
        EIO,
        "an empty partition has no sector"
    );
    assert_eq!(
        ctl_text(3),
        "inquiry virtio-blk\ngeometry 192 512\npart data 0 192\npart a 8 24\npart hex 16 32\npart oct 8 9\npart x 0 0\n"
    );
    // r9's one bound the donor does not have: the name's length.
    let mut text = b"part ".to_vec();
    text.extend_from_slice(&[b'n'; 65]);
    text.extend_from_slice(b" 0 8\n");
    assert_eq!(ctl_write(3, &text).unwrap_err(), "devsd: partition name too long");
    text.truncate(5 + 64);
    text.extend_from_slice(b" 0 8\n");
    ctl_write(3, &text).unwrap();
    ctl_write(3, b"delpart nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn\n")
        .unwrap();

    // devsd.c:136-158: the deletion moves the version, and an open file
    // of the partition then answers Echange (devsd.c:766-768).
    ctl_write(3, b"delpart a\n").unwrap();
    assert!(!unit_listing(3).contains(&"a".to_string()));
    assert_eq!(devsd::read(&mut a, &mut [0u8; 16], 0).unwrap_err(), ECHANGE);
    assert_eq!(devsd::write(&mut a, &[1u8; 16], 0).unwrap_err(), ECHANGE);
    assert_eq!(devsd::stat(&a, &mut [0u8; 256]).unwrap_err(), ENONEXIST);
    // Re-added, the old file is still stale and a new one works.
    ctl_write(3, b"part a 8 24\n").unwrap();
    assert_eq!(devsd::read(&mut a, &mut [0u8; 16], 0).unwrap_err(), ECHANGE);
    // sdaddpart leaves a slot's version where sddelpart put it
    // (devsd.c:128-133 add nothing; :157 steps it): the file opened now
    // is the old file's version plus the one deletion.
    let fresh = open_at(spec.as_bytes(), &[b"a"], OREAD).unwrap();
    assert_eq!(stat_of(&fresh).vers, a.qid.vers.wrapping_add(1), "the slot's version moved once");
    let mut fresh = open_at(spec.as_bytes(), &[b"a"], ORDWR).unwrap();
    assert_eq!(devsd::read(&mut fresh, &mut [0u8; 16], 0).unwrap(), 16);

    for name in ["a", "hex", "oct", "x"] {
        ctl_write(3, format!("delpart {name}\n").as_bytes()).unwrap();
    }
    assert_eq!(unit_listing(3), ["ctl", "data"]);
}

#[test]
fn the_duplicate_search_stops_at_the_first_free_slot() {
    let _g = mounted();
    clear_parts(3);
    let spec = format!("sdF3");
    // devsd.c:85-97: the scan for a name stops at the first free slot.
    ctl_write(3, b"part d1 0 1\n").unwrap();
    ctl_write(3, b"part d2 1 2\n").unwrap();
    assert_eq!(
        ctl_write(3, b"part d2 5 6\n").unwrap_err(),
        EBADCTL,
        "found: no slot before it is free"
    );
    ctl_write(3, b"delpart d1\n").unwrap();
    // Slot 1 is free and comes before `d2`: the scan stops there and the
    // name is not found — a second `d2` is added.
    ctl_write(3, b"part d2 5 6\n").unwrap();
    assert_eq!(
        ctl_text(3),
        "inquiry virtio-blk\ngeometry 192 512\npart data 0 192\npart d2 5 6\npart d2 1 2\n"
    );
    // A walk by name takes the first — slot 1.
    let first = open_at(spec.as_bytes(), &[b"d2"], OREAD).unwrap();
    let first = stat_of(&first);
    assert_eq!((first.path, first.length), (F | (3 << 12) | (1 << 4) | 6, 512));
    // devsd.c:146-153: delpart too takes the first slot of that name.
    ctl_write(3, b"delpart d2\n").unwrap();
    let rest = open_at(spec.as_bytes(), &[b"d2"], OREAD).unwrap();
    assert_eq!(stat_of(&rest).path, F | (3 << 12) | (2 << 4) | 6);
    // A deleted slot keeps its name, so the verb finds it again — and the
    // live partition behind it survives that.
    ctl_write(3, b"delpart d2\n").unwrap();
    assert_eq!(unit_listing(3), ["ctl", "data", "d2"]);
    ctl_write(3, b"part zz 0 1\n").unwrap();
    ctl_write(3, b"delpart d2\n").unwrap();
    ctl_write(3, b"delpart zz\n").unwrap();
    assert_eq!(unit_listing(3), ["ctl", "data"]);
}

#[test]
fn the_table_grows_to_256_and_refuses_more() {
    let _g = mounted();
    clear_parts(1);
    // devsd.c:99-120: 16 slots at first, grown by 16 to NPart = 256
    // (devsd.c:51), then Enomem.
    for n in 1..=255usize {
        ctl_write(1, format!("part p{n} 0 1\n").as_bytes()).unwrap_or_else(|e| panic!("p{n}: {e}"));
    }
    assert_eq!(unit_listing(1).len(), 1 + 256, "ctl and 256 partitions");
    assert_eq!(ctl_write(1, b"part p256 0 1\n").unwrap_err(), ENOMEM);
    // The same name with the same bounds is still the no-op.
    ctl_write(1, b"part p255 0 1\n").unwrap();
    for n in 1..=255usize {
        ctl_write(1, format!("delpart p{n}\n").as_bytes()).unwrap();
    }
    assert_eq!(unit_listing(1), ["ctl", "data"]);
}

// ---------------------------------------------------------------------------
// The arithmetic, pure
// ---------------------------------------------------------------------------

#[test]
fn plan_transfer_is_the_donors_arithmetic() {
    use devsd::Transfer;
    let plan = devsd::plan_transfer;
    // Whole sectors, one or many.
    assert_eq!(plan(0, 100, 0, 512), Some(Transfer { bno: 0, nb: 1, offset: 0, len: 512 }));
    assert_eq!(plan(0, 100, 0, 513), Some(Transfer { bno: 0, nb: 2, offset: 0, len: 513 }));
    assert_eq!(plan(0, 100, 511, 2), Some(Transfer { bno: 0, nb: 2, offset: 511, len: 2 }));
    // The offset counts the file's bytes; the partition's start is added
    // to the sector (devsd.c:781).
    assert_eq!(plan(10, 1_000, 0, 1024), Some(Transfer { bno: 10, nb: 2, offset: 0, len: 1024 }));
    assert_eq!(
        plan(10, 1_000, 0, 10 * 1024),
        Some(Transfer { bno: 10, nb: 20, offset: 0, len: 10240 })
    );
    assert_eq!(
        plan(10, 20, 9 * 512 + 511, 1),
        Some(Transfer { bno: 19, nb: 1, offset: 511, len: 1 })
    );
    // Clipped at the partition's end, the byte count follows
    // (devsd.c:786-787, 811-813).
    assert_eq!(
        plan(10, 20, 0, 10 * 1024 + 1),
        Some(Transfer { bno: 10, nb: 10, offset: 0, len: 5120 })
    );
    assert_eq!(plan(10, 20, 9 * 512, 1024), Some(Transfer { bno: 19, nb: 1, offset: 0, len: 512 }));
    // The first sector at or past the end: nothing (devsd.c:788-795).
    assert_eq!(plan(10, 20, 10 * 1024, 1), None);
    assert_eq!(plan(10, 20, 1 << 40, 1), None);
    // Clipped at SDmaxio (devsd.c:783-785).
    assert_eq!(
        plan(0, 100_000, 0, 3 << 20),
        Some(Transfer { bno: 0, nb: 4096, offset: 0, len: 2 << 20 })
    );
    assert_eq!(
        plan(0, 100_000, 511, 3 << 20),
        Some(Transfer { bno: 0, nb: 4096, offset: 511, len: (2 << 20) - 511 })
    );
    // A zero length: no sector when aligned, one when not.
    assert_eq!(plan(0, 100, 512, 0), None);
    assert_eq!(plan(0, 100, 0, 0), None);
    assert_eq!(plan(0, 100, 513, 0), Some(Transfer { bno: 1, nb: 1, offset: 1, len: 0 }));
    // An offset past any disk: nothing.
    assert_eq!(plan(0, 100, u64::MAX - 1, 10), None);
    // The largest offsets and lengths, over a partition that reaches the
    // top of the u64 (no real unit's can: its end is bounded by the
    // device's sectors): no sum overflows, and what comes out is a
    // transfer inside the donor's bounds.
    for end in [100u64, u64::MAX] {
        for off in [u64::MAX - 1, u64::MAX, (1 << 63) + 511, (1 << 63) - 1] {
            for len in [0usize, 1, 512, u32::MAX as usize] {
                if let Some(t) = plan(0, end, off, len) {
                    assert!((1..=4096).contains(&t.nb), "{end} {off} {len}: {t:?}");
                    assert!(
                        t.offset < 512 && t.len as u64 + t.offset <= t.nb * 512,
                        "{end} {off} {len}: {t:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn chunks_tile_a_transfer_exactly() {
    let mut cases = 0u64;
    let mut offs: Vec<u64> = (0..600).step_by(7).collect();
    offs.extend([4095, 4096, 4097, 8191, 12_288]);
    let mut lens: Vec<usize> = (1..6000).step_by(37).collect();
    lens.extend([8192, 12_288, 12_289, 20_001]);
    for &start in &[0u64, 10, 1] {
        for &off in &offs {
            for &len in &lens {
                let Some(t) = devsd::plan_transfer(start, start + 1_000_000, off, len) else {
                    continue;
                };
                // The request's bytes, absolute.
                let lo = t.bno * 512 + t.offset;
                let hi = lo + t.len as u64;
                let (mut sector, mut left, mut region, mut pos) = (t.bno, t.nb, 0u64, 0usize);
                let mut next = lo;
                let mut sectors = 0u64;
                let mut first = true;
                while let Some(c) =
                    devsd::next_chunk(&t, &mut sector, &mut left, &mut region, &mut pos)
                {
                    assert!((1..=8).contains(&c.nsec), "one request is 1..=8 sectors");
                    assert!(c.from <= c.to && c.to <= c.bytes());
                    assert_eq!(c.sector * 512 + c.from as u64, next, "no gap and no overlap");
                    next = c.sector * 512 + c.to as u64;
                    assert_eq!(
                        c.pos as u64,
                        next - lo - (c.to - c.from) as u64,
                        "pos is the buffer's place"
                    );
                    assert_eq!(c.full, c.from == 0 && c.to == c.bytes());
                    if first {
                        assert_eq!(
                            c.from as u64, t.offset,
                            "the head begins where the request does"
                        );
                        first = false;
                    }
                    sectors += c.nsec;
                }
                assert_eq!(next, hi, "the request is covered whole");
                assert_eq!(sectors, t.nb);
                assert_eq!(pos, t.len);
                assert_eq!(left, 0);
                cases += 1;
            }
        }
    }
    assert!(cases > 40_000, "cases run: {cases}");
}

// ---------------------------------------------------------------------------
// The device's verdict, the refusals, the streaming offset
// ---------------------------------------------------------------------------

#[test]
fn a_failing_request_is_eio_and_the_unit_goes_on() {
    let _g = mounted();
    let mut d = data(0);
    FAIL_NEXT.with(|f| f.set(Fail::Io));
    assert_eq!(devsd::write(&mut d, &[0xEEu8; 512], 0).unwrap_err(), EIO);
    assert!(disk(0).iter().all(|&b| b == 0), "a failed write lands nothing");
    FAIL_NEXT.with(|f| f.set(Fail::Io));
    assert_eq!(devsd::read(&mut d, &mut [0u8; 512], 0).unwrap_err(), EIO);
    // The failed write asked for no flush, and the failed read nothing more.
    assert_eq!(requests(), vec![(T_OUT, 0, 512), (T_IN, 0, 512)]);
    // The unit was released on the error's path.
    assert_eq!(devsd::write(&mut d, &[0xEEu8; 512], 512).unwrap(), 512);
    assert_eq!(requests(), vec![(T_OUT, 1, 512), (T_FLUSH, 0, 0)]);
}

#[test]
fn a_unit_that_needs_a_flush_after_every_write_gets_one_and_one_with_its_cache_off_gets_none() {
    let _g = mounted();
    // Two devices, one negotiation apart: unit 0 negotiated FLUSH and not
    // CONFIG_WCE (its cache state is unknown), unit 1 set its write-back
    // cache off.  The flag is per unit: a FLUSH to the second would be a
    // request it never negotiated.
    FLUSH_UNITS.with(|f| f.set(0b0000_0001));
    let mut off = data(1);
    assert_eq!(devsd::write(&mut off, &[0x11u8; 3], 5).unwrap(), 3);
    assert_eq!(
        requests(),
        vec![(T_IN, 0, 512), (T_OUT, 0, 512)],
        "no FLUSH on a write-through unit"
    );
    let mut on = data(0);
    assert_eq!(devsd::write(&mut on, &[0x11u8; 3], 5).unwrap(), 3);
    assert_eq!(requests(), vec![(T_IN, 0, 512), (T_OUT, 0, 512), (T_FLUSH, 0, 0)]);
    // A read on the flushing unit asks for no flush of its own.
    assert_eq!(devsd::read(&mut on, &mut [0u8; 3], 5).unwrap(), 3);
    assert_eq!(requests(), vec![(T_IN, 0, 512)]);
    // One FLUSH closes a multi-request write (nine sectors are two
    // requests: eight, then one): it covers every OUT before it.
    assert_eq!(devsd::write(&mut on, &[0x22u8; 9 * 512], 0).unwrap(), 9 * 512);
    assert_eq!(requests(), vec![(T_OUT, 0, 4096), (T_OUT, 8, 512), (T_FLUSH, 0, 0)]);
}

#[test]
fn directories_and_sdctl_refuse_what_the_donor_refuses() {
    let _g = mounted();
    let mut root = devsd::attach(b"").unwrap();
    // sdwrite's default arm (devsd.c:1263-1264).
    assert_eq!(devsd::write(&mut root, b"x", u64::MAX).unwrap_err(), EPERM);
    // devopen: a directory opens OREAD-only.
    assert_eq!(err_of(devsd::open(&root, OWRITE)), EISDIR);
    let u0 = devsd::walk(&root, b"sdF0").unwrap();
    assert_eq!(err_of(devsd::open(&u0, ORDWR)), EISDIR);
    assert!(devsd::open(&u0, OREAD).is_ok());
    // sdctl reads what the controllers report — nothing — and its write
    // is the donor's nil wtopctl.
    let mut sdctl = open_at(b"", &[b"sdctl"], OREAD).unwrap();
    assert_eq!(devsd::read(&mut sdctl, &mut [0u8; 16], u64::MAX).unwrap(), 0);
    let mut sdctl = open_at(b"", &[b"sdctl"], OWRITE).unwrap();
    for text in [&b"config"[..], b"virtio x", b"sdF0 x"] {
        assert_eq!(devsd::write(&mut sdctl, text, u64::MAX).unwrap_err(), EBADCTL, "{text:?}");
    }
    // The eve gate: sdctl and a unit's ctl open for WRITING to the host
    // owner alone; anyone may read them, and the data file is not gated
    // (its 0640 is reported, not enforced — like every local r9 device).
    crate::devcons::tests::set_stub_user(b"norbert");
    let ctl = devsd::walk(&u0, b"ctl").unwrap();
    assert_eq!(err_of(devsd::open(&ctl, OWRITE)), EPERM);
    assert_eq!(err_of(devsd::open(&ctl, ORDWR)), EPERM);
    assert!(devsd::open(&ctl, OREAD).is_ok());
    let sdctl = devsd::walk(&root, b"sdctl").unwrap();
    assert_eq!(err_of(devsd::open(&sdctl, OWRITE)), EPERM);
    assert!(devsd::open(&sdctl, OREAD).is_ok());
    assert!(open_at(b"sdF0", &[b"data"], ORDWR).is_ok());
    crate::devcons::tests::set_stub_user(b"glenda");
    assert!(devsd::open(&ctl, OWRITE).is_ok(), "the host owner's own write-open");
}

#[test]
fn streaming_reads_and_writes_advance_the_chan_offset() {
    let _g = mounted();
    let mut d = data(0);
    assert_eq!(devsd::write(&mut d, &[0x77u8; 2000], u64::MAX).unwrap(), 2000);
    assert_eq!(d.offset, 2000);
    let mut buf = [0u8; 1000];
    assert_eq!(devsd::read(&mut d, &mut buf, u64::MAX).unwrap(), 1000);
    assert_eq!(
        (d.offset, buf[0]),
        (3000, 0x00),
        "the streaming read went on from 2000: zeros past the write"
    );
    // An explicit offset reads the same bytes and leaves the streaming one
    // where it was.
    assert_eq!(devsd::read(&mut d, &mut buf, 0).unwrap(), 1000);
    assert_eq!((d.offset, buf[0]), (3000, 0x77));
    assert_eq!(
        devsd::write(&mut d, &[0x88u8; 100], 0).unwrap(),
        100,
        "and a write at an explicit offset too"
    );
    assert_eq!(d.offset, 3000);
    // Back to the streaming one, where it was.
    assert_eq!(devsd::read(&mut d, &mut buf, u64::MAX).unwrap(), 1000);
    assert_eq!((d.offset, buf[0]), (4000, 0x00));
    // The end of the disk: the offset stops there, and a zero count does
    // not move it.
    let mut big = vec![0u8; 70_000];
    assert_eq!(devsd::read(&mut d, &mut big, u64::MAX).unwrap(), (64 * 1024 - 4000) as u64);
    assert_eq!(d.offset, 64 * 1024);
    assert_eq!(devsd::read(&mut d, &mut buf, u64::MAX).unwrap(), 0);
    assert_eq!(d.offset, 64 * 1024);
}

#[test]
fn mbr_partitions_register_p1_boot_and_p2_fossil() {
    let _g = mounted();
    let mut mbr = [0u8; 512];
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    // Entry 1: FAT32 LBA (0x0C) sectors 2..32
    mbr[446 + 4] = 0x0C;
    mbr[446 + 8..446 + 12].copy_from_slice(&2u32.to_le_bytes());
    mbr[446 + 12..446 + 16].copy_from_slice(&30u32.to_le_bytes());
    // Entry 2: Plan 9 (0x39) sectors 32..128
    mbr[462 + 4] = 0x39;
    mbr[462 + 8..462 + 12].copy_from_slice(&32u32.to_le_bytes());
    mbr[462 + 12..462 + 16].copy_from_slice(&96u32.to_le_bytes());

    devsd::register_mbr_partitions(0, &mbr);
    let listing = unit_listing(0);
    assert!(listing.contains(&"p1".to_string()));
    assert!(listing.contains(&"boot".to_string()));
    assert!(listing.contains(&"p2".to_string()));
    assert!(listing.contains(&"fossil".to_string()));

    let mut p2 = open_at(b"", &[b"sdF0", b"fossil"], OWRITE).unwrap();
    assert_eq!(devsd::write(&mut p2, &[0xAB; 512], 0).unwrap(), 512);
    assert_eq!(&disk(0)[32 * 512..33 * 512], &[0xAB; 512]);
    for name in ["p1", "boot", "p2", "fossil"] {
        ctl_write(0, format!("delpart {name}\n").as_bytes()).unwrap();
    }
}

#[test]
fn gpt_partitions_register_named_firmware_and_data_entries() {
    let _g = mounted();
    let mut gpt = vec![0u8; 512 + 32 * 512];
    gpt[..8].copy_from_slice(b"EFI PART");
    gpt[12..16].copy_from_slice(&92u32.to_le_bytes());
    gpt[72..80].copy_from_slice(&2u64.to_le_bytes());
    gpt[80..84].copy_from_slice(&128u32.to_le_bytes());
    gpt[84..88].copy_from_slice(&128u32.to_le_bytes());
    let entries: [(usize, &str, u64, u64); 3] = [
        (0, "opensbi", 8, 9),
        (1, "bootfs", 16, 24),
        (2, "r9nvram", 32, 40),
    ];
    for (index, name, first, last) in entries {
        let at = 512 + index * 128;
        gpt[at] = 0xaf;
        gpt[at + 32..at + 40].copy_from_slice(&first.to_le_bytes());
        gpt[at + 40..at + 48].copy_from_slice(&last.to_le_bytes());
        for (i, ch) in name.encode_utf16().enumerate() {
            gpt[at + 56 + i * 2..at + 58 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }
    }
    devsd::register_gpt_partitions(0, &gpt);
    let listing = unit_listing(0);
    for name in ["opensbi", "bootfs", "r9nvram"] {
        assert!(listing.contains(&name.to_string()), "missing {name}");
    }
    let mut boot = open_at(b"", &[b"sdF0", b"bootfs"], OWRITE).unwrap();
    assert_eq!(devsd::write(&mut boot, &[0xCD; 512], 0).unwrap(), 512);
    assert_eq!(&disk(0)[16 * 512..17 * 512], &[0xCD; 512]);
    for name in ["opensbi", "bootfs", "r9nvram"] {
        ctl_write(0, format!("delpart {name}\n").as_bytes()).unwrap();
    }
}

// The claim the publication rests on: a unit's waiter list holds its
// capacity from the bind on, so a registration under the transfer lock
// only pushes (the heap's rank is below that lock's — nothing under it may
// allocate or free; the ranked-heap binary port/tests/devsd_heap_rank.rs
// runs the publication itself under that rule).
#[test]
fn every_units_waiter_list_has_its_capacity_from_the_publication() {
    let _g = mounted();
    for unit in 0..devsd::MAX_UNITS {
        let capacity = devsd::waiter_capacity(unit).expect("the unit's transfer slot");
        assert!(capacity >= crate::MAX_WAITERS, "unit {unit}: {capacity}");
    }
}

// The authenticated Tier-2 seam over a raw #S partition: whole-block
// read/write through the partition's extent, TRIM, and the channel/mode
// refusals.
#[test]
fn swap_device_adapter_uses_the_partition_and_discards() {
    let _g = mounted();
    let root = devsd::attach(b"").unwrap();
    let unit = devsd::walk(&root, b"sdF0").unwrap();
    let data = devsd::walk(&unit, b"data").unwrap();
    let open = devsd::open(&data, ORDWR).unwrap();
    let dev = devsd::open_swap_device(&open).expect("a raw #S partition opens");
    assert_eq!(dev.total_blocks(), 16, "64 KiB unit 0 is sixteen 4 KiB blocks");

    let mut page = [0u8; 4096];
    for (i, b) in page.iter_mut().enumerate() {
        *b = (i as u8) ^ 0xA5;
    }
    dev.write_block(0, &page).expect("whole-block write");
    let mut back = [0u8; 4096];
    dev.read_block(0, &mut back).expect("whole-block read");
    assert_eq!(back, page);

    dev.discard_block(0).expect("discard");
    let mut zero = [0xFFu8; 4096];
    dev.read_block(0, &mut zero).expect("read after trim");
    assert_eq!(zero, [0u8; 4096], "TRIM zeroes the mock medium");
    assert!(dev.read_block(16, &mut back).is_err(), "past the partition end");

    let read_only = devsd::open(&data, OREAD).unwrap();
    assert_eq!(
        devsd::open_swap_device(&read_only).err(),
        Some("swap: #S partition must be open ORDWR")
    );

    let pipe = crate::dat::Chan::new(
        crate::dat::DEV_PIPE,
        crate::dat::Qid { path: 0, vers: 0, typ: crate::dat::QTFILE },
        ORDWR,
    );
    assert_eq!(
        devsd::open_swap_device(&pipe).err(),
        Some(crate::swap::SWAP_BAD_CHANNEL_MSG)
    );

    let mesh = crate::dat::Chan::new(
        crate::dat::DEV_MESH,
        crate::dat::Qid { path: 0, vers: 0, typ: crate::dat::QTFILE },
        ORDWR,
    );
    assert_eq!(
        devsd::open_swap_device(&mesh).err(),
        Some(crate::swap::SWAP_M_RING_MSG)
    );
}

#[test]
fn part_rejects_reserved_or_slash_names_and_max_sector_swap_discard_bounds_check() {
    let _g = mounted();
    let root = devsd::attach(b"").unwrap();
    let unit = devsd::walk(&root, b"sdF0").unwrap();
    let ctl = devsd::walk(&unit, b"ctl").unwrap();
    let mut ctl = devsd::open(&ctl, OWRITE).unwrap();

    for bad in [&b"part ctl 0 10\n"[..], b"part . 0 10\n", b"part .. 0 10\n", b"part a/b 0 10\n"] {
        assert_eq!(
            devsd::write(&mut ctl, bad, 0).err(),
            Some(EBADCTL),
            "accepted invalid partition spec: {:?}",
            core::str::from_utf8(bad)
        );
    }

    // Large partition `[0, u64::MAX)` must not saturate `blocks` via `sectors * 512 / 4096`
    // and must reject out-of-bounds `discard_block(u64::MAX)` with `BadSlot` before I/O.
    let huge = devsd::swap_dev_for_extent_test(0, u64::MAX).unwrap();
    assert_eq!(huge.total_blocks(), u64::MAX / 8);
    assert_eq!(huge.discard_block(u64::MAX), Err(crate::swap_blk::SwapBlkError::BadSlot));
    assert_eq!(huge.discard_block(u64::MAX / 8), Err(crate::swap_blk::SwapBlkError::BadSlot));
}

// ---------------------------------------------------------------------------
// Explicit durability barrier: capability, ordering, failure propagation
// ---------------------------------------------------------------------------

#[test]
fn explicit_flush_orders_prior_writes_and_propagates_every_failure() {
    let _g = mounted();
    set_durability(0, SdDurability::Flush);
    // Ordinary writes on unit 0: no auto-flush, so sync's FLUSH is the one
    // barrier after the OUTs.
    FLUSH_UNITS.with(|f| f.set(f.get() & !1));
    let mut d = data(0);
    assert_eq!(devsd::write(&mut d, &[0x33u8; 1024], 0).unwrap(), 1024);
    assert_eq!(requests(), vec![(T_OUT, 0, 1024)]);
    assert_eq!(devsd::sync(&d), Ok(()));
    assert_eq!(requests(), vec![(T_FLUSH, 0, 0)], "all prior OUTs precede one FLUSH");

    assert_eq!(devsd::write(&mut d, &[0x44u8; 9 * 512], 0).unwrap(), 9 * 512);
    assert_eq!(requests(), vec![(T_OUT, 0, 4096), (T_OUT, 8, 512)]);
    assert_eq!(devsd::sync(&d), Ok(()));
    assert_eq!(requests(), vec![(T_FLUSH, 0, 0)], "one FLUSH covers the whole write");

    for mode in [
        Fail::Unsup,
        Fail::Io,
        Fail::Irq,
        Fail::Short,
        Fail::PollUnsup,
        Fail::PollIo,
        Fail::PostUnsup,
    ] {
        FAIL_NEXT.with(|f| f.set(mode));
        let err = devsd::sync(&d).unwrap_err();
        if matches!(mode, Fail::Unsup | Fail::PollUnsup | Fail::PostUnsup) {
            assert_eq!(err, devsd::EUNSUP, "{mode:?}");
            assert!(err.contains("not implement"), "{mode:?}: {err}");
        } else if mode == Fail::Short {
            assert!(err.contains("short"), "{mode:?}: {err}");
        } else {
            assert_eq!(err, EIO, "{mode:?}");
        }
        assert_eq!(devsd::sync(&d), Ok(()), "unit released and usable after {mode:?}");
        let _ = requests();
    }
}

#[test]
fn explicit_barrier_respects_the_published_durability_capability() {
    let _g = mounted();
    set_durability(0, SdDurability::Flush);
    set_durability(1, SdDurability::WriteThrough);
    set_durability(2, SdDurability::Unsupported);
    FLUSH_UNITS.with(|f| f.set(0));
    let d0 = data(0);
    assert_eq!(devsd::sync(&d0), Ok(()));
    assert_eq!(requests(), vec![(T_FLUSH, 0, 0)], "Flush requires a real FLUSH");

    let d1 = data(1);
    assert_eq!(devsd::sync(&d1), Ok(()));
    assert!(requests().is_empty(), "negotiated WriteThrough needs no FLUSH");

    let d2 = data(2);
    let err = devsd::sync(&d2).unwrap_err();
    assert_eq!(err, devsd::EUNSUP);
    assert!(err.contains("not implement"), "Unsupported classifies as unsupported: {err}");
    assert!(requests().is_empty(), "Unsupported never posts a fake FLUSH");
}

#[test]
fn sync_validates_the_partition_channel_and_rejects_stale_partitions() {
    let _g = mounted();
    set_durability(0, SdDurability::WriteThrough);
    set_durability(3, SdDurability::WriteThrough);

    let pipe = Chan::new(
        crate::dat::DEV_PIPE,
        crate::dat::Qid { path: 0, vers: 0, typ: crate::dat::QTFILE },
        ORDWR,
    );
    assert!(devsd::sync(&pipe).is_err(), "non-DEV_SD channel is rejected");

    let root = devsd::attach(b"").unwrap();
    assert!(devsd::sync(&root).is_err(), "directory channel is rejected");
    let unit = devsd::walk(&root, b"sdF0").unwrap();
    assert!(devsd::sync(&unit).is_err(), "unit directory is rejected");
    let ctl = devsd::open(&devsd::walk(&unit, b"ctl").unwrap(), OREAD).unwrap();
    assert!(devsd::sync(&ctl).is_err(), "ctl file is not a partition file");

    clear_parts(3);
    ctl_write(3, b"part s 0 8\n").unwrap();
    let stale = open_at(b"sdF3", &[b"s"], ORDWR).unwrap();
    ctl_write(3, b"delpart s\n").unwrap();
    assert_eq!(devsd::sync(&stale).unwrap_err(), ECHANGE);
    ctl_write(3, b"part s 0 8\n").unwrap();
    assert_eq!(devsd::sync(&stale).unwrap_err(), ECHANGE, "re-added partition stays stale");
    ctl_write(3, b"delpart s\n").unwrap();

    let valid = open_at(b"sdF3", &[b"data"], OREAD).unwrap();
    assert_eq!(devsd::sync(&valid), Ok(()), "a valid partition syncs");
}

#[test]
fn swap_device_barriers_respect_durability_and_map_unsupported() {
    let _g = mounted();
    FLUSH_UNITS.with(|f| f.set(0));
    let root = devsd::attach(b"").unwrap();
    let unit = devsd::walk(&root, b"sdF0").unwrap();
    let open = devsd::open(&devsd::walk(&unit, b"data").unwrap(), ORDWR).unwrap();
    let dev = devsd::open_swap_device(&open).expect("raw partition opens");

    let page = [0x5Au8; 4096];
    set_durability(0, SdDurability::WriteThrough);
    dev.write_block_fua(0, &page).expect("write-through FUA writes");
    assert_eq!(requests(), vec![(T_OUT, 0, 4096)], "no FLUSH on write-through FUA");
    assert_eq!(disk(0)[..4096], page);
    dev.flush().expect("write-through flush");
    assert!(requests().is_empty(), "write-through flush issues no request");

    set_durability(0, SdDurability::Flush);
    dev.write_block_fua(1, &page).expect("flush FUA writes then flushes");
    assert_eq!(requests(), vec![(T_OUT, 8, 4096), (T_FLUSH, 0, 0)]);
    dev.flush().expect("flush barrier");
    assert_eq!(requests(), vec![(T_FLUSH, 0, 0)]);

    FAIL_NEXT.with(|f| f.set(Fail::Unsup));
    assert_eq!(dev.flush(), Err(SwapBlkError::Unsupported));
    FAIL_NEXT.with(|f| f.set(Fail::Io));
    assert_eq!(dev.flush(), Err(SwapBlkError::Io));
    let _ = requests();

    // A clipped/short write never reaches the FLUSH or claims durability.
    let short = devsd::swap_dev_with_blocks_for_test(0, 7, 1).unwrap();
    assert_eq!(short.write_block_fua(0, &page), Err(SwapBlkError::Io));
    assert_eq!(requests(), vec![(T_OUT, 0, 7 * 512)], "short write never flushes");

    // A raspi4b-like stub (no proven barrier): both FUA and flush fail
    // closed as Unsupported and issue no request or write.
    set_durability(0, SdDurability::Unsupported);
    let before = disk(0);
    assert_eq!(dev.flush(), Err(SwapBlkError::Unsupported));
    assert_eq!(dev.write_block_fua(2, &page), Err(SwapBlkError::Unsupported));
    assert!(requests().is_empty());
    assert_eq!(disk(0), before);
}
