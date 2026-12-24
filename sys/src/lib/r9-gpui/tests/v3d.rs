mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::{AtlasKind, GlyphKey};
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterError, R9Platform, ScenePresenter,
    V3dBo, V3dDevice, V3dDeviceInfo, V3dJobBo, V3dPresenter, V3dStats, V3dSubmit,
    V3dWindowFactory, WindowOptions, WindowRenderPath,
};

#[derive(Default)]
struct MockState {
    next_id: u32,
    mem: HashMap<u32, Vec<u8>>,
    sizes: HashMap<u32, u32>,
    allocs: Vec<(u32, u32)>,
    submits: Vec<V3dSubmit>,
    flips: Vec<bool>,
    waited: Vec<u64>,
    next_fence: u64,
    fail_submit: bool,
    fail_info: bool,
    fail_alloc_all: bool,
    fail_alloc_at_least: Option<u32>,
    reset_calls: u32,
    stats_calls: u32,
    selftest_calls: u32,
    record_writes: bool,
    writes: Vec<(u32, u32, Vec<u8>)>,
    stats: V3dStats,
}

struct MockDevice {
    state: Rc<RefCell<MockState>>,
    info: V3dDeviceInfo,
}

impl MockDevice {
    fn new() -> (Self, Rc<RefCell<MockState>>) {
        let state = Rc::new(RefCell::new(MockState::default()));
        let info = V3dDeviceInfo {
            width: 1280,
            height: 720,
            pitch: 5120,
            front_gpu_va: 0x2000_0000,
            back_gpu_va: Some(0x2016_8000),
        };
        (Self { state: Rc::clone(&state), info }, state)
    }
}

impl V3dDevice for MockDevice {
    fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError> {
        if self.state.borrow().fail_info {
            return Err(PresenterError::Io(std::io::Error::other("mock info failure")));
        }
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<V3dBo, PresenterError> {
        let mut state = self.state.borrow_mut();
        state.allocs.push((size, align));
        if state.fail_alloc_all
            || state.fail_alloc_at_least.is_some_and(|min| size >= min)
        {
            return Err(PresenterError::Io(std::io::Error::other("mock alloc failure")));
        }
        state.next_id += 1;
        let id = state.next_id;
        let gpu_va = 0x1000_0000 + id * 0x0100_0000;
        state.mem.insert(id, vec![0u8; size as usize]);
        state.sizes.insert(id, size);
        Ok(V3dBo { id, gpu_va, size })
    }

    fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        state.mem.remove(&bo.id);
        state.sizes.remove(&bo.id);
        Ok(())
    }

    fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        let record = state.record_writes;
        if record {
            state.writes.push((bo.id, offset, data.to_vec()));
        }
        let mem = state
            .mem
            .get_mut(&bo.id)
            .ok_or_else(|| PresenterError::Io(std::io::Error::other("missing BO")))?;
        let start = offset as usize;
        let end = start + data.len();
        if end > mem.len() {
            return Err(PresenterError::Io(std::io::Error::other("BO write out of range")));
        }
        mem[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
        let state = self.state.borrow();
        let mem = state
            .mem
            .get(&bo.id)
            .ok_or_else(|| PresenterError::Io(std::io::Error::other("missing BO")))?;
        let start = offset as usize;
        let end = start + out.len();
        if end > mem.len() {
            return Err(PresenterError::Io(std::io::Error::other("BO read out of range")));
        }
        out.copy_from_slice(&mem[start..end]);
        Ok(())
    }

    fn submit(&mut self, submit: &V3dSubmit) -> Result<u64, PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_submit {
            return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
        }
        for bo in &submit.write_bos {
            if !state.mem.contains_key(&bo.id) {
                return Err(PresenterError::Io(std::io::Error::other("unknown submitted BO")));
            }
        }
        if submit.rcl.bo.id == 0 || submit.rcl.end == 0 {
            return Err(PresenterError::Io(std::io::Error::other("empty RCL")));
        }
        if let Some(bcl) = submit.bcl {
            if bcl.bo.id == 0 || bcl.end == 0 {
                return Err(PresenterError::Io(std::io::Error::other("empty BCL")));
            }
        }
        state.next_fence += 1;
        state.submits.push(submit.clone());
        Ok(state.next_fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        self.state.borrow_mut().waited.push(fence);
        Ok(())
    }

    fn flip(&mut self, back: bool) -> Result<(), PresenterError> {
        self.state.borrow_mut().flips.push(back);
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PresenterError> {
        self.state.borrow_mut().reset_calls += 1;
        Ok(())
    }

    fn stats(&mut self) -> Result<V3dStats, PresenterError> {
        let mut state = self.state.borrow_mut();
        state.stats_calls += 1;
        Ok(state.stats)
    }

    fn selftest(&mut self) -> Result<(), PresenterError> {
        self.state.borrow_mut().selftest_calls += 1;
        Ok(())
    }
}

fn test_scene(mono: r9_gpui::AtlasTile, poly: r9_gpui::AtlasTile) -> Scene {
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color(0x1010_20FF);
    scene.push(ScenePrimitive::Quad(
        Quad::new(Rectangle::from_coords(20, 20, 300, 160), Color::rgba(240, 240, 240, 220))
            .with_border(Color::RED, [2.0; 4])
            .with_radius([8.0; 4]),
    ));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(40, 200, 200, 260),
        Color::ACCENT_BLUE,
    )));
    scene.push(ScenePrimitive::Shadow(Shadow::new(
        Rectangle::from_coords(320, 40, 500, 180),
        Color::rgba(0, 0, 0, 120),
        12.0,
    )));
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(60, 60, 92, 92),
        mono,
        Color::WHITE,
    )));
    scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(120, 60, 160, 100),
        poly,
    )));
    scene.push(ScenePrimitive::Underline(Underline::new(
        Rectangle::from_coords(60, 140, 280, 144),
        Color::GREEN,
        2.0,
    )));
    scene
}

#[test]
fn v3d_presenter_compiles_scene_and_alternates_scanout() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mono_key = GlyphKey::new(1, 65, 16, AtlasKind::Monochrome);
    let mono = presenter
        .atlas_mut()
        .insert(mono_key, 2, 2, &[0x40, 0x80, 0xc0, 0xff])
        .expect("mono glyph");
    let poly_key = GlyphKey::new(2, 66, 16, AtlasKind::Polychrome);
    let poly = presenter
        .atlas_mut()
        .insert(poly_key, 2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255])
        .expect("poly glyph");
    let scene = test_scene(mono, poly);
    assert!(presenter.uses_gpu());
    assert_eq!(presenter.capabilities(), PresenterCapabilities::ALL);

    let frame0: PresentedFrame = presenter.render(&scene).expect("frame 0");
    assert!(!frame0.software);
    assert_eq!(frame0.width, 1280);
    assert_eq!(frame0.height, 720);
    assert_eq!(frame0.primitives, 6);
    assert!(frame0.draw_calls >= 6);
    assert_eq!(frame0.atlas_uploads, 2);

    let frame1 = presenter.render(&scene).expect("frame 1");
    assert_eq!(frame0.fence, Some(1));
    assert_eq!(frame1.fence, Some(2));

    let state = state.borrow();
    assert_eq!(state.submits.len(), 2);
    assert_eq!(state.flips, vec![true]);
    let submit0 = &state.submits[0];
    assert!(submit0.bcl.is_some());
    assert_eq!(submit0.target_gpu_va, state.submits[0].target_gpu_va);
    assert_ne!(state.submits[0].target_gpu_va, state.submits[1].target_gpu_va);
    let bcl = submit0.bcl.expect("bcl");
    let bcl_bytes = &state.mem[&bcl.bo.id][..bcl.end as usize];
    assert_eq!(bcl_bytes[0], 0x78);
    assert_eq!(bcl_bytes.last().copied(), Some(0x04));
    assert!(bcl_bytes.contains(&0x24));
    assert!(bcl_bytes.contains(&0x40));
    let rcl_bytes = &state.mem[&submit0.rcl.bo.id][..submit0.rcl.end as usize];
    assert_eq!(rcl_bytes[0], 0x79);
    assert_eq!(state.waited, vec![1, 2]);
    let has_mono = state.sizes.values().any(|s| *s == 1024 * 1024);
    let has_poly = state.sizes.values().any(|s| *s == 4 * 1024 * 1024);
    assert!(has_mono && has_poly);
}

