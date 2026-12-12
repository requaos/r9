//! The virtio-blk transport's pins (plan 13-01, STOR-14): homed at the
//! CRATE root beside virtio_tests/rx_chain_tests — the Vec-backed arenas
//! and the op log need alloc/std while port::virtio keeps its
//! #[forbid(unsafe_code)].
//!
//! What is pinned: the one negotiation machine with a caller's mask (the
//! net's bytes unchanged; virtio-blk's FLUSH|CONFIG_WCE|RO when offered and
//! nothing else); the device configuration, read byte by byte under its
//! feature bits; and `BlkQueue` — the three-descriptor chain's bytes per
//! request type, the §2.7.13 publication order, and the used ring's
//! validation.  The numbers are Linux's uapi virtio_blk.h (nixpkgs
//! linux-headers 6.0), restated here as literals so the pins cannot drift
//! with virtio.rs's private constants — the rx_chain_tests discipline.

use core::sync::atomic::Ordering;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::virtio::{
    self, BlkQueue, BlkReq, CommonCfg, FeatureMask, RingMem, STATUS_ACKNOWLEDGE, STATUS_DRIVER,
    STATUS_FAILED, STATUS_FEATURES_OK,
};

// Spec-fixed constants, local to this module (virtio 1.x §2.7, §3.1, and
// virtio_blk.h's §5.2 numbers).
const DESC_STRIDE: usize = 16;
const DESC_OFF_ADDR: usize = 0;
const DESC_OFF_LEN: usize = 8;
const DESC_OFF_FLAGS: usize = 12;
const DESC_OFF_NEXT: usize = 14;
const DESC_F_NEXT: u16 = 1;
const DESC_F_WRITE: u16 = 2;
const AVAIL_OFF_FLAGS: usize = 0;
const AVAIL_OFF_IDX: usize = 2;
const AVAIL_OFF_RING: usize = 4;
const USED_OFF_FLAGS: usize = 0;
const USED_OFF_IDX: usize = 2;
const USED_OFF_RING: usize = 4;
const USED_ELEM_STRIDE: usize = 8;
// virtio_blk.h:34-49.
const F_SIZE_MAX: u32 = 1;
const F_SEG_MAX: u32 = 2;
const F_RO: u32 = 5;
const F_BLK_SIZE: u32 = 6;
const F_FLUSH: u32 = 9;
const F_TOPOLOGY: u32 = 10;
const F_CONFIG_WCE: u32 = 11;
const F_MQ: u32 = 12;
const F_DISCARD: u32 = 13;
const F_WRITE_ZEROES: u32 = 14;
const F_VERSION_1: u32 = 32;
// virtio_blk.h:7-31 — the device configuration's offsets.
const CFG_CAPACITY: usize = 0;
const CFG_SIZE_MAX: usize = 8;
const CFG_SEG_MAX: usize = 12;
const CFG_WCE: usize = 32;
// The request page: the header at 0..16 (virtio_blk.h:166-173), the
// status byte at 16.
const HDR_TYPE: usize = 0;
const HDR_RESERVED: usize = 4;
const HDR_SECTOR: usize = 8;
const STATUS: usize = 16;

const QSIZE: u16 = 256; // qemu's virtio-blk queue (measured: queue-size 256)
const HDR_PA: u64 = 0x3000_0000;
const DATA_PA: u64 = 0x4000_0000;
/// An address inside a notify region, as `queue_notify_off × multiplier`
/// would give one — passed through, never computed by the queue.
const NOTIFY_OFF: usize = 8;

