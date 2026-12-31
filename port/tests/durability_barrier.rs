//! Durability barrier pins: unsupported never succeeds, explicit barriers
//! order prior writes, and crash-model fixtures recover only complete states.
//!
//! These are host-model pins. They do not claim physical power-loss proof;
//! the QEMU gates in `gates/storage/durability-powerfail.expect` cover the
//! forced-cut venue.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, Once};

use port::dat::{Chan, DEV_CONS, DEV_MNT, DEV_PIPE, DEV_ROOT, ORDWR, Qid, QTDIR, QTFILE};
use port::devsd::{self, BlkReq, SdData, SdDriverOps, SdDurability, SdHooks};
use port::{Result, devcons, namec};
use venti::blockdev::{
    BlockDevice, DevError, DurableBlockDevice, DurabilityCapability, MemDevice, SparseDevice,
};

// ---------------------------------------------------------------------------
// Mock #S driver: three units, one per durability capability.
// ---------------------------------------------------------------------------

const SECTOR: usize = 512;
const UNITS: usize = 3;
const UNIT_SECTORS: usize = 64;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = devsd::VIRTIO_BLK_T_FLUSH;
const EIO: &str = "devsd: i/o error";

static TEST_LOCK: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();
static USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct MockState {
    disks: Vec<Vec<u8>>,
    slot: Vec<u8>,
    pending: Option<(usize, BlkReq, Option<Vec<u8>>, u32, PendingOutcome)>,
    reaped: u16,
    requests: Vec<(usize, u32, u64, u32)>,
    next_failure: Option<NextFailure>,
}

#[derive(Clone, Copy)]
enum PendingOutcome {
    Ok,
    CompleteFalse,
    PollFalse,
}