#[test]
fn v3d_factory_without_device_reports_no_gpu_for_software_fallback() {
    let factory = V3dWindowFactory::unavailable();
    let err = factory.create(640, 480).err().expect("no V3D device");
    assert!(matches!(err, PresenterError::NoGpu));
    let (device, _) = MockDevice::new();
    let factory = V3dWindowFactory::new(Rc::new(RefCell::new(
        Box::new(device) as Box<dyn V3dDevice>
    )));
    let mut presenter = factory.create(640, 480).expect("presenter");
    assert!(presenter.resize(320, 200).is_ok());
    let frame = presenter
        .render(&Scene::new(Rectangle::from_coords(0, 0, 320, 200)))
        .expect("empty scene clear");
    assert_eq!(frame.width, 320);
    assert_eq!(frame.height, 200);
    assert!(presenter.uses_gpu());
}

// ---------------------------------------------------------------------------
// NamespaceV3dDevice transport tests over injected #G/v3d I/O.
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::io;

use r9_gpui::{NamespaceV3dDevice, V3dMapping, V3dNamespaceIo};

fn zero_stats_line() -> String {
    "attempted 0 completed 0 failed 0 busy_ns 0 bin_ns 0 render_ns 0 resets 0 overflows 0 faults 0 timeouts 0 recoveries 0 recover_failed 0\n".to_owned()
}

#[derive(Default)]
struct NsState {
    commands: Vec<String>,
    fence_cmds: Vec<String>,
    replies: VecDeque<Vec<u8>>,
    pending_reply: Vec<u8>,
    backend_bos: HashMap<u32, (u32, u32)>, // slot -> (gpu_va, size)
    next_slot: u32,
    fence: u64,
    flips: Vec<bool>,
    mapped: Vec<(u32, usize)>,
    stats: String,
    stats_reads: u32,
    selftest_calls: u32,
}

struct NsMapping {
    data: Box<[u8]>,
}

impl V3dMapping for NsMapping {
    fn as_slice(&self) -> &[u8] {
        &self.data
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.data
    }
}

#[derive(Clone)]
struct MockIo {
    state: Rc<RefCell<NsState>>,
    info: String,
    info_sent: Rc<RefCell<bool>>,
}

impl MockIo {
    fn new(info: &str) -> (Self, Rc<RefCell<NsState>>) {
        Self::new_with_stats(info, &zero_stats_line())
    }

    fn new_with_stats(info: &str, stats: &str) -> (Self, Rc<RefCell<NsState>>) {
        let state = Rc::new(RefCell::new(NsState {
            stats: stats.to_owned(),
            ..NsState::default()
        }));
        (
            Self {
                state: Rc::clone(&state),
                info: info.to_owned(),
                info_sent: Rc::new(RefCell::new(false)),
            },
            state,
        )
    }
}

impl V3dNamespaceIo for MockIo {
    type Mapping = NsMapping;

    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8(data.to_vec()).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        for line in text.lines() {
            state.commands.push(line.to_owned());
            let mut words = line.split_ascii_whitespace();
            match words.next() {
                Some("alloc") => {
                    let size: u32 = words.next().unwrap().parse().unwrap();
                    let _align: u32 = words.next().unwrap().parse().unwrap();
                    state.next_slot += 1;
                    let slot = state.next_slot;
                    let gpu_va = 0x1000_0000 + slot * 0x0100_0000;
                    state.backend_bos.insert(slot, (gpu_va, size));
                    state.replies.push_back(format!("{slot} {gpu_va} {size}\n").into_bytes());
                }
                Some("free") => {
                    let slot: u32 = words.next().unwrap().parse().unwrap();
                    if state.backend_bos.remove(&slot).is_none() {
                        return Err(io::Error::other("mock: unknown BO"));
                    }
                }
                Some("submit") | Some("submit-rcl") => {
                    state.fence += 1;
                    let fence = state.fence;
                    state.replies.push_back(format!("{fence}\n").into_bytes());
                }
                Some("flip") => {
                    let back: u32 = words.next().unwrap().parse().unwrap();
                    state.flips.push(back == 1);
                }
                Some("selftest") => {
                    if words.next().is_some() {
                        return Err(io::Error::other("mock: trailing selftest args"));
                    }
                    state.selftest_calls += 1;
                }
                Some(other) => return Err(io::Error::other(format!("mock: unknown verb {other}"))),
                None => {}
            }
        }
        Ok(())
    }

    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.borrow_mut();
        if state.pending_reply.is_empty() {
            let Some(reply) = state.replies.pop_front() else {
                return Ok(0);
            };
            state.pending_reply = reply;
        }
        let n = out.len().min(state.pending_reply.len());
        out[..n].copy_from_slice(&state.pending_reply[..n]);
        state.pending_reply.drain(..n);
        Ok(n)
    }

    fn write_fence(&mut self, data: &[u8]) -> io::Result<()> {
        let text = String::from_utf8(data.to_vec()).map_err(io::Error::other)?;
        self.state.borrow_mut().fence_cmds.push(text.trim().to_owned());
        Ok(())
    }

    fn read_info(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut sent = self.info_sent.borrow_mut();
        if *sent {
            return Ok(0);
        }
        *sent = true;
        let bytes = self.info.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.borrow_mut();
        state.stats_reads += 1;
        let bytes = state.stats.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn map_bo(&mut self, slot: u32, len: usize) -> io::Result<Self::Mapping> {
        let mut state = self.state.borrow_mut();
        let Some((_, size)) = state.backend_bos.get(&slot).copied() else {
            return Err(io::Error::other("mock: map unknown BO"));
        };
        if len != size as usize {
            return Err(io::Error::other("mock: map length mismatch"));
        }
        state.mapped.push((slot, len));
        Ok(NsMapping { data: vec![0u8; len].into_boxed_slice() })
    }
}

