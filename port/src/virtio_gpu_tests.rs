//! VirtIO-GPU transport tests:
//! `GpuQueue`'s chain and §2.7.13/§2.7.14 barrier placement over a
//! Vec-backed `RingMem`, and `VirtioGpuBackend`'s synchronous controlq
//! round trips (negotiation, capset, display info, context/ctl, 2D
//! scanout flush, the blob readback) against a device simulator that
//! answers from the request bytes when the driver publishes the avail
//! index.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::dat::{ORDWR, OREAD, OWRITE};
use crate::devdraw::{Framebuffer2D, Rect};
use crate::devgpu::{
    self, CapsetInfo, GpuBackend, GpuDevice, GpuRect, VIRTIO_GPU_CMD_GET_CAPSET_INFO,
    VIRTIO_GPU_CMD_GET_DISPLAY_INFO, VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
    VIRTIO_GPU_CMD_RESOURCE_CREATE_2D, VIRTIO_GPU_CMD_RESOURCE_FLUSH, VIRTIO_GPU_CMD_SET_SCANOUT,
    VIRTIO_GPU_CMD_SUBMIT_3D, VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D, VIRTIO_GPU_FLAG_FENCE,
    VIRTIO_GPU_RESP_OK_DISPLAY_INFO, VIRTIO_GPU_RESP_OK_NODATA, decode_ctrl_hdr,
};
use crate::virtio::{
    self, Aperture, CommonCfg, GPU_ACCEPT_LO, GpuDma, GpuQueue, NoAperture, RingMem,
    VirtioGpuBackend,
};

/// A backend over the simulated device with no host memory aperture.
type PlainBackend = VirtioGpuBackend<Mem, MockDma, NoAperture>;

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

