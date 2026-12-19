//! Host pins for the `#G` VirtIO-GPU Venus core (Phase 14, GFX-02/GFX-03).
//!
//! The mock backend decodes every packet the kernel builds, so these
//! tests see exactly what would reach the controlq: feature negotiation,
//! the Venus capset, kernel-stamped headers, context/resource isolation,
//! fence retirement and the last-close teardown.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

#[path = "common/gpu_aperture.rs"]
mod gpu_aperture;

use gpu_aperture::{SimAperture, SimScanout};
use port::Result;
use port::dat::{ORDWR, OREAD, OWRITE, Qid};
use port::devgpu::{
    self, BlobMap, BlobUsage, CapsetInfo, GpuBackend, GpuDevice, GpuRect, NODE_BLOB, NODE_CLONE,
    NODE_CMD, NODE_CTL, NODE_CTXDIR, NODE_FENCE, VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE,
    VIRTIO_GPU_CMD_CTX_CREATE, VIRTIO_GPU_CMD_CTX_DESTROY, VIRTIO_GPU_CMD_GET_CAPSET_INFO,
    VIRTIO_GPU_CMD_GET_DISPLAY_INFO, VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB,
    VIRTIO_GPU_CMD_RESOURCE_FLUSH, VIRTIO_GPU_CMD_RESOURCE_UNREF, VIRTIO_GPU_CMD_SUBMIT_3D,
    VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D, VIRTIO_GPU_RESP_OK_CAPSET_INFO,
    VIRTIO_GPU_RESP_OK_DISPLAY_INFO, decode_capset_info_resp, decode_ctrl_hdr,
    decode_ctx_attach_resource, decode_display_info_resp, decode_resource_create_blob,
    decode_resource_unref, decode_submit_3d, decode_transfer_to_host_2d, encode_ctx_create,
    encode_get_capset_info, encode_get_display_info, encode_resource_flush,
    encode_transfer_to_host_2d, negotiate_features, qid_ctx, qid_node, qid_path,
    select_venus_capset,
};

#[derive(Default)]
struct MockState {
    features: u64,
    capsets: Vec<CapsetInfo>,
    packets: Vec<Vec<u8>>,
    contexts: BTreeMap<u32, BTreeSet<u32>>,
    resources: BTreeMap<u32, u32>,
    fence_last: BTreeMap<u32, u64>,
    completed: BTreeSet<(u32, u64)>,
    auto_complete: bool,
    /// The device's 2D scanout: what the readback lays in, and what was shown.
    scanout: SimScanout,
    /// The device's host memory aperture (1 MiB: no test fills it).
    aperture: SimAperture,
}

impl MockState {
    fn new(features: u64) -> Self {
        Self {
            features,
            capsets: vec![CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }],
            auto_complete: true,
            scanout: SimScanout::new(256, 256),
            aperture: SimAperture::new(1 << 20),
            ..Self::default()
        }
    }

    fn complete_all(&mut self) {
        for (&ctx, &fence) in &self.fence_last {
            self.completed.insert((ctx, fence));
        }
    }
}

#[derive(Clone)]
struct MockGpu {
    state: Rc<RefCell<MockState>>,
}

impl MockGpu {
    fn new(features: u64) -> Self {
        Self { state: Rc::new(RefCell::new(MockState::new(features))) }
    }

    fn shared(&self) -> Rc<RefCell<MockState>> {
        Rc::clone(&self.state)
    }
}

impl GpuBackend for MockGpu {
    fn features(&self) -> u64 {
        self.state.borrow().features
    }

    fn capset_info(&mut self, index: u32) -> Result<Option<CapsetInfo>> {
        Ok(self.state.borrow().capsets.get(index as usize).copied())
    }