// ---------------------------------------------------------------------------
// Mocks: a ring-memory arena (logged or quiet) and a common-config register
// file with scripted features (virtio_tests' idioms, private here)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    /// Region, offset, width in bytes.
    Read(&'static str, usize, u8),
    /// Region, offset, value, width in bytes.
    Write(&'static str, usize, u64, u8),
    Fence(Ordering),
}

/// Assert the expected ops appear in the log in the given relative order
/// (other ops may interleave — the assertion is about ORDER).
fn assert_subsequence(log: &[Op], expected: &[Op]) {
    let mut rest = log.iter();
    for want in expected {
        assert!(
            rest.any(|got| got == want),
            "missing or out-of-order op: {want:?}\nlog tail: {log:#?}"
        );
    }
}

#[derive(Clone)]
struct MockMem {
    name: &'static str,
    buf: Rc<RefCell<Vec<u8>>>,
    log: Option<Rc<RefCell<Vec<Op>>>>,
}

impl MockMem {
    fn named(name: &'static str, size: usize, log: &Rc<RefCell<Vec<Op>>>) -> MockMem {
        MockMem { name, buf: Rc::new(RefCell::new(vec![0u8; size])), log: Some(log.clone()) }
    }

    /// A quiet arena for the long-running wrap test (no op log: 70,000
    /// requests would grow one to half a million entries).
    fn quiet(name: &'static str, size: usize) -> MockMem {
        MockMem { name, buf: Rc::new(RefCell::new(vec![0u8; size])), log: None }
    }

    // Device-side pokes and driver-side peeks: direct buffer access, NOT
    // logged (the device does not act through the driver's op log).
    fn dev_write(&self, off: usize, bytes: &[u8]) {
        self.buf.borrow_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// The little-endian `n` bytes at `off`.
    fn peek(&self, off: usize, n: usize) -> u64 {
        let mut v = 0u64;
        for (i, b) in self.buf.borrow()[off..off + n].iter().enumerate() {
            v |= u64::from(*b) << (8 * i);
        }
        v
    }
}

impl RingMem for MockMem {
    fn read_u16(&self, off: usize) -> u16 {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Read(self.name, off, 2));
        }
        self.peek(off, 2) as u16
    }
    fn read_u32(&self, off: usize) -> u32 {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Read(self.name, off, 4));
        }
        self.peek(off, 4) as u32
    }
    fn read_u64(&self, off: usize) -> u64 {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Read(self.name, off, 8));
        }
        self.peek(off, 8)
    }
    fn write_u16(&self, off: usize, v: u16) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Write(self.name, off, u64::from(v), 2));
        }
        self.dev_write(off, &v.to_le_bytes());
    }
    fn write_u32(&self, off: usize, v: u32) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Write(self.name, off, u64::from(v), 4));
        }
        self.dev_write(off, &v.to_le_bytes());
    }
    fn write_u64(&self, off: usize, v: u64) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Write(self.name, off, v, 8));
        }
        self.dev_write(off, &v.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Fence(order));
        }
        core::sync::atomic::fence(order);
    }
}

/// A common-config register file over 0x40 bytes with scripted feature
/// windows.  The device-configuration reads run over the same file: a test
/// lays its bytes down at virtio_blk.h's offsets.
#[derive(Clone)]
struct MockCfg {
    regs: Rc<RefCell<Vec<u8>>>,
    /// device_feature windows [bits 0..31, bits 32..63].
    features: [u32; 2],
    /// driver_feature as written, by the select the driver wrote first.
    driver: Rc<RefCell<[u32; 2]>>,
    /// When set, status reads never reflect FEATURES_OK (the device
    /// refusing the driver's accepted subset — §3.1.1 step 6).
    suppress_features_ok: Rc<Cell<bool>>,
}

impl MockCfg {
    fn new(features: [u32; 2]) -> MockCfg {
        MockCfg {
            regs: Rc::new(RefCell::new(vec![0u8; 0x40])),
            features,
            driver: Rc::new(RefCell::new([0; 2])),
            suppress_features_ok: Rc::new(Cell::new(false)),
        }
    }

    fn status(&self) -> u8 {
        self.regs.borrow()[virtio::CFG_DEVICE_STATUS]
    }

    fn peek(&self, off: usize, n: usize) -> u64 {
        let mut v = 0u64;
        for (i, b) in self.regs.borrow()[off..off + n].iter().enumerate() {
            v |= u64::from(*b) << (8 * i);
        }
        v
    }

    fn peek32(&self, off: usize) -> u32 {
        self.peek(off, 4) as u32
    }