#[test]
fn namespace_device_speaks_v3d_protocol_and_maps_bos() {
    let info = format!(
        "v3d 4.2 width 640 height 480 pitch 2560 front {} back {}\n",
        0x2000_0000u32,
        0x2012_c000u32
    );
    let (io, state) = MockIo::new(&info);
    let mut dev = NamespaceV3dDevice::with_io(io).expect("namespace device");
    let info = dev.info().expect("info");
    assert_eq!(info.width, 640);
    assert_eq!(info.height, 480);
    assert_eq!(info.pitch, 2560);
    assert_eq!(info.front_gpu_va, 0x2000_0000);
    assert_eq!(info.back_gpu_va, Some(0x2012_c000));

    let bo = dev.alloc_bo(4096, 64).expect("alloc");
    assert_eq!(bo.id, 1);
    assert_eq!(bo.gpu_va, 0x1100_0000);
    assert_eq!(bo.size, 4096);
    dev.write_bo(&bo, 16, b"hello").expect("write");
    let mut out = [0u8; 5];
    dev.read_bo(&bo, 16, &mut out).expect("read");
    assert_eq!(&out, b"hello");
    assert!(dev.write_bo(&bo, 4094, b"abc").is_err());

    let rcl = dev.alloc_bo(4096, 64).expect("rcl");
    let fence = dev
        .submit(&V3dSubmit {
            bcl: Some(V3dJobBo { bo, end: 64 }),
            rcl: V3dJobBo { bo: rcl, end: 128 },
            write_bos: Vec::new(),
            target_gpu_va: 0x2000_0000,
            tile_alloc_gpu_va: 0x1000_0000,
            tile_alloc_size: 0x80000,
        })
        .expect("submit");
    assert_eq!(fence, 1);
    dev.wait_fence(fence).expect("wait");
    dev.flip(true).expect("flip");
    dev.free_bo(&rcl).expect("free rcl");
    drop(dev);

    let state = state.borrow();
    assert_eq!(
        state.commands,
        vec![
            "alloc 4096 64",
            "alloc 4096 64",
            "submit 1 64 2 128 536870912 268435456 524288 write",
            "flip 1",
            "free 2",
            "free 1",
        ]
    );
    assert_eq!(state.fence_cmds, vec!["wait 1"]);
    assert_eq!(state.flips, vec![true]);
    assert_eq!(state.mapped, vec![(1, 4096), (2, 4096)]);
    assert!(state.backend_bos.is_empty());
}

#[test]
fn namespace_device_emits_explicit_deduped_write_list() {
    let info = "v3d 4.2 width 64 height 64 pitch 256 front 1 back 0\n";
    let (io, state) = MockIo::new(info);
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    let bcl = dev.alloc_bo(4096, 64).expect("bcl");
    let rcl = dev.alloc_bo(4096, 64).expect("rcl");
    let data = dev.alloc_bo(1024, 64).expect("data");
    let fence = dev
        .submit(&V3dSubmit {
            bcl: Some(V3dJobBo { bo: bcl, end: 64 }),
            rcl: V3dJobBo { bo: rcl, end: 128 },
            write_bos: vec![data, data, rcl, bcl],
            target_gpu_va: 0x2000_0000,
            tile_alloc_gpu_va: 0x1000_0000,
            tile_alloc_size: 0x80000,
        })
        .expect("submit");
    assert_eq!(fence, 1);
    let fence2 = dev
        .submit(&V3dSubmit {
            bcl: None,
            rcl: V3dJobBo { bo: rcl, end: 32 },
            write_bos: Vec::new(),
            target_gpu_va: 0x2000_0000,
            tile_alloc_gpu_va: 0,
            tile_alloc_size: 0,
        })
        .expect("submit-rcl");
    assert_eq!(fence2, 2);
    let bogus = V3dBo { id: 99, gpu_va: 0x9000_0000, size: 64 };
    let before = state.borrow().commands.len();
    assert!(dev
        .submit(&V3dSubmit {
            bcl: Some(V3dJobBo { bo: bcl, end: 64 }),
            rcl: V3dJobBo { bo: rcl, end: 128 },
            write_bos: vec![bogus],
            target_gpu_va: 0x2000_0000,
            tile_alloc_gpu_va: 0,
            tile_alloc_size: 0,
        })
        .is_err());
    assert_eq!(state.borrow().commands.len(), before, "unknown write BO emits no ctl line");
    assert_eq!(
        state.borrow().commands,
        vec![
            "alloc 4096 64",
            "alloc 4096 64",
            "alloc 1024 64",
            "submit 1 64 2 128 536870912 268435456 524288 write 3 2 1",
            "submit-rcl 2 32 536870912 write",
        ]
    );
}

#[test]
fn namespace_device_reads_stats_runs_selftest_and_fence_reset() {
    let info = "v3d 4.2 width 64 height 64 pitch 256 front 1 back 0\n";
    let stats = "attempted 9 completed 8 failed 1 busy_ns 111 bin_ns 222 render_ns 333 resets 4 overflows 5 faults 6 timeouts 7 recoveries 2 recover_failed 1\n";
    let (io, state) = MockIo::new_with_stats(info, stats);
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    let expected = V3dStats {
        attempted: 9,
        completed: 8,
        failed: 1,
        busy_ns: 111,
        bin_ns: 222,
        render_ns: 333,
        resets: 4,
        overflows: 5,
        faults: 6,
        timeouts: 7,
        recoveries: 2,
        recover_failed: 1,
    };
    assert_eq!(dev.stats().expect("stats"), expected);
    state.borrow_mut().stats = stats.replace("attempted 9", "attempted 10");
    let refreshed = dev.stats().expect("fresh stats");
    assert_eq!(refreshed.attempted, 10);
    assert_eq!(state.borrow().stats_reads, 2);

    dev.selftest().expect("selftest");
    assert_eq!(state.borrow().selftest_calls, 1);
    dev.reset().expect("reset");
    assert_eq!(state.borrow().fence_cmds, vec!["reset"]);
    assert_eq!(state.borrow().commands, vec!["selftest"]);

    let (io, _) = MockIo::new_with_stats(info, "attempted 1 completed 1\n");
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    assert!(matches!(dev.stats(), Err(PresenterError::Io(_))));
    let (io, _) = MockIo::new_with_stats(info, &stats.replace("resets 4", "resets nope"));
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    assert!(matches!(dev.stats(), Err(PresenterError::Io(_))));
    let (io, _) = MockIo::new_with_stats(info, &stats.replace("resets 4", "resets 4"));
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    assert!(dev.stats().is_ok());
    let (io, _) = MockIo::new_with_stats(info, &format!("{stats}attempted 1\n"));
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    assert!(matches!(dev.stats(), Err(PresenterError::Io(_))));
}