    fn submit_control(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let hdr = decode_ctrl_hdr(packet)?;
        let mut state = self.state.borrow_mut();
        state.packets.push(packet.to_vec());
        match hdr.typ {
            VIRTIO_GPU_CMD_CTX_CREATE => {
                let (_, init, _) = devgpu::decode_ctx_create(packet)?;
                assert_eq!(init, devgpu::VIRTIO_GPU_CAPSET_VENUS);
                state.contexts.entry(hdr.ctx_id).or_default();
            }
            VIRTIO_GPU_CMD_CTX_DESTROY => {
                state.contexts.remove(&hdr.ctx_id);
                state.resources.retain(|_, ctx| *ctx != hdr.ctx_id);
            }
            VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB => {
                let blob = decode_resource_create_blob(packet)?;
                assert_eq!(blob.ctx_id, hdr.ctx_id);
                assert_eq!(blob.blob_mem, devgpu::VIRTIO_GPU_BLOB_MEM_HOST3D);
                assert!(blob.size > 0 && blob.size % devgpu::BLOB_ALIGN == 0);
                state.resources.insert(blob.resource_id, blob.ctx_id);
                state.contexts.entry(hdr.ctx_id).or_default().insert(blob.resource_id);
            }
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE
            | devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE => {
                let (_, resource) = decode_ctx_attach_resource(packet)?;
                let set = state.contexts.entry(hdr.ctx_id).or_default();
                if hdr.typ == devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE {
                    set.insert(resource);
                } else {
                    set.remove(&resource);
                }
            }
            VIRTIO_GPU_CMD_RESOURCE_UNREF => {
                let (_, resource) = decode_resource_unref(packet)?;
                state.resources.remove(&resource);
            }
            VIRTIO_GPU_CMD_SUBMIT_3D => {
                let (hdr, _) = decode_submit_3d(packet)?;
                state.fence_last.insert(hdr.ctx_id, hdr.fence_id);
                if state.auto_complete {
                    state.completed.insert((hdr.ctx_id, hdr.fence_id));
                }
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> Result<bool> {
        Ok(self.state.borrow().completed.contains(&(ctx_id, fence_id)))
    }

    fn hostmem_size(&self) -> Option<u64> {
        self.state.borrow().aperture.size()
    }

    fn map_blob(&mut self, resource_id: u32, offset: u64, len: u64) -> Result<BlobMap> {
        let mut state = self.state.borrow_mut();
        let exists = state.resources.contains_key(&resource_id);
        // Logged as the packet the device's backend would put on the
        // controlq, so a test reads one ordered wire.
        state.packets.push(devgpu::encode_resource_map_blob(resource_id, offset));
        state.aperture.map(resource_id, offset, len, exists)
    }

    fn unmap_blob(&mut self, resource_id: u32) -> Result<()> {
        let mut state = self.state.borrow_mut();
        // As `map_blob`: the wire's UNMAP_BLOB.
        state.packets.push(devgpu::encode_resource_unmap_blob(resource_id));
        state.aperture.unmap(resource_id)
    }

    fn blob_write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> Result<()> {
        self.state.borrow_mut().aperture.write(resource_id, at, bytes)
    }

    fn blob_read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> Result<()> {
        self.state.borrow_mut().aperture.read(resource_id, at, out)
    }

    fn scanout_size(&self) -> Option<(u32, u32)> {
        let scanout = &self.state.borrow().scanout;
        (scanout.width != 0 && scanout.height != 0).then_some((scanout.width, scanout.height))
    }

    fn scanout_store(&mut self, x: u32, y: u32, bytes: &[u8]) -> Result<()> {
        self.state.borrow_mut().scanout.store(x, y, bytes)
    }

    fn scanout_load(&mut self, x: u32, y: u32, out: &mut [u8]) -> Result<()> {
        self.state.borrow().scanout.load(x, y, out)
    }

    fn scanout_show(&mut self, rect: GpuRect) -> Result<()> {
        self.state.borrow_mut().scanout.show(rect)
    }
}

fn device(features: u64) -> (GpuDevice<MockGpu>, Rc<RefCell<MockState>>) {
    let mock = MockGpu::new(features);
    let shared = mock.shared();
    let dev = GpuDevice::new(mock).expect("device probe");
    (dev, shared)
}

fn open_clone<B: GpuBackend>(dev: &mut GpuDevice<B>) -> (u32, port::dat::Chan) {
    let root = dev.attach();
    let clone = dev.walk(&root, b"clone").expect("walk clone");
    let mut clone = dev.open(&clone, ORDWR).expect("open clone");
    let mut buf = [0u8; 32];
    let n = dev.read(&mut clone, &mut buf, 0).expect("read ctx id");
    let ctx = port::devgpu::qid_ctx(clone.qid.path);
    assert_eq!(&buf[..n as usize], format!("{ctx}\n").as_bytes());
    (ctx, clone)
}

fn open_node<B: GpuBackend>(
    dev: &mut GpuDevice<B>,
    ctx: u32,
    name: &[u8],
    mode: u32,
) -> port::dat::Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx");
    assert_eq!(qid_node(dir.qid.path), NODE_CTXDIR);
    let node = dev.walk(&dir, name).expect("walk node");
    dev.open(&node, mode).expect("open node")
}

#[test]
fn feature_negotiation_requires_bits_0_3_4() {
    let all = (1 << 0) | (1 << 3) | (1 << 4);
    let features = negotiate_features(all).expect("all required bits");
    assert!(features.has(0) && features.has(3) && features.has(4));
    assert_eq!(features.raw(), all);

    for missing in [0u32, 3, 4] {
        let word = all & !(1 << missing);
        assert!(negotiate_features(word).is_err(), "missing bit {missing} must be refused");
    }
    assert!(negotiate_features(all | (1 << 7)).is_ok(), "extra bits are accepted");
    assert!(GpuDevice::new(MockGpu::new(0x19 & !(1 << 3))).is_err());
}

#[test]
fn venus_capset_4_is_selected() {
    let mock = MockGpu::new(0x19);
    mock.state.borrow_mut().capsets =
        vec![CapsetInfo { index: 0, capset_id: 2, max_version: 1, max_size: 64 }];
    assert!(GpuDevice::new(mock).is_err(), "no Venus capset");

    let mut mock = MockGpu::new(0x19);
    mock.state.borrow_mut().capsets = vec![
        CapsetInfo { index: 0, capset_id: 2, max_version: 1, max_size: 64 },
        CapsetInfo { index: 1, capset_id: 4, max_version: 1, max_size: 0x2000 },
    ];
    let info = select_venus_capset(&mut mock).expect("Venus");
    assert_eq!(info.capset_id, 4);
    assert_eq!(info.index, 1);

    let dev = GpuDevice::new(mock).expect("device");
    assert_eq!(dev.capset().capset_id, 4);
}

#[test]
fn qid_path_is_the_roadmap_formula_and_the_tree_packs_it() {
    assert_eq!(qid_path(0, NODE_CLONE), 1);
    assert_eq!(qid_path(0x1234_5678, 0xAA), ((0x0034_5678u64) << 8) | 0xAA);
    assert_eq!(qid_ctx(qid_path(0x1234_5678, 7)), 0x0034_5678);
    assert_eq!(qid_node(qid_path(0x1234_5678, 7)), 7);

    let (mut dev, _) = device(0x19);
    let (ctx, clone) = open_clone(&mut dev);
    assert_eq!(clone.qid.path, qid_path(ctx, NODE_CLONE));
    assert_eq!(clone.qid.typ, 0);

    let root = dev.attach();
    let dir = dev.walk(&root, ctx.to_string().as_bytes()).expect("ctx dir");
    assert_eq!(dir.qid.path, qid_path(ctx, NODE_CTXDIR));
    assert_eq!(dir.qid.typ, 0x80);
    for (name, node) in [
        (b"ctl".as_slice(), NODE_CTL),
        (b"cmd".as_slice(), NODE_CMD),
        (b"blob".as_slice(), NODE_BLOB),
        (b"fence".as_slice(), NODE_FENCE),
    ] {
        let file = dev.walk(&dir, name).expect("node");
        assert_eq!(file.qid.path, qid_path(ctx, node), "{}", String::from_utf8_lossy(name));
    }
}

#[test]
fn kernel_stamps_every_virtio_header() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let mut cmd = open_node(&mut dev, ctx, b"cmd", OWRITE);
    let mut fence = open_node(&mut dev, ctx, b"fence", ORDWR);

    // Bytes that themselves look like a VirtIO submit header must be
    // carried as opaque Venus payload, never used as the outer header.
    let payload = [VIRTIO_GPU_CMD_SUBMIT_3D as u8, 0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    dev.write(&mut cmd, &payload, 0).expect("queue commands");
    dev.write(&mut fence, b"emit\n", 0).expect("emit fence");

    let state = state.borrow();
    let create = state
        .packets
        .iter()
        .find(|p| decode_ctrl_hdr(p).unwrap().typ == VIRTIO_GPU_CMD_CTX_CREATE)
        .expect("CTX_CREATE");
    let hdr = decode_ctrl_hdr(create).unwrap();
    assert_eq!(hdr.ctx_id, ctx);
    assert_eq!(hdr.fence_id, 0);

    let submit = state
        .packets
        .iter()
        .find(|p| decode_ctrl_hdr(p).unwrap().typ == VIRTIO_GPU_CMD_SUBMIT_3D)
        .expect("SUBMIT_3D");
    let (hdr, body) = decode_submit_3d(submit).expect("decoded submit");
    assert_eq!(hdr.ctx_id, ctx, "the kernel stamps the context");
    assert_eq!(hdr.fence_id, 1, "the kernel stamps the monotonic fence");
    assert_eq!(body, payload, "the user bytes ride as payload only");
    assert_eq!(dev.last_fence(ctx), Some(1));
    assert_eq!(dev.completed_fence(ctx), Some(1), "mock retires at once");
}

#[test]
fn blob_alloc_is_page_aligned_and_kernel_owned() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let mut blob = open_node(&mut dev, ctx, b"blob", ORDWR);

    dev.write(&mut blob, b"alloc 7 5000 mappable\n", 0).expect("alloc");
    let mut reply = [0u8; 64];
    let n = dev.read(&mut blob, &mut reply, 0).expect("reply");
    let text = String::from_utf8_lossy(&reply[..n as usize]);
    let words: Vec<u64> = text.split_ascii_whitespace().map(|w| w.parse().unwrap()).collect();
    assert_eq!(words.len(), 3);
    assert_eq!(words[1], 8192, "5000 rounds up to two pages");
    assert_eq!(words[2], 7, "the userland slot hint is echoed");
    let res = words[0] as u32;
    assert_eq!(dev.owned_resources(ctx), Some(vec![res]));

    let state = state.borrow();
    let create = state
        .packets
        .iter()
        .find(|p| decode_ctrl_hdr(p).unwrap().typ == VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB)
        .expect("RESOURCE_CREATE_BLOB");
    let blob_packet = decode_resource_create_blob(create).unwrap();
    assert_eq!(blob_packet.resource_id, res);
    assert_eq!(blob_packet.size, 8192);
    assert_eq!(blob_packet.blob_flags, VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE);
    // A staging blob is the host's own shared memory: `blob_id` 0, whatever
    // slot userland named (the slot names the kernel's segment class).
    assert_eq!(blob_packet.blob_id, 0);

    assert!(dev.alloc_blob(ctx, 0, BlobUsage::HostMappableStaging, None).is_err());
    assert!(
        dev.alloc_blob(ctx, devgpu::MAX_BLOB_BYTES + 1, BlobUsage::DeviceRenderTarget, None)
            .is_err()
    );
    assert!(dev.write(&mut blob, b"alloc 8 -1 mappable\n", 0).is_err());
    assert!(dev.write(&mut blob, b"alloc 8 4096 mystery\n", 0).is_err());
}

#[test]
fn contexts_cannot_touch_each_others_resources() {
    let (mut dev, _) = device(0x19);
    let (ctx_a, _clone_a) = open_clone(&mut dev);
    let (ctx_b, _clone_b) = open_clone(&mut dev);
    assert_eq!(dev.context_count(), 2);

    let res_b = dev
        .alloc_blob(ctx_b, 4096, BlobUsage::HostMappableStaging, None)
        .expect("B blob")
        .gpu_res_id;
    let res_a = dev
        .alloc_blob(ctx_a, 4096, BlobUsage::DeviceRenderTarget, None)
        .expect("A blob")
        .gpu_res_id;
    assert_ne!(res_a, res_b);

    let bytes = [1u8, 0, 0, 0];
    assert!(
        dev.submit_for_resource(ctx_a, res_b, &bytes).is_err(),
        "ctx A cannot submit against ctx B's resource"
    );
    assert!(dev.submit_for_resource(ctx_b, res_a, &bytes).is_err(), "and the reverse");
    assert!(dev.free_blob(ctx_a, res_b).is_err(), "ctx A cannot unref ctx B's resource");

    // `blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y> <stride>`: A's
    // ctl cannot read B's blob back, and nothing is drawn.
    let mut ctl_a = open_node(&mut dev, ctx_a, b"ctl", ORDWR);
    let blit = format!("blit {res_b} 0 0 1 1 0 0 4\n");
    assert_eq!(
        dev.write(&mut ctl_a, blit.as_bytes(), 0).unwrap_err(),
        "devgpu: resource is not owned by this context",
        "cross-context readback"
    );
    assert!(dev.free_blob(ctx_b, res_b).is_ok());
}

#[test]
fn fences_are_monotonic_and_retire_through_the_backend() {
    let (mut dev, state) = device(0x19);
    state.borrow_mut().auto_complete = false;
    let (ctx, _clone) = open_clone(&mut dev);
    let mut cmd = open_node(&mut dev, ctx, b"cmd", OWRITE);
    let mut fence = open_node(&mut dev, ctx, b"fence", ORDWR);

    dev.write(&mut cmd, &[1, 0, 0, 0], 0).unwrap();
    dev.write(&mut fence, b"emit\n", 0).unwrap();
    assert_eq!(dev.last_fence(ctx), Some(1));
    let mut buf = [0u8; 32];
    let n = dev.read(&mut fence, &mut buf, 0).unwrap();
    assert_eq!(&buf[..n as usize], b"0 1\n", "not retired yet");

    dev.write(&mut cmd, &[2, 0, 0, 0], 0).unwrap();
    dev.write(&mut fence, b"emit\n", 0).unwrap();
    assert_eq!(dev.last_fence(ctx), Some(2), "monotonic");
    state.borrow_mut().complete_all();

    fence.offset = 0;
    let n = dev.read(&mut fence, &mut buf, 0).unwrap();
    assert_eq!(&buf[..n as usize], b"2 2\n", "the kernel sees the retirement");

    dev.write(&mut fence, b"wait 2\n", 0).unwrap();
    assert!(dev.write(&mut fence, b"wait 3\n", 0).is_err(), "never-emitted fence");
}

#[test]
fn last_close_unrefs_and_destroys_the_context() {
    let (mut dev, state) = device(0x19);
    let (ctx, clone) = open_clone(&mut dev);
    let ctl = open_node(&mut dev, ctx, b"ctl", ORDWR);
    let cmd = open_node(&mut dev, ctx, b"cmd", OWRITE);
    let mut blob = open_node(&mut dev, ctx, b"blob", ORDWR);
    let fence = open_node(&mut dev, ctx, b"fence", ORDWR);

    dev.write(&mut blob, b"alloc 3 4096 shareable\n", 0).unwrap();
    let mut reply = [0u8; 64];
    dev.read(&mut blob, &mut reply, 0).unwrap();
    assert_eq!(dev.owned_resources(ctx).unwrap().len(), 1);

    for chan in [clone, ctl, cmd, blob, fence] {
        dev.close(&chan);
    }
    assert_eq!(dev.context_count(), 0);
    assert!(!state.borrow().contexts.contains_key(&ctx));
    assert!(state.borrow().resources.values().all(|owner| *owner != ctx));

    let state = state.borrow();
    let kinds: Vec<u32> = state.packets.iter().map(|p| decode_ctrl_hdr(p).unwrap().typ).collect();
    assert_eq!(kinds.last().copied(), Some(VIRTIO_GPU_CMD_CTX_DESTROY));
    assert!(kinds.contains(&VIRTIO_GPU_CMD_RESOURCE_UNREF));
}

#[test]
fn wire_encoders_and_decoders_are_bounds_checked() {
    assert!(decode_ctrl_hdr(&[]).is_err());
    assert!(encode_ctx_create(1, &"x".repeat(64), 4).is_err());
    let packet = encode_ctx_create(7, "venus", 4).unwrap();
    assert_eq!(packet.len(), 24 + 8 + 64);
    let (hdr, init, name) = devgpu::decode_ctx_create(&packet).unwrap();
    assert_eq!((hdr.ctx_id, init, name), (7, 4, "venus"));

    assert!(devgpu::encode_submit_3d(1, 2, &[]).is_err());
    assert!(devgpu::encode_submit_3d(1, 2, &[0; devgpu::MAX_SUBMIT_BYTES + 4]).is_err());
    assert!(decode_submit_3d(&packet).is_err());

    let t = encode_transfer_to_host_2d(3, 4, 0x1122_3344_5566_7788, GpuRect::new(1, 2, 3, 4));
    let (hdr, offset, resource, rect) = decode_transfer_to_host_2d(&t).unwrap();
    assert_eq!(hdr.typ, VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D);
    assert_eq!((hdr.ctx_id, offset, resource), (3, 0x1122_3344_5566_7788, 4));
    assert_eq!(rect, GpuRect::new(1, 2, 3, 4));

    let f = encode_resource_flush(3, 4, GpuRect::new(5, 6, 7, 8));
    let (hdr, resource, rect) = devgpu::decode_resource_flush(&f).unwrap();
    assert_eq!(hdr.typ, VIRTIO_GPU_CMD_RESOURCE_FLUSH);
    assert_eq!((hdr.ctx_id, resource), (3, 4));
    assert_eq!(rect, GpuRect::new(5, 6, 7, 8));

    assert_eq!(
        decode_ctrl_hdr(&encode_get_display_info(9)).unwrap().typ,
        VIRTIO_GPU_CMD_GET_DISPLAY_INFO
    );
    assert_eq!(
        decode_ctrl_hdr(&encode_get_capset_info(9, 0)).unwrap().typ,
        VIRTIO_GPU_CMD_GET_CAPSET_INFO
    );

    // `struct virtio_gpu_resp_capset_info` as QEMU writes it: the header,
    // then capset_id, max_version, max_size and a padding word — 40 bytes.
    let mut resp = vec![0u8; 24 + 16];
    resp[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_CAPSET_INFO.to_le_bytes());
    resp[24..28].copy_from_slice(&4u32.to_le_bytes());
    resp[28..32].copy_from_slice(&1u32.to_le_bytes());
    resp[32..36].copy_from_slice(&0x4000u32.to_le_bytes());
    let info = decode_capset_info_resp(3, &resp).unwrap();
    assert_eq!(info, CapsetInfo { index: 3, capset_id: 4, max_version: 1, max_size: 0x4000 });
    // The struct's own 40 bytes are the whole reply above; a byte fewer is
    // short (the padding word is not read).
    assert!(decode_capset_info_resp(0, &resp[..24 + 15]).is_err());
    assert!(decode_capset_info_resp(0, &resp[..24 + 13]).is_err());

    let mut display = vec![0u8; 24 + 16 * 24];
    display[0..4].copy_from_slice(&VIRTIO_GPU_RESP_OK_DISPLAY_INFO.to_le_bytes());
    display[24 + 8..24 + 12].copy_from_slice(&640u32.to_le_bytes());
    display[24 + 12..24 + 16].copy_from_slice(&480u32.to_le_bytes());
    display[24 + 16..24 + 20].copy_from_slice(&1u32.to_le_bytes());
    let modes = decode_display_info_resp(&display).unwrap();
    assert_eq!(modes[0].rect.width, 640);
    assert_eq!(modes[0].enabled, 1);
}

#[test]
fn raw_qids_and_walk_are_private() {
    let (mut dev, _) = device(0x19);
    let root = dev.attach();
    assert_eq_qid(root.qid, Qid { path: 0, vers: 0, typ: 0x80 });
    assert!(dev.walk(&root, b"bogus").is_err());
    assert!(dev.walk(&root, b"clone/").is_err());
    let clone = dev.walk(&root, b"clone").unwrap();
    assert_eq!(clone.qid.path, qid_path(0, NODE_CLONE));
    assert!(dev.walk(&root, b"9999").is_err());
    assert!(dev.open(&root, OWRITE).is_err());
    assert!(dev.open(&clone, ORDWR).is_ok());
    assert!(dev.open(&clone, OREAD).is_ok());
}

fn assert_eq_qid(left: Qid, right: Qid) {
    assert_eq!((left.path, left.vers, left.typ), (right.path, right.vers, right.typ));
}

// ---------------------------------------------------------------------------
// The host memory aperture (plan 14-02, T4)
// ---------------------------------------------------------------------------

#[test]
fn a_host_mappable_blob_needs_an_aperture() {
    // No aperture: refused before the device is told anything.
    let (mut dev, state) = device(0x19);
    state.borrow_mut().aperture = SimAperture::default();
    assert_eq!(dev.hostmem_size(), None);
    let (ctx, _clone) = open_clone(&mut dev);
    let packets = state.borrow().packets.len();
    assert_eq!(
        dev.alloc_blob(ctx, 4096, BlobUsage::HostMappableStaging, None).err(),
        Some("devgpu: the host memory aperture is full or absent")
    );
    assert_eq!(state.borrow().packets.len(), packets, "nothing reached the device");
    assert_eq!(
        dev.blob_map_selftest(ctx).err(),
        Some("devgpu: the device has no host memory aperture")
    );
    // A device-local blob needs no aperture.
    assert!(dev.alloc_blob(ctx, 4096, BlobUsage::DeviceRenderTarget, None).is_ok());
}

#[test]
fn a_refused_map_rolls_the_blob_back() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    state.borrow_mut().aperture.refuse_maps = true;
    let packets = state.borrow().packets.len();
    assert!(dev.alloc_blob(ctx, 4096, BlobUsage::HostMappableStaging, None).is_err());
    let packets: Vec<u32> =
        state.borrow().packets[packets..].iter().map(|p| decode_ctrl_hdr(p).unwrap().typ).collect();
    assert_eq!(
        packets,
        [
            VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE,
            devgpu::VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE,
            VIRTIO_GPU_CMD_RESOURCE_UNREF,
        ]
    );
    assert_eq!(dev.owned_resources(ctx), Some(Vec::new()), "the blob is not kept");
    assert!(state.borrow().aperture.maps.is_empty(), "and no range is held");
}