#[derive(Clone, Copy)]
enum NextFailure {
    Post(&'static str),
    CompleteFalse,
    PollFalse,
}

static MOCK: Mutex<Option<MockState>> = Mutex::new(None);

impl MockState {
    fn fresh() -> MockState {
        MockState {
            disks: (0..UNITS).map(|_| vec![0u8; UNIT_SECTORS * SECTOR]).collect(),
            slot: Vec::new(),
            pending: None,
            reaped: 0,
            requests: Vec::new(),
            next_failure: None,
        }
    }
}

fn with_mock<T>(f: impl FnOnce(&mut MockState) -> T) -> T {
    let mut guard = MOCK.lock().unwrap_or_else(|p| p.into_inner());
    let st = guard.get_or_insert_with(MockState::fresh);
    f(st)
}

fn reset_mock() {
    with_mock(|st| *st = MockState::fresh());
}

fn current_user() -> Vec<u8> {
    USER.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn set_user(user: Vec<u8>) {
    *USER.lock().unwrap_or_else(|p| p.into_inner()) = user;
}

fn mock_capacity(_unit: usize) -> u64 {
    UNIT_SECTORS as u64
}

fn mock_post(unit: usize, req: BlkReq, data: SdData<'_>) -> Result<()> {
    let (bytes, len) = match data {
        SdData::None => (None, 0),
        SdData::Read { len } => (None, len),
        SdData::Write(bytes) => (Some(bytes.to_vec()), bytes.len() as u32),
        SdData::Discard { sectors } => (None, sectors),
    };
    let mut post_err = None;
    with_mock(|st| {
        st.requests.push((unit, req.typ, req.sector, len));
        let failure = st.next_failure.take();
        if let Some(NextFailure::Post(err)) = failure {
            post_err = Some(err);
            return;
        }
        let outcome = match failure {
            Some(NextFailure::CompleteFalse) => PendingOutcome::CompleteFalse,
            Some(NextFailure::PollFalse) => PendingOutcome::PollFalse,
            _ => PendingOutcome::Ok,
        };
        assert!(st.pending.is_none(), "devsd posted a second request while one was outstanding");
        st.pending = Some((unit, req, bytes, len, outcome));
    });
    match post_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn mock_take(_unit: usize, out: &mut [u8]) -> Result<()> {
    with_mock(|st| {
        assert_eq!(st.slot.len(), out.len(), "take: slot holds exactly the request bytes");
        out.copy_from_slice(&st.slot);
    });
    Ok(())
}

fn mock_queue_state(unit: usize) -> (bool, u16) {
    with_mock(|st| (st.pending.as_ref().is_some_and(|p| p.0 == unit), st.reaped))
}

fn mock_poll(_unit: usize) -> Option<Result<()>> {
    with_mock(|st| match st.pending.as_ref().map(|p| p.4) {
        Some(PendingOutcome::PollFalse) => {
            st.pending.take();
            st.reaped = st.reaped.wrapping_add(1);
            Some(Err(EIO))
        }
        _ => None,
    })
}

fn mock_block() {
    let (unit, ok) = with_mock(|st| {
        let Some((unit, req, bytes, len, outcome)) = st.pending.take() else {
            panic!("devsd parked with no request outstanding");
        };
        st.reaped = st.reaped.wrapping_add(1);
        let ok = matches!(outcome, PendingOutcome::Ok);
        if ok {
            let disk = &mut st.disks[unit];
            let at = req.sector as usize * SECTOR;
            match bytes {
                Some(data) => {
                    assert!(at + data.len() <= disk.len(), "write past mock disk end");
                    disk[at..at + data.len()].copy_from_slice(&data);
                }
                None if req.typ == T_IN => {
                    assert!(at + len as usize <= disk.len(), "read past mock disk end");
                    st.slot = disk[at..at + len as usize].to_vec();
                }
                None => {}
            }
        }
        (unit, ok)
    });
    devsd::completed(unit, ok);
}

fn mock_flush_after_write(_unit: usize) -> bool {
    false
}

fn mock_durability(unit: usize) -> SdDurability {
    match unit {
        0 => SdDurability::WriteThrough,
        1 => SdDurability::Flush,
        _ => SdDurability::Unsupported,
    }
}

fn init_driver() {
    INIT.call_once(|| {
        devcons::set_user_hooks(devcons::UserHooks { current: current_user, set: set_user });
        devsd::set_hooks(SdHooks {
            current: || 7,
            block: mock_block,
            wake: |_| {},
            note_pending: || false,
        });
        devsd::publish_driver(SdDriverOps {
            units: UNITS,
            capacity: mock_capacity,
            post: mock_post,
            take: mock_take,
            flush_after_write: mock_flush_after_write,
            queue_state: mock_queue_state,
            poll: mock_poll,
            durability: mock_durability,
        });
    });
}

fn locked_driver() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    init_driver();
    set_user(b"glenda".to_vec());
    reset_mock();
    guard
}

fn open_part(unit: usize, name: &[u8], mode: u32) -> Chan {
    let spec = format!("sdF{unit}");
    let mut c = devsd::attach(spec.as_bytes()).expect("attach");
    c = devsd::walk(&c, name).expect("walk");
    devsd::open(&c, mode).expect("open")
}

fn expect_err(result: Result<()>) -> &'static str {
    match result {
        Ok(()) => panic!("expected a refusal, got Ok(())"),
        Err(err) => err,
    }
}

fn requests() -> Vec<(usize, u32, u64, u32)> {
    with_mock(|st| st.requests.clone())
}

fn clear_requests() {
    with_mock(|st| st.requests.clear());
}

fn set_failure(failure: Option<NextFailure>) {
    with_mock(|st| st.next_failure = failure);
}

// ---------------------------------------------------------------------------
// The named pins.
// ---------------------------------------------------------------------------

#[test]
fn sync_syscall_requires_real_backend_and_never_succeeds_on_unsupported_device() {
    let _guard = locked_driver();

    for (dev, typ) in [
        (DEV_CONS, QTFILE),
        (DEV_PIPE, QTFILE),
        (DEV_ROOT, QTDIR),
        (DEV_MNT, QTFILE),
    ] {
        let c = Chan::new(dev, Qid { path: 1, vers: 0, typ }, ORDWR);
        let err = expect_err(namec::sync_chan(&c));
        assert!(
            err.contains("not implement") || err.contains("not a mounted session"),
            "unsupported device {dev}: unexpected refusal {err:?}"
        );
    }

    let ctl = devsd::walk(&devsd::attach(b"sdF1").expect("attach"), b"ctl")
        .expect("walk ctl");
    let ctl = devsd::open(&ctl, 0).expect("open ctl");
    assert!(namec::sync_chan(&ctl).is_err(), "a #S ctl channel is not a barrier");

    let unsupported = open_part(2, b"data", ORDWR);
    let err = expect_err(namec::sync_chan(&unsupported));
    let lower = err.to_ascii_lowercase();
    assert!(
        lower.contains("unsupported") || lower.contains("not implement"),
        "unsupported #S refusal must name unsupported, got {err:?}"
    );
    assert!(
        requests().iter().all(|r| r.1 != T_FLUSH),
        "unsupported #S must not issue a fake FLUSH"
    );

    let through = open_part(0, b"data", ORDWR);
    namec::sync_chan(&through).expect("negotiated write-through barrier succeeds");
    assert!(requests().is_empty(), "write-through barrier is satisfied by serialization, not a request");

    let flush = open_part(1, b"data", ORDWR);
    namec::sync_chan(&flush).expect("flush-capable barrier completes a FLUSH");
    assert_eq!(
        requests().iter().filter(|r| r.1 == T_FLUSH).count(),
        1,
        "flush-capable barrier issues exactly one FLUSH"
    );

    let std_fs = include_str!("../../sys/src/libstd_r9/overlay/files/std/src/sys/fs/r9.rs");
    assert!(std_fs.contains("raw::sync"), "std fsync/datasync must issue the fd sync syscall");
    for arch in ["x86_64", "aarch64", "riscv64"] {
        let raw = match arch {
            "x86_64" => include_str!("../../sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs"),
            "aarch64" => include_str!("../../sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs"),
            _ => include_str!("../../sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs"),
        };
        assert!(raw.contains("pub fn sync"), "raw syscall wrapper for sync is missing");
        let dispatch = match arch {
            "x86_64" => include_str!("../../x86_64/src/syscall.rs"),
            "aarch64" => include_str!("../../aarch64/src/syscall.rs"),
            _ => include_str!("../../riscv64/src/syscall.rs"),
        };
        assert!(dispatch.contains("sync_chan"), "{arch} dispatch must reach namec::sync_chan");
    }
}

#[test]
fn devsd_explicit_flush_orders_all_prior_writes_and_propagates_unsup() {
    let _guard = locked_driver();
    let mut data = open_part(1, b"data", ORDWR);

    devsd::write(&mut data, &[0x11u8; 1024], 0).expect("first write");
    devsd::write(&mut data, &[0x22u8; 1024], 4096).expect("second write");
    let before = requests();
    assert!(before.iter().all(|r| r.1 == T_OUT), "ordinary writes before sync are OUTs");
    assert!(before.len() >= 2, "two writes posted prior OUTs");

    devsd::sync(&data).expect("explicit FLUSH succeeds on a Flush unit");
    let after = requests();
    assert_eq!(after.len(), before.len() + 1, "sync adds exactly one request");
    assert_eq!(after[..before.len()], before[..], "all prior OUTs precede the FLUSH");
    let last = *after.last().unwrap();
    assert_eq!((last.0, last.1, last.2), (1, T_FLUSH, 0), "last request is the unit FLUSH");

    // Driver status UNSUP (post refusal) is never success.
    reset_mock();
    let mut data = open_part(1, b"data", ORDWR);
    devsd::write(&mut data, &[0x33u8; 512], 0).expect("write");
    set_failure(Some(NextFailure::Post("devsd: flush unsupported")));
    let err = expect_err(devsd::sync(&data));
    assert!(err.to_ascii_lowercase().contains("unsupported"), "UNSUP must propagate: {err:?}");

    // IOERR completion is never success.
    reset_mock();
    let mut data = open_part(1, b"data", ORDWR);
    devsd::write(&mut data, &[0x44u8; 512], 0).expect("write");
    set_failure(Some(NextFailure::CompleteFalse));
    let err = expect_err(devsd::sync(&data));
    assert!(err.contains("i/o error") || err.contains("io error"), "IOERR must propagate: {err:?}");

    // Poll/IRQ failure is never success.
    reset_mock();
    let mut data = open_part(1, b"data", ORDWR);
    devsd::write(&mut data, &[0x55u8; 512], 0).expect("write");
    set_failure(Some(NextFailure::PollFalse));
    let err = expect_err(devsd::sync(&data));
    assert!(err.contains("i/o error") || err.contains("io error"), "poll failure must propagate: {err:?}");

    // A failed/short write never becomes success; a later explicit FLUSH still
    // orders whatever completed and reports its own failure honestly.
    reset_mock();
    let mut data = open_part(1, b"data", ORDWR);
    let end = (UNIT_SECTORS * SECTOR) as u64;
    let err = expect_err(devsd::write(&mut data, &[0x66u8; 512], end).map(|_| ()));
    assert_eq!(err, EIO, "a write at the partition end is refused");
    let mut clipped = open_part(1, b"data", ORDWR);
    let n = devsd::write(&mut clipped, &[0x77u8; 1024], end - 512).expect("clipped write");
    assert_eq!(n, 512, "the write lands short at the partition end, never a full success");
    devsd::sync(&data).expect("explicit FLUSH after short write");
    assert!(
        requests().iter().filter(|r| r.1 == T_FLUSH).count() == 1,
        "the sync issues one FLUSH after the short write"
    );
}

#[test]
fn devsd_write_through_barrier_requires_negotiated_cache_off() {
    let _guard = locked_driver();

    let mut through = open_part(0, b"data", ORDWR);
    devsd::write(&mut through, &[0x12u8; 512], 0).expect("write-through write");
    clear_requests();
    devsd::sync(&through).expect("write-through barrier succeeds without FLUSH");
    assert!(requests().is_empty(), "write-through sync must not issue a FLUSH or any request");

    let flush = open_part(1, b"data", ORDWR);
    clear_requests();
    devsd::sync(&flush).expect("Flush barrier completes a FLUSH");
    let r = requests();
    assert_eq!(r.len(), 1, "Flush durability never succeeds without a FLUSH");
    assert_eq!(r[0].1, T_FLUSH);

    let unsupported = open_part(2, b"data", ORDWR);
    clear_requests();
    assert!(devsd::sync(&unsupported).is_err(), "Unsupported never succeeds");
    assert!(requests().is_empty(), "Unsupported never issues a request");

    // The raspi4b FLUSH/DISCARD Ok(()) stub must be gone until a real SD cache
    // barrier exists; Unsupported is its published capability.
    let board = include_str!("../../aarch64/src/platform/raspi4b/board.rs");
    assert!(
        !board.contains("(VIRTIO_BLK_T_FLUSH, _) | (VIRTIO_BLK_T_DISCARD, _) => Ok(())"),
        "raspi4b still answers FLUSH with a fake Ok(())"
    );
    assert!(
        board.contains("SdDurability::Unsupported"),
        "raspi4b must publish SdDurability::Unsupported"
    );
}

#[test]
fn file_block_device_preserves_unsupported_flush() {
    // MemDevice and SparseDevice are crash-model fixtures only: explicitly
    // Volatile, never production durable devices.
    let mem = MemDevice::new(4096);
    assert!(matches!(
        <MemDevice as DurableBlockDevice>::capability(&mem),
        DurabilityCapability::Volatile
    ));
    let sparse = SparseDevice::new(4096);
    assert!(matches!(
        <SparseDevice as DurableBlockDevice>::capability(&sparse),
        DurabilityCapability::Volatile
    ));

    // A local durable-device double preserves Unsupported distinct from Io and
    // exercises the default write-through-then-flush FUA contract.
    let mut unsupported = TestDurableDev::new(DurabilityCapability::Unsupported, Err(DevError::Unsupported));
    assert!(matches!(
        <TestDurableDev as DurableBlockDevice>::capability(&unsupported),
        DurabilityCapability::Unsupported
    ));
    assert_eq!(
        <TestDurableDev as DurableBlockDevice>::flush(&mut unsupported),
        Err(DevError::Unsupported)
    );
    unsupported.order.clear();
    assert_eq!(
        <TestDurableDev as DurableBlockDevice>::write_fua(&mut unsupported, 0, b"abc"),
        Err(DevError::Unsupported),
        "default FUA is write then flush and preserves the flush error"
    );
    assert_eq!(unsupported.order, ["write", "flush"], "FUA strictly writes then flushes");

    let mut io = TestDurableDev::new(DurabilityCapability::FlushFua, Err(DevError::Io));
    assert_eq!(<TestDurableDev as DurableBlockDevice>::flush(&mut io), Err(DevError::Io));
    assert_ne!(
        DevError::Unsupported,
        DevError::Io,
        "Unsupported and Io remain distinct categories"
    );

    let mut wt = TestDurableDev::new(DurabilityCapability::WriteThrough, Ok(()));
    assert_eq!(
        <TestDurableDev as DurableBlockDevice>::write_fua(&mut wt, 0, b"xyz"),
        Ok(())
    );
    assert_eq!(&wt.data[..3], b"xyz");
    assert_eq!(wt.order, ["write", "flush"]);

    for adapter in [
        include_str!("../../sys/src/libstd_r9/examples/fossilsrv/src/filedev.rs"),
        include_str!("../../sys/src/libstd_r9/examples/ventisrv/src/filedev.rs"),
    ] {
        assert!(
            adapter.contains("DevError::Unsupported"),
            "FileBlockDev adapters must preserve Unsupported instead of erasing it to Io"
        );
    }
}

struct TestDurableDev {
    data: Vec<u8>,
    capability: DurabilityCapability,
    flush_result: std::result::Result<(), DevError>,
    order: Vec<&'static str>,
}

impl TestDurableDev {
    fn new(capability: DurabilityCapability, flush_result: std::result::Result<(), DevError>) -> Self {
        TestDurableDev { data: vec![0u8; 4096], capability, flush_result, order: Vec::new() }
    }
}

impl BlockDevice for TestDurableDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), DevError> {
        let start = offset as usize;
        if start + buf.len() > self.data.len() {
            return Err(DevError::OutOfRange);
        }
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::result::Result<(), DevError> {
        let start = offset as usize;
        if start + buf.len() > self.data.len() {
            return Err(DevError::OutOfRange);
        }
        self.order.push("write");
        self.data[start..start + buf.len()].copy_from_slice(buf);
        Ok(())
    }