/// A byte buffer the simulator and a `Mem` share.
type SharedBytes = Rc<RefCell<Vec<u8>>>;
/// The device's resource table: id → (bytes, the blob's storage).
type SimBlobs = BTreeMap<u32, (u64, Vec<u8>)>;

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
    /// The host memory aperture's bytes when a test gives the device one,
    /// what its maps hold (resource id → offset, bytes) and the blobs
    /// (size and storage): what QEMU 11.1.2's map and unmap consult.  A
    /// blob's storage is its own; the aperture only shows it while mapped.
    aperture: Rc<RefCell<Option<SharedBytes>>>,
    maps: Rc<RefCell<BTreeMap<u32, (u64, u64)>>>,
    blobs: Rc<RefCell<SimBlobs>>,
    /// The `VkDeviceMemory` object ids the context's stream created and no
    /// blob exported yet: what a create with a `blob_id` other than 0
    /// looks up, and takes.
    memories: Rc<RefCell<BTreeSet<u64>>>,
    map_info: Rc<RefCell<u32>>,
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
            aperture: Rc::new(RefCell::new(None)),
            maps: Rc::new(RefCell::new(BTreeMap::new())),
            blobs: Rc::new(RefCell::new(BTreeMap::new())),
            memories: Rc::new(RefCell::new(BTreeSet::new())),
            map_info: Rc::new(RefCell::new(devgpu::VIRTIO_GPU_MAP_CACHE_CACHED)),
        }
    }

    /// The device's resource table taking a new id: id 0 and an id it
    /// already holds are refused (`ERR_INVALID_RESOURCE_ID`), as QEMU
    /// 11.1.2 refuses them.
    fn claim(&self, id: u32) -> Result<(), u32> {
        if id == 0 || self.blobs.borrow().contains_key(&id) {
            return Err(devgpu::VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        }
        Ok(())
    }

    /// An answer of one type and no data.
    fn nodata(typ: u32) -> Vec<u8> {
        let mut r = vec![0u8; 24];
        r[0..4].copy_from_slice(&typ.to_le_bytes());
        r
    }

    /// Show a blob at `offset` in the aperture: what it last held.
    fn show(&self, id: u32, offset: u64) {
        let blobs = self.blobs.borrow();
        let Some((_, content)) = blobs.get(&id) else { return };
        if let Some(mem) = self.aperture.borrow().as_ref() {
            let at = offset as usize;
            mem.borrow_mut()[at..at + content.len()].copy_from_slice(content);
        }
    }

    /// The device's unmap of a fixed mapping (`virtio-gpu-virgl.c`, this
    /// host's virglrenderer): the aperture stops showing the blob — the
    /// range reads clear at once — while the blob keeps what was written
    /// through it, and shows it again wherever it is mapped next.
    fn unmap(&self, id: u32) {
        if let Some(mem) = self.aperture.borrow().as_ref()
            && let Some((_, content)) = self.blobs.borrow_mut().get_mut(&id)
        {
            let at = self.maps.borrow().get(&id).map_or(0, |&(offset, _)| offset) as usize;
            let len = content.len();
            content.copy_from_slice(&mem.borrow()[at..at + len]);
        }
        if let Some((offset, len)) = self.maps.borrow_mut().remove(&id)
            && let Some(mem) = self.aperture.borrow().as_ref()
        {
            let at = offset as usize;
            mem.borrow_mut()[at..at + len as usize].fill(0);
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
            devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB => {
                // `struct virtio_gpu_resource_create_blob`: the resource
                // id at 24, the size at 48.  A new blob's storage is clear.
                let id = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                let flags = u32::from_le_bytes(request[32..36].try_into().expect("4"));
                let blob_id = u64::from_le_bytes(request[40..48].try_into().expect("8"));
                let size = u64::from_le_bytes(request[48..56].try_into().expect("8"));
                // virglrenderer 1.3.0's `vkr_context_create_resource`: a
                // `blob_id` of 0 with exactly USE_MAPPABLE is a blob of the
                // host's own shared memory; any other id must name a
                // VkDeviceMemory the context's stream created, which a
                // test gives this context in `memories`, and each is
                // exported once (`vkr_device_memory_export_blob`).  An id
                // that names none is refused as QEMU 11.1.2 refuses it
                // (ERR_UNSPEC: measured 2026-12-18).
                let claimed = if blob_id == 0 {
                    if flags == devgpu::VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE {
                        self.claim(id)
                    } else {
                        Err(devgpu::VIRTIO_GPU_RESP_ERR_UNSPEC)
                    }
                } else if self.memories.borrow_mut().remove(&blob_id) {
                    self.claim(id)
                } else {
                    Err(devgpu::VIRTIO_GPU_RESP_ERR_UNSPEC)
                };
                match claimed {
                    Err(error) => Self::nodata(error),
                    Ok(()) => {
                        self.blobs.borrow_mut().insert(id, (size, vec![0u8; size as usize]));
                        Self::nodata(VIRTIO_GPU_RESP_OK_NODATA)
                    }
                }
            }
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D => {
                // The 2D scanout's resource: the resource id at 24.
                let id = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                match self.claim(id) {
                    Err(error) => Self::nodata(error),
                    Ok(()) => {
                        self.blobs.borrow_mut().insert(id, (0, Vec::new()));
                        Self::nodata(VIRTIO_GPU_RESP_OK_NODATA)
                    }
                }
            }
            devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB => {
                // `virgl_cmd_resource_map_blob`: the resource must exist,
                // its range must lie in the aperture, and with this host's
                // virglrenderer a resource maps once (EBUSY → ERR_UNSPEC).
                let id = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                let offset = u64::from_le_bytes(request[32..40].try_into().expect("8"));
                let size = self.blobs.borrow().get(&id).map(|&(size, _)| size);
                let mut reply = vec![0u8; 32];
                let verdict = match size {
                    None => devgpu::VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID,
                    Some(size) => {
                        let end = offset.saturating_add(size);
                        let aperture = self
                            .aperture
                            .borrow()
                            .as_ref()
                            .map_or(0, |mem| mem.borrow().len() as u64);
                        let mut maps = self.maps.borrow_mut();
                        if end > aperture || end < offset {
                            devgpu::VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER
                        } else if maps.contains_key(&id)
                            || maps.values().any(|&(at, n)| at < end && offset < at + n)
                        {
                            devgpu::VIRTIO_GPU_RESP_ERR_UNSPEC
                        } else {
                            maps.insert(id, (offset, size));
                            drop(maps);
                            self.show(id, offset);
                            reply[24..28].copy_from_slice(&self.map_info.borrow().to_le_bytes());
                            devgpu::VIRTIO_GPU_RESP_OK_MAP_INFO
                        }
                    }
                };
                reply[0..4].copy_from_slice(&verdict.to_le_bytes());
                reply
            }
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB => {
                let id = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                if self.blobs.borrow().contains_key(&id) {
                    // A resource that is not mapped unmaps to OK, as on
                    // the device; an unknown one is refused.
                    self.unmap(id);
                    Self::nodata(VIRTIO_GPU_RESP_OK_NODATA)
                } else {
                    Self::nodata(devgpu::VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID)
                }
            }
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNREF => {
                // An unref unmaps first (`virtio_gpu_virgl_resource_unref`).
                let id = u32::from_le_bytes(request[24..28].try_into().expect("4"));
                self.unmap(id);
                self.blobs.borrow_mut().remove(&id);
                Self::nodata(VIRTIO_GPU_RESP_OK_NODATA)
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

#[derive(Clone)]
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

    /// The host memory aperture: plain memory the simulated device maps
    /// blobs into and clears when they are unmapped.
    fn aperture(sim: &SimDevice, size: usize) -> Mem {
        let mem = Mem::plain("aperture", size);
        *sim.aperture.borrow_mut() = Some(Rc::clone(&mem.buf));
        mem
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
    let backend: PlainBackend = VirtioGpuBackend::new(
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

    // A Venus submission retires its fence at the synchronous response —
    // and it is fenced on its context, so that the device's answer is the
    // host's having executed the stream, not its having taken it.
    let fence = device.submit_3d(ctx, &[0u8; 4]).expect("SUBMIT_3D");
    assert_eq!(fence, 1);
    assert_eq!(device.completed_fence(ctx), Some(1));
    assert!(device.backend_mut().fence_completed(ctx, fence).expect("fence"));
    {
        let packets = sim.packets.borrow();
        let submit = packets
            .iter()
            .rfind(|p| decode_ctrl_hdr(p).is_ok_and(|h| h.typ == VIRTIO_GPU_CMD_SUBMIT_3D))
            .expect("the SUBMIT_3D was sent");
        let hdr = decode_ctrl_hdr(submit).expect("hdr");
        assert_eq!(hdr.flags, VIRTIO_GPU_FLAG_FENCE | devgpu::VIRTIO_GPU_FLAG_INFO_RING_IDX);
        assert_eq!((hdr.ctx_id, hdr.fence_id, hdr.padding), (ctx, 1, 0), "ring 0");
    }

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

/// The arch's reach into the aperture: plain memory here.
impl Aperture for Mem {
    fn store(&self, offset: usize, bytes: &[u8]) {
        self.poke(offset, bytes);
    }

    fn load(&self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.buf.borrow()[offset..offset + out.len()]);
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
    let backend: PlainBackend = VirtioGpuBackend::new(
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
    let mut backend: PlainBackend = VirtioGpuBackend::new(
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

fn sim_backend(sim: &SimDevice) -> PlainBackend {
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

/// The fence node answers each of its requests — `emit`, `wait <n>` — with
/// its next read, through one open file; a read with no request before it
/// is at the end.
#[test]
fn the_fence_node_answers_each_request_with_its_next_read() {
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
    let backend: PlainBackend = VirtioGpuBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        GPU_ACCEPT_LO as u64,
        MockDma::new(256, 256),
        256,
        256,
    );
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let root = device.attach();
    let clone = device.walk(&root, b"clone").expect("walk clone");
    let opened = device.open(&clone, OREAD).expect("open clone");
    let ctx = devgpu::qid_ctx(opened.qid.path);
    device.submit_3d(ctx, &[0u8; 4]).expect("SUBMIT_3D");
    let dir = device.walk(&root, ctx.to_string().as_bytes()).expect("ctx dir");
    let node = device.walk(&dir, b"fence").expect("walk fence");
    let mut fence = device.open(&node, ORDWR).expect("open fence");
    let mut buf = [0u8; 64];
    // Reads through the open file's own offset, as the kernel passes it.

    let n = device.read(&mut fence, &mut buf, u64::MAX).expect("a fresh file answers") as usize;
    assert_eq!(core::str::from_utf8(&buf[..n]).expect("text"), "1 1\n");
    assert_eq!(device.read(&mut fence, &mut buf, u64::MAX).expect("then the end"), 0);

    // `emit` with nothing pending: fence 2 is named and never sent.
    assert_eq!(device.write(&mut fence, b"emit\n", 0).expect("emit"), 5);
    let n = device.read(&mut fence, &mut buf, u64::MAX).expect("the answer to emit") as usize;
    assert_eq!(core::str::from_utf8(&buf[..n]).expect("text"), "1 2\n");
    assert_eq!(device.read(&mut fence, &mut buf, u64::MAX).expect("then the end"), 0);

    assert_eq!(device.write(&mut fence, b"wait 1\n", 0).expect("wait"), 7);
    let n = device.read(&mut fence, &mut buf, u64::MAX).expect("the answer to wait") as usize;
    assert_eq!(core::str::from_utf8(&buf[..n]).expect("text"), "1 2\n");
    assert_eq!(device.read(&mut fence, &mut buf, u64::MAX).expect("then the end"), 0);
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

// ---------------------------------------------------------------------------
// The host memory aperture: RESOURCE_MAP_BLOB / RESOURCE_UNMAP_BLOB
// ---------------------------------------------------------------------------

/// A backend over the simulated device whose arch named a host memory
/// aperture (the `Mem` from [`Mem::aperture`]).
type ApertureBackend = VirtioGpuBackend<Mem, MockDma, Mem>;

/// The 1 MiB aperture every test below gives the device.
const APERTURE: usize = 1 << 20;
/// The `map_info` the simulated device answers a staging blob's map with:
/// `VIRTIO_GPU_MAP_CACHE_CACHED`, as the live device does (2026-12-18).
const MAP_INFO: u32 = devgpu::VIRTIO_GPU_MAP_CACHE_CACHED;

fn aperture_backend(sim: &SimDevice, aperture: &Mem) -> ApertureBackend {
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
    let mut backend = ApertureBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        GPU_ACCEPT_LO as u64,
        MockDma::new(64, 64),
        64,
        64,
    );
    backend.set_hostmem(aperture.clone(), APERTURE as u64);
    backend
}

fn packet_types(sim: &SimDevice) -> Vec<u32> {
    sim.packets.borrow().iter().map(|p| decode_ctrl_hdr(p).expect("hdr").typ).collect()
}

/// Open a context through the tree, as the boot check does.
fn open_context<B: GpuBackend>(device: &mut GpuDevice<B>) -> u32 {
    let root = device.attach();
    let clone = device.walk(&root, b"clone").expect("walk clone");
    let opened = device.open(&clone, OREAD).expect("open clone");
    devgpu::qid_ctx(opened.qid.path)
}

#[test]
fn map_and_unmap_blob_are_qemus_wire_shapes() {
    // `struct virtio_gpu_resource_map_blob`: the header, the resource id,
    // a padding word, the offset — 40 bytes (`virtio_gpu.h`, 11.1.2).
    let map = devgpu::encode_resource_map_blob(0x1122_3344, 0x1_0000_0002);
    assert_eq!(map.len(), 40);
    let mut want = devgpu::ctrl_hdr(devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB, 0, 0, 0).to_vec();
    want.extend_from_slice(&[0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(map, want);
    assert_eq!(devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB, 0x0208);

    // `struct virtio_gpu_resp_map_info`: the header, `map_info`, padding;
    // its type is RESP_OK_MAP_INFO (0x1106), which the control path takes
    // for an answer.
    assert_eq!(devgpu::VIRTIO_GPU_RESP_OK_MAP_INFO, 0x1106);
    let mut reply = vec![0u8; 32];
    reply[0..4].copy_from_slice(&0x1106u32.to_le_bytes());
    reply[24..28].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(devgpu::decode_map_info_resp(&reply), Ok(3));
    assert_eq!(devgpu::decode_map_info_resp(&reply), Ok(devgpu::VIRTIO_GPU_MAP_CACHE_WC));
    assert_eq!(devgpu::response_error(0x1106), Ok(()));
    assert!(devgpu::decode_map_info_resp(&reply[..31]).is_err(), "a short reply");
    reply[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_NODATA.to_le_bytes());
    assert!(devgpu::decode_map_info_resp(&reply).is_err(), "a nodata answer is no map info");
    reply[0..4].copy_from_slice(&devgpu::VIRTIO_GPU_RESP_ERR_UNSPEC.to_le_bytes());
    assert!(devgpu::response_error(devgpu::VIRTIO_GPU_RESP_ERR_UNSPEC).is_err());

    // `struct virtio_gpu_resource_unmap_blob`: the header, the resource
    // id, a padding word — 32 bytes.
    let unmap = devgpu::encode_resource_unmap_blob(0x1122_3344);
    assert_eq!(unmap.len(), 32);
    let mut want = devgpu::ctrl_hdr(devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB, 0, 0, 0).to_vec();
    want.extend_from_slice(&[0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0]);
    assert_eq!(unmap, want);
    assert_eq!(devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB, 0x0209);
}

#[test]
fn a_host_mappable_blob_goes_through_the_aperture() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    assert_eq!(device.hostmem_size(), Some(APERTURE as u64));
    let ctx = open_context(&mut device);
    sim.packets.borrow_mut().clear();

    // The alloc maps: CREATE_BLOB, ATTACH, then MAP_BLOB at offset 0.
    let blob = device
        .alloc_blob(ctx, 8192, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a mapped blob");
    assert_eq!(blob.map, Some(devgpu::BlobMap { offset: 0, len: 8192, cache: MAP_INFO }));
    let types = packet_types(&sim);
    assert_eq!(
        types,
        [
            devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB,
        ]
    );
    let map = sim.packets.borrow()[2].clone();
    assert_eq!(&map[24..28], &blob.gpu_res_id.to_le_bytes());
    assert_eq!(&map[32..40], &0u64.to_le_bytes());

    // A store lands in the aperture's memory and loads read it back —
    // memory only, no packet.
    let bytes: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(7) % 251) as u8).collect();
    device.blob_store(ctx, blob.gpu_res_id, 4096, &bytes).expect("store");
    let mut seen = vec![0u8; 4096];
    device.blob_load(ctx, blob.gpu_res_id, 4096, &mut seen).expect("load");
    assert_eq!(seen, bytes);
    assert_eq!(&aperture.buf.borrow()[4096..4112], &bytes[..16]);
    assert_eq!(packet_types(&sim).len(), 3);

    // Bounds: the last byte is inside, one past it is not.
    device.blob_store(ctx, blob.gpu_res_id, 8191, &[0x5a]).expect("the last byte");
    assert_eq!(aperture.buf.borrow()[8191], 0x5a);
    assert_eq!(
        device.blob_store(ctx, blob.gpu_res_id, 8192, &[0]).err(),
        Some("devgpu: the store is outside the blob")
    );
    assert!(device.blob_load(ctx, blob.gpu_res_id, u64::MAX, &mut seen).is_err());

    // A mapped blob is not mapped twice.
    assert_eq!(device.map_blob(ctx, blob.gpu_res_id).err(), Some("devgpu: the blob is mapped"));
    // The other kind of blob — a shareable render target — needs a
    // `blob_id` naming a VkDeviceMemory the Venus stream created, and the
    // kernel's own hint names none: the device refuses it at the create,
    // and the kernel keeps nothing (the live device's answer, 2026-12-18).
    let packets = sim.packets.borrow().len();
    assert_eq!(
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::DeviceRenderTarget, None).err(),
        Some("devgpu: device reported an unspecified error")
    );
    assert_eq!(&packet_types(&sim)[packets..], [devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB]);

    // A second mappable blob takes the next range.
    let second = device
        .alloc_blob(ctx, 8192, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a second blob");
    assert_eq!(second.map, Some(devgpu::BlobMap { offset: 8192, len: 8192, cache: MAP_INFO }));

    // Unmap: UNMAP_BLOB on the wire; the device clears the range; the
    // blob stays owned and no longer answers a load.
    device.unmap_blob(ctx, blob.gpu_res_id).expect("unmap");
    assert_eq!(packet_types(&sim).pop(), Some(devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB));
    assert!(aperture.buf.borrow()[..8192].iter().all(|&b| b == 0), "the range reads clear");
    assert_eq!(
        device.blob_load(ctx, blob.gpu_res_id, 0, &mut seen).err(),
        Some("devgpu: the blob is not mapped")
    );
    // The other blob kept its bytes.
    device.blob_store(ctx, second.gpu_res_id, 0, &[0x33; 16]).expect("store into the second");
    assert_eq!(device.owned_resources(ctx), Some(vec![blob.gpu_res_id, second.gpu_res_id]));

    // Mapped again: the lowest free range, which is the one it left.
    assert_eq!(
        device.map_blob(ctx, blob.gpu_res_id),
        Ok(devgpu::BlobMap { offset: 0, len: 8192, cache: MAP_INFO })
    );

    // Free: UNMAP_BLOB precedes DETACH and UNREF; the range is free again.
    let packets = sim.packets.borrow().len();
    device.free_blob(ctx, blob.gpu_res_id).expect("free");
    let types = &packet_types(&sim)[packets..];
    assert_eq!(
        types,
        [
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNREF,
        ]
    );
    let again = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a third blob");
    assert_eq!(again.map.unwrap().offset, 0);

    // The selftest, through the same wire; it frees what it made.
    let before = packet_types(&sim).len();
    let seen = device.blob_map_selftest(ctx).expect("the selftest");
    assert_eq!(seen.blob_bytes, 65536);
    assert_eq!(seen.cache, MAP_INFO);
    // The two live blobs hold 0..4096 and 8192..16384: the selftest's
    // first blob takes 16384, the second 81920, the third the first one's
    // range, and the first one, mapped again, the range after the second.
    assert_eq!((seen.from, seen.to), (16384, 147456));
    let types = &packet_types(&sim)[before..];
    // Three blobs mapped and the first mapped again.
    assert_eq!(types.iter().filter(|&&t| t == devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB).count(), 4);
    // The first blob's explicit unmap, then the three frees.
    assert_eq!(
        types.iter().filter(|&&t| t == devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB).count(),
        4
    );
    assert_eq!(device.owned_resources(ctx), Some(vec![second.gpu_res_id, again.gpu_res_id]));
    let maps = sim.maps.borrow();
    assert_eq!(maps.len(), 2, "the device maps the two blobs left");
    assert_eq!(maps[&second.gpu_res_id], (8192, 8192));
    assert_eq!(maps[&again.gpu_res_id], (0, 4096));
}

#[test]
fn a_host_visible_memory_is_exported_and_the_blob_node_loads_its_bytes() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    sim.packets.borrow_mut().clear();
    // What `vkAllocateMemory`'s two replies named: the stream's memories.
    sim.memories.borrow_mut().extend([7u64, 9u64]);

    // An exported memory is named by its object id: the kernel has no slot
    // to pick for it, and nothing reaches the device.
    for slot in [None, Some(0)] {
        assert_eq!(
            device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostVisibleMemory, slot).err(),
            Some("devgpu: an exported memory is named by its object id")
        );
    }
    assert!(packet_types(&sim).is_empty());
    // An id that names no memory of the stream's: the device refuses the
    // create, and the kernel keeps nothing.
    assert_eq!(
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostVisibleMemory, Some(8)).err(),
        Some("devgpu: device reported an unspecified error")
    );
    assert_eq!(packet_types(&sim), [devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB]);
    assert_eq!(device.owned_resources(ctx), Some(vec![]));

    // The export: a staging blob's three commands, the create asking for a
    // mappable blob whose id is the memory's object id, mapped at the
    // lowest range of the aperture.
    sim.packets.borrow_mut().clear();
    let blob = device
        .alloc_blob(ctx, 8192, devgpu::BlobUsage::HostVisibleMemory, Some(7))
        .expect("an exported memory");
    assert_eq!(blob.slot_id, 7);
    assert_eq!(blob.map, Some(devgpu::BlobMap { offset: 0, len: 8192, cache: MAP_INFO }));
    assert_eq!(
        packet_types(&sim),
        [
            devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB,
        ]
    );
    let create = sim.packets.borrow()[0].clone();
    assert_eq!(&create[32..36], &devgpu::VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE.to_le_bytes());
    assert_eq!(&create[40..48], &7u64.to_le_bytes());
    // The migration descriptor says the same of it.
    let tracked = device.mig_tracker(ctx).expect("the context").resources[&blob.gpu_res_id].clone();
    assert!(tracked.is_blob && tracked.is_host_visible);
    assert_eq!(tracked.blob_id, 7);
    // A memory is exported once.
    assert_eq!(
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostVisibleMemory, Some(7)).err(),
        Some("devgpu: device reported an unspecified error")
    );
    assert_eq!(*sim.memories.borrow(), BTreeSet::from([9u64]), "the device took 7 at the export");

    // A staging blob beside it, and a render target the stream's other
    // memory names: shareable, so the aperture holds no range for it.
    let staging = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("staging");
    assert_eq!(staging.map.unwrap().offset, 8192);
    let target = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::DeviceRenderTarget, Some(9))
        .expect("a render target");
    assert_eq!(target.map, None);

    // The blob node: the stream's bytes, in the memory's range of the
    // aperture, come back through `load` as they are.
    let root = device.attach();
    let dir = device.walk(&root, ctx.to_string().as_bytes()).expect("ctx dir");
    let node = device.walk(&dir, b"blob").expect("blob");
    let mut node = device.open(&node, ORDWR).expect("open blob");
    for (text, why) in [
        ("load\n", "devgpu: load takes a resource id"),
        ("load 1\n", "devgpu: load takes an offset"),
        ("load 1 0\n", "devgpu: load takes a length"),
        ("load 1 0 16 now\n", "devgpu: trailing blob load argument"),
        ("load 1 0 0\n", "devgpu: load takes a length from 1 to 65536 bytes"),
        ("load 1 0 65537\n", "devgpu: load takes a length from 1 to 65536 bytes"),
    ] {
        assert_eq!(device.write(&mut node, text.as_bytes(), 0).err(), Some(why), "{text:?}");
    }
    let mut buf = [0u8; 64];
    assert_eq!(
        device.read(&mut node, &mut buf, u64::MAX).err(),
        Some("devgpu: no blob reply pending")
    );

    // Only a blob the context owns and has mapped answers.
    let text = format!("load {} 0 16\n", target.gpu_res_id);
    assert_eq!(
        device.write(&mut node, text.as_bytes(), 0).err(),
        Some("devgpu: the blob is not mapped")
    );
    let text = format!("load {} 8192 1\n", blob.gpu_res_id);
    assert_eq!(
        device.write(&mut node, text.as_bytes(), 0).err(),
        Some("devgpu: the store is outside the blob")
    );
    let text = format!("load {} 0 16\n", staging.gpu_res_id + 1000);
    assert_eq!(
        device.write(&mut node, text.as_bytes(), 0).err(),
        Some("devgpu: resource is not owned by this context")
    );
    assert_eq!(
        device.read(&mut node, &mut buf, u64::MAX).err(),
        Some("devgpu: no blob reply pending")
    );

    // The stream's bytes in its memory, and in the staging blob's last row.
    let bytes: Vec<u8> = (0..1024u32).map(|i| (i.wrapping_mul(13) % 251) as u8).collect();
    const AT: usize = 100;
    aperture.buf.borrow_mut()[AT..AT + bytes.len()].copy_from_slice(&bytes);
    let tail = 8192 + 4096 - 16;
    aperture.buf.borrow_mut()[tail..tail + 16].copy_from_slice(&bytes[..16]);

    // A load, then its reply: whole, and then gone.
    let text = format!("load {} {AT} 16\n", blob.gpu_res_id);
    device.write(&mut node, text.as_bytes(), 0).expect("load");
    let n = device.read(&mut node, &mut buf, u64::MAX).expect("the reply") as usize;
    assert_eq!(&buf[..n], &bytes[..16]);
    assert_eq!(
        device.read(&mut node, &mut buf, u64::MAX).err(),
        Some("devgpu: no blob reply pending")
    );
    // A staging blob's bytes the same way, and a short read leaving the
    // rest of a reply where it stopped.
    let text = format!("load {} 4080 16\n", staging.gpu_res_id);
    device.write(&mut node, text.as_bytes(), 0).expect("load");
    let mut whole = vec![0u8; devgpu::MAX_BLOB_LOAD];
    let n = device.read(&mut node, &mut whole[..7], u64::MAX).expect("the first part") as usize;
    assert_eq!(&whole[..n], &bytes[..7]);
    let n = device.read(&mut node, &mut whole, u64::MAX).expect("the rest") as usize;
    assert_eq!(&whole[..n], &bytes[7..16]);
    // Two loads queue two replies, in their order.
    for at in [16usize, 32] {
        let text = format!("load {} {} 16\n", blob.gpu_res_id, AT + at);
        device.write(&mut node, text.as_bytes(), 0).expect("load");
    }
    let mut got = Vec::new();
    while let Ok(n) = device.read(&mut node, &mut buf, u64::MAX) {
        got.extend_from_slice(&buf[..n as usize]);
    }
    assert_eq!(got, bytes[16..48].to_vec());
    // The largest load is one reply, of the size asked.
    let big = device
        .alloc_blob(ctx, 65536, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a big staging blob");
    let text = format!("load {} 0 {}\n", big.gpu_res_id, devgpu::MAX_BLOB_LOAD);
    device.write(&mut node, text.as_bytes(), 0).expect("load");
    let n = device.read(&mut node, &mut whole, u64::MAX).expect("the reply") as usize;
    assert_eq!(n, devgpu::MAX_BLOB_LOAD);
    assert!(whole.iter().all(|&byte| byte == 0));

    // The alloc verb's word for it, through the node: the reply names the
    // slot the caller gave.
    assert_eq!(
        device.write(&mut node, b"alloc 0 4096 export\n", 0).err(),
        Some("devgpu: an exported memory is named by its object id")
    );
    assert_eq!(
        device.write(&mut node, b"alloc 7 4096 memory\n", 0).err(),
        Some("devgpu: unknown blob usage")
    );

    // Freed: the range leaves the aperture, and the blob no longer answers.
    device.free_blob(ctx, blob.gpu_res_id).expect("free");
    let text = format!("load {} {AT} 16\n", blob.gpu_res_id);
    assert_eq!(
        device.write(&mut node, text.as_bytes(), 0).err(),
        Some("devgpu: resource is not owned by this context")
    );
    let again = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a staging blob");
    assert_eq!(again.map.unwrap().offset, 0, "the exported memory's range is free");
}

#[test]
fn a_blob_the_aperture_cannot_hold_is_refused_without_leaking() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    sim.packets.borrow_mut().clear();

    // Larger than the whole aperture: refused before any packet.
    assert!(
        device
            .alloc_blob(ctx, APERTURE as u64 + 4096, devgpu::BlobUsage::HostMappableStaging, None)
            .is_err()
    );
    assert!(packet_types(&sim).is_empty());

    // Two blobs fill it exactly; a third does not fit and is rolled back
    // (DETACH, UNREF) leaving the first two mapped.
    let half = APERTURE as u64 / 2;
    let a = device.alloc_blob(ctx, half, devgpu::BlobUsage::HostMappableStaging, None).unwrap();
    let b = device.alloc_blob(ctx, half, devgpu::BlobUsage::HostMappableStaging, None).unwrap();
    assert_eq!((a.map.unwrap().offset, b.map.unwrap().offset), (0, half));
    assert_eq!(sim.maps.borrow().len(), 2);
    let packets = sim.packets.borrow().len();
    let full = device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None);
    assert_eq!(full.err(), Some("devgpu: the host memory aperture is full or absent"));
    assert!(
        packet_types(&sim)[packets..].is_empty(),
        "nothing was sent for a blob that cannot fit"
    );
    assert_eq!(device.owned_resources(ctx), Some(vec![a.gpu_res_id, b.gpu_res_id]));

    // Freeing the first makes room: a blob takes its range's start and
    // the next one the gap that is left.
    device.free_blob(ctx, a.gpu_res_id).unwrap();
    let c = device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).unwrap();
    assert_eq!(c.map.unwrap().offset, 0);
    let d = device
        .alloc_blob(ctx, 8192, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("the gap the free left");
    assert_eq!(d.map.unwrap().offset, 4096);
}

#[test]
fn a_refused_map_rolls_the_blob_back_and_keeps_no_range() {
    let sim = SimDevice::new(2);
    // The arch names 1 MiB; the device's own aperture is one page short of
    // two blobs: the second map is refused as an invalid offset.
    let aperture = Mem::aperture(&sim, 64 * 1024 + 4096);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    sim.packets.borrow_mut().clear();

    let a = device
        .alloc_blob(ctx, 64 * 1024, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("the first blob maps");
    assert_eq!(a.map.unwrap().offset, 0);
    let packets = sim.packets.borrow().len();
    let refused = device.alloc_blob(ctx, 64 * 1024, devgpu::BlobUsage::HostMappableStaging, None);
    assert!(refused.is_err());
    let types = &packet_types(&sim)[packets..];
    assert_eq!(
        types,
        [
            devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNREF,
        ]
    );
    assert_eq!(device.owned_resources(ctx), Some(vec![a.gpu_res_id]));
    // The refused range is not kept: a blob that fits after it maps there.
    let small = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("a blob inside the device's aperture");
    assert_eq!(small.map.unwrap().offset, 65536);
}

#[test]
fn a_device_without_an_aperture_refuses_a_host_mappable_blob() {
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
    let backend = VirtioGpuBackend::<_, _, Mem>::new(
        queue,
        Mem::plain("notify", 64),
        8,
        GPU_ACCEPT_LO as u64,
        MockDma::new(64, 64),
        64,
        64,
    );
    // The arch named no aperture: the backend reports none, whatever memory
    // it was given.
    assert_eq!(backend.hostmem_size(), None);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    assert_eq!(device.hostmem_size(), None);
    assert_eq!(
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).err(),
        Some("devgpu: the host memory aperture is full or absent")
    );
    assert_eq!(
        device.blob_map_selftest(ctx).err(),
        Some("devgpu: the device has no host memory aperture")
    );
    // The refusal is the kernel's own: nothing reached the device for it.
    assert_eq!(
        packet_types(&sim)
            .iter()
            .filter(|&&t| t == devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB)
            .count(),
        0
    );
}

#[test]
fn the_scanout_and_the_blobs_never_ask_for_one_resource_id() {
    // One device, one resource table: QEMU 11.1.2 answers a second
    // resource with an id it already holds `ERR_INVALID_RESOURCE_ID`, and
    // on 2026-12-18 the first blob did — it was numbered 1, the 2D
    // scanout's.  The scanouts keep the odd ids (the portable backend's
    // is 1, aarch64's steps by two); the device core's are even, from 2.
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let fb = Framebuffer2D::new(64, 64, 0);
    device.backend_mut().scanout_flush(&fb).expect("scanout flush");
    assert_eq!(device.backend().scanout_resource(), Some(1));
    let ctx = open_context(&mut device);

    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(
            device
                .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
                .expect("a blob the device takes")
                .gpu_res_id,
        );
    }
    assert_eq!(ids, [2, 4, 6]);
    assert!(ids.iter().all(|id| id % 2 == 0), "the core's ids are even");
    assert_eq!(
        packet_types(&sim)
            .iter()
            .filter(|&&t| t == devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB)
            .count(),
        3
    );
}

// ---------------------------------------------------------------------------
// The readback: a mapped blob's rectangle drawn into the 2D scanout
// ---------------------------------------------------------------------------

/// An aperture backend over a `width`x`height` scanout whose backing `dma`
/// is the caller's to keep a handle on.
fn readback_backend(
    sim: &SimDevice,
    aperture: &Mem,
    dma: MockDma,
    width: u32,
    height: u32,
) -> ApertureBackend {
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
    let mut backend = ApertureBackend::new(
        queue,
        Mem::plain("notify", 64),
        8,
        GPU_ACCEPT_LO as u64,
        dma,
        width,
        height,
    );
    backend.set_hostmem(aperture.clone(), APERTURE as u64);
    backend
}

/// A 16-pixel-wide image, 64 bytes to a row: the pixel at (x, y) is
/// `y << 8 | x`.
fn readback_image(rows: usize) -> Vec<u8> {
    let mut image = vec![0u8; 64 * rows];
    for y in 0..rows as u32 {
        for x in 0..16u32 {
            let at = (y * 64 + x * 4) as usize;
            image[at..at + 4].copy_from_slice(&((y << 8) | x).to_le_bytes());
        }
    }
    image
}

/// One pixel of a 256x256 scanout's backing.
fn scanout_pixel(backing: &SharedBytes, x: usize, y: usize) -> [u8; 4] {
    let bytes = backing.borrow();
    let at = y * 1024 + x * 4;
    bytes[at..at + 4].try_into().expect("a pixel")
}

/// D05b's readback through the real backend: `ctl: blit` lays the blob's
/// rows into the scanout's backing, then transfers exactly that rectangle.
#[test]
fn a_readback_lays_blob_rows_in_the_scanout_and_shows_the_rectangle() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    assert!(device.backend().supports_host_blit(), "an aperture and a scanout");
    let ctx = open_context(&mut device);
    let blob =
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).expect("blob");
    let image = readback_image(64);
    device.blob_store(ctx, blob.gpu_res_id, 0, &image).expect("store");
    let root = device.attach();
    let dir = device.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx");
    let ctl = device.walk(&dir, b"ctl").expect("walk ctl");
    let mut ctl = device.open(&ctl, ORDWR).expect("open ctl");
    sim.packets.borrow_mut().clear();

    // `blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y> <stride>`: rows
    // 3..8 and columns 2..10 of the image land at (10, 20).
    let text = format!("blit {} 2 3 8 5 10 20 64\n", blob.gpu_res_id);
    device.write(&mut ctl, text.as_bytes(), 0).expect("readback");

    for y in 0..5u32 {
        for x in 0..8u32 {
            let from = ((3 + y) * 64 + (2 + x) * 4) as usize;
            assert_eq!(
                scanout_pixel(&backing, 10 + x as usize, 20 + y as usize)[..],
                image[from..from + 4],
                "at +{x}+{y}"
            );
        }
    }
    // Nothing beside it.
    assert_eq!(scanout_pixel(&backing, 9, 20), [0; 4]);
    assert_eq!(scanout_pixel(&backing, 18, 20), [0; 4]);
    assert_eq!(scanout_pixel(&backing, 10, 19), [0; 4]);
    assert_eq!(scanout_pixel(&backing, 10, 25), [0; 4]);

    // The wire: the scanout bound on the way (CREATE_2D, ATTACH_BACKING,
    // SET_SCANOUT), then a transfer that starts at the rectangle's first
    // byte and the flush of the same rectangle.
    assert_eq!(
        packet_types(&sim),
        [
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D,
            VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
            VIRTIO_GPU_CMD_SET_SCANOUT,
            VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D,
            VIRTIO_GPU_CMD_RESOURCE_FLUSH,
        ]
    );
    let (_, offset, resource, rect) =
        devgpu::decode_transfer_to_host_2d(&sim.packets.borrow()[3]).expect("the transfer");
    assert_eq!((offset, resource, rect), (20 * 1024 + 10 * 4, 1, GpuRect::new(10, 20, 8, 5)));
}

