//! A deterministic `#G` VirtIO-GPU backend for the cluster tests.
//!
//! The backend decodes every control packet the kernel device builds, retires
//! fences immediately, and records the host-to-host blits.  It is the same
//! shape as the `port/tests/devgpu_mig_test.rs` mock, kept here because the
//! cluster harness drives both a source and a destination device.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use port::Result;
use port::chan::EXT_OBINARY;
use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devgpu::{
    self, BlobInfo, BlobUsage, CapsetInfo, GpuBackend, GpuCtxMigTracker, GpuDevice, GpuRect,
    VIRTIO_GPU_CAPSET_VENUS,
};
use port::migration_wire::{
    GRES_FLAG_BLOB, GRES_FLAG_HOST_VISIBLE, GRES_FLAG_RIO_SURFACE, GRES_FLAG_VENTI_SCORE,
    GpuResourceDesc, GpuStateHeader,
};

/// The feature word the source and destination negotiate (Venus + blob +
/// context-init + virgl).
pub const GPU_FEATURES: u64 = 0x19;

#[derive(Default)]
pub struct MockGpuState {
    pub features: u64,
    pub capsets: Vec<CapsetInfo>,
    pub packets: Vec<Vec<u8>>,
    pub contexts: BTreeMap<u32, BTreeSet<u32>>,
    pub resources: BTreeMap<u32, u32>,
    pub fence_last: BTreeMap<u32, u64>,
    pub completed: BTreeSet<(u32, u64)>,
    pub blits: Vec<(u32, u32, u32, GpuRect, GpuRect)>,
}

impl MockGpuState {
    fn new(features: u64) -> Self {
        Self {
            features,
            capsets: vec![CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }],
            ..Self::default()
        }
    }
}

/// The backend handle; clones share one state.
#[derive(Clone)]
pub struct MockGpu {
    state: Rc<RefCell<MockGpuState>>,
}

impl MockGpu {
    pub fn new(features: u64) -> Self {
        Self { state: Rc::new(RefCell::new(MockGpuState::new(features))) }
    }

    pub fn shared(&self) -> Rc<RefCell<MockGpuState>> {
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
        let hdr = devgpu::decode_ctrl_hdr(packet)?;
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
                state.completed.insert((hdr.ctx_id, hdr.fence_id));
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> Result<bool> {
        Ok(self.state.borrow().completed.contains(&(ctx_id, fence_id)))
    }

    fn host_blit(
        &mut self,
        ctx_id: u32,
        src: u32,
        dst: u32,
        src_rect: GpuRect,
        dst_rect: GpuRect,
    ) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let owned = state.contexts.get(&ctx_id).cloned().unwrap_or_default();
        if !owned.contains(&src) || !owned.contains(&dst) {
            return Err("mockgpu: blit names a resource this context does not own");
        }
        state.blits.push((ctx_id, src, dst, src_rect, dst_rect));
        Ok(())
    }
}

/// A source or destination `#G` device plus the shared backend state.
pub struct GpuNode {
    pub device: GpuDevice<MockGpu>,
    pub state: Rc<RefCell<MockGpuState>>,
}

impl GpuNode {
    pub fn new() -> Self {
        let backend = MockGpu::new(GPU_FEATURES);
        let state = backend.shared();
        Self { device: GpuDevice::new(backend).expect("probe #G"), state }
    }

    pub fn attach(&mut self) -> Chan {
        self.device.attach()
    }

    pub fn open_clone(&mut self) -> (u32, Chan) {
        let root = self.device.attach();
        let clone = self.device.walk(&root, b"clone").expect("walk clone");
        let mut clone = self.device.open(&clone, ORDWR).expect("open clone");
        let mut buf = [0u8; 32];
        let n = self.device.read(&mut clone, &mut buf, 0).expect("read ctx id");
        let text = String::from_utf8_lossy(&buf[..n as usize]);
        let ctx: u32 = text.trim().parse().expect("numeric ctx id");
        (ctx, clone)
    }

    pub fn open_node(&mut self, ctx: u32, name: &[u8], mode: u32) -> Chan {
        let root = self.device.attach();
        let dir = self.device.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx");
        let node = self.device.walk(&dir, name).expect("walk node");
        self.device.open(&node, mode).expect("open node")
    }