#[test]
fn blob_stores_and_loads_are_bound_to_the_owner_and_the_blob() {
    let (mut dev, state) = device(0x19);
    let (ctx_a, _a) = open_clone(&mut dev);
    let (ctx_b, _b) = open_clone(&mut dev);
    let a = dev.alloc_blob(ctx_a, 8192, BlobUsage::HostMappableStaging, None).expect("A");
    // A render target's blob_id is userland's hint: on the Venus host it
    // has to name a VkDeviceMemory the stream created.
    let render = dev
        .alloc_blob(ctx_a, 4096, BlobUsage::DeviceRenderTarget, Some(0x1234))
        .expect("a render target");
    {
        let state = state.borrow();
        let create = state
            .packets
            .iter()
            .filter(|p| decode_ctrl_hdr(p).unwrap().typ == VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB)
            .map(|p| devgpu::decode_resource_create_blob(p).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            create.iter().map(|b| (b.blob_id, b.blob_flags)).collect::<Vec<_>>(),
            [
                (0, VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE),
                (0x1234, devgpu::VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE),
            ]
        );
    }
    dev.free_blob(ctx_a, render.gpu_res_id).expect("free the render target");
    let b = dev.alloc_blob(ctx_b, 4096, BlobUsage::HostMappableStaging, Some(9)).expect("B");
    // Two contexts' blobs are still kept apart in the aperture, in the order
    // of allocation; the slot hint does not decide the range.
    assert_eq!((a.map.unwrap().offset, b.map.unwrap().offset), (0, 8192));
    assert_eq!(b.slot_id, 9);

    let bytes: Vec<u8> = (0..64u32).map(|i| i as u8 ^ 0x5a).collect();
    dev.blob_store(ctx_a, a.gpu_res_id, 4096, &bytes).expect("store into A");
    let mut seen = vec![0u8; 64];
    dev.blob_load(ctx_a, a.gpu_res_id, 4096, &mut seen).expect("load from A");
    assert_eq!(seen, bytes);
    {
        let state = state.borrow();
        assert_eq!(&state.aperture.mem[4096..4160], &bytes[..], "the bytes sit in the aperture");
    }

    // The other context can neither store nor load through A.
    assert_eq!(
        dev.blob_load(ctx_b, a.gpu_res_id, 0, &mut seen).err(),
        Some("devgpu: resource is not owned by this context")
    );
    assert!(dev.blob_store(ctx_b, a.gpu_res_id, 0, &[1]).is_err());
    // Outside the blob.
    assert_eq!(
        dev.blob_store(ctx_a, a.gpu_res_id, 8192, &[1]).err(),
        Some("devgpu: the store is outside the blob")
    );
    assert!(dev.blob_load(ctx_a, a.gpu_res_id, u64::MAX, &mut seen).is_err());
    // Mapping twice, and unmapping what is not mapped.
    assert_eq!(dev.map_blob(ctx_a, a.gpu_res_id).err(), Some("devgpu: the blob is mapped"));
    dev.unmap_blob(ctx_a, a.gpu_res_id).expect("unmap A");
    assert_eq!(dev.unmap_blob(ctx_a, a.gpu_res_id).err(), Some("devgpu: the blob is not mapped"));
    assert_eq!(
        dev.blob_load(ctx_a, a.gpu_res_id, 0, &mut seen).err(),
        Some("devgpu: the blob is not mapped")
    );
    {
        let state = state.borrow();
        assert!(state.aperture.mem[..8192].iter().all(|&byte| byte == 0), "A's range reads clear");
        assert_eq!(&state.aperture.mem[8192..8208], &[0u8; 16], "B is still where it was");
        assert_eq!(state.aperture.maps.len(), 1);
    }
    // Mapped again: the lowest free range, which is the one it left.
    assert_eq!(dev.map_blob(ctx_a, a.gpu_res_id).expect("map A again").offset, 0);

    // B's own bytes are untouched by A's.
    dev.blob_store(ctx_b, b.gpu_res_id, 0, &[0xc3; 16]).expect("store into B");
    dev.blob_load(ctx_b, b.gpu_res_id, 0, &mut seen[..16]).expect("load from B");
    assert!(seen[..16].iter().all(|&byte| byte == 0xc3));
}