/// No row is read while the device still owes the answer to a submission:
/// the bytes could be a copy it has not taken yet.
#[test]
fn a_readback_waits_for_a_submission_the_device_has_not_answered() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256).with_poll_clock(fake_clock);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    let blob =
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).expect("blob");
    device.blob_store(ctx, blob.gpu_res_id, 0, &readback_image(64)).expect("store");
    let rect = GpuRect::new(0, 0, 8, 4);

    // A submission the device does not answer in time.
    fake_clock_reset();
    *sim.slow.borrow_mut() = true;
    assert_eq!(
        device.submit_3d(ctx, &[0u8; 4]).err(),
        Some("virtio-gpu: controlq response did not arrive")
    );

    fake_clock_reset();
    assert_eq!(
        devgpu::readback(device.backend_mut(), blob.gpu_res_id, rect, 64, 0, 0, 4096).err(),
        Some("virtio-gpu: an earlier controlq request is still in flight")
    );
    assert!(backing.borrow().iter().all(|&byte| byte == 0), "no row was laid in");
    assert!(!packet_types(&sim).contains(&VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D), "nothing was shown");

    // The device answers: the same readback goes through.
    sim.complete_late();
    *sim.slow.borrow_mut() = false;
    assert_eq!(
        devgpu::readback(device.backend_mut(), blob.gpu_res_id, rect, 64, 0, 0, 4096)
            .expect("readback"),
        Some(rect)
    );
    let first: [u8; 4] = backing.borrow()[..4].try_into().expect("a pixel");
    assert_eq!(first, [0; 4], "the image's (0, 0)");
    assert_eq!(scanout_pixel(&backing, 7, 3), ((3u32 << 8) | 7).to_le_bytes());
}

