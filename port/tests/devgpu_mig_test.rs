//! Host pins for Phase M.6's `#G` freeze/thaw, `state.bin` and
//! `GpuResRemapTable` (ADR-008 Rev 2).
//!
//! The mock backend decodes every packet the kernel builds.  These tests
//! freeze a source context holding one mutable VRAM blob, one Venti-tagged
//! weight blob and one `rio` surface blob, decode `state.bin` with the
//! canonical `migration_wire` codecs, restore the descriptors into a fresh
//! device, and prove that the destination remap table translates the old
//! client resource ids without leaking host ids across contexts.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

#[path = "common/gpu_aperture.rs"]
mod gpu_aperture;

use gpu_aperture::SimAperture;
use port::Result;
use port::chan::EXT_OBINARY;
use port::dat::{ORDWR, OREAD, OWRITE};
use port::devgpu::{
    self, BlobMap, BlobUsage, CapsetInfo, GpuBackend, GpuCtxMigState, GpuDevice, GpuRect,
    GpuResRemapTable, NODE_CTXDIR, NODE_STATE_BIN, VIRTIO_GPU_CAPSET_VENUS,
};
use port::migration_wire::{
    GRES_FLAG_BLOB, GRES_FLAG_HOST_VISIBLE, GRES_FLAG_MUTABLE_VRAM, GRES_FLAG_RIO_SURFACE,
    GRES_FLAG_VENTI_SCORE, GpuResourceDesc, GpuStateHeader, R9_GPUST_MAGIC,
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
    blits: Vec<(u32, u32, u32, GpuRect, GpuRect)>,
    /// The device's host memory aperture (1 MiB: no test fills it).
    aperture: SimAperture,
}

impl MockState {
    fn new(features: u64) -> Self {
        Self {
            features,
            capsets: vec![CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }],
            auto_complete: true,
            aperture: SimAperture::new(1 << 20),
            ..Self::default()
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
        let hdr = devgpu_decode(packet)?;
        let mut state = self.state.borrow_mut();
        state.packets.push(packet.to_vec());
        match hdr.typ {
            devgpu::VIRTIO_GPU_CMD_CTX_CREATE => {
                state.contexts.entry(hdr.ctx_id).or_default();
            }
            devgpu::VIRTIO_GPU_CMD_CTX_DESTROY => {
                state.contexts.remove(&hdr.ctx_id);
                state.resources.retain(|_, ctx| *ctx != hdr.ctx_id);
            }
            devgpu::VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB => {
                let blob = devgpu::decode_resource_create_blob(packet)?;
                state.resources.insert(blob.resource_id, blob.ctx_id);
                state.contexts.entry(hdr.ctx_id).or_default().insert(blob.resource_id);
            }
            devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE
            | devgpu::VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE => {
                let (_, resource) = devgpu::decode_ctx_attach_resource(packet)?;
                let set = state.contexts.entry(hdr.ctx_id).or_default();
                if hdr.typ == devgpu::VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE {
                    set.insert(resource);
                } else {
                    set.remove(&resource);
                }
            }
            devgpu::VIRTIO_GPU_CMD_RESOURCE_UNREF => {
                let (_, resource) = devgpu::decode_resource_unref(packet)?;
                state.resources.remove(&resource);
            }
            devgpu::VIRTIO_GPU_CMD_SUBMIT_3D => {
                let (hdr, _) = devgpu::decode_submit_3d(packet)?;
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

    fn host_blit(
        &mut self,
        ctx_id: u32,
        src: u32,
        dst: u32,
        src_rect: GpuRect,
        dst_rect: GpuRect,
    ) -> Result<()> {
        assert!(self.state.borrow().contexts[&ctx_id].contains(&src));
        assert!(self.state.borrow().contexts[&ctx_id].contains(&dst));
        self.state.borrow_mut().blits.push((ctx_id, src, dst, src_rect, dst_rect));
        Ok(())
    }
}

fn devgpu_decode(packet: &[u8]) -> Result<devgpu::CtrlHdr> {
    devgpu::decode_ctrl_hdr(packet)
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
    dev.read(&mut clone, &mut buf, 0).expect("read ctx id");
    (devgpu::qid_ctx(clone.qid.path), clone)
}

fn open_node<B: GpuBackend>(
    dev: &mut GpuDevice<B>,
    ctx: u32,
    name: &[u8],
    mode: u32,
) -> port::dat::Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx");
    assert_eq!(devgpu::qid_node(dir.qid.path), NODE_CTXDIR);
    let node = dev.walk(&dir, name).expect("walk node");
    dev.open(&node, mode).expect("open node")
}

fn open_state<B: GpuBackend>(
    dev: &mut GpuDevice<B>,
    ctx: u32,
    mode: u32,
    ext: u16,
) -> Result<port::dat::Chan> {
    let root = dev.attach();
    let dir = dev.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx");
    let node = dev.walk(&dir, b"state.bin").expect("walk state.bin");
    assert_eq!(devgpu::qid_node(node.qid.path), NODE_STATE_BIN);
    dev.open_ext(&node, mode, ext)
}

fn read_all<B: GpuBackend>(dev: &mut GpuDevice<B>, chan: &mut port::dat::Chan) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let n = dev.read(chan, &mut buf, out.len() as u64).expect("read");
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
}

fn read_state<B: GpuBackend>(dev: &mut GpuDevice<B>, ctx: u32) -> Vec<u8> {
    let mut chan = open_state(dev, ctx, OREAD, EXT_OBINARY).expect("open state.bin");
    read_all(dev, &mut chan)
}

fn decode_state(bytes: &[u8]) -> (GpuStateHeader, Vec<GpuResourceDesc>) {
    let hdr = GpuStateHeader::decode(bytes).expect("state header");
    assert_eq!(&bytes[0..8], &R9_GPUST_MAGIC);
    let mut descs = Vec::new();
    for index in 0..hdr.resource_count as usize {
        let off = GpuStateHeader::LEN + index * GpuResourceDesc::LEN;
        let desc = GpuResourceDesc::decode(&bytes[off..off + GpuResourceDesc::LEN])
            .expect("resource descriptor");
        descs.push(desc);
    }
    assert_eq!(bytes.len(), GpuStateHeader::LEN + descs.len() * GpuResourceDesc::LEN);
    (hdr, descs)
}

fn hex_score(score: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in score {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((byte & 0xF) as u32, 16).unwrap());
    }
    out
}