    fn put(&self, off: usize, bytes: &[u8]) {
        self.regs.borrow_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// The driver-feature registers as the driver left them: a device
    /// latches each window by the select written before it.
    fn driver_features(&self) -> [u32; 2] {
        *self.driver.borrow()
    }
}

impl CommonCfg for MockCfg {
    fn read8(&self, off: usize) -> u8 {
        let v = self.regs.borrow()[off];
        if off == virtio::CFG_DEVICE_STATUS && self.suppress_features_ok.get() {
            return v & !virtio::STATUS_FEATURES_OK;
        }
        v
    }
    fn read16(&self, off: usize) -> u16 {
        self.peek(off, 2) as u16
    }
    fn read32(&self, off: usize) -> u32 {
        if off == virtio::CFG_DEVICE_FEATURE {
            let sel = self.peek32(virtio::CFG_DEVICE_FEATURE_SELECT) as usize;
            return self.features[sel & 1];
        }
        self.peek32(off)
    }
    fn write8(&self, off: usize, v: u8) {
        self.regs.borrow_mut()[off] = v;
    }
    fn write16(&self, off: usize, v: u16) {
        self.put(off, &v.to_le_bytes());
    }
    fn write32(&self, off: usize, v: u32) {
        if off == virtio::CFG_DRIVER_FEATURE {
            let sel = self.peek32(virtio::CFG_DRIVER_FEATURE_SELECT) as usize;
            self.driver.borrow_mut()[sel & 1] = v;
        }
        self.put(off, &v.to_le_bytes());
    }
}

// ---------------------------------------------------------------------------
// The rig: a logged queue at qemu's geometry
// ---------------------------------------------------------------------------

struct Rig {
    queue: BlkQueue<MockMem>,
    desc: MockMem,
    avail: MockMem,
    used: MockMem,
    hdr: MockMem,
    notify: MockMem,
    log: Rc<RefCell<Vec<Op>>>,
}

fn rig() -> Rig {
    let log = Rc::new(RefCell::new(Vec::new()));
    let desc = MockMem::named("desc", 16 * QSIZE as usize, &log);
    let avail = MockMem::named("avail", 6 + 2 * QSIZE as usize, &log);
    let used = MockMem::named("used", 6 + 8 * QSIZE as usize, &log);
    let notify = MockMem::named("notify", 16, &log);
    let hdr = MockMem::named("hdr", 32, &log);
    let queue = BlkQueue::new(
        desc.clone(),
        avail.clone(),
        used.clone(),
        hdr.clone(),
        QSIZE,
        HDR_PA,
        DATA_PA,
    )
    .unwrap();
    Rig { queue, desc, avail, used, hdr, notify, log }
}

/// The device uses the request: one used entry (the `entry`-th since the
/// queue started) and the status byte.
fn device_completes(used: &MockMem, hdr: &MockMem, entry: usize, id: u32, len: u32, status: u8) {
    used.dev_write(USED_OFF_IDX, &((entry + 1) as u16).to_le_bytes());
    let at = USED_OFF_RING + (entry & (QSIZE as usize - 1)) * USED_ELEM_STRIDE;
    used.dev_write(at, &id.to_le_bytes());
    used.dev_write(at + 4, &len.to_le_bytes());
    hdr.dev_write(STATUS, &[status, 0]);
}

fn post(rig: &mut Rig, typ: u32, sector: u64, len: u32) -> Result<bool, &'static str> {
    rig.queue.post(BlkReq { typ, sector }, len, &rig.notify, NOTIFY_OFF)
}

// ---------------------------------------------------------------------------
// The negotiation machine with a caller's mask
// ---------------------------------------------------------------------------

/// Every low-window bit the header names, and four it reserves.
const EVERY_LOW: u32 = (1 << F_SIZE_MAX)
    | (1 << F_SEG_MAX)
    | (1 << F_RO)
    | (1 << F_BLK_SIZE)
    | (1 << F_FLUSH)
    | (1 << F_TOPOLOGY)
    | (1 << F_CONFIG_WCE)
    | (1 << F_MQ)
    | (1 << F_DISCARD)
    | (1 << F_WRITE_ZEROES)
    | (1 << 0)
    | (1 << 28)
    | (1 << 29)
    | (1 << 31);
const VERSION_1_HI: u32 = 1 << (F_VERSION_1 - 32);

