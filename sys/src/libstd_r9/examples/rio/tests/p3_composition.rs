//! P3 rio composition integration: layered occlusion, sweep/cursor overlays,
//! damage coalescing, sustained textured scenes and Mali presenter recovery.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use r9_desktop_config::{Palette, Preset, ResolvedDesktop, ShadowSpec};
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasTile};
use r9_gpui::composition::{
    CompositionTracker, CursorImage, DamagePolicy, SoftwareCursor, SweepOverlay,
};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::{
    MaliBo, MaliDevice, MaliDeviceInfo, MaliSubmit, MaliWindowFactory, PresenterError,
    ScenePresenter, SoftwareScenePresenter, SoftwareSurface,
};
use rio::gpui_compositor::{
    GpuiCompositor, GpuiOverlay, GpuiStyle, RioPresenterState, RioScenePresenter,
};
use rio::theme::{Theme, to_draw_color};
use rio::window::WindowManager;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 320, 240);

fn dark_theme() -> Theme {
    let mut resolved = ResolvedDesktop::default();
    resolved.palette = Palette::preset(Preset::Dark);
    resolved.border_width = 4;
    Theme::from_resolved(&resolved)
}

fn dark_compositor(screen: Rectangle) -> (GpuiCompositor, Theme) {
    let theme = dark_theme();
    let style = GpuiStyle::new(theme.clone());
    (
        GpuiCompositor::with_style(screen, style, r9_gpui::presenter::PresenterCapabilities::ALL),
        theme,
    )
}

fn quad_color(primitive: &ScenePrimitive) -> Option<Color> {
    match primitive {
        ScenePrimitive::Quad(q) => Some(q.background),
        _ => None,
    }
}

fn window_layer(model: &r9_gpui::CompositionModel, id: u32) -> &r9_gpui::CompositionLayer {
    model.layers.iter().find(|layer| layer.id == id).expect("window layer")
}

#[test]
fn layered_rio_composition_culls_fully_occluded_windows_and_preserves_stacking() {
    let mut wm = WindowManager::new(SCREEN);
    let lower = wm.alloc_window("lower", "-r 40 40 200 160");
    let upper = wm.alloc_window("upper", "-r 10 10 300 220");
    let (comp, theme) = dark_compositor(SCREEN);
    let overlay = GpuiOverlay::default();

    let model = comp.build_composition_model(&wm, &overlay);
    assert!(model.layers.iter().any(|layer| layer.id == lower));
    assert!(model.layers.iter().any(|layer| layer.id == upper));
    let lower_layer = window_layer(&model, lower);
    assert!(lower_layer.opaque, "opaque styled window occludes below");
    assert_eq!(lower_layer.bounds, wm.window(lower).unwrap().rect);

    let layered = comp.build_layered_frame(&wm, &overlay);
    assert_eq!(layered.frame.scene, layered.composed.scene);
    assert_eq!(layered.frame.scene, model.compose().scene);
    assert!(layered.composed.stats.layers >= 3, "base + windows + vdbar");
    assert!(layered.composed.stats.culled_layers >= 1, "{:?}", layered.composed.stats);
    let unfocused_border = to_draw_color(theme.border(false));
    let focused_border = to_draw_color(theme.border(true));
    let colors: Vec<Color> =
        layered.composed.scene.primitives().iter().filter_map(quad_color).collect();
    assert!(!colors.contains(&unfocused_border), "occluded window emits no draw work");
    assert!(colors.contains(&focused_border));

    // Raising the lower (smaller) window restores both layers and places it later in the scene.
    wm.focus_and_raise(lower);
    let model = comp.build_composition_model(&wm, &overlay);
    let order: Vec<u32> = model.layers.iter().map(|layer| layer.id).collect();
    assert!(order.iter().position(|id| *id == upper) < order.iter().position(|id| *id == lower));
    let layered = comp.build_layered_frame(&wm, &overlay);
    let colors: Vec<Color> =
        layered.composed.scene.primitives().iter().filter_map(quad_color).collect();
    let focused_at = colors.iter().position(|c| *c == focused_border).unwrap();
    let unfocused_at = colors.iter().position(|c| *c == unfocused_border).unwrap();
    assert!(unfocused_at < focused_at, "back-to-front stacking order respected");
    assert_eq!(layered.frame.scene, model.compose().scene);

    // Partially covered windows emit clipped pieces and still match a fresh compose.
    wm.set_geometry(lower, Rectangle::from_coords(20, 20, 280, 200));
    wm.set_geometry(upper, Rectangle::from_coords(100, 60, 220, 150));
    let layered = comp.build_layered_frame(&wm, &overlay);
    assert!(layered.composed.stats.primitives_clipped > 0, "{:?}", layered.composed.stats);
    for primitive in layered.composed.scene.primitives() {
        let clip = match primitive {
            ScenePrimitive::Quad(q) => q.clip,
            ScenePrimitive::Shadow(s) => s.clip,
            ScenePrimitive::MonochromeSprite(s) => s.clip,
            ScenePrimitive::PolychromeSprite(s) => s.clip,
            ScenePrimitive::Underline(u) => u.clip,
        };
        assert!(SCREEN.contains_rect(clip), "clip {clip:?} outside screen");
    }
    assert_eq!(layered.frame.scene, comp.build_composition_model(&wm, &overlay).compose().scene);
}

