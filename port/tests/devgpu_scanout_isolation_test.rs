//! NPU and Mali-display publication must never touch devdraw: the scanout
//! hook stays whatever the active display path installed, no HostBlit hook
//! appears, and the live screen geometry is untouched.

use std::sync::atomic::{AtomicUsize, Ordering};

use port::dat::{ORDWR, OREAD, OWRITE};
use port::devdraw::{self, Framebuffer2D, Rect};
use port::devgpu::{self, MaliDisplayBackend, MaliDisplayMode, MaliPresent, MaliRect};
use port::devnpu::{self, NpuInfo};

static SCANOUT_CALLS: AtomicUsize = AtomicUsize::new(0);

fn sentinel_scanout(_fb: &Framebuffer2D, _dirty: Option<Rect>) -> port::Result<()> {
    SCANOUT_CALLS.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

struct ScanoutNpu;

impl devnpu::NpuBackend for ScanoutNpu {
    fn info(&mut self) -> port::Result<NpuInfo> {
        Ok(NpuInfo { cores: 3, max_model_bytes: 4096, max_tensor_bytes: 4096 })
    }
}

struct ScanoutDisplay;

impl MaliDisplayBackend for ScanoutDisplay {
    fn mode(&mut self) -> port::Result<MaliDisplayMode> {
        Ok(MaliDisplayMode { width: 1920, height: 1080, refresh_hz: 60 })
    }

    fn edid(&mut self) -> port::Result<Vec<u8>> {
        Ok(vec![0x00, 0xff, 0x10, 0x20])
    }

    fn present(&mut self, _request: &MaliPresent) -> port::Result<()> {
        Ok(())
    }

    fn damage(&mut self, _rect: MaliRect) -> port::Result<()> {
        Ok(())
    }
}

#[test]
fn npu_and_mali_display_publication_preserve_devdraw_scanout_and_hostblit() {
    let before_screen = devdraw::live_screen_size();
    devdraw::set_scanout_hook(sentinel_scanout);
    assert_eq!(SCANOUT_CALLS.load(Ordering::Relaxed), 0);

    devnpu::publish_npu(Box::new(ScanoutNpu)).expect("publish NPU");
    devgpu::publish_mali_display(Box::new(ScanoutDisplay)).expect("publish Mali display");
    assert!(devnpu::npu_bound());
    assert!(devgpu::mali_display_bound());

    // The scanout hook is still ours: a console flush reaches the sentinel.
    devdraw::console_write(b"P0\n");
    let after_publish = SCANOUT_CALLS.load(Ordering::Relaxed);
    assert!(after_publish > 0, "NPU publication replaced or removed devdraw's scanout hook");
    assert_eq!(devdraw::live_screen_size(), before_screen, "publication moved the live screen");

    // No HostBlit hook was installed: binding an unknown image through #i
    // fails as a bad image, not as "not a mapped blob".
    let draw_root = devdraw::attach().expect("#i attach");
    let new = devdraw::walk(&draw_root, b"new").expect("walk new");
    let mut ctl = devdraw::open(&new, ORDWR).expect("open new");
    assert_eq!(
        devdraw::write(&mut ctl, b"bind-gpu 999 100\n", 0).unwrap_err(),
        "devdraw: unknown id for draw image"
    );

    // Mali's display nodes talk only to the display backend: present and
    // damage do not reach devdraw's scanout hook or host blit.
    let gpu_root = devgpu::attach().expect("#G attach");
    let mali = devgpu::walk(&gpu_root, b"mali").expect("walk mali");
    let display = devgpu::walk(&mali, b"display").expect("walk display");
    let mut mode = devgpu::open(&devgpu::walk(&display, b"mode").unwrap(), OREAD).unwrap();
    let mut buf = [0u8; 64];
    let n = devgpu::read(&mut mode, &mut buf, 0).expect("read mode") as usize;
    assert_eq!(&buf[..n], b"mode 1920x1080@60\n");
    let mut edid = devgpu::open(&devgpu::walk(&display, b"edid").unwrap(), OREAD).unwrap();
    let n = devgpu::read(&mut edid, &mut buf, 0).expect("read edid") as usize;
    assert_eq!(&buf[..n], b"00ff1020\n");
    let mut present = devgpu::open(&devgpu::walk(&display, b"present").unwrap(), OWRITE).unwrap();
    devgpu::write(&mut present, b"present 1 1\n", 0).expect("present");
    let mut damage = devgpu::open(&devgpu::walk(&display, b"damage").unwrap(), OWRITE).unwrap();
    devgpu::write(&mut damage, b"damage 0 0 8 8\n", 0).expect("damage");
    assert_eq!(
        SCANOUT_CALLS.load(Ordering::Relaxed),
        after_publish,
        "Mali display backend touched devdraw's scanout hook"
    );

    // NPU still refuses every display/drawing endpoint and verb after bind.
    let npu = devgpu::walk(&gpu_root, b"npu").expect("walk npu");
    for name in [b"draw".as_slice(), b"render", b"present", b"display", b"mode", b"edid", b"damage"]
    {
        assert!(devgpu::walk(&npu, name).is_err());
    }
    let clone = devgpu::open(&devgpu::walk(&npu, b"clone").unwrap(), ORDWR).unwrap();
    devgpu::close(&clone);
}