#[test]
fn namespace_device_rejects_bad_info_and_unknown_bo() {
    let (io, _) = MockIo::new("nope 4.2 width 1 height 1 pitch 4 front 1 back 0\n");
    let err = NamespaceV3dDevice::with_io(io).err().expect("bad header");
    assert!(matches!(err, PresenterError::Io(_)));

    let info = "v3d 4.2 width 64 height 64 pitch 256 front 1 back 0\n";
    let (io, state) = MockIo::new(info);
    let mut dev = NamespaceV3dDevice::with_io(io).expect("device");
    let bo = V3dBo { id: 9, gpu_va: 0x1000, size: 64 };
    assert!(dev.write_bo(&bo, 0, &[0]).is_err());
    assert!(dev.free_bo(&bo).is_err());
    let rcl = dev.alloc_bo(4096, 64).expect("alloc");
    let err = dev
        .submit(&V3dSubmit {
            bcl: None,
            rcl: V3dJobBo { bo: rcl, end: 32 },
            write_bos: Vec::new(),
            target_gpu_va: 1,
            tile_alloc_gpu_va: 0,
            tile_alloc_size: 0,
        })
        .expect("submit-rcl");
    assert_eq!(err, 1);
    assert!(state
        .borrow()
        .commands
        .contains(&"submit-rcl 1 32 1 write".to_owned()));
}

#[test]
fn namespace_device_drives_v3d_presenter_and_flips_scanout() {
    let info = format!(
        "v3d 4.2 width 1280 height 720 pitch 5120 front {} back {}\n",
        0x2000_0000u32,
        0x2016_8000u32
    );
    let (io, state) = MockIo::new(&info);
    let device = NamespaceV3dDevice::with_io(io).expect("device");
    let shared: Rc<RefCell<Box<dyn V3dDevice>>> =
        Rc::new(RefCell::new(Box::new(device) as Box<dyn V3dDevice>));
    let mut presenter = V3dPresenter::from_shared(Rc::clone(&shared), 1280, 720).expect("presenter");
    let _factory = V3dWindowFactory::new(shared);
    assert!(state.borrow().commands.iter().any(|c| c == "alloc 1048576 64"));
    assert!(state.borrow().commands.iter().any(|c| c == "alloc 4194304 64"));
    let key = GlyphKey::new(3, 67, 16, AtlasKind::Monochrome);
    let tile = presenter
        .atlas_mut()
        .insert(key, 2, 2, &[0x10, 0x20, 0x30, 0xff])
        .expect("glyph");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(0, 0, 64, 64),
        Color::WHITE,
    )));
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(64, 64, 96, 96),
        tile,
        Color::WHITE,
    )));

    for (frame_no, expected_flips) in [(0usize, 0usize), (1, 1), (2, 2)] {
        let frame = presenter.render(&scene).expect("frame");
        assert!(!frame.software);
        assert_eq!(frame.fence, Some(frame_no as u64 + 1));
        let observed = state.borrow();
        assert_eq!(observed.flips.len(), expected_flips);
        assert_eq!(observed.fence_cmds.len(), frame_no + 1);
    }
    let observed = state.borrow();
    assert_eq!(observed.flips, vec![true, false]);
    assert_eq!(observed.fence_cmds, vec!["wait 1", "wait 2", "wait 3"]);
    assert_eq!(observed.commands.iter().filter(|c| c.starts_with("submit ")).count(), 3);
    assert!(observed.commands.iter().any(|c| c.starts_with("alloc 1048576 64")));
    let submits: Vec<&String> = observed
        .commands
        .iter()
        .filter(|c| c.starts_with("submit "))
        .collect();
    assert!(submits_ends(submits[0], "write 1 2 3 4 6"), "{}", submits[0]);
    assert!(submits_ends(submits[1], "write 2 3 4"), "{}", submits[1]);
    assert!(submits_ends(submits[2], "write 2 3 4"), "{}", submits[2]);
}

fn submits_ends(command: &str, suffix: &str) -> bool {
    command.ends_with(&format!(" {suffix}"))
}


fn read_bits(bytes: &[u8], start: usize, width: usize) -> u64 {
    let mut value = 0u64;
    for i in 0..width {
        let bit = start + i;
        let b = (bytes[bit / 8] >> (bit % 8)) & 1;
        value |= (b as u64) << i;
    }
    value
}

fn read_u32(mem: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(mem[offset..offset + 4].try_into().unwrap())
}

fn find_bo_id(state: &MockState, gpu_va: u32) -> (u32, u32) {
    for (id, mem) in &state.mem {
        let bo_va = 0x1000_0000u64 + u64::from(*id) * 0x0100_0000;
        if u64::from(gpu_va) >= bo_va && u64::from(gpu_va) < bo_va + mem.len() as u64 {
            return (*id, bo_va as u32);
        }
    }
    panic!("no BO contains GPU VA {gpu_va:#x}");
}

#[test]
fn v3d_presenter_alternates_front_and_back_scanout() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    let front = 0x2000_0000u32;
    let back = 0x2016_8000u32;
    for (i, expected_target, expected_flips) in
        [(0u64, front, 0usize), (1, back, 1), (2, front, 2), (3, back, 3)]
    {
        let frame = presenter.render(&scene).expect("frame");
        assert_eq!(
            frame.presentation,
            Presentation::V3dTarget { target: expected_target, fence: i + 1 }
        );
        assert_eq!(state.borrow().flips.len(), expected_flips);
        let _ = i;
    }
    let state = state.borrow();
    assert_eq!(state.flips, vec![true, false, true]);
    assert_eq!(state.waited, vec![1, 2, 3, 4]);
    for submit in &state.submits {
        let rcl = &state.mem[&submit.rcl.bo.id];
        assert_eq!(rcl[9], 121);
        assert_eq!(rcl[10] & 0x0f, 3);
        assert_eq!(u32::from_le_bytes(rcl[11..15].try_into().unwrap()), 0xFF00_0000);
    }
}