    fn flush(&mut self) -> std::result::Result<(), DevError> {
        self.order.push("raw-flush");
        self.flush_result
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

impl DurableBlockDevice for TestDurableDev {
    fn capability(&self) -> DurabilityCapability {
        self.capability
    }

    fn flush(&mut self) -> std::result::Result<(), DevError> {
        self.order.push("flush");
        self.flush_result
    }
}

// ---------------------------------------------------------------------------
// Crash-store fixture: volatile and durable sector maps, operation log,
// fail-next-write/flush controls, and independent recovery from durable only.
// ---------------------------------------------------------------------------

const BLOCK: [u8; SECTOR] = [0u8; SECTOR];

#[derive(Clone, Default)]
struct CrashDisk {
    volatile: BTreeMap<u32, [u8; SECTOR]>,
    durable: BTreeMap<u32, [u8; SECTOR]>,
    log: Vec<String>,
    fail_next_write: bool,
    fail_next_flush: bool,
}

impl CrashDisk {
    fn new() -> Self {
        Self::default()
    }

    fn read(&self, sector: u32) -> [u8; SECTOR] {
        self.volatile
            .get(&sector)
            .or_else(|| self.durable.get(&sector))
            .copied()
            .unwrap_or(BLOCK)
    }

    fn durable_read(&self, sector: u32) -> [u8; SECTOR] {
        self.durable.get(&sector).copied().unwrap_or(BLOCK)
    }

    fn write_sector(&mut self, sector: u32, data: &[u8], op: &str) -> std::result::Result<(), ()> {
        if self.fail_next_write {
            self.fail_next_write = false;
            return Err(());
        }
        let mut block = BLOCK;
        let n = data.len().min(SECTOR);
        block[..n].copy_from_slice(&data[..n]);
        self.volatile.insert(sector, block);
        self.log.push(op.to_string());
        Ok(())
    }

    fn write_bytes_at(
        &mut self,
        base: u32,
        offset: usize,
        data: &[u8],
        op: &str,
    ) -> std::result::Result<(), ()> {
        if self.fail_next_write {
            self.fail_next_write = false;
            return Err(());
        }
        let mut done = 0;
        while done < data.len() {
            let pos = offset + done;
            let sector = base + (pos / SECTOR) as u32;
            let within = pos % SECTOR;
            let take = (SECTOR - within).min(data.len() - done);
            let mut block = self.read(sector);
            block[within..within + take].copy_from_slice(&data[done..done + take]);
            self.volatile.insert(sector, block);
            done += take;
        }
        self.log.push(op.to_string());
        Ok(())
    }

    fn flush(&mut self, op: &str) -> std::result::Result<(), ()> {
        if self.fail_next_flush {
            self.fail_next_flush = false;
            return Err(());
        }
        let volatile: Vec<(u32, [u8; SECTOR])> =
            self.volatile.iter().map(|(k, v)| (*k, *v)).collect();
        for (sector, block) in volatile {
            self.durable.insert(sector, block);
        }
        self.volatile.clear();
        self.log.push(op.to_string());
        Ok(())
    }

    fn flush_sectors(
        &mut self,
        sectors: &[u32],
        op: &str,
    ) -> std::result::Result<(), ()> {
        if self.fail_next_flush {
            self.fail_next_flush = false;
            return Err(());
        }
        for &sector in sectors {
            if let Some(block) = self.volatile.remove(&sector) {
                self.durable.insert(sector, block);
            }
        }
        self.log.push(op.to_string());
        Ok(())
    }

    fn crash(&self) -> CrashDisk {
        CrashDisk {
            volatile: BTreeMap::new(),
            durable: self.durable.clone(),
            log: Vec::new(),
            fail_next_write: false,
            fail_next_flush: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Atomic replacement: write temp -> temp barrier -> rename -> parent barrier.
// ---------------------------------------------------------------------------

const DIR_SECTOR: u32 = 0;
const OLD_SECTOR: u32 = 1;
const NEW_SECTOR: u32 = 2;
const OLD_DATA: &[u8] = b"old-version-complete";
const NEW_DATA: &[u8] = b"new-version-complete";

fn dir_block(target: u32) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..5].copy_from_slice(b"R9DIR");
    block[8..12].copy_from_slice(&target.to_le_bytes());
    block
}

fn atomic_fixture() -> CrashDisk {
    let mut disk = CrashDisk::new();
    disk.write_sector(OLD_SECTOR, OLD_DATA, "init-old").unwrap();
    disk.write_sector(DIR_SECTOR, &dir_block(OLD_SECTOR), "init-dir").unwrap();
    disk.flush("init-flush").unwrap();
    disk.log.clear();
    disk
}

#[derive(Debug, PartialEq, Eq)]
enum Namespace {
    Old,
    New,
    Torn,
}

fn recover_namespace(disk: &CrashDisk) -> Namespace {
    let dir = disk.durable_read(DIR_SECTOR);
    if &dir[..5] != b"R9DIR" {
        return Namespace::Torn;
    }
    let target = u32::from_le_bytes(dir[8..12].try_into().unwrap());
    match target {
        OLD_SECTOR => {
            let block = disk.durable_read(OLD_SECTOR);
            if &block[..OLD_DATA.len()] == OLD_DATA { Namespace::Old } else { Namespace::Torn }
        }
        NEW_SECTOR => {
            let block = disk.durable_read(NEW_SECTOR);
            if &block[..NEW_DATA.len()] == NEW_DATA { Namespace::New } else { Namespace::Torn }
        }
        _ => Namespace::Torn,
    }
}

#[test]
fn atomic_replace_persists_temp_then_rename_then_parent() {
    let mut disk = atomic_fixture();
    let mut cuts = Vec::new();

    disk.write_sector(NEW_SECTOR, NEW_DATA, "write-temp").unwrap();
    cuts.push(("after-write-temp", disk.crash()));

    disk.flush_sectors(&[NEW_SECTOR], "sync-temp").unwrap();
    cuts.push(("after-sync-temp", disk.crash()));

    disk.write_sector(DIR_SECTOR, &dir_block(NEW_SECTOR), "rename").unwrap();
    cuts.push(("after-rename", disk.crash()));

    disk.flush_sectors(&[DIR_SECTOR], "sync-parent").unwrap();
    cuts.push(("after-sync-parent", disk.crash()));

    assert_eq!(
        disk.log,
        ["write-temp", "sync-temp", "rename", "sync-parent"],
        "atomic replacement must obey temp -> temp barrier -> rename -> parent barrier"
    );

    for (cut, crashed) in &cuts {
        let ns = recover_namespace(crashed);
        assert!(
            matches!(ns, Namespace::Old | Namespace::New),
            "cut {cut} recovered torn namespace"
        );
    }
    assert_eq!(recover_namespace(&cuts[0].1), Namespace::Old);
    assert_eq!(recover_namespace(&cuts[1].1), Namespace::Old);
    assert_eq!(recover_namespace(&cuts[2].1), Namespace::Old, "rename before parent barrier is not durable");
    assert_eq!(recover_namespace(&cuts[3].1), Namespace::New);

    // A rename persisted before the temp data barrier is a torn durable state:
    // the oracle must catch it (this is why the order is mandatory).
    let mut bad = atomic_fixture();
    bad.write_sector(NEW_SECTOR, NEW_DATA, "write-temp").unwrap();
    bad.write_sector(DIR_SECTOR, &dir_block(NEW_SECTOR), "rename-first").unwrap();
    bad.flush_sectors(&[DIR_SECTOR], "sync-parent").unwrap();
    assert_eq!(recover_namespace(&bad.crash()), Namespace::Torn);

    // A failed temp barrier aborts before rename; crash keeps the old state.
    let mut failed = atomic_fixture();
    failed.write_sector(NEW_SECTOR, NEW_DATA, "write-temp").unwrap();
    failed.fail_next_flush = true;
    assert!(failed.flush_sectors(&[NEW_SECTOR], "sync-temp").is_err());
    assert_eq!(recover_namespace(&failed.crash()), Namespace::Old);
    assert!(failed.log.iter().all(|op| op != "rename"), "failed temp barrier must prevent rename");
}

// ---------------------------------------------------------------------------
// Checksummed record log used by WAL, Raft, and torn-record recovery pins.
// ---------------------------------------------------------------------------

const REC_MAGIC: &[u8; 4] = b"R9W1";
const REC_HDR: usize = 24;
const KIND_INTENT: u8 = 1;
const KIND_COMPLETION: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    seq: u32,
    kind: u8,
    payload: Vec<u8>,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29dce84222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn encode_record(seq: u32, kind: u8, committed: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; REC_HDR + payload.len()];
    out[..4].copy_from_slice(REC_MAGIC);
    out[4..8].copy_from_slice(&seq.to_le_bytes());
    out[8] = kind;
    out[9] = committed;
    out[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    out[REC_HDR..].copy_from_slice(payload);
    let hash = fnv1a(&out[..16]).wrapping_add(fnv1a(payload));
    out[16..24].copy_from_slice(&hash.to_le_bytes());
    out
}

#[derive(Debug, PartialEq, Eq)]
enum LogError {
    TruncatedPayload,
    BadHash,
    PartialTrailingBlock,
    DuplicateSequence,
    BadMagic,
}

#[derive(Debug, PartialEq, Eq)]
struct Recovered {
    records: Vec<Record>,
    uncommitted: bool,
}

fn parse_log(bytes: &[u8]) -> std::result::Result<Recovered, LogError> {
    let mut records = Vec::new();
    let mut last_seq = 0u32;
    let mut offset = 0usize;
    while offset < bytes.len() {
        let rest = &bytes[offset..];
        if rest.iter().all(|&b| b == 0) {
            return Ok(Recovered { records, uncommitted: false });
        }
        if rest.len() < REC_HDR {
            return Err(LogError::PartialTrailingBlock);
        }
        let tail_len = rest.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        if tail_len < REC_HDR {
            return Err(LogError::PartialTrailingBlock);
        }
        if &rest[..4] != REC_MAGIC {
            if rest[..4].iter().all(|&b| b == 0) {
                return Err(LogError::PartialTrailingBlock);
            }
            return Err(LogError::BadMagic);
        }
        let seq = u32::from_le_bytes(rest[4..8].try_into().unwrap());
        let kind = rest[8];
        let committed = rest[9];
        let len = u32::from_le_bytes(rest[12..16].try_into().unwrap()) as usize;
        if len > rest.len() - REC_HDR {
            return Err(LogError::TruncatedPayload);
        }
        let payload = rest[REC_HDR..REC_HDR + len].to_vec();
        let stored_hash = u64::from_le_bytes(rest[16..24].try_into().unwrap());
        let computed = fnv1a(&rest[..16]).wrapping_add(fnv1a(&payload));
        if stored_hash != computed {
            return Err(LogError::BadHash);
        }
        if seq <= last_seq {
            return Err(LogError::DuplicateSequence);
        }
        if committed == 0 {
            return Ok(Recovered { records, uncommitted: true });
        }
        last_seq = seq;
        records.push(Record { seq, kind, payload });
        offset += REC_HDR + len;
    }
    Ok(Recovered { records, uncommitted: false })
}

fn durable_region(disk: &CrashDisk, base: u32, sectors: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(sectors * SECTOR);
    for i in 0..sectors {
        out.extend_from_slice(&disk.durable_read(base + i as u32));
    }
    out
}

#[test]
fn torn_or_uncommitted_record_rejected_on_recovery() {
    let region = 4 * SECTOR;

    // Valid prefix then a truncated payload at the end of the region.
    let mut bytes = vec![0u8; region];
    let good = encode_record(1, KIND_INTENT, 1, b"ok");
    bytes[..good.len()].copy_from_slice(&good);
    let truncated = encode_record(2, KIND_COMPLETION, 1, &[0xAA; 4000]);
    let start = good.len();
    bytes[start..start + (REC_HDR + 8)].copy_from_slice(&truncated[..REC_HDR + 8]);
    assert_eq!(parse_log(&bytes), Err(LogError::TruncatedPayload));

    // Bad hash on a trailing record rejects the whole scan.
    let mut bytes = vec![0u8; region];
    bytes[..good.len()].copy_from_slice(&good);
    let mut bad = encode_record(2, KIND_COMPLETION, 1, b"reply");
    let last = bad.len() - 1;
    bad[last] ^= 0x5A;
    bytes[good.len()..good.len() + bad.len()].copy_from_slice(&bad);
    assert_eq!(parse_log(&bytes), Err(LogError::BadHash));

    // Partial trailing block (non-zero tail shorter than a record header).
    let mut bytes = vec![0u8; region];
    bytes[..good.len()].copy_from_slice(&good);
    bytes[good.len()..good.len() + 7].copy_from_slice(b"partial");
    assert_eq!(parse_log(&bytes), Err(LogError::PartialTrailingBlock));

    // Duplicate sequence rejects rather than replaying twice.
    let mut bytes = vec![0u8; region];
    let dup = encode_record(1, KIND_INTENT, 1, b"dup");
    bytes[..good.len()].copy_from_slice(&good);
    bytes[good.len()..good.len() + dup.len()].copy_from_slice(&dup);
    assert_eq!(parse_log(&bytes), Err(LogError::DuplicateSequence));

    // An uncommitted trailing commit record is ignored and remains uncommitted.
    let mut bytes = vec![0u8; region];
    bytes[..good.len()].copy_from_slice(&good);
    let uncommitted = encode_record(2, KIND_COMPLETION, 0, b"not-committed");
    bytes[good.len()..good.len() + uncommitted.len()].copy_from_slice(&uncommitted);
    let recovered = parse_log(&bytes).expect("uncommitted suffix is ignored");
    assert_eq!(recovered.records.len(), 1);
    assert_eq!(recovered.records[0].seq, 1);
    assert!(recovered.uncommitted);

    let mut only_uncommitted = vec![0u8; region];
    only_uncommitted[..uncommitted.len()].copy_from_slice(&uncommitted);
    let recovered = parse_log(&only_uncommitted).expect("uncommitted record remains uncommitted");
    assert!(recovered.records.is_empty());
    assert!(recovered.uncommitted);

    // The same checks hold through the durable-map view used by recovery.
    let mut disk = CrashDisk::new();
    disk.write_bytes_at(0, 0, &bytes, "seed").unwrap();
    disk.flush("seed-flush").unwrap();
    let region_bytes = durable_region(&disk.crash(), 0, 4);
    assert!(parse_log(&region_bytes).unwrap().uncommitted);
}

// ---------------------------------------------------------------------------
// WAL: intent barrier -> effect -> reply barrier -> response.
// ---------------------------------------------------------------------------

const WAL_BASE: u32 = 0;
const WAL_SECTORS: usize = 8;
const WAL_EFFECT: u32 = 16;
const WAL_EFFECT_DATA: &[u8] = b"wal-effect-payload";

#[derive(Debug, PartialEq, Eq)]
enum WalRecovery {
    Empty,
    FencedUnresolvedIntent { seq: u32 },
    Committed { reply: Vec<u8> },
}

fn recover_wal(disk: &CrashDisk) -> std::result::Result<WalRecovery, LogError> {
    let bytes = durable_region(disk, WAL_BASE, WAL_SECTORS);
    let rec = parse_log(&bytes)?;
    let intent = rec.records.iter().find(|r| r.kind == KIND_INTENT);
    let completion = rec.records.iter().find(|r| r.kind == KIND_COMPLETION);
    let effect = disk.durable_read(WAL_EFFECT);
    match (intent, completion) {
        (None, None) => Ok(WalRecovery::Empty),
        (Some(i), None) => Ok(WalRecovery::FencedUnresolvedIntent { seq: i.seq }),
        (Some(_), Some(c)) => {
            if &effect[..WAL_EFFECT_DATA.len()] != WAL_EFFECT_DATA {
                return Err(LogError::TruncatedPayload);
            }
            Ok(WalRecovery::Committed { reply: c.payload.clone() })
        }
        (None, Some(_)) => Err(LogError::BadMagic),
    }
}

fn wal_init() -> (CrashDisk, Vec<u8>, Vec<u8>) {
    let intent = encode_record(1, KIND_INTENT, 1, b"op-intent");
    let reply = encode_record(2, KIND_COMPLETION, 1, b"reply-ack");
    (CrashDisk::new(), intent, reply)
}

#[test]
fn wal_intent_reply_two_barriers_survive_power_cut() {
    let intent_len;
    let mut cuts = Vec::new();
    {
        let (mut disk, intent, reply) = wal_init();
        intent_len = intent.len();
        let mut step = |disk: &CrashDisk, name: &str| {
            cuts.push((name.to_string(), disk.crash()));
        };

        disk.write_bytes_at(WAL_BASE, 0, &intent, "log-intent").unwrap();
        step(&disk, "after-intent-append");

        disk.flush("sync-intent").unwrap();
        step(&disk, "after-intent-barrier");

        disk.write_sector(WAL_EFFECT, WAL_EFFECT_DATA, "write-effect").unwrap();
        step(&disk, "after-effect");

        disk.write_bytes_at(WAL_BASE, intent_len, &reply, "log-reply").unwrap();
        step(&disk, "after-reply-append");

        disk.flush("sync-reply").unwrap();
        step(&disk, "after-reply-barrier");

        assert_eq!(
            disk.log,
            [
                "log-intent",
                "sync-intent",
                "write-effect",
                "log-reply",
                "sync-reply"
            ],
            "WAL order is intent barrier -> effect -> reply barrier"
        );
        let ack = recover_wal(&disk.crash()).unwrap();
        assert_eq!(ack, WalRecovery::Committed { reply: b"reply-ack".to_vec() });
    }

    for (name, crashed) in &cuts {
        let recovered = recover_wal(crashed);
        match name.as_str() {
            "after-intent-append" => {
                assert_eq!(recovered, Ok(WalRecovery::Empty), "unflushed intent is not durable");
            }
            "after-intent-barrier" | "after-effect" | "after-reply-append" => {
                assert_eq!(
                    recovered,
                    Ok(WalRecovery::FencedUnresolvedIntent { seq: 1 }),
                    "{name}: intent without durable completion must be fenced unresolved"
                );
            }
            "after-reply-barrier" => {
                assert_eq!(
                    recovered,
                    Ok(WalRecovery::Committed { reply: b"reply-ack".to_vec() }),
                    "reply barrier precedes the acknowledged response"
                );
            }
            _ => panic!("unexpected cut {name}"),
        }
    }

    // Intent barrier failure prevents the effect entirely.
    let (mut disk, intent, _reply) = wal_init();
    disk.write_bytes_at(WAL_BASE, 0, &intent, "log-intent").unwrap();
    disk.fail_next_flush = true;
    assert!(disk.flush("sync-intent").is_err());
    assert!(disk.log.iter().all(|op| op != "write-effect"), "no effect before intent barrier");
    assert_eq!(recover_wal(&disk.crash()), Ok(WalRecovery::Empty));

    // Completion-append failure after the effect fences the intent as
    // unresolved; recovery never treats it as committed.
    let (mut disk, intent, reply) = wal_init();
    disk.write_bytes_at(WAL_BASE, 0, &intent, "log-intent").unwrap();
    disk.flush("sync-intent").unwrap();
    disk.write_sector(WAL_EFFECT, WAL_EFFECT_DATA, "write-effect").unwrap();
    disk.fail_next_write = true;
    assert!(disk.write_bytes_at(WAL_BASE, intent.len(), &reply, "log-reply").is_err());
    let crashed = disk.crash();
    assert_eq!(recover_wal(&crashed), Ok(WalRecovery::FencedUnresolvedIntent { seq: 1 }));

    // Reply barrier failure after completion append likewise leaves no
    // committed completion.
    let (mut disk, intent, reply) = wal_init();
    disk.write_bytes_at(WAL_BASE, 0, &intent, "log-intent").unwrap();
    disk.flush("sync-intent").unwrap();
    disk.write_sector(WAL_EFFECT, WAL_EFFECT_DATA, "write-effect").unwrap();
    disk.write_bytes_at(WAL_BASE, intent.len(), &reply, "log-reply").unwrap();
    disk.fail_next_flush = true;
    assert!(disk.flush("sync-reply").is_err());
    assert_eq!(
        recover_wal(&disk.crash()),
        Ok(WalRecovery::FencedUnresolvedIntent { seq: 1 })
    );
}

// ---------------------------------------------------------------------------
// Raft: vote/term barrier, log barrier, commit-index barrier, snapshot
// data -> rename -> parent before compaction.
// ---------------------------------------------------------------------------

const RAFT_HARD: u32 = 0;
const RAFT_LOG_BASE: u32 = 1;
const RAFT_LOG_ENTRIES: usize = 4;
const RAFT_COMMIT: u32 = 16;
const RAFT_APPLIED: u32 = 17;
const RAFT_SNAP_DATA: u32 = 24;
const RAFT_SNAP_META: u32 = 25;
const RAFT_PARENT: u32 = 26;

fn hard_block(term: u64, voted_for: u64) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..4].copy_from_slice(b"HARD");
    block[8..16].copy_from_slice(&term.to_le_bytes());
    block[16..24].copy_from_slice(&voted_for.to_le_bytes());
    block
}

fn read_hard(disk: &CrashDisk) -> (u64, u64) {
    let block = disk.durable_read(RAFT_HARD);
    assert_eq!(&block[..4], b"HARD", "hard state missing");
    (
        u64::from_le_bytes(block[8..16].try_into().unwrap()),
        u64::from_le_bytes(block[16..24].try_into().unwrap()),
    )
}

fn commit_block(index: u64) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..4].copy_from_slice(b"CMIT");
    block[8..16].copy_from_slice(&index.to_le_bytes());
    block
}

