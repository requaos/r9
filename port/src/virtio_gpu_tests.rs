//! VirtIO-GPU transport tests:
//! `GpuQueue`'s chain and §2.7.13/§2.7.14 barrier placement over a
//! Vec-backed `RingMem`, and `VirtioGpuBackend`'s synchronous controlq
//! round trips (negotiation, capset, display info, context/ctl, 2D
//! scanout flush) against a device simulator that answers from the
//! request bytes when the driver publishes the avail index.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::rc::Rc;

use crate::dat::OREAD;
use crate::devdraw::{Framebuffer2D, Rect};
use crate::devgpu::{
    self, CapsetInfo, GpuBackend, GpuDevice, GpuRect, VIRTIO_GPU_CMD_GET_CAPSET_INFO,
    VIRTIO_GPU_CMD_GET_DISPLAY_INFO, VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
    VIRTIO_GPU_CMD_RESOURCE_CREATE_2D, VIRTIO_GPU_CMD_RESOURCE_FLUSH, VIRTIO_GPU_CMD_SET_SCANOUT,
    VIRTIO_GPU_CMD_SUBMIT_3D, VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D, VIRTIO_GPU_FLAG_FENCE,
    VIRTIO_GPU_RESP_OK_DISPLAY_INFO, VIRTIO_GPU_RESP_OK_NODATA, decode_ctrl_hdr,
};
use crate::virtio::{self, CommonCfg, GPU_ACCEPT_LO, GpuDma, GpuQueue, RingMem, VirtioGpuBackend};

const PAGE: usize = 4096;
const QSIZE: u16 = 8;
const DESC_STRIDE: usize = 16;
const DESC_OFF_ADDR: usize = 0;
const DESC_OFF_LEN: usize = 8;
const DESC_OFF_FLAGS: usize = 12;
const DESC_OFF_NEXT: usize = 14;
const DESC_F_NEXT: u16 = 1;
const DESC_F_WRITE: u16 = 2;
const AVAIL_OFF_IDX: usize = 2;
const USED_OFF_IDX: usize = 2;
const USED_OFF_RING: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(&'static str, usize, u8),
    Write(&'static str, usize, u64, u8),
    Fence(Ordering),
}

fn assert_subsequence(log: &[Op], expected: &[Op]) {
    let mut rest = log.iter();
    for want in expected {
        assert!(
            rest.any(|got| got == want),
            "missing or out-of-order op: {want:?}\nlog tail: {log:#?}"
        );
    }
}

// ---------------------------------------------------------------------------
// The device simulator: it answers when avail.idx advances.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SimDevice {
    /// The request chain's pages concatenated (the driver's mirror).
    req: Rc<RefCell<Vec<u8>>>,
    rsp: Rc<RefCell<Vec<u8>>>,
    used: Rc<RefCell<Vec<u8>>>,
    packets: Rc<RefCell<Vec<Vec<u8>>>>,
    /// A slow device: an avail publish is only noted, and `complete_late`
    /// answers it after the driver has given up polling.
    slow: Rc<RefCell<bool>>,
    late: Rc<RefCell<usize>>,
}

impl SimDevice {
    fn new(request_pages: usize) -> Self {
        SimDevice {
            req: Rc::new(RefCell::new(vec![0u8; request_pages * PAGE])),
            rsp: Rc::new(RefCell::new(vec![0u8; PAGE])),
            used: Rc::new(RefCell::new(vec![0u8; 6 + 8 * QSIZE as usize])),
            packets: Rc::new(RefCell::new(Vec::new())),
            slow: Rc::new(RefCell::new(false)),
            late: Rc::new(RefCell::new(0)),
        }
    }

    fn published(&self) {
        if *self.slow.borrow() {
            *self.late.borrow_mut() += 1;
        } else {
            self.complete();
        }
    }

    fn complete_late(&self) {
        let mut late = self.late.borrow_mut();
        assert!(*late > 0, "no late request to answer");
        *late -= 1;
        drop(late);
        self.complete();
    }