#[test]
fn the_net_negotiate_is_the_machine_with_the_d03_mask() {
    // A device offering everything: the wrapper and the machine with the
    // D-03 mask write the same bytes — the net's path did not move.
    let wrapper = MockCfg::new([u32::MAX; 2]);
    let got = virtio::negotiate(&wrapper).unwrap();
    let machine = MockCfg::new([u32::MAX; 2]);
    let want = virtio::negotiate_with(
        &machine,
        FeatureMask { lo: virtio::ACCEPT_LO, hi: virtio::ACCEPT_HI },
    )
    .unwrap();
    assert_eq!(got, want);
    assert_eq!(got, FeatureMask { lo: virtio::ACCEPT_LO, hi: 1 });
    assert_eq!(wrapper.driver_features(), [virtio::ACCEPT_LO, 1], "the wrapper's registers");
    assert_eq!(machine.driver_features(), [virtio::ACCEPT_LO, 1], "the machine's registers");
    assert_eq!(wrapper.status(), STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);
}

#[test]
fn blk_negotiate_accepts_flush_wce_ro_and_discard_when_offered() {
    let cfg = MockCfg::new([EVERY_LOW, u32::MAX]);
    let got =
        virtio::negotiate_with(&cfg, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: 0 }).unwrap();
    // FLUSH | CONFIG_WCE | RO | DISCARD and nothing else: BLK_SIZE,
    // TOPOLOGY, MQ and WRITE_ZEROES stay out, as do the legacy and ring bits.
    assert_eq!(
        got.lo,
        (1 << F_FLUSH) | (1 << F_CONFIG_WCE) | (1 << F_RO) | (1 << F_DISCARD)
    );
    assert_eq!(virtio::BLK_ACCEPT_LO, got.lo, "the exported mask is what the device sees");
    assert_eq!(got.hi, 1, "VERSION_1 rides the machine, whatever the mask's high window says");
    assert!(got.has_version_1());
    assert!(got.has(F_FLUSH) && got.has(F_CONFIG_WCE) && got.has(F_RO) && got.has(F_DISCARD));
    assert!(!got.has(F_BLK_SIZE) && !got.has(F_TOPOLOGY) && !got.has(F_MQ) && !got.has(F_SEG_MAX));
    assert_eq!(cfg.driver_features(), [got.lo, 1]);
}

#[test]
fn blk_negotiate_on_a_bare_device_accepts_nothing() {
    let cfg = MockCfg::new([0, VERSION_1_HI]);
    let got = virtio::negotiate_with(&cfg, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: u32::MAX })
        .unwrap();
    assert_eq!(got, FeatureMask { lo: 0, hi: 1 });
    assert_eq!(cfg.driver_features(), [0, 1]);
}

#[test]
fn blk_negotiate_leaves_out_what_the_device_does_not_offer() {
    let cfg = MockCfg::new([(1 << F_FLUSH) | (1 << F_RO), VERSION_1_HI]);
    let got =
        virtio::negotiate_with(&cfg, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: 0 }).unwrap();
    assert_eq!(got.lo, (1 << F_FLUSH) | (1 << F_RO));
    // The driver's then-flush-after-every-write case: no CONFIG_WCE.
    assert!(!got.has(F_CONFIG_WCE));
}

#[test]
fn blk_negotiate_rejects_a_device_without_version1() {
    let cfg = MockCfg::new([EVERY_LOW, 0]);
    let err =
        virtio::negotiate_with(&cfg, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: VERSION_1_HI })
            .unwrap_err();
    assert!(err.contains("VIRTIO_F_VERSION_1 not offered"), "got {err:?}");
    assert_eq!(cfg.status(), STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
}

#[test]
fn blk_negotiate_rejects_a_device_that_does_not_reflect_features_ok() {
    let cfg = MockCfg::new([EVERY_LOW, u32::MAX]);
    cfg.suppress_features_ok.set(true);
    let err =
        virtio::negotiate_with(&cfg, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: 0 }).unwrap_err();
    assert!(err.contains("FEATURES_OK not reflected"), "got {err:?}");
    assert_eq!(cfg.status(), STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
}

