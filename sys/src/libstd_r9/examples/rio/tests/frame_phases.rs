//! P5 explicit Layout -> Prepaint -> Paint phase tests for rio's GPUI
//! compositor and `RioScenePresenter`. Host-only: software surfaces and mock
//! presenters exercise phase order, hitboxes, idle skipping, and complete
//! frame output; no physical hardware is claimed.

use std::cell::RefCell;
use std::rc::Rc;

use r9_desktop_config::{OrnamentTheme, Ornaments, ResolvedDesktop};
use r9_draw::fontfile::StdFontSource;
use r9_draw::{Color, Point, Rectangle};
use rio::desktop::{
    FullScenePresenter, GuiMode, SceneRenderer, SoftSurface, SurfaceOp, WindowedDesktop,
    prepare_style,
};
use rio::wallpaper::FsAssets;
use r9_gpui::composition::{
    CompositionModel, CompositionTracker, CursorImage, DamagePolicy, SoftwareCursor, SweepOverlay,
};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::{
    FramePipeline, PresentedFrame, PresenterError, ScenePresenter, SoftwareScenePresenter,
    SoftwareSurface,
};
use rio::frame_phases::{FramePhase, PhaseCounts, PhaseEntry};
use rio::gpui_compositor::{
    CURSOR_LAYOUT_HITBOX_ID, GpuiCompositor, GpuiOverlay, RioScenePresenter, SWEEP_LAYOUT_HITBOX_ID,
    VDBAR_LAYER_ID,
};
use rio::window::WindowManager;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 320, 240);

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
                    let blend = |s: u8, d: u8| ((u32::from(s) * a + u32::from(d) * inv + 127) / 255) as u8;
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

struct CountingPresenter {
    inner: SoftwareScenePresenter,
    renders: u64,
    scene: Option<Scene>,
}

impl CountingPresenter {
    fn new(surface: Rc<TestSurface>, width: u32, height: u32) -> Self {
        Self {
            inner: SoftwareScenePresenter::new(surface, width, height),
            renders: 0,
            scene: None,
        }
    }
}

impl ScenePresenter for CountingPresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.inner.resize(width, height)
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.renders += 1;
        self.scene = Some(scene.clone());
        self.inner.render(scene)
    }

    fn uses_gpu(&self) -> bool {
        self.inner.uses_gpu()
    }

    fn capabilities(&self) -> r9_gpui::presenter::PresenterCapabilities {
        self.inner.capabilities()
    }
}

fn manager() -> WindowManager {
    let mut wm = WindowManager::new(SCREEN);
    wm.alloc_window("lower", "-r 30 30 200 160");
    wm.alloc_window("upper", "-r 80 60 280 220");
    wm
}

fn window_layer<'a>(layout: &'a r9_gpui::FrameLayout, id: u32) -> &'a r9_gpui::LayoutLayer {
    layout.layers.iter().find(|layer| layer.id == id).expect("window layer in layout")
}

#[test]
fn gpui_layout_retains_geometry_stacking_overlays_and_hitboxes() {
    let wm = manager();
    let comp = GpuiCompositor::new(SCREEN);
    let cursor = SoftwareCursor::new(
        CursorImage::solid(4, 4, [255, 0, 0, 255]),
        Point::new(20, 20),
        SCREEN,
    );
    let sweep = SweepOverlay::new(Rectangle::from_coords(12, 14, 100, 90), 2, Color::GREEN);
    let overlay = GpuiOverlay {
        sweep: Some(sweep.rect),
        sweep_color: Some(Color::GREEN),
        cursor: Some(cursor),
        ..GpuiOverlay::default()
    };
    let layout = comp.build_layout(&wm, &overlay);
    assert_eq!(layout.screen, SCREEN);
    assert_eq!(layout.sweep, Some(sweep));
    assert!(layout.cursor.is_some());

    let ids = wm.visible_windows();
    let order: Vec<u32> = layout.layers.iter().map(|layer| layer.id).collect();
    let base_at = order.iter().position(|id| *id == 0).expect("base layer");
    let lower_at = order.iter().position(|id| *id == ids[0]).expect("lower layer");
    let upper_at = order.iter().position(|id| *id == ids[1]).expect("upper layer");
    let vdbar_at = order.iter().position(|id| *id == VDBAR_LAYER_ID).expect("vdbar layer");
    assert!(base_at < lower_at && lower_at < upper_at && upper_at < vdbar_at);

    for (index, id) in ids.iter().enumerate() {
        let layer = window_layer(&layout, *id);
        let rect = wm.window(*id).unwrap().rect;
        assert_eq!(layer.bounds, rect);
        assert_eq!(layer.clip, rect);
        let hitbox = layer.hitboxes.iter().find(|hitbox| hitbox.id == *id).expect("window hitbox");
        assert_eq!(hitbox.bounds, rect);
        let _ = index;
    }
    let vdbar = window_layer(&layout, VDBAR_LAYER_ID);
    assert!(vdbar.hitboxes.iter().any(|hitbox| hitbox.id == VDBAR_LAYER_ID));
    assert!(layout.layers.iter().any(|layer| layer.hitboxes.iter().any(|h| h.id == SWEEP_LAYOUT_HITBOX_ID)));
    assert!(layout.layers.iter().any(|layer| layer.hitboxes.iter().any(|h| h.id == CURSOR_LAYOUT_HITBOX_ID)));

    // Prepaint turns the layout into a complete scene with clipped hitboxes.
    let prepainted = r9_gpui::Prepaint::new(&layout).build().expect("prepaint layout");
    assert_eq!(prepainted.scene().bounds, SCREEN);
    assert!(prepainted.hitboxes().iter().any(|hitbox| hitbox.id == ids[1]));
    assert!(prepainted.hitboxes().iter().all(|hitbox| SCREEN.contains_rect(hitbox.effective_clip)));
}