#[test]
fn the_scanout_refuses_what_lies_outside_its_frame() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let mut backend = readback_backend(&sim, &aperture, MockDma::new(64, 64), 64, 64);
    let row = [0u8; 16 * 4];
    let outside = Some("devgpu: the row is outside the scanout");
    assert!(backend.scanout_store(48, 0, &row).is_ok(), "a row ending at the edge");
    assert_eq!(backend.scanout_store(49, 0, &row).err(), outside, "past its row");
    assert_eq!(backend.scanout_store(0, 64, &row).err(), outside, "past the last row");
    assert_eq!(
        backend.scanout_show(GpuRect::new(0, 0, 64, 65)).err(),
        Some("devgpu: the rectangle is outside the scanout")
    );
    assert_eq!(
        backend.scanout_show(GpuRect::new(60, 0, 5, 1)).err(),
        Some("devgpu: the rectangle is outside the scanout")
    );
    assert!(packet_types(&sim).iter().all(|&t| t != VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D));
    backend.scanout_show(GpuRect::new(0, 0, 64, 64)).expect("the whole scanout");
    assert!(packet_types(&sim).contains(&VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D));
}

#[test]
fn scanout_offsets_pin_the_layout_and_its_bounds() {
    // A 4-pixel-wide scanout in a 48-byte backing (three rows of 16 bytes).
    let outside = Some("devgpu: the row is outside the scanout");
    assert_eq!(devgpu::scanout_row_offset(4, 48, 1, 2, 8), Ok(36));
    assert_eq!(devgpu::scanout_row_offset(4, 48, 3, 2, 4), Ok(44), "the last pixel");
    assert_eq!(devgpu::scanout_row_offset(4, 48, 3, 2, 5).err(), outside, "past its row");
    assert_eq!(devgpu::scanout_row_offset(4, 48, 0, 3, 4).err(), outside, "past the backing");
    assert_eq!(devgpu::scanout_row_offset(4, 48, u32::MAX, 0, 4).err(), outside);
    assert_eq!(devgpu::scanout_row_offset(4, 48, 0, u32::MAX, 0).err(), outside);
    assert_eq!(devgpu::scanout_rect_offset(4, 3, 48, GpuRect::new(1, 1, 3, 2)), Ok(20));
    assert_eq!(
        devgpu::scanout_rect_offset(4, 3, 48, GpuRect::new(2, 0, 3, 1)).err(),
        Some("devgpu: the rectangle is outside the scanout")
    );
    assert_eq!(
        devgpu::scanout_rect_offset(4, 3, 48, GpuRect::new(0, 0, 0, 1)).err(),
        Some("devgpu: empty scanout rectangle")
    );
}