#[test]
fn the_device_configuration_is_read_byte_by_byte_under_its_bits() {
    // A 2 TiB disk is 2^32 sectors: the capacity's high half must land in
    // the right bytes.
    let cfg = MockCfg::new([u32::MAX; 2]);
    cfg.put(CFG_CAPACITY, &(1u64 << 32).to_le_bytes());
    cfg.put(CFG_SIZE_MAX, &0x1234_5678u32.to_le_bytes());
    cfg.put(CFG_SEG_MAX, &0x9abc_def0u32.to_le_bytes());
    cfg.put(CFG_WCE, &[1]);
    let full = FeatureMask { lo: (1 << F_SIZE_MAX) | (1 << F_CONFIG_WCE), hi: 1 };
    assert_eq!(
        virtio::blk_read_config(&cfg, &full),
        virtio::BlkConfig { capacity: 1 << 32, size_max: Some(0x1234_5678), writeback: Some(1) }
    );
    // Without the bits the fields do not exist for the driver.
    let bare = FeatureMask { lo: 0, hi: 1 };
    assert_eq!(
        virtio::blk_read_config(&cfg, &bare),
        virtio::BlkConfig { capacity: 1 << 32, size_max: None, writeback: None }
    );
    // And the writeback byte is written alone — its neighbours untouched.
    virtio::blk_set_writeback(&cfg, 0);
    let regs = cfg.regs.borrow();
    assert_eq!(regs[CFG_WCE], 0);
    assert_eq!(regs[CFG_SEG_MAX + 3], 0x9a);
}

// ---------------------------------------------------------------------------
// BlkQueue: the chain's bytes, the publication, the used ring
// ---------------------------------------------------------------------------

#[test]
fn the_queue_builds_the_three_descriptor_chain() {
    let r = rig();
    let d = &r.desc;
    // Descriptor 0: the request header, NEXT to the data descriptor.
    assert_eq!(d.peek(DESC_OFF_ADDR, 8), HDR_PA, "the header's address");
    assert_eq!(
        d.peek(DESC_OFF_LEN, 4),
        16,
        "type, the reserved word, the sector"
    );
    assert_eq!(d.peek(DESC_OFF_FLAGS, 2), u64::from(DESC_F_NEXT));
    assert_eq!(d.peek(DESC_OFF_NEXT, 2), 1);
    // Descriptor 1: the data, NEXT to the status; its length and its
    // direction are a request's business.
    assert_eq!(d.peek(1 * DESC_STRIDE + DESC_OFF_ADDR, 8), DATA_PA, "the slot page's address");
    assert_eq!(d.peek(1 * DESC_STRIDE + DESC_OFF_LEN, 4), 0);
    assert_eq!(d.peek(1 * DESC_STRIDE + DESC_OFF_FLAGS, 2), 0);
    assert_eq!(d.peek(1 * DESC_STRIDE + DESC_OFF_NEXT, 2), 2);
    // Descriptor 2: the status byte, device-written, the chain's last.
    assert_eq!(
        d.peek(2 * DESC_STRIDE + DESC_OFF_ADDR, 8),
        HDR_PA + 16,
        "the status byte's address"
    );
    assert_eq!(d.peek(2 * DESC_STRIDE + DESC_OFF_LEN, 4), 1);
    assert_eq!(d.peek(2 * DESC_STRIDE + DESC_OFF_FLAGS, 2), u64::from(DESC_F_WRITE));
    assert_eq!(d.peek(2 * DESC_STRIDE + DESC_OFF_NEXT, 2), 0);
    // The driver wants interrupts, and nothing has been offered.
    assert_eq!(r.avail.peek(AVAIL_OFF_FLAGS, 2), 0, "Rnointerrupt stays clear");
    assert_eq!(r.avail.peek(AVAIL_OFF_IDX, 2), 0);
    assert!(!r.queue.is_outstanding());
    assert_eq!(r.queue.qsize(), QSIZE);
}

#[test]
fn a_queue_of_a_bad_size_is_refused() {
    let log = Rc::new(RefCell::new(Vec::new()));
    for qsize in [0u16, 1, 3, 7, 512] {
        let q = BlkQueue::new(
            MockMem::named("desc", 16 * 512, &log),
            MockMem::named("avail", 6 + 2 * 512, &log),
            MockMem::named("used", 6 + 8 * 512, &log),
            MockMem::named("hdr", 32, &log),
            qsize,
            HDR_PA,
            DATA_PA,
        );
        assert!(q.is_err(), "queue size {qsize}");
    }
}