#[test]
fn gpui_compositor_pipeline_runs_phases_and_idle_skips_everything() {
    let wm = manager();
    let comp = GpuiCompositor::new(SCREEN);
    let surface = Rc::new(TestSurface::new(320, 240));
    let mut presenter = CountingPresenter::new(surface.clone(), 320, 240);
    let mut pipeline = FramePipeline::new();

    // No request: idle runs no phase, no layout/prepaint/paint, no render.
    assert!(comp
        .render_pipeline(&wm, &GpuiOverlay::default(), &mut pipeline, &mut presenter)
        .expect("idle")
        .is_none());
    assert_eq!(presenter.renders, 0);
    assert_eq!(pipeline.stats(), Default::default());

    pipeline.request_frame();
    let phased = comp
        .render_pipeline(&wm, &GpuiOverlay::default(), &mut pipeline, &mut presenter)
        .expect("frame")
        .expect("requested frame");
    assert_eq!(presenter.renders, 1);
    assert_eq!(presenter.scene.as_ref(), Some(phased.prepaint.scene()));
    assert_eq!(phased.frame.scene, *phased.prepaint.scene());
    let expected_scene =
        r9_gpui::Prepaint::new(&comp.build_layout(&wm, &GpuiOverlay::default())).build().unwrap().into_scene();
    assert_eq!(phased.prepaint.scene(), &expected_scene, "phase scene equals from-scratch layout prepaint");
    let stats = pipeline.stats();
    assert_eq!((stats.layout_phases, stats.prepaint_phases, stats.paint_phases), (1, 1, 1));
    assert_eq!(
        pipeline.phase_log(),
        &[
            r9_gpui::PhaseLogEntry { sequence: 1, phase: r9_gpui::FramePhase::Layout },
            r9_gpui::PhaseLogEntry { sequence: 1, phase: r9_gpui::FramePhase::Prepaint },
            r9_gpui::PhaseLogEntry { sequence: 1, phase: r9_gpui::FramePhase::Paint },
        ]
    );

    // Complete frame output matches a fresh render of the expected scene.
    let want = Rc::new(TestSurface::new(320, 240));
    SoftwareScenePresenter::new(want.clone(), 320, 240)
        .render(&expected_scene)
        .expect("oracle render");
    assert_eq!(surface.snapshot(), want.snapshot());

    // Idle again: no new phase or render.
    assert!(comp
        .render_pipeline(&wm, &GpuiOverlay::default(), &mut pipeline, &mut presenter)
        .expect("idle again")
        .is_none());
    assert_eq!(presenter.renders, 1);
    assert_eq!(pipeline.stats().layout_phases, 1);
}