    fn complete(&self) {
        let request = self.req.borrow().clone();
        let hdr = decode_ctrl_hdr(&request).expect("the driver's request header");
        let reply = match hdr.typ {
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO => {
                let mut r = vec![0u8; 24 + 16 * 24];
                r[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_DISPLAY_INFO.to_le_bytes());
                r[24 + 8..24 + 12].copy_from_slice(&256u32.to_le_bytes());
                r[24 + 12..24 + 16].copy_from_slice(&256u32.to_le_bytes());
                r[24 + 16..24 + 20].copy_from_slice(&1u32.to_le_bytes());
                r
            }
            VIRTIO_GPU_CMD_GET_CAPSET_INFO => {
                // `struct virtio_gpu_resp_capset_info` as QEMU 11.1.2
                // writes it (`virtio-gpu-virgl.c`): 40 bytes, the capset id
                // right after the header.  An index past the device's last
                // capset is the same OK type with zeros, not an error.
                let index = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                let mut r = vec![0u8; 24 + 16];
                r[0..4].copy_from_slice(&0x1102u32.to_le_bytes());
                if index == 0 {
                    r[24..28].copy_from_slice(&4u32.to_le_bytes());
                    r[28..32].copy_from_slice(&1u32.to_le_bytes());
                    r[32..36].copy_from_slice(&0x1000u32.to_le_bytes());
                }
                r
            }
            VIRTIO_GPU_CMD_SUBMIT_3D => {
                let mut r = vec![0u8; 24];
                r[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_NODATA.to_le_bytes());
                r[4..8].copy_from_slice(&VIRTIO_GPU_FLAG_FENCE.to_le_bytes());
                r[8..16].copy_from_slice(&request[8..16]);
                r[16..20].copy_from_slice(&request[16..20]);
                r
            }
            _ => {
                let mut r = vec![0u8; 24];
                r[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_NODATA.to_le_bytes());
                r
            }
        };
        self.packets.borrow_mut().push(request);
        self.rsp.borrow_mut()[..reply.len()].copy_from_slice(&reply);
        let mut used = self.used.borrow_mut();
        let idx = u16::from_le_bytes(used[USED_OFF_IDX..USED_OFF_IDX + 2].try_into().expect("2"));
        let at = USED_OFF_RING + (idx as usize & (QSIZE as usize - 1)) * 8;
        used[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
        used[at + 4..at + 8].copy_from_slice(&(reply.len() as u32).to_le_bytes());
        used[USED_OFF_IDX..USED_OFF_IDX + 2].copy_from_slice(&(idx + 1).to_le_bytes());
    }
}

/// What a memory arena's writes mean to the simulator.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    Avail,
    Request(usize),
}

struct Mem {
    name: &'static str,
    buf: Rc<RefCell<Vec<u8>>>,
    log: Option<Rc<RefCell<Vec<Op>>>>,
    role: Role,
    sim: Option<SimDevice>,
}

impl Mem {
    fn plain(name: &'static str, size: usize) -> Mem {
        Mem {
            name,
            buf: Rc::new(RefCell::new(vec![0u8; size])),
            log: None,
            role: Role::Plain,
            sim: None,
        }
    }

    fn logged(name: &'static str, size: usize, log: &Rc<RefCell<Vec<Op>>>) -> Mem {
        let mut m = Mem::plain(name, size);
        m.log = Some(Rc::clone(log));
        m
    }

    fn peek(&self, off: usize, n: usize) -> u64 {
        let mut v = 0u64;
        for (i, b) in self.buf.borrow()[off..off + n].iter().enumerate() {
            v |= u64::from(*b) << (8 * i);
        }
        v
    }

    fn poke(&self, off: usize, bytes: &[u8]) {
        self.buf.borrow_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// A request page: the driver's writes land in the queue's arena and
    /// in the simulator's concatenated request copy.
    fn request_page(index: usize, sim: &SimDevice) -> Mem {
        Mem {
            name: "req",
            buf: Rc::new(RefCell::new(vec![0u8; PAGE])),
            log: None,
            role: Role::Request(index),
            sim: Some(sim.clone()),
        }
    }

    fn avail(sim: &SimDevice) -> Mem {
        Mem {
            name: "avail",
            buf: Rc::new(RefCell::new(vec![0u8; 6 + 2 * QSIZE as usize])),
            log: None,
            role: Role::Avail,
            sim: Some(sim.clone()),
        }
    }

    fn used(sim: &SimDevice) -> Mem {
        Mem { name: "used", buf: Rc::clone(&sim.used), log: None, role: Role::Plain, sim: None }
    }

    fn response(sim: &SimDevice) -> Mem {
        Mem { name: "rsp", buf: Rc::clone(&sim.rsp), log: None, role: Role::Plain, sim: None }
    }

    fn mirrored_write(&self, off: usize, bytes: &[u8]) {
        if let (Role::Request(index), Some(sim)) = (self.role, &self.sim) {
            let base = index * PAGE;
            sim.req.borrow_mut()[base + off..base + off + bytes.len()].copy_from_slice(bytes);
        }
    }
}

impl RingMem for Mem {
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
        self.poke(off, &v.to_le_bytes());
        self.mirrored_write(off, &v.to_le_bytes());
        if self.role == Role::Avail
            && off == AVAIL_OFF_IDX
            && let Some(sim) = &self.sim
        {
            sim.published();
        }
    }
    fn write_u32(&self, off: usize, v: u32) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Write(self.name, off, u64::from(v), 4));
        }
        self.poke(off, &v.to_le_bytes());
        self.mirrored_write(off, &v.to_le_bytes());
    }
    fn write_u64(&self, off: usize, v: u64) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Write(self.name, off, v, 8));
        }
        self.poke(off, &v.to_le_bytes());
        self.mirrored_write(off, &v.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        if let Some(log) = &self.log {
            log.borrow_mut().push(Op::Fence(order));
        }
        core::sync::atomic::fence(order);
    }
}