fn read_commit(disk: &CrashDisk) -> u64 {
    let block = disk.durable_read(RAFT_COMMIT);
    if &block[..4] != b"CMIT" { return 0; }
    u64::from_le_bytes(block[8..16].try_into().unwrap())
}

fn applied_block(index: u64) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..4].copy_from_slice(b"APPL");
    block[8..16].copy_from_slice(&index.to_le_bytes());
    block
}

fn read_applied(disk: &CrashDisk) -> u64 {
    let block = disk.durable_read(RAFT_APPLIED);
    if &block[..4] != b"APPL" { return 0; }
    u64::from_le_bytes(block[8..16].try_into().unwrap())
}

fn log_entry_payload(index: u64) -> Vec<u8> {
    format!("entry-{index}").into_bytes()
}

fn log_sector(index: u64) -> u32 {
    RAFT_LOG_BASE + (index as u32 - 1)
}

fn decode_log_index(disk: &CrashDisk, index: u64) -> Option<Vec<u8>> {
    let block = disk.durable_read(log_sector(index));
    let rec = parse_log(&block).ok()?;
    rec.records.into_iter().next().map(|r| r.payload)
}

fn snapshot_data_bytes(last_included: u64) -> Vec<u8> {
    let payload = format!("snapshot-state-through-{last_included}").into_bytes();
    let mut out = vec![0u8; 16 + payload.len()];
    out[..4].copy_from_slice(b"SNAP");
    out[8..16].copy_from_slice(&last_included.to_le_bytes());
    out[16..].copy_from_slice(&payload);
    out
}

