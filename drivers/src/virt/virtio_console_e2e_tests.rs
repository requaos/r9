//! Host pins for the live VirtIO-Console transport (Phase M.1):
//! `ConsoleQueues`' §2.7.13/§2.7.14 barrier order and the
//! `DEVICE_READY` → `PORT_ADD` → `PORT_READY` → `PORT_NAME` handshake,
//! the `/dev/virtio-ports/cc` alias and TX/RX bytes, exercised over a
//! mock `RingMem` exactly as the PCI bind drives them.

use core::cell::{Cell, RefCell};
use core::sync::atomic::Ordering;
use std::rc::Rc;

use port::dat::{ORDWR, OREAD};
use port::devvirtioport::{
    self, CC_ALIAS_NAME, CC_PORT_NAME, ConsoleControlHdr, VirtioPortDevice,
    VIRTIO_CONSOLE_DEVICE_ADD, VIRTIO_CONSOLE_DEVICE_READY, VIRTIO_CONSOLE_PORT_NAME,
    VIRTIO_CONSOLE_PORT_OPEN, VIRTIO_CONSOLE_PORT_READY,
};
use crate::virtio::{
    ConsoleQueue, ConsoleQueues, Dir, RingMem, VirtioConsoleBackend, CONSOLE_CONTROL_BUF,
    CONSOLE_CONTROL_BUFFERS, CONSOLE_PORT_BUF, CONSOLE_PORT_RX_BUFFERS, CONSOLE_PORT_TX_BUFFERS,
    VIRTIO_CONSOLE_CONTROL_RX, VIRTIO_CONSOLE_CONTROL_TX,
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

struct HostQ {
    used: MockMem,
    buffers: Vec<MockMem>,
    qsize: u16,
    completed: Cell<u16>,
}

impl HostQ {
    fn deliver(&self, slot: usize, bytes: &[u8]) {
        self.buffers[slot].bytes.borrow_mut()[..bytes.len()].copy_from_slice(bytes);
        let at = self.completed.get() as usize;
        let pos = at % self.qsize as usize;
        let e = USED_OFF_RING + pos * 8;
        self.used.set_u32(e, slot as u32);
        self.used.set_u32(e + 4, bytes.len() as u32);
        self.completed.set(self.completed.get().wrapping_add(1));
        self.used.set_u16(USED_OFF_IDX, self.completed.get());
    }
    fn bytes(&self, slot: usize) -> std::cell::Ref<'_, Vec<u8>> {
        self.buffers[slot].bytes()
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
fn queue_post_publishes_in_release_order() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut queue, _host) =
        build_queue(&log, "ctx", VIRTIO_CONSOLE_CONTROL_TX, Dir::Tx, 8, 4, 64);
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
    assert_eq!(&log.borrow()[..], &expected[..]);
}

#[test]
fn queue_reap_reads_used_only_after_acquire() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (mut queue, host) =
        build_queue(&log, "prx", 4, Dir::Rx, 8, CONSOLE_PORT_RX_BUFFERS, 4096);
    let notify = MockMem::new("notify", 8, &log);
    queue.post_all(&notify).expect("post all");
    host.deliver(1, b"payload");
    log.borrow_mut().clear();
    let used = queue.reap().expect("used").expect("valid");
    assert_eq!((used.slot, used.len), (1, 7));
    let log = log.borrow();
    assert_eq!(log[0], Op::Fence(Ordering::Acquire));
    assert_eq!(log[1], Op::Read("prx.used", USED_OFF_IDX, 2));
}

#[test]
fn console_handshake_publishes_cc_and_moves_bytes() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (crx, crx_host) = build_queue(
        &log,
        "crx",
        VIRTIO_CONSOLE_CONTROL_RX,
        Dir::Rx,
        8,
        CONSOLE_CONTROL_BUFFERS,
        CONSOLE_CONTROL_BUF,
    );
    let (ctx, ctx_host) = build_queue(
        &log,
        "ctx",
        VIRTIO_CONSOLE_CONTROL_TX,
        Dir::Tx,
        8,
        CONSOLE_CONTROL_BUFFERS,
        CONSOLE_CONTROL_BUF,
    );
    let (prx, prx_host) =
        build_queue(&log, "prx", 4, Dir::Rx, 8, CONSOLE_PORT_RX_BUFFERS, CONSOLE_PORT_BUF);
    let (ptx, ptx_host) =
        build_queue(&log, "ptx", 5, Dir::Tx, 8, CONSOLE_PORT_TX_BUFFERS, CONSOLE_PORT_BUF);

    let mut queues = ConsoleQueues::new(
        Some(crx),
        Some(ctx),
        vec![prx],
        vec![ptx],
        true,
        0,
        0,
    )
    .expect("queues");
    let notify = MockMem::new("notify", 64, &log);
    queues.post_initial(&notify).expect("initial posts");
    let backend = VirtioConsoleBackend::new(queues, notify, 0x1_0000_0002);
    let mut dev =
        VirtioPortDevice::with_max_ports(Box::new(backend), 1).expect("device");

    let ready = ConsoleControlHdr::decode(&ctx_host.bytes(0)[..8]).expect("header");
    assert_eq!(
        ready,
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_DEVICE_READY, value: 1 }
    );

    let add = devvirtioport::encode_control(
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_DEVICE_ADD, value: 0 },
        &[],
    );
    crx_host.deliver(0, &add);
    assert_eq!(dev.poll(), 1);
    assert!(dev.port(0).is_some());
    let mut ready_seen = false;
    for i in 0..CONSOLE_CONTROL_BUFFERS {
        let hdr = ConsoleControlHdr::decode(&ctx_host.bytes(i)[..8]).expect("header");
        ready_seen |= hdr == ConsoleControlHdr {
            id: 0,
            event: VIRTIO_CONSOLE_PORT_READY,
            value: 1,
        };
    }
    assert!(ready_seen, "PORT_READY answered the host's PORT_ADD");

    let name = devvirtioport::encode_control(
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 },
        CC_PORT_NAME.as_bytes(),
    );
    crx_host.deliver(0, &name);
    dev.poll();
    let root = dev.attach();
    let alias = dev.walk(&root, CC_ALIAS_NAME.as_bytes()).expect("cc alias");
    assert_eq!(alias.qid.path, devvirtioport::qid_cc_alias(0));

    let open = devvirtioport::encode_control(
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_PORT_OPEN, value: 1 },
        &[],
    );
    crx_host.deliver(0, &open);
    dev.poll();
    let mut port = dev.open(&alias, ORDWR).expect("open cc");
    assert!(matches!(dev.read(&mut port, &mut [0u8; 8], 0), Err("devvirtioport: would block")));

    prx_host.deliver(0, b"{\"id\":1}\n");
    dev.poll();
    let mut buf = [0u8; 32];
    let n = dev.read(&mut port, &mut buf, 0).expect("read");
    assert_eq!(&buf[..n as usize], b"{\"id\":1}\n");

    dev.write(&mut port, b"{\"id\":1,\"code\":0}\n", 0).expect("write");
    assert_eq!(
        &ptx_host.bytes(0)[..18],
        b"{\"id\":1,\"code\":0}\n"
    );

    let root = dev.attach();
    let ctl = dev.walk(&root, b"ctl").expect("ctl");
    let mut ctl = dev.open(&ctl, OREAD).expect("ctl open");
    let mut text = [0u8; 128];
    let n = dev.read(&mut ctl, &mut text, 0).expect("ctl read");
    assert!(String::from_utf8_lossy(&text[..n as usize]).contains("name=org.sandia.minimega.cc"));
}