#[test]
fn layered_rio_sweep_preview_emits_outline_and_invalidates_old_and_new() {
    let mut wm = WindowManager::new(SCREEN);
    let _ = wm.alloc_window("one", "-r 20 20 180 140");
    let (comp, _theme) = dark_compositor(SCREEN);
    let sweep_a = Rectangle::from_coords(30, 30, 130, 100);
    let overlay = GpuiOverlay {
        sweep: Some(sweep_a),
        sweep_color: Some(Color::GREEN),
        ..GpuiOverlay::default()
    };
    let model = comp.build_composition_model(&wm, &overlay);
    let sweep = model.sweep.clone().expect("sweep overlay");
    assert_eq!(sweep.rect, sweep_a);
    assert_eq!(sweep.thickness, 2);
    let layered = comp.build_layered_frame(&wm, &overlay);
    let strips = SweepOverlay::new(sweep_a, 2, Color::GREEN).strips();
    let green: Vec<Rectangle> = layered
        .composed
        .scene
        .primitives()
        .iter()
        .filter_map(|p| match p {
            ScenePrimitive::Quad(q) if q.background == Color::GREEN => Some(q.bounds),
            _ => None,
        })
        .collect();
    assert_eq!(green, strips);
    assert_eq!(layered.composed.sweep_strips, strips);
    assert!(matches!(
        layered.composed.scene.primitives().last(),
        Some(ScenePrimitive::Quad(q)) if q.background == Color::GREEN
    ));

    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    assert_eq!(tracker.update(&model), vec![SCREEN]);
    let sweep_b = Rectangle::from_coords(160, 120, 280, 200);
    let moved = comp.build_composition_model(
        &wm,
        &GpuiOverlay {
            sweep: Some(sweep_b),
            sweep_color: Some(Color::GREEN),
            ..GpuiOverlay::default()
        },
    );
    let damage = tracker.update(&moved);
    assert!(!damage.is_empty());
    assert!(damage.iter().any(|r| r.intersect(sweep_a).is_some()), "old sweep damaged: {damage:?}");
    assert!(damage.iter().any(|r| r.intersect(sweep_b).is_some()), "new sweep damaged: {damage:?}");
    let frame = moved.compose();
    let green: Vec<Rectangle> = frame
        .scene
        .primitives()
        .iter()
        .filter_map(|p| match p {
            ScenePrimitive::Quad(q) if q.background == Color::GREEN => Some(q.bounds),
            _ => None,
        })
        .collect();
    assert_eq!(green, SweepOverlay::new(sweep_b, 2, Color::GREEN).strips());
    // Clearing the sweep invalidates the old outline without leaving stale quads.
    let cleared = comp.build_composition_model(&wm, &GpuiOverlay::default());
    let damage = tracker.update(&cleared);
    assert!(damage.iter().any(|r| r.intersect(sweep_b).is_some()), "{damage:?}");
    assert!(
        !cleared
            .compose()
            .scene
            .primitives()
            .iter()
            .any(|p| matches!(p, ScenePrimitive::Quad(q) if q.background == Color::GREEN))
    );
}

