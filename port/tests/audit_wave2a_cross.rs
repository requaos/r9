#![forbid(unsafe_code)]

use core::sync::atomic::{AtomicUsize, Ordering};
use std::cell::RefCell;

#[path = "common/gpu_aperture.rs"]
mod gpu_aperture;

use gpu_aperture::SimAperture;
use port::Result;
use port::attach::{RingHooks, SharedId, set_ring_hooks_for_test};
use port::dat::{Chan, ORDWR, OREAD, QTDIR, QTFILE, Qid};
use port::devgpu::{BlobMap, CapsetInfo, GpuBackend, GpuDevice, GpuRect, REQUIRED_FEATURES};
use port::devvirtioport::{
    MockVirtioPortBackend, VIRTIO_CONSOLE_DEVICE_ADD, VIRTIO_CONSOLE_DEVICE_READY,
    VIRTIO_CONSOLE_PORT_OPEN, VirtioPortDevice,
};
use port::namec::close_chan;
use port::pgrp::{MREPL, Pgrp};

static RELEASED: AtomicUsize = AtomicUsize::new(0);
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(500);

fn test_create_ring() -> core::result::Result<SharedId, &'static str> {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) as u16;
    Ok(SharedId { slot, generation: 1 })
}

fn test_ring_alive(_id: SharedId) -> bool {
    true
}

fn test_release_ring(_id: SharedId) {
    RELEASED.fetch_add(1, Ordering::SeqCst);
}

/// A Venus device with a host memory aperture: a mappable blob needs one.
struct MiniGpu {
    aperture: RefCell<SimAperture>,
}

impl GpuBackend for MiniGpu {
    fn features(&self) -> u64 {
        REQUIRED_FEATURES
    }
    fn capset_info(&mut self, index: u32) -> Result<Option<CapsetInfo>> {
        if index == 0 {
            Ok(Some(CapsetInfo { index: 0, capset_id: 4, max_version: 1, max_size: 0x1000 }))
        } else {
            Ok(None)
        }
    }
    fn submit_control(&mut self, _packet: &[u8]) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn hostmem_size(&self) -> Option<u64> {
        self.aperture.borrow().size()
    }
    fn map_blob(&mut self, resource_id: u32, offset: u64, len: u64) -> Result<BlobMap> {
        self.aperture.borrow_mut().map(resource_id, offset, len, true)
    }
    fn unmap_blob(&mut self, resource_id: u32) -> Result<()> {
        self.aperture.borrow_mut().unmap(resource_id)
    }
    fn blob_write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> Result<()> {
        self.aperture.borrow_mut().write(resource_id, at, bytes)
    }
    fn blob_read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> Result<()> {
        self.aperture.borrow_mut().read(resource_id, at, out)
    }
    fn fence_completed(&mut self, _ctx_id: u32, _fence_id: u64) -> Result<bool> {
        Ok(true)
    }
    fn host_blit(
        &mut self,
        _ctx: u32,
        _src: u32,
        _dst: u32,
        _sr: GpuRect,
        _dr: GpuRect,
    ) -> Result<()> {
        Ok(())
    }
}