fn ordering_queue(log: &Rc<RefCell<Vec<Op>>>) -> GpuQueue<Mem> {
    GpuQueue::new(
        Mem::logged("desc", 16 * QSIZE as usize, log),
        Mem::logged("avail", 6 + 2 * QSIZE as usize, log),
        Mem::logged("used", 6 + 8 * QSIZE as usize, log),
        vec![(Mem::plain("req0", PAGE), 0x4000_0000), (Mem::plain("req1", PAGE), 0x4000_1000)],
        Mem::plain("rsp", PAGE),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue")
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[test]
fn the_2d_transfer_is_the_rect_offset_resource_shape() {
    let packet = devgpu::encode_transfer_to_host_2d(0, 7, 0x100, GpuRect::new(1, 2, 3, 4));
    assert_eq!(packet.len(), 24 + 16 + 8 + 4 + 4, "hdr + rect + offset + resource");
    let (_, offset, resource, rect) = devgpu::decode_transfer_to_host_2d(&packet).expect("decode");
    assert_eq!((offset, resource, rect), (0x100, 7, GpuRect::new(1, 2, 3, 4)));
    assert_eq!(u32::from_le_bytes(packet[24..28].try_into().expect("4")), 1, "rect x");
    assert_eq!(u64::from_le_bytes(packet[40..48].try_into().expect("8")), 0x100, "offset");
    assert_eq!(u32::from_le_bytes(packet[48..52].try_into().expect("4")), 7, "resource");
}

#[test]
fn the_controlq_publishes_in_order_and_chains_request_pages() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut queue = ordering_queue(&log);
    let notify = Mem::logged("notify", 64, &log);
    let request = vec![7u8; PAGE + 100];
    queue.post(&request, 4096, &notify, 8).expect("post");

    assert_subsequence(
        &log.borrow(),
        &[
            Op::Write("desc", DESC_OFF_ADDR, 0x4000_0000, 8),
            Op::Write("desc", DESC_OFF_LEN, PAGE as u64, 4),
            Op::Write("desc", DESC_OFF_FLAGS, u64::from(DESC_F_NEXT), 2),
            Op::Write("desc", DESC_OFF_NEXT, 1, 2),
            Op::Write("desc", DESC_STRIDE + DESC_OFF_ADDR, 0x4000_1000, 8),
            Op::Write("desc", DESC_STRIDE + DESC_OFF_LEN, 100, 4),
            Op::Write("desc", DESC_STRIDE + DESC_OFF_NEXT, 2, 2),
            Op::Write("desc", 2 * DESC_STRIDE + DESC_OFF_FLAGS, u64::from(DESC_F_WRITE), 2),
            Op::Write("avail", 4, 0, 2),
            Op::Fence(Ordering::Release),
            Op::Write("avail", AVAIL_OFF_IDX, 1, 2),
            Op::Fence(Ordering::Release),
            Op::Read("used", 0, 2),
            Op::Write("notify", 8, 0, 2),
        ],
    );
    assert!(queue.is_outstanding());
}

#[test]
fn retiring_a_used_entry_fences_before_the_idx_and_entry_reads() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let used_buf = Rc::new(RefCell::new(vec![0u8; 6 + 8 * QSIZE as usize]));
    let mut queue = GpuQueue::new(
        Mem::logged("desc", 16 * QSIZE as usize, &log),
        Mem::logged("avail", 6 + 2 * QSIZE as usize, &log),
        Mem {
            name: "used",
            buf: Rc::clone(&used_buf),
            log: Some(Rc::clone(&log)),
            role: Role::Plain,
            sim: None,
        },
        vec![(Mem::plain("req0", PAGE), 0x4000_0000), (Mem::plain("req1", PAGE), 0x4000_1000)],
        Mem::plain("rsp", PAGE),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue");
    let notify = Mem::plain("notify", 64);
    queue.post(&[0u8; 24], 4096, &notify, 8).expect("post");
    log.borrow_mut().clear();
    // The device writes a 24-byte response and publishes its used entry.
    used_buf.borrow_mut()[USED_OFF_RING..USED_OFF_RING + 4].copy_from_slice(&0u32.to_le_bytes());
    used_buf.borrow_mut()[USED_OFF_RING + 4..USED_OFF_RING + 8]
        .copy_from_slice(&24u32.to_le_bytes());
    used_buf.borrow_mut()[USED_OFF_IDX..USED_OFF_IDX + 2].copy_from_slice(&1u16.to_le_bytes());
    let reply = queue.reap().expect("a used entry").expect("valid");
    assert_eq!(reply.len(), 24);
    assert_subsequence(
        &log.borrow(),
        &[
            Op::Fence(Ordering::Acquire),
            Op::Read("used", USED_OFF_IDX, 2),
            Op::Read("used", USED_OFF_RING, 4),
            Op::Read("used", USED_OFF_RING + 4, 4),
        ],
    );
}

#[test]
fn new_requests_the_no_interrupt_flag_and_rejects_a_second_post() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut queue = ordering_queue(&log);
    assert!(log.borrow().contains(&Op::Write("avail", 0, 1, 2)));
    assert_eq!(queue.request_capacity(), 2 * PAGE);
    let notify = Mem::plain("notify", 64);
    queue.post(&[0u8; 24], 4096, &notify, 8).expect("post");
    assert_eq!(
        queue.post(&[0u8; 24], 4096, &notify, 8).err(),
        Some("virtio-gpu: a control request is already outstanding")
    );
}