#[test]
fn v3d_presenter_emits_valid_bcl_records_and_uniform_streams() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mono_key = GlyphKey::new(1, 65, 16, AtlasKind::Monochrome);
    let mono = presenter
        .atlas_mut()
        .insert(mono_key, 2, 2, &[0x40, 0x80, 0xc0, 0xff])
        .expect("mono");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color(0x1122_3344);
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(20, 20, 100, 100),
        Color::rgba(0x10, 0x20, 0x30, 0xff),
    )));
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(200, 100, 232, 132),
        mono,
        Color::rgba(0xff, 0x80, 0x40, 0x80),
    )));
    let frame = presenter.render(&scene).expect("frame");
    assert_eq!(frame.fence, Some(1));
    let state = state.borrow();
    let submit = &state.submits[0];
    let bcl = submit.bcl.expect("bcl");
    let data_bo = submit
        .write_bos
        .iter()
        .find(|bo| bo.size == 256 * 1024)
        .copied()
        .expect("data BO is written");
    assert_eq!(data_bo.id, 2, "data BO is the second allocation");
    assert!(!submit.write_bos.iter().any(|bo| bo.id == 5), "tile alloc is GPU-owned");
    let bcl_bytes = &state.mem[&bcl.bo.id][..bcl.end as usize];

    // BCL packet stream: viewport and clipper state precede two draws.
    let mut p = 0usize;
    let mut ops = Vec::new();
    while p < bcl_bytes.len() {
        let op = bcl_bytes[p];
        ops.push(op);
        let len = match op {
            4 | 6 | 19 => 1,
            92 | 64 | 87 => 5,
            71 => 2,
            120 | 107 | 108 | 110 | 111 | 109 => 9,
            96 => 4,
            36 => 10,
            83 => 2,
            84 => 5,
            other => panic!("unexpected BCL opcode {other}"),
        };
        p += len;
    }
    assert_eq!(p, bcl_bytes.len());
    assert_eq!(ops[0], 120);
    let vp_pos = bcl_bytes.iter().position(|&b| b == 108).unwrap();
    assert_eq!(read_u32(bcl_bytes, vp_pos + 1), 640 << 8);
    assert_eq!(read_u32(bcl_bytes, vp_pos + 5), 360 << 8);
    assert_eq!(bcl_bytes[vp_pos + 9], 110);
    assert_eq!(f32::from_bits(read_u32(bcl_bytes, vp_pos + 10)), 640.0 * 256.0);
    assert_eq!(f32::from_bits(read_u32(bcl_bytes, vp_pos + 14)), 360.0 * 256.0);

    // First draw: solid quad shader state record.
    let draw0_state_pos = bcl_bytes.iter().position(|&b| b == 64).unwrap();
    let state_va = {
        let b = &bcl_bytes[draw0_state_pos + 1..draw0_state_pos + 5];
        ((((b[0] as u32) >> 5) & 7) | ((b[1] as u32) << 3) | ((b[2] as u32) << 11) | ((b[3] as u32) << 19))
            << 5
    };
    let (data_id, data_va) = find_bo_id(&state, state_va);
    assert_eq!(data_id, data_bo.id);
    let data = &state.mem[&data_id];
    let record_off = (state_va - data_va) as usize;
    let record = &data[record_off..record_off + 36];
    assert_eq!(read_bits(record, 1, 1), 1, "clipping enabled");
    assert_eq!(read_bits(record, 9, 1), 1, "early-z test off");
    assert_eq!(read_bits(record, 18, 1), 1, "implicit point/line varyings off");
    assert_eq!(read_bits(record, 96, 1), 1, "fragment 4-way threadable");
    assert_eq!(read_bits(record, 97, 1), 0, "fragment not single-seg");
    assert_eq!(read_bits(record, 98, 1), 1);
    assert_eq!(read_bits(record, 160, 1), 1);
    assert_eq!(read_bits(record, 161, 1), 1);
    assert_eq!(read_bits(record, 162, 1), 1);
    assert_eq!(read_bits(record, 224, 1), 1);
    assert_eq!(read_bits(record, 225, 1), 1);
    assert_eq!(read_bits(record, 226, 1), 1);
    let code_va = 0x1000_0000u64 + 1 * 0x0100_0000;
    assert_eq!(read_bits(record, 99, 29) << 3, code_va + 512);
    assert_eq!(read_bits(record, 163, 29) << 3, code_va + 256);
    assert_eq!(read_bits(record, 227, 29) << 3, code_va + 0);
    assert_eq!(read_bits(record, 192, 32), u64::from(data_va + 0));
    assert_eq!(read_bits(record, 256, 32), u64::from(data_va + 0));
    let fs_uniforms = read_bits(record, 128, 32) as u32;
    assert_eq!(fs_uniforms, data_va + record_off as u32 + 68);
    assert_eq!(read_bits(record, 64, 32), u64::from(data_va + 64));

    let attr0 = &data[record_off + 36..record_off + 52];
    let attr1 = &data[record_off + 52..record_off + 68];
    assert_eq!(read_bits(attr0, 40, 4), 4);
    assert_eq!(read_bits(attr0, 44, 4), 4);
    assert_eq!(read_bits(attr0, 64, 32), 24);
    assert_eq!(read_bits(attr0, 96, 32), 0x00ff_ffff);
    assert_eq!(read_bits(attr1, 0, 32), read_bits(attr0, 0, 32) + 16);
    assert!(read_bits(attr0, 0, 32) >= u64::from(data_va));
    assert_eq!(read_bits(attr1, 32, 2), 2);
    assert_eq!(read_bits(attr1, 40, 4), 2);
    assert_eq!(read_bits(attr1, 44, 4), 2);
    let vertex_va = read_bits(attr0, 0, 32) as u32;
    let vertex_off = (vertex_va - data_va) as usize;
    let v0 = &data[vertex_off..vertex_off + 24];
    assert!((f32::from_le_bytes(v0[0..4].try_into().unwrap()) - (20.0 / 1280.0 * 2.0 - 1.0)).abs() < 1e-6);
    assert!((f32::from_le_bytes(v0[4..8].try_into().unwrap()) - (20.0 / 720.0 * 2.0 - 1.0)).abs() < 1e-6);
    assert_eq!(f32::from_le_bytes(v0[8..12].try_into().unwrap()), 0.5);
    assert_eq!(f32::from_le_bytes(v0[12..16].try_into().unwrap()), 1.0);
    assert_eq!(i32::from_le_bytes(v0[16..20].try_into().unwrap()), -158720);
    assert_eq!(i32::from_le_bytes(v0[20..24].try_into().unwrap()), -87040);

    let uoff = (fs_uniforms - data_va) as usize;
    let rgba = [
        f32::from_bits(read_u32(data, uoff)),
        f32::from_bits(read_u32(data, uoff + 4)),
        f32::from_bits(read_u32(data, uoff + 8)),
        f32::from_bits(read_u32(data, uoff + 12)),
    ];
    assert!((rgba[0] - 0x10 as f32 / 255.0).abs() < 1e-6);
    assert!((rgba[1] - 0x20 as f32 / 255.0).abs() < 1e-6);
    assert!((rgba[2] - 0x30 as f32 / 255.0).abs() < 1e-6);
    assert!((rgba[3] - 1.0).abs() < 1e-6);
    assert_eq!(read_u32(data, uoff + 16), 0xffff_ffff);
    assert_eq!(read_u32(data, uoff + 20), 0);

    // Second draw: textured shader state record.
    let draw1_state_pos = bcl_bytes[draw0_state_pos + 1..]
        .iter()
        .position(|&b| b == 64)
        .map(|off| off + draw0_state_pos + 1)
        .unwrap();
    let state1_va = {
        let b = &bcl_bytes[draw1_state_pos + 1..draw1_state_pos + 5];
        ((((b[0] as u32) >> 5) & 7) | ((b[1] as u32) << 3) | ((b[2] as u32) << 11) | ((b[3] as u32) << 19))
            << 5
    };
    let record1_off = (state1_va - data_va) as usize;
    let record1 = &data[record1_off..record1_off + 36];
    assert_eq!(read_bits(record1, 99, 29) << 3, code_va + 1024);
    let fs1_uniforms = read_bits(record1, 128, 32) as u32;
    let u1 = (fs1_uniforms - data_va) as usize;
    assert!(f32::from_bits(read_u32(data, u1)) > 0.0);
    let p0 = read_u32(data, u1 + 32);
    assert_eq!(p0 & 0xf, 1, "one return word");
    let mono_state_va = p0 & !0xf;
    assert_eq!(mono_state_va, data_va + 192);
    let mono_bo = *submit
        .write_bos
        .iter()
        .find(|bo| bo.size == 1024 * 1024)
        .expect("dirty mono atlas is written first frame");
    assert_eq!(mono_bo.id, 6);
    let p1 = read_u32(data, u1 + 36);
    assert_eq!(p1 & !0x7, data_va + 128);
    assert_eq!(p1 & 0x7, 0b101, "per-pixel mask and 32-bit output");
    let p2 = read_u32(data, u1 + 40);
    assert_eq!((p2 >> 20) & 0xf, 15);
    assert_eq!(read_u32(data, u1 + 44), 0xffff_ffff);
    assert_eq!(read_u32(data, u1 + 48), 0);
    let tex = &data[192..216];
    assert_eq!(read_bits(tex, 0, 32) & !0x3f, u64::from(mono_bo.gpu_va));
    assert_eq!(read_bits(tex, 58, 14), 1024);
    assert_eq!(read_bits(tex, 72, 14), 1024);
    assert_eq!(read_bits(tex, 100, 7), 0, "R8 texture type");
    assert_eq!(read_bits(tex, 107, 1), 1, "extended");
    assert_eq!(read_bits(tex, 108, 3), 2);
    assert_eq!(read_bits(tex, 111, 3), 2);
    assert_eq!(read_bits(tex, 114, 3), 2);
    assert_eq!(read_bits(tex, 117, 3), 2);
    assert_eq!(read_bits(tex, 134, 1), 1, "strictly UIF");
}