#[test]
fn layered_rio_cursor_composes_over_scene_and_damage_tracks_moves() {
    let mut wm = WindowManager::new(SCREEN);
    let _ = wm.alloc_window("one", "-r 20 20 180 140");
    let (comp, _theme) = dark_compositor(SCREEN);
    let tile =
        AtlasTile { kind: AtlasKind::Polychrome, rect: AtlasRect::new(2, 2, 4, 4), image: 9 };
    let cursor =
        SoftwareCursor::new(CursorImage::solid(4, 4, [255, 0, 0, 255]), Point::new(40, 40), SCREEN)
            .with_alpha(0.75)
            .with_tile(Some(tile));
    let overlay = GpuiOverlay { cursor: Some(cursor.clone()), ..GpuiOverlay::default() };
    let model = comp.build_composition_model(&wm, &overlay);
    let layered = comp.build_layered_frame(&wm, &overlay);
    let placement = layered.composed.cursor.clone().expect("cursor placement");
    assert_eq!(placement.bounds, Rectangle::from_coords(40, 40, 44, 44));
    assert_eq!(placement.clips, vec![Rectangle::from_coords(40, 40, 44, 44)]);
    assert_eq!(placement.alpha, 0.75);
    match layered.composed.scene.primitives().last().expect("cursor primitive") {
        ScenePrimitive::PolychromeSprite(sprite) => {
            assert_eq!(sprite.bounds, Rectangle::from_coords(40, 40, 44, 44));
            assert_eq!(sprite.clip, Rectangle::from_coords(40, 40, 44, 44));
            assert_eq!(sprite.tile, tile);
            assert_eq!(sprite.opacity, 0.75);
        }
        other => panic!("cursor must be last: {other:?}"),
    }
    assert_eq!(layered.frame.scene, model.compose().scene);

    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    tracker.update(&model);
    let moved = comp.build_composition_model(
        &wm,
        &GpuiOverlay {
            cursor: Some(cursor.clone().with_position(Point::new(200, 120))),
            ..GpuiOverlay::default()
        },
    );
    let damage = tracker.update(&moved);
    assert!(
        damage.iter().any(|r| r.intersect(Rectangle::from_coords(40, 40, 44, 44)).is_some()),
        "{damage:?}"
    );
    assert!(
        damage.iter().any(|r| r.intersect(Rectangle::from_coords(200, 120, 204, 124)).is_some()),
        "{damage:?}"
    );

    // Hidden under an exclusive overlay emits nothing and restores background.
    let hidden = comp.build_composition_model(
        &wm,
        &GpuiOverlay {
            cursor: Some(cursor.clone()),
            cursor_overlay: Some(Rectangle::from_coords(38, 38, 50, 50)),
            ..GpuiOverlay::default()
        },
    );
    let frame = hidden.compose();
    assert!(frame.cursor.is_none());
    assert!(
        !frame
            .scene
            .primitives()
            .iter()
            .any(|p| matches!(p, ScenePrimitive::PolychromeSprite(s) if s.tile == tile))
    );
}

#[test]
fn layered_rio_window_resize_relayouts_bounds_clips_and_damage() {
    let mut wm = WindowManager::new(SCREEN);
    let win = wm.alloc_window("resize", "-r 40 40 200 160");
    let (comp, _theme) = dark_compositor(SCREEN);
    let overlay = GpuiOverlay::default();
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    let first = comp.build_composition_model(&wm, &overlay);
    assert_eq!(window_layer(&first, win).bounds, Rectangle::from_coords(40, 40, 200, 160));
    tracker.update(&first);

    let resized_rect = Rectangle::from_coords(90, 80, 260, 210);
    wm.set_geometry(win, resized_rect);
    let resized = comp.build_composition_model(&wm, &overlay);
    let layer = window_layer(&resized, win);
    assert_eq!(layer.bounds, resized_rect);
    assert_eq!(layer.clip, resized_rect);
    let damage = tracker.update(&resized);
    assert!(
        damage.iter().any(|r| r.intersect(Rectangle::from_coords(40, 40, 200, 160)).is_some()),
        "{damage:?}"
    );
    assert!(damage.iter().any(|r| r.intersect(resized_rect).is_some()), "{damage:?}");
    let frame = resized.compose();
    for primitive in frame.scene.primitives() {
        if let ScenePrimitive::Quad(q) = primitive
            && layer
                .primitives
                .iter()
                .any(|p| matches!(p, ScenePrimitive::Quad(l) if l.background == q.background))
        {
            assert!(SCREEN.contains_rect(q.clip));
        }
    }
    assert_eq!(frame.scene, comp.build_layered_frame(&wm, &overlay).frame.scene);
    assert!(
        !resized
            .compose()
            .scene
            .primitives()
            .iter()
            .any(|p| matches!(p, ScenePrimitive::Quad(q) if q.bounds.min.x == 40 && q.bounds.max.y == 160)),
        "stale pre-resize geometry is not emitted"
    );
}