#[test]
fn reaping_before_a_used_entry_is_none_and_a_short_request_is_refused() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut queue = ordering_queue(&log);
    let notify = Mem::plain("notify", 64);
    assert!(queue.reap().is_none());
    assert!(queue.post(&[0u8; 8], 4096, &notify, 8).is_err());
    assert!(queue.post(&[0u8; 24], 8, &notify, 8).is_err());
}

#[test]
fn the_backend_round_trips_capset_display_context_and_scanout() {
    let sim = SimDevice::new(2);
    let queue = GpuQueue::new(
        Mem::plain("desc", 16 * QSIZE as usize),
        Mem::avail(&sim),
        Mem::used(&sim),
        vec![(Mem::request_page(0, &sim), 0x4000_0000), (Mem::request_page(1, &sim), 0x4000_1000)],
        Mem::response(&sim),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue");
    let dma = MockDma::new(256, 256);
    let backend = VirtioGpuBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        GPU_ACCEPT_LO as u64,
        dma,
        256,
        256,
    );

    assert_eq!(backend.features(), GPU_ACCEPT_LO as u64);
    assert_eq!(backend.scanout_size(), Some((256, 256)));
    assert_eq!(backend.scanout_resource(), None);

    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    assert!(device.venus());
    assert_eq!(
        device.capset(),
        CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }
    );

    let display = device.backend_mut().display_info().expect("display info");
    assert_eq!(display.len(), 16);
    assert_eq!(display[0].enabled, 1);
    assert_eq!(display[0].rect, GpuRect::new(0, 0, 256, 256));

    // `clone` creates a context through the synchronous controlq, and
    // `ctl` reads the display mode back through the same queue.
    let root = device.attach();
    let clone = device.walk(&root, b"clone").expect("walk clone");
    let opened = device.open(&clone, OREAD).expect("open clone");
    let ctx = devgpu::qid_ctx(opened.qid.path);
    assert!(ctx > 0);
    let ctl = device.walk(&root, ctx.to_string().as_bytes()).expect("ctx dir");
    let ctl = device.walk(&ctl, b"ctl").expect("ctl");
    let mut ctl = device.open(&ctl, OREAD).expect("open ctl");
    let mut buf = [0u8; 256];
    let n = device.read(&mut ctl, &mut buf, 0).expect("read ctl") as usize;
    let text = core::str::from_utf8(&buf[..n]).expect("ctl text");
    assert!(text.contains("mode venus"), "{text}");
    assert!(text.contains("display 256x256"), "{text}");

    // A Venus submission retires its fence at the synchronous response.
    let fence = device.submit_3d(ctx, &[0u8; 4]).expect("SUBMIT_3D");
    assert_eq!(fence, 1);
    assert_eq!(device.completed_fence(ctx), Some(1));
    assert!(device.backend_mut().fence_completed(ctx, fence).expect("fence"));

    // The 2D scanout path binds the resource, copies the framebuffer and
    // flushes it through the controlq.
    let mut fb = Framebuffer2D::new(256, 256, 0);
    fb.fill_rect(Rect::from_coords(0, 0, 8, 8), 0x1122_3344);
    device.backend_mut().scanout_flush(&fb).expect("scanout flush");
    assert_eq!(device.backend().scanout_resource(), Some(1));
    let packets = sim.packets.borrow();
    let types: Vec<u32> = packets.iter().map(|p| decode_ctrl_hdr(p).expect("hdr").typ).collect();
    for want in [
        VIRTIO_GPU_CMD_RESOURCE_CREATE_2D,
        VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
        VIRTIO_GPU_CMD_SET_SCANOUT,
        VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D,
        VIRTIO_GPU_CMD_RESOURCE_FLUSH,
    ] {
        assert!(types.contains(&want), "missing packet type {want:#x} in {types:#x?}");
    }
}