#[test]
fn the_blob_map_selftest_proves_the_aperture_and_leaves_nothing() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let seen = dev.blob_map_selftest(ctx).expect("the selftest");
    assert_eq!(
        seen,
        devgpu::BlobSelftest {
            blob_bytes: 65536,
            cache: gpu_aperture::MAP_INFO,
            from: 0,
            to: 131072
        }
    );
    assert_eq!(dev.owned_resources(ctx), Some(Vec::new()));
    let state = state.borrow();
    assert!(state.aperture.maps.is_empty(), "the device maps nothing");
    assert!(state.aperture.mem.iter().all(|&byte| byte == 0), "the aperture reads clear");
    // Every blob was detached and unref'd.
    let detached = state
        .packets
        .iter()
        .filter(|p| decode_ctrl_hdr(p).unwrap().typ == devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE)
        .count();
    assert_eq!(detached, 3);
}

#[test]
fn closing_a_context_releases_its_blobs_ranges() {
    let (mut dev, state) = device(0x19);
    let (ctx_a, clone_a) = open_clone(&mut dev);
    let (ctx_b, clone_b) = open_clone(&mut dev);
    let a = dev.alloc_blob(ctx_a, 4096, BlobUsage::HostMappableStaging, None).expect("A");
    let b = dev.alloc_blob(ctx_b, 4096, BlobUsage::HostMappableStaging, None).expect("B");
    assert_eq!((a.map.unwrap().offset, b.map.unwrap().offset), (0, 4096));

    // The last close of A takes its blob out of the aperture before the
    // resource goes.
    let packets = state.borrow().packets.len();
    dev.close(&clone_a);
    let types: Vec<u32> =
        state.borrow().packets[packets..].iter().map(|p| decode_ctrl_hdr(p).unwrap().typ).collect();
    assert_eq!(
        types,
        [
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB,
            devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE,
            VIRTIO_GPU_CMD_RESOURCE_UNREF,
            VIRTIO_GPU_CMD_CTX_DESTROY,
        ]
    );
    assert_eq!(state.borrow().aperture.maps.len(), 1, "only B is still mapped");

    // A's range is free again; B's is not.
    let c = dev.alloc_blob(ctx_b, 4096, BlobUsage::HostMappableStaging, None).expect("C");
    assert_eq!(c.map.unwrap().offset, 8192);
    drop(clone_b);
}