#[test]
fn post_in_sets_the_write_flag_and_writes_the_header() {
    let mut r = rig();
    assert!(
        post(&mut r, virtio::VIRTIO_BLK_T_IN, 7, 4096).unwrap(),
        "an interrupt-wanting device is notified"
    );
    // The data descriptor: one page, the device writes it.
    assert_eq!(r.desc.peek(1 * DESC_STRIDE + DESC_OFF_ADDR, 8), DATA_PA);
    assert_eq!(r.desc.peek(1 * DESC_STRIDE + DESC_OFF_LEN, 4), 4096);
    assert_eq!(
        r.desc.peek(1 * DESC_STRIDE + DESC_OFF_FLAGS, 2),
        u64::from(DESC_F_NEXT | DESC_F_WRITE)
    );
    assert_eq!(r.desc.peek(1 * DESC_STRIDE + DESC_OFF_NEXT, 2), 2);
    assert_eq!(r.desc.peek(DESC_OFF_NEXT, 2), 1, "the header chains to the data");
    // The header (virtio_blk.h:166-173): type 0, the reserved word 0, the sector.
    assert_eq!(r.hdr.peek(HDR_TYPE, 4), 0);
    assert_eq!(r.hdr.peek(HDR_RESERVED, 4), 0);
    assert_eq!(r.hdr.peek(HDR_SECTOR, 8), 7);
    // The status sentinel: the byte and its spare, both set.
    assert_eq!(r.hdr.peek(STATUS, 2), 0xFFFF);
    // One chain offered: the entry names the head, the idx moved once.
    assert_eq!(r.avail.peek(AVAIL_OFF_RING, 2), 0);
    assert_eq!(r.avail.peek(AVAIL_OFF_IDX, 2), 1);
    assert_eq!(r.notify.peek(NOTIFY_OFF, 2), 0, "the queue index 0, at the offset given");
    assert!(r.queue.is_outstanding());
}

#[test]
fn post_out_has_no_write_flag_and_the_sector_is_64_bit() {
    let mut r = rig();
    let sector = 0x0000_0001_0000_0102u64; // bit 32 set
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, sector, 512).unwrap();
    assert_eq!(r.desc.peek(1 * DESC_STRIDE + DESC_OFF_LEN, 4), 512);
    assert_eq!(
        r.desc.peek(1 * DESC_STRIDE + DESC_OFF_FLAGS, 2),
        u64::from(DESC_F_NEXT),
        "the device reads the data"
    );
    assert_eq!(r.hdr.peek(HDR_TYPE, 4), 1);
    assert_eq!(r.hdr.peek(HDR_SECTOR, 4), 0x0000_0102, "the sector's low half");
    assert_eq!(r.hdr.peek(HDR_SECTOR + 4, 4), 1, "and its high half, little-endian");
}

#[test]
fn post_flush_skips_the_data_descriptor() {
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_FLUSH, 0, 0).unwrap();
    assert_eq!(
        r.desc.peek(DESC_OFF_NEXT, 2),
        2,
        "the header chains straight to the status"
    );
    assert_eq!(
        r.desc.peek(1 * DESC_STRIDE + DESC_OFF_LEN, 4),
        0,
        "no zero-length data descriptor is offered"
    );
    assert_eq!(r.desc.peek(1 * DESC_STRIDE + DESC_OFF_FLAGS, 2), 0);
    assert_eq!(r.hdr.peek(HDR_TYPE, 4), 4);
    assert_eq!(r.avail.peek(AVAIL_OFF_IDX, 2), 1);
}

#[test]
fn post_refuses_bad_lengths_types_and_a_second_request() {
    let mut r = rig();
    // Not whole sectors, none for a data request, more than 8, or data
    // for a FLUSH — refused before anything is published.
    for (typ, len) in [
        (virtio::VIRTIO_BLK_T_IN, 100u32),
        (virtio::VIRTIO_BLK_T_OUT, 0),
        (virtio::VIRTIO_BLK_T_IN, 4608),
        (virtio::VIRTIO_BLK_T_FLUSH, 512),
        (7, 512), // SCSI_CMD and every type this driver does not send
    ] {
        let err = post(&mut r, typ, 0, len).unwrap_err();
        assert!(
            !r.queue.is_outstanding() && r.queue.last_used() == 0,
            "typ {typ} len {len}: {err}"
        );
    }
    assert_eq!(r.avail.peek(AVAIL_OFF_IDX, 2), 0, "nothing was offered");
    assert_eq!(r.notify.peek(NOTIFY_OFF, 2), 0, "and nothing was notified");
    // Every length from one sector to eight is taken.
    for len in (512..=4096).step_by(512) {
        post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, len).unwrap();
        let err = post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, len).unwrap_err();
        assert!(err.contains("already outstanding"), "got {err:?}");
        device_completes(&r.used, &r.hdr, r.queue.last_used() as usize, 0, 1, 0);
        assert_eq!(r.queue.reap(), Some(Ok(0)));
    }
}