/// The scanout buffer behind the backend: a Vec and its one DMA entry.
struct MockDma {
    bytes: Rc<RefCell<Vec<u8>>>,
    entries: Vec<(u64, u32)>,
}

impl MockDma {
    fn new(width: u32, height: u32) -> Self {
        let len = width as usize * height as usize * 4;
        MockDma {
            bytes: Rc::new(RefCell::new(vec![0u8; len])),
            entries: vec![(0x6000_0000, len as u32)],
        }
    }
}

impl GpuDma for MockDma {
    fn len(&self) -> usize {
        self.bytes.borrow().len()
    }
    fn write_bytes(&self, offset: usize, bytes: &[u8]) {
        self.bytes.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.bytes.borrow()[offset..offset + out.len()]);
    }
    fn entries(&self) -> &[(u64, u32)] {
        &self.entries
    }
}

/// A common-config register file with scripted feature windows.
struct Cfg {
    regs: RefCell<Vec<u8>>,
    features: [u32; 2],
    driver: RefCell<[u32; 2]>,
}

impl Cfg {
    fn new(features: [u32; 2]) -> Self {
        Cfg { regs: RefCell::new(vec![0u8; 0x40]), features, driver: RefCell::new([0; 2]) }
    }
}

impl CommonCfg for Cfg {
    fn read8(&self, off: usize) -> u8 {
        self.regs.borrow()[off]
    }
    fn read16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.regs.borrow()[off..off + 2].try_into().expect("2"))
    }
    fn read32(&self, off: usize) -> u32 {
        if off == virtio::CFG_DEVICE_FEATURE {
            let sel = u32::from_le_bytes(
                self.regs.borrow()[virtio::CFG_DEVICE_FEATURE_SELECT..][..4].try_into().expect("4"),
            ) as usize;
            return self.features[sel];
        }
        u32::from_le_bytes(self.regs.borrow()[off..off + 4].try_into().expect("4"))
    }
    fn write8(&self, off: usize, v: u8) {
        self.regs.borrow_mut()[off] = v;
    }
    fn write16(&self, off: usize, v: u16) {
        self.regs.borrow_mut()[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn write32(&self, off: usize, v: u32) {
        match off {
            virtio::CFG_DEVICE_FEATURE_SELECT => {
                self.regs.borrow_mut()[off..off + 4].copy_from_slice(&v.to_le_bytes());
            }
            virtio::CFG_DEVICE_FEATURE => {
                let sel = u32::from_le_bytes(
                    self.regs.borrow()[virtio::CFG_DEVICE_FEATURE_SELECT..][..4]
                        .try_into()
                        .expect("4"),
                ) as usize;
                self.regs.borrow_mut()[off..off + 4]
                    .copy_from_slice(&self.features[sel].to_le_bytes());
            }
            virtio::CFG_DRIVER_FEATURE => {
                let sel = u32::from_le_bytes(
                    self.regs.borrow()[virtio::CFG_DRIVER_FEATURE_SELECT..][..4]
                        .try_into()
                        .expect("4"),
                ) as usize;
                self.driver.borrow_mut()[sel] = v;
            }
            _ => self.regs.borrow_mut()[off..off + 4].copy_from_slice(&v.to_le_bytes()),
        }
    }
}

#[test]
fn gpu_negotiation_accepts_exactly_the_venus_bits() {
    // Offered: VIRGL|EDID|BLOB|CONTEXT_INIT low, VERSION_1 high.  EDID is
    // not in the accept mask, so it is never written back.
    let cfg = Cfg::new([(1 << 0) | (1 << 1) | (1 << 3) | (1 << 4), 1]);
    let mask = virtio::negotiate_gpu(&cfg).expect("negotiation");
    assert_eq!((mask.lo, mask.hi), (GPU_ACCEPT_LO, 1));
    assert!(mask.venus());
    // A software virtio-gpu-pci offers no Venus bits: the mask is empty.
    let cfg = Cfg::new([0, 1]);
    let mask = virtio::negotiate_gpu(&cfg).expect("negotiation");
    assert_eq!((mask.lo, mask.hi), (0, 1));
    assert!(!mask.venus());
}

#[test]
fn a_2d_only_device_serves_clone_and_ctl_without_venus() {
    let sim = SimDevice::new(2);
    let queue = GpuQueue::new(
        Mem::plain("desc", 16 * QSIZE as usize),
        Mem::avail(&sim),
        Mem::used(&sim),
        vec![(Mem::request_page(0, &sim), 0x4000_0000), (Mem::request_page(1, &sim), 0x4000_1000)],
        Mem::response(&sim),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue");
    let backend = VirtioGpuBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        0,
        MockDma::new(256, 256),
        256,
        256,
    );
    let mut device = GpuDevice::new_2d(Box::new(backend));
    assert!(!device.venus());
    let root = device.attach();
    let clone = device.walk(&root, b"clone").expect("walk clone");
    let opened = device.open(&clone, OREAD).expect("clone opens in 2D");
    let ctx = devgpu::qid_ctx(opened.qid.path);
    let ctl = device.walk(&root, ctx.to_string().as_bytes()).expect("ctx dir");
    let ctl = device.walk(&ctl, b"ctl").expect("ctl");
    let mut ctl = device.open(&ctl, OREAD).expect("open ctl");
    let mut buf = [0u8; 256];
    let n = device.read(&mut ctl, &mut buf, 0).expect("read ctl") as usize;
    let text = core::str::from_utf8(&buf[..n]).expect("ctl text");
    assert!(text.contains("mode 2d"), "{text}");
    assert!(text.contains("display 256x256"), "{text}");
    // The Venus-only nodes refuse without the feature set.
    assert!(device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).is_err());
    assert!(device.submit_3d(ctx, &[0u8; 4]).is_err());
}

