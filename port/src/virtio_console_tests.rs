//! The VirtIO-Console transport's host pins (Phase M.1): `ConsoleQueue`'s
//! §2.7.13/§2.7.14 barrier placement over a Vec-backed `RingMem`, the
//! multiport negotiation (and the single-port fallback), and the full
//! `VirtioConsoleBackend` ↔ `devvirtioport` handshake — `DEVICE_READY`,
//! `PORT_ADD`, `PORT_READY`, `PORT_NAME("org.sandia.minimega.cc")`, the
//! `/dev/virtio-ports/cc` alias, and bidirectional port bytes.

use core::cell::{Cell, RefCell};
use core::sync::atomic::Ordering;
use std::rc::Rc;

use crate::dat::{ORDWR, OREAD};
use crate::devvirtioport::{
    self, CC_ALIAS_NAME, CC_PORT_NAME, ConsoleControlHdr, VirtioPortDevice,
    VIRTIO_CONSOLE_DEVICE_ADD, VIRTIO_CONSOLE_DEVICE_READY, VIRTIO_CONSOLE_PORT_NAME,
    VIRTIO_CONSOLE_PORT_OPEN, VIRTIO_CONSOLE_PORT_READY,
};
use crate::virtio::{
    self, CommonCfg, ConsoleQueue, ConsoleQueues, Dir, RingMem, VirtioConsoleBackend,
    CONSOLE_CONTROL_BUF, CONSOLE_CONTROL_BUFFERS, CONSOLE_PORT_BUF, CONSOLE_PORT_RX_BUFFERS,
    CONSOLE_PORT_TX_BUFFERS, VIRTIO_CONSOLE_CONTROL_RX, VIRTIO_CONSOLE_CONTROL_TX,
    VIRTIO_CONSOLE_F_MULTIPORT, VIRTIO_CONSOLE_F_SIZE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(&'static str, usize, u8),
    Write(&'static str, usize, u64, u8),
    Fence(Ordering),
}

type Log = Rc<RefCell<Vec<Op>>>;

#[derive(Clone)]
struct MockMem {
    id: &'static str,
    bytes: Rc<RefCell<Vec<u8>>>,
    log: Log,
}

impl MockMem {
    fn new(id: &'static str, len: usize, log: &Log) -> MockMem {
        MockMem { id, bytes: Rc::new(RefCell::new(vec![0u8; len])), log: log.clone() }
    }

    fn set_u16(&self, off: usize, v: u16) {
        self.bytes.borrow_mut()[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn set_u32(&self, off: usize, v: u32) {
        self.bytes.borrow_mut()[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn bytes(&self) -> std::cell::Ref<'_, Vec<u8>> {
        self.bytes.borrow()
    }
}

impl RingMem for MockMem {
    fn read_u16(&self, off: usize) -> u16 {
        self.log.borrow_mut().push(Op::Read(self.id, off, 2));
        u16::from_le_bytes(self.bytes.borrow()[off..off + 2].try_into().expect("2"))
    }
    fn read_u32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(self.id, off, 4));
        u32::from_le_bytes(self.bytes.borrow()[off..off + 4].try_into().expect("4"))
    }
    fn read_u64(&self, off: usize) -> u64 {
        self.log.borrow_mut().push(Op::Read(self.id, off, 8));
        u64::from_le_bytes(self.bytes.borrow()[off..off + 8].try_into().expect("8"))
    }
    fn write_u16(&self, off: usize, v: u16) {
        self.log.borrow_mut().push(Op::Write(self.id, off, u64::from(v), 2));
        self.set_u16(off, v);
    }
    fn write_u32(&self, off: usize, v: u32) {
        self.log.borrow_mut().push(Op::Write(self.id, off, u64::from(v), 4));
        self.set_u32(off, v);
    }
    fn write_u64(&self, off: usize, v: u64) {
        self.log.borrow_mut().push(Op::Write(self.id, off, v, 8));
        self.bytes.borrow_mut()[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        self.log.borrow_mut().push(Op::Fence(order));
    }
}

const DESC_STRIDE: usize = 16;
const AVAIL_OFF_IDX: usize = 2;
const AVAIL_OFF_RING: usize = 4;
const USED_OFF_IDX: usize = 2;
const USED_OFF_RING: usize = 4;

/// One queue's host-side handles: the used ring plus the slot buffers.
struct HostQ {
    used: MockMem,
    buffers: Vec<MockMem>,
    qsize: u16,
    completed: Cell<u16>,
}

impl HostQ {
    fn deliver(&self, slot: usize, bytes: &[u8]) {
        self.buffers[slot].bytes.borrow_mut()[..bytes.len()].copy_from_slice(bytes);
        self.complete_entry(slot, bytes.len() as u32);
    }

    fn complete_entry(&self, slot: usize, len: u32) {
        let at = self.completed.get() as usize;
        let pos = at % self.qsize as usize;
        let e = USED_OFF_RING + pos * 8;
        self.used.set_u32(e, slot as u32);
        self.used.set_u32(e + 4, len);
        self.completed.set(self.completed.get().wrapping_add(1));
        self.used.set_u16(USED_OFF_IDX, self.completed.get());
    }
}

fn build_queue(
    log: &Log,
    name: &'static str,
    index: u16,
    dir: Dir,
    qsize: u16,
    nbuf: usize,
    cap: u32,
) -> (ConsoleQueue<MockMem>, HostQ) {
    let desc = MockMem::new(desc_id(name), DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new(avail_id(name), 6 + 2 * qsize as usize, log);
    let used = MockMem::new(used_id(name), 6 + 8 * qsize as usize, log);
    let buffers: Vec<MockMem> =
        (0..nbuf).map(|_| MockMem::new(buffer_id(name), cap as usize, log)).collect();
    let queue = ConsoleQueue::new(
        desc,
        avail,
        used.clone(),
        index,
        0,
        dir,
        qsize,
        buffers.iter().cloned().map(|m| (m, 0x1000)).collect(),
        cap,
    )
    .expect("queue");
    (queue, HostQ { used, buffers, qsize, completed: Cell::new(0) })
}

fn desc_id(name: &'static str) -> &'static str {
    match name {
        "crx" => "crx.desc",
        "ctx" => "ctx.desc",
        "prx" => "prx.desc",
        _ => "ptx.desc",
    }
}
fn avail_id(name: &'static str) -> &'static str {
    match name {
        "crx" => "crx.avail",
        "ctx" => "ctx.avail",
        "prx" => "prx.avail",
        _ => "ptx.avail",
    }
}
fn used_id(name: &'static str) -> &'static str {
    match name {
        "crx" => "crx.used",
        "ctx" => "ctx.used",
        "prx" => "prx.used",
        _ => "ptx.used",
    }
}
fn buffer_id(name: &'static str) -> &'static str {
    match name {
        "crx" => "crx.buf",
        "ctx" => "ctx.buf",
        "prx" => "prx.buf",
        _ => "ptx.buf",
    }
}

#[test]
fn post_publishes_descriptor_avail_idx_fences_then_notify() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut queue, _host) = build_queue(&log, "ctx", VIRTIO_CONSOLE_CONTROL_TX, Dir::Tx, 8, 4, 64);
    let notify = MockMem::new("notify", 8, &log);
    log.borrow_mut().clear();

    queue.post(0, 8, &notify).expect("post");

    let expected = [
        Op::Write("ctx.desc", 8, 8, 4),
        Op::Write("ctx.avail", AVAIL_OFF_RING, 0, 2),
        Op::Fence(Ordering::Release),
        Op::Write("ctx.avail", AVAIL_OFF_IDX, 1, 2),
        Op::Fence(Ordering::Release),
        Op::Read("ctx.used", 0, 2),
        Op::Write("notify", 0, u64::from(VIRTIO_CONSOLE_CONTROL_TX), 2),
    ];
    assert_eq!(&log.borrow()[..], &expected[..], "the §2.7.13 publication order");
}

#[test]
fn reap_fences_acquire_before_reading_the_used_idx() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut queue, host) =
        build_queue(&log, "prx", 4, Dir::Rx, 8, CONSOLE_PORT_RX_BUFFERS, 4096);
    let notify = MockMem::new("notify", 8, &log);
    queue.post_all(&notify).expect("post all");
    host.deliver(1, b"payload");
    log.borrow_mut().clear();

    let used = queue.reap().expect("used entry").expect("valid");
    assert_eq!(used.slot, 1);
    assert_eq!(used.len, 7);
    let log = log.borrow();
    assert_eq!(log[0], Op::Fence(Ordering::Acquire), "acquire before the idx");
    assert_eq!(log[1], Op::Read("prx.used", USED_OFF_IDX, 2));
}

#[test]
fn negotiation_takes_multiport_when_offered_and_falls_back_to_single_port() {
    let multi = MockCfg::new((1 << VIRTIO_CONSOLE_F_SIZE) | (1 << VIRTIO_CONSOLE_F_MULTIPORT), 1);
    let features = virtio::negotiate_console(&multi).expect("multiport");
    assert!(features.multiport());
    assert!(features.has_version_1());

    let single = MockCfg::new(1 << VIRTIO_CONSOLE_F_SIZE, 1);
    let features = virtio::negotiate_console(&single).expect("single-port fallback");
    assert!(!features.multiport(), "lo={:#x} hi={:#x}", features.lo, features.hi);
    assert_eq!(features.lo, 1 << VIRTIO_CONSOLE_F_SIZE);

    let legacy = MockCfg::new((1 << VIRTIO_CONSOLE_F_SIZE) | (1 << VIRTIO_CONSOLE_F_MULTIPORT), 0);
    assert!(virtio::negotiate_console(&legacy).is_err(), "VERSION_1 is required");
}

/// A CommonCfg mock: the two feature windows, the status byte and the
/// driver-accepted mask, enough for the §3.1.1 machine.
struct MockCfg {
    offered_lo: u32,
    offered_hi: u32,
    status: Cell<u8>,
    select: Cell<u32>,
    driver: Cell<u32>,
}

impl MockCfg {
    fn new(lo: u32, hi: u32) -> MockCfg {
        MockCfg {
            offered_lo: lo,
            offered_hi: hi,
            status: Cell::new(0),
            select: Cell::new(0),
            driver: Cell::new(0),
        }
    }
}

impl CommonCfg for MockCfg {
    fn read8(&self, off: usize) -> u8 {
        match off {
            0x14 => self.status.get(),
            _ => 0,
        }
    }
    fn read16(&self, _off: usize) -> u16 {
        0
    }
    fn read32(&self, off: usize) -> u32 {
        match off {
            0x04 => {
                if self.select.get() == 0 {
                    self.offered_lo
                } else {
                    self.offered_hi
                }
            }
            0x0C => self.driver.get(),
            _ => 0,
        }
    }
    fn write8(&self, off: usize, v: u8) {
        if off == 0x14 {
            self.status.set(v);
        }
    }
    fn write16(&self, _off: usize, _v: u16) {}
    fn write32(&self, off: usize, v: u32) {
        match off {
            0x00 => self.select.set(v),
            0x0C => self.driver.set(v),
            _ => {}
        }
    }
}

type TestDevice = VirtioPortDevice<alloc::boxed::Box<VirtioConsoleBackend<MockMem>>>;

fn console_device(
    ports: usize,
    multiport: bool,
    log: &Log,
) -> (TestDevice, Option<HostQ>, Option<HostQ>, Vec<HostQ>, Vec<HostQ>) {
    let (crx, crx_host) = if multiport {
        let (q, h) = build_queue(
            log,
            "crx",
            VIRTIO_CONSOLE_CONTROL_RX,
            Dir::Rx,
            8,
            CONSOLE_CONTROL_BUFFERS,
            CONSOLE_CONTROL_BUF,
        );
        (Some(q), Some(h))
    } else {
        (None, None)
    };
    let (ctx, ctx_host) = if multiport {
        let (q, h) = build_queue(
            log,
            "ctx",
            VIRTIO_CONSOLE_CONTROL_TX,
            Dir::Tx,
            8,
            CONSOLE_CONTROL_BUFFERS,
            CONSOLE_CONTROL_BUF,
        );
        (Some(q), Some(h))
    } else {
        (None, None)
    };
    let mut port_rx = Vec::new();
    let mut port_tx = Vec::new();
    let mut rx_hosts = Vec::new();
    let mut tx_hosts = Vec::new();
    for _ in 0..ports {
        let (rxq, rxh) =
            build_queue(log, "prx", 0, Dir::Rx, 8, CONSOLE_PORT_RX_BUFFERS, CONSOLE_PORT_BUF);
        let (txq, txh) =
            build_queue(log, "ptx", 0, Dir::Tx, 8, CONSOLE_PORT_TX_BUFFERS, CONSOLE_PORT_BUF);
        port_rx.push(rxq);
        port_tx.push(txq);
        rx_hosts.push(rxh);
        tx_hosts.push(txh);
    }
    let mut queues =
        ConsoleQueues::new(crx, ctx, port_rx, port_tx, multiport, 0, 0).expect("queues");
    let notify = MockMem::new("notify", 64, log);
    queues.post_initial(&notify).expect("initial RX posts");
    let backend = VirtioConsoleBackend::new(queues, notify, 0x1_0000_0002);
    let device = VirtioPortDevice::with_max_ports(alloc::boxed::Box::new(backend), ports as u32)
        .expect("device");
    (device, crx_host, ctx_host, rx_hosts, tx_hosts)
}

fn sent_control(ctx_host: &HostQ, index: usize) -> ConsoleControlHdr {
    let bytes = ctx_host.buffers[index].bytes();
    ConsoleControlHdr::decode(&bytes[..8]).expect("control header")
}

#[test]
fn handshake_publishes_cc_alias_and_moves_port_bytes() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut dev, crx, ctx, rx, tx) = console_device(2, true, &log);
    let crx = crx.expect("control rx");
    let ctx = ctx.expect("control tx");

    assert_eq!(
        sent_control(&ctx, 0),
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_DEVICE_READY, value: 1 }
    );
    assert!(dev.is_ready());

    let add = devvirtioport::encode_control(
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_DEVICE_ADD, value: 0 },
        &[],
    );
    crx.deliver(0, &add);
    assert_eq!(dev.poll(), 1);
    assert!(dev.port(1).is_some(), "port 1 active");
    let mut at = 1usize;
    while sent_control(&ctx, at).event != VIRTIO_CONSOLE_PORT_READY {
        at += 1;
        assert!(at < CONSOLE_CONTROL_BUFFERS, "PORT_READY was sent");
    }
    assert_eq!(
        sent_control(&ctx, at),
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_READY, value: 1 }
    );

    let name = devvirtioport::encode_control(
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 },
        CC_PORT_NAME.as_bytes(),
    );
    crx.deliver(0, &name);
    dev.poll();

    let root = dev.attach();
    let alias = dev.walk(&root, CC_ALIAS_NAME.as_bytes()).expect("cc alias");
    let named = dev.walk(&root, CC_PORT_NAME.as_bytes()).expect("named port");
    assert_eq!(alias.qid.path, devvirtioport::qid_cc_alias(1));
    assert_eq!(named.qid.path, devvirtioport::qid_port(1));

    let open = devvirtioport::encode_control(
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_OPEN, value: 1 },
        &[],
    );
    crx.deliver(0, &open);
    dev.poll();
    let mut port = dev.open(&alias, ORDWR).expect("open cc");
    let guest_open = (0..CONSOLE_CONTROL_BUFFERS).any(|i| {
        let hdr = sent_control(&ctx, i);
        hdr.id == 1 && hdr.event == VIRTIO_CONSOLE_PORT_OPEN && hdr.value == 1
    });
    assert!(guest_open, "guest PORT_OPEN(1)");

    rx[1].deliver(0, b"ping\n");
    dev.poll();
    let mut buf = [0u8; 64];
    let n = dev.read(&mut port, &mut buf, 0).expect("read host bytes");
    assert_eq!(&buf[..n as usize], b"ping\n");

    dev.write(&mut port, b"pong\n", 0).expect("write guest bytes");
    assert_eq!(&tx[1].buffers[0].bytes()[..5], b"pong\n");
    dev.close(&port);
}