#[test]
fn ring_chan_dup_refcounts_mesh_and_skips_gpu_in_close_chan() {
    set_ring_hooks_for_test(RingHooks {
        create: test_create_ring,
        alive: test_ring_alive,
        release: test_release_ring,
    });
    let base_releases = RELEASED.load(Ordering::SeqCst);

    // 1. DEV_GPU mappable blob channel: close_chan must NOT double-release c.ring.
    let mut gpu =
        GpuDevice::new(MiniGpu { aperture: RefCell::new(SimAperture::new(1 << 20)) }).expect("gpu");
    let gpu_root = gpu.attach();
    let mut clone_ch = gpu.open(&gpu.walk(&gpu_root, b"clone").unwrap(), ORDWR).unwrap();
    let mut id_buf = [0u8; 32];
    let n = gpu.read(&mut clone_ch, &mut id_buf, 0).unwrap() as usize;
    let ctx_dir_name = core::str::from_utf8(&id_buf[..n]).unwrap().trim();
    let ctx_dir = gpu.walk(&gpu_root, ctx_dir_name.as_bytes()).unwrap();
    let mut blob_ch = gpu.open(&gpu.walk(&ctx_dir, b"blob").unwrap(), ORDWR).unwrap();
    gpu.write(&mut blob_ch, b"alloc 1 4096 mappable\n", 0).unwrap();
    assert!(blob_ch.ring_segment().is_some(), "mappable blob must publish ring_segment");

    close_chan(&blob_ch);
    assert_eq!(RELEASED.load(Ordering::SeqCst), base_releases);
    gpu.close(&blob_ch);
    gpu.close(&clone_ch);
    assert_eq!(RELEASED.load(Ordering::SeqCst), base_releases + 1);

    // 2. DEV_MESH anonymous ring channel: Chan::dup retains a second ref; only final close releases.
    let mesh_root = port::mesh::attach(b"").unwrap();
    let mesh_ring_walked = port::mesh::walk(&mesh_root, b"ring").unwrap();
    let mesh_c1 = port::mesh::open(&mesh_ring_walked, ORDWR).unwrap();
    assert!(mesh_c1.ring_segment().is_some());
    let mesh_c2 = mesh_c1.dup();

    close_chan(&mesh_c1);
    assert_eq!(
        RELEASED.load(Ordering::SeqCst),
        base_releases + 1,
        "first close of duplicated mesh ring fd must not release SharedId"
    );
    close_chan(&mesh_c2);
    assert_eq!(
        RELEASED.load(Ordering::SeqCst),
        base_releases + 2,
        "final close of duplicated mesh ring fd must release SharedId"
    );
}

#[test]
fn virtioport_ref_open_retains_guest_open_until_last_close() {
    let mut backend = MockVirtioPortBackend::new();
    backend.push_control_event(0, VIRTIO_CONSOLE_DEVICE_READY, 1);
    backend.push_control_event(1, VIRTIO_CONSOLE_DEVICE_ADD, 1);
    let mut dev = VirtioPortDevice::new(backend).unwrap();
    dev.poll();

    let root = dev.attach();
    let walked = dev.walk(&root, b"port1").unwrap();
    let opened = dev.open(&walked, ORDWR).unwrap();

    dev.ref_open(opened.qid.path);
    dev.close(&opened);
    let events_mid = dev.backend().sent_events();
    assert!(
        !events_mid.contains(&(1, VIRTIO_CONSOLE_PORT_OPEN, 0)),
        "closing first copy must not send PORT_OPEN(0): {events_mid:?}"
    );

    dev.close(&opened);
    let events_end = dev.backend().sent_events();
    assert!(
        events_end.contains(&(1, VIRTIO_CONSOLE_PORT_OPEN, 0)),
        "closing final copy must send PORT_OPEN(0): {events_end:?}"
    );
}

#[test]
fn pgrp_bind_reclaim_returns_failed_source_and_mrepl_evicted_chans() {
    let mut pg = Pgrp::new();
    let target_dir = Chan::new(0, Qid { path: 10, vers: 0, typ: QTDIR }, OREAD);
    let bad_file = Chan::new(0, Qid { path: 11, vers: 0, typ: QTFILE }, OREAD);

    let Err((err, returned)) = pg.bind_reclaim(bad_file, &target_dir, MREPL) else {
        panic!("dir/file mismatch must fail");
    };
    assert!(err.contains("mismatch"));
    assert_eq!(returned.qid.path, 11);

    let first_mount = Chan::new(0, Qid { path: 20, vers: 0, typ: QTDIR }, OREAD);
    let Ok((_, evicted0)) = pg.bind_reclaim(first_mount, &target_dir, MREPL) else {
        panic!("first bind must succeed");
    };
    assert!(evicted0.is_empty());

    let second_mount = Chan::new(0, Qid { path: 21, vers: 0, typ: QTDIR }, OREAD);
    let Ok((_, evicted1)) = pg.bind_reclaim(second_mount, &target_dir, MREPL) else {
        panic!("mrepl replace must succeed");
    };
    assert_eq!(evicted1.len(), 2, "MREPL replacement must return old from + chain chans");
    assert!(evicted1.iter().any(|c| c.qid.path == 10));
    assert!(evicted1.iter().any(|c| c.qid.path == 20));
}