struct TestSurface {
    width: u32,
    height: u32,
    pixels: RefCell<Vec<u8>>,
}

impl TestSurface {
    fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: RefCell::new(vec![0; (width * height * 4) as usize]) }
    }

    fn snapshot(&self) -> Vec<u8> {
        self.pixels.borrow().clone()
    }
}

impl SoftwareSurface for TestSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        let mut pixels = self.pixels.borrow_mut();
        let clip = Rectangle::from_coords(0, 0, self.width as i32, self.height as i32);
        let Some(r) = rect.canonical().intersect(clip) else { return Ok(()) };
        let (sr, sg, sb, sa) = (color.r(), color.g(), color.b(), color.a());
        for y in r.min.y..r.max.y {
            for x in r.min.x..r.max.x {
                let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
                if sa == 255 {
                    pixels[off] = sr;
                    pixels[off + 1] = sg;
                    pixels[off + 2] = sb;
                } else {
                    let a = u32::from(sa);
                    let inv = 255 - a;
                    let blend = |s: u8, d: u8| -> u8 {
                        ((u32::from(s) * a + u32::from(d) * inv + 127) / 255) as u8
                    };
                    pixels[off] = blend(sr, pixels[off]);
                    pixels[off + 1] = blend(sg, pixels[off + 1]);
                    pixels[off + 2] = blend(sb, pixels[off + 2]);
                }
                pixels[off + 3] = 255;
            }
        }
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn render_full(scene: &Scene, width: u32, height: u32) -> Vec<u8> {
    let surface = Rc::new(TestSurface::new(width, height));
    let mut presenter =
        SoftwareScenePresenter::new(surface.clone() as Rc<dyn SoftwareSurface>, width, height);
    presenter.render(scene).expect("software oracle");
    surface.snapshot()
}

#[derive(Default)]
struct MockMaliState {
    next_id: u32,
    next_fence: u64,
    bos: HashSet<u32>,
    busy: Vec<(u32, u64)>,
    submits: u32,
    flips: u32,
    fail_alloc: bool,
    fail_submit: bool,
    fail_info: bool,
    fail_display_release: bool,
    display_release_waits: Vec<u64>,
    display_releases: Vec<u64>,
    events: Vec<String>,
}

struct MockMaliDevice {
    state: Rc<RefCell<MockMaliState>>,
}

impl MaliDevice for MockMaliDevice {
    fn info(&mut self) -> Result<MaliDeviceInfo, PresenterError> {
        let st = self.state.borrow();
        if st.fail_info {
            return Err(PresenterError::Io(std::io::Error::other("mock info failure")));
        }
        Ok(MaliDeviceInfo { width: 320, height: 240, pitch: 320 * 4, refresh_hz: 60 })
    }

    fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<MaliBo, PresenterError> {
        let mut st = self.state.borrow_mut();
        if st.fail_alloc {
            return Err(PresenterError::Io(std::io::Error::other("mock alloc failure")));
        }
        st.next_id += 1;
        let id = st.next_id;
        st.bos.insert(id);
        Ok(MaliBo { id, size })
    }

    fn free_bo(&mut self, bo: &MaliBo) -> Result<(), PresenterError> {
        assert!(self.state.borrow_mut().bos.remove(&bo.id), "free unknown/double-freed BO");
        Ok(())
    }

    fn write_bo(&mut self, _bo: &MaliBo, _offset: u32, _data: &[u8]) -> Result<(), PresenterError> {
        Ok(())
    }

    fn read_bo(
        &mut self,
        _bo: &MaliBo,
        _offset: u32,
        _out: &mut [u8],
    ) -> Result<(), PresenterError> {
        Ok(())
    }