#[test]
fn v3d_presenter_grows_data_and_bcl_buffers() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    for i in 0..2000 {
        let x = (i % 40) * 30;
        let y = (i / 40) * 12;
        scene.push(ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(x, y, x + 20, y + 8),
            Color::rgba(0x20, 0x40, 0x60, 0xff),
        )));
    }
    let frame = presenter.render(&scene).expect("large frame");
    assert_eq!(frame.draw_calls, 2000);
    let state = state.borrow();
    let submit = &state.submits[0];
    assert!(state.mem[&submit.rcl.bo.id].len() >= 64 * 1024);
    let bcl = submit.bcl.expect("bcl");
    assert!(state.mem[&bcl.bo.id].len() > 64 * 1024);
    assert_eq!(bcl.end as usize, 33 * 2000 + 54 + 1);
    let data_bo = submit
        .write_bos
        .iter()
        .find(|bo| bo.size >= 512 * 1024)
        .copied()
        .expect("grown data BO is written");
    assert!(state.mem[&data_bo.id].len() >= 512 * 1024);
    assert_eq!(state.mem.len(), state.sizes.len());
    assert_eq!(state.next_id, 9, "seven initial BOs plus data and BCL growth");
    assert_eq!(state.mem.len(), 7, "grown old BOs were freed");
}

#[test]
fn v3d_presenter_preallocates_atlases_and_survives_fragmentation() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    {
        let observed = state.borrow();
        assert_eq!(observed.allocs.len(), 7, "core BOs plus both atlases allocated up front");
        assert!(observed.allocs.iter().all(|&(_, align)| align == 64));
        assert!(observed.sizes.values().any(|&size| size == 1024 * 1024));
        assert!(observed.sizes.values().any(|&size| size == 4 * 1024 * 1024));
    }
    let initial = presenter.stats();
    assert_eq!(initial.atlas_bo_allocations, 2);
    assert_eq!(initial.bo_allocations, 7);
    assert_eq!(initial.bo_frees, 0);

    let mono_key = GlyphKey::new(1, 65, 16, AtlasKind::Monochrome);
    let mono = presenter
        .atlas_mut()
        .insert(mono_key, 2, 2, &[0x40, 0x80, 0xc0, 0xff])
        .expect("mono glyph");
    let poly_key = GlyphKey::new(2, 66, 16, AtlasKind::Polychrome);
    let poly = presenter
        .atlas_mut()
        .insert(poly_key, 2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255])
        .expect("poly glyph");
    // Fragment the allocator after initialization: frames must not need new BOs.
    state.borrow_mut().fail_alloc_all = true;
    let frame = presenter.render(&test_scene(mono, poly)).expect("first frame");
    assert_eq!(frame.atlas_uploads, 2);
    assert_eq!(state.borrow().allocs.len(), 7, "no allocations on first frame");
    let stats = presenter.stats();
    assert_eq!(stats.frames_rendered, 1);
    assert_eq!(stats.gpu_submits, 1);
    assert_eq!(stats.fences_waited, 1);
    assert_eq!(stats.atlas_uploads, 2);
    assert_eq!(stats.atlas_bytes, 4 + 16);
    assert_eq!(stats.last_error, None);
}

#[test]
fn v3d_presenter_sizes_atlas_for_1080p_full_screen() {
    let state = Rc::new(RefCell::new(MockState::default()));
    let info = V3dDeviceInfo {
        width: 1920,
        height: 1080,
        pitch: 1920 * 4,
        front_gpu_va: 0x2000_0000,
        back_gpu_va: Some(0x2020_0000),
    };
    let device = MockDevice { state: Rc::clone(&state), info };
    let presenter = V3dPresenter::new(Box::new(device), 1920, 1080).expect("presenter");
    assert_eq!(presenter.atlas_mut().dimensions(AtlasKind::Polychrome), (2048, 2048));
    let observed = state.borrow();
    assert!(observed.sizes.values().any(|&size| size == 2048 * 2048));
    assert!(observed.sizes.values().any(|&size| size == 4 * 2048 * 2048));
}

#[test]
fn v3d_presenter_init_fails_when_polychrome_atlas_allocation_fails() {
    let (device, state) = MockDevice::new();
    state.borrow_mut().fail_alloc_at_least = Some(4 * 1024 * 1024);
    let err = V3dPresenter::new(Box::new(device), 1280, 720)
        .err()
        .expect("polychrome atlas failure must fail init");
    assert!(err.to_string().contains("mock alloc failure"), "{err}");
    let observed = state.borrow();
    assert_eq!(observed.allocs.len(), 7, "poly allocation attempted after six successes");
    assert!(observed.mem.is_empty(), "earlier BOs freed on failed init");
    assert!(observed.sizes.is_empty());
}

#[test]
fn v3d_presenter_write_bos_tracks_dirty_resources_only() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color::BLACK;
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(0, 0, 32, 32),
        Color::WHITE,
    )));
    presenter.render(&scene).expect("initial frame");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[0].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4], "first frame syncs code+data+bcl+rcl only");
    }

    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(32, 32, 64, 64),
        Color::RED,
    )));
    presenter.render(&scene).expect("steady frame");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[1].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![2, 3, 4], "steady frame syncs only data+bcl+rcl");
        assert!(!ids.contains(&1) && !ids.contains(&5) && !ids.contains(&6) && !ids.contains(&7));
    }

    let mono = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 2, 2, &[0x40, 0x80, 0xc0, 0xff])
        .expect("mono glyph");
    let mut mono_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    mono_scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(10, 10, 20, 20),
        mono,
        Color::WHITE,
    )));
    presenter.render(&mono_scene).expect("mono upload frame");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[2].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![2, 3, 4, 6], "only mono atlas added");
    }
    mono_scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(0, 0, 4, 4),
        Color::WHITE,
    )));
    presenter.render(&mono_scene).expect("steady mono frame");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[3].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![2, 3, 4], "mono stays clean after submit");
    }

    let poly_pixels = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
    let poly = presenter
        .atlas_mut()
        .insert(GlyphKey::new(2, 66, 16, AtlasKind::Polychrome), 2, 2, &poly_pixels)
        .expect("poly glyph");
    let mut poly_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    poly_scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(10, 10, 20, 20),
        poly,
    )));
    presenter.render(&poly_scene).expect("poly upload frame");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[4].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![2, 3, 4, 7], "only poly atlas added");
    }

    let mono2 = presenter
        .atlas_mut()
        .insert(GlyphKey::new(3, 67, 16, AtlasKind::Monochrome), 2, 2, &[1, 2, 3, 4])
        .expect("mono glyph 2");
    let poly2 = presenter
        .atlas_mut()
        .insert(GlyphKey::new(4, 68, 16, AtlasKind::Polychrome), 2, 2, &[9; 16])
        .expect("poly glyph 2");
    let mut both = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    both.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(0, 0, 10, 10),
        mono2,
        Color::WHITE,
    )));
    both.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(20, 20, 30, 30),
        poly2,
    )));
    presenter.render(&both).expect("both atlases upload");
    {
        let observed = state.borrow();
        let ids: Vec<u32> = observed.submits[5].write_bos.iter().map(|bo| bo.id).collect();
        assert_eq!(ids, vec![2, 3, 4, 6, 7], "both dirty atlases in stable order");
    }
    let stats = presenter.stats();
    assert_eq!(stats.atlas_uploads, 4);
    assert_eq!(stats.atlas_inserts, 4);
    assert_eq!(stats.frames_rendered, 6);
}