// -- the readback (plan 14-02, T3) -----------------------------------------

/// One pixel of the mock's scanout.
fn scanout_pixel(state: &MockState, x: u32, y: u32) -> [u8; 4] {
    let at = (y as usize * state.scanout.width as usize + x as usize) * 4;
    state.scanout.mem[at..at + 4].try_into().expect("a pixel")
}

/// A 32x64 image, four bytes to a pixel: the pixel at (x, y) is `y << 8 | x`.
fn readback_image() -> Vec<u8> {
    let mut image = vec![0u8; 128 * 64];
    for y in 0..64u32 {
        for x in 0..32u32 {
            let at = (y * 128 + x * 4) as usize;
            image[at..at + 4].copy_from_slice(&((y << 8) | x).to_le_bytes());
        }
    }
    image
}

#[test]
fn ctl_blit_reads_a_mapped_blobs_rectangle_into_the_scanout() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let blob = dev.alloc_blob(ctx, 8192, BlobUsage::HostMappableStaging, None).expect("blob");
    dev.blob_store(ctx, blob.gpu_res_id, 0, &readback_image()).expect("store");
    let mut ctl = open_node(&mut dev, ctx, b"ctl", ORDWR);

    // `blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y> <stride>`
    dev.write(&mut ctl, format!("blit {} 4 8 16 32 100 50 128\n", blob.gpu_res_id).as_bytes(), 0)
        .expect("readback");

    let state = state.borrow();
    assert_eq!(state.scanout.shows, [GpuRect::new(100, 50, 16, 32)], "the rectangle was shown");
    // Row by row against the image the test wrote.
    let image = readback_image();
    for y in 0..32u32 {
        for x in 0..16u32 {
            let at = ((8 + y) * 128 + (4 + x) * 4) as usize;
            assert_eq!(
                scanout_pixel(&state, 100 + x, 50 + y)[..],
                image[at..at + 4],
                "at +{x}+{y}"
            );
        }
    }
    // Nothing outside the rectangle.
    assert_eq!(scanout_pixel(&state, 99, 50), [0; 4]);
    assert_eq!(scanout_pixel(&state, 116, 50), [0; 4]);
    assert_eq!(scanout_pixel(&state, 100, 82), [0; 4]);
}