    fn submit(&mut self, submit: &MaliSubmit) -> Result<u64, PresenterError> {
        let mut st = self.state.borrow_mut();
        if st.fail_submit {
            return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
        }
        assert!(
            !st.busy.iter().any(|(id, _)| *id == submit.target.id),
            "target reused before fence wait"
        );
        st.next_fence += 1;
        let fence = st.next_fence;
        st.busy.push((submit.target.id, fence));
        st.submits += 1;
        st.events.push(format!("submit fence={fence} target={}", submit.target.id));
        Ok(fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.busy.retain(|(_, pending)| *pending > fence);
        st.events.push(format!("wait_fence fence={fence}"));
        Ok(())
    }

    fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.flips += 1;
        st.events.push(format!("flip fence={fence} slot={slot}"));
        Ok(())
    }

    fn wait_display_release(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut st = self.state.borrow_mut();
        st.display_release_waits.push(fence);
        st.events.push(format!("wait_display_release fence={fence}"));
        if st.fail_display_release {
            return Err(PresenterError::Io(std::io::Error::other(
                "mock display release failure",
            )));
        }
        st.display_releases.push(fence);
        Ok(())
    }
}

fn simple_model(screen: Rectangle, color: Color) -> r9_gpui::CompositionModel {
    let mut model = r9_gpui::CompositionModel::new(screen);
    let mut base = r9_gpui::CompositionLayer::new(0, screen);
    base.push(ScenePrimitive::Quad(Quad::new(screen, Color::BLACK)));
    base.revision = 1;
    let mut win = r9_gpui::CompositionLayer::new(1, Rectangle::from_coords(40, 40, 180, 140));
    win.push(ScenePrimitive::Quad(Quad::new(Rectangle::from_coords(40, 40, 180, 140), color)));
    win.revision = 1;
    model.push_layer(base).push_layer(win);
    model
}