#[test]
fn the_readback_selftest_runs_through_the_real_backend() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    let seen = device.readback_selftest(ctx).expect("the selftest");
    assert_eq!(seen.image, (128, 128));
    assert_eq!(
        seen.draws.iter().map(|draw| draw.dst).collect::<Vec<_>>(),
        [(16, 16), (80, 80), (144, 144)]
    );
    assert_eq!(device.owned_resources(ctx), Some(Vec::new()), "the blob is freed");

    // Three transfers, each from its rectangle's first byte.
    let transfers: Vec<(u64, GpuRect)> = sim
        .packets
        .borrow()
        .iter()
        .filter(|p| decode_ctrl_hdr(p).expect("hdr").typ == VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D)
        .map(|p| {
            let (_, offset, _, rect) = devgpu::decode_transfer_to_host_2d(p).expect("transfer");
            (offset, rect)
        })
        .collect();
    assert_eq!(
        transfers,
        [
            (16 * 1024 + 16 * 4, GpuRect::new(16, 16, 64, 64)),
            (80 * 1024 + 80 * 4, GpuRect::new(80, 80, 64, 64)),
            (144 * 1024 + 144 * 4, GpuRect::new(144, 144, 32, 16)),
        ]
    );
    assert_eq!(scanout_pixel(&backing, 16, 16), 0xFF00_00FFu32.to_le_bytes());
    assert_eq!(scanout_pixel(&backing, 16 + 9, 16), (0xFF00_00FFu32 | (9 << 16)).to_le_bytes());
    assert_eq!(
        scanout_pixel(&backing, 80 + 10, 80 + 3),
        (0xFFF0_00FFu32 | (3 << 16)).to_le_bytes()
    );
    assert_eq!(scanout_pixel(&backing, 175, 159), (0xFFF0_00FFu32 | (0xF << 16)).to_le_bytes());
    assert_eq!(scanout_pixel(&backing, 80, 79), [0; 4], "clear where nothing was drawn");
}