struct EventCfg {
    words: RefCell<[u32; 2]>,
}

impl CommonCfg for EventCfg {
    fn read8(&self, off: usize) -> u8 {
        self.read32(off & !3).to_le_bytes()[off & 3]
    }
    fn read16(&self, off: usize) -> u16 {
        let bytes = self.read32(off & !3).to_le_bytes();
        let at = off & 3;
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }
    fn read32(&self, off: usize) -> u32 {
        self.words.borrow()[off / 4]
    }
    fn write8(&self, off: usize, v: u8) {
        let mut bytes = self.read32(off & !3).to_le_bytes();
        bytes[off & 3] = v;
        self.write32(off & !3, u32::from_le_bytes(bytes));
    }
    fn write16(&self, off: usize, v: u16) {
        let mut bytes = self.read32(off & !3).to_le_bytes();
        bytes[off & 3..(off & 3) + 2].copy_from_slice(&v.to_le_bytes());
        self.write32(off & !3, u32::from_le_bytes(bytes));
    }
    fn write32(&self, off: usize, v: u32) {
        self.words.borrow_mut()[off / 4] = v;
    }
}

#[test]
fn scanout_defaults_overrides_and_display_events_are_pinned() {
    assert_eq!(devgpu::DEFAULT_SCANOUT_WIDTH, 1024);
    assert_eq!(devgpu::DEFAULT_SCANOUT_HEIGHT, 768);
    assert_eq!(devgpu::parse_scanout_size("1280x800"), Some((1280, 800)));
    assert_eq!(devgpu::parse_scanout_size("1280X800"), Some((1280, 800)));
    assert_eq!(devgpu::parse_scanout_size("1280x800x1"), None);
    assert_eq!(devgpu::parse_scanout_size("0x800"), None);
    assert_eq!(devgpu::initial_scanout_size(&[], None), (1024, 768));

    let mut modes = vec![devgpu::DisplayMode::default(); 16];
    modes[0].rect = GpuRect::new(0, 0, 1440, 900);
    assert_eq!(devgpu::initial_scanout_size(&modes, None), (1440, 900));
    assert_eq!(devgpu::initial_scanout_size(&modes, Some((1280, 800))), (1280, 800));
    modes[0].rect = GpuRect::new(0, 0, 8192, 16);
    assert_eq!(devgpu::initial_scanout_size(&modes, None), (3840, 64));

    let cfg = EventCfg { words: RefCell::new([0, 0]) };
    assert!(!virtio::display_event_pending(&cfg));
    assert!(!virtio::take_display_event(&cfg, false));
    cfg.words.borrow_mut()[0] = virtio::VIRTIO_GPU_EVENT_DISPLAY;
    assert!(virtio::display_event_pending(&cfg));
    assert!(virtio::take_display_event(&cfg, false));
    assert_eq!(cfg.read32(virtio::GPU_CFG_EVENTS_CLEAR), 1);
    assert!(virtio::take_display_event(&cfg, true));
}