fn snapshot_meta_block(last_included: u64) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..4].copy_from_slice(b"SMET");
    block[8..16].copy_from_slice(&last_included.to_le_bytes());
    block[16..20].copy_from_slice(&RAFT_SNAP_DATA.to_le_bytes());
    block
}

fn parent_block(snapshot_last: u64) -> [u8; SECTOR] {
    let mut block = BLOCK;
    block[..4].copy_from_slice(b"PAR!");
    block[8..16].copy_from_slice(&snapshot_last.to_le_bytes());
    block[16..20].copy_from_slice(&RAFT_SNAP_META.to_le_bytes());
    block
}

fn valid_snapshot_last(disk: &CrashDisk) -> Option<u64> {
    let parent = disk.durable_read(RAFT_PARENT);
    if &parent[..4] != b"PAR!" { return None; }
    let last = u64::from_le_bytes(parent[8..16].try_into().unwrap());
    let meta_sector = u32::from_le_bytes(parent[16..20].try_into().unwrap());
    if meta_sector != RAFT_SNAP_META { return None; }
    let meta = disk.durable_read(meta_sector);
    if &meta[..4] != b"SMET" { return None; }
    if u64::from_le_bytes(meta[8..16].try_into().unwrap()) != last { return None; }
    let data_sector = u32::from_le_bytes(meta[16..20].try_into().unwrap());
    let data = disk.durable_read(data_sector);
    if &data[..4] != b"SNAP" { return None; }
    if u64::from_le_bytes(data[8..16].try_into().unwrap()) != last { return None; }
    let expected = format!("snapshot-state-through-{last}");
    if &data[16..16 + expected.len()] != expected.as_bytes() { return None; }
    Some(last)
}

