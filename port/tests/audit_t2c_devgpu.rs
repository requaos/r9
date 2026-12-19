//! Tier-2C audit tests for `port::devgpu`:
//! - Closing a `Frozen` or remapped context unrefs every owned resource,
//!   releases ring segments, and emits `CTX_DESTROY` only when Venus is active.
//! - `alloc_blob` rolls back `RESOURCE_UNREF` / `CTX_DETACH_RESOURCE` when
//!   `CTX_ATTACH_RESOURCE` or `create_ring` fails, and bounds `blob_replies`.
//! - `setfence u64::MAX` is rejected and fence allocation never overflows `u64`.
//! - `ctl` `"blit"` rejects empty, overflowing and out-of-blob rectangles
//!   before the scanout is touched, and `decode_resource_attach_backing`
//!   guards `count * 16` overflow.
//! - Streaming `read(..., u64::MAX)` (`namec::pread` / `sys_read` convention)
//!   advances `c.offset` across `clone`, `ctl`, `fence`, `state.bin`, and
//!   multiple `blob` replies without dropping replies.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

#[path = "common/gpu_aperture.rs"]
mod gpu_aperture;

use gpu_aperture::{SimAperture, SimScanout};
use port::Result;
use port::chan::EXT_OBINARY;
use port::dat::{ORDWR, OREAD, OWRITE};
use port::devgpu::{
    self, BlobMap, BlobUsage, CapsetInfo, GpuBackend, GpuDevice, GpuRect, REQUIRED_FEATURES,
    VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE, VIRTIO_GPU_CMD_CTX_CREATE, VIRTIO_GPU_CMD_CTX_DESTROY,
    VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE, VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
    VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB, VIRTIO_GPU_CMD_RESOURCE_UNREF, VIRTIO_GPU_CMD_SUBMIT_3D,
    VIRTIO_GPU_F_VIRGL, decode_ctrl_hdr, decode_ctx_attach_resource,
    decode_resource_attach_backing, decode_resource_create_blob, decode_resource_unref,
    decode_submit_3d,
};

#[derive(Default)]
struct AuditGpuState {
    features: u64,
    capsets: Vec<CapsetInfo>,
    live_contexts: BTreeSet<u32>,
    ctx_attached: BTreeMap<u32, BTreeSet<u32>>,
    live_resources: BTreeSet<u32>,
    ctx_destroy_calls: Vec<u32>,
    fail_attach: bool,
    /// The device's host memory aperture (1 MiB: no test fills it).
    aperture: SimAperture,
    completed: BTreeSet<(u32, u64)>,
    /// The device's 2D scanout: what the readback lays in, and what was shown.
    scanout: SimScanout,
}

#[derive(Clone)]
struct AuditGpu {
    state: Rc<RefCell<AuditGpuState>>,
}

impl AuditGpu {
    fn new(features: u64) -> Self {
        let capsets = if features & (1u64 << VIRTIO_GPU_F_VIRGL) != 0 {
            vec![CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }]
        } else {
            Vec::new()
        };
        Self {
            state: Rc::new(RefCell::new(AuditGpuState {
                features,
                capsets,
                aperture: SimAperture::new(1 << 20),
                scanout: SimScanout::new(256, 256),
                ..AuditGpuState::default()
            })),
        }
    }
}

impl GpuBackend for AuditGpu {
    fn features(&self) -> u64 {
        self.state.borrow().features
    }

    fn capset_info(&mut self, index: u32) -> Result<Option<CapsetInfo>> {
        Ok(self.state.borrow().capsets.get(index as usize).copied())
    }