#[test]
fn display_resize_retires_and_recreates_resources_repeatedly() {
    let sim = SimDevice::new(2);
    let queue = GpuQueue::new(
        Mem::plain("desc", 16 * QSIZE as usize),
        Mem::avail(&sim),
        Mem::used(&sim),
        vec![(Mem::request_page(0, &sim), 0x4000_0000), (Mem::request_page(1, &sim), 0x4000_1000)],
        Mem::response(&sim),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue");
    let mut backend = VirtioGpuBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        0,
        MockDma::new(1024, 768),
        1024,
        768,
    );
    backend.scanout_flush(&Framebuffer2D::new(1024, 768, 0)).expect("initial bind");
    sim.packets.borrow_mut().clear();

    let mut old_resource = 1;
    for (resource, width, height) in [(2, 1280, 800), (3, 1440, 900), (4, 1024, 768)] {
        let modes = backend.display_info().expect("display query");
        assert_eq!(modes.len(), 16);
        virtio::retire_scanout(&mut backend, old_resource).expect("retire");
        let dma = MockDma::new(width, height);
        virtio::bind_scanout_resource(
            &mut backend,
            resource,
            devgpu::VIRTIO_GPU_FORMAT_A8B8G8R8_UNORM,
            width,
            height,
            dma.entries(),
        )
        .expect("replacement");
        old_resource = resource;
    }

    let packets = sim.packets.borrow();
    let types: Vec<u32> = packets.iter().map(|p| decode_ctrl_hdr(p).expect("hdr").typ).collect();
    let mut expected = Vec::new();
    for _ in 0..3 {
        expected.extend_from_slice(&[
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
            VIRTIO_GPU_CMD_SET_SCANOUT,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNREF,
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D,
            VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
            VIRTIO_GPU_CMD_SET_SCANOUT,
        ]);
    }
    assert_eq!(types, expected);
    let creates: Vec<u32> = packets
        .iter()
        .filter(|packet| {
            decode_ctrl_hdr(packet).expect("hdr").typ == VIRTIO_GPU_CMD_RESOURCE_CREATE_2D
        })
        .map(|packet| devgpu::decode_resource_create_2d(packet).expect("create").resource_id)
        .collect();
    assert_eq!(creates, [2, 3, 4]);
}

fn sim_backend(sim: &SimDevice) -> VirtioGpuBackend<Mem, MockDma> {
    let queue = GpuQueue::new(
        Mem::plain("desc", 16 * QSIZE as usize),
        Mem::avail(sim),
        Mem::used(sim),
        vec![(Mem::request_page(0, sim), 0x4000_0000), (Mem::request_page(1, sim), 0x4000_1000)],
        Mem::response(sim),
        0x5000_0000,
        PAGE as u32,
        QSIZE,
    )
    .expect("queue");
    VirtioGpuBackend::new(queue, Mem::plain("notify", 64), 8, 0, MockDma::new(64, 64), 64, 64)
}

/// H26: a reply that misses the poll budget must not wedge the controlq.
/// The late used entry is drained before the next request reuses the chain.
#[test]
fn a_late_controlq_reply_is_drained_instead_of_wedging_the_queue() {
    let sim = SimDevice::new(2);
    let mut backend = sim_backend(&sim);
    let rect = GpuRect::new(0, 0, 64, 64);

    *sim.slow.borrow_mut() = true;
    let transfer = devgpu::encode_transfer_to_host_2d(0, 1, 0, rect);
    assert_eq!(
        backend.submit_control(&transfer).err(),
        Some("virtio-gpu: controlq response did not arrive")
    );
    // Still in flight: the chain belongs to the device, so nothing is posted.
    let flush = devgpu::encode_resource_flush(0, 1, rect);
    assert_eq!(
        backend.submit_control(&flush).err(),
        Some("virtio-gpu: an earlier controlq request is still in flight")
    );
    assert_eq!(*sim.late.borrow(), 1, "the chain was reposted while the device owned it");

    sim.complete_late();
    *sim.slow.borrow_mut() = false;
    for _ in 0..4 {
        backend.submit_control(&flush).expect("the controlq recovers after the late reply");
    }
    let packets = sim.packets.borrow();
    let types: Vec<u32> = packets.iter().map(|p| decode_ctrl_hdr(p).expect("hdr").typ).collect();
    assert_eq!(types[0], VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D);
    assert!(types[1..].iter().all(|&t| t == VIRTIO_GPU_CMD_RESOURCE_FLUSH), "{types:#x?}");
    assert_eq!(types.len(), 5);
}

/// A timed-out SUBMIT_3D still retires its fence when its reply is drained.
#[test]
fn a_drained_late_submit_retires_its_fence() {
    let sim = SimDevice::new(2);
    let mut backend = sim_backend(&sim);
    *sim.slow.borrow_mut() = true;
    let submit = devgpu::encode_submit_3d(7, 9, &[0u8; 4]).expect("submit");
    assert!(backend.submit_control(&submit).is_err());
    assert!(!backend.fence_completed(7, 9).expect("fence"));
    sim.complete_late();
    *sim.slow.borrow_mut() = false;
    backend.display_info().expect("the next request drains the late reply first");
    assert!(backend.fence_completed(7, 9).expect("fence"));
}