#[test]
fn post_accepts_one_discard_descriptor() {
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_DISCARD, 42, 16).expect("a discard posts");
    assert_eq!(r.hdr.peek(0, 4), u64::from(virtio::VIRTIO_BLK_T_DISCARD));
    device_completes(&r.used, &r.hdr, 0, 0, 1, 0);
    assert_eq!(r.queue.reap(), Some(Ok(0)));

    let mut bad = rig();
    let err = post(&mut bad, virtio::VIRTIO_BLK_T_DISCARD, 0, 512).unwrap_err();
    assert!(err.contains("DISCARD"), "got {err:?}");
    assert!(!bad.queue.is_outstanding());
}

#[test]
fn post_barrier_sandwich_is_the_2_7_13_order() {
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0x1234_5678_9abc_def0, 2048).unwrap();
    let log = r.log.borrow().clone();
    // chain-head re-aim → data descriptor → header → avail-entry →
    // fence(Release) → avail-idx store → fence(Release) → used-flags read
    // → notify.  The assertion is about the publish order (§2.7.13:
    // everything the device reads is written before the idx).
    assert_subsequence(
        &log,
        &[
            Op::Write("desc", DESC_OFF_NEXT, 1, 2),
            Op::Write("desc", DESC_STRIDE + DESC_OFF_LEN, 2048, 4),
            Op::Write("desc", DESC_STRIDE + DESC_OFF_FLAGS, u64::from(DESC_F_NEXT), 2),
            Op::Write("hdr", HDR_TYPE, 1, 4),
            Op::Write("hdr", HDR_SECTOR, 0x1234_5678_9abc_def0, 8),
            Op::Write("hdr", STATUS, 0xFFFF, 2),
            Op::Write("avail", AVAIL_OFF_RING, 0, 2),
            Op::Fence(Ordering::Release),
            Op::Write("avail", AVAIL_OFF_IDX, 1, 2),
            Op::Fence(Ordering::Release),
            Op::Read("used", USED_OFF_FLAGS, 2),
            Op::Write("notify", NOTIFY_OFF, 0, 2),
        ],
    );
}

#[test]
fn reap_is_none_until_the_device_uses_the_request() {
    let mut r = rig();
    assert_eq!(r.queue.reap(), None, "nothing outstanding, nothing used");
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, 512).unwrap();
    assert_eq!(r.queue.reap(), None, "outstanding, not yet used");
    assert!(r.queue.is_outstanding());
    device_completes(&r.used, &r.hdr, 0, 0, 1, 0);
    assert_eq!(r.queue.reap(), Some(Ok(0)));
    assert!(!r.queue.is_outstanding());
    assert_eq!(r.queue.reap(), None, "caught up");
    assert_eq!(r.queue.last_used(), 1);
}

#[test]
fn reap_takes_the_status_byte_and_either_used_length() {
    let mut r = rig();
    // A device that reports the status byte alone.
    post(&mut r, virtio::VIRTIO_BLK_T_IN, 0, 4096).unwrap();
    device_completes(&r.used, &r.hdr, 0, 0, 1, virtio::VIRTIO_BLK_S_OK);
    assert_eq!(r.queue.reap(), Some(Ok(virtio::VIRTIO_BLK_S_OK)));
    // One that reports the data and the status for an IN.
    post(&mut r, virtio::VIRTIO_BLK_T_IN, 8, 512).unwrap();
    device_completes(&r.used, &r.hdr, 1, 0, 513, virtio::VIRTIO_BLK_S_OK);
    assert_eq!(r.queue.reap(), Some(Ok(virtio::VIRTIO_BLK_S_OK)));
    // And the device's verdict travels: the caller maps it.
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, 8, 512).unwrap();
    device_completes(&r.used, &r.hdr, 2, 0, 1, virtio::VIRTIO_BLK_S_IOERR);
    assert_eq!(r.queue.reap(), Some(Ok(virtio::VIRTIO_BLK_S_IOERR)));
    post(&mut r, virtio::VIRTIO_BLK_T_FLUSH, 0, 0).unwrap();
    device_completes(&r.used, &r.hdr, 3, 0, 1, virtio::VIRTIO_BLK_S_UNSUP);
    assert_eq!(r.queue.reap(), Some(Ok(virtio::VIRTIO_BLK_S_UNSUP)));
    assert_eq!(r.queue.last_used(), 4);
}