/// Given a rows buffer, the readback hands the caller the whole rectangle
/// as the scanout's own bytes — the part the scanout's edge took away too,
/// and when nothing of it lands inside the scanout at all.
#[test]
fn a_readback_hands_its_rows_to_the_caller() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    let blob =
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).expect("blob");
    let image = readback_image(64);
    device.blob_store(ctx, blob.gpu_res_id, 0, &image).expect("store");
    let rect = GpuRect::new(1, 2, 8, 4);

    // At (252, 252) the scanout takes the last 4x4; the caller takes all 8x4.
    let mut rows = Vec::new();
    let shown = devgpu::readback_rows(
        device.backend_mut(),
        blob.gpu_res_id,
        rect,
        64,
        Some((252, 252)),
        4096,
        Some(&mut rows),
    )
    .expect("readback");
    assert_eq!(shown, Some(GpuRect::new(252, 252, 4, 4)));
    assert_eq!(rows.len(), 8 * 4 * 4);
    for y in 0..4usize {
        let from = (2 + y) * 64 + 4;
        assert_eq!(&rows[y * 32..y * 32 + 32], &image[from..from + 32], "row {y}");
    }
    // The scanout holds what it held: the rectangle's top-left 4x4.
    let from = (2 + 3) * 64 + (1 + 3) * 4;
    let want: [u8; 4] = image[from..from + 4].try_into().expect("a pixel");
    assert_eq!(scanout_pixel(&backing, 255, 255), want);

    // Outside the scanout altogether: nothing is shown, and the rows are
    // still the readback's.
    let mut rows = Vec::new();
    let shown = devgpu::readback_rows(
        device.backend_mut(),
        blob.gpu_res_id,
        rect,
        64,
        Some((300, 300)),
        4096,
        Some(&mut rows),
    )
    .expect("readback");
    assert_eq!(shown, None);
    assert_eq!(rows.len(), 8 * 4 * 4);
    assert_eq!(scanout_pixel(&backing, 255, 255), want, "the scanout is not touched");
}