fn ctl_write<B: GpuBackend>(dev: &mut GpuDevice<B>, ctx: u32, text: &str) {
    let mut ctl = open_node(dev, ctx, b"ctl", ORDWR);
    dev.write(&mut ctl, text.as_bytes(), 0).expect("ctl write");
}

fn desc_usage(desc: &GpuResourceDesc) -> BlobUsage {
    if desc.flags & GRES_FLAG_HOST_VISIBLE != 0 {
        BlobUsage::HostMappableStaging
    } else {
        BlobUsage::DeviceRenderTarget
    }
}

#[test]
fn freeze_state_bin_remap_and_thaw_round_trip() {
    let (mut dev, _state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let mutable =
        dev.alloc_blob(ctx, 8192, BlobUsage::HostMappableStaging, Some(1)).expect("kv-cache blob");
    let weight =
        dev.alloc_blob(ctx, 16384, BlobUsage::HostMappableStaging, Some(2)).expect("weight blob");
    let surface =
        dev.alloc_blob(ctx, 4096, BlobUsage::DeviceRenderTarget, Some(3)).expect("surface blob");
    let score = [0x5Au8; 32];
    ctl_write(&mut dev, ctx, &format!("tag-venti {} {}\n", weight.gpu_res_id, hex_score(&score)));
    ctl_write(&mut dev, ctx, &format!("bind-wsys {} 4242\n", surface.gpu_res_id));

    dev.freeze_context(ctx).expect("freeze");
    assert_eq!(dev.mig_tracker(ctx).unwrap().state, GpuCtxMigState::Frozen);

    let mut cmd = open_node(&mut dev, ctx, b"cmd", OWRITE);
    assert_eq!(
        dev.write(&mut cmd, &[1, 0, 0, 0], 0),
        Err("devgpu: context frozen"),
        "cmd submissions are rejected while frozen"
    );
    assert!(dev.submit_3d(ctx, &[1, 0, 0, 0]).is_err(), "the direct submit path is frozen too");
    assert_eq!(
        dev.alloc_blob(ctx, 4096, BlobUsage::HostMappableStaging, None).err(),
        Some("devgpu: context frozen"),
        "no new blobs while frozen"
    );
    assert!(dev.free_blob(ctx, mutable.gpu_res_id).is_err(), "no blob mutation while frozen");

    let bytes = read_state(&mut dev, ctx);
    let (hdr, descs) = decode_state(&bytes);
    assert_eq!(hdr.ctx_id, ctx);
    assert_eq!(hdr.capset_id, VIRTIO_GPU_CAPSET_VENUS);
    assert_eq!(hdr.virtio_feature_mask, 0x19);
    assert_eq!(hdr.resource_count, 3);
    assert_eq!(hdr.next_fence_id, dev.mig_tracker(ctx).unwrap().next_fence_id);
    assert!(hdr.next_fence_id > 1, "the freeze barrier consumed a fence");
    assert_eq!(bytes, read_state(&mut dev, ctx), "state.bin is deterministic");

    let kv = descs.iter().find(|d| d.blob_id == 1).expect("kv descriptor");
    assert_eq!(kv.res_id, mutable.gpu_res_id);
    assert_eq!(kv.byte_size, 8192);
    assert_eq!(kv.flags, GRES_FLAG_BLOB | GRES_FLAG_HOST_VISIBLE | GRES_FLAG_MUTABLE_VRAM);

    let weights = descs.iter().find(|d| d.blob_id == 2).expect("weight descriptor");
    assert_eq!(weights.res_id, weight.gpu_res_id);
    assert_eq!(weights.byte_size, 16384);
    assert_eq!(weights.flags, GRES_FLAG_BLOB | GRES_FLAG_HOST_VISIBLE | GRES_FLAG_VENTI_SCORE);
    assert_eq!(weights.venti_score, score);

    let rio = descs.iter().find(|d| d.blob_id == 3).expect("rio descriptor");
    assert_eq!(rio.res_id, surface.gpu_res_id);
    assert_eq!(rio.flags, GRES_FLAG_BLOB | GRES_FLAG_RIO_SURFACE | GRES_FLAG_MUTABLE_VRAM);
    assert_eq!(rio.wsys_surface_id, 4242);

    let (mut dst, _dst_state) = device(0x19);
    let (dctx, _dclone) = open_clone(&mut dst);
    let mut remap = GpuResRemapTable::new();
    let mut new_ids = BTreeMap::new();
    for desc in &descs {
        let new = dst
            .alloc_blob(dctx, desc.byte_size, desc_usage(desc), None)
            .expect("destination blob")
            .gpu_res_id;
        remap.insert(desc.res_id, new).expect("remap entry");
        new_ids.insert(desc.res_id, new);
    }
    dst.freeze_context(dctx).expect("freeze destination");
    for (old, new) in &new_ids {
        ctl_write(&mut dst, dctx, &format!("remap {old} {new}\n"));
    }
    ctl_write(&mut dst, dctx, &format!("setfence {}\n", hdr.next_fence_id));
    ctl_write(&mut dst, dctx, &format!("tag-venti {} {}\n", weights.res_id, hex_score(&score)));
    ctl_write(&mut dst, dctx, &format!("bind-wsys {} 4242\n", rio.res_id));
    dst.thaw_context(dctx).expect("thaw destination");

    let tracker = dst.mig_tracker(dctx).expect("destination tracker");
    for (old, new) in &new_ids {
        assert_eq!(tracker.resolve_res_id(*old), *new, "old -> new translation");
        assert_eq!(remap.resolve(*old), *new);
    }
    assert_eq!(tracker.resolve_res_id(9999), 9999, "unknown ids pass through");
    assert_eq!(dst.mig_tracker(dctx).unwrap().state, GpuCtxMigState::Running);
    let owned = dst.owned_resources(dctx).unwrap();
    assert_eq!(owned.len(), 3);
    assert!(new_ids.values().all(|new| owned.contains(new)));

    let mut dcmd = open_node(&mut dst, dctx, b"cmd", OWRITE);
    dst.write(&mut dcmd, &[2, 0, 0, 0], 0).expect("thawed cmd");
    let mut dfence = open_node(&mut dst, dctx, b"fence", ORDWR);
    dst.write(&mut dfence, b"emit\n", 0).expect("emit");
    assert_eq!(
        dst.last_fence(dctx),
        Some(hdr.next_fence_id),
        "the seeded fence counter continues monotonically"
    );
}

#[test]
fn state_bin_requires_frozen_and_ext_obinary() {
    let (mut dev, _state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);

    assert_eq!(
        open_state(&mut dev, ctx, OREAD, 0).err(),
        Some("devgpu: state.bin requires EXT_OBINARY")
    );
    assert_eq!(
        open_state(&mut dev, ctx, OREAD, EXT_OBINARY).err(),
        Some("devgpu: state.bin requires a frozen context")
    );
    assert!(open_state(&mut dev, ctx, OWRITE, EXT_OBINARY).is_err());

    dev.freeze_context(ctx).expect("freeze");
    let mut chan = open_state(&mut dev, ctx, OREAD, EXT_OBINARY).expect("frozen state.bin");
    let bytes = read_all(&mut dev, &mut chan);
    let (hdr, descs) = decode_state(&bytes);
    assert_eq!(hdr.resource_count, 0);
    assert_eq!(descs.len(), 0);
    assert_eq!(bytes.len(), GpuStateHeader::LEN);
    assert_eq!(hdr.capset_id, VIRTIO_GPU_CAPSET_VENUS);

    dev.thaw_context(ctx).expect("thaw");
    let mut one = [0u8; 8];
    assert!(dev.read(&mut chan, &mut one, 0).is_err(), "a thawed context cannot serve state.bin");
}

#[test]
fn tag_venti_locks_blob_and_setfence_is_monotonic() {
    let (mut dev, _state) = device(0x19);
    let (ctx, _clone) = open_clone(&mut dev);
    let blob = dev.alloc_blob(ctx, 4096, BlobUsage::HostMappableStaging, Some(7)).expect("blob");
    let score = [0x33u8; 32];
    ctl_write(&mut dev, ctx, &format!("tagventi {} {}\n", blob.gpu_res_id, hex_score(&score)));

    let tracker = dev.mig_tracker(ctx).expect("tracker");
    assert_eq!(
        tracker.check_blob_writable(blob.gpu_res_id),
        Err("devgpu: venti-backed blob is read-only")
    );
    let desc = tracker.resource(blob.gpu_res_id).expect("tracked resource").to_wire_desc();
    assert_eq!(desc.flags & GRES_FLAG_VENTI_SCORE, GRES_FLAG_VENTI_SCORE);
    assert_eq!(desc.flags & GRES_FLAG_MUTABLE_VRAM, 0);

    let mut ctl = open_node(&mut dev, ctx, b"ctl", ORDWR);
    assert!(
        dev.write(
            &mut ctl,
            b"tagventi 7 0000000000000000000000000000000000000000000000000000000000000000\n",
            0
        )
        .is_err()
    );
    assert!(dev.write(&mut ctl, b"tagventi 7 1234\n", 0).is_err());
    assert!(
        dev.write(
            &mut ctl,
            b"tagventi 9999 3333333333333333333333333333333333333333333333333333333333333333\n",
            0
        )
        .is_err()
    );
    assert!(dev.write(&mut ctl, b"bind-wsys 7 0\n", 0).is_err());
    assert!(dev.write(&mut ctl, b"tag-venti 7 33\n", 0).is_err());

    dev.freeze_context(ctx).expect("freeze");
    let base = dev.mig_tracker(ctx).unwrap().next_fence_id;
    ctl_write(&mut dev, ctx, &format!("setfence {}\n", base.saturating_sub(1)));
    assert_eq!(dev.mig_tracker(ctx).unwrap().next_fence_id, base, "never backwards");
    ctl_write(&mut dev, ctx, "setfence 9\n");
    assert_eq!(dev.mig_tracker(ctx).unwrap().next_fence_id, 9);
    assert_eq!(dev.mig_tracker(ctx).unwrap().state, GpuCtxMigState::Frozen);
    let (hdr, _) = decode_state(&read_state(&mut dev, ctx));
    assert_eq!(hdr.next_fence_id, 9);

    dev.thaw_context(ctx).expect("thaw");
    let mut cmd = open_node(&mut dev, ctx, b"cmd", OWRITE);
    dev.write(&mut cmd, &[1, 0, 0, 0], 0).expect("cmd");
    let mut fence = open_node(&mut dev, ctx, b"fence", ORDWR);
    dev.write(&mut fence, b"emit\n", 0).expect("emit");
    assert_eq!(dev.last_fence(ctx), Some(9));
}

#[test]
fn res_remap_is_deterministic_and_does_not_leak_host_ids() {
    let mut table = GpuResRemapTable::new();
    assert_eq!(table.resolve(7), 7);
    assert_eq!(table.insert(0, 3), Err("devgpu: invalid resource id"));
    assert_eq!(table.insert(7, 0), Err("devgpu: invalid resource id"));
    table.insert(7, 70).expect("entry");
    table.insert(7, 70).expect("idempotent");
    assert_eq!(table.len(), 1);
    assert_eq!(table.resolve(7), 70);
    assert_eq!(table.resolve(8), 8);
    assert_eq!(table.get(7), Some(70));

    let (mut dev, _state) = device(0x19);
    let (ctx_a, _a) = open_clone(&mut dev);
    let (ctx_b, _b) = open_clone(&mut dev);
    let res_a = dev
        .alloc_blob(ctx_a, 4096, BlobUsage::HostMappableStaging, Some(1))
        .expect("a blob")
        .gpu_res_id;
    let res_b = dev
        .alloc_blob(ctx_b, 4096, BlobUsage::HostMappableStaging, Some(2))
        .expect("b blob")
        .gpu_res_id;

    dev.freeze_context(ctx_a).expect("freeze a");
    assert!(
        dev.mig_tracker_mut(ctx_a).unwrap().install_remap(res_a, res_b).is_err(),
        "a remap entry must point at a resource the context owns"
    );
    dev.thaw_context(ctx_a).expect("thaw a");
    assert!(dev.submit_for_resource(ctx_a, res_b, &[1, 0, 0, 0]).is_err());
    assert!(dev.submit_for_resource(ctx_a, res_a, &[1, 0, 0, 0]).is_ok());
}