#[test]
fn rio_mali_presenter_recovers_to_software_on_init_render_and_reset_failures() {
    // Init failure (NoGpu) falls back to software with a full repaint.
    {
        let surface = Rc::new(TestSurface::new(320, 240));
        let mut presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::unavailable(),
            surface.clone() as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        assert!(!presenter.uses_gpu());
        match presenter.state() {
            RioPresenterState::SoftwareFallback { reason } => {
                assert!(reason.contains("NoGpu"), "{reason}")
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(presenter.stats().fallbacks, 1);
        let model = simple_model(SCREEN, Color::RED);
        let mut tracker = CompositionTracker::with_default_policy(SCREEN);
        let frame =
            presenter.render_model(&model, &mut tracker).expect("fallback render").expect("frame");
        assert!(frame.software);
        assert_eq!(presenter.stats().software_frames, 1);
        assert_eq!(presenter.stats().full_repaints, 1);
        assert_eq!(surface.snapshot(), render_full(&model.compose().scene, 320, 240));
        assert!(presenter.render_model(&model, &mut tracker).expect("idle").is_none());
    }

    // Init failure (error) also falls back cleanly.
    {
        let state = Rc::new(RefCell::new(MockMaliState { fail_alloc: true, ..Default::default() }));
        let device = MockMaliDevice { state: Rc::clone(&state) };
        let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
        let surface = Rc::new(TestSurface::new(320, 240));
        let presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::new(shared),
            surface as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        match presenter.state() {
            RioPresenterState::SoftwareFallback { reason } => {
                assert!(reason.contains("mock alloc failure"), "{reason}")
            }
            other => panic!("unexpected state {other:?}"),
        }
    }

    // Render failure switches to software and repaints the entire scene without stale content.
    {
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let device = MockMaliDevice { state: Rc::clone(&state) };
        let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
        let surface = Rc::new(TestSurface::new(320, 240));
        let mut presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::new(shared),
            surface.clone() as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        assert!(presenter.uses_gpu());
        assert!(matches!(presenter.state(), RioPresenterState::Mali));
        let mut tracker = CompositionTracker::with_default_policy(SCREEN);
        let mut model = simple_model(SCREEN, Color::RED);
        let first =
            presenter.render_model(&model, &mut tracker).expect("mali frame").expect("frame");
        assert!(!first.software);
        assert!(first.uses_gpu());
        assert_eq!(presenter.stats().mali_frames, 1);
        assert_eq!(state.borrow().submits, 1);
        assert!(surface.snapshot().iter().all(|b| *b == 0), "Mali frame was not CPU-drawn");

        // A damaged frame that fails on the GPU switches to software and repaints full scene.
        let mut win = model.layers[1].clone();
        win.revision = 2;
        win.primitives = vec![ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(60, 60, 200, 160),
            Color::GREEN,
        ))];
        win.bounds = Rectangle::from_coords(60, 60, 200, 160);
        win.clip = win.bounds;
        model.layers[1] = win;
        state.borrow_mut().fail_submit = true;
        let frame =
            presenter.render_model(&model, &mut tracker).expect("recovered render").expect("frame");
        assert!(frame.software);
        match presenter.state() {
            RioPresenterState::SoftwareFallback { reason } => {
                assert!(reason.contains("mock submit failure"), "{reason}")
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(presenter.stats().fallbacks, 1);
        assert_eq!(presenter.stats().mali_frames, 1);
        assert_eq!(presenter.stats().software_frames, 1);
        assert_eq!(presenter.stats().full_repaints, 1);
        assert_eq!(surface.snapshot(), render_full(&model.compose().scene, 320, 240));
        assert!(presenter.render_model(&model, &mut tracker).expect("idle software").is_none());
        // Software path stays sticky and draws changed frames.
        state.borrow_mut().fail_submit = false;
        let mut win = model.layers[1].clone();
        win.revision = 3;
        win.primitives = vec![ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(60, 60, 200, 160),
            Color::BLUE,
        ))];
        model.layers[1] = win;
        let frame =
            presenter.render_model(&model, &mut tracker).expect("software frame").expect("frame");
        assert!(frame.software);
        assert_eq!(presenter.stats().software_frames, 2);
        assert_eq!(presenter.stats().mali_frames, 1);
        assert_eq!(state.borrow().submits, 1, "no GPU submit after fallback");
        assert_eq!(surface.snapshot(), render_full(&model.compose().scene, 320, 240));

        // A reset failure also transitions to software and forces a full repaint.
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let device = MockMaliDevice { state: Rc::clone(&state) };
        let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
        let surface = Rc::new(TestSurface::new(320, 240));
        let mut presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::new(shared),
            surface.clone() as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        let mut tracker = CompositionTracker::with_default_policy(SCREEN);
        let model = simple_model(SCREEN, Color::RED);
        presenter.render_model(&model, &mut tracker).expect("frame").expect("presented");
        assert!(presenter.fallback("mali reset failed: mock reset failure"));
        assert!(!presenter.uses_gpu());
        assert_eq!(presenter.stats().fallbacks, 1);
        let frame =
            presenter.render_model(&model, &mut tracker).expect("full repaint").expect("frame");
        assert!(frame.software);
        assert_eq!(presenter.stats().full_repaints, 1);
        assert_eq!(surface.snapshot(), render_full(&model.compose().scene, 320, 240));
    }
}

#[test]
fn rio_mali_presenter_resize_failure_falls_back_and_repaints_full() {
    let state = Rc::new(RefCell::new(MockMaliState::default()));
    let device = MockMaliDevice { state: Rc::clone(&state) };
    let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let surface = Rc::new(TestSurface::new(320, 240));
    let mut presenter = RioScenePresenter::with_mali(
        MaliWindowFactory::new(shared),
        surface.clone() as Rc<dyn SoftwareSurface>,
        320,
        240,
    );
    assert!(matches!(presenter.state(), RioPresenterState::Mali));
    state.borrow_mut().fail_info = true;
    presenter.resize(240, 180).expect("fallback resize");
    match presenter.state() {
        RioPresenterState::SoftwareFallback { reason } => {
            assert!(reason.contains("resize failed"), "{reason}");
            assert!(reason.contains("mock info failure"), "{reason}");
        }
        other => panic!("unexpected state {other:?}"),
    }
    assert_eq!(presenter.stats().fallbacks, 1);
    let model = simple_model(SCREEN, Color::RED);
    let mut tracker = CompositionTracker::with_default_policy(SCREEN);
    // No model change: the pending full repaint still forces one software frame.
    let frame =
        presenter.render_model(&model, &mut tracker).expect("resize repaint").expect("frame");
    assert!(frame.software);
    assert_eq!(presenter.stats().full_repaints, 1);
    assert_eq!((frame.width, frame.height), (240, 180));
    // The failed resize falls back to a full repaint at the requested size.
    let want = Rc::new(TestSurface::new(320, 240));
    SoftwareScenePresenter::new(want.clone() as Rc<dyn SoftwareSurface>, 240, 180)
        .render(&model.compose().scene)
        .expect("resized software oracle");
    assert_eq!(surface.snapshot(), want.snapshot());
}