#[test]
fn v3d_presenter_stats_track_atlas_and_render_failures() {
    let (device, state) = MockDevice::new();
    let sample_stats = V3dStats {
        attempted: 7,
        completed: 6,
        failed: 1,
        busy_ns: 1234,
        bin_ns: 12,
        render_ns: 34,
        resets: 3,
        overflows: 2,
        faults: 1,
        timeouts: 1,
        recoveries: 1,
        recover_failed: 0,
    };
    state.borrow_mut().stats = sample_stats;
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    assert_eq!(presenter.device_stats().expect("device stats"), sample_stats);
    assert_eq!(state.borrow().stats_calls, 1);

    let huge = vec![0u8; 2048];
    let exhausted = presenter
        .atlas_mut()
        .insert(GlyphKey::new(9, 1, 8, AtlasKind::Monochrome), 2048, 1, &huge);
    assert!(matches!(exhausted, Err(r9_gpui::AtlasError::Exhausted)));
    presenter.atlas_mut().clear_plane(AtlasKind::Polychrome);
    let stats = presenter.stats();
    assert_eq!(stats.atlas_exhaustions, 1);
    assert_eq!(stats.atlas_clears, 1);
    assert_eq!(stats.atlas_mono_clears, 0);
    assert_eq!(stats.atlas_poly_clears, 1);

    state.borrow_mut().fail_submit = true;
    let err = presenter
        .render(&Scene::new(Rectangle::from_coords(0, 0, 1280, 720)))
        .expect_err("submit failure");
    assert!(err.to_string().contains("mock submit failure"));
    let stats = presenter.stats();
    assert_eq!(stats.render_calls, 1);
    assert_eq!(stats.render_failures, 1);
    assert_eq!(stats.frames_rendered, 0);
    assert_eq!(stats.gpu_submits, 0);
    assert_eq!(stats.fences_waited, 0);
    assert_eq!(stats.last_error.as_deref(), Some("mock submit failure"));

    let shared = presenter.shared_device();
    shared.borrow_mut().reset().expect("reset");
    shared.borrow_mut().selftest().expect("selftest");
    let observed = state.borrow();
    assert_eq!(observed.reset_calls, 1);
    assert_eq!(observed.selftest_calls, 1);
}

#[test]
fn v3d_window_falls_back_to_software_when_device_submit_fails() {
    let (device, state) = MockDevice::new();
    let shared: Rc<RefCell<Box<dyn V3dDevice>>> =
        Rc::new(RefCell::new(Box::new(device) as Box<dyn V3dDevice>));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(V3dWindowFactory::new(shared));
    let mock = support::MockWsys::new();
    let draw = support::MockDraw::new();
    let surface: Rc<dyn r9_gpui::SoftwareSurface> =
        Rc::new(support::display_with_draw(draw, 1280, 720));
    let platform = R9Platform::with_parts(
        "v3d-test",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        support::test_display(1280, 720, 1.0),
    );
    let window = platform
        .open_window(WindowOptions::new("v3d", 1280, 720))
        .expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    assert!(window.uses_gpu());
    state.borrow_mut().fail_submit = true;
    let scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    let frame = window.draw(&scene).expect("fallback frame");
    assert!(frame.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert!(!window.uses_gpu());
    assert!(!mock.has_command("bind-gpu"));
    state.borrow_mut().fail_submit = false;
    let again = window.draw(&scene).expect("sticky software");
    assert!(again.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
}


fn test_uif_pixel_offset(cpp: u32, image_h: u32, x: u32, y: u32) -> u32 {
    let (utile_w, utile_h) = match cpp {
        1 | 2 => (8, 8),
        4 | 8 => (4, 4),
        _ => (2, 2),
    };
    let mb_w = utile_w * 2;
    let mb_h = utile_h * 2;
    let mb_x = x / mb_w;
    let mb_y = y / mb_h;
    let px = x % mb_w;
    let py = y % mb_h;
    let mb_h_count = image_h.div_ceil(mb_h);
    let mb_id = (mb_x / 4) * ((mb_h_count - 1) * 4) + mb_x + mb_y * 4;
    let mb_base = mb_id * 256;
    let top = py < utile_h;
    let left = px < utile_w;
    let tile_off = if !top { 128 } else { 0 } + if !left { 64 } else { 0 };
    let ux = px & (utile_w - 1);
    let uy = py & (utile_h - 1);
    let utile_off = ux * cpp + uy * utile_w * cpp;
    mb_base + tile_off + utile_off
}

fn atlas_bo_id(state: &MockState, size: u32) -> u32 {
    state
        .sizes
        .iter()
        .find_map(|(&id, &sz)| (sz == size).then_some(id))
        .expect("atlas BO allocated")
}

fn apply_writes(size: usize, writes: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    let mut image = vec![0u8; size];
    for (_, offset, data) in writes {
        let start = *offset as usize;
        assert!(start + data.len() <= image.len(), "write out of BO range");
        image[start..start + data.len()].copy_from_slice(data);
    }
    image
}

#[test]
fn v3d_atlas_upload_batches_writes_and_matches_pixel_reference() {
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mono_pixels: Vec<u8> = (0..(8 * 16)).map(|i| (i * 13 + 7) as u8).collect();
    let mono = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 8, 16, &mono_pixels)
        .expect("mono glyph");
    state.borrow_mut().record_writes = true;
    let mut mono_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    mono_scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(10, 10, 18, 26),
        mono,
        Color::WHITE,
    )));
    presenter.render(&mono_scene).expect("mono frame");
    let mono_id = atlas_bo_id(&state.borrow(), 1024 * 1024);
    {
        let st = state.borrow();
        let writes: Vec<_> =
            st.writes.iter().filter(|(id, _, _)| *id == mono_id).cloned().collect();
        assert!(!writes.is_empty());
        assert!(
            writes.len() * 8 <= mono_pixels.len(),
            "8x16 mono glyph upload should be >=8x fewer writes: {} writes for {} pixels",
            writes.len(),
            mono_pixels.len()
        );
        assert!(
            writes.iter().map(|w| w.2.len()).sum::<usize>() >= mono_pixels.len(),
            "batched write bytes cover every source pixel"
        );
        let image = apply_writes(1024 * 1024, &writes);
        for y in 0..16u32 {
            for x in 0..8u32 {
                let off = test_uif_pixel_offset(1, 1024, mono.rect.x + x, mono.rect.y + y);
                let src = (y * 8 + x) as usize;
                assert_eq!(
                    &image[off as usize..off as usize + 1],
                    &mono_pixels[src..src + 1],
                    "mono pixel ({x},{y}) matches per-pixel UIF reference"
                );
            }
        }
    }

    let poly_w = 64u32;
    let poly_h = 32u32;
    let poly_pixels: Vec<u8> = (0..(poly_w * poly_h * 4))
        .map(|i| ((i * 29 + 3) & 0xFF) as u8)
        .collect();
    let poly = presenter
        .atlas_mut()
        .insert(
            GlyphKey::new(2, 66, 16, AtlasKind::Polychrome),
            poly_w,
            poly_h,
            &poly_pixels,
        )
        .expect("poly tile");
    state.borrow_mut().writes.clear();
    let mut poly_scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    poly_scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(20, 20, 84, 52),
        poly,
    )));
    presenter.render(&poly_scene).expect("poly frame");
    let poly_id = atlas_bo_id(&state.borrow(), 4 * 1024 * 1024);
    let st = state.borrow();
    let writes: Vec<_> =
        st.writes.iter().filter(|(id, _, _)| *id == poly_id).cloned().collect();
    assert!(
        writes.len() * 8 <= (poly_w * poly_h) as usize,
        "64x32 poly upload should be >=8x fewer writes: {} writes for {} pixels",
        writes.len(),
        poly_w * poly_h
    );
    assert!(
        writes.iter().map(|w| w.2.len()).sum::<usize>() >= (poly_w * poly_h * 4) as usize
    );
    let image = apply_writes(4 * 1024 * 1024, &writes);
    for y in 0..poly_h {
        for x in 0..poly_w {
            let off = test_uif_pixel_offset(4, 1024, poly.rect.x + x, poly.rect.y + y);
            let src = ((y * poly_w + x) * 4) as usize;
            assert_eq!(
                &image[off as usize..off as usize + 4],
                &poly_pixels[src..src + 4],
                "poly pixel ({x},{y}) matches per-pixel UIF reference"
            );
        }
    }
    let stats = presenter.stats();
    assert!(stats.atlas_write_calls > 0);
    assert_eq!(stats.atlas_bytes, mono_pixels.len() as u64 + (poly_w * poly_h * 4) as u64);
}