    pub fn open_state(&mut self, ctx: u32) -> Result<Chan> {
        let root = self.device.attach();
        let dir = self.device.walk(&root, ctx.to_string().as_bytes())?;
        let node = self.device.walk(&dir, b"state.bin")?;
        self.device.open_ext(&node, OREAD, EXT_OBINARY)
    }

    pub fn read_all(&mut self, chan: &mut Chan) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let n = self.device.read(chan, &mut buf, out.len() as u64).expect("read");
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
    }

    /// Read `state.bin` from a frozen context.
    pub fn read_state(&mut self, ctx: u32) -> Vec<u8> {
        let mut chan = self.open_state(ctx).expect("open state.bin");
        self.read_all(&mut chan)
    }

    pub fn ctl_write(&mut self, ctx: u32, text: &str) {
        let mut ctl = self.open_node(ctx, b"ctl", ORDWR);
        self.device.write(&mut ctl, text.as_bytes(), 0).expect("ctl write");
    }

    pub fn alloc_blob(
        &mut self,
        ctx: u32,
        size: u64,
        usage: BlobUsage,
        slot: Option<u32>,
    ) -> BlobInfo {
        self.device.alloc_blob(ctx, size, usage, slot).expect("alloc blob")
    }

    pub fn tracker(&self, ctx: u32) -> &GpuCtxMigTracker {
        self.device.mig_tracker(ctx).expect("context tracker")
    }

    pub fn tracker_mut(&mut self, ctx: u32) -> &mut GpuCtxMigTracker {
        self.device.mig_tracker_mut(ctx).expect("context tracker")
    }
}

impl Default for GpuNode {
    fn default() -> Self {
        Self::new()
    }
}

/// Decode `state.bin` into its header and canonical resource descriptors.
pub fn decode_state(bytes: &[u8]) -> (GpuStateHeader, Vec<GpuResourceDesc>) {
    let header = GpuStateHeader::decode(bytes).expect("state.bin header");
    let mut resources = Vec::with_capacity(header.resource_count as usize);
    for index in 0..header.resource_count as usize {
        let offset = GpuStateHeader::LEN + index * GpuResourceDesc::LEN;
        resources.push(
            GpuResourceDesc::decode(&bytes[offset..offset + GpuResourceDesc::LEN])
                .expect("state.bin resource"),
        );
    }
    assert_eq!(
        bytes.len(),
        GpuStateHeader::LEN + resources.len() * GpuResourceDesc::LEN,
        "state.bin length is exact"
    );
    (header, resources)
}

/// The usage a destination must allocate for a descriptor.
pub fn desc_usage(desc: &GpuResourceDesc) -> BlobUsage {
    if desc.flags & GRES_FLAG_HOST_VISIBLE != 0 {
        BlobUsage::HostMappableStaging
    } else {
        BlobUsage::DeviceRenderTarget
    }
}

/// Whether a descriptor is an immutable Venti-backed weight blob.
pub fn is_venti_weight(desc: &GpuResourceDesc) -> bool {
    desc.flags & GRES_FLAG_VENTI_SCORE != 0
}

/// Whether a descriptor is a `rio` scanout surface.
pub fn is_rio_surface(desc: &GpuResourceDesc) -> bool {
    desc.flags & GRES_FLAG_RIO_SURFACE != 0
}

/// Whether a descriptor is a mutable blob.
pub fn is_mutable_blob(desc: &GpuResourceDesc) -> bool {
    desc.flags & GRES_FLAG_BLOB != 0 && desc.flags & GRES_FLAG_VENTI_SCORE == 0
}

/// The context id a Venus capset was negotiated for.
pub const VENUS_CAPSET: u32 = VIRTIO_GPU_CAPSET_VENUS;

/// The `tag-venti` ctl spelling the device accepts.
pub fn tag_venti_line(res_id: u32, score: &[u8; 32]) -> String {
    let mut text = format!("tag-venti {res_id} ");
    for byte in score {
        text.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        text.push(char::from_digit((byte & 0xF) as u32, 16).unwrap());
    }
    text.push('\n');
    text
}

pub const ORDER_READ: u32 = OREAD;
pub const ORDER_WRITE: u32 = OWRITE;