fn simple_model(screen: Rectangle, color: Color) -> CompositionModel {
    let mut model = CompositionModel::new(screen);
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
fn rio_scene_presenter_render_model_runs_phases_and_skips_idle() {
    let surface = Rc::new(TestSurface::new(320, 240));
    let mut presenter =
        RioScenePresenter::new(None, surface.clone() as Rc<dyn SoftwareSurface>, 320, 240);
    let mut tracker = CompositionTracker::new(SCREEN, DamagePolicy::default());
    let mut model = simple_model(SCREEN, Color::RED);
    assert_eq!(presenter.phase_counts(), PhaseCounts::default());

    let first = presenter.render_model(&model, &mut tracker).expect("first").expect("frame");
    assert!(first.software);
    assert_eq!(presenter.phase_counts(), PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 });
    assert_eq!(
        presenter.phase_log(),
        vec![
            PhaseEntry { sequence: 1, phase: FramePhase::Layout },
            PhaseEntry { sequence: 1, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 1, phase: FramePhase::Paint },
        ]
    );
    assert_eq!(presenter.stats().full_repaints, 1);

    // Idle tracker update: no phase, no render, no stat change.
    let idle_before = surface.snapshot();
    assert!(presenter.render_model(&model, &mut tracker).expect("idle").is_none());
    assert_eq!(presenter.phase_counts(), PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 });
    assert_eq!(presenter.phase_log().len(), 3);
    assert_eq!(presenter.stats().frames, 1);
    assert_eq!(surface.snapshot(), idle_before);

    // Changed model: complete frame through all phases again.
    model.layers[1].revision = 2;
    model.layers[1].primitives = vec![ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(60, 60, 200, 160),
        Color::GREEN,
    ))];
    model.layers[1].bounds = Rectangle::from_coords(60, 60, 200, 160);
    model.layers[1].clip = model.layers[1].bounds;
    let second = presenter.render_model(&model, &mut tracker).expect("second").expect("frame");
    assert!(second.software);
    assert_eq!(presenter.phase_counts(), PhaseCounts { layout_phases: 2, prepaint_phases: 2, paint_phases: 2 });
    assert_eq!(
        &presenter.phase_log()[3..],
        &[
            PhaseEntry { sequence: 2, phase: FramePhase::Layout },
            PhaseEntry { sequence: 2, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 2, phase: FramePhase::Paint },
        ]
    );

    // Resize forces a complete repaint (even with no tracker damage) through
    // all three phases.
    presenter.resize(240, 180).expect("resize");
    let resized = presenter.render_model(&model, &mut tracker).expect("resize").expect("frame");
    assert!(resized.software);
    assert_eq!((resized.width, resized.height), (240, 180));
    assert_eq!(presenter.phase_counts(), PhaseCounts { layout_phases: 3, prepaint_phases: 3, paint_phases: 3 });
    assert_eq!(presenter.stats().full_repaints, 2);
    assert_eq!(
        &presenter.phase_log()[6..],
        &[
            PhaseEntry { sequence: 3, phase: FramePhase::Layout },
            PhaseEntry { sequence: 3, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 3, phase: FramePhase::Paint },
        ]
    );
}

#[test]
fn ornament_growth_frame_runs_phases_once_and_idle_runs_none() {
    let screen = Rectangle::from_coords(0, 0, 640, 480);
    let resolved = ResolvedDesktop {
        ornaments: Ornaments {
            enable: true,
            dwell_delay_ms: 100,
            growth_tick_ms: 125,
            default_theme: OrnamentTheme::Moss,
            pillar_ledges: r9_desktop_config::PillarLedges::Windows,
            pillar_fade: r9_desktop_config::PillarFade::BayerDither,
            vine_sway: false,
        },
        ..ResolvedDesktop::default()
    };
    let prepared = prepare_style(&resolved, &StdFontSource);
    let (mut desk, win) = WindowedDesktop::with_style(screen, prepared.style);
    desk.wm.set_geometry(win, Rectangle::from_coords(140, 100, 420, 280));
    let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut surface = SoftSurface::new(screen);
    let mut presenter = FullScenePresenter::new(GuiMode::Composite);
    let at = Point::new(600, 400);
    let base = 10_000u64;
    desk.sync_ornaments(base);
    presenter.present(&mut surface, &mut renderer, &desk, at).unwrap();
    assert_eq!(
        presenter.phase_counts(),
        PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 }
    );

    let mut now = base + 100;
    let mut update = desk.sync_ornaments(now);
    let mut steps = 0;
    while !update.visual_changed && steps < 400 {
        let Some(deadline) = desk.next_ornament_deadline() else { break };
        now = deadline;
        update = desk.sync_ornaments(now);
        steps += 1;
    }
    assert!(update.visual_changed, "ornament growth must schedule a frame");
    if let Some(rect) = update.scheduling_bounds {
        presenter.invalidate(rect);
    }
    surface.log.clear();
    presenter.present(&mut surface, &mut renderer, &desk, at).unwrap();
    assert_eq!(
        presenter.phase_counts(),
        PhaseCounts { layout_phases: 2, prepaint_phases: 2, paint_phases: 2 }
    );
    assert_eq!(
        &presenter.phase_log()[3..],
        &[
            PhaseEntry { sequence: 2, phase: FramePhase::Layout },
            PhaseEntry { sequence: 2, phase: FramePhase::Prepaint },
            PhaseEntry { sequence: 2, phase: FramePhase::Paint },
        ]
    );
    let uploads = surface
        .log
        .iter()
        .filter(|op| matches!(op, SurfaceOp::Upload { rect, blend: false } if *rect == screen))
        .count();
    let shows = surface
        .log
        .iter()
        .filter(|op| matches!(op, SurfaceOp::Show(rect) if *rect == screen))
        .count();
    assert_eq!((uploads, shows), (1, 1), "one complete upload and show: {:?}", surface.log);

    surface.log.clear();
    presenter.present(&mut surface, &mut renderer, &desk, at).unwrap();
    assert_eq!(
        presenter.phase_counts(),
        PhaseCounts { layout_phases: 2, prepaint_phases: 2, paint_phases: 2 }
    );
    assert!(surface.log.is_empty(), "idle after ornament frame emits no ops: {:?}", surface.log);
}