#[derive(Debug, PartialEq, Eq)]
enum RaftRecovery {
    State { last_applied: u64, snapshot: u64 },
    Torn,
}

fn recover_raft(disk: &CrashDisk) -> RaftRecovery {
    if &disk.durable_read(RAFT_HARD)[..4] != b"HARD" {
        return RaftRecovery::Torn;
    }
    let snapshot = match valid_snapshot_last(disk) {
        Some(last) => last,
        None => {
            if &disk.durable_read(RAFT_PARENT)[..4] == b"PAR!" {
                return RaftRecovery::Torn;
            }
            0
        }
    };
    let commit = read_commit(disk);
    if commit > RAFT_LOG_ENTRIES as u64 {
        return RaftRecovery::Torn;
    }
    let mut last_applied = snapshot;
    for index in snapshot + 1..=commit {
        match decode_log_index(disk, index) {
            Some(payload) if payload == log_entry_payload(index) => last_applied = index,
            _ => return RaftRecovery::Torn,
        }
    }
    RaftRecovery::State { last_applied, snapshot }
}

fn raft_fixture() -> CrashDisk {
    let mut disk = CrashDisk::new();
    disk.write_sector(RAFT_HARD, &hard_block(1, 2), "init-hard").unwrap();
    disk.write_sector(RAFT_COMMIT, &commit_block(0), "init-commit").unwrap();
    disk.write_sector(RAFT_APPLIED, &applied_block(0), "init-applied").unwrap();
    disk.flush("init-flush").unwrap();
    disk.log.clear();
    disk
}