fn open_node_as<B: GpuBackend>(
    device: &mut GpuDevice<B>,
    ctx: u32,
    node: &[u8],
    mode: u32,
    caller: crate::devperm::Caller,
) -> crate::Result<crate::dat::Chan> {
    crate::devperm::testing::with(caller, || {
        let root = device.attach();
        let dir = device.walk(&root, ctx.to_string().as_bytes())?;
        let node = device.walk(&dir, node)?;
        device.open(&node, mode)
    })
}

fn open_state_as<B: GpuBackend>(
    device: &mut GpuDevice<B>,
    ctx: u32,
    mode: u32,
    ext: u16,
    caller: crate::devperm::Caller,
) -> crate::Result<crate::dat::Chan> {
    crate::devperm::testing::with(caller, || {
        let root = device.attach();
        let dir = device.walk(&root, ctx.to_string().as_bytes())?;
        let node = device.walk(&dir, b"state.bin")?;
        device.open_ext(&node, mode, ext)
    })
}

#[test]
fn gpu_context_owner_isolates_users_noteids_and_pids() {
    use crate::devperm::testing::caller;
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let owner = caller(b"glenda", false, 101, 11);
    let sibling = caller(b"glenda", false, 102, 11);
    let other_group = caller(b"glenda", false, 103, 22);
    let other_user = caller(b"bob", false, 104, 11);
    let eve = caller(b"eve", true, 105, 99);
    let ctx = crate::devperm::testing::with(owner.clone(), || open_context(&mut device));

    for (node, mode) in
        [(b"ctl".as_slice(), OREAD), (b"cmd", OWRITE), (b"blob", ORDWR), (b"fence", OREAD)]
    {
        assert!(open_node_as(&mut device, ctx, node, mode, owner.clone()).is_ok());
        assert!(
            open_node_as(&mut device, ctx, node, mode, sibling.clone()).is_ok(),
            "same noteid sibling may open {}",
            String::from_utf8_lossy(node)
        );
        for denied in [&other_group, &other_user, &eve] {
            assert_eq!(
                open_node_as(&mut device, ctx, node, mode, denied.clone()).err(),
                Some("permission denied"),
                "{} must be refused for {}",
                String::from_utf8_lossy(node),
                String::from_utf8_lossy(&denied.user)
            );
        }
    }
}

#[test]
fn gpu_principal_gpu_capability_gates_clone() {
    use crate::devperm::testing::caller;
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let bound = caller(b"glenda", false, 1501, 201);
    let denied = crate::principal::test_support::with(1501, &[], || {
        crate::devperm::testing::with(bound.clone(), || {
            let root = device.attach();
            let clone = device.walk(&root, b"clone").expect("walk clone");
            device.open(&clone, OREAD)
        })
    });
    assert_eq!(
        denied.err(),
        Some("permission denied"),
        "a bound principal without gpu is refused"
    );
    let _gpu_ctx = crate::principal::test_support::with(1501, &["gpu"], || {
        crate::devperm::testing::with(bound.clone(), || open_context(&mut device))
    });
    let eve = caller(b"eve", true, 1502, 202);
    let _eve_ctx = crate::principal::test_support::with(1502, &[], || {
        crate::devperm::testing::with(eve, || open_context(&mut device))
    });
    let unbound = caller(b"bob", false, 1503, 203);
    let _unbound_ctx =
        crate::devperm::testing::with(unbound, || open_context(&mut device));
}