// ---------------------------------------------------------------------------
// Time-based poll deadlines.
// ---------------------------------------------------------------------------

std::thread_local! {
    static FAKE_NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static FAKE_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A clock that advances 1 ms on every read.
fn fake_clock() -> Option<u64> {
    FAKE_READS.with(|reads| reads.set(reads.get() + 1));
    FAKE_NOW.with(|now| {
        let at = now.get();
        now.set(at + 1_000);
        Some(at)
    })
}

fn fake_clock_reset() {
    FAKE_NOW.with(|now| now.set(0));
    FAKE_READS.with(|reads| reads.set(0));
}

fn fake_clock_reads() -> u64 {
    FAKE_READS.with(|reads| reads.get())
}

#[test]
fn a_timed_wait_ends_at_its_deadline_not_a_spin_count() {
    fake_clock_reset();
    let mut reaps = 0u64;
    let got: Option<()> = virtio::poll_deadline(fake_clock, 50_000, 7, || {
        reaps += 1;
        None
    });
    assert!(got.is_none());
    // The start read, then one read per 64 reaps until 50 ms have passed.
    assert_eq!(fake_clock_reads(), 51);
    assert_eq!(reaps, 50 * 64);
}

#[test]
fn a_timed_wait_returns_the_reply_that_lands_before_the_deadline() {
    fake_clock_reset();
    let mut reaps = 0u64;
    let got = virtio::poll_deadline(fake_clock, 50_000, 7, || {
        reaps += 1;
        (reaps == 1_000).then_some(reaps)
    });
    assert_eq!(got, Some(1_000));
}

#[test]
fn without_a_clock_the_wait_falls_back_to_the_spin_count() {
    fn no_clock() -> Option<u64> {
        None
    }
    let mut reaps = 0u32;
    let got: Option<()> = virtio::poll_deadline(no_clock, 1, 7, || {
        reaps += 1;
        None
    });
    assert!(got.is_none());
    assert_eq!(reaps, 7);
}

#[test]
fn a_clock_that_disappears_ends_the_wait() {
    fn vanishing() -> Option<u64> {
        let first = FAKE_READS.with(|reads| {
            reads.set(reads.get() + 1);
            reads.get() == 1
        });
        first.then_some(0)
    }
    fake_clock_reset();
    let mut reaps = 0u64;
    let got: Option<()> = virtio::poll_deadline(vanishing, u64::MAX, 7, || {
        reaps += 1;
        None
    });
    assert!(got.is_none());
    assert_eq!(reaps, 64);
}

/// The controlq gives up after `GPU_POLL_DEADLINE_US` of clock time, then
/// drains the late reply on the next call and does not stay latched.
#[test]
fn the_controlq_times_out_by_clock_and_drains_the_late_reply() {
    let sim = SimDevice::new(2);
    let mut backend = sim_backend(&sim).with_poll_clock(fake_clock);
    let rect = GpuRect::new(0, 0, 64, 64);

    fake_clock_reset();
    *sim.slow.borrow_mut() = true;
    let transfer = devgpu::encode_transfer_to_host_2d(0, 1, 0, rect);
    assert_eq!(
        backend.submit_control(&transfer).err(),
        Some("virtio-gpu: controlq response did not arrive")
    );
    assert_eq!(fake_clock_reads(), virtio::GPU_POLL_DEADLINE_US / 1_000 + 1);

    // The drain waits one more deadline, then refuses without reposting.
    fake_clock_reset();
    let flush = devgpu::encode_resource_flush(0, 1, rect);
    assert_eq!(
        backend.submit_control(&flush).err(),
        Some("virtio-gpu: an earlier controlq request is still in flight")
    );
    assert_eq!(fake_clock_reads(), virtio::GPU_POLL_DEADLINE_US / 1_000 + 1);
    assert_eq!(*sim.late.borrow(), 1, "the chain was reposted while the device owned it");

    sim.complete_late();
    *sim.slow.borrow_mut() = false;
    for _ in 0..3 {
        backend.submit_control(&flush).expect("the late reply is drained and the queue is free");
    }
    let types: Vec<u32> =
        sim.packets.borrow().iter().map(|p| decode_ctrl_hdr(p).expect("hdr").typ).collect();
    assert_eq!(
        types,
        [
            VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D,
            VIRTIO_GPU_CMD_RESOURCE_FLUSH,
            VIRTIO_GPU_CMD_RESOURCE_FLUSH,
            VIRTIO_GPU_CMD_RESOURCE_FLUSH
        ]
    );
}