#[test]
fn ctl_blit_refuses_what_it_must_before_the_scanout_is_touched() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let (other, _other_clone) = open_clone(&mut dev);
    let foreign =
        dev.alloc_blob(other, 8192, BlobUsage::HostMappableStaging, None).expect("B").gpu_res_id;
    let blob = dev.alloc_blob(ctx, 8192, BlobUsage::HostMappableStaging, None).expect("A");
    let target =
        dev.alloc_blob(ctx, 8192, BlobUsage::DeviceRenderTarget, None).expect("target").gpu_res_id;
    let mut ctl = open_node(&mut dev, ctx, b"ctl", ORDWR);

    fn refused<B: GpuBackend>(
        dev: &mut GpuDevice<B>,
        ctl: &mut port::dat::Chan,
        text: String,
        why: &str,
    ) {
        assert_eq!(dev.write(ctl, text.as_bytes(), 0).unwrap_err(), why, "{text}");
    }
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {foreign} 0 0 1 1 0 0 4\n"),
        "devgpu: resource is not owned by this context",
    );
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {target} 0 0 1 1 0 0 4\n"),
        "devgpu: the blob is not mapped",
    );
    // Nine numbers is not eight.
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 0 1 1 0 0 4 4\n", blob.gpu_res_id),
        "devgpu: blit takes eight decimal arguments",
    );
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 0 0 1 0 0 4\n", blob.gpu_res_id),
        "devgpu: empty readback rectangle",
    );
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 0 8 1 0 0 16\n", blob.gpu_res_id),
        "devgpu: the stride is narrower than the rectangle",
    );
    // Wider than its stride.
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 0 33 1 0 0 128\n", blob.gpu_res_id),
        "devgpu: the stride is narrower than the rectangle",
    );
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 64 1 1 0 0 128\n", blob.gpu_res_id),
        "devgpu: the rectangle is outside the blob",
    );

    // Unmapped, the same blob is refused too.
    dev.unmap_blob(ctx, blob.gpu_res_id).expect("unmap");
    refused(
        &mut dev,
        &mut ctl,
        format!("blit {} 0 0 1 1 0 0 4\n", blob.gpu_res_id),
        "devgpu: the blob is not mapped",
    );

    let state = state.borrow();
    assert!(state.scanout.shows.is_empty(), "nothing was shown");
    assert!(state.scanout.mem.iter().all(|&byte| byte == 0), "nothing was laid in");
}