#[test]
fn reap_rejects_a_wrong_len_a_wrong_id_and_an_unposted_entry() {
    // A used length that is neither the status byte nor the data and it.
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, 512).unwrap();
    device_completes(&r.used, &r.hdr, 0, 0, 2, 0);
    let err = r.queue.reap().unwrap().unwrap_err();
    assert!(err.contains("used-ring len"), "got {err:?}");
    assert!(!r.queue.is_outstanding(), "the entry is consumed and nothing stays outstanding");

    // An IN's length is its data and the status — 2 is neither.
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_IN, 0, 512).unwrap();
    device_completes(&r.used, &r.hdr, 0, 0, 514, 0);
    assert!(r.queue.reap().unwrap().unwrap_err().contains("used-ring len"));

    // The entry must name the chain's head.
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_IN, 0, 512).unwrap();
    device_completes(&r.used, &r.hdr, 0, 1, 1, 0);
    let err = r.queue.reap().unwrap().unwrap_err();
    assert!(err.contains("chain head"), "got {err:?}");

    // A used entry with no request outstanding.
    let mut r = rig();
    device_completes(&r.used, &r.hdr, 0, 0, 1, 0);
    let err = r.queue.reap().unwrap().unwrap_err();
    assert!(err.contains("no request outstanding"), "got {err:?}");
}

#[test]
fn a_device_asking_no_notify_gets_none() {
    let mut r = rig();
    r.used.dev_write(USED_OFF_FLAGS, &1u16.to_le_bytes());
    assert!(!post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, 512).unwrap());
    // The value a notify would carry is the queue index 0 — the arena
    // could not tell it from zero — so the op log is the witness.
    let wrote = r.log.borrow().iter().any(|op| matches!(op, Op::Write("notify", ..)));
    assert!(!wrote, "the suppression flag was honoured");
    assert_eq!(r.avail.peek(AVAIL_OFF_IDX, 2), 1, "the request was still offered");
}

#[test]
fn a_notify_lands_in_the_notify_region_at_the_offset_given() {
    let mut r = rig();
    post(&mut r, virtio::VIRTIO_BLK_T_OUT, 0, 512).unwrap();
    let log = r.log.borrow();
    let wrote = log.iter().filter(|op| matches!(op, Op::Write("notify", ..))).collect::<Vec<_>>();
    assert_eq!(
        wrote,
        &[&Op::Write("notify", NOTIFY_OFF, 0, 2)],
        "one u16, the queue index, at the offset"
    );
}

#[test]
fn the_indices_wrap_at_u16() {
    let desc = MockMem::quiet("desc", 16 * QSIZE as usize);
    let avail = MockMem::quiet("avail", 6 + 2 * QSIZE as usize);
    let used = MockMem::quiet("used", 6 + 8 * QSIZE as usize);
    let hdr = MockMem::quiet("hdr", 32);
    let notify = MockMem::quiet("notify", 16);
    let mut queue =
        BlkQueue::new(desc, avail.clone(), used.clone(), hdr.clone(), QSIZE, HDR_PA, DATA_PA)
            .unwrap();
    for entry in 0..70_000usize {
        queue
            .post(
                BlkReq { typ: virtio::VIRTIO_BLK_T_IN, sector: entry as u64 },
                512,
                &notify,
                NOTIFY_OFF,
            )
            .unwrap();
        device_completes(&used, &hdr, entry, 0, 1, 0);
        assert_eq!(queue.reap(), Some(Ok(0)), "entry {entry}");
        assert_eq!(hdr.peek(HDR_SECTOR, 8), entry as u64, "the header is rewritten per request");
    }
    let wrapped = (70_000 % 65_536) as u16;
    assert_eq!(queue.last_used(), wrapped);
    assert_eq!(avail.peek(AVAIL_OFF_IDX, 2), u64::from(wrapped));
}