#[test]
fn raft_vote_log_snapshot_barrier_order() {
    // --- vote/term barrier before vote ---
    let mut disk = raft_fixture();
    disk.write_sector(RAFT_HARD, &hard_block(2, 3), "write-hard").unwrap();
    let before_flush = disk.crash();
    assert_eq!(read_hard(&before_flush), (1, 2), "unbarriered vote/term is not durable");
    disk.flush("sync-hard").unwrap();
    let after_flush = disk.crash();
    assert_eq!(read_hard(&after_flush), (2, 3), "vote/term survives after barrier");

    let mut failed = raft_fixture();
    failed.write_sector(RAFT_HARD, &hard_block(3, 4), "write-hard").unwrap();
    failed.fail_next_flush = true;
    assert!(failed.flush("sync-hard").is_err());
    assert_eq!(read_hard(&failed.crash()), (1, 2), "failed vote barrier grants no vote");

    // --- log append barrier before append acknowledgement ---
    let mut disk = raft_fixture();
    disk.write_bytes_at(
        RAFT_LOG_BASE,
        0,
        &encode_record(1, KIND_INTENT, 1, &log_entry_payload(1)),
        "write-log-1",
    )
    .unwrap();
    assert!(decode_log_index(&disk.crash(), 1).is_none(), "unbarriered log entry is not durable");
    disk.flush("sync-log-1").unwrap();
    assert_eq!(decode_log_index(&disk.crash(), 1), Some(log_entry_payload(1)));

    // --- commit-index barrier before apply ---
    let mut disk = raft_fixture();
    disk.write_sector(RAFT_HARD, &hard_block(1, 2), "init-hard").unwrap();
    disk.write_bytes_at(
        RAFT_LOG_BASE,
        0,
        &encode_record(1, KIND_INTENT, 1, &log_entry_payload(1)),
        "log-1",
    )
    .unwrap();
    disk.flush("sync-log-1").unwrap();
    disk.write_sector(RAFT_COMMIT, &commit_block(1), "write-commit-1").unwrap();
    disk.write_sector(RAFT_APPLIED, &applied_block(1), "apply-1").unwrap();
    disk.flush("sync-both").unwrap();

    disk.write_bytes_at(
        log_sector(2),
        0,
        &encode_record(2, KIND_INTENT, 1, &log_entry_payload(2)),
        "log-2",
    )
    .unwrap();
    disk.flush("sync-log-2").unwrap();
    disk.write_sector(RAFT_COMMIT, &commit_block(2), "write-commit-2").unwrap();
    let cut_before_commit_barrier = disk.crash();
    assert_eq!(
        recover_raft(&cut_before_commit_barrier),
        RaftRecovery::State { last_applied: 1, snapshot: 0 },
        "commit index is not durable until its barrier"
    );
    disk.flush("sync-commit-2").unwrap();
    let cut_after_commit_barrier = disk.crash();
    assert_eq!(
        read_applied(&cut_after_commit_barrier),
        1,
        "live apply has not happened before the commit-index barrier is durable"
    );
    assert_eq!(
        recover_raft(&cut_after_commit_barrier),
        RaftRecovery::State { last_applied: 2, snapshot: 0 },
        "recovery derives applied state from the durable commit index"
    );
    disk.write_sector(RAFT_APPLIED, &applied_block(2), "apply-2").unwrap();
    disk.flush("sync-applied-2").unwrap();
    assert_eq!(read_applied(&disk.crash()), 2);
    assert_eq!(
        recover_raft(&disk.crash()),
        RaftRecovery::State { last_applied: 2, snapshot: 0 }
    );

    let mut failed = raft_fixture();
    failed.fail_next_flush = true;
    failed.write_sector(RAFT_COMMIT, &commit_block(1), "write-commit").unwrap();
    assert!(failed.flush("sync-commit").is_err());
    assert!(failed.log.iter().all(|op| op != "apply-1"), "apply must not precede commit barrier");

    // --- snapshot data barrier -> rename barrier -> parent barrier -> compaction ---
    let mut disk = raft_fixture();
    disk.write_sector(RAFT_HARD, &hard_block(2, 3), "hard").unwrap();
    for index in 1..=2u64 {
        disk.write_bytes_at(
            log_sector(index),
            0,
            &encode_record(index as u32, KIND_INTENT, 1, &log_entry_payload(index)),
            "log",
        )
        .unwrap();
    }
    disk.flush("sync-log").unwrap();
    disk.write_sector(RAFT_COMMIT, &commit_block(2), "commit").unwrap();
    disk.flush("sync-commit").unwrap();
    disk.log.clear();

    let mut cuts = Vec::new();
    disk.write_sector(RAFT_SNAP_DATA, &snapshot_data_bytes(2), "snapshot-data").unwrap();
    cuts.push(("after-data-write", disk.crash()));
    disk.flush("snapshot-data-barrier").unwrap();
    cuts.push(("after-data-barrier", disk.crash()));
    disk.write_sector(RAFT_SNAP_META, &snapshot_meta_block(2), "snapshot-rename").unwrap();
    cuts.push(("after-rename", disk.crash()));
    disk.flush("snapshot-rename-barrier").unwrap();
    disk.write_sector(RAFT_PARENT, &parent_block(2), "snapshot-parent").unwrap();
    cuts.push(("after-parent-write", disk.crash()));
    disk.flush("snapshot-parent-barrier").unwrap();
    cuts.push(("after-parent-barrier", disk.crash()));
    for index in 1..=2u64 {
        disk.write_sector(log_sector(index), &BLOCK, "compact").unwrap();
    }
    disk.flush("compact-barrier").unwrap();
    cuts.push(("after-compaction", disk.crash()));

    assert_eq!(
        disk.log,
        [
            "snapshot-data",
            "snapshot-data-barrier",
            "snapshot-rename",
            "snapshot-rename-barrier",
            "snapshot-parent",
            "snapshot-parent-barrier",
            "compact",
            "compact",
            "compact-barrier"
        ]
    );
    for (name, crashed) in &cuts {
        let snapshot = if *name == "after-parent-barrier" || *name == "after-compaction" { 2 } else { 0 };
        assert_eq!(
            recover_raft(crashed),
            RaftRecovery::State { last_applied: 2, snapshot },
            "snapshot cut {name} must recover the complete state"
        );
    }

    // Parent-before-data (bad order) leaves a durable parent pointing at a
    // snapshot that never reached the medium; recovery rejects it.
    let mut bad = raft_fixture();
    bad.write_sector(RAFT_PARENT, &parent_block(2), "parent-first").unwrap();
    bad.flush("sync-parent").unwrap();
    assert_eq!(recover_raft(&bad.crash()), RaftRecovery::Torn);
}

// Keep the crash-model fixture honest about independent storage reads.
#[allow(dead_code)]
fn _independent_read(disk: &CrashDisk, sector: u32) -> [u8; SECTOR] {
    disk.durable_read(sector)
}