#[test]
fn a_readback_is_clipped_to_the_scanout() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let blob = dev.alloc_blob(ctx, 8192, BlobUsage::HostMappableStaging, None).expect("blob");
    dev.blob_store(ctx, blob.gpu_res_id, 0, &readback_image()).expect("store");
    let mut ctl = open_node(&mut dev, ctx, b"ctl", ORDWR);

    // A 16x16 rectangle at (250, 250) of the 256x256 scanout: the last 6x6.
    dev.write(&mut ctl, format!("blit {} 0 0 16 16 250 250 128\n", blob.gpu_res_id).as_bytes(), 0)
        .expect("readback");
    {
        let state = state.borrow();
        assert_eq!(state.scanout.shows, [GpuRect::new(250, 250, 6, 6)]);
        assert_eq!(scanout_pixel(&state, 250, 250), [0u8; 4], "the image's (0, 0) is 0");
        assert_eq!(scanout_pixel(&state, 255, 255), (5u32 << 8 | 5).to_le_bytes());
    }

    // Past the right edge there is nothing to show, and nothing is laid in.
    let before = state.borrow().scanout.mem.clone();
    dev.write(&mut ctl, format!("blit {} 0 0 16 16 300 0 128\n", blob.gpu_res_id).as_bytes(), 0)
        .expect("readback");
    let state = state.borrow();
    assert_eq!(state.scanout.shows.len(), 1, "no second show");
    assert_eq!(state.scanout.mem, before);
}