#[test]
#[ignore]
fn bench_v3d_atlas_upload_batching() {
    use std::time::Instant;
    let rect_w = 64u32;
    let rect_h = 32u32;
    let pixels: Vec<u8> = (0..(rect_w * rect_h * 4)).map(|i| (i * 7) as u8).collect();
    let iterations = 32u32;

    // Baseline: one write_bo per pixel (the pre-batching implementation).
    let (mut dev, _state) = MockDevice::new();
    let bo = dev.alloc_bo(4 * 1024 * 1024, 64).expect("bo");
    let start = Instant::now();
    for _ in 0..iterations {
        for y in 0..rect_h {
            for x in 0..rect_w {
                let off = test_uif_pixel_offset(4, 1024, 12 + x, 7 + y);
                let src = ((y * rect_w + x) * 4) as usize;
                dev.write_bo(&bo, off, &pixels[src..src + 4]).expect("pixel write");
            }
        }
    }
    let baseline = start.elapsed();
    let baseline_calls = u64::from(iterations) * u64::from(rect_w * rect_h);

    // Batched path through the real presenter atlas upload (render only;
    // presenter construction happens before the timed region).
    let (device, state) = MockDevice::new();
    let mut presenter = V3dPresenter::new(Box::new(device), 1280, 720).expect("presenter");
    let mut first_tile = None;
    for i in 0..iterations {
        let tile = presenter
            .atlas_mut()
            .insert(
                GlyphKey::new(1, i + 1, 16, AtlasKind::Polychrome),
                rect_w,
                rect_h,
                &pixels,
            )
            .expect("tile");
        if first_tile.is_none() {
            first_tile = Some(tile);
        }
    }
    state.borrow_mut().record_writes = true;
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(0, 0, rect_w as i32, rect_h as i32),
        first_tile.expect("tile"),
    )));
    let start = Instant::now();
    presenter.render(&scene).expect("frame");
    let batched = start.elapsed();
    let st = state.borrow();
    let poly_id = atlas_bo_id(&st, 4 * 1024 * 1024);
    let batched_calls: u64 =
        st.writes.iter().filter(|(id, _, _)| *id == poly_id).count() as u64;
    eprintln!(
        "atlas upload bench 64x32 RGBA x{iterations}: baseline {baseline_calls} write_bo calls {:?} vs batched {batched_calls} calls {:?} ({:.1}x fewer calls)",
        baseline,
        batched,
        baseline_calls as f64 / batched_calls.max(1) as f64
    );
    assert!(batched_calls * 8 <= baseline_calls);
}

#[test]
fn v3d_presenter_single_buffer_scanout_fails_closed() {
    let state = Rc::new(RefCell::new(MockState::default()));
    let info = V3dDeviceInfo {
        width: 1280,
        height: 720,
        pitch: 5120,
        front_gpu_va: 0x2000_0000,
        back_gpu_va: None,
    };
    let device = MockDevice { state: Rc::clone(&state), info };
    let err = V3dPresenter::new(Box::new(device), 1280, 720)
        .err()
        .expect("single-buffer scanout must fail closed");
    assert!(err.to_string().contains("single-buffer scanout"), "{err}");
    assert!(err.to_string().contains("active front buffer"), "{err}");
    {
        let observed = state.borrow();
        assert!(observed.allocs.is_empty(), "fail closed before allocating target resources");
        assert!(observed.submits.is_empty());
        assert!(observed.flips.is_empty());
    }

    // R9Window falls back to software instead of scanning out overwritten fronts.
    let shared = Rc::new(RefCell::new(
        Box::new(MockDevice { state: Rc::new(RefCell::new(MockState::default())), info })
            as Box<dyn V3dDevice>,
    ));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(V3dWindowFactory::new(shared));
    let mock = support::MockWsys::new();
    let surface: Rc<dyn r9_gpui::SoftwareSurface> =
        Rc::new(support::display_with_draw(support::MockDraw::new(), 1280, 720));
    let platform = R9Platform::with_parts(
        "v3d-single-buffer",
        Rc::new(mock),
        surface,
        Some(factory),
        support::test_display(1280, 720, 1.0),
    );
    let window =
        platform.open_window(WindowOptions::new("v3d-single-buffer", 1280, 720)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Software);
    assert!(!window.uses_gpu());
    let frame = window
        .draw(&Scene::new(Rectangle::from_coords(0, 0, 1280, 720)))
        .expect("software fallback frame");
    assert!(frame.software);
}