#[test]
fn gpu_state_bin_allows_owner_and_eve_migration_only() {
    use crate::devperm::testing::caller;
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let owner = caller(b"glenda", false, 201, 31);
    let other_group = caller(b"glenda", false, 202, 32);
    let other_user = caller(b"bob", false, 203, 31);
    let eve = caller(b"eve", true, 204, 77);
    let ctx = crate::devperm::testing::with(owner.clone(), || open_context(&mut device));
    device.freeze_context(ctx).expect("freeze");

    let ext = crate::chan::EXT_OBINARY;
    assert!(open_state_as(&mut device, ctx, OREAD, ext, owner.clone()).is_ok());
    assert!(open_state_as(&mut device, ctx, OREAD, ext, eve).is_ok());
    assert_eq!(
        open_state_as(&mut device, ctx, OREAD, ext, other_group).err(),
        Some("permission denied")
    );
    assert_eq!(
        open_state_as(&mut device, ctx, OREAD, ext, other_user).err(),
        Some("permission denied")
    );
    assert_eq!(
        open_state_as(&mut device, ctx, OREAD, 0, owner).err(),
        Some("devgpu: state.bin requires EXT_OBINARY")
    );
}

#[test]
fn gpu_mapped_blob_len_is_scoped_to_the_owner_process() {
    use crate::devperm::testing::caller;
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = aperture_backend(&sim, &aperture);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let owner = caller(b"glenda", false, 301, 41);
    let sibling = caller(b"glenda", false, 302, 41);
    let other_group = caller(b"glenda", false, 303, 42);
    let other_user = caller(b"bob", false, 304, 41);
    let eve = caller(b"eve", true, 305, 99);
    let ctx = crate::devperm::testing::with(owner.clone(), || open_context(&mut device));
    let blob = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("mapped blob");
    assert_eq!(
        crate::devperm::testing::with(owner, || device.mapped_blob_len(blob.gpu_res_id)),
        Some(4096)
    );
    assert_eq!(
        crate::devperm::testing::with(sibling, || device.mapped_blob_len(blob.gpu_res_id)),
        Some(4096)
    );
    for denied in [other_group, other_user, eve] {
        assert_eq!(
            crate::devperm::testing::with(denied, || device.mapped_blob_len(blob.gpu_res_id)),
            None,
            "another process may not bind or read back this blob"
        );
    }
}

#[test]
fn gpu_host_blit_refuses_another_contexts_mapped_blob() {
    use crate::devdraw::{BlitCmd, Point};
    use crate::devperm::testing::caller;
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let backend = readback_backend(&sim, &aperture, MockDma::new(64, 64), 64, 64);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let owner = caller(b"glenda", false, 401, 51);
    let sibling = caller(b"glenda", false, 402, 51);
    let other_group = caller(b"glenda", false, 403, 52);
    let other_user = caller(b"bob", false, 404, 51);
    let eve = caller(b"eve", true, 405, 99);
    let ctx = crate::devperm::testing::with(owner.clone(), || open_context(&mut device));
    let blob = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("mapped blob");
    device.blob_store(ctx, blob.gpu_res_id, 0, &readback_image(64)).expect("store");
    let cmd = BlitCmd {
        src_res: blob.gpu_res_id,
        dst_res: 0,
        src_rect: Rect::from_coords(0, 0, 8, 4),
        dst_point: Point::new(0, 0),
        src_stride: 64,
        src_origin: Point::new(0, 0),
    };
    let mut rows = Vec::new();
    crate::devperm::testing::with(owner, || {
        crate::devgpu::host_blit_for_test(&mut device, &cmd, &mut rows)
    })
    .expect("the owner reads its blob");
    assert_eq!(rows.len(), 8 * 4 * 4);
    let mut sibling_rows = Vec::new();
    crate::devperm::testing::with(sibling, || {
        crate::devgpu::host_blit_for_test(&mut device, &cmd, &mut sibling_rows)
    })
    .expect("a same-noteid sibling reads the shared context");
    assert_eq!(sibling_rows, rows);
    for denied in [other_group, other_user, eve] {
        let mut denied_rows = Vec::new();
        assert_eq!(
            crate::devperm::testing::with(denied, || {
                crate::devgpu::host_blit_for_test(&mut device, &cmd, &mut denied_rows)
            })
            .err(),
            Some("devgpu: the drawn image is not a mapped blob"),
            "another process may not read back this blob"
        );
        assert!(denied_rows.is_empty());
    }
}

/// Clipped at the scanout's edge, the readback keeps the rectangle's
/// top-left part — the pixel at the destination is the source's (x, y).
#[test]
fn a_readback_clipped_at_the_edge_keeps_the_top_left_of_its_rectangle() {
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    let blob =
        device.alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None).expect("blob");
    let image = readback_image(64);
    device.blob_store(ctx, blob.gpu_res_id, 0, &image).expect("store");

    // An 8x4 rectangle at (252, 252): the last 4x4 of the scanout.
    let shown = devgpu::readback(
        device.backend_mut(),
        blob.gpu_res_id,
        GpuRect::new(1, 2, 8, 4),
        64,
        252,
        252,
        4096,
    )
    .expect("readback");
    assert_eq!(shown, Some(GpuRect::new(252, 252, 4, 4)));
    for y in 0..4u32 {
        for x in 0..4u32 {
            let from = ((2 + y) * 64 + (1 + x) * 4) as usize;
            let want: [u8; 4] = image[from..from + 4].try_into().expect("a pixel");
            assert_eq!(
                scanout_pixel(&backing, 252 + x as usize, 252 + y as usize),
                want,
                "at +{x}+{y}"
            );
        }
    }
    // The last transfer is that 4x4, from its first byte.
    let packets = sim.packets.borrow();
    let transfer = packets
        .iter()
        .rfind(|p| decode_ctrl_hdr(p).expect("hdr").typ == VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D)
        .expect("a transfer");
    let (_, offset, _, rect) = devgpu::decode_transfer_to_host_2d(transfer).expect("the transfer");
    assert_eq!((offset, rect), (252 * 1024 + 252 * 4, GpuRect::new(252, 252, 4, 4)));
}

/// A host blit whose destination is not the scanout's resource hands its
/// rows back to devdraw and leaves the 2D scanout alone: the frame of a
/// window image belongs in the window, not at the scanout's corner.
#[test]
fn a_host_blit_to_a_destination_without_the_scanout_resource_leaves_the_scanout_alone() {
    use crate::devdraw::{BlitCmd, Point};
    let sim = SimDevice::new(2);
    let aperture = Mem::aperture(&sim, APERTURE);
    let dma = MockDma::new(256, 256);
    let backing = Rc::clone(&dma.bytes);
    let backend = readback_backend(&sim, &aperture, dma, 256, 256);
    let mut device = GpuDevice::new(Box::new(backend)).expect("Venus device");
    let ctx = open_context(&mut device);
    let blob = device
        .alloc_blob(ctx, 4096, devgpu::BlobUsage::HostMappableStaging, None)
        .expect("mapped blob");
    let image = readback_image(64);
    device.blob_store(ctx, blob.gpu_res_id, 0, &image).expect("store");
    let cmd = BlitCmd {
        src_res: blob.gpu_res_id,
        dst_res: 0,
        src_rect: Rect::from_coords(1, 2, 9, 6),
        dst_point: Point::new(16, 48),
        src_stride: 64,
        src_origin: Point::new(0, 0),
    };
    let mut rows = Vec::new();
    crate::devgpu::host_blit_for_test(&mut device, &cmd, &mut rows)
        .expect("a destination without a host resource still gets its rows");
    assert_eq!(rows.len(), 8 * 4 * 4);
    let from = 2 * 64 + 4;
    assert_eq!(&rows[0..4], &image[from..from + 4], "the first row's first pixel");
    assert_eq!(
        scanout_pixel(&backing, 0, 0),
        [0, 0, 0, 0],
        "dst_res 0 is not the scanout: the hook must not lay the rows into its corner"
    );
}