#[test]
fn mapped_blob_len_knows_only_a_mapped_blob() {
    let (mut dev, _state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let blob = dev.alloc_blob(ctx, 8192, BlobUsage::HostMappableStaging, None).expect("blob");
    let target = dev.alloc_blob(ctx, 8192, BlobUsage::DeviceRenderTarget, None).expect("target");
    assert_eq!(dev.mapped_blob_len(blob.gpu_res_id), Some(8192));
    assert_eq!(dev.mapped_blob_len(target.gpu_res_id), None);
    assert_eq!(dev.mapped_blob_len(9999), None);
    dev.unmap_blob(ctx, blob.gpu_res_id).expect("unmap");
    assert_eq!(dev.mapped_blob_len(blob.gpu_res_id), None);
}

#[test]
fn the_readback_selftest_draws_three_rectangles_and_frees_its_blob() {
    let (mut dev, state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let seen = dev.readback_selftest(ctx).expect("the selftest");
    assert_eq!((seen.image, seen.blob_bytes), ((128, 128), 65536));
    assert_eq!(
        seen.draws,
        [
            devgpu::ReadbackDraw { src: GpuRect::new(0, 0, 64, 64), dst: (16, 16) },
            devgpu::ReadbackDraw { src: GpuRect::new(64, 64, 64, 64), dst: (80, 80) },
            devgpu::ReadbackDraw { src: GpuRect::new(96, 96, 32, 16), dst: (144, 144) },
        ]
    );
    assert_eq!(dev.owned_resources(ctx), Some(Vec::new()), "the blob is freed");
    let state = state.borrow();
    assert!(state.aperture.maps.is_empty(), "and out of the aperture");
    assert_eq!(
        state.scanout.shows.iter().map(|r| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>(),
        [(16, 16, 64, 64), (80, 80, 64, 64), (144, 144, 32, 16)],
        "three rectangles shown, in order"
    );
    // The patterns, where they were drawn: each with its coordinate's low
    // nibble in the word's green byte — A its column, B its row over 0xF0.
    assert_eq!(scanout_pixel(&state, 16, 16), 0xFF00_00FFu32.to_le_bytes());
    assert_eq!(scanout_pixel(&state, 16 + 9, 16), (0xFF00_00FFu32 | (9 << 16)).to_le_bytes());
    assert_eq!(scanout_pixel(&state, 80 + 10, 80 + 3), (0xFFF0_00FFu32 | (3 << 16)).to_le_bytes());
    // B's first pixel: row 96, whose low nibble is 0.
    assert_eq!(scanout_pixel(&state, 144, 144), 0xFFF0_00FFu32.to_le_bytes());
    // B's last pixel: row 111, whose low nibble is 0xF.
    assert_eq!(
        scanout_pixel(&state, 144 + 31, 144 + 15),
        (0xFFF0_00FFu32 | (0xF << 16)).to_le_bytes()
    );
    // And clear where nothing was drawn.
    assert_eq!(scanout_pixel(&state, 0, 0), [0u8; 4]);
    assert_eq!(scanout_pixel(&state, 80, 79), [0u8; 4], "right of the first square");
    assert_eq!(scanout_pixel(&state, 79, 80), [0u8; 4], "under the first square");
    assert_eq!(scanout_pixel(&state, 80, 144), [0u8; 4]);
}

#[test]
fn the_readback_selftest_needs_an_aperture() {
    let (mut dev, state) = device(0x19);
    state.borrow_mut().aperture = SimAperture::new(0);
    let (ctx, _clone) = open_clone(&mut dev);
    assert_eq!(
        dev.readback_selftest(ctx).unwrap_err(),
        "devgpu: the device has no host memory aperture"
    );
    assert_eq!(dev.owned_resources(ctx), Some(Vec::new()));
}