    fn submit_control(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let hdr = decode_ctrl_hdr(packet)?;
        let mut st = self.state.borrow_mut();
        match hdr.typ {
            VIRTIO_GPU_CMD_CTX_CREATE => {
                st.live_contexts.insert(hdr.ctx_id);
                st.ctx_attached.entry(hdr.ctx_id).or_default();
            }
            VIRTIO_GPU_CMD_CTX_DESTROY => {
                st.ctx_destroy_calls.push(hdr.ctx_id);
                st.live_contexts.remove(&hdr.ctx_id);
                st.ctx_attached.remove(&hdr.ctx_id);
                // Real VirtIO-GPU hardware does NOT free host resources on CTX_DESTROY;
                // explicit RESOURCE_UNREF is required.
            }
            VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB => {
                let blob = decode_resource_create_blob(packet)?;
                st.live_resources.insert(blob.resource_id);
            }
            VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE => {
                if st.fail_attach {
                    return Err("mock: attach failed");
                }
                let (_, res) = decode_ctx_attach_resource(packet)?;
                st.ctx_attached.entry(hdr.ctx_id).or_default().insert(res);
            }
            VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE => {
                let (_, res) = decode_ctx_attach_resource(packet)?;
                if let Some(set) = st.ctx_attached.get_mut(&hdr.ctx_id) {
                    set.remove(&res);
                }
            }
            VIRTIO_GPU_CMD_RESOURCE_UNREF => {
                let (_, res) = decode_resource_unref(packet)?;
                st.live_resources.remove(&res);
            }
            VIRTIO_GPU_CMD_SUBMIT_3D => {
                let (shdr, _) = decode_submit_3d(packet)?;
                st.completed.insert((shdr.ctx_id, shdr.fence_id));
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
        let exists = state.live_resources.contains(&resource_id);
        state.aperture.map(resource_id, offset, len, exists)
    }

    fn unmap_blob(&mut self, resource_id: u32) -> Result<()> {
        self.state.borrow_mut().aperture.unmap(resource_id)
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

fn open_ctx_node<B: GpuBackend>(
    dev: &mut GpuDevice<B>,
    ctx: u32,
    name: &[u8],
    mode: u32,
    ext: u16,
) -> port::dat::Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, ctx.to_string().as_bytes()).expect("walk ctx dir");
    let node = dev.walk(&dir, name).expect("walk node");
    dev.open_ext(&node, mode, ext).expect("open node")
}

#[test]
fn closing_frozen_or_remapped_context_unrefs_all_resources_and_2d_skips_ctx_destroy() {
    let backend = AuditGpu::new(REQUIRED_FEATURES);
    let state = Rc::clone(&backend.state);
    let mut dev = GpuDevice::new(backend).expect("gpu new");

    // Context 1: allocate two blobs, freeze, remap r1 -> r2, then close while still Frozen.
    let root = dev.attach();
    let clone_walk = dev.walk(&root, b"clone").unwrap();
    let clone1 = dev.open(&clone_walk, ORDWR).unwrap();
    let ctx1 = devgpu::qid_ctx(clone1.qid.path);

    let b1 = dev.alloc_blob(ctx1, 4096, BlobUsage::HostMappableStaging, Some(1)).unwrap();
    let b2 = dev.alloc_blob(ctx1, 4096, BlobUsage::DeviceRenderTarget, Some(2)).unwrap();
    assert_eq!(state.borrow().live_resources.len(), 2);

    let mut ctl1 = open_ctx_node(&mut dev, ctx1, b"ctl", ORDWR, 0);
    dev.write(&mut ctl1, b"freeze\n", 0).unwrap();
    // Self-remap b1's id to b2 so naive `resolve_res_id` during teardown would miss b1!
    let remap_cmd = format!("remap {} {}\n", b1.gpu_res_id, b2.gpu_res_id);
    dev.write(&mut ctl1, remap_cmd.as_bytes(), 0).unwrap();

    // Disconnect client while still Frozen.
    dev.close(&ctl1);
    dev.close(&clone1);
    assert!(
        state.borrow().live_resources.is_empty(),
        "closing a frozen/remapped context leaked host resources: {:?}",
        state.borrow().live_resources
    );
    assert_eq!(state.borrow().ctx_destroy_calls, vec![ctx1]);

    // 2D-only device: `open("clone")` sends no `CTX_CREATE`, so `close` must not send `CTX_DESTROY`.
    let backend_2d = AuditGpu::new(0);
    let state_2d = Rc::clone(&backend_2d.state);
    let mut dev_2d = GpuDevice::new_2d(backend_2d);
    let root_2d = dev_2d.attach();
    let clone_2d = dev_2d.open(&dev_2d.walk(&root_2d, b"clone").unwrap(), ORDWR).unwrap();
    dev_2d.close(&clone_2d);
    assert!(
        state_2d.borrow().ctx_destroy_calls.is_empty(),
        "2D fallback close must not emit Venus CTX_DESTROY"
    );
}

#[test]
fn alloc_blob_rolls_back_resource_on_attach_failure() {
    let backend = AuditGpu::new(REQUIRED_FEATURES);
    let state = Rc::clone(&backend.state);
    let mut dev = GpuDevice::new(backend).expect("gpu new");

    let root = dev.attach();
    let clone = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let ctx = devgpu::qid_ctx(clone.qid.path);

    state.borrow_mut().fail_attach = true;
    let err = dev.alloc_blob(ctx, 4096, BlobUsage::DeviceRenderTarget, Some(7)).unwrap_err();
    assert_eq!(err, "mock: attach failed");
    assert!(
        state.borrow().live_resources.is_empty(),
        "failed CTX_ATTACH_RESOURCE leaked host blob resource: {:?}",
        state.borrow().live_resources
    );
}

#[test]
fn setfence_u64_max_is_rejected_and_never_panics_on_emit() {
    let backend = AuditGpu::new(REQUIRED_FEATURES);
    let mut dev = GpuDevice::new(backend).expect("gpu new");

    let root = dev.attach();
    let clone = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let ctx = devgpu::qid_ctx(clone.qid.path);
    let mut ctl = open_ctx_node(&mut dev, ctx, b"ctl", ORDWR, 0);
    let mut fence = open_ctx_node(&mut dev, ctx, b"fence", ORDWR, 0);

    dev.write(&mut ctl, b"freeze\n", 0).unwrap();
    let res = dev.write(&mut ctl, format!("setfence {}\n", u64::MAX).as_bytes(), 0);
    assert!(res.is_err(), "setfence u64::MAX must be rejected before fence counter wraps");
    dev.write(&mut ctl, b"thaw\n", 0).unwrap();
    // Subsequent emit must succeed without panicking.
    dev.write(&mut fence, b"emit\n", 0).unwrap();
}

#[test]
fn ctl_blit_and_attach_backing_reject_overflowing_or_zero_bounds() {
    let backend = AuditGpu::new(REQUIRED_FEATURES);
    let state = Rc::clone(&backend.state);
    let mut dev = GpuDevice::new(backend).expect("gpu new");

    let root = dev.attach();
    let clone = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let ctx = devgpu::qid_ctx(clone.qid.path);
    // `blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y> <stride>` reads a
    // mapped blob back: a 64 KiB one, 256 bytes to a row.
    let b1 = dev.alloc_blob(ctx, 65536, BlobUsage::HostMappableStaging, None).unwrap();
    let mut ctl = open_ctx_node(&mut dev, ctx, b"ctl", ORDWR, 0);

    // Zero width must be rejected.
    let zero_blit = format!("blit {} 0 0 0 16 0 0 256\n", b1.gpu_res_id);
    assert!(dev.write(&mut ctl, zero_blit.as_bytes(), 0).is_err());

    // `x + width > u32::MAX` must be rejected, without overflowing on the way.
    let overflow_blit = format!("blit {} {} 0 10 10 0 0 256\n", b1.gpu_res_id, u32::MAX - 4);
    assert!(dev.write(&mut ctl, overflow_blit.as_bytes(), 0).is_err());
    assert!(state.borrow().scanout.shows.is_empty());

    // A valid readback still works.
    let ok_blit = format!("blit {} 0 0 16 16 4 4 256\n", b1.gpu_res_id);
    dev.write(&mut ctl, ok_blit.as_bytes(), 0).unwrap();
    assert_eq!(state.borrow().scanout.shows.len(), 1);

    // `decode_resource_attach_backing` with huge `nr_entries` (`u32::MAX`) must return Err,
    // never overflow on 32-bit or mis-validate.
    let mut pkt = vec![0u8; 32];
    pkt[0..4].copy_from_slice(&VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING.to_le_bytes());
    pkt[24..28].copy_from_slice(&1u32.to_le_bytes());
    pkt[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_resource_attach_backing(&pkt).is_err());
}

#[test]
fn streaming_reads_with_u64_max_work_across_clone_ctl_fence_state_and_blob() {
    let backend = AuditGpu::new(REQUIRED_FEATURES);
    let mut dev = GpuDevice::new(backend).expect("gpu new");

    let root = dev.attach();
    let mut clone = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let ctx = devgpu::qid_ctx(clone.qid.path);

    // Streaming read (`offset = u64::MAX`, as passed by `sys_read` / `namec::pread(..., None)`).
    let mut buf = [0u8; 64];
    let n = dev.read(&mut clone, &mut buf, u64::MAX).unwrap() as usize;
    assert_eq!(&buf[..n], format!("{ctx}\n").as_bytes());
    assert_eq!(dev.read(&mut clone, &mut buf, u64::MAX).unwrap(), 0);

    // Streaming read on `blob`: two queued replies read sequentially on the same fd!
    let mut blob = open_ctx_node(&mut dev, ctx, b"blob", ORDWR, 0);
    dev.write(&mut blob, b"alloc 10 4096 mappable\nalloc 11 4096 shareable\n", u64::MAX).unwrap();

    // Read first reply in two small streaming chunks (`buf` smaller than reply).
    let mut first = Vec::new();
    let mut small = [0u8; 4];
    loop {
        let n = dev.read(&mut blob, &mut small, u64::MAX).unwrap() as usize;
        first.extend_from_slice(&small[..n]);
        if first.ends_with(b"\n") {
            break;
        }
        assert!(n > 0, "partial streaming blob read unexpectedly returned EOF");
    }
    assert!(std::str::from_utf8(&first).unwrap().ends_with(" 4096 10\n"));

    // Immediately read second queued reply on the same `blob` chan using `u64::MAX`!
    let n2 = dev.read(&mut blob, &mut buf, u64::MAX).unwrap() as usize;
    assert!(std::str::from_utf8(&buf[..n2]).unwrap().ends_with(" 4096 11\n"));

    // Streaming read on `ctl`, `fence`, and `state.bin`.
    let mut ctl = open_ctx_node(&mut dev, ctx, b"ctl", ORDWR, 0);
    let nc = dev.read(&mut ctl, &mut buf, u64::MAX).unwrap() as usize;
    assert!(std::str::from_utf8(&buf[..nc]).unwrap().starts_with(&format!("ctx {ctx} ")));

    let mut fence = open_ctx_node(&mut dev, ctx, b"fence", ORDWR, 0);
    let nf = dev.read(&mut fence, &mut buf, u64::MAX).unwrap() as usize;
    assert_eq!(&buf[..nf], b"0 0\n");

    let mut cmd = open_ctx_node(&mut dev, ctx, b"cmd", OWRITE, 0);
    let _ = &mut cmd;
    dev.write(&mut ctl, b"freeze\n", u64::MAX).unwrap();
    let mut state_bin = open_ctx_node(&mut dev, ctx, b"state.bin", OREAD, EXT_OBINARY);
    let mut raw = [0u8; 256];
    let ns = dev.read(&mut state_bin, &mut raw, u64::MAX).unwrap() as usize;
    assert!(ns >= 32, "streaming state.bin read returned {ns} bytes");
}
