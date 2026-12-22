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
    GpuWindowFactory, PresentedFrame, PresenterError, R9Platform, ScenePresenter,
    V3dBo, V3dDevice, V3dDeviceInfo, V3dJobBo, V3dPresenter, V3dSubmit, V3dWindowFactory,
    WindowOptions, WindowRenderPath,
};

#[derive(Default)]
struct MockState {
    next_id: u32,
    mem: HashMap<u32, Vec<u8>>,
    sizes: HashMap<u32, u32>,
    submits: Vec<V3dSubmit>,
    flips: Vec<bool>,
    waited: Vec<u64>,
    next_fence: u64,
    fail_submit: bool,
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
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<V3dBo, PresenterError> {
        let mut state = self.state.borrow_mut();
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
        let state = Rc::new(RefCell::new(NsState::default()));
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
            "submit 1 64 2 128 536870912 268435456 524288",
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
    assert!(state.borrow().commands.contains(&"submit-rcl 1 32 1".to_owned()));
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
        assert_eq!(frame.gpu_res_id, Some(expected_target));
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
    let data_bo = submit.write_bos[1];
    assert_eq!(data_bo.id, 2, "data BO is the second allocation");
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
    let mono_bo = submit.write_bos[5];
    assert_eq!(mono_bo.size, 1024 * 1024);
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
    let data_bo = submit.write_bos[1];
    assert!(state.mem[&data_bo.id].len() >= 512 * 1024);
    assert_eq!(state.mem.len(), state.sizes.len());
    assert_eq!(state.next_id, 7, "five initial BOs plus data and BCL growth");
    assert_eq!(state.mem.len(), 5, "grown old BOs were freed");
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