#[test]
fn rio_mali_presenter_waits_display_release_and_fails_closed_without_overwriting_front() {
    // Successful target reuse waits display release before the next submit.
    {
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let device = MockMaliDevice { state: Rc::clone(&state) };
        let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
        let surface = Rc::new(TestSurface::new(320, 240));
        let mut presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::new(shared),
            surface.clone() as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        let mut tracker = CompositionTracker::with_default_policy(SCREEN);
        let mut model = simple_model(SCREEN, Color::RED);
        presenter.render_model(&model, &mut tracker).expect("first frame").expect("presented");
        let mut win = model.layers[1].clone();
        win.revision = 2;
        win.primitives = vec![ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(60, 60, 200, 160),
            Color::GREEN,
        ))];
        win.bounds = Rectangle::from_coords(60, 60, 200, 160);
        win.clip = win.bounds;
        model.layers[1] = win;
        presenter.render_model(&model, &mut tracker).expect("second frame").expect("presented");
        let st = state.borrow();
        assert_eq!(st.submits, 2);
        assert_eq!(st.flips, 2);
        assert_eq!(st.display_release_waits, vec![1]);
        assert_eq!(st.display_releases, vec![1]);
        let release_at = st
            .events
            .iter()
            .position(|event| event.contains("wait_display_release fence=1"))
            .expect("display release wait recorded");
        let reuse_at = st
            .events
            .iter()
            .position(|event| event.contains("submit fence=2"))
            .expect("second submit recorded");
        assert!(release_at < reuse_at, "release must precede target reuse: {:?}", st.events);
        assert_eq!(presenter.stats().mali_frames, 2);
    }

    // Unavailable display release falls back to software and repaints the full
    // scene without resubmitting or flipping over the active front target.
    {
        let state =
            Rc::new(RefCell::new(MockMaliState { fail_display_release: true, ..Default::default() }));
        let device = MockMaliDevice { state: Rc::clone(&state) };
        let shared = Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
        let surface = Rc::new(TestSurface::new(320, 240));
        let mut presenter = RioScenePresenter::with_mali(
            MaliWindowFactory::new(shared),
            surface.clone() as Rc<dyn SoftwareSurface>,
            320,
            240,
        );
        let mut tracker = CompositionTracker::with_default_policy(SCREEN);
        let mut model = simple_model(SCREEN, Color::RED);
        let first =
            presenter.render_model(&model, &mut tracker).expect("mali frame").expect("presented");
        assert!(!first.software);
        let mut win = model.layers[1].clone();
        win.revision = 2;
        win.primitives = vec![ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(60, 60, 200, 160),
            Color::GREEN,
        ))];
        win.bounds = Rectangle::from_coords(60, 60, 200, 160);
        win.clip = win.bounds;
        model.layers[1] = win;
        let frame =
            presenter.render_model(&model, &mut tracker).expect("recovered").expect("presented");
        assert!(frame.software, "unavailable release falls back to software");
        match presenter.state() {
            RioPresenterState::SoftwareFallback { reason } => {
                assert!(reason.contains("mock display release failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        let stats = presenter.stats();
        assert_eq!(stats.mali_frames, 1);
        assert_eq!(stats.software_frames, 1);
        assert_eq!(stats.fallbacks, 1);
        assert_eq!(stats.full_repaints, 1);
        let st = state.borrow();
        assert_eq!(st.submits, 1, "active front target is not resubmitted");
        assert_eq!(st.flips, 1, "no flip overwrites the unreleased front");
        assert_eq!(
            st.display_release_waits,
            vec![1, 1],
            "reclaim wait plus fail-closed presenter drop wait"
        );
        assert!(st.display_releases.is_empty());
        assert_eq!(surface.snapshot(), render_full(&model.compose().scene, 320, 240));
    }
}

#[test]
fn rio_sustained_layered_composition_is_bounded_and_matches_a_full_redraw() {
    let mut wm = WindowManager::new(SCREEN);
    let one = wm.alloc_window("one", "-r 20 20 180 130");
    let two = wm.alloc_window("two", "-r 90 60 260 190");
    let three = wm.alloc_window("three", "-r 150 30 300 150");
    wm.window_mut(two).unwrap().bind_gpu(0xCAFE, 128, 96);
    let theme = dark_theme();
    let style = GpuiStyle::new(theme)
        .with_shadow(Some(ShadowSpec {
            offset_x: 4,
            offset_y: 4,
            radius: 4,
            spread: 1,
            color: r9_desktop_config::Rgba { r: 0, g: 0, b: 0, a: 120 },
        }))
        .with_opacity(100, 100);
    let comp =
        GpuiCompositor::with_style(SCREEN, style, r9_gpui::presenter::PresenterCapabilities::ALL);
    let surface = Rc::new(TestSurface::new(320, 240));
    let mut presenter =
        RioScenePresenter::new(None, surface.clone() as Rc<dyn SoftwareSurface>, 320, 240);
    let mut tracker = CompositionTracker::new(SCREEN, DamagePolicy::default());
    let cursor_image = CursorImage::solid(4, 4, [255, 255, 255, 255]);
    let cursor_tile =
        AtlasTile { kind: AtlasKind::Polychrome, rect: AtlasRect::new(4, 4, 4, 4), image: 5 };
    let mut cursor =
        SoftwareCursor::new(cursor_image, Point::new(30, 30), SCREEN).with_tile(Some(cursor_tile));
    let mut frames = 0usize;
    let mut primitives = 0usize;
    let mut max_damage_rects = 0usize;

    for frame_idx in 0..90i32 {
        let step = frame_idx % 12;
        let mut overlay = GpuiOverlay::default();
        match step {
            0 => {
                let dx = (frame_idx / 12 % 4) * 8;
                wm.set_geometry(one, Rectangle::from_coords(20 + dx, 20, 180 + dx, 130));
            }
            2 => {
                let h = 120 + (frame_idx / 12 % 3) * 12;
                wm.set_geometry(two, Rectangle::from_coords(90, 60, 260, 60 + h));
            }
            4 => {
                wm.focus_and_raise(three);
            }
            5 => {
                overlay.sweep = Some(Rectangle::from_coords(
                    20 + (frame_idx % 50),
                    20,
                    160 + (frame_idx % 40),
                    120,
                ));
                overlay.sweep_color = Some(Color::GREEN);
            }
            7 => {
                cursor.position =
                    Point::new(30 + (frame_idx * 3 % 240), 30 + (frame_idx * 5 % 160));
                overlay.cursor = Some(cursor.clone());
            }
            8 => {
                cursor.position =
                    Point::new(30 + (frame_idx * 3 % 240), 30 + (frame_idx * 5 % 160));
                overlay.cursor = Some(cursor.clone());
            }
            9 => {
                wm.console_write(one, b"text");
            }
            10 => {
                wm.lower(three);
            }
            _ => {}
        }
        let model = comp.build_composition_model(&wm, &overlay);
        let damage = tracker.update(&model);
        if damage.is_empty() {
            continue;
        }
        max_damage_rects = max_damage_rects.max(damage.len());
        assert!(damage.len() <= 8 || damage == vec![SCREEN], "{damage:?}");
        let composed = model.compose();
        assert!(
            composed.scene.primitives().len() <= 64,
            "draw list bounded: {}",
            composed.scene.primitives().len()
        );
        assert_eq!(composed.scene, comp.build_layered_frame(&wm, &overlay).frame.scene);
        // Damage only decides scheduling; the scheduled frame renders the complete scene.
        let frame = presenter.render(&composed.scene).expect("full render");
        assert!(frame.software);
        frames += 1;
        primitives += composed.scene.primitives().len();
        let want = render_full(&composed.scene, 320, 240);
        assert!(surface.snapshot() == want, "frame {frame_idx}: stale pixels after damaged redraw");
        assert_eq!(presenter.stats().software_frames, frames as u64);
        assert!(max_damage_rects <= 8);
    }
    assert!(frames > 35 && frames < 90, "idle frames skipped: {frames}");
    assert_eq!(tracker.stats().updates, 90);
    assert_eq!(tracker.stats().damaged_frames, frames as u64);
    assert_eq!(presenter.stats().frames, frames as u64);
    let avg = primitives / frames.max(1);
    assert!(avg <= 48, "bounded average primitives per frame: {avg}");
    let _ = (one, two, three);
}