#[test]
fn single_port_fallback_announces_a_synthetic_cc_port() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut dev, _crx, _ctx, _rx, _tx) = console_device(1, false, &log);
    assert!(dev.is_ready(), "DEVICE_READY is a no-op without control queues");
    assert_eq!(dev.poll(), 2, "the synthetic PORT_ADD + PORT_NAME");

    let root = dev.attach();
    let alias = dev.walk(&root, CC_ALIAS_NAME.as_bytes()).expect("cc alias");
    assert_eq!(devvirtioport::qid_port_id(alias.qid.path), Some(0));
    let root = dev.attach();
    let ctl = dev.walk(&root, b"ctl").expect("ctl");
    let mut ctl = dev.open(&ctl, OREAD).expect("open ctl");
    let mut buf = [0u8; 256];
    let n = dev.read(&mut ctl, &mut buf, 0).expect("ctl text");
    let text = String::from_utf8_lossy(&buf[..n as usize]);
    assert!(text.contains("port 0 name=cc"), "{text}");
}

#[test]
fn control_messages_repost_their_slot_and_keep_the_ring_alive() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut dev, crx, _ctx, _rx, _tx) = console_device(1, true, &log);
    let crx = crx.expect("control rx");
    let add = devvirtioport::encode_control(
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_DEVICE_ADD, value: 0 },
        &[],
    );
    crx.deliver(0, &add);
    dev.poll();
    crx.deliver(0, &add);
    assert_eq!(dev.poll(), 1, "the reposted slot carries the second message");
}
